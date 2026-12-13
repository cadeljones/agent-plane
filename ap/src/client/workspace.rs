use super::{
    ClientHome, Dispatcher, DispatcherError, LaunchReceipt, REQUEST_LIMIT, SANDBOXES,
    SandboxStatus, WAIT_LIMIT, WorkspaceExpectation, read_json, read_response, report, valid_id,
    valid_repository, write_output,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use http::header::AUTHORIZATION;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const PENDING: &str = "workspace-pending.json";
const WORKSPACES: &str = "/v1/workspaces";
const MAX_PENDING_BYTES: u64 = 128 * 1024;

fn required_option<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

#[derive(Deserialize)]
struct Placement {
    session_id: String,
    #[serde(deserialize_with = "required_option")]
    resume_from: Option<String>,
}

impl Placement {
    fn validate(&self) -> Result<()> {
        ensure!(
            valid_id(&self.session_id) && self.resume_from.as_deref().is_none_or(valid_id),
            "invalid workspace lineage"
        );
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
struct PendingPost {
    dispatcher_url: String,
    body: String,
}

#[derive(Deserialize)]
struct SignedWorkspace {
    jti: String,
    exp: u64,
    lease_seconds: u64,
    workspace: Placement,
}

impl PendingPost {
    fn load(home: &ClientHome) -> Result<Option<Self>> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(home.path.join(PENDING))
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context(format!("opening {PENDING}")),
        };
        let text = home.read_file(&file, PENDING, true, MAX_PENDING_BYTES)?;
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|_| anyhow::anyhow!("invalid {PENDING}"))
    }

    fn save(&self, home: &ClientHome) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(
            bytes.len() as u64 <= MAX_PENDING_BYTES,
            "{PENDING} is too large"
        );
        let mut file = tempfile::NamedTempFile::new_in(&home.path)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(home.path.join(PENDING))?;
        File::open(&home.path)?.sync_all()?;
        Ok(())
    }

    fn clear(home: &ClientHome) -> Result<()> {
        fs::remove_file(home.path.join(PENDING)).with_context(|| format!("removing {PENDING}"))?;
        File::open(&home.path)?.sync_all()?;
        Ok(())
    }

    fn signed_workspace(&self) -> Result<SignedWorkspace> {
        #[derive(Deserialize)]
        struct LaunchBody<'a> {
            launch: &'a str,
        }

        let invalid = || anyhow::anyhow!("invalid signed workspace in {PENDING}");
        let body: LaunchBody<'_> = serde_json::from_str(&self.body).map_err(|_| invalid())?;
        let payload = body.launch.split('.').nth(1).ok_or_else(invalid)?;
        let payload = URL_SAFE_NO_PAD.decode(payload).map_err(|_| invalid())?;
        let claims: SignedWorkspace = serde_json::from_slice(&payload).map_err(|_| invalid())?;
        ensure!(valid_id(&claims.jti), "invalid workspace operation ID");
        claims.workspace.validate()?;
        Ok(claims)
    }
}

fn lock_pending(home: &ClientHome) -> Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(home.path.join("workspace-post.lock"))
        .context("opening workspace POST lock")?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == home.uid && meta.mode() & 0o077 == 0,
        "workspace POST lock must be a private regular file owned by the current user"
    );
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!("another ap process is handling a workspace POST"),
        Err(TryLockError::Error(error)) => Err(error).context("locking workspace POST"),
    }
}

impl SignedWorkspace {
    fn recovery_hint(&self) -> String {
        format!(
            "pending workspace POST in {PENDING} (operation {}, session {}); use ap workspace recover, or ap workspace abandon after the launch and lease have expired",
            self.jti, self.workspace.session_id
        )
    }

    fn abandon(&self, home: &ClientHome) -> Result<ExitCode> {
        let until = self
            .exp
            .checked_add(self.lease_seconds)
            .context("invalid workspace expiration")?;
        ensure!(
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() >= until,
            "cannot abandon before Unix time {until}; {}",
            self.recovery_hint()
        );
        writeln!(
            io::stderr().lock(),
            "Abandoning local retry for workspace operation {} (session {}); this does not cancel a remote workspace",
            self.jti,
            self.workspace.session_id
        )?;
        PendingPost::clear(home)?;
        Ok(ExitCode::SUCCESS)
    }
}

pub enum Workspace<'a> {
    List,
    Recover,
    Abandon,
    Start(&'a str),
    Wake(&'a str, &'a str),
    Suspend(&'a str, &'a str),
    Archive(&'a str, &'a str),
}

impl<'a> Workspace<'a> {
    pub fn parse(args: &'a [String]) -> Option<Self> {
        match args {
            [verb] => match verb.as_str() {
                "list" => Some(Self::List),
                "recover" => Some(Self::Recover),
                "abandon" => Some(Self::Abandon),
                _ => None,
            },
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
    struct Page {
        workspaces: Vec<Entry>,
        #[serde(deserialize_with = "required_option")]
        next_after: Option<u64>,
    }

    #[derive(Deserialize)]
    struct Entry {
        sandbox_id: String,
        #[serde(flatten)]
        placement: Placement,
        status: String,
    }

    let mut after = 0;
    loop {
        let response = dispatcher
            .client
            .get(format!("{}{WORKSPACES}?after={after}", dispatcher.origin))
            .header(AUTHORIZATION, dispatcher.authorization.clone())
            .timeout(REQUEST_LIMIT)
            .send();
        let page: Page =
            read_response(response).map_err(|error| error.for_operation("workspace list"))?;
        ensure!(
            page.next_after.is_none_or(|next| next > after),
            "invalid workspace list cursor"
        );
        for record in &page.workspaces {
            record.placement.validate()?;
            ensure!(
                valid_id(&record.sandbox_id)
                    && record.placement.resume_from.as_deref() != Some(record.sandbox_id.as_str())
                    && matches!(
                        record.status.as_str(),
                        "starting" | "running" | "exited" | "expired" | "suspended" | "archived"
                    ),
                "invalid workspace record"
            );
        }
        let mut stdout = io::stdout().lock();
        for record in page.workspaces {
            writeln!(
                stdout,
                "{} {} {}",
                record.placement.session_id, record.sandbox_id, record.status
            )?;
        }
        match page.next_after {
            Some(next) => after = next,
            None => return Ok(ExitCode::SUCCESS),
        }
    }
}

fn definitive_rejection(response: reqwest::blocking::Response, replay: bool) -> bool {
    #[derive(Deserialize)]
    struct Rejection {
        error: String,
    }

    let status = response.status().as_u16();
    if (replay && status != 409) || !matches!(status, 400 | 401 | 403 | 409) {
        return false;
    }
    let Ok(rejection) = read_json::<Rejection>(response, 1024) else {
        return false;
    };
    matches!(
        (replay, status, rejection.error.as_str()),
        (_, 409, "capacity_exhausted")
            | (false, 400, "invalid_request")
            | (false, 401, "unauthorized")
            | (false, 403, "launch_not_authorized")
            | (false, 409, "operation_conflict")
    )
}

fn launch_workspace(
    home: &ClientHome,
    dispatcher: &Dispatcher,
    pending: PendingPost,
    signed: SignedWorkspace,
    replay: bool,
) -> Result<ExitCode> {
    let session = &signed.workspace.session_id;
    let prior = signed.workspace.resume_from.as_deref();
    let operation = if prior.is_some() {
        "workspace wake"
    } else {
        "workspace start"
    };
    let response = dispatcher
        .post(SANDBOXES, pending.body)
        .map_err(|error| DispatcherError::Request(error).for_operation(operation))
        .with_context(|| signed.recovery_hint())?;
    let status = response.status();
    if !status.is_success() {
        let error = DispatcherError::Status(status).for_operation(operation);
        if definitive_rejection(response, replay) {
            PendingPost::clear(home)?;
            return Err(error);
        }
        return Err(error).with_context(|| signed.recovery_hint());
    }
    let (id, status) = (|| {
        let receipt: LaunchReceipt =
            read_response(Ok(response)).map_err(|error| error.for_operation(operation))?;
        let id = receipt.validated_id()?;
        ensure!(
            Some(id.as_str()) != prior,
            "Dispatcher reused the previous placement"
        );
        let status = dispatcher.wait(
            &id,
            WAIT_LIMIT,
            false,
            Some(WorkspaceExpectation::Placement(session, prior)),
        )?;
        writeln!(io::stderr().lock(), "Session: {session}\nSandbox: {id}")?;
        PendingPost::clear(home)?;
        Ok::<_, anyhow::Error>((id, status))
    })()
    .with_context(|| signed.recovery_hint())?;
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

pub fn workspace(home: &Path, uid: u32, operation: Workspace<'_>) -> Result<ExitCode> {
    let home = ClientHome::open(home, uid)?;
    match operation {
        Workspace::List => {
            let config = home.config()?;
            return list_workspaces(&Dispatcher::open(&home, &config)?);
        }
        Workspace::Suspend(session, id) | Workspace::Archive(session, id) => {
            let config = home.config()?;
            let dispatcher = Dispatcher::open(&home, &config)?;
            let archive = matches!(operation, Workspace::Archive(..));
            let verb = if archive { "archive" } else { "suspend" };
            let mut claims = config.bindings(60)?;
            claims["sub"] = json!(id);
            claims["session_id"] = json!(session);
            let grant = home.sign(claims, &format!("ap-{verb}+jwt"))?;
            let target = dispatcher.submit(&format!("{SANDBOXES}/{id}/{verb}"), &grant, verb)?;
            ensure!(target == id, "Dispatcher returned a mismatched sandbox ID");
            let status = dispatcher.wait(
                id,
                REQUEST_LIMIT,
                true,
                Some(WorkspaceExpectation::Session(session)),
            )?;
            let expected = if archive { "archived" } else { "suspended" };
            ensure!(
                status.name() == expected,
                "expected {expected}, got {}",
                status.name()
            );
            return report(id, status);
        }
        _ => (),
    }
    let _lock = lock_pending(&home)?;
    if matches!(operation, Workspace::Recover | Workspace::Abandon) {
        let pending = PendingPost::load(&home)?.context("no pending workspace POST")?;
        let signed = pending.signed_workspace()?;
        if matches!(operation, Workspace::Abandon) {
            return signed.abandon(&home);
        }
        let dispatcher = (|| {
            let config = home.config()?;
            ensure!(
                config.dispatcher_url == pending.dispatcher_url,
                "client.json Dispatcher URL has changed"
            );
            Dispatcher::open(&home, &config)
        })()
        .with_context(|| signed.recovery_hint())?;
        return launch_workspace(&home, &dispatcher, pending, signed, true);
    }
    if let Some(pending) = PendingPost::load(&home)? {
        bail!("{}", pending.signed_workspace()?.recovery_hint());
    }

    let config = home.config()?;
    let dispatcher = Dispatcher::open(&home, &config)?;
    let (session, prior) = match operation {
        Workspace::Start(repo) => {
            ensure!(
                valid_repository(repo) && repo == config.repository,
                "--github must match the repository in client.json"
            );
            (Uuid::new_v4().simple().to_string(), None)
        }
        Workspace::Wake(session, id) => (session.to_owned(), Some(id)),
        _ => unreachable!(),
    };
    let mut claims = config.allocation()?;
    claims["workspace"] = json!({"session_id":session,"resume_from":prior});
    let launch = home.sign(claims, "JWT")?;
    let pending = PendingPost {
        dispatcher_url: config.dispatcher_url,
        body: json!({ "launch": launch }).to_string(),
    };
    let signed = pending.signed_workspace()?;
    pending
        .save(&home)
        .with_context(|| format!("saving {PENDING} before sending workspace POST"))?;
    launch_workspace(&home, &dispatcher, pending, signed, false)
}
