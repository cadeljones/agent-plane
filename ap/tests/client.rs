use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer, SigningKey, pkcs8::EncodePrivateKey};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    mem::MaybeUninit,
    net::{TcpListener, TcpStream},
    os::fd::FromRawFd,
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt, symlink},
        net::UnixListener,
    },
    path::Path,
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ID: &str = "4547abb6cb6945be9ab06ddab9cb5775";
const SESSION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PRIOR: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PENDING: &str = "workspace-pending.json";
const REPO: &str = "octocat/Hello-World";
const DEVICE_TOKEN: &str = "lab-operator-token-for-loopback-tests";

struct Lab {
    home: tempfile::TempDir,
    dispatcher: TcpListener,
}

impl Lab {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let dispatcher = TcpListener::bind("127.0.0.1:0").unwrap();
        dispatcher.set_nonblocking(true).unwrap();
        write_private(
            &home.path().join("operator.token"),
            &format!("{DEVICE_TOKEN}\n"),
        );
        let lab = Self { home, dispatcher };
        lab.configure(&format!("http://{}", lab.dispatcher.local_addr().unwrap()));
        lab
    }

    fn configure(&self, origin: &str) {
        fs::write(
            self.home.path().join("client.json"),
            json!({
                "dispatcher_url": origin,
                "broker_id": "lab-broker",
                "project": "example",
                "compartment": "lab",
                "policy_revision": "revision-1",
                "repository": REPO,
                "models": {"pi":"test/pi", "claude":"test/claude"},
            })
            .to_string(),
        )
        .unwrap();
    }

    fn ap(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ap"));
        command
            .arg("--home")
            .arg(self.home.path())
            .args(args)
            .env("http_proxy", "http://127.0.0.1:1")
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("ALL_PROXY", "http://127.0.0.1:1")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy");
        command
    }

    fn start_run(&self) -> Child {
        let key = SigningKey::from_bytes(&[42; 32]);
        write_private(
            &self.home.path().join("operator-private.pem"),
            &key.to_pkcs8_pem(Default::default()).unwrap(),
        );
        self.ap(&["run", "--github", REPO, "--", "exit 4"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn workspace(&self, args: &[&str]) -> Child {
        self.ap(&[])
            .arg("workspace")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn signing_key(&self) -> SigningKey {
        let key = SigningKey::from_bytes(&[42; 32]);
        write_private(
            &self.home.path().join("operator-private.pem"),
            &key.to_pkcs8_pem(Default::default()).unwrap(),
        );
        key
    }

    fn finish_without_another_request(&self, mut child: Child) -> Output {
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            if self.dispatcher.accept().is_ok() || Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("client did not finish without another Dispatcher request");
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            self.dispatcher.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        child.wait_with_output().unwrap()
    }

    fn request(&self, expected_path: &str) -> (TcpStream, String) {
        let stream = accept(|| self.dispatcher.accept());
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        read_request(stream, expected_path)
    }
}

fn accept<S, A>(mut accept: impl FnMut() -> std::io::Result<(S, A)>) -> S {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match accept() {
            Ok((stream, _)) => return stream,
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("accepting Dispatcher request: {err}"),
        }
    }
}

fn read_request<S: Read>(stream: S, expected_path: &str) -> (S, String) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), format!("{expected_path} HTTP/1.1"));
    let mut length = 0;
    let mut auth = false;
    let mut json_type = false;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (header, value) = line.trim_end().split_once(':').unwrap();
        match header.to_ascii_lowercase().as_str() {
            "authorization" => {
                assert_eq!(value.trim(), format!("Bearer {DEVICE_TOKEN}"));
                auth = true;
            }
            "content-length" => length = value.trim().parse().unwrap(),
            "content-type" => json_type = value.trim() == "application/json",
            _ => (),
        }
    }
    assert!(auth);
    assert_eq!(json_type, expected_path.starts_with("POST "));
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (reader.into_inner(), String::from_utf8(body).unwrap())
}

fn write_private(path: &Path, value: &str) {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(value.as_bytes())
        .unwrap();
}

fn respond(mut stream: impl Write, status: &str, headers: &str, body: Value) {
    let body = body.to_string();
    write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}", body.len()).unwrap();
}

fn failure(output: Output, message: &str) {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(message), "{stderr}");
    assert!(!stderr.contains(DEVICE_TOKEN));
    assert!(!stderr.contains('\x1b'));
}

#[test]
fn run_signs_broker_claims_polls_without_home_lock_and_relays_the_command_result() {
    let lab = Lab::new();
    let key = SigningKey::from_bytes(&[42; 32]);
    let key_path = lab.home.path().join("operator-private.pem");
    write_private(&key_path, &key.to_pkcs8_pem(Default::default()).unwrap());
    let lock = File::open(lab.home.path()).unwrap();
    lock.try_lock().unwrap();
    let command = "printf '%s\\n' 'not a local command'; exit 73";
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut child = lab
        .ap(&["run", "--github", REPO, "--", command])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, body) = lab.request("POST /v1/sandboxes");
    let request_json: Value = serde_json::from_str(&body).unwrap();
    let token = request_json["launch"].as_str().unwrap();
    assert_eq!(request_json, json!({"launch": token}));
    let parts: Vec<_> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).unwrap();
    key.verifying_key()
        .verify_strict(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
        .unwrap();
    let decode =
        |part| serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap();
    assert_eq!(decode(parts[0]), json!({"alg": "EdDSA", "typ": "JWT"}));
    let claims = decode(parts[1]);
    let jti = claims["jti"].as_str().unwrap();
    assert_eq!(
        uuid::Uuid::try_parse(jti).unwrap().simple().to_string(),
        jti
    );
    let issued = claims["iat"].as_u64().unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!((before - 2..=now - 2).contains(&issued));
    assert_eq!(
        claims,
        json!({
            "aud": "lab-broker", "jti": jti, "project": "example", "compartment": "lab",
            "policy_revision": "revision-1", "iat": issued, "exp": issued + 120,
            "repository": REPO, "command": command, "cpus": 1, "memory_mib": 512, "lease_seconds": 300,
        })
    );
    respond(
        request,
        "200 OK",
        "",
        json!({"sandbox_id": ID, "status": "running"}),
    );

    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let status_path = format!("GET /v1/sandboxes/{ID}");
    let (request, body) = lab.request(&status_path);
    let mut early = String::new();
    stderr.read_line(&mut early).unwrap();
    assert_eq!(early, format!("Sandbox: {ID}\n"));
    assert!(body.is_empty());
    respond(
        request,
        "200 OK",
        "",
        json!({"sandbox_id": ID, "status": "running"}),
    );
    let (request, _) = lab.request(&status_path);
    let result = json!({
        "sandbox_id": ID, "status": "exited", "exit_code": 73,
        "stdout": "hello\n\x1b[31m\r\t\x00\u{009b}\u{202e}pi: \u{3c0}\n",
        "stderr": "remote\x07 error\n",
    });
    respond(request, "200 OK", "", result.clone());
    let output = child.wait_with_output().unwrap();
    let mut remaining = String::new();
    stderr.read_to_string(&mut remaining).unwrap();
    assert_eq!(output.status.code(), Some(73));
    assert_eq!(
        String::from_utf8(output.stdout.clone()).unwrap(),
        "hello\n\\u{1b}[31m\\u{d}\\u{9}\\u{0}\\u{9b}\\u{202e}pi: \u{3c0}\n"
    );
    assert_eq!(remaining, "remote\\u{7} error\n");

    fs::remove_file(key_path).unwrap();
    let child = lab
        .ap(&["sandbox", ID])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, _) = lab.request(&status_path);
    respond(request, "200 OK", "", result);
    let recovered = child.wait_with_output().unwrap();
    assert_eq!(recovered.status, output.status);
    assert_eq!(recovered.stdout, output.stdout);
    assert_eq!(recovered.stderr, remaining.as_bytes());
    assert!(!lab.home.path().join("cluster").exists());
}

#[test]
fn run_recovers_from_interrupted_and_overloaded_status_lookups_without_relaunching() {
    let lab = Lab::new();
    let mut child = lab.start_run();
    let (request, _) = lab.request("POST /v1/sandboxes");
    respond(request, "200 OK", "", json!({"sandbox_id": ID}));

    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let status_path = format!("GET /v1/sandboxes/{ID}");
    let (request, _) = lab.request(&status_path);
    let mut early = String::new();
    stderr.read_line(&mut early).unwrap();
    assert_eq!(early, format!("Sandbox: {ID}\n"));
    drop(request);
    let (mut request, _) = lab.request(&status_path);
    request
        .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 100\r\n\r\n{")
        .unwrap();
    drop(request);
    for status in [
        "502 Bad Gateway",
        "503 Service Unavailable",
        "429 Too Many Requests",
    ] {
        let (request, _) = lab.request(&status_path);
        respond(request, status, "", json!({}));
    }
    let (request, _) = lab.request(&status_path);
    respond(
        request,
        "200 OK",
        "",
        json!({"sandbox_id": ID, "status": "exited", "exit_code": 4, "stdout": "done\n", "stderr": ""}),
    );
    let output = lab.finish_without_another_request(child);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(output.stdout, b"done\n");
    assert_eq!(stderr.read_line(&mut early).unwrap(), 0);
}

#[test]
fn run_stops_after_five_retries_and_preserves_the_sandbox_id() {
    let lab = Lab::new();
    let child = lab.start_run();
    let (request, _) = lab.request("POST /v1/sandboxes");
    respond(request, "200 OK", "", json!({"sandbox_id": ID}));
    for _ in 0..6 {
        let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
        respond(request, "504 Gateway Timeout", "", json!({}));
    }
    let output = lab.finish_without_another_request(child);
    assert!(
        output
            .stderr
            .starts_with(format!("Sandbox: {ID}\n").as_bytes())
    );
    failure(output, "Dispatcher status lookup returned HTTP 504");
}

#[test]
fn run_does_not_retry_permanent_status_lookup_failures() {
    for status in [
        "401 Unauthorized",
        "403 Forbidden",
        "404 Not Found",
        "500 Internal Server Error",
    ] {
        let lab = Lab::new();
        let child = lab.start_run();
        let (request, _) = lab.request("POST /v1/sandboxes");
        respond(request, "200 OK", "", json!({"sandbox_id": ID}));
        let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
        respond(request, status, "", json!({}));
        let output = lab.finish_without_another_request(child);
        assert!(
            output
                .stderr
                .starts_with(format!("Sandbox: {ID}\n").as_bytes())
        );
        failure(
            output,
            &format!("Dispatcher status lookup returned HTTP {}", &status[..3]),
        );
    }
}

#[test]
fn run_does_not_retry_a_failed_launch() {
    for disconnected in [false, true] {
        let lab = Lab::new();
        let child = lab.start_run();
        let (request, _) = lab.request("POST /v1/sandboxes");
        let message = if disconnected {
            drop(request);
            "Dispatcher launch request failed"
        } else {
            respond(request, "503 Service Unavailable", "", json!({}));
            "Dispatcher launch returned HTTP 503"
        };
        failure(lab.finish_without_another_request(child), message);
    }
}

fn signed_claims(body: &str, key: &SigningKey, kind: &str) -> Value {
    let json: Value = serde_json::from_str(body).unwrap();
    let segments: Vec<_> = json["launch"].as_str().unwrap().split('.').collect();
    assert_eq!(segments.len(), 3);
    let header: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(segments[0]).unwrap()).unwrap();
    assert_eq!(header, json!({"alg":"EdDSA","typ":kind}));
    let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(segments[2]).unwrap()).unwrap();
    key.verifying_key()
        .verify_strict(
            format!("{}.{}", segments[0], segments[1]).as_bytes(),
            &signature,
        )
        .unwrap();
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(segments[1]).unwrap()).unwrap()
}

fn workspace_claims(body: &str, key: &SigningKey) -> Value {
    signed_claims(body, key, "JWT")
}

#[test]
fn workspace_recovery_replays_the_exact_start_or_wake_after_restart() {
    for (args, prior) in [
        (["start", "--github", REPO], None),
        (["wake", SESSION, PRIOR], Some(PRIOR)),
    ] {
        let lab = Lab::new();
        let key = lab.signing_key();
        let mut child = lab.workspace(&args);
        let (request, body) = lab.request("POST /v1/sandboxes");
        let claims = workspace_claims(&body, &key);
        let session = claims["workspace"]["session_id"].as_str().unwrap();
        let placement = json!({"session_id":session,"resume_from":prior});
        assert_eq!(claims["workspace"], placement);
        if prior.is_some() {
            assert_eq!(session, SESSION);
        }
        let path = lab.home.path().join(PENDING);
        let record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(record["body"], body);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!fs::read_to_string(&path).unwrap().contains(DEVICE_TOKEN));
        failure(
            lab.finish_without_another_request(lab.workspace(&["recover"])),
            "another ap process is handling a workspace POST",
        );
        if prior.is_some() {
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
            drop(request);
        } else {
            drop(request);
            let output = lab.finish_without_another_request(child);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(claims["jti"].as_str().unwrap()));
            assert!(stderr.contains(session));
            assert!(!stderr.contains(record["body"].as_str().unwrap()));
            failure(output, "pending workspace POST in workspace-pending.json");
        }
        failure(
            lab.finish_without_another_request(lab.workspace(&args)),
            "ap workspace recover",
        );
        failure(
            lab.finish_without_another_request(lab.workspace(&["abandon"])),
            "cannot abandon before",
        );

        lab.configure("http://127.0.0.1:1");
        failure(
            lab.finish_without_another_request(lab.workspace(&["recover"])),
            "Dispatcher URL has changed",
        );
        lab.configure(&format!("http://{}", lab.dispatcher.local_addr().unwrap()));
        fs::remove_file(lab.home.path().join("operator-private.pem")).unwrap();
        let rejected = lab.workspace(&["recover"]);
        let (request, replay) = lab.request("POST /v1/sandboxes");
        assert_eq!(replay, body);
        respond(
            request,
            "403 Forbidden",
            "",
            json!({"error":"launch_not_authorized"}),
        );
        failure(
            lab.finish_without_another_request(rejected),
            "ap workspace recover",
        );
        assert!(path.exists());

        let recovered = lab.workspace(&["recover"]);
        let (request, replay) = lab.request("POST /v1/sandboxes");
        assert_eq!(replay, body);
        respond(
            request,
            "200 OK",
            "",
            json!({"sandbox_id":ID,"status":"starting"}),
        );
        let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
        respond(
            request,
            "200 OK",
            "",
            json!({"sandbox_id":ID,"status":"running","session_id":session,"resume_from":prior}),
        );
        let output = lab.finish_without_another_request(recovered);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, format!("{ID} running\n").as_bytes());
        assert!(!path.exists());
    }
}

#[test]
fn workspace_clears_definitive_rejection_but_keeps_ambiguous_response() {
    let lab = Lab::new();
    lab.signing_key();
    let pending = lab.home.path().join(PENDING);
    for (response, cleared) in [
        (json!({"error":"operation_conflict"}), true),
        (json!({"error":"unrecognized"}), false),
    ] {
        let child = lab.workspace(&["start", "--github", REPO]);
        let (request, _) = lab.request("POST /v1/sandboxes");
        respond(request, "409 Conflict", "", response);
        failure(
            lab.finish_without_another_request(child),
            "Dispatcher workspace start returned HTTP 409",
        );
        assert_eq!(pending.exists(), !cleared);
    }
    let before = fs::read(&pending).unwrap();
    let recover = lab.workspace(&["recover"]);
    let (request, _) = lab.request("POST /v1/sandboxes");
    respond(
        request,
        "409 Conflict",
        "",
        json!({"error":"capacity_exhausted"}),
    );
    failure(
        lab.finish_without_another_request(recover),
        "Dispatcher workspace start returned HTTP 409",
    );
    assert_eq!(fs::read(&pending).unwrap(), before);
}

#[test]
fn workspace_abandon_removes_only_an_expired_private_record_and_never_calls_dispatcher() {
    let lab = Lab::new();
    let key = lab.signing_key();
    let child = lab.workspace(&["wake", SESSION, PRIOR]);
    let (request, body) = lab.request("POST /v1/sandboxes");
    drop(request);
    failure(
        lab.finish_without_another_request(child),
        "ap workspace recover",
    );
    let path = lab.home.path().join(PENDING);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut claims = workspace_claims(&body, &key);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (exp, allowed) in [(now - 60, false), (now - 360, true)] {
        claims["iat"] = json!(exp - 120);
        claims["exp"] = json!(exp);
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let signed = format!("{header}.{payload}");
        let signature = URL_SAFE_NO_PAD.encode(key.sign(signed.as_bytes()).to_bytes());
        record["body"] = json!(json!({"launch":format!("{signed}.{signature}")}).to_string());
        fs::write(&path, record.to_string()).unwrap();
        if !allowed {
            failure(
                lab.finish_without_another_request(lab.workspace(&["abandon"])),
                "cannot abandon before",
            );
            assert!(path.exists());
        }
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    failure(
        lab.finish_without_another_request(lab.workspace(&["recover"])),
        "must not be accessible to group or others",
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let moved = path.with_extension("private");
    fs::rename(&path, &moved).unwrap();
    symlink(&moved, &path).unwrap();
    failure(
        lab.finish_without_another_request(lab.workspace(&["recover"])),
        "opening workspace-pending.json",
    );
    fs::remove_file(&path).unwrap();
    fs::rename(&moved, &path).unwrap();
    fs::remove_file(lab.home.path().join("client.json")).unwrap();
    let output = lab.finish_without_another_request(lab.workspace(&["abandon"]));
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not cancel a remote workspace"));
    assert!(!path.exists());
}

#[test]
fn workspace_start_and_wake_reject_unrelated_inspections() {
    for (args, extra, error) in [
        (
            ["start", "--github", REPO],
            json!({}),
            "mismatched workspace session ID",
        ),
        (
            ["start", "--github", REPO],
            json!({"resume_from": PRIOR}),
            "mismatched workspace resume_from",
        ),
        (
            ["start", "--github", REPO],
            json!({"status":"running"}),
            "mismatched workspace resume_from",
        ),
        (
            ["start", "--github", REPO],
            json!({"status": "archived", "resume_from": null}),
            "workspace is archived",
        ),
        (
            ["wake", SESSION, PRIOR],
            json!({"session_id":PRIOR,"resume_from":PRIOR}),
            "mismatched workspace session ID",
        ),
        (
            ["wake", SESSION, PRIOR],
            json!({"status":"running"}),
            "mismatched workspace resume_from",
        ),
        (
            ["wake", SESSION, PRIOR],
            json!({"resume_from":null}),
            "mismatched workspace resume_from",
        ),
    ] {
        let lab = Lab::new();
        let key = lab.signing_key();
        let child = lab.workspace(&args);
        let (request, body) = lab.request("POST /v1/sandboxes");
        let claims = workspace_claims(&body, &key);
        respond(
            request,
            "200 OK",
            "",
            json!({"sandbox_id":ID,"status":"running"}),
        );
        let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
        let mut result = json!({"sandbox_id":ID,"status":"running"});
        if !extra.as_object().unwrap().is_empty() {
            result["session_id"] = claims["workspace"]["session_id"].clone();
        }
        result
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        respond(request, "200 OK", "", result);
        failure(lab.finish_without_another_request(child), error);
        assert_eq!(
            lab.home.path().join(PENDING).exists(),
            error != "workspace is archived"
        );
    }
}

#[test]
fn workspace_lifecycle_checks_the_session_and_names_the_failed_operation() {
    for (verb, status) in [("suspend", "suspended"), ("archive", "archived")] {
        let lab = Lab::new();
        let key = lab.signing_key();
        for session in [None, Some(PRIOR), Some(SESSION)] {
            let child = lab.workspace(&[verb, SESSION, ID]);
            let (request, body) = lab.request(&format!("POST /v1/sandboxes/{ID}/{verb}"));
            let claims = signed_claims(&body, &key, &format!("ap-{verb}+jwt"));
            assert_eq!(claims["session_id"], SESSION);
            assert_eq!(claims["sub"], ID);
            if let Some(session) = session {
                respond(request, "200 OK", "", json!({"sandbox_id":ID}));
                let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
                respond(
                    request,
                    "200 OK",
                    "",
                    json!({"sandbox_id":ID,"session_id":session,"status":status}),
                );
                let output = lab.finish_without_another_request(child);
                if session == SESSION {
                    assert!(output.status.success());
                    assert_eq!(output.stdout, format!("{ID} {status}\n").as_bytes());
                } else {
                    failure(output, "mismatched workspace session ID");
                }
            } else {
                respond(
                    request,
                    "409 Conflict",
                    "",
                    json!({"error":"invalid_state"}),
                );
                failure(
                    lab.finish_without_another_request(child),
                    &format!("Dispatcher {verb} returned HTTP 409"),
                );
            }
        }
    }
}

#[test]
fn workspace_list_uses_only_paginated_metadata() {
    let lab = Lab::new();
    let child = lab.workspace(&["list"]);
    let (request, _) = lab.request("GET /v1/workspaces?after=0");
    respond(
        request,
        "200 OK",
        "",
        json!({"workspaces":[{"session_id":SESSION,"sandbox_id":PRIOR,"resume_from":null,"status":"suspended"}], "next_after":7}),
    );
    let (request, _) = lab.request("GET /v1/workspaces?after=7");
    respond(
        request,
        "200 OK",
        "",
        json!({"workspaces":[{"session_id":SESSION,"sandbox_id":ID,"resume_from":PRIOR,"status":"running"}], "next_after":null}),
    );
    let output = lab.finish_without_another_request(child);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        output.stdout,
        format!("{SESSION} {PRIOR} suspended\n{SESSION} {ID} running\n").as_bytes()
    );
}

#[test]
fn workspace_list_rejects_invalid_cursors_and_does_not_print_unsafe_pages() {
    let lab = Lab::new();
    for cursor in [
        json!(-1),
        json!(0),
        json!(1.5),
        json!("1"),
        json!(false),
        serde_json::from_str("18446744073709551616").unwrap(),
    ] {
        let child = lab.workspace(&["list"]);
        let (request, _) = lab.request("GET /v1/workspaces?after=0");
        respond(
            request,
            "200 OK",
            "",
            json!({"workspaces":[], "next_after":cursor}),
        );
        let error = if cursor == json!(0) {
            "invalid workspace list cursor"
        } else {
            "valid JSON"
        };
        failure(lab.finish_without_another_request(child), error);
    }
    let child = lab.workspace(&["list"]);
    let (request, _) = lab.request("GET /v1/workspaces?after=0");
    respond(request, "200 OK", "", json!({"workspaces":[]}));
    failure(lab.finish_without_another_request(child), "valid JSON");

    let child = lab.workspace(&["list"]);
    let (request, _) = lab.request("GET /v1/workspaces?after=0");
    respond(
        request,
        "200 OK",
        "",
        json!({"workspaces":[], "next_after":5}),
    );
    let (request, _) = lab.request("GET /v1/workspaces?after=5");
    respond(
        request,
        "200 OK",
        "",
        json!({"workspaces":[], "next_after":5}),
    );
    failure(
        lab.finish_without_another_request(child),
        "invalid workspace list cursor",
    );
    for (key, value) in [
        ("session_id", "\x1b[2J"),
        ("sandbox_id", "\x1b[2J"),
        ("resume_from", "\x1b[2J"),
        ("status", "\x1b[2J"),
    ] {
        let child = lab.workspace(&["list"]);
        let (request, _) = lab.request("GET /v1/workspaces?after=0");
        let entry =
            json!({"session_id":SESSION,"sandbox_id":ID,"resume_from":PRIOR,"status":"running"});
        let mut invalid = entry.clone();
        invalid[key] = json!(value);
        respond(
            request,
            "200 OK",
            "",
            json!({"workspaces":[entry, invalid], "next_after":null}),
        );
        failure(
            lab.finish_without_another_request(child),
            "invalid workspace",
        );
    }
}

#[test]
fn sandbox_reports_running_and_expired_and_rejects_malformed_results() {
    let lab = Lab::new();
    let inspect = |result| {
        let child = lab
            .ap(&["sandbox", ID])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
        respond(request, "200 OK", "", result);
        child.wait_with_output().unwrap()
    };
    let running = inspect(json!({"sandbox_id": ID, "status": "running"}));
    assert!(running.status.success());
    assert_eq!(running.stdout, format!("{ID} running\n").as_bytes());
    assert!(running.stderr.is_empty());
    failure(
        inspect(json!({"sandbox_id": ID, "status": "expired"})),
        "expired without a command result",
    );
    failure(
        inspect(json!({"sandbox_id": "\x1b[2J", "status": "running"})),
        "mismatched sandbox ID",
    );
    for result in [
        json!({"sandbox_id": ID, "status": "not-a-status"}),
        json!({"sandbox_id": ID, "status": "exited", "exit_code": 256, "stdout": "", "stderr": ""}),
        json!({"sandbox_id": ID, "status": "exited", "exit_code": 0, "stdout": ""}),
    ] {
        failure(inspect(result), "could not be read as valid JSON");
    }
}

#[test]
fn sandbox_refuses_redirects_without_exposing_credentials_or_response_text() {
    let lab = Lab::new();
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    target.set_nonblocking(true).unwrap();
    let child = lab
        .ap(&["sandbox", ID])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
    respond(
        request,
        "307 Temporary Redirect",
        &format!(
            "Location: http://{}/redirect\r\n",
            target.local_addr().unwrap()
        ),
        json!({"error": format!("\x1b[2J{DEVICE_TOKEN}")}),
    );
    failure(child.wait_with_output().unwrap(), "returned HTTP 307");
    assert_eq!(
        target.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn run_and_sandbox_use_the_unix_socket_without_following_redirects() {
    let lab = Lab::new();
    let socket_dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket_path = socket_dir.path().join("dispatcher.sock");
    let socket = UnixListener::bind(&socket_path).unwrap();
    socket.set_nonblocking(true).unwrap();
    lab.configure(&format!("unix://{}", socket_path.display()));
    let key = SigningKey::from_bytes(&[42; 32]);
    write_private(
        &lab.home.path().join("operator-private.pem"),
        &key.to_pkcs8_pem(Default::default()).unwrap(),
    );
    let request = |path| {
        let stream = accept(|| socket.accept());
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        read_request(stream, path)
    };
    let child = lab
        .ap(&["run", "--github", REPO, "--", "exit 4"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (stream, body) = request("POST /v1/sandboxes");
    assert!(serde_json::from_str::<Value>(&body).unwrap()["launch"].is_string());
    respond(
        stream,
        "200 OK",
        "",
        json!({"sandbox_id": ID, "status": "running"}),
    );
    let status_path = format!("GET /v1/sandboxes/{ID}");
    let (stream, _) = request(&status_path);
    respond(
        stream,
        "200 OK",
        "",
        json!({"sandbox_id": ID, "status": "exited", "exit_code": 4, "stdout": "", "stderr": ""}),
    );
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(4));
    assert_eq!(result.stderr, format!("Sandbox: {ID}\n").as_bytes());

    let child = lab
        .ap(&["sandbox", ID])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (stream, _) = request(&status_path);
    respond(
        stream,
        "307 Temporary Redirect",
        &format!(
            "Location: http://{}/redirect\r\n",
            lab.dispatcher.local_addr().unwrap()
        ),
        json!({}),
    );
    failure(child.wait_with_output().unwrap(), "returned HTTP 307");
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(
        lab.dispatcher.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn client_refuses_untrusted_origins_invalid_arguments_and_unsafe_files() {
    let lab = Lab::new();
    for url in [
        "http://example.com",
        "http://localhost",
        "http://127.1",
        "http://2130706433",
        "http://127.0.0.1:bad",
        "http://127.0.0.1:/",
        "http://127.0.0.1:0",
        "https://host.example/../",
        "https://user@host.example",
        "https://host.example?",
        "https://host.example/#",
        "https://host.example\\@127.0.0.1",
        "file:///tmp",
    ] {
        lab.configure(url);
        failure(
            lab.ap(&["sandbox", ID]).output().unwrap(),
            "literal loopback HTTP origin",
        );
    }
    for url in [
        "unix://relative.sock",
        "unix://host/tmp/dispatcher.sock",
        "unix:///tmp/dispatcher.sock?query",
    ] {
        lab.configure(url);
        failure(
            lab.ap(&["sandbox", ID]).output().unwrap(),
            "unix:///absolute/path",
        );
    }
    lab.configure(&format!("http://{}", lab.dispatcher.local_addr().unwrap()));
    failure(
        lab.ap(&["sandbox", "../anything"]).output().unwrap(),
        "32 lowercase hexadecimal characters",
    );
    failure(
        lab.ap(&["run", "--github", REPO, "--", "   "])
            .output()
            .unwrap(),
        "command must be nonblank",
    );
    failure(
        lab.ap(&["run", "--github", "other/repository", "--", "echo hi"])
            .output()
            .unwrap(),
        "must match the repository",
    );

    let config = lab.home.path().join("client.json");
    fs::set_permissions(&config, fs::Permissions::from_mode(0o666)).unwrap();
    failure(
        lab.ap(&["sandbox", ID]).output().unwrap(),
        "client.json must not be writable by group or others",
    );
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();
    let token = lab.home.path().join("operator.token");
    fs::set_permissions(&token, fs::Permissions::from_mode(0o644)).unwrap();
    failure(
        lab.ap(&["sandbox", ID]).output().unwrap(),
        "must not be accessible to group or others",
    );
    fs::rename(&token, token.with_extension("real")).unwrap();
    symlink(token.with_extension("real"), &token).unwrap();
    failure(
        lab.ap(&["sandbox", ID]).output().unwrap(),
        "opening operator.token",
    );
    fs::set_permissions(lab.home.path(), fs::Permissions::from_mode(0o755)).unwrap();
    failure(lab.ap(&["sandbox", ID]).output().unwrap(), "mode 0700");
    assert_eq!(
        lab.dispatcher.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

const HARNESS: &str = "cccccccccccccccccccccccccccccccc";
const NEXT_HARNESS: &str = "dddddddddddddddddddddddddddddddd";

fn hosted(session: &str, status: &str, harness: &str, interface: &str) -> Value {
    json!({"session_id":session, "harness_id":HARNESS, "status":status,
        "harness":harness, "interface":interface, "model_id":format!("test/{harness}"),
        "sandbox_id":ID, "resume_from":null})
}

fn pane_frame(start: u64, data: &[u8], closed: bool) -> Value {
    json!({"offset": start + data.len() as u64, "data": URL_SAFE_NO_PAD.encode(data), "closed":closed})
}

fn pane_input(harness: &str, offset: Option<u64>, input: &[u8], eof: bool) -> Value {
    json!({"harness_id":harness, "offset":offset, "input":URL_SAFE_NO_PAD.encode(input), "eof":eof})
}

#[test]
fn new_starts_workspace_first_and_resume_replays_exact_launch_then_streams_claude_prompt() {
    let lab = Lab::new();
    let key = lab.signing_key();
    let child = lab
        .ap(&[
            "new",
            "--github",
            REPO,
            "--harness",
            "claude",
            "--interface",
            "stream-json",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, body) = lab.request("POST /v1/sandboxes");
    let workspace = workspace_claims(&body, &key);
    let session = workspace["workspace"]["session_id"].as_str().unwrap();
    assert_eq!(workspace["workspace"]["resume_from"], Value::Null);
    assert_eq!(session.len(), 32);
    respond(request, "200 OK", "", json!({"sandbox_id":ID}));
    let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
    respond(
        request,
        "200 OK",
        "",
        json!({"sandbox_id":ID, "session_id":session, "resume_from":null,"status":"running"}),
    );
    let (request, exact) = lab.request("POST /v1/sessions");
    let claims = signed_claims(&exact, &key, "ap-host+jwt");
    assert_eq!(claims.as_object().unwrap().len(), 15);
    assert_eq!(claims["session_id"], session);
    assert_eq!(claims["sandbox_id"], ID);
    assert!(claims["resume_from"].is_null());
    assert_eq!(claims["repository"], REPO);
    assert_eq!(claims["harness"], "claude");
    assert_eq!(claims["interface"], "stream-json");
    assert_eq!(claims["model_id"], "test/claude");
    assert_eq!(claims["lease_seconds"], 300);
    assert_ne!(claims["jti"], workspace["jti"]);
    let pending = lab
        .home
        .path()
        .join(format!("session-{session}-pending.json"));
    assert_eq!(
        pending.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    respond(
        request,
        "502 Bad Gateway",
        "",
        json!({"error":"broker_unconfirmed"}),
    );
    failure(
        lab.finish_without_another_request(child),
        &format!("ap resume {session} to retry the exact request"),
    );

    let mut child = lab
        .ap(&["resume", session])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, retried) = lab.request("POST /v1/sessions");
    assert_eq!(retried, exact);
    respond(
        request,
        "200 OK",
        "",
        hosted(session, "starting", "claude", "stream-json"),
    );
    let (request, _) = lab.request(&format!("GET /v1/sessions/{session}"));
    respond(
        request,
        "200 OK",
        "",
        hosted(session, "running", "claude", "stream-json"),
    );
    assert!(!pending.exists());
    let path = format!("POST /v1/sessions/{session}/pane");
    let (poll, body) = lab.request(&path);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        pane_input(HARNESS, None, b"", false)
    );
    let mut stdin = child.stdin.take().unwrap();
    let prompt = "plain prompt: what is in this repo?\n".as_bytes();
    stdin.write_all(prompt).unwrap();
    let (request, body) = lab.request(&path);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        pane_input(HARNESS, None, prompt, false)
    );
    respond(request, "200 OK", "", pane_frame(0, b"{", false));
    drop(stdin);
    let (request, body) = lab.request(&path);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        pane_input(HARNESS, Some(1), b"", true)
    );
    respond(
        request,
        "200 OK",
        "",
        pane_frame(1, b"\"type\":\"result\"}\n", true),
    );
    let output = lab.finish_without_another_request(child);
    drop(poll);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"{\"type\":\"result\"}\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(session) && stderr.contains(HARNESS) && !stderr.contains(DEVICE_TOKEN));
}

#[test]
fn resume_live_pi_rpc_does_not_retry_ambiguous_input() {
    let lab = Lab::new();
    let mut child = lab
        .ap(&["resume", SESSION])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
    respond(
        request,
        "200 OK",
        "",
        hosted(SESSION, "running", "pi", "rpc"),
    );
    let path = format!("POST /v1/sessions/{SESSION}/pane");
    let (poll, _) = lab.request(&path);
    let input = b"{\"type\":\"get_state\"}\n";
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input).unwrap();
    let (request, body) = lab.request(&path);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        pane_input(HARNESS, None, input, false)
    );
    respond(
        request,
        "502 Bad Gateway",
        "",
        json!({"error":"pane_unavailable"}),
    );
    failure(
        lab.finish_without_another_request(child),
        "pane input could not be confirmed and was not retried",
    );
    drop((stdin, poll));
}

#[test]
fn native_tui_detaches_without_eof_and_restores_terminal() {
    let lab = Lab::new();
    let mut master = -1;
    let mut slave = -1;
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );
    let mut master = unsafe { File::from_raw_fd(master) };
    let slave = unsafe { File::from_raw_fd(slave) };
    let termios = || {
        use std::os::fd::AsRawFd;
        let mut mode = MaybeUninit::uninit();
        assert_eq!(
            unsafe { libc::tcgetattr(slave.as_raw_fd(), mode.as_mut_ptr()) },
            0
        );
        unsafe { mode.assume_init() }
    };
    let original = termios();
    let child = lab
        .ap(&["resume", SESSION])
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
    respond(
        request,
        "200 OK",
        "",
        hosted(SESSION, "running", "pi", "tui"),
    );
    let path = format!("POST /v1/sessions/{SESSION}/pane");
    let (poll, _) = lab.request(&path);
    assert_eq!(termios().c_lflag & (libc::ICANON | libc::ECHO), 0);
    master.write_all(b"x\x1dy").unwrap();
    let (request, body) = lab.request(&path);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        pane_input(HARNESS, None, b"x", false)
    );
    respond(request, "200 OK", "", pane_frame(0, b"", false));
    assert!(lab.finish_without_another_request(child).status.success());
    let restored = termios();
    assert_eq!(restored.c_lflag, original.c_lflag);
    assert_eq!(restored.c_oflag, original.c_oflag);
    assert_eq!(restored.c_iflag, original.c_iflag);
    assert_eq!(restored.c_cc, original.c_cc);
    drop(poll);
}

#[test]
fn resume_reuses_current_workspace_and_reports_the_broker_fence() {
    let lab = Lab::new();
    let key = lab.signing_key();
    for fenced in [true, false] {
        let child = lab
            .ap(&["resume", SESSION])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
        respond(
            request,
            "200 OK",
            "",
            hosted(SESSION, "suspended", "pi", "rpc"),
        );
        let (request, _) = lab.request("GET /v1/workspaces?after=0");
        respond(
            request,
            "200 OK",
            "",
            json!({"workspaces":[
            {"session_id":SESSION,"sandbox_id":ID,"status":"suspended","resume_from":null},
            {"session_id":SESSION,"sandbox_id":PRIOR,"status":"running","resume_from":ID}],"next_after":null}),
        );
        let (request, _) = lab.request(&format!("GET /v1/sandboxes/{PRIOR}"));
        respond(
            request,
            "200 OK",
            "",
            json!({"sandbox_id":PRIOR,"session_id":SESSION,"resume_from":ID,"status":"running"}),
        );
        let (request, body) = lab.request("POST /v1/sessions");
        let claims = signed_claims(&body, &key, "ap-host+jwt");
        assert_eq!(claims["session_id"], SESSION);
        assert_eq!(claims["sandbox_id"], PRIOR);
        assert_eq!(claims["resume_from"], HARNESS);
        if fenced {
            respond(
                request,
                "409 Conflict",
                "",
                json!({"error":"operation_conflict"}),
            );
            failure(
                lab.finish_without_another_request(child),
                "original lease expires",
            );
            assert!(
                !lab.home
                    .path()
                    .join(format!("session-{SESSION}-pending.json"))
                    .exists()
            );
        } else {
            let mut result = hosted(SESSION, "running", "pi", "rpc");
            result["harness_id"] = json!(NEXT_HARNESS);
            result["sandbox_id"] = json!(PRIOR);
            result["resume_from"] = json!(HARNESS);
            respond(request, "200 OK", "", result.clone());
            let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
            result["status"] = json!("exited");
            respond(request, "200 OK", "", result);
            failure(
                lab.finish_without_another_request(child),
                &format!("harness {NEXT_HARNESS} is exited"),
            );
        }
    }
}

#[test]
fn suspend_is_signed_for_only_the_current_harness_and_sessions_list_paginates() {
    let lab = Lab::new();
    let key = lab.signing_key();
    let child = lab
        .ap(&["suspend", SESSION])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
    respond(
        request,
        "200 OK",
        "",
        hosted(SESSION, "running", "pi", "rpc"),
    );
    let (request, body) = lab.request(&format!("POST /v1/sessions/{SESSION}/suspend"));
    let claims = signed_claims(&body, &key, "ap-host-suspend+jwt");
    assert_eq!(claims.as_object().unwrap().len(), 9);
    assert_eq!(claims["session_id"], SESSION);
    assert_eq!(claims["sub"], HARNESS);
    assert_eq!(
        claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(),
        60
    );
    respond(
        request,
        "200 OK",
        "",
        hosted(SESSION, "stopping", "pi", "rpc"),
    );
    let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
    respond(
        request,
        "200 OK",
        "",
        hosted(SESSION, "suspended", "pi", "rpc"),
    );
    let output = lab.finish_without_another_request(child);
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("workspace unchanged")
    );

    let child = lab
        .ap(&["sessions"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, _) = lab.request("GET /v1/sessions?after=0");
    respond(
        request,
        "200 OK",
        "",
        json!({"sessions":[hosted(SESSION, "suspended", "pi", "rpc")], "next_after":9}),
    );
    let (request, _) = lab.request("GET /v1/sessions?after=9");
    respond(
        request,
        "200 OK",
        "",
        json!({"sessions":[], "next_after":null}),
    );
    let output = lab.finish_without_another_request(child);
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        format!("{SESSION} {HARNESS} suspended pi rpc test/pi {ID}\n").as_bytes()
    );
}

#[test]
fn resume_wakes_a_suspended_workspace_before_replacing_its_harness() {
    let lab = Lab::new();
    let key = lab.signing_key();
    let child = lab
        .ap(&["resume", SESSION])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut placement = hosted(SESSION, "suspended", "pi", "rpc");
    let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
    respond(request, "200 OK", "", placement.clone());
    let (request, _) = lab.request("GET /v1/workspaces?after=0");
    respond(
        request,
        "200 OK",
        "",
        json!({"workspaces":[{"session_id":SESSION,"sandbox_id":ID,"status":"running","resume_from":null}], "next_after":null}),
    );
    let (request, _) = lab.request(&format!("GET /v1/sandboxes/{ID}"));
    respond(
        request,
        "200 OK",
        "",
        json!({"sandbox_id":ID,"session_id":SESSION,"resume_from":null,"status":"suspended"}),
    );
    let (request, body) = lab.request("POST /v1/sandboxes");
    assert_eq!(
        workspace_claims(&body, &key)["workspace"],
        json!({"session_id":SESSION,"resume_from":ID})
    );
    respond(request, "200 OK", "", json!({"sandbox_id":PRIOR}));
    let (request, _) = lab.request(&format!("GET /v1/sandboxes/{PRIOR}"));
    respond(
        request,
        "200 OK",
        "",
        json!({"sandbox_id":PRIOR,"session_id":SESSION,"resume_from":ID,"status":"running"}),
    );
    let (request, body) = lab.request("POST /v1/sessions");
    let claims = signed_claims(&body, &key, "ap-host+jwt");
    assert_eq!(claims["sandbox_id"], PRIOR);
    assert_eq!(claims["resume_from"], HARNESS);
    placement["sandbox_id"] = json!(PRIOR);
    placement["resume_from"] = json!(HARNESS);
    placement["harness_id"] = json!(NEXT_HARNESS);
    placement["status"] = json!("starting");
    respond(request, "200 OK", "", placement.clone());
    let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
    placement["status"] = json!("expired");
    respond(request, "200 OK", "", placement);
    failure(
        lab.finish_without_another_request(child),
        &format!("harness {NEXT_HARNESS} is expired"),
    );
}

#[test]
fn resume_live_stream_with_empty_redirect_does_not_send_eof_again() {
    let lab = Lab::new();
    let child = lab
        .ap(&["resume", SESSION])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (request, _) = lab.request(&format!("GET /v1/sessions/{SESSION}"));
    respond(
        request,
        "200 OK",
        "",
        hosted(SESSION, "running", "claude", "stream-json"),
    );
    let path = format!("POST /v1/sessions/{SESSION}/pane");
    let (request, body) = lab.request(&path);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        pane_input(HARNESS, None, b"", false)
    );
    respond(
        request,
        "200 OK",
        "",
        pane_frame(100, b"{\"type\":\"result\"}\n", true),
    );
    let output = lab.finish_without_another_request(child);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"{\"type\":\"result\"}\n");
}
