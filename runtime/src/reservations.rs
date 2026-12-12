use crate::{
    internal,
    lease::{self, Lease, valid_id},
};
use anyhow::{Result, ensure};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

pub const MAX_CPUS: u32 = 8;
pub const MAX_MEMORY_MIB: u32 = 16 * 1024;
const PENDING: &str = "jobs/.pending";

#[derive(Deserialize, Serialize)]
struct Claim {
    jti: String,
    digest: [u8; 32],
    cpus: u32,
    memory_mib: u32,
}

struct Live {
    job: PathBuf,
    cpus: u32,
    memory_mib: u32,
}

pub struct Reservations {
    operations: HashMap<String, [u8; 32]>,
    live: Vec<Live>,
}

pub fn active(lock: &File) -> io::Result<bool> {
    match lock.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

pub fn durable(dir: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_FULLFSYNC) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    dir.sync_all()
}

fn discard_pending() -> io::Result<()> {
    match fs::remove_dir_all(PENDING) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

impl Reservations {
    pub fn open() -> Result<Self> {
        discard_pending()?;
        let mut reservations = Self {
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
            match fs::read(job.join("claim")) {
                Ok(bytes) => {
                    let claim: Claim = serde_json::from_slice(&bytes)?;
                    ensure!(
                        reservations
                            .operations
                            .insert(claim.jti, claim.digest)
                            .is_none(),
                        "duplicate runtime operation"
                    );
                    reservations.live.push(Live {
                        job,
                        cpus: claim.cpus,
                        memory_mib: claim.memory_mib,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    match fs::metadata(job.join("active")) {
                        Ok(_) => reservations.live.push(Live {
                            job,
                            cpus: 4,
                            memory_mib: 4096,
                        }),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            fs::remove_dir(job)?;
                            File::open("jobs")?.sync_all()?;
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(e) => return Err(e.into()),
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
        match fs::read(Path::new("operations").join(&lease.jti)) {
            Ok(existing)
                if existing == digest && !job.join("claim").try_exists().map_err(internal)? =>
            {
                return Ok(None);
            }
            Ok(_) => return Err(StatusCode::CONFLICT),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(internal(e)),
        }
        let now = lease::now().map_err(internal)?;
        if now >= lease.exp {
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
            if live.job.join("result").try_exists().map_err(internal)? {
                self.live.swap_remove(idx);
            } else {
                cpus = cpus.saturating_add(live.cpus);
                memory_mib = memory_mib.saturating_add(live.memory_mib);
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
        };
        let lock = prepare(&job, &claim).map_err(internal)?;
        self.operations.insert(claim.jti, digest);
        self.live.push(Live {
            job,
            cpus: claim.cpus,
            memory_mib: claim.memory_mib,
        });
        File::open("jobs")
            .and_then(|dir| durable(&dir))
            .map_err(internal)?;
        Ok(Some(lock))
    }
}

fn prepare(job: &Path, claim: &Claim) -> Result<File> {
    discard_pending()?;
    fs::create_dir(PENDING)?;
    let pending = Path::new(PENDING);
    let lock = File::create_new(pending.join("active"))?;
    lock.try_lock()?;
    lock.sync_all()?;
    let file = File::create_new(pending.join("claim"))?;
    serde_json::to_writer(&file, claim)?;
    file.sync_all()?;
    File::open(pending)?.sync_all()?;
    fs::rename(pending, job)?;
    Ok(lock)
}
