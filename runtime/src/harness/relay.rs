use super::Grant;
use anyhow::Result;
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{
        HeaderMap, Request, StatusCode,
        header::{AUTHORIZATION, CONTENT_TYPE},
    },
    response::Response,
    routing::post,
};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    net::{UnixListener, UnixStream},
    process::Command,
    sync::Semaphore,
    task::JoinHandle,
    time::timeout,
};

pub struct Listener(JoinHandle<std::io::Result<()>>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Route {
    socket: PathBuf,
    path: String,
    token: String,
    incoming: Option<String>,
    permits: Semaphore,
}

pub fn authorized(headers: &HeaderMap, expected: &str) -> bool {
    let mut auth = headers.get_all(AUTHORIZATION).iter();
    auth.next()
        .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "))
        .is_some_and(|actual| bool::from(actual.ct_eq(expected.as_bytes())))
        && auth.next().is_none()
}

pub async fn send(
    socket: &Path,
    path: &str,
    token: &str,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let request = Request::post(path)
        .header("Host", "localhost")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header("Connection", "close")
        .body(Body::from(body))
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let exchange = async {
        let stream = UnixStream::connect(socket)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let (mut sender, conn) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        tokio::spawn(async move {
            if !matches!(timeout(Duration::from_secs(300), conn).await, Ok(Ok(()))) {
                eprintln!("harness upstream disconnected");
            }
        });
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let mut result = Response::builder()
            .status(response.status())
            .header("Cache-Control", "no-store");
        if let Some(content_type) = response.headers().get(CONTENT_TYPE) {
            result = result.header(CONTENT_TYPE, content_type);
        }
        if let Some(length) = response.headers().get("content-length") {
            result = result.header("content-length", length);
        }
        result
            .body(Body::new(response.into_body()))
            .map_err(|_| StatusCode::BAD_GATEWAY)
    };
    timeout(Duration::from_secs(130), exchange)
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
}

async fn forward(
    State(route): State<Arc<Route>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    if route
        .incoming
        .as_ref()
        .is_some_and(|token| !authorized(&headers, token))
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let _permit = route
        .permits
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    send(&route.socket, &route.path, &route.token, body).await
}

fn mount(
    vm: &mut Command,
    home: &Path,
    name: &str,
    path: &str,
    route: Route,
    limit: usize,
) -> Result<Listener> {
    let socket = home.join(name);
    let listener = UnixListener::bind(&socket)?;
    vm.args([
        "--mount-socket",
        &format!("{}:/run/agent-plane/{name}.sock", socket.display()),
    ]);
    let app = Router::new()
        .route(path, post(forward))
        .layer(DefaultBodyLimit::max(limit))
        .with_state(Arc::new(route));
    Ok(Listener(tokio::spawn(async move {
        axum::serve(listener, app).await
    })))
}

pub fn model(vm: &mut Command, home: &Path, grant: &Grant, token: String) -> Result<Listener> {
    let suffix = if grant.harness == "pi" {
        "chat/completions"
    } else {
        "messages"
    };
    let route = Route {
        socket: "gateway.sock".into(),
        path: format!("/v1/harnesses/{}/{suffix}", grant.sub),
        token,
        incoming: None,
        permits: Semaphore::new(16),
    };
    mount(
        vm,
        home,
        "model",
        &format!("/v1/{suffix}"),
        route,
        8 * 1024 * 1024,
    )
}

pub fn tools(
    vm: &mut Command,
    home: &Path,
    socket: PathBuf,
    token: String,
    incoming: String,
) -> Result<Listener> {
    let route = Route {
        socket,
        path: "/v1/tools".into(),
        token,
        incoming: Some(incoming),
        permits: Semaphore::new(1),
    };
    mount(vm, home, "sandbox", "/v1/tools", route, 512 * 1024)
}
