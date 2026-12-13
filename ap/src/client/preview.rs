use super::{
    ClientConfig, ClientHome, Dispatcher, DispatcherError, LEASE_SECONDS, REQUEST_LIMIT, valid_id,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::Signer;
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::json;
use std::{
    io::{self, Read, Write},
    path::Path,
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const PREVIEWS: &str = "/v1/previews";

pub enum Preview<'a> {
    Start(&'a str, &'a str, u16),
    List(&'a str, &'a str),
    Revoke(&'a str, &'a str),
    Login(&'a str, &'a str),
}

impl<'a> Preview<'a> {
    pub fn parse(args: &'a [String]) -> Option<Self> {
        match args {
            [verb, session, sandbox, port]
                if verb == "start" && valid_id(session) && valid_id(sandbox) =>
            {
                let port = port.parse::<u16>().ok()?;
                (port >= 1024).then_some(Self::Start(session, sandbox, port))
            }
            [verb, session, sandbox]
                if verb == "list" && valid_id(session) && valid_id(sandbox) =>
            {
                Some(Self::List(session, sandbox))
            }
            [verb, session, id] if verb == "revoke" && valid_id(session) && valid_id(id) => {
                Some(Self::Revoke(session, id))
            }
            [verb, id, nonce]
                if verb == "login"
                    && valid_id(id)
                    && nonce.len() == 64
                    && nonce
                        .as_bytes()
                        .iter()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) =>
            {
                Some(Self::Login(id, nonce))
            }
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connected {
    preview_id: String,
    sandbox_id: String,
    port: u16,
    audience: String,
    expires_at: u64,
    status: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoked {
    preview_id: String,
    status: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listing {
    session_id: String,
    sandbox_id: String,
    previews: Vec<Object<Grant>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    preview_id: String,
    port: u16,
    expires_at: u64,
}

struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a preview object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

fn read_response<T: serde::de::DeserializeOwned>(
    response: reqwest::Result<reqwest::blocking::Response>,
) -> std::result::Result<T, DispatcherError> {
    let response = response.map_err(DispatcherError::Request)?;
    if response.status() != http::StatusCode::OK {
        return Err(DispatcherError::Status(response.status()));
    }
    let mut bytes = Vec::new();
    response
        .take(4097)
        .read_to_end(&mut bytes)
        .map_err(|_| DispatcherError::Body)?;
    if bytes.len() > 4096 {
        return Err(DispatcherError::OversizedBody);
    }
    serde_json::from_slice::<Object<T>>(&bytes)
        .map(|Object(value)| value)
        .map_err(|_| DispatcherError::InvalidJson)
}

pub fn validate_preview_origin(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw).context("invalid preview origin")?;
    let domain = url.domain().context("preview origin requires a DNS name")?;
    let local = url.scheme() == "http" && domain == "localhost" && url.port().is_some();
    let remote = url.scheme() == "https" && domain.contains('.') && !domain.ends_with(".localhost");
    ensure!(
        (local || remote)
            && url.port() != Some(0)
            && raw == url.origin().ascii_serialization()
            && domain.len() <= 220
            && domain.split('.').all(|label| !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')),
        "invalid preview origin"
    );
    Ok(url)
}

fn preview_base(config: &ClientConfig) -> Result<&str> {
    let raw = config
        .preview_origin
        .as_deref()
        .context("previews are not configured")?;
    validate_preview_origin(raw)?;
    Ok(raw)
}

fn origin(base: &str, id: &str) -> String {
    base.replacen("://", &format!("://{id}."), 1)
}

fn list(home: &ClientHome, config: &ClientConfig, session: &str, sandbox: &str) -> Result<()> {
    let base = preview_base(config)?;
    let dispatcher = Dispatcher::open(home, config)?;
    let path = format!("/v1/workspaces/{session}/{sandbox}/previews");
    let listing: Listing = read_response(dispatcher.get(&path, REQUEST_LIMIT))
        .map_err(|error| error.for_operation("preview list"))?;
    ensure!(
        listing.session_id == session
            && listing.sandbox_id == sandbox
            && listing.previews.len() <= 8,
        "invalid preview list"
    );
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut ids = std::collections::HashSet::new();
    let mut lines = Vec::new();
    for Object(Grant {
        preview_id,
        port,
        expires_at,
    }) in listing.previews
    {
        ensure!(
            valid_id(&preview_id)
                && port >= 1024
                && ids.insert(preview_id.clone())
                && (now + 1..=now + 3600 + 2).contains(&expires_at),
            "invalid or expired preview record"
        );
        let site = origin(base, &preview_id);
        lines.push(format!("{port} {expires_at} {site}/\n"));
    }
    io::stdout().lock().write_all(lines.concat().as_bytes())?;
    Ok(())
}

pub fn preview(home: &Path, uid: u32, operation: Preview<'_>) -> Result<ExitCode> {
    let home = ClientHome::open(home, uid)?;
    let config = home.config()?;
    match operation {
        Preview::List(session, sandbox) => list(&home, &config, session, sandbox)?,
        Preview::Login(id, challenge) => {
            let site = origin(preview_base(&config)?, id);
            let message = format!("ap-preview-view-v1\n{site}\n{challenge}");
            let proof = home.signing_key()?.sign(message.as_bytes());
            writeln!(
                io::stderr().lock(),
                "Enter this one-time response only at {site}"
            )?;
            writeln!(
                io::stdout().lock(),
                "{}",
                URL_SAFE_NO_PAD.encode(proof.to_bytes())
            )?;
        }
        Preview::Start(session, sandbox, port) => {
            let id = Uuid::new_v4().simple().to_string();
            let site = origin(preview_base(&config)?, &id);
            let dispatcher = Dispatcher::open(&home, &config)?;
            let mut claims = config.bindings(60)?;
            claims["jti"] = json!(id);
            claims["sub"] = json!(sandbox);
            claims["session_id"] = json!(session);
            claims["port"] = json!(port);
            claims["audience"] = json!("operator");
            claims["lease_seconds"] = json!(LEASE_SECONDS);
            let launch = home.sign(claims, "ap-preview-request+jwt")?;
            writeln!(
                io::stderr().lock(),
                "Preview: {id}\nTo revoke: ap preview revoke {session} {id}"
            )?;
            let response = dispatcher.post(PREVIEWS, json!({ "launch": launch }).to_string());
            let receipt: Connected =
                read_response(response).map_err(|error| error.for_operation("preview"))?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            ensure!(
                receipt.preview_id == id
                    && receipt.sandbox_id == sandbox
                    && receipt.port == port
                    && receipt.audience == "operator"
                    && receipt.status == "connected"
                    && (now + 1..=now + LEASE_SECONDS + 2).contains(&receipt.expires_at),
                "invalid or expired preview receipt"
            );
            writeln!(
                io::stderr().lock(),
                "Expires in {} seconds",
                receipt.expires_at - now
            )?;
            writeln!(io::stdout().lock(), "{site}/")?;
        }
        Preview::Revoke(session, id) => {
            let dispatcher = Dispatcher::open(&home, &config)?;
            let mut claims = config.bindings(60)?;
            claims["sub"] = json!(id);
            claims["session_id"] = json!(session);
            let launch = home.sign(claims, "ap-preview-revoke+jwt")?;
            let response = dispatcher.post(
                &format!("{PREVIEWS}/{id}/revoke"),
                json!({ "launch": launch }).to_string(),
            );
            let receipt: Revoked = read_response(response)
                .map_err(|error| error.for_operation("preview revocation"))?;
            ensure!(
                receipt.preview_id == id && receipt.status == "revoked",
                "invalid preview revocation receipt"
            );
            writeln!(io::stdout().lock(), "{id} revoked")?;
        }
    }
    Ok(ExitCode::SUCCESS)
}
