use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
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
    events: PathBuf,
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
        let events = Path::new(config["smolvm"].as_str().unwrap())
            .parent()
            .unwrap()
            .to_owned();
        Self {
            dir,
            process,
            signer,
            events,
        }
    }

    fn restart(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
        self.process = start(&self.dir);
    }

    fn sign(&self, data: &Value) -> String {
        self.sign_as("JWT", data)
    }

    fn sign_as(&self, typ: &str, data: &Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(json!({"alg":"EdDSA","typ":typ}).to_string());
        let body = URL_SAFE_NO_PAD.encode(data.to_string());
        let payload = format!("{header}.{body}");
        let signature = self.signer.sign(payload.as_bytes());
        format!("{payload}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
    }

    fn request(&self, token: &str, lease: Option<&str>, expected: u16) -> Value {
        self.request_for(token, ID, lease, expected)
    }

    fn request_for(&self, token: &str, id: &str, lease: Option<&str>, expected: u16) -> Value {
        let (verb, suffix, body) = match lease {
            Some(lease) => ("POST", String::new(), json!({"lease":lease}).to_string()),
            None => ("GET", format!("/{id}"), String::new()),
        };
        self.http(
            "runtime.sock",
            token,
            verb,
            &format!("/v1/sandboxes{suffix}"),
            &body,
            expected,
        )
    }

    fn http(
        &self,
        socket: &str,
        token: &str,
        verb: &str,
        path: &str,
        body: &str,
        expected: u16,
    ) -> Value {
        let mut sock = UnixStream::connect(self.dir.path().join(socket)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write!(sock,"{verb} {path} HTTP/1.1\r\nHost: runtime\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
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
    let (_dir, vm) = engine("exit 1");
    let server = Server::new(vm);
    let data = claims();
    let signed = server.sign(&data);
    server.request("wrong", Some(&signed), 401);
    server.request("wrong", None, 401);
    for (key, val) in [
        ("aud", json!("other")),
        ("repository", json!("../outside")),
        ("command", json!("")),
        ("exp", json!(0)),
        ("iat", json!(data["iat"].as_u64().unwrap() + 30)),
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
fn waits_for_a_nearby_signed_issue_time_before_admission() {
    let (_dir, vm) = engine("exit 1");
    let server = Server::new(vm);
    let mut data = claims();
    let start = data["iat"].as_u64().unwrap() + 2;
    data["iat"] = json!(start);
    server.request(TOKEN, Some(&server.sign(&data)), 200);
    assert!(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            >= start
    );
    assert_eq!(server.wait()["exit_code"], 125);
}

#[test]
fn retries_cannot_reexecute_or_replace_a_failed_launch() {
    let (_dir, vm) = engine("exit 1");
    let mut server = Server::new(vm);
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

fn engine(script: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    let vm = dir.path().join("machine");
    fs::write(
        &vm,
        format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'smolvm 1.41.0'; exit 0; fi\nevents=${{0%/*}}\n{script}\n"),
    )
    .unwrap();
    fs::set_permissions(&vm, fs::Permissions::from_mode(0o700)).unwrap();
    (dir, vm)
}

fn fake_machine() -> (TempDir, PathBuf) {
    engine(
        r#"
if [ "$1" = machine ]; then
  printf '%s\n' "$PPID" >>"$events/invocations"
  printf 'workspace data\n' >storage.raw
  cat >/dev/null
  "$SMOLVM_BOOT_BINARY" _boot-vm-owned fake-config fake-token
  exit $?
fi
printf '%s\n' "$$" >>"$events/boots"
for i in $(seq 1 150); do
  test -f "$events/finish" && break
  sleep 0.1
done
printf 'ap:guest-ready\n' >&2
printf 'ran once\n'
"#,
    )
}

fn wait_for_invocations(server: &Server, count: usize) -> Vec<i32> {
    wait_for_pids(&server.events.join("invocations"), count)
}

fn wait_for_pids(path: &Path, count: usize) -> Vec<i32> {
    let start = Instant::now();
    loop {
        match fs::read_to_string(path) {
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
fn reserve_ignores_unpublished_claims_without_deleting_unfamiliar_files() {
    let (_dir, vm) = engine("exit 1");
    let mut server = Server::new(vm);
    let pending = server.dir.path().join("pending/unfamiliar");
    fs::create_dir(&pending).unwrap();
    fs::write(pending.join("claim"), b"{\"jti\":").unwrap();
    server.restart();
    assert_eq!(fs::read(pending.join("claim")).unwrap(), b"{\"jti\":");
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
    assert!(job(&server).join("engine/storage.raw").is_file());
    fs::File::create(server.events.join("finish")).unwrap();
    let result = server.wait();
    assert_clean(&job(&server));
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
        fs::File::create(server.events.join("finish")).unwrap();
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

fn one_slot(vm: PathBuf) -> Server {
    Server::with_config(json!({"host_id":"lab","smolvm":vm,"max_cpus":1,"max_memory_mib":512}))
}

fn job(server: &Server) -> PathBuf {
    server.dir.path().join("jobs").join(ID)
}

fn assert_clean(job: &Path) {
    let state = job.join("engine");
    assert_eq!(
        fs::metadata(&state).unwrap().permissions().mode() & 0o777,
        0o500
    );
    assert_eq!(fs::read_dir(state).unwrap().count(), 0);
    assert!(job.join("result").is_file());
}

#[test]
fn failed_engine_exec_releases_the_reservation() {
    let (_dir, vm) = engine("exit 1");
    let mut server = one_slot(vm.clone());
    fs::set_permissions(&vm, fs::Permissions::from_mode(0o600)).unwrap();
    let signed = server.sign(&claims());
    server.request(TOKEN, Some(&signed), 200);
    assert_eq!(server.wait()["stderr"], "sandbox failed to start");
    fs::set_permissions(&vm, fs::Permissions::from_mode(0o700)).unwrap();
    server.restart();
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "exited"
    );
    server.request(TOKEN, Some(&server.sign(&workload(2, 1, 512))), 200);
    assert_eq!(server.wait_for(&format!("{:032x}", 2))["exit_code"], 125);
}

#[test]
fn subsecond_lease_releases_the_reservation_without_invoking_the_engine() {
    let (_dir, vm) = engine("touch \"$events/invoked\"; exit 1");
    let server = one_slot(vm);
    while UNIX_EPOCH.elapsed().unwrap().subsec_millis() > 100 {
        sleep(Duration::from_millis(10));
    }
    let mut data = claims();
    data["exp"] = json!(data["iat"].as_u64().unwrap() + 1);
    server.request(TOKEN, Some(&server.sign(&data)), 200);
    assert_eq!(server.wait()["exit_code"], 125);
    assert!(!server.events.join("invoked").exists());
    server.request(TOKEN, Some(&server.sign(&workload(2, 1, 512))), 200);
    assert_eq!(server.wait_for(&format!("{:032x}", 2))["exit_code"], 125);
    assert!(server.events.join("invoked").exists());
}

#[test]
fn unfinished_handoff_without_a_boot_releases_capacity_and_keeps_replay_record() {
    let (_dir, vm) = engine("touch \"$events/invoked\"; exit 1");
    let mut server = one_slot(vm);
    let signed = server.sign(&claims());
    server.request(TOKEN, Some(&signed), 200);
    server.wait();
    fs::remove_file(job(&server).join("result")).unwrap();
    let invoked = server.events.join("invoked");
    fs::remove_file(&invoked).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_ap-runtime"))
        .arg(server.dir.path())
        .args(["supervise", ID])
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(!invoked.exists());
    assert_eq!(server.wait()["stderr"], "sandbox failed to start");
    fs::remove_file(job(&server).join("result")).unwrap();
    server.restart();
    assert_eq!(server.wait()["stderr"], "sandbox supervisor lost");
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "exited"
    );
    assert!(!invoked.exists());
    server.request(TOKEN, Some(&server.sign(&workload(2, 1, 512))), 200);
    assert_eq!(server.wait_for(&format!("{:032x}", 2))["exit_code"], 125);
}

#[test]
fn host_boot_change_finalizes_outstanding_claims_without_reopening_authorization() {
    let (_dir, vm) = engine("exit 1");
    let mut server = one_slot(vm);
    let data = claims();
    let signed = server.sign(&data);
    server.request(TOKEN, Some(&signed), 200);
    server.wait();
    let claim_path = job(&server).join("claim");
    let mut prior: Value = serde_json::from_slice(&fs::read(&claim_path).unwrap()).unwrap();
    assert_ne!(prior["boot"], "00000000-0000-0000-0000-000000000000");
    prior["boot"] = json!("00000000-0000-0000-0000-000000000000");
    fs::write(claim_path, prior.to_string()).unwrap();
    fs::remove_file(job(&server).join("result")).unwrap();
    server.restart();
    assert_eq!(
        server.wait()["stderr"],
        "sandbox interrupted by host restart"
    );
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "exited"
    );
    let mut changed = data;
    changed["command"] = json!("different");
    server.request(TOKEN, Some(&server.sign(&changed)), 409);
    server.request(TOKEN, Some(&server.sign(&workload(2, 1, 512))), 200);
    assert_eq!(server.wait_for(&format!("{:032x}", 2))["exit_code"], 125);
}

#[test]
fn lost_supervisor_does_not_release_a_live_vm_or_extend_its_deadline() {
    let (_dir, vm) = fake_machine();
    let mut server = one_slot(vm);
    let mut data = claims();
    let exp = data["iat"].as_u64().unwrap() + 6;
    data["exp"] = json!(exp);
    let signed = server.sign(&data);
    let next = server.sign(&workload(2, 1, 512));
    server.request(TOKEN, Some(&signed), 200);
    let pid = wait_for_invocations(&server, 1)[0];
    wait_for_pids(&server.events.join("boots"), 1);
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    server.restart();
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "running"
    );
    server.request(TOKEN, Some(&next), 503);
    assert_eq!(server.wait()["stderr"], "compute lease expired");
    assert!(UNIX_EPOCH.elapsed().unwrap().as_millis() < (u128::from(exp) + 1) * 1000);
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "exited"
    );
    let mut expired = workload(3, 1, 512);
    expired["iat"] = data["iat"].clone();
    expired["exp"] = json!(exp);
    server.request(TOKEN, Some(&server.sign(&expired)), 403);
    assert_eq!(wait_for_invocations(&server, 1), vec![pid]);
    assert_clean(&job(&server));
    fs::File::create(server.events.join("finish")).unwrap();
    server.request(TOKEN, Some(&next), 200);
    assert_eq!(server.wait_for(&format!("{:032x}", 2))["exit_code"], 0);
}

#[test]
fn lost_supervisor_cleans_a_stopped_cli_before_boot_without_touching_sibling_or_cache() {
    let (_dir, vm) = engine(
        r#"
if [ "$1" = machine ]; then
  printf 'workspace data\n' >storage.raw
  printf '%s\n' "$$" >>"$events/clis"
  case "$SMOLVM_BOOT_BINARY" in
    */11111111111111111111111111111111/engine-entry)
      kill -STOP "$$"
      touch "$events/resumed";;
  esac
  while [ ! -f "$events/finish" ]; do sleep 0.05; done
fi
"#,
    );
    let mut server = Server::new(vm);
    let signed = server.sign(&claims());
    server.request(TOKEN, Some(&signed), 200);
    let cli = wait_for_pids(&server.events.join("clis"), 1)[0];
    let started = Instant::now();
    while !process_state(cli).trim_start().starts_with('T') {
        assert!(started.elapsed() < Duration::from_secs(5));
        sleep(Duration::from_millis(10));
    }
    let supervisor = child_pid(server.process.id(), |cmd| {
        cmd.get(1..) == Some(&[".", "supervise", ID])
    });
    let cache = server.dir.path().join("public-images/archive");
    fs::write(&cache, "public input").unwrap();
    let id = format!("{:032x}", 2);
    server.request(TOKEN, Some(&server.sign(&workload(2, 1, 512))), 200);
    wait_for_pids(&server.events.join("clis"), 2);
    assert_eq!(unsafe { libc::kill(supervisor as i32, libc::SIGKILL) }, 0);
    server.restart();
    let start = Instant::now();
    while !job(&server).join("result").is_file() {
        assert!(start.elapsed() < Duration::from_secs(5));
        sleep(Duration::from_millis(10));
    }
    assert_clean(&job(&server));
    let status = process_state(cli);
    assert!(status.trim().is_empty() || status.trim_start().starts_with('Z'));
    assert!(!server.events.join("resumed").exists());
    let delayed_boot = Command::new(job(&server).join("engine-entry"))
        .env_clear()
        .env("AP_RUNTIME_SMOLVM", server.events.join("machine"))
        .args(["_boot-vm-owned", "fake-config", "fake-token"])
        .output()
        .unwrap();
    assert!(!delayed_boot.status.success());
    assert!(String::from_utf8_lossy(&delayed_boot.stderr).contains("sandbox already terminated"));
    assert_clean(&job(&server));
    assert_eq!(fs::read_to_string(cache).unwrap(), "public input");
    assert_eq!(
        fs::read_to_string(
            server
                .dir
                .path()
                .join("jobs")
                .join(&id)
                .join("engine/storage.raw")
        )
        .unwrap(),
        "workspace data\n"
    );
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "exited"
    );
    assert_eq!(server.wait()["stderr"], "sandbox supervisor lost");
    fs::File::create(server.events.join("finish")).unwrap();
    server.wait_for(&id);
}

fn process_state(pid: i32) -> String {
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "state="])
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn recovery_retries_pending_cleanup_without_deleting_replacement_state() {
    let (_dir, vm) = fake_machine();
    let mut server = Server::new(vm);
    let signed = server.sign(&claims());
    server.request(TOKEN, Some(&signed), 200);
    wait_for_pids(&server.events.join("boots"), 1);
    let job = job(&server);
    let state = job.join("engine");
    let owned = job.join("temporarily-moved");
    fs::rename(&state, &owned).unwrap();
    fs::create_dir(&state).unwrap();
    fs::write(state.join("foreign"), "preserve").unwrap();
    fs::File::create(server.events.join("finish")).unwrap();
    let start = Instant::now();
    while !job.join("pending-result").is_file() {
        assert!(start.elapsed() < Duration::from_secs(5));
        sleep(Duration::from_millis(10));
    }
    server.restart();
    assert_eq!(server.request(TOKEN, None, 500), Value::Null);
    assert_eq!(
        fs::read_to_string(state.join("foreign")).unwrap(),
        "preserve"
    );
    assert!(owned.join("storage.raw").is_file());
    assert!(!job.join("result").exists());
    fs::rename(&state, job.join("replacement")).unwrap();
    fs::rename(owned, &state).unwrap();
    server.restart();
    assert_eq!(server.wait()["stdout"], "ran once\n");
    assert_eq!(
        server.request(TOKEN, Some(&signed), 200)["status"],
        "exited"
    );
    assert_clean(&job);
    assert_eq!(
        fs::read_to_string(job.join("replacement/foreign")).unwrap(),
        "preserve"
    );
}

fn real_engine() -> PathBuf {
    fs::canonicalize(env::var_os("AP_SMOLVM").unwrap()).unwrap()
}

fn wait_status(server: &Server, id: &str, status: &str) {
    let start = Instant::now();
    loop {
        let data = server.request_for(TOKEN, id, None, 200);
        if data["status"] == status {
            return;
        }
        assert!(
            data["status"] != "exited" && start.elapsed() < Duration::from_secs(100),
            "{data}"
        );
        sleep(Duration::from_millis(150));
    }
}

fn suspend(server: &Server, id: &str) {
    let now = claims()["iat"].as_u64().unwrap();
    let grant = server.sign_as(
        "ap-suspend+jwt",
        &json!({"sub":id,"aud":"lab","iat":now,"exp":now+30}),
    );
    server.http(
        "runtime.sock",
        TOKEN,
        "POST",
        &format!("/v1/sandboxes/{id}/suspend"),
        &json!({"lease":grant}).to_string(),
        200,
    );
    wait_status(server, id, "suspended");
}

fn workspace(id: &str, previous: Option<&str>, token: &str) -> Value {
    use sha2::{Digest, Sha256};
    let mut data = claims();
    data.as_object_mut().unwrap().remove("command");
    data["sub"] = json!(id);
    data["jti"] = json!(id);
    data["exp"] = json!(data["iat"].as_u64().unwrap() + 160);
    data["workspace"] = json!({"id":ID,"session_id":"cccccccccccccccccccccccccccccccc","project":"octocat","compartment":"lab",
        "token_sha256":format!("{:x}",Sha256::digest(token.as_bytes())),"resume_from":previous});
    data
}

#[test]
#[ignore = "requires AP_SMOLVM and outbound HTTPS"]
fn workspace_tools_follow_the_signed_placement_across_suspend_and_wake() {
    let mut server = Server::new(real_engine());
    let key = "first-session-identity";
    let wake_key = "replacement-session-identity";
    let first = server.sign(&workspace(ID, None, key));
    server.request(TOKEN, Some(&first), 200);
    wait_status(&server, ID, "running");
    server.restart();
    let call = |id: &str, token: &str, tool: &str, args: Value, code: u16| {
        server.http(
            &format!("tools/{id}"),
            token,
            "POST",
            "/v1/tools",
            &json!({"tool":tool,"arguments":args}).to_string(),
            code,
        )
    };
    call(ID, TOKEN, "read", json!({"path":"README"}), 401);
    let read = call(ID, key, "read", json!({"path":"README"}), 200);
    assert_eq!(read["stdout"], "Hello World!\n", "{read}");
    let edit = call(
        ID,
        key,
        "edit",
        json!({"path":"README","oldText":"World","newText":"workspace"}),
        200,
    );
    assert_eq!(edit["exit_code"], 0, "{edit}");
    let hook = call(
        ID,
        key,
        "write",
        json!({"path":".agents/resume","content":"#!/bin/sh\necho resumed >ran\n"}),
        200,
    );
    assert_eq!(hook["exit_code"], 0, "{hook}");
    let run = call(
        ID,
        key,
        "bash",
        json!({"command":"chmod +x .agents/resume; git diff --name-only; echo command >&2; exit 19"}),
        200,
    );
    assert_eq!(
        run,
        json!({"stdout":"README\n","stderr":"command\n","exit_code":19})
    );
    suspend(&server, ID);
    assert!(UnixStream::connect(server.dir.path().join("tools").join(ID)).is_err());
    let next = "22222222222222222222222222222222";
    let wake = server.sign(&workspace(next, Some(ID), wake_key));
    server.request(TOKEN, Some(&wake), 200);
    wait_status(&server, next, "running");
    call(next, key, "read", json!({"path":"README"}), 401);
    let result = call(
        next,
        wake_key,
        "bash",
        json!({"command":"cat README ran"}),
        200,
    );
    assert_eq!(result["stdout"], "Hello workspace!\nresumed\n", "{result}");
    let archive = |id: &str, typ: &str, code| {
        let now = claims()["iat"].as_u64().unwrap();
        let grant = server.sign_as(typ, &json!({"sub":id,"aud":"lab","iat":now,"exp":now+30}));
        server.http(
            "runtime.sock",
            TOKEN,
            "POST",
            &format!("/v1/sandboxes/{id}/archive"),
            &json!({"lease":grant}).to_string(),
            code,
        )
    };
    archive(next, "ap-archive+jwt", 409);
    archive(next, "ap-suspend+jwt", 403);
    suspend(&server, next);
    archive(ID, "ap-archive+jwt", 409);
    let disk = server.dir.path().join("spaces").join(ID).join("vm");
    assert!(disk.is_dir());
    assert_eq!(archive(next, "ap-archive+jwt", 200)["status"], "archived");
    assert!(!disk.exists());
    assert_eq!(archive(next, "ap-archive+jwt", 200)["status"], "archived");
    assert_eq!(
        server.request(TOKEN, Some(&wake), 200)["status"],
        "archived"
    );
    let third = "33333333333333333333333333333333";
    let stale = server.sign(&workspace(third, Some(next), wake_key));
    server.request(TOKEN, Some(&stale), 200);
    assert_eq!(server.wait_for(third)["exit_code"], 125);
    assert!(!disk.exists());
}

fn child_pid(parent: u32, matches: impl Fn(&[&str]) -> bool) -> u32 {
    let output = Command::new("ps")
        .args(["-ax", "-o", "pid=,ppid=,command="])
        .output()
        .unwrap();
    assert!(output.status.success());
    let output = String::from_utf8_lossy(&output.stdout);
    let children: Vec<u32> = output
        .lines()
        .filter_map(|line| {
            let words: Vec<_> = line.split_whitespace().collect();
            (words.get(1)?.parse::<u32>().ok()? == parent && matches(&words[2..]))
                .then(|| words[0].parse().unwrap())
        })
        .collect();
    let [pid] = children[..] else {
        panic!("expected one matching child of {parent}: {children:?}")
    };
    pid
}

struct Stopped(u32);

impl Stopped {
    fn new(pid: u32) -> Self {
        assert_eq!(
            unsafe { libc::kill(pid.try_into().unwrap(), libc::SIGSTOP) },
            0
        );
        Self(pid)
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        unsafe { libc::kill(self.0.try_into().unwrap(), libc::SIGCONT) };
    }
}

fn vmm_running(server: &Server) -> bool {
    let path = job(server).join("vmm");
    if !path.exists() {
        return false;
    }
    let identity: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let output = Command::new("ps")
        .args(["-p", &identity["pid"].to_string(), "-o", "state=,command="])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let home = server.dir.path().canonicalize().unwrap();
    text.contains("_boot-vm-owned")
        && text.contains(home.to_str().unwrap())
        && !text.trim_start().starts_with('Z')
}

fn public_archive(server: &Server) -> PathBuf {
    let mut archives: Vec<_> = fs::read_dir(server.dir.path().join("public-images"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join("archive.tar"))
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(archives.len(), 1);
    archives.pop().unwrap()
}

fn storage_disk(server: &Server) -> PathBuf {
    let home = job(server).join("engine");
    let cache = if cfg!(target_os = "macos") {
        "Library/Caches"
    } else {
        ".cache"
    };
    let mut disks: Vec<_> = fs::read_dir(home.join(cache).join("smolvm/vms"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join("storage.raw"))
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(disks.len(), 1);
    disks.pop().unwrap()
}

fn wait_for_vmm(server: &Server) {
    let start = Instant::now();
    while !vmm_running(server) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "VMM did not start"
        );
        sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "requires AP_SMOLVM and outbound HTTPS"]
fn real_vmm_obeys_lease_deadline_with_both_supervisor_and_cli_stopped() {
    let server = one_slot(real_engine());
    let mut data = claims();
    let exp = data["iat"].as_u64().unwrap() + 13;
    data["exp"] = json!(exp);
    data["command"] = json!("sleep 60");
    let signed = server.sign(&data);
    let next = server.sign(&workload(2, 1, 512));
    server.request(TOKEN, Some(&signed), 200);
    wait_for_vmm(&server);
    let disk = storage_disk(&server);
    assert!(fs::metadata(&disk).unwrap().len() > 0);
    let archive = public_archive(&server);
    let archive_identity = fs::metadata(&archive).unwrap();
    let supervisor = child_pid(server.process.id(), |cmd| {
        cmd.get(1..) == Some(&[".", "supervise", ID])
    });
    let cli = child_pid(supervisor, |cmd| cmd.get(1..3) == Some(&["machine", "run"]));
    let stopped_supervisor = Stopped::new(supervisor);
    let stopped_cli = Stopped::new(cli);
    server.request(TOKEN, Some(&next), 503);
    sleep(
        (UNIX_EPOCH + Duration::from_secs(exp - 1))
            .duration_since(SystemTime::now())
            .unwrap(),
    );
    assert!(vmm_running(&server));
    assert_eq!(server.wait()["stderr"], "compute lease expired");
    assert!(UNIX_EPOCH.elapsed().unwrap().as_millis() < (u128::from(exp) + 1) * 1000);
    assert!(!vmm_running(&server));
    assert_clean(&job(&server));
    assert!(!disk.exists());
    server.request(TOKEN, Some(&next), 200);
    drop((stopped_cli, stopped_supervisor));
    assert_eq!(server.wait_for(&format!("{:032x}", 2))["exit_code"], 17);
    assert_clean(&job(&server));
    assert_eq!(public_archive(&server), archive);
    let reused = fs::metadata(archive).unwrap();
    assert_eq!(reused.ino(), archive_identity.ino());
    assert_eq!(
        reused.modified().unwrap(),
        archive_identity.modified().unwrap()
    );
}

#[test]
#[ignore = "requires AP_SMOLVM and outbound HTTPS"]
fn standalone_public_repository_survives_runtime_restart() {
    let mut server = Server::new(real_engine());
    let lease = server.sign(&claims());
    server.request(TOKEN, Some(&lease), 200);
    wait_for_vmm(&server);
    server.restart();
    server.request(TOKEN, Some(&lease), 200);
    assert_eq!(
        server.wait(),
        json!({"sandbox_id":ID,"status":"exited","exit_code":17,"stdout":"Hello World!\n","stderr":"diagnostic\n"})
    );
}
