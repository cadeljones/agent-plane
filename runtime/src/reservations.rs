use crate::{
    engine, internal,
    lease::{self, Lease, valid_id},
    machine::Output,
};
use anyhow::{Result, ensure};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

pub const MAX_CPUS: u32 = 8;
pub const MAX_MEMORY_MIB: u32 = 16 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    jti: String,
    digest: [u8; 32],
    cpus: u32,
    memory_mib: u32,
    pub boot: String,
    pub exp: u64,
}

impl Claim {
    pub fn read(job: &Path) -> Result<Self> {
        let claim: Self = serde_json::from_slice(&fs::read(job.join("claim"))?)?;
        ensure!(
            valid_id(&claim.jti)
                && engine::valid_boot_id(&claim.boot)
                && (1..=4).contains(&claim.cpus)
                && (256..=4096).contains(&claim.memory_mib),
            "invalid runtime claim"
        );
        Ok(claim)
    }

    pub fn matches(&self, lease: &Lease, signed: &str) -> bool {
        let digest: [u8; 32] = Sha256::digest(signed.as_bytes()).into();
        self.digest == digest && self.jti == lease.jti && self.exp == lease.exp
    }
}

struct Live {
    job: PathBuf,
    claim: Claim,
}

pub struct Reservations {
    boot: String,
    operations: HashMap<String, [u8; 32]>,
    live: Vec<Live>,
}

fn unlocked(lock: &File) -> io::Result<bool> {
    match lock.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

pub fn durable(file: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_FULLFSYNC) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    file.sync_all()
}

pub fn read_result(job: &Path) -> Result<Option<Output>> {
    match fs::read(job.join("result")) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn record_result(job: &Path, output: &Output) -> Result<()> {
    let mut file = NamedTempFile::new_in(job)?;
    serde_json::to_writer(&mut file, output)?;
    durable(file.as_file())?;
    file.persist_noclobber(job.join("result"))?;
    durable(&File::open(job)?)?;
    Ok(())
}

pub fn reconcile(job: &Path, claim: &Claim, boot: &str) -> Result<Option<Output>> {
    if let Some(output) = read_result(job)? {
        return Ok(Some(output));
    }
    let old_boot = claim.boot != boot;
    let expired = lease::now()? >= claim.exp;
    let supervisor = File::open(job.join("active"))?;
    let lost = unlocked(&supervisor)?;
    if !old_boot && !expired && !lost {
        return read_result(job);
    }
    let Some(_gate) = engine::idle_gate(job, !old_boot)? else {
        return read_result(job);
    };
    if let Some(output) = read_result(job)? {
        return Ok(Some(output));
    }
    let output = Output::failure(if old_boot {
        "sandbox interrupted by host restart"
    } else if expired {
        "compute lease expired"
    } else {
        "sandbox supervisor lost"
    });
    record_result(job, &output)?;
    Ok(Some(output))
}

impl Reservations {
    pub fn open(boot: String) -> Result<Self> {
        let mut reservations = Self {
            boot,
            operations: HashMap::new(),
            live: Vec::new(),
        };
        for entry in fs::read_dir("jobs")? {
            let entry = entry?;
            ensure!(
                entry.file_name().to_str().is_some_and(valid_id) && entry.file_type()?.is_dir(),
                "unexpected runtime job directory"
            );
            let job = entry.path();
            let claim = Claim::read(&job)?;
            ensure!(
                reservations
                    .operations
                    .insert(claim.jti.clone(), claim.digest)
                    .is_none(),
                "duplicate runtime operation"
            );
            if reconcile(&job, &claim, &reservations.boot)?.is_none() {
                reservations.live.push(Live { job, claim });
            }
        }
        Ok(reservations)
    }

    pub fn reserve(
        &mut self,
        lease: &Lease,
        signed: &str,
        max_cpus: u32,
        max_memory_mib: u32,
        supervisor: &Path,
    ) -> Result<Option<File>, StatusCode> {
        let job = Path::new("jobs").join(&lease.sub);
        let digest: [u8; 32] = Sha256::digest(signed.as_bytes()).into();
        if let Some(existing) = self.operations.get(&lease.jti) {
            return if *existing == digest {
                Ok(None)
            } else {
                Err(StatusCode::CONFLICT)
            };
        }
        if lease::now().map_err(internal)? >= lease.exp {
            return Err(StatusCode::FORBIDDEN);
        }
        if job.try_exists().map_err(internal)? {
            return Err(StatusCode::CONFLICT);
        }
        let mut cpus = u32::from(lease.cpus);
        let mut memory_mib = lease.memory_mib;
        let mut idx = 0;
        while idx < self.live.len() {
            let live = &self.live[idx];
            if reconcile(&live.job, &live.claim, &self.boot)
                .map_err(internal)?
                .is_some()
            {
                self.live.swap_remove(idx);
            } else {
                cpus = cpus.saturating_add(live.claim.cpus);
                memory_mib = memory_mib.saturating_add(live.claim.memory_mib);
                idx += 1;
            }
        }
        if cpus > max_cpus || memory_mib > max_memory_mib {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let claim = Claim {
            jti: lease.jti.clone(),
            digest,
            cpus: lease.cpus.into(),
            memory_mib: lease.memory_mib,
            boot: self.boot.clone(),
            exp: lease.exp,
        };
        let lock = prepare(
            &job,
            &claim,
            supervisor,
            lease.workspace.as_ref().map(|w| w.id.as_str()),
        )
        .map_err(internal)?;
        self.operations.insert(claim.jti.clone(), digest);
        self.live.push(Live { job, claim });
        durable(&File::open("jobs").map_err(internal)?).map_err(internal)?;
        Ok(Some(lock))
    }
}

fn prepare(job: &Path, claim: &Claim, supervisor: &Path, workspace: Option<&str>) -> Result<File> {
    let pending = TempDir::new_in("pending")?;
    let path = pending.path();
    let lock = File::create_new(path.join("active"))?;
    lock.try_lock()?;
    File::create_new(path.join("gate"))?;
    if let Some(id) = workspace {
        fs::write(path.join("workspace"), id)?;
        durable(&File::open(path.join("workspace"))?)?;
    }
    let file = File::create_new(path.join("claim"))?;
    serde_json::to_writer(&file, claim)?;
    durable(&file)?;
    symlink(supervisor, path.join(engine::ENTRY))?;
    durable(&File::open(path)?)?;
    fs::rename(path, job)?;
    Ok(lock)
}
