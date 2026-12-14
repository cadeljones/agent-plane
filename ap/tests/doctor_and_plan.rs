use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn run_ap(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ap"))
        .args(args)
        .env("http_proxy", "http://127.0.0.1:1")
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn spawn_mock_mcp_server(tools: &[&str]) -> (String, thread::JoinHandle<(String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/mcp/sentry", listener.local_addr().unwrap());
    let tool_entries: Vec<Value> = tools
        .iter()
        .map(|name| json!({ "name": name, "description": format!("Tool {name}") }))
        .collect();
    let response_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": { "tools": tool_entries }
    })
    .to_string();

    let handle = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for MCP tools/list request"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (auth_header, body) = read_http_post(&mut stream);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
            response_body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        stream.flush().unwrap();
        (auth_header, body)
    });

    (url, handle)
}

fn read_http_post(stream: &mut TcpStream) -> (String, String) {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).unwrap();

    let mut auth = String::new();
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("authorization") {
                auth = value.trim().to_owned();
            } else if name.eq_ignore_ascii_case("content-length") {
                content_len = value.trim().parse().unwrap_or(0);
            }
        }
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).unwrap();
    }
    (auth, String::from_utf8(body).unwrap())
}

#[test]
fn doctor_passes_on_valid_catalog_and_live_mcp_tools() {
    let catalog = tempfile::tempdir().unwrap();
    write_file(
        &catalog.path().join("routes.yml"),
        "claude-code:\n  provider: claude-code\n  inference_provider: anthropic\n  inference_policies: [usa-no-train]\n",
    );
    write_file(
        &catalog.path().join("projects.yml"),
        "default_template: web-dev\nprojects:\n  - name: acme/web-app\n    default_template: web-dev\n",
    );
    write_file(
        &catalog.path().join("templates/web-dev.yml"),
        r#"name: web-dev
grants:
  env:
    GH_TOKEN:
      connection: acme-github
      repositories: [acme/web-app]
      permissions:
        contents: write
        pull_requests: write
  mcp:
    sentry:
      connection: acme-sentry
      granted: [list_issues, get_issue]
      requestable: [resolve_issue]
"#,
    );

    let (mcp_url, server) =
        spawn_mock_mcp_server(&["list_issues", "get_issue", "resolve_issue", "extra_tool"]);

    let output = run_ap(&[
        "doctor",
        "--catalog",
        catalog.path().to_str().unwrap(),
        "--mcp-url",
        &mcp_url,
        "--mcp-token",
        "ap_mcp_doctor_live_token",
    ]);

    let (auth, body) = server.join().unwrap();
    assert_eq!(auth, "Bearer ap_mcp_doctor_live_token");
    assert!(body.contains("\"tools/list\""), "unexpected MCP body: {body}");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "expected doctor to pass, stdout={stdout}, stderr={stderr}"
    );
    assert!(stdout.contains("Doctor OK"), "stdout={stdout}");
    assert!(stdout.contains("4 live MCP tools"), "stdout={stdout}");
}

#[test]
fn doctor_fails_when_template_tool_missing_from_live_mcp_server() {
    let catalog = tempfile::tempdir().unwrap();
    write_file(
        &catalog.path().join("templates/triage.yml"),
        r#"name: triage
grants:
  mcp:
    sentry:
      connection: acme-sentry
      granted: [list_issues, nonexistent_drifted_tool]
"#,
    );

    let (mcp_url, server) = spawn_mock_mcp_server(&["list_issues", "get_issue"]);

    let output = run_ap(&[
        "doctor",
        "--catalog",
        catalog.path().to_str().unwrap(),
        "--mcp-url",
        &mcp_url,
    ]);
    let _ = server.join().unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !output.status.success(),
        "expected doctor to fail on unknown MCP tool, stdout={stdout}"
    );
    assert!(
        stdout.contains("nonexistent_drifted_tool"),
        "expected missing tool name in output, stdout={stdout}"
    );
}

#[test]
fn doctor_flags_unscoped_static_tokens_and_invalid_catalog_references() {
    let catalog = tempfile::tempdir().unwrap();
    write_file(
        &catalog.path().join("projects.yml"),
        "default_template: missing-template\nprojects:\n  - name: acme/web-app\n    default_template: missing-template\n",
    );
    write_file(
        &catalog.path().join("templates/unsafe.yml"),
        r#"name: unsafe
grants:
  env:
    PERSONAL_TOKEN:
      connection: raw-pat
      kind: static_token
"#,
    );

    let output = run_ap(&["doctor", "--catalog", catalog.path().to_str().unwrap()]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !output.status.success(),
        "expected doctor to fail on unscoped static token and broken reference, stdout={stdout}"
    );
    assert!(
        stdout.contains("unscoped static token"),
        "expected unscoped static token error, stdout={stdout}"
    );
    assert!(
        stdout.contains("missing-template"),
        "expected broken template reference error, stdout={stdout}"
    );
}

#[test]
fn credential_plan_prints_minimal_github_permissions_and_mcp_allowlist() {
    let catalog = tempfile::tempdir().unwrap();
    write_file(
        &catalog.path().join("templates/web-dev.yml"),
        r#"name: web-dev
grants:
  env:
    GH_TOKEN:
      connection: acme-github
      repositories: [acme/web-app]
      permissions:
        contents: write
        pull_requests: write
  mcp:
    sentry:
      connection: acme-sentry
      granted: [list_issues, get_issue]
      requestable: [resolve_issue]
"#,
    );

    let json_out = run_ap(&[
        "credential",
        "plan",
        "web-dev",
        "--catalog",
        catalog.path().to_str().unwrap(),
    ]);
    assert!(
        json_out.status.success(),
        "credential plan failed: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let plan: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(plan["template"], "web-dev");
    assert_eq!(plan["providers"]["github"]["connections"], json!(["acme-github"]));
    assert_eq!(plan["providers"]["github"]["repositories"], json!(["acme/web-app"]));
    assert_eq!(plan["providers"]["github"]["permissions"]["contents"], "write");
    assert_eq!(plan["providers"]["github"]["permissions"]["pull_requests"], "write");
    assert_eq!(plan["mcp"]["sentry"]["connection"], "acme-sentry");
    assert_eq!(plan["mcp"]["sentry"]["granted"], json!(["list_issues", "get_issue"]));
    assert_eq!(plan["mcp"]["sentry"]["requestable"], json!(["resolve_issue"]));

    // Also verify YAML output format
    let yaml_out = run_ap(&[
        "credential",
        "plan",
        "web-dev",
        "--catalog",
        catalog.path().to_str().unwrap(),
        "--format",
        "yaml",
    ]);
    assert!(yaml_out.status.success());
    let yaml_text = String::from_utf8(yaml_out.stdout).unwrap();
    assert!(yaml_text.contains("template: web-dev"), "yaml={yaml_text}");
    assert!(yaml_text.contains("pull_requests: write"), "yaml={yaml_text}");
    assert!(yaml_text.contains("list_issues"), "yaml={yaml_text}");
}

#[test]
fn credential_plan_supports_catalog_list_grant_format() {
    let catalog = tempfile::tempdir().unwrap();
    write_file(
        &catalog.path().join("templates/peopleforce.yml"),
        r#"name: peopleforce
repositories:
  - url: https://github.com/peopleforce/web.git
    path: /work/web
grants:
  - capability: github
    resources: [peopleforce/web]
    actions: [read, comment, open_pr]
  - capability: sentry
    resources: [peopleforce]
    actions: [read]
sandbox_grants:
  - capability: git
    resources: [peopleforce/web]
    actions: [fetch, push_branch]
"#,
    );

    let out = run_ap(&[
        "credential",
        "plan",
        "peopleforce",
        "--catalog",
        catalog.path().to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "credential plan failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let plan: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(plan["template"], "peopleforce");
    assert_eq!(
        plan["providers"]["github"]["repositories"],
        json!(["peopleforce/web"])
    );
    assert_eq!(plan["providers"]["github"]["permissions"]["contents"], "write");
    assert_eq!(
        plan["providers"]["github"]["permissions"]["pull_requests"],
        "write"
    );
    assert_eq!(plan["providers"]["github"]["permissions"]["issues"], "write");
    assert_eq!(plan["mcp"]["sentry"]["granted"], json!(["read_*"]));
}
