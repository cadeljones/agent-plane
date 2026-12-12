use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, SigningKey, pkcs8::EncodePrivateKey};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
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
