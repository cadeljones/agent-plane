use crate::{
    command,
    hosted::{BROKER_HOST_KEY, Hosted},
    inference::GATEWAY_SOCKET,
};
use anyhow::{Context, Result, ensure};
use ed25519_dalek::{VerifyingKey, pkcs8::DecodePublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    process::Stdio,
};
use uuid::Uuid;

const SSH: &str = "/usr/bin/ssh";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Worker {
    host: String,
    port: u16,
    user: String,
    identity: String,
    known_hosts: String,
    ap: String,
    home: String,
    bundle: String,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub host_id: Uuid,
    pub broker: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosted: Option<Hosted>,
}

impl Enrollment {
    pub fn receive() -> Result<Self> {
        let input = io::stdin().lock();
        let mut bytes = Vec::new();
        input.take(4097).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 4096, "enrollment too large");
        Self::decode(&bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let enrollment: Self = serde_json::from_slice(bytes)?;
        VerifyingKey::from_public_key_pem(&enrollment.broker)?;
        ensure!(
            enrollment.token.len() == 64 && enrollment.token.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid enrollment token"
        );
        if let Some(hosted) = &enrollment.hosted {
            hosted.validate()?;
        }
        Ok(enrollment)
    }

    pub fn load(dir: &Path, hosted_key_path: &str) -> Result<Self> {
        let runtime = dir.join("runtime");
        let config: Value = serde_json::from_slice(&fs::read(runtime.join("runtime.json"))?)?;
        Ok(Self {
            host_id: serde_json::from_value(config["host_id"].clone())?,
            broker: fs::read_to_string(runtime.join("broker.pem"))?,
            token: fs::read_to_string(runtime.join("provisioner.token"))?,
            hosted: Hosted::load(dir, hosted_key_path)?,
        })
    }
}

impl Worker {
    pub fn load(path: &Path) -> Result<Self> {
        let worker: Self = serde_json::from_slice(&fs::read(path)?)?;
        worker.validate()?;
        for path in [&worker.known_hosts, &worker.identity] {
            let meta = fs::metadata(path).with_context(|| format!("opening SSH file {path}"))?;
            ensure!(
                meta.is_file()
                    && meta.len() > 0
                    && meta.mode() & 0o022 == 0
                    && (meta.uid() == unsafe { libc::geteuid() } || meta.uid() == 0),
                "expected trusted SSH file: {path}"
            );
        }
        ensure!(
            fs::metadata(&worker.identity)?.mode() & 0o077 == 0,
            "SSH key must be private"
        );
        Ok(worker)
    }

    pub fn validate(&self) -> Result<()> {
        for field in [&self.host, &self.user] {
            ensure!(
                field
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                    && field
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
                "invalid worker host or user"
            );
        }
        ensure!(self.port > 0, "invalid SSH port");
        for path in [
            &self.home,
            &self.bundle,
            &self.ap,
            &self.identity,
            &self.known_hosts,
        ] {
            ensure!(
                path.starts_with('/')
                    && path
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)),
                "worker paths must be absolute and contain only letters, digits, /, ., _ or -"
            );
        }
        ensure!(self.remote_socket().len() < 100, "worker home is too long");
        Ok(())
    }

    fn remote_socket(&self) -> String {
        format!("{}/cluster/services/runtime/runtime.sock", self.home)
    }

    fn options(&self) -> Vec<String> {
        let mut options: Vec<String> = [
            "-F",
            "/dev/null",
            "-T",
            "-oBatchMode=yes",
            "-oIdentitiesOnly=yes",
            "-oIdentityAgent=none",
            "-oStrictHostKeyChecking=yes",
            "-oUpdateHostKeys=no",
            "-oGlobalKnownHostsFile=/dev/null",
            "-oConnectTimeout=10",
            "-oServerAliveInterval=10",
            "-oServerAliveCountMax=3",
            "-oForwardAgent=no",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        options.extend([
            format!("-oUserKnownHostsFile={}", self.known_hosts),
            format!("-i{}", self.identity),
            format!("-p{}", self.port),
            format!("-l{}", self.user),
        ]);
        options
    }

    pub fn enroll(&self, dir: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(&Enrollment::load(dir, BROKER_HOST_KEY)?)?;
        let mut ssh = command(dir, SSH)
            .args(self.options())
            .arg(&self.host)
            .args([
                &self.ap,
                "--home",
                &self.home,
                "worker",
                "--bundle",
                &self.bundle,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let write = ssh
            .stdin
            .take()
            .context("missing SSH input")?
            .write_all(&bytes);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
        let status = loop {
            if let Some(status) = ssh.try_wait()? {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                ssh.kill()?;
                ssh.wait()?;
                anyhow::bail!("worker enrollment timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        ensure!(
            status.success(),
            "worker enrollment failed; check the pinned SSH connection, worker installation and existing enrollment"
        );
        write?;
        Ok(())
    }

    pub fn tunnel(&self, local: &Path, gateway: Option<&Path>) -> Value {
        let mut args = self.options();
        args.extend([
            "-N".into(),
            "-oExitOnForwardFailure=yes".into(),
            "-oStreamLocalBindUnlink=yes".into(),
            "-oStreamLocalBindMask=0177".into(),
            "-L".into(),
            format!("{}:{}", local.display(), self.remote_socket()),
        ]);
        if let Some(gateway) = gateway {
            args.extend([
                "-R".into(),
                format!(
                    "{}/cluster/services/{GATEWAY_SOCKET}:{}",
                    self.home,
                    gateway.display()
                ),
            ]);
        }
        args.push(self.host.clone());
        json!({"command":SSH,"args":args})
    }
}
