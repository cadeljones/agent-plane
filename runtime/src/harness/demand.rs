use super::{Bootstrap, Grant, relay};
use crate::{lease, workspace};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    body::{Bytes, to_bytes},
    http::StatusCode,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::{Sha256, Sha512};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    sync::Mutex,
    time::{sleep, timeout},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    sandbox_id: String,
    status: String,
}

struct Demand {
    harness: String,
    session: String,
    project: String,
    compartment: String,
    key: String,
}

impl Demand {
    async fn request(&self, after: &str) -> Result<Receipt> {
        let issued = lease::now()?;
        let mut mac = Hmac::<Sha256>::new_from_slice(self.key.as_bytes())?;
        mac.update(
            format!(
                "ap-workspace-demand-v1\n{}\n{after}\n{issued}",
                self.harness
            )
            .as_bytes(),
        );
        let proof = format!("v1.{issued}.{after}.{:x}", mac.finalize().into_bytes());
        let path = format!("/v1/harnesses/{}/workspace", self.harness);
        let response = relay::send(
            Path::new("../dispatcher.sock"),
            &path,
            &proof,
            Bytes::from_static(b"{}"),
        )
        .await
        .map_err(|status| anyhow::anyhow!("workspace request failed: {status}"))?;
        ensure!(
            response.status() == StatusCode::OK,
            "workspace request refused: {}",
            response.status()
        );
        let body = to_bytes(response.into_body(), 1024).await?;
        let receipt: Receipt =
            serde_json::from_slice(&body).context("invalid workspace receipt")?;
        ensure!(
            lease::valid_id(&receipt.sandbox_id),
            "invalid workspace placement"
        );
        Ok(receipt)
    }

    async fn bind(&self) -> Result<(String, workspace::Binding)> {
        let mut after = None;
        let mut pending = None;
        loop {
            let receipt = self.request(after.as_deref().unwrap_or("new")).await?;
            let id = receipt.sandbox_id;
            ensure!(
                pending.as_ref().is_none_or(|expected| expected == &id),
                "workspace changed during placement"
            );
            match receipt.status.as_str() {
                "running" => {
                    let binding =
                        workspace::bind(&id, &self.session, &self.project, &self.compartment)?;
                    return Ok((id, binding));
                }
                "starting" => {
                    pending = Some(id);
                    sleep(Duration::from_millis(250)).await;
                }
                "suspended" | "exited" if after.is_none() && pending.is_none() => after = Some(id),
                _ => bail!("workspace not available"),
            }
        }
    }
}

pub(super) struct Workspace {
    current: Mutex<Option<(String, workspace::Binding)>>,
    demand: Option<Demand>,
    initial: Option<(String, String)>,
    handoff_key: String,
}

impl Workspace {
    pub(super) fn new(grant: &Grant, identity: &Bootstrap) -> Result<Self> {
        let demand = identity.demand_key.as_ref().map(|key| Demand {
            key: key.clone(),
            harness: grant.sub.clone(),
            session: grant.session_id.clone(),
            project: grant.project.clone(),
            compartment: grant.compartment.clone(),
        });
        let current = if let Some(id) = &grant.sandbox_id {
            Some((
                id.clone(),
                workspace::bind(id, &grant.session_id, &grant.project, &grant.compartment)?,
            ))
        } else {
            None
        };
        let initial = grant
            .sandbox_id
            .as_ref()
            .or(identity.current_sandbox.as_ref())
            .cloned()
            .zip(identity.workspace_token.clone());
        Ok(Self {
            current: Mutex::new(current),
            demand,
            initial,
            handoff_key: identity
                .handoff_key
                .clone()
                .context("missing workspace handoff")?,
        })
    }

    fn endpoint(&self, id: &str, binding: &workspace::Binding) -> Result<(PathBuf, String)> {
        let (socket, successor) = binding.current()?;
        let id = successor.as_deref().unwrap_or(id);
        if let Some((original, token)) = &self.initial
            && original == id
        {
            return Ok((socket, token.clone()));
        }
        let mut mac = Hmac::<Sha512>::new_from_slice(self.handoff_key.as_bytes())?;
        mac.update(format!("ap-workspace-v1:{id}").as_bytes());
        Ok((socket, URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())))
    }

    pub(super) async fn destination(&self) -> Result<(PathBuf, String)> {
        let mut current = self.current.lock().await;
        if let Some((id, binding)) = current.as_ref() {
            let result = self.endpoint(id, binding);
            if result.is_ok() || self.demand.is_none() {
                return result;
            }
        }
        let demand = self.demand.as_ref().context("no workspace grant")?;
        let (id, binding) = timeout(Duration::from_secs(55), demand.bind())
            .await
            .context("waiting for workspace")??;
        let result = self.endpoint(&id, &binding)?;
        *current = Some((id, binding));
        Ok(result)
    }
}
