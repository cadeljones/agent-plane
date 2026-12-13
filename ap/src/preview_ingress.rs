use crate::preview_install::{BROWSER_SOCKET, require_socket};
use anyhow::{Context, Result, ensure};
use std::{env, net::Ipv4Addr, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream, UnixStream},
    sync::Semaphore,
    time::timeout,
};

pub const COMMAND: &str = "preview-ingress";
pub const EXECUTABLE: &str = "ap-preview-ingress";
const CONNECTIONS: usize = 64;
const DIAL_TIMEOUT: Duration = Duration::from_secs(2);
const STREAM_TIMEOUT: Duration = Duration::from_secs(330);

pub fn run(port: u16) -> Result<()> {
    ensure!(port >= 1024, "invalid preview ingress port");
    let exe = env::current_exe()?;
    ensure!(
        exe.file_name().is_some_and(|name| name == EXECUTABLE),
        "preview ingress requires the staged executable"
    );
    let socket = exe.with_file_name(BROWSER_SOCKET);
    require_socket(&socket)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?
        .block_on(async {
            let listener = listen(port).await?;
            serve(listener, &socket).await
        })
}

async fn listen(port: u16) -> Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .with_context(|| format!("binding preview ingress to 127.0.0.1:{port}"))
}

async fn serve(listener: TcpListener, socket: &Path) -> Result<()> {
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
                relay(stream, &socket).await;
            });
        }
    }
}

async fn relay(mut stream: TcpStream, socket: &Path) {
    if let Ok(Ok(mut browser)) = timeout(DIAL_TIMEOUT, UnixStream::connect(socket)).await {
        let _ = timeout(
            STREAM_TIMEOUT,
            copy_bidirectional(&mut stream, &mut browser),
        )
        .await;
    }
}

#[cfg(test)]
mod tests;
