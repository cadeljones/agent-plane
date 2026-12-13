use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey, pkcs8::DecodePrivateKey};
use http::{
    StatusCode, Uri,
    header::{AUTHORIZATION, HeaderValue},
};
use reqwest::blocking::{Client, Response};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    error::Error as _,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::Ipv6Addr,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const SANDBOXES: &str = "/v1/sandboxes";
const LEASE_SECONDS: u64 = 300;
const WAIT_LIMIT: Duration = Duration::from_secs(LEASE_SECONDS + 10);
const REQUEST_LIMIT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const MAX_POLL_RETRIES: u8 = 5;
const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientConfig {
    dispatcher_url: String,
    broker_id: String,
    project: String,
    compartment: String,
    policy_revision: String,
    repository: String,
}

impl ClientConfig {
    fn bindings(&self, lifetime: u64) -> Result<Value> {
        ensure!(
            [
                &self.broker_id,
                &self.project,
                &self.compartment,
                &self.policy_revision,
            ]
            .into_iter()
            .all(|value| !value.trim().is_empty()),
            "client.json launch bindings cannot be blank"
        );
        let issued_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_secs()
            .saturating_sub(2);
        Ok(json!({
            "aud": self.broker_id,
            "project": self.project,
            "compartment": self.compartment,
            "policy_revision": self.policy_revision,
            "iat": issued_at,
            "exp": issued_at + lifetime,
            "repository": self.repository,
        }))
    }

    fn allocation(&self) -> Result<Value> {
        let mut claims = self.bindings(120)?;
        claims["jti"] = json!(Uuid::new_v4().simple().to_string());
        claims["cpus"] = json!(1);
        claims["memory_mib"] = json!(512);
        claims["lease_seconds"] = json!(LEASE_SECONDS);
        Ok(claims)
    }
}

struct ClientHome {
    path: PathBuf,
    uid: u32,
}

impl ClientHome {
    fn sign(&self, claims: Value, kind: &str) -> Result<String> {
        let key = SigningKey::from_pkcs8_pem(self.read("operator-private.pem", true)?.trim())
            .map_err(|_| {
                anyhow::anyhow!("operator-private.pem must contain a PKCS#8 Ed25519 private key")
            })?;
        let header =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"alg":"EdDSA","typ":kind}))?);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims)?);
        let input = format!("{header}.{payload}");
        let signature = URL_SAFE_NO_PAD.encode(key.sign(input.as_bytes()).to_bytes());
        let launch = format!("{input}.{signature}");
        ensure!(
            launch.len() <= 48 * 1024,
            "launch exceeds Broker size limit"
        );
        Ok(launch)
    }

    fn open(path: &Path, uid: u32) -> Result<Self> {
        ensure!(path.is_absolute(), "client home must be an absolute path");
        let name = path
            .file_name()
            .context("client home requires a directory name")?;
        let path = path.with_file_name(name);
        let meta = fs::symlink_metadata(&path).context("opening client home")?;
        ensure!(
            meta.is_dir() && meta.mode() & 0o777 == 0o700 && meta.uid() == uid,
            "client home must be a directory owned by the current user with mode 0700"
        );
        Ok(Self { path, uid })
    }

    fn read(&self, name: &str, secret: bool) -> Result<String> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path.join(name))
            .with_context(|| format!("opening {name}"))?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.uid() == self.uid,
            "{name} must be a regular file owned by the current user"
        );
        if secret {
            ensure!(
                meta.mode() & 0o077 == 0,
                "{name} must not be accessible to group or others"
            );
        } else {
            ensure!(
                meta.mode() & 0o022 == 0,
                "{name} must not be writable by group or others"
            );
        }
        const MAX_FILE_BYTES: u64 = 8 * 1024;
        let mut contents = String::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_string(&mut contents)
            .with_context(|| format!("reading {name}"))?;
        ensure!(
            contents.len() as u64 <= MAX_FILE_BYTES,
            "{name} is too large"
        );
        Ok(contents)
    }

    fn config(&self) -> Result<ClientConfig> {
        serde_json::from_str(&self.read("client.json", false)?)
            .map_err(|_| anyhow::anyhow!("invalid client.json"))
    }
}

struct Dispatcher {
    origin: String,
    authorization: HeaderValue,
    client: Client,
}

#[derive(Deserialize)]
struct LaunchReceipt {
    sandbox_id: String,
}

#[derive(Deserialize)]
struct Sandbox {
    sandbox_id: String,
    #[serde(flatten)]
    status: SandboxStatus,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum SandboxStatus {
    Starting,
    Running,
    Suspended,
    Archived,
    Exited {
        exit_code: u8,
        stdout: String,
        stderr: String,
    },
    Expired,
}

impl SandboxStatus {
    fn name(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Suspended => "suspended",
            Self::Archived => "archived",
            Self::Exited { .. } => "exited",
            Self::Expired => "expired",
        }
    }
}

impl Dispatcher {
    fn open(home: &ClientHome, config: &ClientConfig) -> Result<Self> {
        let (origin, client) = dispatcher_client(&config.dispatcher_url)?;
        let token = home.read("operator.token", true)?;
        let token = token
            .strip_suffix("\r\n")
            .or_else(|| token.strip_suffix('\n'))
            .unwrap_or(&token);
        let bare = token.trim_end_matches('=');
        ensure!(
            token.len() >= 32
                && !bare.is_empty()
                && token.len() - bare.len() <= 2
                && bare
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"._~+/-".contains(&ch)),
            "operator.token must contain a bearer token of at least 32 characters"
        );
        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))?;
        authorization.set_sensitive(true);
        Ok(Self {
            origin,
            authorization,
            client,
        })
    }

    fn submit(&self, path: &str, launch: &str) -> Result<String> {
        let response = self
            .client
            .post(format!("{}{path}", self.origin))
            .header(AUTHORIZATION, self.authorization.clone())
            .timeout(REQUEST_LIMIT)
            .json(&json!({ "launch": launch }))
            .send();
        let receipt: LaunchReceipt =
            read_response(response).map_err(|error| error.for_operation("launch"))?;
        ensure!(
            valid_id(&receipt.sandbox_id),
            "Dispatcher returned an invalid sandbox ID"
        );
        Ok(receipt.sandbox_id)
    }

    fn inspect(
        &self,
        id: &str,
        timeout: Duration,
    ) -> std::result::Result<SandboxStatus, DispatcherError> {
        let response = self
            .client
            .get(format!("{}{SANDBOXES}/{id}", self.origin))
            .header(AUTHORIZATION, self.authorization.clone())
            .timeout(timeout)
            .send();
        let sandbox: Sandbox = read_response(response)?;
        if sandbox.sandbox_id != id {
            return Err(DispatcherError::MismatchedId);
        }
        Ok(sandbox.status)
    }

    fn wait(&self, id: &str, limit: Duration, wait_running: bool) -> Result<SandboxStatus> {
        let deadline = Instant::now() + limit;
        let mut retries = 0;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "timed out waiting for sandbox {id}; use ap sandbox {id} to check again"
            );
            match self.inspect(id, remaining.min(REQUEST_LIMIT)) {
                Ok(SandboxStatus::Starting) => retries = 0,
                Ok(SandboxStatus::Running) if wait_running => retries = 0,
                Ok(status) => return Ok(status),
                Err(error) if retries < MAX_POLL_RETRIES && error.is_retryable() => retries += 1,
                Err(error) => return Err(error.for_operation("status lookup")),
            }
            thread::sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
        }
    }
}

fn dispatcher_client(input: &str) -> Result<(String, Client)> {
    let builder = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never());
    let (origin, builder) = if let Some(path) = input.strip_prefix("unix://") {
        let socket = Path::new(path);
        ensure!(
            socket.is_absolute()
                && socket.file_name().is_some()
                && !path.starts_with("//")
                && !path.contains(['?', '#', '%', '\\'])
                && !path.chars().any(char::is_control),
            "dispatcher_url must use unix:///absolute/path for a Unix socket"
        );
        ("http://localhost".to_owned(), builder.unix_socket(socket))
    } else {
        (dispatcher_origin(input)?, builder)
    };
    let client = builder
        .build()
        .map_err(|_| anyhow::anyhow!("could not initialize Dispatcher HTTP client"))?;
    Ok((origin, client))
}

fn dispatcher_origin(input: &str) -> Result<String> {
    const ERROR: &str = "dispatcher_url must be an HTTPS or literal loopback HTTP origin";
    ensure!(!input.contains(['@', '?', '#', '%', '\\']), "{ERROR}");
    let uri: Uri = input.parse().map_err(|_| anyhow::anyhow!(ERROR))?;
    let authority = uri.authority().context(ERROR)?;
    let host = authority.host();
    ensure!(!host.is_empty() && uri.path() == "/", "{ERROR}");
    let port = &authority.as_str()[host.len()..];
    ensure!(
        port.is_empty() || authority.port_u16().is_some_and(|port| port != 0),
        "{ERROR}"
    );
    if let Some(ipv6) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        ensure!(ipv6.parse::<Ipv6Addr>().is_ok(), "{ERROR}");
    }
    let scheme = uri.scheme_str().context(ERROR)?;
    ensure!(
        scheme == "https" || (scheme == "http" && matches!(host, "127.0.0.1" | "[::1]")),
        "{ERROR}"
    );
    Ok(format!("{scheme}://{authority}"))
}

enum DispatcherError {
    Request(reqwest::Error),
    Status(StatusCode),
    Body,
    OversizedBody,
    InvalidJson,
    MismatchedId,
}

impl DispatcherError {
    fn is_retryable(&self) -> bool {
        match self {
            Self::Request(error) if error.is_timeout() => true,
            Self::Request(error) => {
                let mut source = error.source();
                while let Some(cause) = source {
                    if let Some(io) = cause.downcast_ref::<io::Error>() {
                        return matches!(
                            io.kind(),
                            io::ErrorKind::ConnectionAborted
                                | io::ErrorKind::ConnectionRefused
                                | io::ErrorKind::ConnectionReset
                                | io::ErrorKind::BrokenPipe
                                | io::ErrorKind::NetworkDown
                                | io::ErrorKind::NetworkUnreachable
                                | io::ErrorKind::HostUnreachable
                                | io::ErrorKind::NotConnected
                                | io::ErrorKind::NotFound
                                | io::ErrorKind::UnexpectedEof
                        );
                    }
                    source = cause.source();
                }
                error.is_request() && !error.is_connect()
            }
            Self::Status(status) => matches!(
                *status,
                StatusCode::REQUEST_TIMEOUT
                    | StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT
            ),
            Self::Body => true,
            Self::OversizedBody | Self::InvalidJson | Self::MismatchedId => false,
        }
    }

    fn for_operation(self, operation: &str) -> anyhow::Error {
        match self {
            Self::Request(error) if error.is_timeout() => {
                anyhow::anyhow!("Dispatcher {operation} timed out")
            }
            Self::Request(_) => anyhow::anyhow!("Dispatcher {operation} request failed"),
            Self::Status(status) => {
                anyhow::anyhow!("Dispatcher {operation} returned HTTP {}", status.as_u16())
            }
            Self::Body => anyhow::anyhow!("Dispatcher {operation} response could not be read"),
            Self::OversizedBody => anyhow::anyhow!("Dispatcher {operation} response is too large"),
            Self::InvalidJson => {
                anyhow::anyhow!("Dispatcher {operation} response could not be read as valid JSON")
            }
            Self::MismatchedId => anyhow::anyhow!("Dispatcher returned a mismatched sandbox ID"),
        }
    }
}

fn read_response<T: DeserializeOwned>(
    response: reqwest::Result<Response>,
) -> std::result::Result<T, DispatcherError> {
    let response = response.map_err(DispatcherError::Request)?;
    if !response.status().is_success() {
        return Err(DispatcherError::Status(response.status()));
    }
    let mut body = Vec::new();
    response
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|_| DispatcherError::Body)?;
    if body.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(DispatcherError::OversizedBody);
    }
    serde_json::from_slice(&body).map_err(|_| DispatcherError::InvalidJson)
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
}

pub(crate) fn valid_repository(repository: &str) -> bool {
    let Some((owner, repo)) = repository.split_once('/') else {
        return false;
    };
    owner.len() <= 39
        && owner
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|ch| ch.is_ascii_alphanumeric()))
        && (1..=100).contains(&repo.len())
        && !matches!(repo, "." | "..")
        && repo
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_.-".contains(&ch))
}

fn write_output(mut stream: impl Write, text: &str) -> io::Result<()> {
    let mut remaining = text;
    while let Some(index) = remaining.find(|ch: char| {
        ch != '\n' && (ch.is_control() || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    }) {
        stream.write_all(&remaining.as_bytes()[..index])?;
        let ch = remaining[index..].chars().next().unwrap();
        write!(stream, "\\u{{{:x}}}", u32::from(ch))?;
        remaining = &remaining[index + ch.len_utf8()..];
    }
    stream.write_all(remaining.as_bytes())?;
    stream.flush()
}

fn report(id: &str, status: SandboxStatus) -> Result<ExitCode> {
    match status {
        SandboxStatus::Starting
        | SandboxStatus::Running
        | SandboxStatus::Suspended
        | SandboxStatus::Archived => {
            writeln!(io::stdout().lock(), "{id} {}", status.name())?;
            Ok(ExitCode::SUCCESS)
        }
        SandboxStatus::Exited {
            exit_code,
            stdout,
            stderr,
        } => {
            write_output(io::stdout().lock(), &stdout)?;
            write_output(io::stderr().lock(), &stderr)?;
            Ok(ExitCode::from(exit_code))
        }
        SandboxStatus::Expired => bail!("sandbox {id} expired without a command result"),
    }
}

pub fn run(home: &Path, uid: u32, repository: &str, command: &str) -> Result<ExitCode> {
    ensure!(
        valid_repository(repository),
        "--github requires a GitHub owner/repo"
    );
    ensure!(
        !command.trim().is_empty() && command.len() <= 4096 && !command.contains('\0'),
        "command must be nonblank and at most 4096 bytes without NUL"
    );
    let home = ClientHome::open(home, uid)?;
    let config = home.config()?;
    ensure!(
        repository == config.repository,
        "--github must match the repository in client.json"
    );
    let dispatcher = Dispatcher::open(&home, &config)?;
    let mut claims = config.allocation()?;
    claims["command"] = json!(command);
    let id = dispatcher.submit(SANDBOXES, &home.sign(claims, "JWT")?)?;
    writeln!(io::stderr().lock(), "Sandbox: {id}")?;
    let status = dispatcher.wait(&id, WAIT_LIMIT, true)?;
    ensure!(
        matches!(
            status,
            SandboxStatus::Exited { .. } | SandboxStatus::Expired
        ),
        "unexpected standalone sandbox status"
    );
    report(&id, status)
}

pub enum Workspace<'a> {
    List,
    Start(&'a str),
    Wake(&'a str, &'a str),
    Suspend(&'a str, &'a str),
    Archive(&'a str, &'a str),
}

impl<'a> Workspace<'a> {
    pub fn parse(args: &'a [String]) -> Option<Self> {
        match args {
            [verb] if verb == "list" => Some(Self::List),
            [verb, opt, repo] if verb == "start" && opt == "--github" => Some(Self::Start(repo)),
            [verb, session, id] if valid_id(session) && valid_id(id) => match verb.as_str() {
                "wake" => Some(Self::Wake(session, id)),
                "suspend" => Some(Self::Suspend(session, id)),
                "archive" => Some(Self::Archive(session, id)),
                _ => None,
            },
            _ => None,
        }
    }
}

fn list_workspaces(dispatcher: &Dispatcher) -> Result<ExitCode> {
    #[derive(Deserialize)]
    struct Placements {
        sandboxes: Vec<Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        sandbox_id: String,
        session_id: Option<String>,
        status: String,
    }

    let response = dispatcher
        .client
        .get(format!("{}{SANDBOXES}", dispatcher.origin))
        .header(AUTHORIZATION, dispatcher.authorization.clone())
        .timeout(REQUEST_LIMIT)
        .send();
    let records: Placements =
        read_response(response).map_err(|error| error.for_operation("workspace list"))?;
    for record in records.sandboxes {
        if let Some(session) = record.session_id {
            ensure!(
                valid_id(&session)
                    && valid_id(&record.sandbox_id)
                    && matches!(
                        record.status.as_str(),
                        "starting" | "running" | "exited" | "expired" | "suspended" | "archived"
                    ),
                "invalid workspace record"
            );
            writeln!(
                io::stdout().lock(),
                "{session} {} {}",
                record.sandbox_id,
                record.status
            )?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub fn workspace(home: &Path, uid: u32, operation: Workspace<'_>) -> Result<ExitCode> {
    let home = ClientHome::open(home, uid)?;
    let config = home.config()?;
    let dispatcher = Dispatcher::open(&home, &config)?;
    let fresh = Uuid::new_v4().simple().to_string();
    let (session, prior) = match operation {
        Workspace::List => return list_workspaces(&dispatcher),
        Workspace::Start(repo) => {
            ensure!(
                valid_repository(repo) && repo == config.repository,
                "--github must match the repository in client.json"
            );
            (fresh.as_str(), None)
        }
        Workspace::Wake(session, id) => (session, Some(id)),
        Workspace::Suspend(session, id) | Workspace::Archive(session, id) => {
            let archive = matches!(operation, Workspace::Archive(..));
            let verb = if archive { "archive" } else { "suspend" };
            let mut claims = config.bindings(60)?;
            claims["sub"] = json!(id);
            claims["session_id"] = json!(session);
            let grant = home.sign(claims, &format!("ap-{verb}+jwt"))?;
            let target = dispatcher.submit(&format!("{SANDBOXES}/{id}/{verb}"), &grant)?;
            ensure!(target == id, "Dispatcher returned a mismatched sandbox ID");
            let status = dispatcher.wait(id, REQUEST_LIMIT, true)?;
            let expected = if archive { "archived" } else { "suspended" };
            ensure!(
                status.name() == expected,
                "expected {expected}, got {}",
                status.name()
            );
            return report(id, status);
        }
    };

    let mut claims = config.allocation()?;
    claims["workspace"] = json!({"session_id":session,"resume_from":prior});
    let id = dispatcher.submit(SANDBOXES, &home.sign(claims, "JWT")?)?;
    ensure!(
        Some(id.as_str()) != prior,
        "Dispatcher reused the previous placement"
    );
    writeln!(io::stderr().lock(), "Session: {session}\nSandbox: {id}")?;
    let status = dispatcher.wait(&id, WAIT_LIMIT, false)?;
    if let SandboxStatus::Exited {
        exit_code, stderr, ..
    } = status
    {
        write_output(io::stderr().lock(), &stderr)?;
        bail!("workspace startup failed with exit code {exit_code}");
    }
    ensure!(
        matches!(status, SandboxStatus::Running),
        "workspace is {}",
        status.name()
    );
    report(&id, status)
}

pub fn sandbox(home: &Path, uid: u32, id: &str) -> Result<ExitCode> {
    ensure!(
        valid_id(id),
        "sandbox ID must be 32 lowercase hexadecimal characters"
    );
    let home = ClientHome::open(home, uid)?;
    let config = home.config()?;
    let dispatcher = Dispatcher::open(&home, &config)?;
    let status = dispatcher
        .inspect(id, REQUEST_LIMIT)
        .map_err(|error| error.for_operation("status lookup"))?;
    report(id, status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn wait_caps_a_stalled_request_at_its_deadline() {
        let stalled = TcpListener::bind("127.0.0.1:0").unwrap();
        let (origin, client) =
            dispatcher_client(&format!("http://{}", stalled.local_addr().unwrap())).unwrap();
        let dispatcher = Dispatcher {
            origin,
            authorization: HeaderValue::from_static("Bearer test"),
            client,
        };
        let start = Instant::now();
        let error = dispatcher
            .wait(
                "4547abb6cb6945be9ab06ddab9cb5775",
                Duration::from_millis(100),
                true,
            )
            .err()
            .expect("a stalled request should time out");
        assert_eq!(
            error.to_string(),
            "timed out waiting for sandbox 4547abb6cb6945be9ab06ddab9cb5775; use ap sandbox 4547abb6cb6945be9ab06ddab9cb5775 to check again"
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
