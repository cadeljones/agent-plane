#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::dbg_macro)]

use ed25519_dalek::{
    SigningKey,
    pkcs8::{DecodePrivateKey, EncodePublicKey},
};
use serde_json::json;
use std::{
    fs::{self, Permissions},
    io,
    net::TcpListener,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn ap_bin() -> &'static str {
    env!("CARGO_BIN_EXE_ap")
}

fn reserve_loopback_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral loopback port");
    listener.local_addr().unwrap().port()
}

fn write_executable(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("write script");
    fs::set_permissions(&path, Permissions::from_mode(0o700)).expect("chmod script");
    path
}

#[allow(unsafe_code)]
fn pid_alive(pid: i32) -> bool {
    // SAFETY: `kill(pid, 0)` only probes process existence without delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct PidGuard(Option<i32>);

impl Drop for PidGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            // SAFETY: `pid` is the PID of a test-spawned process tracked by `PidGuard`.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }
}

fn walk_contains_nomad(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.contains("nomad") {
            return true;
        }
        let path = entry.path();
        if path.is_dir() && walk_contains_nomad(&path) {
            return true;
        }
    }
    false
}

#[test]
fn ap_init_creates_private_home_keypair_catalog_manifest_and_unit_without_nomad() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = tmp.path().join("appliance-home");

    let out = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init");
    assert!(
        out.status.success(),
        "ap init failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let home_meta = fs::symlink_metadata(&home).expect("stat home");
    assert!(home_meta.is_dir());
    assert_eq!(home_meta.mode() & 0o777, 0o700);

    let priv_path = home.join("operator-private.pem");
    let pub_path = home.join("operator.pem");
    let token_path = home.join("operator.token");

    assert_eq!(
        fs::symlink_metadata(&priv_path).unwrap().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::symlink_metadata(&token_path).unwrap().mode() & 0o777,
        0o600
    );

    let priv_pem = fs::read_to_string(&priv_path).unwrap();
    let pub_pem = fs::read_to_string(&pub_path).unwrap();
    let token = fs::read_to_string(&token_path).unwrap();
    assert!(token.trim().len() >= 32);

    let signing =
        SigningKey::from_pkcs8_pem(priv_pem.trim()).expect("valid PKCS#8 Ed25519 private key");
    let derived_pub = signing
        .verifying_key()
        .to_public_key_pem(Default::default())
        .unwrap();
    assert_eq!(pub_pem.trim(), derived_pub.trim());

    let catalog = home.join("catalog");
    assert!(
        catalog.join(".git").is_dir(),
        "catalog should be a git repo"
    );
    let projects_yml = fs::read_to_string(catalog.join("projects.yml")).unwrap();
    assert!(projects_yml.contains("owner: \"*\""));
    assert!(projects_yml.contains("visibility: public"));
    assert!(projects_yml.contains("name: scratch"));
    let default_tpl = fs::read_to_string(catalog.join("templates/default.yml")).unwrap();
    assert!(default_tpl.contains("name: default"));

    let git_log = Command::new("git")
        .args(["-C", catalog.to_str().unwrap(), "log", "-1", "--oneline"])
        .output()
        .expect("git log on starter catalog");
    assert!(
        git_log.status.success(),
        "git log failed: {}",
        String::from_utf8_lossy(&git_log.stderr)
    );

    let manifest_path = home.join("daemon/services.json");
    assert_eq!(
        fs::symlink_metadata(&manifest_path).unwrap().mode() & 0o777,
        0o600
    );
    let manifest_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    assert!(manifest_json["services"].is_array());

    #[cfg(target_os = "macos")]
    let unit_path = home.join("daemon/dev.agent-plane.daemon.plist");
    #[cfg(target_os = "linux")]
    let unit_path = home.join("daemon/agent-plane-daemon.service");

    assert!(
        unit_path.is_file(),
        "missing OS service unit at {}",
        unit_path.display()
    );
    assert_eq!(
        fs::symlink_metadata(&unit_path).unwrap().mode() & 0o777,
        0o600
    );
    let unit_content = fs::read_to_string(&unit_path).unwrap();
    assert!(unit_content.contains("daemon"));
    assert!(unit_content.contains(home.canonicalize().unwrap().to_str().unwrap()));

    assert!(!home.join("cluster").exists());
    assert!(!walk_contains_nomad(&home));

    let out2 = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run second ap init");
    assert!(out2.status.success());
    assert_eq!(fs::read_to_string(&priv_path).unwrap(), priv_pem);
    assert_eq!(fs::read_to_string(&pub_path).unwrap(), pub_pem);
    assert_eq!(fs::read_to_string(&token_path).unwrap(), token);
}

#[test]
fn ap_init_with_bundle_populates_daemon_manifest() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = tmp.path().join("home");
    let bundle = tmp.path().join("bundle");
    fs::create_dir(&bundle).unwrap();
    fs::write(
        bundle.join("services.json"),
        serde_json::to_vec_pretty(&json!({
            "services": [
                {
                    "name": "dispatcher",
                    "command": "/bin/sleep",
                    "args": ["60"],
                    "version": "1.2.3"
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let out = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--bundle",
            bundle.to_str().unwrap(),
            "--no-register",
        ])
        .output()
        .expect("run ap init --bundle");
    assert!(
        out.status.success(),
        "ap init --bundle failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(home.join("daemon/services.json")).unwrap()).unwrap();
    assert_eq!(manifest["services"][0]["name"], "dispatcher");
    assert_eq!(manifest["services"][0]["version"], "1.2.3");
    assert!(!walk_contains_nomad(&home));
}

fn health_server_script(
    port: u16,
    status_code: u16,
    body: &str,
    detached_pid_file: Option<&Path>,
) -> String {
    let detach_block = match detached_pid_file {
        Some(pid_file) => format!(
            concat!(
                "p = subprocess.Popen(['/bin/sleep', '60'], start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\n",
                "with open({:?}, 'w') as f:\n",
                "    f.write(str(p.pid))\n",
            ),
            pid_file.to_str().unwrap()
        ),
        None => String::new(),
    };
    format!(
        concat!(
            "#!/usr/bin/env python3\n",
            "import http.server, socketserver, subprocess\n",
            "{detach_block}",
            "class ReusableTCPServer(socketserver.TCPServer):\n",
            "    allow_reuse_address = True\n",
            "class Handler(http.server.BaseHTTPRequestHandler):\n",
            "    def do_GET(self):\n",
            "        self.send_response({status_code})\n",
            "        self.end_headers()\n",
            "        self.wfile.write({body:?}.encode('utf-8'))\n",
            "    def log_message(self, format, *args):\n",
            "        pass\n",
            "with ReusableTCPServer(('127.0.0.1', {port}), Handler) as httpd:\n",
            "    httpd.serve_forever()\n",
        ),
        detach_block = detach_block,
        status_code = status_code,
        body = body,
        port = port,
    )
}

#[test]
fn ap_daemon_and_upgrade_succeeds_rolls_back_on_broken_healthcheck_and_leaves_detached_process_alive()
 {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = tmp.path().join("home");
    let scripts_dir = tmp.path().join("scripts");
    fs::create_dir(&scripts_dir).unwrap();

    let init_out = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init");
    assert!(
        init_out.status.success(),
        "ap init failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    let port = reserve_loopback_port();
    let detached_pid_file = tmp.path().join("detached.pid");

    let v1_script = write_executable(
        &scripts_dir,
        "svc_v1.py",
        &health_server_script(port, 200, "v1", Some(&detached_pid_file)),
    );
    let v2_script = write_executable(
        &scripts_dir,
        "svc_v2.py",
        &health_server_script(port, 200, "v2", None),
    );
    let broken_script = write_executable(
        &scripts_dir,
        "svc_broken.py",
        &health_server_script(port, 500, "broken", None),
    );

    let health_url = format!("http://127.0.0.1:{port}/health");
    let v1_manifest = json!({
        "services": [
            {
                "name": "dispatcher",
                "command": v1_script.to_str().unwrap(),
                "args": [],
                "version": "1.0.0",
                "health": {
                    "type": "http",
                    "url": health_url
                }
            }
        ]
    });
    let manifest_path = home.join("daemon/services.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&v1_manifest).unwrap(),
    )
    .unwrap();
    fs::set_permissions(&manifest_path, Permissions::from_mode(0o600)).unwrap();

    let daemon_child = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "daemon"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn ap daemon");
    let mut daemon_guard = ChildGuard(Some(daemon_child));

    let socket = home.join("daemon/daemon.sock");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if socket.exists() && detached_pid_file.exists() {
            let status_out = Command::new(ap_bin())
                .args(["--home", home.to_str().unwrap(), "status"])
                .output()
                .expect("run ap status");
            let stdout = String::from_utf8_lossy(&status_out.stdout);
            if status_out.status.success()
                && stdout.contains("dispatcher")
                && stdout.contains("health=Healthy")
                && stdout.contains("version=1.0.0")
            {
                break;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }

    let detached_pid: i32 = fs::read_to_string(&detached_pid_file)
        .unwrap_or_else(|e| {
            let log = fs::read_to_string(home.join("daemon/logs/dispatcher.log"))
                .unwrap_or_else(|le| format!("<no log: {le}>"));
            panic!(
                "detached.pid missing ({e}); socket exists={}; dispatcher.log={log}",
                socket.exists()
            );
        })
        .trim()
        .parse()
        .expect("valid detached PID");
    let _pid_guard = PidGuard(Some(detached_pid));
    assert!(pid_alive(detached_pid), "detached process should be alive");

    let bundle_v2 = tmp.path().join("bundle-v2");
    fs::create_dir(&bundle_v2).unwrap();
    fs::write(
        bundle_v2.join("services.json"),
        serde_json::to_vec_pretty(&json!({
            "services": [
                {
                    "name": "dispatcher",
                    "command": v2_script.to_str().unwrap(),
                    "args": [],
                    "version": "2.0.0",
                    "health": {
                        "type": "http",
                        "url": health_url
                    }
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let up_v2 = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "upgrade",
            "--bundle",
            bundle_v2.to_str().unwrap(),
            "--timeout-ms",
            "5000",
        ])
        .output()
        .expect("run ap upgrade --bundle");
    assert!(
        up_v2.status.success(),
        "ap upgrade v2 failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&up_v2.stdout),
        String::from_utf8_lossy(&up_v2.stderr)
    );
    assert!(String::from_utf8_lossy(&up_v2.stdout).contains("upgraded dispatcher -> 2.0.0"));
    assert!(
        pid_alive(detached_pid),
        "detached process must survive successful upgrade"
    );

    let status_v2 = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "status"])
        .output()
        .expect("run ap status after v2");
    assert!(status_v2.status.success());
    let status_v2_out = String::from_utf8_lossy(&status_v2.stdout);
    assert!(status_v2_out.contains("version=2.0.0"));
    assert!(status_v2_out.contains("health=Healthy"));

    let broken_manifest = tmp.path().join("broken-manifest.json");
    fs::write(
        &broken_manifest,
        serde_json::to_vec_pretty(&json!({
            "services": [
                {
                    "name": "dispatcher",
                    "command": broken_script.to_str().unwrap(),
                    "args": [],
                    "version": "3.0.0-broken",
                    "health": {
                        "type": "http",
                        "url": health_url
                    }
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let up_broken = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "upgrade",
            "--manifest",
            broken_manifest.to_str().unwrap(),
            "--service",
            "dispatcher",
            "--timeout-ms",
            "1000",
        ])
        .output()
        .expect("run ap upgrade --manifest broken");
    assert!(
        !up_broken.status.success(),
        "broken upgrade must exit non-zero"
    );
    let broken_stderr = String::from_utf8_lossy(&up_broken.stderr);
    assert!(
        broken_stderr.contains("rolled back") && broken_stderr.contains("2.0.0"),
        "expected rollback message in stderr, got: {broken_stderr}"
    );
    assert!(
        pid_alive(detached_pid),
        "detached process must survive failed upgrade + rollback"
    );

    let status_after_rollback = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "status"])
        .output()
        .expect("run ap status after rollback");
    assert!(status_after_rollback.status.success());
    let rollback_out = String::from_utf8_lossy(&status_after_rollback.stdout);
    assert!(
        rollback_out.contains("version=2.0.0") && rollback_out.contains("health=Healthy"),
        "expected rolled-back v2.0.0 healthy, got: {rollback_out}"
    );

    let stop_out = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "stop"])
        .output()
        .expect("run ap stop");
    assert!(
        stop_out.status.success(),
        "ap stop failed: {}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
    if let Some(mut child) = daemon_guard.0.take() {
        let exit = child.wait().expect("wait for daemon exit");
        assert!(exit.success(), "daemon should exit cleanly on stop");
    }
    assert!(
        pid_alive(detached_pid),
        "detached process must survive daemon stop"
    );
}

#[test]
fn ap_init_without_bundle_or_skip_download_fails_loudly_instead_of_writing_empty_services_json() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = tmp.path().join("no-bundle-home");

    let out = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "init", "--no-register"])
        .output()
        .expect("run ap init without bundle or skip-download");
    assert!(
        !out.status.success(),
        "ap init without --bundle or --skip-download must fail loudly instead of silently writing empty services.json; stdout={}, stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--bundle") && stderr.contains("--skip-download"),
        "expected actionable error mentioning --bundle and --skip-download, got: {stderr}"
    );
    assert!(
        !home.join("daemon/services.json").exists(),
        "failed ap init should not leave an empty services.json"
    );

    let empty_bundle = tmp.path().join("empty-bundle");
    fs::create_dir(&empty_bundle).unwrap();
    let home2 = tmp.path().join("empty-bundle-home");
    let out2 = Command::new(ap_bin())
        .args([
            "--home",
            home2.to_str().unwrap(),
            "init",
            "--bundle",
            empty_bundle.to_str().unwrap(),
            "--no-register",
        ])
        .output()
        .expect("run ap init with bundle missing services.json");
    assert!(
        !out2.status.success(),
        "ap init --bundle without services.json must fail loudly; stdout={}, stderr={}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr)
    );
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(
        stderr2.contains("services.json"),
        "expected error mentioning missing services.json, got: {stderr2}"
    );
}

#[test]
fn ap_init_home_supports_start_status_stop_lifecycle_without_appliance_error() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = tmp.path().join("h");

    let init_out = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init");
    assert!(
        init_out.status.success(),
        "ap init failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    let status_before = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "status"])
        .output()
        .expect("run ap status before start");
    assert!(
        status_before.status.success(),
        "ap status on stopped daemon home failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&status_before.stdout),
        String::from_utf8_lossy(&status_before.stderr)
    );
    assert!(
        String::from_utf8_lossy(&status_before.stdout).contains("stopped"),
        "expected stopped status, got: {}",
        String::from_utf8_lossy(&status_before.stdout)
    );

    let stop_before = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "stop"])
        .output()
        .expect("run ap stop before start");
    assert!(
        stop_before.status.success(),
        "ap stop on stopped daemon home should be idempotent: stderr={}",
        String::from_utf8_lossy(&stop_before.stderr)
    );

    let start_out = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "start"])
        .output()
        .expect("run ap start");
    assert!(
        start_out.status.success(),
        "ap start on daemon home failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&start_out.stdout),
        String::from_utf8_lossy(&start_out.stderr)
    );

    let status_running = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "status"])
        .output()
        .expect("run ap status while running");
    assert!(
        status_running.status.success(),
        "ap status while running failed: stderr={}",
        String::from_utf8_lossy(&status_running.stderr)
    );
    let running_stdout = String::from_utf8_lossy(&status_running.stdout);
    assert!(
        running_stdout.contains("daemon pid=") && running_stdout.contains("state=running"),
        "expected running daemon status, got: {running_stdout}"
    );

    let start_again = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "start"])
        .output()
        .expect("run second ap start");
    assert!(
        start_again.status.success(),
        "second ap start should be idempotent: stderr={}",
        String::from_utf8_lossy(&start_again.stderr)
    );

    let stop_out = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "stop"])
        .output()
        .expect("run ap stop");
    assert!(
        stop_out.status.success(),
        "ap stop failed: stderr={}",
        String::from_utf8_lossy(&stop_out.stderr)
    );

    let status_after = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "status"])
        .output()
        .expect("run ap status after stop");
    assert!(status_after.status.success());
    assert!(
        String::from_utf8_lossy(&status_after.stdout).contains("stopped"),
        "expected stopped status after stop, got: {}",
        String::from_utf8_lossy(&status_after.stdout)
    );
}

#[test]
fn ap_init_writes_client_json_and_matching_starter_route_and_new_accepts_shorthand() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = tmp.path().join("client-config-home");

    let init_out = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init");
    assert!(
        init_out.status.success(),
        "ap init failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    let client_json_path = home.join("client.json");
    assert!(
        client_json_path.is_file(),
        "ap init must write client.json"
    );
    assert_eq!(
        fs::symlink_metadata(&client_json_path).unwrap().mode() & 0o777,
        0o600
    );
    let client_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_json_path).unwrap()).unwrap();
    assert_eq!(client_json["dispatcher_url"], "http://127.0.0.1:4040");
    assert_eq!(client_json["broker_url"], "http://127.0.0.1:4060");
    assert_eq!(client_json["project"], "scratch");
    assert_eq!(client_json["compartment"], "personal");
    assert_eq!(client_json["repository"], "scratch");

    let default_tpl = fs::read_to_string(home.join("catalog/templates/default.yml")).unwrap();
    assert!(
        default_tpl.contains("routes: [claude]"),
        "starter default.yml should reference route `claude` matching README quickstart: {default_tpl}"
    );

    let sessions_out = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "sessions"])
        .output()
        .expect("run ap sessions");
    let sessions_stderr = String::from_utf8_lossy(&sessions_out.stderr);
    assert!(
        !sessions_stderr.contains("opening client.json"),
        "ap sessions should load client.json instead of failing to open it: {sessions_stderr}"
    );

    let help_out = Command::new(ap_bin())
        .args(["--home", home.to_str().unwrap(), "--help"])
        .output()
        .expect("run ap --help");
    let help_stdout = String::from_utf8_lossy(&help_out.stdout);
    assert!(
        !help_stdout.contains("No local plane configured yet"),
        "ap --help should recognize initialized home: {help_stdout}"
    );

    let new_shorthand = Command::new(ap_bin())
        .current_dir(tmp.path())
        .args(["--home", home.to_str().unwrap(), "new", "claude"])
        .output()
        .expect("run ap new claude");
    let new_stderr = String::from_utf8_lossy(&new_shorthand.stderr);
    assert!(
        !new_stderr.contains("unexpected argument 'claude'"),
        "ap new claude should accept positional harness shorthand: {new_stderr}"
    );
    assert!(
        !new_stderr.contains("opening client.json"),
        "ap new claude should load client.json: {new_stderr}"
    );
}

#[test]
fn ap_init_preflights_missing_git_without_creating_partial_home() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = tmp.path().join("no-git-home");
    let empty_bin = tmp.path().join("empty-bin");
    fs::create_dir(&empty_bin).unwrap();

    let out = Command::new(ap_bin())
        .env("PATH", &empty_bin)
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init without git on PATH");
    assert!(
        !out.status.success(),
        "ap init must fail when git is missing from PATH; stdout={}, stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("git is required on PATH"),
        "expected actionable git error, got: {stderr}"
    );
    assert!(
        !home.exists(),
        "failed preflight must not leave a partial home directory behind at {}",
        home.display()
    );
}

#[test]
fn ap_init_bind_writes_and_updates_client_json_preserving_custom_fields() {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = tmp.path().join("bind-client-home");

    // 1. Initial init with a tailnet IPv4 bind must write that IP into client.json.
    let out = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--bind",
            "100.64.0.42",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init --bind 100.64.0.42");
    assert!(
        out.status.success(),
        "ap init --bind 100.64.0.42 failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let client_path = home.join("client.json");
    let client: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    assert_eq!(client["dispatcher_url"], "http://100.64.0.42:4040");
    assert_eq!(client["broker_url"], "http://100.64.0.42:4060");

    // Customize a non-URL field and re-init with IPv6 loopback ::1.
    let mut customized = client.clone();
    customized["project"] = json!("custom-project");
    fs::write(&client_path, serde_json::to_vec_pretty(&customized).unwrap()).unwrap();

    let out_v6 = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--bind",
            "::1",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init --bind ::1");
    assert!(
        out_v6.status.success(),
        "ap init --bind ::1 failed: {}",
        String::from_utf8_lossy(&out_v6.stderr)
    );
    let client_v6: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    assert_eq!(client_v6["dispatcher_url"], "http://[::1]:4040");
    assert_eq!(client_v6["broker_url"], "http://[::1]:4060");
    assert_eq!(
        client_v6["project"], "custom-project",
        "re-init must preserve custom fields in client.json"
    );

    // Re-init with IPv6 tailnet ULA address must bracket IPv6 in URLs.
    let out_ula = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--bind",
            "fd7a:115c:a1e0::1",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init --bind fd7a:115c:a1e0::1");
    assert!(
        out_ula.status.success(),
        "ap init --bind fd7a:115c:a1e0::1 failed: {}",
        String::from_utf8_lossy(&out_ula.stderr)
    );
    let client_ula: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    assert_eq!(client_ula["dispatcher_url"], "http://[fd7a:115c:a1e0::1]:4040");
    assert_eq!(client_ula["broker_url"], "http://[fd7a:115c:a1e0::1]:4060");

    // If the user explicitly pointed dispatcher_url at a remote HTTPS server, re-init must not clobber it.
    let mut remote = client_ula.clone();
    remote["dispatcher_url"] = json!("https://remote.example.com:4040");
    fs::write(&client_path, serde_json::to_vec_pretty(&remote).unwrap()).unwrap();

    let out_keep = Command::new(ap_bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "init",
            "--bind",
            "192.168.4.29",
            "--skip-download",
            "--no-register",
        ])
        .output()
        .expect("run ap init --bind 192.168.4.29");
    assert!(out_keep.status.success());
    let client_keep: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    assert_eq!(
        client_keep["dispatcher_url"], "https://remote.example.com:4040",
        "re-init must not overwrite custom remote dispatcher_url"
    );
    assert_eq!(
        client_keep["broker_url"], "http://192.168.4.29:4060",
        "re-init should still update default local broker_url"
    );
}

#[test]
fn ap_init_and_daemon_health_check_honors_bind_ip_and_blocks_ssrf_hosts() {
    let tmp = tempfile::tempdir().expect("create tempdir");

    // 1. Bundle with loopback health URLs rewritten to private/tailnet --bind IP.
    let bundle_priv = tmp.path().join("bundle-priv");
    fs::create_dir(&bundle_priv).unwrap();
    fs::write(
        bundle_priv.join("services.json"),
        serde_json::to_vec_pretty(&json!({
            "services": [
                {
                    "name": "dispatcher",
                    "command": "/bin/sleep",
                    "args": ["60"],
                    "version": "1.0.0",
                    "health": {
                        "type": "http",
                        "url": "http://127.0.0.1:14041/health"
                    }
                },
                {
                    "name": "broker",
                    "command": "/bin/sleep",
                    "args": ["60"],
                    "version": "1.0.0",
                    "health": {
                        "type": "http",
                        "url": "http://127.0.0.1:14061/health"
                    }
                },
                {
                    "name": "provisioner",
                    "command": "/bin/sleep",
                    "args": ["60"],
                    "version": "1.0.0",
                    "health": {
                        "type": "http",
                        "url": "http://127.0.0.1:14071/health"
                    }
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let home_priv = tmp.path().join("home-priv");
    let out_priv = Command::new(ap_bin())
        .args([
            "--home",
            home_priv.to_str().unwrap(),
            "init",
            "--bind",
            "192.168.4.29",
            "--bundle",
            bundle_priv.to_str().unwrap(),
            "--no-register",
        ])
        .output()
        .expect("run ap init --bind 192.168.4.29 --bundle");
    assert!(
        out_priv.status.success(),
        "ap init --bind 192.168.4.29 --bundle failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&out_priv.stdout),
        String::from_utf8_lossy(&out_priv.stderr)
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(home_priv.join("daemon/services.json")).unwrap()).unwrap();
    let services = manifest["services"].as_array().unwrap();
    let dispatcher = services.iter().find(|s| s["name"] == "dispatcher").unwrap();
    let broker = services.iter().find(|s| s["name"] == "broker").unwrap();
    let provisioner = services
        .iter()
        .find(|s| s["name"] == "provisioner")
        .unwrap();
    assert_eq!(
        dispatcher["health"]["url"],
        "http://192.168.4.29:14041/health"
    );
    assert_eq!(broker["health"]["url"], "http://192.168.4.29:14061/health");
    assert_eq!(
        provisioner["health"]["url"],
        "http://127.0.0.1:14071/health",
        "internal-only services must remain on loopback"
    );

    // 2. Explicit 127.0.0.2 and explicit private/tailnet health URLs must be accepted.
    for (label, bind_ip, health_url) in [
        ("loopback-2", "127.0.0.2", "http://127.0.0.2:4040/health"),
        ("tailnet", "100.64.0.1", "http://100.64.0.1:4040/health"),
        (
            "ula-v6",
            "fd7a:115c:a1e0::1",
            "http://[fd7a:115c:a1e0::1]:4040/health",
        ),
    ] {
        let bdir = tmp.path().join(format!("bundle-{label}"));
        fs::create_dir(&bdir).unwrap();
        fs::write(
            bdir.join("services.json"),
            serde_json::to_vec_pretty(&json!({
                "services": [{
                    "name": "dispatcher",
                    "command": "/bin/sleep",
                    "args": ["60"],
                    "version": "1.0.0",
                    "health": { "type": "http", "url": health_url }
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let hdir = tmp.path().join(format!("home-{label}"));
        let out = Command::new(ap_bin())
            .args([
                "--home",
                hdir.to_str().unwrap(),
                "init",
                "--bind",
                bind_ip,
                "--bundle",
                bdir.to_str().unwrap(),
                "--no-register",
            ])
            .output()
            .expect("run ap init with allowed health URL");
        assert!(
            out.status.success(),
            "expected allowed health URL {health_url} to succeed, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 3. Forbidden SSRF / wildcard / public / link-local health URLs must still fail closed.
    for (idx, bad_url) in [
        "http://169.254.169.254/latest/meta-data/",
        "http://0.0.0.0:4040/health",
        "http://[::]:4040/health",
        "http://8.8.8.8:4040/health",
        "http://evil.example.com:4040/health",
        "https://127.0.0.1:4040/health",
    ]
    .iter()
    .enumerate()
    {
        let bdir = tmp.path().join(format!("bundle-bad-{idx}"));
        fs::create_dir(&bdir).unwrap();
        fs::write(
            bdir.join("services.json"),
            serde_json::to_vec_pretty(&json!({
                "services": [{
                    "name": "dispatcher",
                    "command": "/bin/sleep",
                    "args": ["60"],
                    "version": "1.0.0",
                    "health": { "type": "http", "url": bad_url }
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let hdir = tmp.path().join(format!("home-bad-{idx}"));
        let out = Command::new(ap_bin())
            .args([
                "--home",
                hdir.to_str().unwrap(),
                "init",
                "--bundle",
                bdir.to_str().unwrap(),
                "--no-register",
            ])
            .output()
            .expect("run ap init with forbidden health URL");
        assert!(
            !out.status.success(),
            "forbidden health check URL {bad_url} must be rejected"
        );
    }

    // 4. End-to-end daemon health check + upgrade with --bind ::1 where dispatcher binds strictly to DISPATCHER_BIND_HOST.
    if let Ok(v6_listener) = TcpListener::bind(("::1", 0)) {
        let port = v6_listener.local_addr().unwrap().port();
        drop(v6_listener);

        let scripts_dir = tmp.path().join("v6-scripts");
        fs::create_dir(&scripts_dir).unwrap();
        let bind_aware_server = |body: &str| {
            format!(
                concat!(
                    "#!/usr/bin/env python3\n",
                    "import http.server, os, socket, socketserver\n",
                    "host = os.environ['DISPATCHER_BIND_HOST']\n",
                    "class ReusableTCPServer(socketserver.TCPServer):\n",
                    "    allow_reuse_address = True\n",
                    "    address_family = socket.AF_INET6 if ':' in host else socket.AF_INET\n",
                    "class Handler(http.server.BaseHTTPRequestHandler):\n",
                    "    def do_GET(self):\n",
                    "        self.send_response(200)\n",
                    "        self.end_headers()\n",
                    "        self.wfile.write({body:?}.encode('utf-8'))\n",
                    "    def log_message(self, format, *args):\n",
                    "        pass\n",
                    "with ReusableTCPServer((host, {port}), Handler) as httpd:\n",
                    "    httpd.serve_forever()\n",
                ),
                body = body,
                port = port,
            )
        };
        let v1_script = write_executable(&scripts_dir, "v1.py", &bind_aware_server("v1"));
        let v2_script = write_executable(&scripts_dir, "v2.py", &bind_aware_server("v2"));

        let b1 = tmp.path().join("v6-bundle-1");
        fs::create_dir(&b1).unwrap();
        fs::write(
            b1.join("services.json"),
            serde_json::to_vec_pretty(&json!({
                "services": [{
                    "name": "dispatcher",
                    "command": v1_script.to_str().unwrap(),
                    "args": [],
                    "version": "1.0.0",
                    "health": {
                        "type": "http",
                        "url": format!("http://127.0.0.1:{port}/health")
                    }
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let home_v6 = tmp.path().join("home-v6-live");
        let init_v6 = Command::new(ap_bin())
            .args([
                "--home",
                home_v6.to_str().unwrap(),
                "init",
                "--bind",
                "::1",
                "--bundle",
                b1.to_str().unwrap(),
                "--no-register",
            ])
            .output()
            .expect("run ap init --bind ::1 --bundle");
        assert!(
            init_v6.status.success(),
            "ap init --bind ::1 failed: {}",
            String::from_utf8_lossy(&init_v6.stderr)
        );

        let start_out = Command::new(ap_bin())
            .args(["--home", home_v6.to_str().unwrap(), "start"])
            .output()
            .expect("run ap start");
        assert!(
            start_out.status.success(),
            "ap start failed: {}",
            String::from_utf8_lossy(&start_out.stderr)
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut healthy = false;
        let mut last_status = String::new();
        while Instant::now() < deadline {
            let st = Command::new(ap_bin())
                .args(["--home", home_v6.to_str().unwrap(), "status"])
                .output()
                .expect("run ap status");
            last_status = String::from_utf8_lossy(&st.stdout).into_owned();
            if st.status.success()
                && last_status.contains("dispatcher")
                && last_status.contains("health=Healthy")
            {
                healthy = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        // Test ap upgrade with a generic bundle (127.0.0.1 health URL) preserves ::1 bind & health check!
        let b2 = tmp.path().join("v6-bundle-2");
        fs::create_dir(&b2).unwrap();
        fs::write(
            b2.join("services.json"),
            serde_json::to_vec_pretty(&json!({
                "services": [{
                    "name": "dispatcher",
                    "command": v2_script.to_str().unwrap(),
                    "args": [],
                    "version": "2.0.0",
                    "health": {
                        "type": "http",
                        "url": format!("http://127.0.0.1:{port}/health")
                    }
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let up_out = if healthy {
            Some(
                Command::new(ap_bin())
                    .args([
                        "--home",
                        home_v6.to_str().unwrap(),
                        "upgrade",
                        "--bundle",
                        b2.to_str().unwrap(),
                        "--timeout-ms",
                        "5000",
                    ])
                    .output()
                    .expect("run ap upgrade"),
            )
        } else {
            None
        };

        let _ = Command::new(ap_bin())
            .args(["--home", home_v6.to_str().unwrap(), "stop"])
            .output();

        assert!(
            healthy,
            "dispatcher bound to ::1 never became Healthy; last status: {last_status}"
        );
        let up_out = up_out.unwrap();
        assert!(
            up_out.status.success(),
            "ap upgrade on --bind ::1 home failed: stdout={}, stderr={}",
            String::from_utf8_lossy(&up_out.stdout),
            String::from_utf8_lossy(&up_out.stderr)
        );
    }
}
