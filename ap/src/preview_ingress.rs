use crate::preview_install::{BROWSER_SOCKET, require_socket};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    fs::{File, OpenOptions, TryLockError},
    io,
    net::{Ipv4Addr, TcpListener as StdTcpListener},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{self as async_io, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, UnixStream},
    sync::Semaphore,
    time::timeout,
};

pub const COMMAND: &str = "preview-ingress";
pub const EXECUTABLE: &str = "ap-preview-ingress";
const CONNECTIONS: usize = 64;
const DIAL_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const STREAM_TIMEOUT: Duration = Duration::from_secs(330);

pub fn run(port: u16) -> Result<()> {
    ensure!(port >= 1024, "invalid preview ingress port");
    let exe = env::current_exe()?;
    ensure!(
        exe.file_name().is_some_and(|name| name == EXECUTABLE),
        "preview ingress requires the staged executable"
    );
    let dir = exe.parent().context("missing preview ingress directory")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?
        .block_on(serve_owned(dir, port))
}

pub fn bind(port: u16) -> Result<StdTcpListener> {
    StdTcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .with_context(|| format!("binding preview ingress to 127.0.0.1:{port}"))
}

fn listen(port: u16) -> Result<TcpListener> {
    let listener = bind(port)?;
    listener.set_nonblocking(true)?;
    Ok(TcpListener::from_std(listener)?)
}

fn ownership_path(dir: &Path, port: u16) -> PathBuf {
    dir.join(format!("preview-ingress-{port}.lock"))
}

struct OwnershipLock(File);

impl Drop for OwnershipLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(super) async fn serve_owned(dir: &Path, port: u16) -> Result<()> {
    let socket = dir.join(BROWSER_SOCKET);
    require_socket(&socket)?;
    let listener = listen(port)?;
    let ownership = tempfile::NamedTempFile::new_in(dir)?;
    ownership.as_file().try_lock()?;
    let _ownership = OwnershipLock(ownership.persist(ownership_path(dir, port))?);
    serve(&listener, &socket).await
}

pub struct ListenerOwnership(File);

impl ListenerOwnership {
    pub fn open(dir: &Path, port: u16) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(ownership_path(dir, port))
            .context("opening preview ingress listener ownership file")?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.permissions().mode() & 0o777 == 0o600,
            "invalid preview ingress listener ownership file"
        );
        let ownership = Self(file);
        ownership.require_locked()?;
        Ok(ownership)
    }

    pub fn require_locked(&self) -> Result<()> {
        match self.0.try_lock_shared() {
            Ok(()) => bail!("preview ingress listener ownership lock is not held"),
            Err(TryLockError::WouldBlock) => Ok(()),
            Err(TryLockError::Error(error)) => {
                Err(error).context("checking preview ingress listener ownership")
            }
        }
    }
}

async fn serve(listener: &TcpListener, socket: &Path) -> Result<()> {
    let capacity = Arc::new(Semaphore::new(CONNECTIONS));
    let socket = Arc::new(socket.to_owned());
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .context("accepting preview connection")?;
        if let Ok(permit) = capacity.clone().try_acquire_owned() {
            let socket = socket.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(Ok(browser)) = timeout(DIAL_TIMEOUT, UnixStream::connect(&*socket)).await
                {
                    let _ = timeout(STREAM_TIMEOUT, relay(stream, browser)).await;
                }
            });
        }
    }
}

async fn relay(
    client: impl AsyncRead + AsyncWrite + Unpin,
    gateway: impl AsyncRead + AsyncWrite + Unpin,
) {
    let (client_read, client_write) = async_io::split(client);
    let (gateway_read, gateway_write) = async_io::split(gateway);
    let to_client = forward(gateway_read, client_write);
    tokio::pin!(to_client);
    tokio::select! {
        _ = &mut to_client => {},
        result = forward(client_read, gateway_write) => {
            if result.is_ok() {
                let _ = to_client.await;
            }
        }
    }
}

async fn forward(
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let mut buf = [0; 8192];
    loop {
        let size = reader.read(&mut buf).await?;
        if size == 0 {
            return timeout(WRITE_TIMEOUT, writer.shutdown()).await?;
        }
        timeout(WRITE_TIMEOUT, writer.write_all(&buf[..size])).await??;
    }
}

#[cfg(test)]
mod tests;
