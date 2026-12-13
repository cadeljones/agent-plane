use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::unix::fs::{PermissionsExt, symlink},
};

fn cluster() -> Cluster {
    Cluster {
        install: Installation {
            target: Target {
                address: "https://nomad.example".into(),
                namespace: "private".into(),
                node_id: Uuid::new_v4(),
                ca_file: "/ca".into(),
                cert_file: "/cert".into(),
                key_file: "/key".into(),
                token_file: "/token".into(),
            },
            deployment: Uuid::new_v4(),
        },
        client: Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap(),
        token: Uuid::new_v4(),
        user: TaskUser {
            uid: 1010,
            gid: 2020,
            groups: vec![2020, 3030],
            bin: "/usr/bin",
        },
        node: json!({"Datacenter":"other","NodePool":"services"}),
    }
}

fn serve(
    cluster: &mut Cluster,
    replies: Vec<(u16, Value)>,
) -> thread::JoinHandle<Vec<(String, Value)>> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    cluster.install.target.address = format!("http://{}", listener.local_addr().unwrap());
    let token = cluster.token;
    thread::spawn(move || {
        let mut calls = Vec::new();
        for (status, reply) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut input = BufReader::new(&stream);
            let mut first = String::new();
            input.read_line(&mut first).unwrap();
            let path = first
                .trim()
                .strip_suffix("?namespace=private HTTP/1.1")
                .unwrap();
            let mut len = 0;
            let mut authorized = false;
            loop {
                let mut header = String::new();
                assert_ne!(input.read_line(&mut header).unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                let (name, value) = header.trim().split_once(": ").unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    len = value.parse().unwrap();
                }
                if name.eq_ignore_ascii_case("x-nomad-token") {
                    authorized = value == token.to_string();
                }
            }
            assert!(authorized);
            let mut body = vec![0; len];
            input.read_exact(&mut body).unwrap();
            if status == 200 && reply.is_null() {
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 123\r\n\r\n{{").unwrap();
            } else if status != 0 {
                write!(stream,"HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",reply.to_string().len()).unwrap();
            }
            calls.push((
                path.to_owned(),
                if body.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_slice(&body).unwrap()
                },
            ));
        }
        calls
    })
}

fn job(cluster: &Cluster) -> Value {
    json!({"ID":cluster.name("runtime"),"Namespace":"private","Meta":{"ap_deployment":cluster.install.deployment},
        "Constraints":[{"LTarget":"${node.unique.id}","Operand":"=","RTarget":cluster.install.target.node_id}],
        "JobModifyIndex":82,"Version":4,"Stop":false})
}

#[test]
fn requires_pinned_https_and_private_credential_files() {
    let mut t = cluster().install.target;
    t.validate().unwrap();
    for origin in [
        "http://localhost",
        "https://u@host",
        "https://host/route",
        "https://host?x",
        "https://host#fragment",
    ] {
        t.address = origin.into();
        assert!(t.validate().is_err());
    }
    t.address = "https://nomad.example".into();
    for namespace in ["", "*", "default", "other/path", "a&x=y"] {
        t.namespace = namespace.into();
        assert!(t.validate().is_err());
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("key");
    fs::write(&path, b"secret").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read(&path, true).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(read(&path, true).unwrap(), b"secret");
    let link = tmp.path().join("link");
    symlink(path, &link).unwrap();
    assert!(read(&link, true).is_err());
}

#[test]
fn tunnel_registration_is_create_only_and_drops_host_privileges_before_running_service_code() {
    let mut c = cluster();
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("runtime.json");
    let task = json!({"Name":"runtime","Driver":"raw_exec","Env":{"HOME":"/srv/ap"},"Config":{"command":"/usr/bin/ssh","args":["worker"]}});
    fs::write(&spec, json!({"TaskGroups":[{"Tasks":[task]}]}).to_string()).unwrap();
    let requests = serve(
        &mut c,
        vec![(404, json!(null)), (200, json!({"JobModifyIndex":5}))],
    );
    c.submit("runtime", &spec).unwrap();
    let calls = requests.join().unwrap();
    assert_eq!(calls[0].0, format!("GET /v1/job/{}", c.name("runtime")));
    let (path, body) = &calls[1];
    assert_eq!(path, "PUT /v1/jobs");
    assert_eq!(body["JobModifyIndex"], 0);
    assert_eq!(body["EnforceIndex"], true);
    assert!(!body.to_string().contains(&c.token.to_string()));
    let job = &body["Job"];
    assert_eq!(job["ID"], c.name("runtime"));
    assert_eq!(job["Namespace"], "private");
    assert_eq!(job["Datacenters"], json!(["other"]));
    assert_eq!(job["NodePool"], "services");
    let task = &job["TaskGroups"][0]["Tasks"][0];
    assert_eq!(task["Resources"]["MemoryMB"], 128);
    assert!(task.get("Env").is_none());
    assert_eq!(task["Config"]["command"], "/usr/bin/env");
    let args = task["Config"]["args"].as_array().unwrap();
    assert_eq!(&args[..2], &[json!("-i"), json!("/usr/bin/setpriv")]);
    let end = args.iter().position(|s| s == "--").unwrap();
    for flag in [
        "--no-new-privs",
        "--bounding-set=-all",
        "--reuid=1010",
        "--regid=2020",
        "--groups=2020,3030",
    ] {
        assert!(args[..end].contains(&json!(flag)));
    }
    assert_eq!(
        &args[args.len() - 2..],
        &[json!("/usr/bin/ssh"), json!("worker")]
    );
    let mut runtime =
        json!({"Env":{"HOME":"/srv/ap"},"Config":{"command":"/srv/ap/ap-runtime","args":[]}});
    assert!(c.user.launch(&mut runtime, "runtime").is_err());
}

#[test]
fn stop_refuses_foreign_jobs_and_does_not_retry_a_conflicting_write() {
    let mut c = cluster();
    let mut foreign = job(&c);
    foreign["Meta"] = json!({});
    let mut moved = job(&c);
    moved["Constraints"][0]["RTarget"] = json!(Uuid::new_v4());
    let responses = vec![
        (200, foreign),
        (200, moved),
        (200, job(&c)),
        (409, json!("stale")),
    ];
    let requests = serve(&mut c, responses);
    for _ in 0..2 {
        assert!(
            c.stop_job("runtime")
                .unwrap_err()
                .to_string()
                .contains("foreign")
        );
    }
    assert!(
        c.stop_job("runtime")
            .unwrap_err()
            .to_string()
            .contains("409")
    );
    let calls = requests.join().unwrap();
    assert_eq!(calls[3].0, "PUT /v1/jobs");
    assert_eq!(calls[3].1["JobModifyIndex"], 82);
    assert_eq!(calls[3].1["EnforceIndex"], true);
    assert_eq!(calls[3].1["Job"]["Stop"], true);
}

#[test]
fn restart_targets_only_the_current_allocation_after_recovery_and_reconciles_a_lost_reply() {
    let mut c = cluster();
    let id = Uuid::new_v4();
    let active = json!({"JobID":c.name("runtime"),"Namespace":"private","ID":id,"NodeID":c.install.target.node_id,"JobVersion":4,
        "ClientStatus":"running","DesiredStatus":"run","TaskStates":{"runtime":{"State":"running","StartedAt":"before"}}});
    let mut old = active.clone();
    old["ID"] = json!(Uuid::new_v4());
    old["ClientStatus"] = json!("lost");
    let mut newer = active.clone();
    newer["TaskStates"]["runtime"]["StartedAt"] = json!("after");
    let mut stale = active.clone();
    stale["JobVersion"] = json!(3);
    let replies = vec![
        (200, job(&c)),
        (200, json!([stale])),
        (200, job(&c)),
        (200, json!([old, active])),
        (0, Value::Null),
        (200, job(&c)),
        (200, json!([old, active])),
        (200, Value::Null),
        (200, job(&c)),
        (200, json!([old, newer])),
    ];
    let requests = serve(&mut c, replies);
    assert!(c.restart("runtime").is_err());
    for _ in 0..2 {
        assert_eq!(c.restart("runtime").unwrap().as_deref(), Some("before"));
    }
    assert_eq!(c.task_start("runtime").unwrap().as_deref(), Some("after"));
    let calls = requests.join().unwrap();
    assert_eq!(
        calls[4].0,
        format!("PUT /v1/client/allocation/{id}/restart")
    );
    assert_eq!(calls[4].1, json!({"TaskName":"runtime"}));
    assert_eq!(calls[4], calls[7]);
}
