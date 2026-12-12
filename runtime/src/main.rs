mod lease;
mod machine;

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use ed25519_dalek::{VerifyingKey, pkcs8::DecodePublicKey};
use lease::{Lease, valid_id};
use machine::Output;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::PathBuf,
    process::Stdio,
    sync::Arc,
};
use subtle::ConstantTimeEq;
use tokio::{io::AsyncWriteExt, net::UnixListener, process::Command};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    host_id: String,
    smolvm: PathBuf,
}

struct Runtime {
    config: Config,
    key: VerifyingKey,
    authorization: [u8; 32],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    lease: String,
}

#[derive(Serialize)]
struct Sandbox {
    sandbox_id: String,
    status: &'static str,
    #[serde(flatten)]
    output: Option<Output>,
}

type ApiResult = Result<Json<Sandbox>, StatusCode>;

fn internal(error: impl std::fmt::Display) -> StatusCode {
    eprintln!("runtime: {error}");
    StatusCode::INTERNAL_SERVER_ERROR
}

async fn authenticate(
    State(runtime): State<Arc<Runtime>>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let mut headers = req.headers().get_all(AUTHORIZATION).iter();
    let actual = headers.next().ok_or(StatusCode::UNAUTHORIZED)?;
    let hash = Sha256::digest(actual.as_bytes());
    if headers.next().is_some() || !bool::from(runtime.authorization.ct_eq(&hash)) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

fn result(id: &str, output: Output) -> Result<()> {
    let mut file = File::create_new(format!("jobs/{id}/result.tmp"))?;
    serde_json::to_writer(&mut file, &output)?;
    file.sync_all()?;
    fs::rename(format!("jobs/{id}/result.tmp"), format!("jobs/{id}/result"))?;
    Ok(())
}

async fn status(Path(id): Path<String>) -> ApiResult {
    if !valid_id(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let lock = File::open(format!("jobs/{id}/active")).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            StatusCode::NOT_FOUND
        } else {
            internal(e)
        }
    })?;
    let active = match lock.try_lock() {
        Ok(()) => false,
        Err(fs::TryLockError::WouldBlock) => true,
        Err(e) => return Err(internal(e)),
    };
    let output = match fs::read(format!("jobs/{id}/result")) {
        Ok(bytes) => Some(serde_json::from_slice(&bytes).map_err(internal)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound && active => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Some(Output::failure("sandbox supervisor lost"))
        }
        Err(e) => return Err(internal(e)),
    };
    Ok(Json(Sandbox {
        sandbox_id: id,
        status: if output.is_some() {
            "exited"
        } else {
            "running"
        },
        output,
    }))
}

fn reserve(lease: &Lease, signed: &str) -> Result<Option<File>, StatusCode> {
    let job = PathBuf::from("jobs").join(&lease.sub);
    let operation = PathBuf::from("operations").join(&lease.jti);
    let digest = Sha256::digest(signed.as_bytes());
    if operation.try_exists().map_err(internal)? {
        if fs::read(operation).map_err(internal)? != digest.as_slice() {
            return Err(StatusCode::CONFLICT);
        }
        return Ok(None);
    }
    fs::create_dir(&job).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            StatusCode::CONFLICT
        } else {
            internal(e)
        }
    })?;
    let lock = File::create_new(job.join("active")).map_err(internal)?;
    lock.try_lock().map_err(internal)?;
    let mut claim = File::create_new(operation).map_err(internal)?;
    claim.write_all(&digest).map_err(internal)?;
    claim.sync_all().map_err(internal)?;
    for dir in [job.as_path(), "jobs".as_ref(), "operations".as_ref()] {
        File::open(dir)
            .and_then(|file| file.sync_all())
            .map_err(internal)?;
    }
    Ok(Some(lock))
}

async fn launch(State(runtime): State<Arc<Runtime>>, Json(body): Json<Launch>) -> ApiResult {
    let lease = Lease::verify(&body.lease, &runtime.key, &runtime.config.host_id)
        .map_err(|_| StatusCode::FORBIDDEN)?;
    let id = lease.sub.clone();
    if let Some(lock) = reserve(&lease, &body.lease)? {
        let mut child = Command::new(env::current_exe().map_err(internal)?)
            .args([".", "supervise"])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::from(lock))
            .process_group(0)
            .spawn()
            .map_err(internal)?;
        let mut input = child
            .stdin
            .take()
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
        tokio::spawn(async move {
            if let Err(error) = input.write_all(body.lease.as_bytes()).await {
                internal(error);
            }
            drop(input);
            match child.wait().await {
                Ok(exit) if exit.success() => (),
                Ok(exit) => {
                    internal(exit);
                }
                Err(e) => {
                    internal(e);
                }
            }
        });
    }
    let mut response = status(Path(id)).await?;
    response.0.output = None;
    Ok(response)
}

async fn supervise(config: Config, key: VerifyingKey) -> Result<()> {
    let mut signed = String::new();
    io::stdin().take(65537).read_to_string(&mut signed)?;
    let lease = Lease::verify(&signed, &key, &config.host_id)?;
    let id = lease.sub.clone();
    let output = match machine::run(&config.smolvm, lease).await {
        Ok(output) => output,
        Err(e) => {
            eprintln!("sandbox {id}: {e}");
            Output::failure("runtime error")
        }
    };
    result(&id, output)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let dir = args
        .next()
        .context("usage: ap-runtime <private directory>")?;
    env::set_current_dir(&dir)?;
    let meta = fs::metadata(".")?;
    let uid = unsafe { libc::geteuid() };
    ensure!(
        uid != 0 && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "use a private directory owned by a non-root user"
    );
    let config: Config = serde_json::from_slice(&fs::read("runtime.json")?)?;
    ensure!(
        config.smolvm.is_absolute() && config.smolvm.is_file() && !config.host_id.is_empty(),
        "invalid runtime configuration"
    );
    let key = VerifyingKey::from_public_key_pem(&fs::read_to_string("broker.pem")?)?;
    if let Some(mode) = args.next() {
        ensure!(
            mode == "supervise" && args.next().is_none(),
            "unknown arguments"
        );
        return supervise(config, key).await;
    }
    let lock = File::create("runtime.lock")?;
    lock.try_lock()
        .context("another runtime owns this directory")?;
    for dir in ["jobs", "operations", "engine"] {
        fs::create_dir_all(dir)?;
    }
    let token = fs::read_to_string("provisioner.token")?;
    let token = token.trim();
    ensure!(
        token.len() >= 32 && token.bytes().all(|b| b.is_ascii_graphic()),
        "invalid provisioner token"
    );
    let authorization = Sha256::digest(format!("Bearer {token}")).into();
    let runtime = Arc::new(Runtime {
        config,
        key,
        authorization,
    });
    let routes = Router::new()
        .route("/v1/sandboxes", post(launch))
        .route("/v1/sandboxes/{id}", get(status))
        .layer(DefaultBodyLimit::max(65536))
        .layer(middleware::from_fn_with_state(
            runtime.clone(),
            authenticate,
        ))
        .with_state(runtime);
    if fs::exists("runtime.sock")? {
        ensure!(
            fs::symlink_metadata("runtime.sock")?
                .file_type()
                .is_socket(),
            "unexpected file at runtime.sock"
        );
        fs::remove_file("runtime.sock")?;
    }
    let listener = UnixListener::bind("runtime.sock")?;
    axum::serve(listener, routes).await?;
    Ok(())
}
