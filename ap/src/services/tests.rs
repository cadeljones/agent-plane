use super::*;
use crate::hosted::BROKER_HOST_KEY;
use std::os::unix::fs::symlink;

const REPO: &str = "octocat/Hello-World";
const MODEL_FILE: &str = r#"{"pi":"local/model"}"#;
const GUEST: &str = "harnesses/boot/ap-harness-guest";

fn put(root: &Path, name: &str, bytes: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn controls(bundle: &Path) {
    for role in &ROLES[1..] {
        put(bundle, &format!("{role}.tar"), role);
    }
}

fn runtime(bundle: &Path) {
    put(bundle, "ap-runtime", "runtime");
    put(bundle, GUEST, "guest");
    put(bundle, "harnesses/pi.tar", "pi archive");
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn lab() -> tempfile::TempDir {
    tempfile::tempdir_in("/tmp").unwrap()
}

fn settings(dir: &Path, role: &str) -> Value {
    serde_json::from_slice(&fs::read(dir.join(role).join("config/settings.json")).unwrap()).unwrap()
}

#[test]
fn install_rejects_invalid_hosted_model_manifests() {
    let lab = lab();
    let bundle = lab.path().join("bundle");
    let root = lab.path().join("cluster");
    fs::create_dir(&root).unwrap();
    controls(&bundle);
    runtime(&bundle);
    for invalid in [
        "{}".to_string(),
        r#"["valid","valid"]"#.to_string(),
        r#"{"pi":null,"claude":"valid"}"#.to_string(),
        r#"{"pi":5}"#.to_string(),
        r#"{"pi":""}"#.to_string(),
        r#"{"pi":"model with spaces"}"#.to_string(),
        r#"{"pi":"model\n"}"#.to_string(),
        r#"{"pi":"/model"}"#.to_string(),
        r#"{"pi":"m\u00f6del"}"#.to_string(),
        r#"{"pi":"first","pi":"second"}"#.to_string(),
        r#"{"pi":"valid","other":"valid"}"#.to_string(),
        json!({"pi":"a".repeat(201)}).to_string(),
    ] {
        put(&bundle, "hosted.json", &invalid);
        let err = Services::install(&root, &bundle, REPO, None).err().unwrap();
        assert!(err.to_string().contains("hosted.json"), "{err:#}");
        assert!(!root.join("services").exists());
    }
    fs::remove_file(bundle.join("hosted.json")).unwrap();
    symlink("missing.json", bundle.join("hosted.json")).unwrap();
    assert!(Services::install(&root, &bundle, REPO, None).is_err());
}

#[test]
fn install_shares_a_unique_host_key_only_with_local_broker_and_runtime() {
    let lab = lab();
    let bundle = lab.path().join("bundle");
    controls(&bundle);
    runtime(&bundle);
    put(&bundle, "harnesses/claude.tar", "claude archive");
    let mut previous_key = None;
    for models in [
        json!({"pi":"local/model"}),
        json!({"pi":"a".repeat(200),"claude":"claude-sonnet-4-6"}),
        json!({}),
    ] {
        if models.as_object().unwrap().is_empty() {
            fs::remove_file(bundle.join("hosted.json")).unwrap();
            fs::remove_dir_all(bundle.join("harnesses")).unwrap();
        } else {
            put(&bundle, "hosted.json", &models.to_string());
        }
        let home = tempfile::tempdir_in(lab.path()).unwrap();
        let root = home.path().join("cluster");
        fs::create_dir(&root).unwrap();
        let services = Services::install(&root, &bundle, REPO, None).unwrap();
        let spec = services.job(3, Uuid::new_v4());
        let dir = services.dir;
        let enabled = !models["pi"].is_null();
        assert_eq!(spec.to_string().contains("/tmp/panes.sock"), enabled);
        assert_eq!(
            settings(&dir, "dispatcher")["DISPATCHER_PANE_SOCKET"] == "/tmp/panes.sock",
            enabled
        );
        let client: Value =
            serde_json::from_slice(&fs::read(dir.join("client.json")).unwrap()).unwrap();
        if enabled {
            assert_eq!(client["models"], models);
        } else {
            assert!(client.get("models").is_none());
        }
        let broker_key = dir.join(BROKER_HOST_KEY);
        let runtime_key = dir.join(RUNTIME_HOST_KEY);
        let broker = settings(&dir, "broker");
        if models["pi"].is_null() {
            assert!(broker["BROKER_HOST_KEY_FILE"].is_null());
            assert!(broker["BROKER_PI_MODEL"].is_null());
            assert!(broker["BROKER_CLAUDE_MODEL"].is_null());
            assert!(!broker_key.exists());
            assert!(!dir.join("runtime/harnesses").exists());
            continue;
        }
        let key = fs::read_to_string(&broker_key).unwrap();
        assert_eq!(key, fs::read_to_string(&runtime_key).unwrap());
        assert_eq!(key.len(), 64);
        assert!(
            key.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_ne!(previous_key.replace(key.clone()), Some(key.clone()));
        assert_eq!(mode(&broker_key), 0o600);
        assert_eq!(mode(&runtime_key), 0o600);
        assert_eq!(broker["BROKER_HOST_KEY_FILE"], "/config/host.key");
        assert_eq!(broker["BROKER_PI_MODEL"], models["pi"]);
        assert_eq!(broker["BROKER_CLAUDE_MODEL"], models["claude"]);
        let guest = dir.join("runtime").join(GUEST);
        assert_eq!(mode(&guest), 0o700);
        assert_eq!(fs::read_to_string(guest).unwrap(), "guest");
        assert_eq!(
            fs::read_to_string(dir.join("runtime/harnesses/pi.tar")).unwrap(),
            "pi archive"
        );
        let claude = dir.join("runtime/harnesses/claude.tar");
        if models["claude"].is_null() {
            assert!(!claude.exists());
        } else {
            assert_eq!(fs::read_to_string(claude).unwrap(), "claude archive");
        }
        for role in ["dispatcher", "provisioner", "broker"] {
            assert!(!settings(&dir, role).to_string().contains(&key));
        }
        for role in ["dispatcher", "provisioner"] {
            assert_eq!(
                fs::read_dir(dir.join(role).join("config")).unwrap().count(),
                2
            );
        }
    }
}

#[test]
fn worker_installs_required_remote_assets_and_refuses_enrollment_changes() {
    let lab = lab();
    let control = lab.path().join("control");
    let cluster = control.join("cluster");
    let bundle = lab.path().join("bundle");
    fs::create_dir_all(&cluster).unwrap();
    put(&bundle, "hosted.json", MODEL_FILE);
    controls(&bundle);
    let worker = serde_json::from_value(json!({
        "host":"worker.local","port":22,"user":"worker","identity":"/key",
        "known_hosts":"/hosts","ap":"/bin/ap","home":"/home/worker/plane","bundle":"/release"
    }))
    .unwrap();
    let services = Services::install(&cluster, &bundle, REPO, Some(worker)).unwrap();
    assert!(!services.dir.join("ap-runtime").exists());
    assert!(!services.dir.join("runtime/harnesses").exists());
    let enrollment = Enrollment::load(&services.dir, BROKER_HOST_KEY).unwrap();
    let wire = serde_json::to_vec(&enrollment).unwrap();
    let receive = || Enrollment::decode(&wire).unwrap();
    let remote = lab.path().join("remote");
    let worker_bundle = lab.path().join("worker-bundle");
    fs::create_dir(&remote).unwrap();
    put(&worker_bundle, "ap-runtime", "runtime");
    put(&worker_bundle, GUEST, "guest");
    put(&worker_bundle, "harnesses/claude.tar", "wrong archive");
    let error = Services::worker(&remote, &worker_bundle, receive())
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("missing bundle file harnesses/pi.tar")
    );
    assert!(!remote.join("services").exists());
    symlink("claude.tar", worker_bundle.join("harnesses/pi.tar")).unwrap();
    let error = Services::worker(&remote, &worker_bundle, receive())
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("invalid bundle file harnesses/pi.tar")
    );
    fs::remove_file(worker_bundle.join("harnesses/pi.tar")).unwrap();
    put(&worker_bundle, "harnesses/pi.tar", "pi archive");
    let worker = Services::worker(&remote, &worker_bundle, receive()).unwrap();
    fs::remove_dir_all(&worker_bundle).unwrap();
    worker.verify_worker(&receive()).unwrap();
    assert_eq!(
        fs::read(worker.dir.join(RUNTIME_HOST_KEY)).unwrap(),
        fs::read(services.dir.join(BROKER_HOST_KEY)).unwrap()
    );
    assert_eq!(mode(&worker.dir.join(RUNTIME_HOST_KEY)), 0o600);
    assert_eq!(mode(&worker.dir.join("runtime").join(GUEST)), 0o700);
    assert!(!worker.dir.join("runtime/harnesses/claude.tar").exists());
    for (field, replacement) in [
        ("host_key", json!("0".repeat(64))),
        ("models", json!({"pi":"different/model"})),
    ] {
        let mut input: Value = serde_json::from_slice(&wire).unwrap();
        input["hosted"][field] = replacement;
        let different = Enrollment::decode(&serde_json::to_vec(&input).unwrap()).unwrap();
        assert_eq!(
            worker.verify_worker(&different).unwrap_err().to_string(),
            "refusing to change existing enrollment"
        );
    }
    let mut legacy = receive();
    legacy.hosted = None;
    assert!(worker.verify_worker(&legacy).is_err());
    let legacy_root = lab.path().join("legacy");
    fs::create_dir(&legacy_root).unwrap();
    put(&worker_bundle, "ap-runtime", "runtime");
    let legacy_wire = serde_json::to_vec(&legacy).unwrap();
    assert!(
        !std::str::from_utf8(&legacy_wire)
            .unwrap()
            .contains("hosted")
    );
    let legacy_worker = Services::worker(
        &legacy_root,
        &worker_bundle,
        Enrollment::decode(&legacy_wire).unwrap(),
    )
    .unwrap();
    legacy_worker.verify_worker(&legacy).unwrap();
    assert!(!legacy_worker.dir.join("runtime/harnesses").exists());
    assert!(legacy_worker.verify_worker(&receive()).is_err());
}
