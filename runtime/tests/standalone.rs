use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::PathBuf,
    process::{Child, Command},
    sync::Barrier,
    thread::{self, sleep},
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
        Self::with_config(json!({"host_id":"lab","smolvm":vm}))
    }

    fn with_config(config: Value) -> Self {
        let dir = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let signer = SigningKey::from_bytes(&[12; 32]);
        let pem = signer
            .verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap();
        fs::write(dir.path().join("broker.pem"), pem).unwrap();
        fs::write(dir.path().join("provisioner.token"), TOKEN).unwrap();
        fs::write(dir.path().join("runtime.json"), config.to_string()).unwrap();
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
        self.request_for(token, ID, lease, expected)
    }

    fn request_for(&self, token: &str, id: &str, lease: Option<&str>, expected: u16) -> Value {
        let mut sock = UnixStream::connect(self.dir.path().join("runtime.sock")).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let (verb, suffix, body) = match lease {
            Some(lease) => ("POST", String::new(), json!({"lease":lease}).to_string()),
            None => ("GET", format!("/{id}"), String::new()),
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
        self.wait_for(ID)
    }

    fn wait_for(&self, id: &str) -> Value {
        let start = Instant::now();
        loop {
            let data = self.request_for(TOKEN, id, None, 200);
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
        fs::read_dir(server.dir.path().join("jobs"))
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
    let mut different_sub = data.clone();
    different_sub["sub"] = json!("22222222222222222222222222222222");
    server.request(TOKEN, Some(&server.sign(&different_sub)), 409);
    data["jti"] = json!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    server.request(TOKEN, Some(&server.sign(&data)), 409);
    assert_eq!(server.wait(), output);
}

fn fake_machine() -> (TempDir, PathBuf) {
    let dir = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    let vm = dir.path().join("machine");
    fs::write(
        &vm,
        "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' \"$PPID\" >>invocations\nfor i in $(seq 1 100); do\n  test -f finish && break\n  sleep 0.1\ndone\nprintf 'ap:guest-ready\\n' >&2\nprintf 'ran once\\n'\n",
    )
    .unwrap();
    fs::set_permissions(&vm, fs::Permissions::from_mode(0o700)).unwrap();
    (dir, vm)
}

fn wait_for_invocations(server: &Server, count: usize) -> Vec<i32> {
    let path = server.dir.path().join("engine/invocations");
    let start = Instant::now();
    loop {
        match fs::read_to_string(&path) {
            Ok(contents) if contents.lines().count() >= count => {
                return contents.lines().map(|line| line.parse().unwrap()).collect();
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => panic!("{e}"),
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn reserve_recovers_unpublished_claims_after_restart() {
    let mut server = Server::new("/usr/bin/false".into());
    let jobs = server.dir.path().join("jobs");
    fs::create_dir(jobs.join(ID)).unwrap();
    let pending = jobs.join(".pending");
    fs::create_dir(&pending).unwrap();
    fs::write(pending.join("claim"), b"{\"jti\":").unwrap();
    fs::File::create(pending.join("active")).unwrap();
    server.restart();
    assert!(!pending.exists());
    server.request(TOKEN, None, 404);
    server.request(TOKEN, Some(&server.sign(&claims())), 200);
    assert_eq!(server.wait()["stderr"], "sandbox failed to start");
}

#[test]
fn concurrent_identical_launches_share_one_supervisor_and_result() {
    let (_dir, vm) = fake_machine();
    let mut server = Server::new(vm);
    let signed = server.sign(&claims());
    let barrier = Barrier::new(8);
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                barrier.wait();
                assert_eq!(
                    server.request(TOKEN, Some(&signed), 200),
                    json!({"sandbox_id":ID,"status":"running"})
                );
            });
        }
    });
    assert_eq!(wait_for_invocations(&server, 1).len(), 1);
    server.restart();
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "running"
    );
    fs::File::create(server.dir.path().join("engine/finish")).unwrap();
    let result = server.wait();
    assert_eq!(
        result,
        json!({"sandbox_id":ID,"status":"exited","exit_code":0,"stdout":"ran once\n","stderr":""})
    );
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "exited"
    );
    assert_eq!(server.wait(), result);
    assert_eq!(wait_for_invocations(&server, 1).len(), 1);
}

fn workload(n: u32, cpus: u32, memory_mib: u32) -> Value {
    let mut data = claims();
    data["sub"] = json!(format!("{n:032x}"));
    data["jti"] = json!(format!("{:032x}", n + 100));
    data["cpus"] = json!(cpus);
    data["memory_mib"] = json!(memory_mib);
    data
}

#[test]
fn reserve_bounds_total_live_cpus_and_memory_across_restart() {
    for (count, cpus, memory_mib) in [(2, 4, 256), (4, 1, 4096)] {
        let (_dir, vm) = fake_machine();
        let mut server = Server::new(vm);
        for n in 1..=count {
            server.request(
                TOKEN,
                Some(&server.sign(&workload(n, cpus, memory_mib))),
                200,
            );
        }
        assert_eq!(
            wait_for_invocations(&server, count as usize).len(),
            count as usize
        );
        let extra = server.sign(&workload(count + 1, 1, 256));
        server.request(TOKEN, Some(&extra), 503);
        server.restart();
        server.request(TOKEN, Some(&extra), 503);
        fs::File::create(server.dir.path().join("engine/finish")).unwrap();
        for n in 1..=count {
            assert_eq!(server.wait_for(&format!("{n:032x}"))["exit_code"], 0);
        }
        server.request(TOKEN, Some(&extra), 200);
        assert_eq!(
            server.wait_for(&format!("{:032x}", count + 1))["exit_code"],
            0
        );
    }
}

#[test]
fn stopped_supervisor_and_lost_result_keep_capacity_reserved() {
    let (_dir, vm) = fake_machine();
    let mut server =
        Server::with_config(json!({"host_id":"lab","smolvm":vm,"max_cpus":1,"max_memory_mib":512}));
    let mut data = claims();
    let exp = data["iat"].as_u64().unwrap() + 6;
    data["exp"] = json!(exp);
    let signed = server.sign(&data);
    let next = server.sign(&workload(2, 1, 512));
    server.request(TOKEN, Some(&signed), 200);
    let [pid] = wait_for_invocations(&server, 1)[..] else {
        panic!("expected one supervisor")
    };
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "running"
    );
    server.request(TOKEN, Some(&next), 503);
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    fs::File::create(server.dir.path().join("engine/finish")).unwrap();
    let failed = server.wait();
    assert_eq!(
        failed,
        json!({"sandbox_id":ID,"status":"exited","exit_code":125,"stdout":"","stderr":"sandbox supervisor lost"})
    );
    server.restart();
    server.request(TOKEN, Some(&next), 503);
    while SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        < exp
    {
        sleep(Duration::from_millis(50));
    }
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "exited"
    );
    assert_eq!(server.wait(), failed);
    let mut expired = workload(3, 1, 512);
    expired["iat"] = data["iat"].clone();
    expired["exp"] = json!(exp);
    server.request(TOKEN, Some(&server.sign(&expired)), 403);
    assert_eq!(wait_for_invocations(&server, 1), vec![pid]);
    server.request(TOKEN, Some(&next), 503);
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
