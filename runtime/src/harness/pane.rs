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
    process::Child,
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

impl History {
    fn start(&self) -> u64 {
        self.end - self.bytes.len() as u64
    }

    fn frame(&self, offset: u64) -> Result<Frame, StatusCode> {
        let start = self.start();
        if offset < start || offset > self.end {
            return Err(StatusCode::CONFLICT);
        }
        let index = (offset - start) as usize;
        let data: Vec<_> = self.bytes.iter().skip(index).take(32768).copied().collect();
        let offset = offset + data.len() as u64;
        Ok(Frame {
            offset,
            data: URL_SAFE_NO_PAD.encode(data),
            closed: self.closed && offset == self.end,
        })
    }
}

struct Channel {
    token: String,
    input: Mutex<Option<Box<dyn tokio::io::AsyncWrite + Send + Unpin>>>,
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
        let output = child.stdout.take().context("missing pane output")?;
        Self::open(input, output, job, token)
    }

    pub fn open(
        input: impl tokio::io::AsyncWrite + Send + Unpin + 'static,
        mut output: impl tokio::io::AsyncRead + Send + Unpin + 'static,
        job: &Path,
        token: String,
    ) -> Result<Self> {
        let listener = UnixListener::bind(engine::State::path(job).join("pane"))?;
        std::fs::write(job.join("pane-hash"), Sha256::digest(token.as_bytes()))?;
        let channel = Arc::new(Channel {
            token,
            input: Mutex::new(Some(Box::new(input))),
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
    let offset = request.offset.unwrap_or_else(|| history.start());
    let frame = if !input.is_empty() || request.eof {
        let mut guard = channel.input.try_lock().map_err(|_| StatusCode::CONFLICT)?;
        let frame = history.frame(offset)?;
        drop(history);
        let mut stream = guard.take().ok_or(StatusCode::GONE)?;
        timeout(Duration::from_secs(3), stream.write_all(&input))
            .await
            .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
            .map_err(|_| StatusCode::GONE)?;
        if !request.eof {
            *guard = Some(stream);
        }
        frame
    } else {
        if offset == history.end && !history.closed {
            drop(history);
            let _ = timeout(Duration::from_secs(2), changed).await;
            history = channel.history.lock().await;
        }
        history.frame(offset)?
    };
    if frame.closed {
        channel.drained.notify_one();
    }
    Ok(Json(frame))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use tokio::{process::Command, task::yield_now};

    fn open_pane() -> (Arc<Channel>, Child) {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let channel = Arc::new(Channel {
            token: "pane-token".into(),
            input: Mutex::new(Some(Box::new(child.stdin.take().unwrap()))),
            history: Mutex::new(History {
                bytes: VecDeque::from(b"before".to_vec()),
                end: 6,
                closed: false,
            }),
            changed: Notify::new(),
            drained: Notify::new(),
        });
        (channel, child)
    }

    async fn write_input(channel: Arc<Channel>, input: &[u8]) -> Result<Json<Frame>, StatusCode> {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, "Bearer pane-token".parse().unwrap());
        exchange(
            State(channel),
            headers,
            Json(Exchange {
                offset: Some(0),
                input: URL_SAFE_NO_PAD.encode(input),
                eof: false,
            }),
        )
        .await
    }

    #[tokio::test]
    async fn exchange_returns_pre_write_frame_when_history_rolls_over() {
        let (channel, mut child) = open_pane();
        let mut stdout = child.stdout.take().unwrap();
        let input = vec![b'x'; 2 * HISTORY];
        let write = tokio::spawn({
            let channel = channel.clone();
            let input = input.clone();
            async move { write_input(channel, &input).await }
        });
        timeout(Duration::from_secs(2), async {
            while channel.input.try_lock().is_ok() {
                yield_now().await;
            }
        })
        .await
        .unwrap();
        {
            let mut history = channel.history.lock().await;
            history.bytes = VecDeque::from(vec![b'y'; HISTORY]);
            history.end += HISTORY as u64;
        }
        let mut delivered = vec![0; input.len()];
        timeout(Duration::from_secs(2), stdout.read_exact(&mut delivered))
            .await
            .unwrap()
            .unwrap();
        let Json(frame) = write.await.unwrap().unwrap();
        assert_eq!(frame.offset, 6);
        assert_eq!(URL_SAFE_NO_PAD.decode(frame.data).unwrap(), b"before");
        assert_eq!(delivered, input);
        assert!(matches!(
            write_input(channel, b"retry").await,
            Err(StatusCode::CONFLICT)
        ));
    }

    async fn assert_stalled_input_is_fenced(cancel: bool) {
        let (channel, mut child) = open_pane();
        let mut stdout = child.stdout.take().unwrap();
        let write = tokio::spawn({
            let channel = channel.clone();
            async move { write_input(channel, &vec![b'x'; 2 * HISTORY]).await }
        });
        assert_eq!(
            timeout(Duration::from_secs(2), stdout.read_u8())
                .await
                .unwrap()
                .unwrap(),
            b'x'
        );
        if cancel {
            write.abort();
            assert!(matches!(write.await, Err(error) if error.is_cancelled()));
        } else {
            assert!(matches!(
                write.await.unwrap(),
                Err(StatusCode::GATEWAY_TIMEOUT)
            ));
        }
        assert!(matches!(
            write_input(channel, b"retry").await,
            Err(StatusCode::GONE)
        ));
        let mut delivered = Vec::new();
        timeout(Duration::from_secs(2), stdout.read_to_end(&mut delivered))
            .await
            .unwrap()
            .unwrap();
        assert!(delivered.len() + 1 < 2 * HISTORY);
        assert!(delivered.iter().all(|byte| *byte == b'x'));
        assert!(child.wait().await.unwrap().success());
    }

    #[tokio::test]
    async fn exchange_fences_stdin_after_timed_out_partial_input() {
        assert_stalled_input_is_fenced(false).await;
    }

    #[tokio::test]
    async fn exchange_fences_stdin_when_partial_input_is_canceled() {
        assert_stalled_input_is_fenced(true).await;
    }
}
