use crate::{
    lease,
    reservations::{Claim, durable},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

const SMOLVM_VERSION: &[u8] = b"smolvm 1.41.0\n";
pub const ENTRY: &str = "engine-entry";

pub fn check_version(engine: &Path) -> Result<()> {
    let output = Command::new(engine)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .arg("--version")
        .output()?;
    ensure!(
        output.status.success() && output.stdout == SMOLVM_VERSION,
        "runtime requires smolvm 1.41.0 for deadline enforcement"
    );
    Ok(())
}

pub fn boot_id() -> Result<String> {
    #[cfg(target_os = "linux")]
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    #[cfg(target_os = "macos")]
    let id = {
        let mut bytes = [0u8; 37];
        let mut len = bytes.len();
        let ret = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                bytes.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if ret != 0 {
            return Err(io::Error::last_os_error().into());
        }
        ensure!(
            len == bytes.len() && bytes[36] == 0,
            "invalid host boot UUID"
        );
        String::from_utf8(bytes[..36].to_vec())?
    };
    let id = id.trim();
    ensure!(valid_boot_id(id), "invalid host boot UUID");
    Ok(id.to_owned())
}

pub fn valid_boot_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, ch)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_hexdigit()
            }
        })
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Vmm {
    pid: i32,
    start: u64,
}

impl Vmm {
    fn get(pid: i32) -> Result<Option<Self>> {
        ensure!(pid > 0, "invalid VMM PID");
        #[cfg(target_os = "linux")]
        let start = {
            let stat = match fs::read(format!("/proc/{pid}/stat")) {
                Ok(stat) => stat,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            let end = stat
                .iter()
                .rposition(|&b| b == b')')
                .context("invalid process stat")?;
            let mut fields = std::str::from_utf8(&stat[end + 1..])?.split_ascii_whitespace();
            let state = fields.next().context("missing process state")?;
            let threads: u32 = fields
                .nth(16)
                .context("missing process thread count")?
                .parse()?;
            if matches!(state, "Z" | "X") && threads <= 1 {
                return Ok(None);
            }
            fields
                .nth(1)
                .context("missing process start time")?
                .parse()?
        };
        #[cfg(target_os = "macos")]
        let start = {
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of_val(&info).try_into()?;
            let got = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTBSDINFO,
                    0,
                    (&mut info as *mut libc::proc_bsdinfo).cast(),
                    size,
                )
            };
            if got != size {
                let error = io::Error::last_os_error();
                if got == 0 && error.raw_os_error() == Some(libc::ESRCH) {
                    return Ok(None);
                }
                return Err(error).context("reading VMM process identity");
            }
            const ZOMBIE: u32 = 5;
            if info.pbi_status == ZOMBIE {
                return Ok(None);
            }
            info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec
        };
        Ok(Some(Self { pid, start }))
    }

    fn publish(job: &Path) -> Result<()> {
        let current =
            Self::get(std::process::id().try_into()?)?.context("missing VMM process identity")?;
        let mut file = NamedTempFile::new_in(job)?;
        serde_json::to_writer(&mut file, &current)?;
        durable(file.as_file())?;
        file.persist_noclobber(job.join("vmm"))?;
        durable(&File::open(job)?)?;
        Ok(())
    }
}

pub fn idle_gate(job: &Path, same_boot: bool) -> Result<Option<File>> {
    let gate = File::open(job.join("gate"))?;
    match gate.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Ok(None),
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    if same_boot {
        match fs::read(job.join("vmm")) {
            Ok(bytes) => {
                let vmm: Vmm = serde_json::from_slice(&bytes)?;
                if Vmm::get(vmm.pid)?.as_ref() == Some(&vmm) {
                    return Ok(None);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Some(gate))
}

fn arm_timer(exp: u64) -> Result<()> {
    let deadline = UNIX_EPOCH
        .checked_add(Duration::from_secs(exp))
        .context("invalid lease expiry")?;
    let left = deadline.duration_since(SystemTime::now())?;
    ensure!(left.as_micros() > 0, "compute lease expired");
    let mut signals = unsafe { std::mem::zeroed::<libc::sigset_t>() };
    let mut action = unsafe { std::mem::zeroed::<libc::sigaction>() };
    action.sa_sigaction = libc::SIG_DFL;
    let timer = libc::itimerval {
        it_interval: libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        it_value: libc::timeval {
            tv_sec: left.as_secs().try_into()?,
            tv_usec: left.subsec_micros().try_into()?,
        },
    };
    if unsafe {
        libc::sigemptyset(&mut signals) != 0
            || libc::sigaddset(&mut signals, libc::SIGALRM) != 0
            || libc::sigemptyset(&mut action.sa_mask) != 0
            || libc::sigaction(libc::SIGALRM, &action, std::ptr::null_mut()) != 0
            || libc::sigprocmask(libc::SIG_UNBLOCK, &signals, std::ptr::null_mut()) != 0
            || libc::setitimer(libc::ITIMER_REAL, &timer, std::ptr::null_mut()) != 0
    } {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub fn enter(entry: &Path, args: impl Iterator<Item = OsString>) -> Result<()> {
    let args: Vec<_> = args.collect();
    let boot = args.len() == 3 && args[0] == "_boot-vm-owned";
    ensure!(
        boot || args.starts_with(&["machine".into(), "run".into()]),
        "engine entry only permits foreground runs and owned VMM boots"
    );
    let job = entry.parent().context("missing job directory")?;
    ensure!(
        job.file_name()
            .and_then(OsStr::to_str)
            .is_some_and(lease::valid_id),
        "invalid job directory"
    );
    let claim = Claim::read(job)?;
    ensure!(
        claim.boot == boot_id()?,
        "runtime claim is from another host boot"
    );
    let engine = PathBuf::from(env::var_os("AP_RUNTIME_SMOLVM").context("missing smolvm path")?);
    ensure!(engine.is_absolute(), "invalid smolvm path");
    let gate = File::open(job.join("gate"))?;
    gate.try_lock()?;
    ensure!(
        !job.join("result").try_exists()?,
        "sandbox already terminated"
    );
    if boot {
        Vmm::publish(job)?;
    }
    arm_timer(claim.exp)?;
    Err(Command::new(engine).args(args).exec().into())
}
