use super::{
    ClientConfig, ClientHome, Dispatcher, DispatcherError, LEASE_SECONDS, MAX_POLL_RETRIES,
    POLL_INTERVAL, REQUEST_LIMIT, WAIT_LIMIT, pane, read_response, valid_id, valid_repository,
    workspace::{
        clear_pending, definitive_rejection, hosted_workspace, load_pending, lock_pending,
        required_option, save_pending,
    },
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io::{self, Write},
    path::Path,
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const SESSIONS: &str = "/v1/sessions";

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Harness {
    Pi,
    Claude,
}

impl Harness {
    fn name(self) -> &'static str {
        match self {
            Self::Pi => "pi",
            Self::Claude => "claude",
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Interface {
    Tui,
    Rpc,
    StreamJson,
}

impl Interface {
    fn name(self) -> &'static str {
        match self {
            Self::Tui => "tui",
            Self::Rpc => "rpc",
            Self::StreamJson => "stream-json",
        }
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
struct Selection {
    harness: Harness,
    interface: Interface,
    model_id: String,
}

impl Selection {
    fn validate(&self) -> Result<()> {
        ensure!(
            matches!(
                (self.harness, self.interface),
                (_, Interface::Tui)
                    | (Harness::Pi, Interface::Rpc)
                    | (Harness::Claude, Interface::StreamJson)
            ),
            "--interface must be tui or rpc for pi, or tui or stream-json for claude"
        );
        ensure!(
            crate::hosted::valid_model(&self.model_id),
            "invalid hosted model ID"
        );
        Ok(())
    }

    fn require_configured(&self, config: &ClientConfig) -> Result<()> {
        ensure!(
            configured_model(config, self.harness)? == self.model_id,
            "client.json model for {} does not match the session model",
            self.harness.name()
        );
        Ok(())
    }

    fn terminal(&self) -> Result<()> {
        if self.interface == Interface::Tui {
            pane::require_terminal()?;
        }
        Ok(())
    }
}

fn configured_model(config: &ClientConfig, harness: Harness) -> Result<&str> {
    config
        .models
        .as_ref()
        .and_then(|models| models.for_harness(harness.name()))
        .with_context(|| format!("client.json models must configure {}", harness.name()))
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Placement {
    session_id: String,
    #[serde(flatten)]
    selection: Selection,
    #[serde(deserialize_with = "required_option")]
    sandbox_id: Option<String>,
    #[serde(deserialize_with = "required_option")]
    resume_from: Option<String>,
}

impl Placement {
    fn validate(&self, session: &str) -> Result<()> {
        ensure!(
            self.session_id == session
                && valid_id(session)
                && self.sandbox_id.as_deref().is_none_or(valid_id)
                && self.resume_from.as_deref().is_none_or(valid_id),
            "invalid hosted session lineage"
        );
        self.selection.validate()
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Starting,
    Running,
    Stopping,
    Suspended,
    Exited,
    Expired,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Suspended => "suspended",
            Self::Exited => "exited",
            Self::Expired => "expired",
        }
    }
}

#[derive(Deserialize)]
struct HostedSession {
    #[serde(flatten)]
    placement: Placement,
    harness_id: String,
    status: Status,
}

impl HostedSession {
    fn validate(&self, session: &str) -> Result<()> {
        self.placement.validate(session)?;
        ensure!(
            valid_id(&self.harness_id)
                && self.placement.resume_from.as_deref() != Some(&self.harness_id),
            "Dispatcher returned an invalid harness ID"
        );
        Ok(())
    }

    fn same_harness(&self, prior: &Self) -> Result<()> {
        ensure!(
            self.harness_id == prior.harness_id && self.placement == prior.placement,
            "Dispatcher returned a different harness placement; run ap resume {} again",
            prior.placement.session_id
        );
        Ok(())
    }

    fn report(&self) -> Result<()> {
        let mut stderr = io::stderr().lock();
        if let Some(id) = &self.placement.sandbox_id {
            writeln!(stderr, "Sandbox: {id}")?;
        }
        writeln!(stderr, "Harness: {}", self.harness_id)?;
        Ok(())
    }
}

pub enum SessionCommand<'a> {
    New {
        repository: &'a str,
        harness: &'a str,
        interface: &'a str,
    },
    List,
    Resume(&'a str),
    Suspend(&'a str),
}

impl<'a> SessionCommand<'a> {
    pub fn parse(args: &'a [String]) -> Option<Self> {
        match args {
            [verb] if verb == "sessions" => Some(Self::List),
            [verb, id] if verb == "resume" && valid_id(id) => Some(Self::Resume(id)),
            [verb, id] if verb == "suspend" && valid_id(id) => Some(Self::Suspend(id)),
            [verb, rest @ ..] if verb == "new" => {
                let (options, []) = rest.as_chunks::<2>() else {
                    return None;
                };
                let (mut repository, mut harness, mut interface) = (None, None, None);
                for [flag, value] in options {
                    let slot = match flag.as_str() {
                        "--github" => &mut repository,
                        "--harness" => &mut harness,
                        "--interface" => &mut interface,
                        _ => return None,
                    };
                    if slot.replace(value.as_str()).is_some() {
                        return None;
                    }
                }
                Some(Self::New {
                    repository: repository?,
                    harness: harness?,
                    interface: interface.unwrap_or("tui"),
                })
            }
            _ => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct PendingSession {
    dispatcher_url: String,
    stage: Stage,
}

#[derive(Deserialize, Serialize)]
enum Stage {
    Workspace(Selection),
    Launch { placement: Placement, body: String },
}

fn pending_name(id: &str) -> String {
    format!("session-{id}-pending.json")
}

fn get_session(
    dispatcher: &Dispatcher,
    id: &str,
    timeout: Duration,
) -> std::result::Result<HostedSession, DispatcherError> {
    read_response(dispatcher.get(&format!("{SESSIONS}/{id}"), timeout))
}

fn wait_harness(
    dispatcher: &Dispatcher,
    prior: HostedSession,
    while_status: impl Fn(Status) -> bool,
    limit: Duration,
) -> Result<HostedSession> {
    let id = &prior.placement.session_id;
    let deadline = Instant::now() + limit;
    let mut retries = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(
            !remaining.is_zero(),
            "timed out waiting for harness {}; check session {id} again",
            prior.harness_id
        );
        match get_session(dispatcher, id, remaining.min(REQUEST_LIMIT)) {
            Ok(current) => {
                current.validate(id)?;
                current.same_harness(&prior)?;
                if !while_status(current.status) {
                    return Ok(current);
                }
                retries = 0;
            }
            Err(error) if error.is_retryable() && retries < MAX_POLL_RETRIES => retries += 1,
            Err(error) => return Err(error.for_operation("session lookup")),
        }
        thread::sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
    }
}

fn list(dispatcher: &Dispatcher) -> Result<()> {
    #[derive(Deserialize)]
    struct Page {
        sessions: Vec<HostedSession>,
        #[serde(deserialize_with = "required_option")]
        next_after: Option<u64>,
    }

    let mut after = 0;
    let mut stdout = io::stdout().lock();
    loop {
        let page: Page =
            read_response(dispatcher.get(&format!("{SESSIONS}?after={after}"), REQUEST_LIMIT))
                .map_err(|error| error.for_operation("session list"))?;
        ensure!(
            page.next_after.is_none_or(|next| next > after),
            "invalid session list cursor"
        );
        for record in &page.sessions {
            record.validate(&record.placement.session_id)?;
        }
        for record in page.sessions {
            let choice = record.placement.selection;
            writeln!(
                stdout,
                "{} {} {} {} {} {} {}",
                record.placement.session_id,
                record.harness_id,
                record.status.name(),
                choice.harness.name(),
                choice.interface.name(),
                choice.model_id,
                record.placement.sandbox_id.as_deref().unwrap_or("-")
            )?;
        }
        match page.next_after {
            Some(next) => after = next,
            None => return Ok(()),
        }
    }
}

fn submit_pending(
    home: &ClientHome,
    dispatcher: &Dispatcher,
    pending: PendingSession,
    replay: bool,
) -> Result<HostedSession> {
    let Stage::Launch { placement, body } = pending.stage else {
        unreachable!()
    };
    let id = &placement.session_id;
    let file = pending_name(id);
    let hint =
        || format!("harness launch not confirmed; run ap resume {id} to retry the exact request");
    let response = dispatcher
        .post(SESSIONS, body)
        .map_err(|error| DispatcherError::Request(error).for_operation("harness launch"))
        .with_context(hint)?;
    let status = response.status();
    if !status.is_success() {
        let rejection = definitive_rejection(response);
        let error = DispatcherError::Status(status).for_operation("harness launch");
        if !replay && rejection.is_some() {
            if placement.resume_from.is_none() {
                save_pending(
                    home,
                    &file,
                    &PendingSession {
                        dispatcher_url: pending.dispatcher_url,
                        stage: Stage::Workspace(placement.selection),
                    },
                    true,
                )?;
            } else {
                clear_pending(home, &file)?;
            }
        }
        let error = match rejection {
            Some("operation_conflict") if placement.resume_from.is_some() => error.context(format!(
                "cannot replace the prior harness yet: its authorization may still be charged until the original lease expires, or the placement may have changed; retry ap resume {id}")),
            Some("capacity_exhausted") => error.context("Broker has no capacity for this harness"),
            _ => error,
        };
        return Err(if replay || rejection.is_none() {
            error.context(hint())
        } else {
            error
        });
    }
    let receipt = (|| {
        let receipt: HostedSession =
            read_response(Ok(response)).map_err(|error| error.for_operation("harness launch"))?;
        receipt.validate(id)?;
        ensure!(
            receipt.placement == placement,
            "Dispatcher returned mismatched signed harness placement"
        );
        Ok::<_, anyhow::Error>(receipt)
    })()
    .with_context(hint)?;
    clear_pending(home, &file)?;
    Ok(receipt)
}

fn launch(
    home: &ClientHome,
    config: &ClientConfig,
    dispatcher: &Dispatcher,
    placement: Placement,
) -> Result<HostedSession> {
    let id = &placement.session_id;
    placement.validate(id)?;
    let mut claims = config.bindings(120)?;
    claims["session_id"] = json!(placement.session_id);
    claims["sandbox_id"] = json!(placement.sandbox_id);
    claims["resume_from"] = json!(placement.resume_from);
    claims["harness"] = json!(placement.selection.harness);
    claims["interface"] = json!(placement.selection.interface);
    claims["model_id"] = json!(placement.selection.model_id);
    claims["jti"] = json!(Uuid::new_v4().simple().to_string());
    claims["lease_seconds"] = json!(LEASE_SECONDS);
    let token = home.sign(claims, "ap-host+jwt")?;
    let file = pending_name(id);
    let replace = placement.resume_from.is_none();
    let pending = PendingSession {
        dispatcher_url: config.dispatcher_url.clone(),
        stage: Stage::Launch {
            placement,
            body: json!({ "launch": token }).to_string(),
        },
    };
    save_pending(home, &file, &pending, replace)?;
    submit_pending(home, dispatcher, pending, false)
}

fn suspend(
    home: &ClientHome,
    config: &ClientConfig,
    dispatcher: &Dispatcher,
    current: HostedSession,
) -> Result<()> {
    if current.status == Status::Suspended {
        return Ok(());
    }
    ensure!(
        matches!(
            current.status,
            Status::Starting | Status::Running | Status::Stopping
        ),
        "harness is {}; cannot suspend it",
        current.status.name()
    );
    let id = &current.placement.session_id;
    let mut claims = config.bindings(60)?;
    claims["session_id"] = json!(id);
    claims["sub"] = json!(current.harness_id);
    let token = home.sign(claims, "ap-host-suspend+jwt")?;
    let response = dispatcher.post(
        &format!("{SESSIONS}/{id}/suspend"),
        json!({ "launch": token }).to_string(),
    );
    let receipt: HostedSession =
        read_response(response).map_err(|error| error.for_operation("harness suspend"))?;
    receipt.validate(id)?;
    receipt.same_harness(&current)?;
    let receipt = if receipt.status == Status::Suspended {
        receipt
    } else {
        wait_harness(
            dispatcher,
            receipt,
            |status| {
                matches!(
                    status,
                    Status::Starting | Status::Running | Status::Stopping
                )
            },
            REQUEST_LIMIT,
        )?
    };
    ensure!(
        receipt.status == Status::Suspended,
        "harness is {}, not suspended",
        receipt.status.name()
    );
    writeln!(
        io::stderr().lock(),
        "Harness suspended; workspace unchanged"
    )?;
    Ok(())
}

fn initial_placement(
    home: &ClientHome,
    config: &ClientConfig,
    dispatcher: &Dispatcher,
    id: &str,
    selection: Selection,
    new: bool,
) -> Result<HostedSession> {
    selection.validate()?;
    selection.terminal()?;
    selection.require_configured(config)?;
    let sandbox = hosted_workspace(home, config, dispatcher, id, None, new)?;
    launch(
        home,
        config,
        dispatcher,
        Placement {
            session_id: id.to_owned(),
            selection,
            sandbox_id: Some(sandbox),
            resume_from: None,
        },
    )
}

fn resume(
    home: &ClientHome,
    config: &ClientConfig,
    dispatcher: &Dispatcher,
    id: &str,
) -> Result<(HostedSession, bool)> {
    if let Some(pending) = load_pending::<PendingSession>(home, &pending_name(id))? {
        ensure!(
            pending.dispatcher_url == config.dispatcher_url,
            "client.json Dispatcher URL has changed"
        );
        let receipt = match pending.stage {
            Stage::Workspace(selection) => {
                initial_placement(home, config, dispatcher, id, selection, false)?
            }
            Stage::Launch { ref placement, .. } => {
                placement.validate(id)?;
                placement.selection.terminal()?;
                submit_pending(home, dispatcher, pending, true)?
            }
        };
        return Ok((receipt, true));
    }
    let mut current = get_session(dispatcher, id, REQUEST_LIMIT)
        .map_err(|error| error.for_operation("session lookup"))?;
    current.validate(id)?;
    current.placement.selection.terminal()?;
    if matches!(current.status, Status::Starting | Status::Stopping) {
        current = wait_harness(
            dispatcher,
            current,
            |status| matches!(status, Status::Starting | Status::Stopping),
            WAIT_LIMIT,
        )?;
    }
    if current.status == Status::Running {
        return Ok((current, false));
    }
    let selection = current.placement.selection;
    selection.require_configured(config)?;
    let sandbox_id = match current.placement.sandbox_id.as_deref() {
        Some(prior) => Some(hosted_workspace(
            home,
            config,
            dispatcher,
            id,
            Some(prior),
            false,
        )?),
        None => None,
    };
    let receipt = launch(
        home,
        config,
        dispatcher,
        Placement {
            session_id: id.to_owned(),
            selection,
            sandbox_id,
            resume_from: Some(current.harness_id),
        },
    )?;
    Ok((receipt, true))
}

pub fn session(home: &Path, uid: u32, command: SessionCommand<'_>) -> Result<ExitCode> {
    let home = ClientHome::open(home, uid)?;
    let config = home.config()?;
    let dispatcher = Dispatcher::open(&home, &config)?;
    let (id, selection, suspending) = match command {
        SessionCommand::List => {
            list(&dispatcher)?;
            return Ok(ExitCode::SUCCESS);
        }
        SessionCommand::Resume(id) => (id.to_owned(), None, false),
        SessionCommand::Suspend(id) => (id.to_owned(), None, true),
        SessionCommand::New {
            repository,
            harness,
            interface,
        } => {
            ensure!(
                valid_repository(repository) && repository == config.repository,
                "--github must match the repository in client.json"
            );
            let harness = match harness {
                "pi" => Harness::Pi,
                "claude" => Harness::Claude,
                _ => bail!("--harness must be pi or claude"),
            };
            let interface = match interface {
                "tui" => Interface::Tui,
                "rpc" => Interface::Rpc,
                "stream-json" => Interface::StreamJson,
                _ => bail!("--interface must be tui, rpc or stream-json"),
            };
            let selection = Selection {
                harness,
                interface,
                model_id: configured_model(&config, harness)?.to_owned(),
            };
            selection.validate()?;
            selection.terminal()?;
            (Uuid::new_v4().simple().to_string(), Some(selection), false)
        }
    };
    writeln!(io::stderr().lock(), "Session: {id}")?;
    let lock = lock_pending(
        &home,
        &format!("session-{id}.lock"),
        "hosted session operation",
    )?;
    if suspending {
        let current = get_session(&dispatcher, &id, REQUEST_LIMIT)
            .map_err(|error| error.for_operation("session lookup"))?;
        current.validate(&id)?;
        current.report()?;
        suspend(&home, &config, &dispatcher, current)?;
        return Ok(ExitCode::SUCCESS);
    }
    let (mut receipt, launched) = if let Some(selection) = selection {
        save_pending(
            &home,
            &pending_name(&id),
            &PendingSession {
                dispatcher_url: config.dispatcher_url.clone(),
                stage: Stage::Workspace(selection.clone()),
            },
            false,
        )?;
        (
            initial_placement(&home, &config, &dispatcher, &id, selection, true)?,
            true,
        )
    } else {
        resume(&home, &config, &dispatcher, &id)?
    };
    receipt.report()?;
    if launched {
        receipt = wait_harness(
            &dispatcher,
            receipt,
            |status| status == Status::Starting,
            WAIT_LIMIT,
        )?;
    }
    ensure!(
        receipt.status == Status::Running,
        "harness {} is {}; use ap resume {id} to reconnect or wake it",
        receipt.harness_id,
        receipt.status.name()
    );
    drop(lock);
    pane::attach(
        dispatcher,
        format!("{SESSIONS}/{id}/pane"),
        receipt.harness_id,
        receipt.placement.selection.interface == Interface::Tui,
        launched,
    )?;
    Ok(ExitCode::SUCCESS)
}
