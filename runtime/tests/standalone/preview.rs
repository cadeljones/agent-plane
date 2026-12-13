use super::*;
use axum::http;
use bytes::Bytes;
use h2::client::{self, SendRequest};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
    task::{JoinHandle, spawn_blocking},
    time::{sleep as delay, timeout},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        RootCertStore, ServerConfig,
        crypto::aws_lc_rs::default_provider,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject},
        server::WebPkiClientVerifier,
        version::TLS13,
    },
};

const PREVIEW_ID: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

struct Gateway {
    listener: UnixListener,
    tls: TlsAcceptor,
}

impl Gateway {
    fn new(root: &Path) -> Self {
        let dir = root.join("preview");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("x509.cnf"), "[req]\ndistinguished_name=dn\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n[server]\nsubjectAltName=DNS:preview.internal\nextendedKeyUsage=serverAuth\n[client]\nextendedKeyUsage=clientAuth\n").unwrap();
        let openssl = |args: &[&str]| {
            let output = Command::new("openssl")
                .current_dir(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "openssl {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        for role in ["ca", "server", "client"] {
            openssl(&[
                "genpkey",
                "-algorithm",
                "EC",
                "-pkeyopt",
                "ec_paramgen_curve:P-256",
                "-out",
                &format!("{role}.key"),
            ]);
        }
        openssl(&[
            "req",
            "-new",
            "-x509",
            "-key",
            "ca.key",
            "-out",
            "ca.pem",
            "-subj",
            "/CN=Preview Test CA",
            "-days",
            "1",
            "-config",
            "x509.cnf",
            "-extensions",
            "ca",
        ]);
        for role in ["server", "client"] {
            let csr = format!("{role}.csr");
            openssl(&[
                "req",
                "-new",
                "-key",
                &format!("{role}.key"),
                "-out",
                &csr,
                "-subj",
                &format!("/CN={role}"),
                "-config",
                "x509.cnf",
            ]);
            openssl(&[
                "x509",
                "-req",
                "-in",
                &csr,
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-CAcreateserial",
                "-out",
                &format!("{role}.pem"),
                "-days",
                "1",
                "-extfile",
                "x509.cnf",
                "-extensions",
                role,
            ]);
        }
        let cert =
            |role: &str| CertificateDer::from_pem_file(dir.join(format!("{role}.pem"))).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert("ca")).unwrap();
        let provider = Arc::new(default_provider());
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                .build()
                .unwrap();
        let key = PrivatePkcs8KeyDer::from_pem_file(dir.join("server.key")).unwrap();
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&TLS13])
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![cert("server")], key.into())
            .unwrap();
        config.alpn_protocols = vec![b"ap-preview/1".to_vec()];
        Self {
            listener: UnixListener::bind(root.join("preview.sock")).unwrap(),
            tls: TlsAcceptor::from(Arc::new(config)),
        }
    }

    async fn connect(
        &self,
        lease: &str,
        pulse: &str,
        valid: bool,
    ) -> Option<(SendRequest<Bytes>, JoinHandle<()>)> {
        let (io, _) = self.listener.accept().await.unwrap();
        let mut io = self.tls.accept(io).await.unwrap();
        let connection = io.get_ref().1;
        assert_eq!(connection.alpn_protocol(), Some(&b"ap-preview/1"[..]));
        assert_eq!(
            connection.protocol_version(),
            Some(tokio_rustls::rustls::ProtocolVersion::TLSv1_3)
        );
        assert_eq!(io.read_u32().await.unwrap() as usize, lease.len());
        let mut body = vec![0; lease.len()];
        io.read_exact(&mut body).await.unwrap();
        assert_eq!(body, lease.as_bytes());
        io.write_u32(pulse.len().try_into().unwrap()).await.unwrap();
        io.write_all(pulse.as_bytes()).await.unwrap();
        io.flush().await.unwrap();
        if !valid {
            return None;
        }
        let (send, connection) = client::Builder::new()
            .initial_window_size(32)
            .handshake(io)
            .await
            .unwrap();
        Some((
            send,
            tokio::spawn(async move {
                let _ = connection.await;
            }),
        ))
    }
}

fn preview_claims(workspace: &Value) -> Value {
    json!({"aud":"lab", "jti":PREVIEW_ID, "sub":ID,
        "session_id":workspace["workspace"]["session_id"], "project":"octocat", "compartment":"lab",
        "port":43210, "audience":"operator", "iat":workspace["iat"], "exp":workspace["exp"]})
}

fn preview_pulse(server: &Server, digest: &str, seconds: u64) -> String {
    let now = claims()["iat"].as_u64().unwrap();
    server.sign_as("ap-preview-pulse+jwt", &json!({"aud":"lab", "sub":PREVIEW_ID, "lease_sha256":digest, "iat":now, "exp":now + seconds}))
}

async fn register(server: &Arc<Server>, lease: &str, status: u16) -> Value {
    let server = server.clone();
    let lease = json!({"lease":lease}).to_string();
    spawn_blocking(move || {
        server.http(
            "runtime.sock",
            TOKEN,
            "POST",
            "/v1/previews",
            &lease,
            status,
        )
    })
    .await
    .unwrap()
}

async fn post(
    send: &SendRequest<Bytes>,
    path: &str,
    body: Option<&str>,
) -> (http::Response<h2::RecvStream>, h2::SendStream<Bytes>) {
    let mut send = send.clone().ready().await.unwrap();
    let request = http::Request::post(path).body(()).unwrap();
    let (response, mut stream) = send.send_request(request, false).unwrap();
    if let Some(body) = body {
        stream
            .send_data(Bytes::copy_from_slice(body.as_bytes()), true)
            .unwrap();
    }
    (response.await.unwrap(), stream)
}

async fn preview_workers(server: &Server, count: usize) -> Vec<i32> {
    loop {
        let workers: Vec<_> = fs::read_dir(&server.events)
            .unwrap()
            .map(Result::unwrap)
            .filter_map(|entry| {
                entry
                    .file_name()
                    .to_str()?
                    .strip_prefix("preview-43210-")?
                    .parse()
                    .ok()
            })
            .collect();
        if workers.len() >= count {
            return workers;
        }
        delay(Duration::from_millis(25)).await;
    }
}

async fn no_preview_guards(server: &Server) {
    loop {
        if !fs::read_dir(server.dir.path().join("jobs").join(ID))
            .unwrap()
            .map(Result::unwrap)
            .any(|entry| entry.file_name().to_string_lossy().starts_with("preview-"))
        {
            return;
        }
        delay(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_authentication_transport_and_lifecycle() {
    let (_fixture, vm) = fake_workspace();
    let server = Arc::new(Server::new(vm));
    let workspace = workspace_lease(ID, None, 40);
    server.request(TOKEN, Some(&server.sign(&workspace)), 200);
    wait_status(&server, ID, "running");
    let gateway = Gateway::new(server.dir.path());
    timeout(Duration::from_secs(20), async {
        let grant = preview_claims(&workspace);
        let lease = server.sign_as("ap-preview+jwt", &grant);
        let digest = format!("{:x}", Sha256::digest(lease.as_bytes()));
        let bad_pulse = preview_pulse(&server, &"0".repeat(64), 8);
        let body = json!({"lease":lease}).to_string();
        server.http("runtime.sock", "wrong", "POST", "/v1/previews", &body, 401);
        for (claim, value) in [
            ("aud", json!("other-host")),
            ("sub", json!("F".repeat(32))),
            ("port", json!(1023)),
            ("port", json!(65536)),
            ("port", json!("43210")),
            ("audience", json!("public")),
            ("extra", json!(true)),
        ] {
            let mut malformed = grant.clone();
            malformed[claim] = value;
            register(&server, &server.sign_as("ap-preview+jwt", &malformed), 403).await;
        }
        let mut wrong_owner = grant.clone();
        wrong_owner["project"] = json!("different");
        wrong_owner["jti"] = json!(NEXT);
        register(
            &server,
            &server.sign_as("ap-preview+jwt", &wrong_owner),
            409,
        )
        .await;
        let mut too_long = grant.clone();
        too_long["exp"] = json!(workspace["exp"].as_u64().unwrap() + 1);
        too_long["jti"] = json!(LATER);
        register(&server, &server.sign_as("ap-preview+jwt", &too_long), 409).await;
        let (_, refused) = tokio::join!(
            register(&server, &lease, 502),
            gateway.connect(&lease, &bad_pulse, false)
        );
        assert!(refused.is_none());
        let pulse = preview_pulse(&server, &digest, 8);
        let (registered, gateway_result) = tokio::join!(
            register(&server, &lease, 200),
            gateway.connect(&lease, &pulse, true)
        );
        assert_eq!(
            registered,
            json!({"preview_id":PREVIEW_ID, "status":"connected"})
        );
        let (send, connection) = gateway_result.unwrap();
        assert_eq!(register(&server, &lease, 200).await, registered);
        let mut other = grant.clone();
        other["port"] = json!(43211);
        register(&server, &server.sign_as("ap-preview+jwt", &other), 409).await;
        assert_eq!(
            post(&send, "/v1/stream?port=43211", Some(""))
                .await
                .0
                .status(),
            404
        );
        for invalid in [
            bad_pulse,
            preview_pulse(&server, &digest, 16),
            "a".repeat(4097),
        ] {
            assert_eq!(
                post(&send, "/v1/pulse", Some(&invalid)).await.0.status(),
                403
            );
        }
        assert_eq!(
            post(
                &send,
                "/v1/pulse",
                Some(&preview_pulse(&server, &digest, 15))
            )
            .await
            .0
            .status(),
            204
        );
        let (first, mut second) = tokio::join!(
            post(&send, "/v1/stream", None),
            post(&send, "/v1/stream", None)
        );
        let (response, mut input) = first;
        assert_eq!(response.status(), 200);
        assert_eq!(second.0.status(), 200);
        let workers = preview_workers(&server, 2).await;
        second
            .1
            .send_data(Bytes::from(vec![0; 4 * 1024 * 1024]), false)
            .unwrap();
        second.0.body_mut().data().await.unwrap().unwrap();
        delay(Duration::from_millis(250)).await;
        let refresh = preview_pulse(&server, &digest, 15);
        let ack = timeout(
            Duration::from_secs(2),
            post(&send, "/v1/pulse", Some(&refresh)),
        )
        .await
        .expect("a flow-controlled upload starved pulse renewal");
        assert_eq!(ack.0.status(), 204);
        let binary = Bytes::from_static(b"\x00\xffPOST / HTTP/1.1\r\n\r\n").repeat(256);
        input
            .send_data(Bytes::copy_from_slice(&binary), true)
            .unwrap();
        let mut output = response.into_body();
        let mut received = Vec::new();
        while let Some(bytes) = output.data().await {
            let bytes = bytes.unwrap();
            output.flow_control().release_capacity(bytes.len()).unwrap();
            received.extend_from_slice(&bytes);
        }
        assert_eq!(received, binary);
        connection.abort();
        let _ = connection.await;
        no_preview_guards(&server).await;
        for worker in workers {
            assert_process_stopped(worker);
        }
        assert!(
            timeout(Duration::from_millis(100), gateway.listener.accept())
                .await
                .is_err()
        );
        let pulse = preview_pulse(&server, &digest, 2);
        let (_, gateway_result) = tokio::join!(
            register(&server, &lease, 200),
            gateway.connect(&lease, &pulse, true)
        );
        let (send, connection) = gateway_result.unwrap();
        let _active = post(&send, "/v1/stream", None).await;
        preview_workers(&server, 3).await;
        connection.await.unwrap();
        no_preview_guards(&server).await;
        let pulse = preview_pulse(&server, &digest, 8);
        let (_, gateway_result) = tokio::join!(
            register(&server, &lease, 200),
            gateway.connect(&lease, &pulse, true)
        );
        let (send, connection) = gateway_result.unwrap();
        let _active = post(&send, "/v1/stream", None).await;
        preview_workers(&server, 4).await;
        let supervisor = server.clone();
        spawn_blocking(move || suspend(&supervisor, ID))
            .await
            .unwrap();
        connection.await.unwrap();
        no_preview_guards(&server).await;
        start_workspace(&server, WAKE, Some(ID));
        register(&server, &lease, 409).await;
        suspend(&server, WAKE);
    })
    .await
    .expect("preview transport fixture timed out");
}
