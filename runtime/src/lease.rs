use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    typ: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub aud: String,
    pub jti: String,
    pub sub: String,
    pub iat: u64,
    pub exp: u64,
    pub repository: String,
    pub command: String,
    pub cpus: u8,
    pub memory_mib: u32,
}

pub fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn github_name(name: &str, max: usize) -> bool {
    !name.is_empty()
        && name.len() <= max
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
}

impl Lease {
    pub async fn verify(token: &str, key: &VerifyingKey, host: &str) -> Result<Self> {
        let (message, signature) = token
            .rsplit_once('.')
            .ok_or_else(|| anyhow::anyhow!("missing signature"))?;
        let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(signature)?)?;
        key.verify_strict(message.as_bytes(), &signature)?;
        let (head, body) = message
            .split_once('.')
            .ok_or_else(|| anyhow::anyhow!("missing payload"))?;
        let header: Header = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(head)?)?;
        ensure!(
            header.alg == "EdDSA" && header.typ == "JWT",
            "invalid header"
        );
        let lease: Self = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body)?)?;
        ensure!(lease.aud == host && !host.is_empty(), "wrong host");
        ensure!(
            valid_id(&lease.sub) && valid_id(&lease.jti),
            "invalid identifiers"
        );
        ensure!(
            lease.exp > lease.iat && lease.exp - lease.iat <= 3600,
            "invalid lifetime"
        );
        ensure!(
            (1..=4).contains(&lease.cpus) && (256..=4096).contains(&lease.memory_mib),
            "invalid resources"
        );
        let (owner, repo) = lease
            .repository
            .split_once('/')
            .ok_or_else(|| anyhow::anyhow!("missing owner"))?;
        ensure!(
            github_name(owner, 39) && github_name(repo, 100),
            "invalid repository"
        );
        ensure!(
            !lease.command.trim().is_empty()
                && !lease.command.contains('\0')
                && lease.command.len() <= 32768,
            "invalid command"
        );
        let issued_at = Duration::from_secs(lease.iat);
        let wait = issued_at.saturating_sub(SystemTime::now().duration_since(UNIX_EPOCH)?);
        ensure!(wait <= Duration::from_secs(2), "lease issued in the future");
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
            ensure!(lease.iat <= now()?, "lease not yet valid");
        }
        Ok(lease)
    }
}
