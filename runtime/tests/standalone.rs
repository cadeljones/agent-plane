use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::PathBuf,
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;

const TOKEN: &str = "test-only-runtime-provisioner-service";
const ID: &str = "11111111111111111111111111111111";

struct Server {
    dir: TempDir,
    process: Child,
    signer: SigningKey,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        self.process.wait().unwrap();
    }
}

fn start(dir: &TempDir) -> Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ap-runtime"))
        .arg(dir.path())
        .spawn()
        .unwrap();
    for _ in 0..500 {
        assert!(child.try_wait().unwrap().is_none());
        if UnixStream::connect(dir.path().join("runtime.sock")).is_ok() {
            return child;
        }
        sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    panic!("runtime did not start");
}

impl Server {
    fn new(vm: PathBuf) -> Self {
        let dir = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let signer = SigningKey::from_bytes(&[12; 32]);
        let pem = signer
            .verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap();
        fs::write(dir.path().join("broker.pem"), pem).unwrap();
        fs::write(dir.path().join("provisioner.token"), TOKEN).unwrap();
        fs::write(
            dir.path().join("runtime.json"),
            json!({"host_id":"lab","smolvm":vm}).to_string(),
        )
        .unwrap();
        let process = start(&dir);
        Self {
            dir,
            process,
            signer,
        }
    }

    fn restart(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
        self.process = start(&self.dir);
    }

    fn sign(&self, data: &Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(data.to_string());
        let payload = format!("{header}.{body}");
        let signature = self.signer.sign(payload.as_bytes());
        format!("{payload}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
    }

    fn request(&self, token: &str, lease: Option<&str>, expected: u16) -> Value {
        let mut sock = UnixStream::connect(self.dir.path().join("runtime.sock")).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let (verb, suffix, body) = match lease {
            Some(lease) => ("POST", String::new(), json!({"lease":lease}).to_string()),
            None => ("GET", format!("/{ID}"), String::new()),
        };
        write!(sock,"{verb} /v1/sandboxes{suffix} HTTP/1.1\r\nHost: runtime\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        let mut result = String::new();
        sock.read_to_string(&mut result).unwrap();
        let (head, body) = result.split_once("\r\n\r\n").unwrap();
        assert_eq!(
            head.split_whitespace().nth(1).unwrap(),
            expected.to_string(),
            "{head}"
        );
        if expected == 200 {
            serde_json::from_str(body).unwrap()
        } else {
            Value::Null
        }
    }

    fn wait(&self) -> Value {
        let start = Instant::now();
        loop {
            let data = self.request(TOKEN, None, 200);
            if data["status"] == "exited" {
                return data;
            }
            assert!(start.elapsed() < Duration::from_secs(95));
            sleep(Duration::from_millis(100));
        }
    }
}

fn claims() -> Value {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    json!({"aud":"lab","sub":ID,"jti":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","iat":now,"exp":now+90,
        "cpus":1,"memory_mib":512,"repository":"octocat/Hello-World",
        "command":"head README; echo diagnostic >&2; exit 17"})
}

#[test]
fn only_authenticated_broker_authorizations_for_this_host_can_start_work() {
    let server = Server::new("/usr/bin/false".into());
    let data = claims();
    let signed = server.sign(&data);
    server.request("wrong", Some(&signed), 401);
    server.request("wrong", None, 401);
    for (key, val) in [
        ("aud", json!("other")),
        ("repository", json!("../outside")),
        ("command", json!("")),
        ("exp", json!(0)),
        ("exp", json!(data["iat"].as_u64().unwrap() + 3601)),
        ("sub", json!("../x")),
        ("memory_mib", json!(65536)),
        ("cpus", json!(0)),
        ("mounts", json!(["/"])),
        ("image", json!("other")),
    ] {
        let mut bad = data.clone();
        bad[key] = val;
        server.request(TOKEN, Some(&server.sign(&bad)), 403);
    }
    let mut other = data.clone();
    other["command"] = json!("changed");
    let substitution = format!(
        "{}.{}",
        server.sign(&other).rsplit_once('.').unwrap().0,
        signed.rsplit_once('.').unwrap().1
    );
    server.request(TOKEN, Some(&substitution), 403);
    server.request(TOKEN, None, 404);
    assert_eq!(
        fs::read_dir(server.dir.path().join("operations"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn retries_cannot_reexecute_or_replace_a_failed_launch() {
    let mut server = Server::new("/usr/bin/false".into());
    let mut data = claims();
    let lease = server.sign(&data);
    server.request(TOKEN, Some(&lease), 200);
    let output = server.wait();
    assert_eq!(output["exit_code"], 125);
    server.restart();
    assert_eq!(
        server.request(TOKEN, Some(&lease), 200),
        json!({"sandbox_id":ID,"status":"exited"})
    );
    data["command"] = json!("changed");
    server.request(TOKEN, Some(&server.sign(&data)), 409);
    data["jti"] = json!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    server.request(TOKEN, Some(&server.sign(&data)), 409);
    assert_eq!(server.wait(), output);
}

#[test]
#[ignore = "requires AP_SMOLVM and outbound HTTPS"]
fn standalone_public_repository_survives_runtime_restart() {
    let mut server = Server::new(fs::canonicalize(env::var_os("AP_SMOLVM").unwrap()).unwrap());
    let lease = server.sign(&claims());
    server.request(TOKEN, Some(&lease), 200);
    sleep(Duration::from_millis(300));
    server.restart();
    server.request(TOKEN, Some(&lease), 200);
    assert_eq!(
        server.wait(),
        json!({"sandbox_id":ID,"status":"exited","exit_code":17,"stdout":"Hello World!\n","stderr":"diagnostic\n"})
    );
}
