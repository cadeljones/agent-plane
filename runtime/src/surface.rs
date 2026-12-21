//! Opt-in external execution. Only a trusted local driver receives socket paths.
//! Signed grants, admission, tool authorization and pane ownership stay here.
use crate::{Config, Lease, Output, machine, reservations::Completion, workspace};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::Stdio,
    time::{Duration, UNIX_EPOCH},
};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, process::Command, time::timeout};

pub fn command(driver: &Path, op: &str, id: &str) -> Command {
    let mut child = Command::new(driver);
    child
        .env_clear()
        .env("PATH", crate::engine::SYSTEM_PATH)
        .args([op, id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    child
}

pub async fn invoke(driver: &Path, op: &str, id: &str, input: Value) -> Result<Output> {
    let call = exchange(driver, op, id, input);
    match op {
        // Both run loops already race the entire operation against lease expiry.
        "create" | "wake" | "snapshot" | "run" => call.await,
        "tool" => timeout(Duration::from_secs(crate::engine::TOOL_EXEC_TIMEOUT_SECS), call).await?,
        // Reconciliation must remain bounded even after the lease expires.
        _ => timeout(Duration::from_secs(60), call).await?,
    }
}

async fn exchange(driver: &Path, op: &str, id: &str, input: Value) -> Result<Output> {
    let mut child = command(driver, op, id).spawn()?;
    let mut stdin = child.stdin.take().context("driver input")?;
    let stdout = child.stdout.take().context("driver output")?;
    let bytes = serde_json::to_vec(&input)?;
    let send = async move { stdin.write_all(&bytes).await };
    // Two streams, up to six JSON bytes per escaped byte, plus framing.
    // Stop oversized frames without waiting for a blocked writer to exit.
    const FRAME_LIMIT: usize = 12 * machine::LIMIT + 4096;
    let receive = async move {
        let mut frame = Vec::new();
        stdout.take((FRAME_LIMIT + 1) as u64).read_to_end(&mut frame).await?;
        if frame.len() > FRAME_LIMIT {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "oversized driver response"));
        }
        Ok(frame)
    };
    let (status, (), frame) = tokio::try_join!(child.wait(), send, receive)?;
    ensure!(status.success(), "external {op} failed");
    let mut output: Output = serde_json::from_slice(&frame)?;
    for stream in [&mut output.stdout, &mut output.stderr] {
        if stream.len() > machine::LIMIT {
            stream.truncate(stream.floor_char_boundary(machine::LIMIT));
            stream.push_str("\n[output truncated]\n");
        }
    }
    // Only workloads have a user-visible exit status. A lifecycle error
    // must never authorize a state transition, even if the transport worked.
    ensure!(
        matches!(op, "run" | "tool") || output.exit_code == 0,
        "external {op} returned status {}",
        output.exit_code
    );
    Ok(output)
}

pub async fn prepare(driver: &Path, lease: &Lease, scope: Option<&str>) -> Result<()> {
    let space = lease.workspace.as_ref();
    let op = if space.is_some_and(|s| s.resume_from.is_some()) {
        "wake"
    } else {
        "create"
    };
    invoke(driver, op, space.map_or(lease.sub.as_str(),|s|s.id.as_str()), json!({
        "repository":lease.repository, "cpus":lease.cpus, "memory_mib":lease.memory_mib,
        "expires":lease.exp, "setup":lease.setup_script, "resume":lease.resume_script,
        "identity":lease.sub, "skip_setup":lease.skip_setup,"git":space.and_then(|w| w.git.as_ref()),
        "git_bootstrap":crate::scripts::git_identity_bootstrap(),
        "scope":scope, "build":lease.snapshot.as_ref().is_some_and(|s|s.build)
    })).await?;
    Ok(())
}

pub async fn run(
    driver: &Path,
    job: &Path,
    config: &Config,
    lease: &Lease,
    scope: Option<&str>,
) -> Result<Completion> {
    ensure!(
        lease
            .network
            .as_ref()
            .is_none_or(|n| matches!(n.mode, crate::lease::NetworkMode::None))
            && lease.git.is_none()
            && lease.scratch_git_url.is_none()
            && lease.git_ref.is_none()
            && lease.artifacts.is_empty()
            && lease.egress_attestation.is_none()
            && lease.workspace.as_ref().is_none_or(|w| w
                .git
                .as_ref()
                .is_none_or(|g| g.stand_in_token.is_none())
                && w.artifacts.is_empty()
                && w.scratch_git_url.is_none()
                && w.git_ref.is_none()),
        "unsupported external sandbox policy"
    );
    let id = &lease.sub;
    if let Some(space) = &lease.workspace {
        workspace::run(job, config, lease, space, scope.context("missing scope")?).await?;
        return Ok(Completion::suspended());
    }
    let deadline = UNIX_EPOCH + Duration::from_secs(lease.exp);
    let start = async {
        prepare(driver, lease, scope).await?;
        if lease.snapshot.as_ref().is_some_and(|s| s.build) {
            return invoke(driver, "snapshot", id, json!({"scope":scope})).await;
        }
        invoke(driver, "run", id, json!({"command":lease.command})).await
    };
    let result = tokio::select! {
        _ = async { while matches!(crate::reservations::ending(job),Ok(false)) {tokio::time::sleep(Duration::from_millis(200)).await;} } => Err(anyhow::anyhow!("command canceled")),
        _ = machine::expiry(deadline) => Err(anyhow::anyhow!("lease expired")),
        output = start => output,
    };
    if !lease.snapshot.as_ref().is_some_and(|s| s.build) || result.is_err() {
        invoke(driver, "terminate", id, Value::Null).await?;
    }
    Ok(Completion::exited(result?))
}
