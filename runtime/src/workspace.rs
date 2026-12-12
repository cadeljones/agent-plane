use crate::{
    ApiResult, Launch, Runtime, engine, internal,
    lease::{Lease, LifecycleGrant, Workspace, valid_id},
    machine::{self, Output},
    reservations::durable,
    status,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path as RoutePath, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    routing::post,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{
    io::AsyncWriteExt,
    net::UnixListener,
    process::Command,
    sync::Mutex,
    time::{sleep, timeout},
};

const REPO: &str = "/workspace/repo";
const SCRIPT: &str = include_str!("tool.py");

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "tool",
    content = "arguments",
    rename_all = "lowercase",
    deny_unknown_fields
)]
enum Tool {
    Bash {
        command: String,
    },
    Read {
        path: String,
    },
    Write {
        path: String,
        content: String,
    },
    Edit {
        path: String,
        #[serde(rename = "oldText")]
        old_text: String,
        #[serde(rename = "newText")]
        new_text: String,
    },
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Owner {
    session_id: String,
    project: String,
    compartment: String,
    repository: String,
    cpus: u8,
    memory_mib: u32,
}

struct Guest {
    smolvm: PathBuf,
    state: PathBuf,
    job: PathBuf,
    token: String,
    deadline: SystemTime,
    busy: Mutex<()>,
}

pub async fn suspend(
    State(runtime): State<Arc<Runtime>>,
    RoutePath(id): RoutePath<String>,
    Json(body): Json<Launch>,
) -> ApiResult {
    LifecycleGrant::verify(
        &body.lease,
        &runtime.key,
        &runtime.config.host_id,
        &id,
        "ap-suspend+jwt",
    )
    .map_err(|_| StatusCode::FORBIDDEN)?;
    let job = Path::new("jobs").join(&id);
    if !job.join("workspace").is_file() {
        return Err(StatusCode::NOT_FOUND);
    }
    if !job.join("ready").is_file() {
        return Err(StatusCode::CONFLICT);
    }
    File::create(job.join("suspend")).map_err(internal)?;
    status(State(runtime), RoutePath(id)).await
}

pub async fn archive(
    State(runtime): State<Arc<Runtime>>,
    RoutePath(id): RoutePath<String>,
    Json(body): Json<Launch>,
) -> ApiResult {
    LifecycleGrant::verify(
        &body.lease,
        &runtime.key,
        &runtime.config.host_id,
        &id,
        "ap-archive+jwt",
    )
    .map_err(|_| StatusCode::FORBIDDEN)?;
    let job = Path::new("jobs").join(&id);
    if !job.join("workspace").is_file() {
        return Err(StatusCode::NOT_FOUND);
    }
    if !job.join("result").is_file() || !job.join("suspended").is_file() {
        return Err(StatusCode::CONFLICT);
    }
    if job.join("archived").is_file() {
        return status(State(runtime), RoutePath(id)).await;
    }
    let placement = id.clone();
    tokio::task::spawn_blocking(move || discard(&job, &placement))
        .await
        .map_err(internal)??;
    status(State(runtime), RoutePath(id)).await
}

fn discard(job: &Path, placement: &str) -> Result<(), StatusCode> {
    let workspace = fs::read_to_string(job.join("workspace")).map_err(internal)?;
    if !valid_id(&workspace) {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let dir = Path::new("spaces").join(workspace);
    let lock = File::open(&dir).map_err(internal)?;
    lock.try_lock().map_err(|_| StatusCode::CONFLICT)?;
    if fs::read_to_string(dir.join("placement")).map_err(internal)? != placement {
        return Err(StatusCode::CONFLICT);
    }
    File::create(job.join("archiving")).map_err(internal)?;
    durable(&File::open(job).map_err(internal)?).map_err(internal)?;
    let disk = dir.join("vm");
    if disk.try_exists().map_err(internal)? {
        fs::remove_dir_all(disk).map_err(internal)?;
        durable(&lock).map_err(internal)?;
    }
    fs::rename(job.join("archiving"), job.join("archived")).map_err(internal)?;
    durable(&File::open(job).map_err(internal)?).map_err(internal)?;
    Ok(())
}

impl Guest {
    fn command(&self, operation: &str) -> Command {
        let mut cmd = Command::new(&self.smolvm);
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.state)
            .env("SMOLVM_IMAGE_SEEDS", "0")
            .env("SMOLVM_BOOT_BINARY", self.job.join(engine::ENTRY))
            .env("AP_RUNTIME_SMOLVM", &self.smolvm)
            .current_dir(&self.state)
            .args(["machine", operation, "--name", "box", "--state-dir"])
            .arg(&self.state)
            .kill_on_drop(true);
        cmd
    }

    async fn manage(&self, op: &str, args: &[&str]) -> Result<()> {
        let output = self.command(op).args(args).output().await?;
        ensure!(
            output.status.success(),
            "machine {op} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    async fn exec(&self, dir: &str, args: &[&str], data: Vec<u8>) -> Result<Output> {
        let left = self
            .deadline
            .duration_since(SystemTime::now())?
            .as_secs()
            .min(120);
        ensure!(left > 0, "workspace lease expiring");
        let mut child = self
            .command("exec")
            .args(["-i", "-w", dir, "--timeout", &format!("{left}s"), "--"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().context("missing guest stdin")?;
        let stdout = child.stdout.take().context("missing guest stdout")?;
        let stderr = child.stderr.take().context("missing guest stderr")?;
        let send = async move { input.write_all(&data).await };
        let (exit, sent, out, err) = timeout(Duration::from_secs(left + 2), async {
            tokio::join!(
                child.wait(),
                send,
                machine::drain(stdout),
                machine::drain(stderr)
            )
        })
        .await?;
        sent?;
        Ok(Output {
            exit_code: exit?.code().unwrap_or(125),
            stdout: String::from_utf8_lossy(&out?).into_owned(),
            stderr: String::from_utf8_lossy(&err?).into_owned(),
        })
    }

    async fn prepare(&self, lease: &Lease, space: &Workspace) -> Result<()> {
        if space.resume_from.is_none() {
            self.manage(
                "create",
                &[
                    "--image",
                    machine::IMAGE,
                    "--block-private",
                    "--allow-host",
                    "github.com",
                    "--storage",
                    "2",
                    "--overlay",
                    "2",
                    "--cpus",
                    &lease.cpus.to_string(),
                    "--mem",
                    &lease.memory_mib.to_string(),
                    "--",
                    "/bin/sleep",
                    "infinity",
                ],
            )
            .await?;
        }
        self.manage("start", &[]).await?;
        if space.resume_from.is_none() {
            let checkout = self
                .exec(
                    "/",
                    &[
                        "git",
                        "clone",
                        "--quiet",
                        "--depth",
                        "1",
                        &format!("https://github.com/{}.git", lease.repository),
                        REPO,
                    ],
                    vec![],
                )
                .await?;
            ensure!(checkout.exit_code == 0, "checkout failed");
            self.hook(".agents/setup").await?;
        }
        self.hook(".agents/resume").await
    }

    async fn hook(&self, path: &str) -> Result<()> {
        let result = self
            .exec(
                REPO,
                &[
                    "/bin/sh",
                    "-ec",
                    r#"if test -f "$1"; then exec "$1"; fi"#,
                    "sh",
                    path,
                ],
                vec![],
            )
            .await?;
        ensure!(result.exit_code == 0, "{path} failed");
        Ok(())
    }
}

async fn tool(
    State(guest): State<Arc<Guest>>,
    headers: HeaderMap,
    Json(request): Json<Tool>,
) -> Result<Json<Output>, StatusCode> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let token = values
        .next()
        .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let hash = format!("{:x}", Sha256::digest(token));
    if values.next().is_some() || !bool::from(hash.as_bytes().ct_eq(guest.token.as_bytes())) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let _lock = guest.busy.try_lock().map_err(|_| StatusCode::CONFLICT)?;
    if SystemTime::now() >= guest.deadline
        || guest.job.join("suspend").try_exists().map_err(internal)?
    {
        return Err(StatusCode::GONE);
    }
    let data = serde_json::to_vec(&request).map_err(internal)?;
    let output = guest
        .exec(REPO, &["python3", "-I", "-S", "-c", SCRIPT], data)
        .await
        .map_err(internal)?;
    Ok(Json(output))
}

fn acquire(job: &Path, lease: &Lease, space: &Workspace) -> Result<(PathBuf, File)> {
    let root = std::env::current_dir()?.join("spaces");
    fs::create_dir_all(&root)?;
    let dir = root.join(&space.id);
    let owner = Owner {
        session_id: space.session_id.clone(),
        project: space.project.clone(),
        compartment: space.compartment.clone(),
        repository: lease.repository.clone(),
        cpus: lease.cpus,
        memory_mib: lease.memory_mib,
    };
    if space.resume_from.is_none() {
        fs::create_dir(&dir)?;
        fs::write(dir.join("owner"), serde_json::to_vec(&owner)?)?;
        durable(&File::open(dir.join("owner"))?)?;
        fs::create_dir(dir.join("vm"))?;
    }
    let lock = File::open(&dir)?;
    lock.try_lock()?;
    let stored: Owner = serde_json::from_slice(&fs::read(dir.join("owner"))?)?;
    ensure!(stored == owner, "workspace owner mismatch");
    if let Some(previous) = &space.resume_from {
        let prior = job.parent().context("missing job root")?.join(previous);
        ensure!(
            prior.join("result").is_file()
                && prior.join("suspended").is_file()
                && !prior.join("archiving").try_exists()?
                && !prior.join("archived").try_exists()?
                && fs::read_to_string(dir.join("placement"))? == *previous
                && dir.join("vm").is_dir(),
            "stale or unavailable placement"
        );
    }
    Ok((dir, lock))
}

pub async fn run(job: &Path, smolvm: &Path, lease: &Lease, space: &Workspace) -> Result<Output> {
    let (dir, _lock) = acquire(job, lease, space)?;
    let deadline = UNIX_EPOCH + Duration::from_secs(lease.exp);
    let guest = Arc::new(Guest {
        smolvm: smolvm.to_owned(),
        state: dir.join("vm"),
        job: job.to_owned(),
        token: space.token_sha256.clone(),
        deadline,
        busy: Mutex::new(()),
    });
    let serve = async {
        guest.prepare(lease, space).await?;
        let endpoint = Path::new("tools").join(&lease.sub);
        fs::create_dir_all("tools")?;
        let listener = UnixListener::bind(&endpoint)?;
        let app = Router::new()
            .route("/v1/tools", post(tool))
            .layer(DefaultBodyLimit::max(512 * 1024))
            .with_state(guest.clone());
        let placement = tempfile::NamedTempFile::new_in(&dir)?;
        fs::write(placement.path(), &lease.sub)?;
        durable(placement.as_file())?;
        placement.persist(dir.join("placement"))?;
        durable(&File::open(&dir)?)?;
        File::create_new(job.join("ready"))?;
        tokio::select! {
            result=axum::serve(listener,app)=>{result?;anyhow::bail!("tool listener stopped")},
            result=wait_for_suspend(&guest)=>result,
        }
    };
    let result = tokio::select! {
        result=serve=>result,
        _=machine::expiry(deadline)=>Ok(()),
    };
    if job.join("ready").is_file() {
        fs::remove_file(Path::new("tools").join(&lease.sub))?;
    }
    if engine::idle_gate(job, true)?.is_none() {
        timeout(Duration::from_secs(15), guest.manage("stop", &[])).await??;
    }
    result?;
    ensure!(
        job.join("ready").is_file(),
        "workspace did not become ready"
    );
    File::create_new(job.join("suspended"))?;
    durable(&File::open(job)?)?;
    Ok(Output {
        exit_code: 0,
        stdout: String::new(),
        stderr: String::new(),
    })
}

async fn wait_for_suspend(guest: &Guest) -> Result<()> {
    let job = &guest.job;
    loop {
        sleep(Duration::from_millis(250)).await;
        if job.join("suspend").try_exists()? {
            let _idle = guest.busy.lock().await;
            return Ok(());
        }
        ensure!(
            engine::idle_gate(job, true)?.is_none(),
            "workspace VM stopped unexpectedly"
        );
    }
}
