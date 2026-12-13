use super::{job_for, relay};
use crate::{
    engine, lease,
    reservations::{Claim, ending},
};
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path as RoutePath, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::post,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, path::Path, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
    process::{Child, ChildStdin},
    sync::{Mutex, Notify},
    task::JoinHandle,
    time::timeout,
};

const HISTORY: usize = 1024 * 1024;
const LIMIT: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    offset: Option<u64>,
    input: String,
    eof: bool,
}

#[derive(Serialize)]
struct Frame {
    offset: u64,
    data: String,
    closed: bool,
}

#[derive(Default)]
struct History {
    bytes: VecDeque<u8>,
    end: u64,
    closed: bool,
}

struct Channel {
    token: String,
    input: Mutex<Option<ChildStdin>>,
    history: Mutex<History>,
    changed: Notify,
    drained: Notify,
}

pub struct Pane {
    channel: Arc<Channel>,
    reader: JoinHandle<std::io::Result<()>>,
    server: JoinHandle<std::io::Result<()>>,
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.reader.abort();
        self.server.abort();
    }
}

impl Pane {
    pub fn start(child: &mut Child, job: &Path, token: String) -> Result<Self> {
        let input = child.stdin.take().context("missing pane input")?;
        let mut output = child.stdout.take().context("missing pane output")?;
        let listener = UnixListener::bind(engine::State::path(job).join("pane"))?;
        std::fs::write(job.join("pane-hash"), Sha256::digest(token.as_bytes()))?;
        let channel = Arc::new(Channel {
            token,
            input: Mutex::new(Some(input)),
            history: Mutex::default(),
            changed: Notify::new(),
            drained: Notify::new(),
        });
        let app = Router::new()
            .route("/pane", post(exchange))
            .layer(DefaultBodyLimit::max(LIMIT))
            .with_state(channel.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let source = channel.clone();
        let reader = tokio::spawn(async move {
            let mut buf = [0; 8192];
            loop {
                let n = output.read(&mut buf).await?;
                let mut h = source.history.lock().await;
                if n == 0 {
                    h.closed = true;
                    source.changed.notify_waiters();
                    return Ok(());
                }
                let excess = (h.bytes.len() + n).saturating_sub(HISTORY);
                h.bytes.drain(..excess);
                h.bytes.extend(&buf[..n]);
                h.end += n as u64;
                source.changed.notify_waiters();
            }
        });
        Ok(Self {
            channel,
            reader,
            server,
        })
    }

    pub async fn finish(&mut self) -> Result<()> {
        timeout(Duration::from_secs(3), &mut self.reader).await???;
        if timeout(Duration::from_secs(5), self.channel.drained.notified())
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }
}

async fn exchange(
    State(channel): State<Arc<Channel>>,
    headers: HeaderMap,
    Json(request): Json<Exchange>,
) -> Result<Json<Frame>, StatusCode> {
    if !relay::authorized(&headers, &channel.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let input = URL_SAFE_NO_PAD
        .decode(request.input)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let changed = channel.changed.notified();
    let mut history = channel.history.lock().await;
    let start = history.end - history.bytes.len() as u64;
    let offset = request.offset.unwrap_or(start);
    if offset < start || offset > history.end {
        return Err(StatusCode::CONFLICT);
    }
    if !input.is_empty() || request.eof {
        drop(history);
        let mut guard = channel.input.try_lock().map_err(|_| StatusCode::CONFLICT)?;
        let stream = guard.as_mut().ok_or(StatusCode::GONE)?;
        timeout(Duration::from_secs(3), stream.write_all(&input))
            .await
            .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
            .map_err(|_| StatusCode::GONE)?;
        if request.eof {
            guard.take();
        }
        history = channel.history.lock().await;
    } else if offset == history.end && !history.closed {
        drop(history);
        let _ = timeout(Duration::from_secs(2), changed).await;
        history = channel.history.lock().await;
    }
    let start = history.end - history.bytes.len() as u64;
    let index = offset.checked_sub(start).ok_or(StatusCode::CONFLICT)? as usize;
    let data: Vec<_> = history
        .bytes
        .iter()
        .skip(index)
        .take(32768)
        .copied()
        .collect();
    let offset = offset + data.len() as u64;
    let closed = history.closed && offset == history.end;
    if closed {
        channel.drained.notify_one();
    }
    Ok(Json(Frame {
        offset,
        data: URL_SAFE_NO_PAD.encode(data),
        closed,
    }))
}

pub async fn forward(
    RoutePath(id): RoutePath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let token = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if values.next().is_some() || token.len() != 86 || body.len() > LIMIT {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let job = job_for(&id).map_err(|_| StatusCode::UNAUTHORIZED)?;
    let hash = std::fs::read(job.join("pane-hash")).map_err(|_| StatusCode::UNAUTHORIZED)?;
    if !bool::from(hash.ct_eq(&Sha256::digest(token.as_bytes()))) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let claim = Claim::read(&job).map_err(crate::internal)?;
    if lease::now().map_err(crate::internal)? >= claim.exp
        || ending(&job).map_err(crate::internal)?
        || job.join("suspend").is_file()
        || !job.join("ready").is_file()
    {
        return Err(StatusCode::GONE);
    }
    relay::send(
        &engine::State::path(&job).join("pane"),
        "/pane",
        token,
        body,
    )
    .await
}
