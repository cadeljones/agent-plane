use crate::{engine, reservations::durable, snapshot};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::NamedTempFile;

const DIRECTORY: &str = "sandbox-base";
const SEAL: &str = "seal";

#[derive(Deserialize, PartialEq, Serialize)]
struct Fingerprint {
    device: u64,
    inode: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Fingerprint {
    fn read(file: &File) -> Result<Self> {
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o222 == 0,
            "sandbox base input is not a private read-only file"
        );
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Seal {
    version: String,
    os: String,
    arch: String,
    image: String,
    archive: Fingerprint,
    disks: [Fingerprint; 2],
}

struct Inputs {
    archive: File,
    disks: [File; 2],
}

impl Inputs {
    fn open(digest: &str) -> Result<Self> {
        ensure!(
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "sandbox base requires a lowercase sandbox_sha256"
        );
        engine::open_directory(Path::new(engine::IMAGE_CACHE))?;
        let archive_dir = PathBuf::from(engine::IMAGE_CACHE).join(digest);
        let dir = engine::open_directory(&archive_dir)?;
        ensure!(
            dir.metadata()?.mode() & 0o222 == 0,
            "sandbox base archive directory is writable"
        );
        let mut entries = fs::read_dir(&archive_dir)?;
        ensure!(
            entries
                .next()
                .transpose()?
                .is_some_and(|entry| entry.file_name() == "archive.tar")
                && entries.next().transpose()?.is_none(),
            "sandbox base archive share must contain only archive.tar"
        );
        let archive = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(archive_dir.join("archive.tar"))?;
        let path = Path::new(DIRECTORY);
        engine::open_directory(path)?;
        let read_disk = |name: &str| -> Result<File> {
            let file = snapshot::disk(path, name)?;
            let mut magic = [0; 2];
            file.read_exact_at(&mut magic, 1080)?;
            ensure!(
                magic == [0x53, 0xef]
                    && io::read_to_string(snapshot::metadata_file(
                        &path.join(format!("{name}.formatted"))
                    )?)? == "1",
                "sandbox base disk is not formatted"
            );
            Ok(file)
        };
        Ok(Self {
            archive,
            disks: [
                read_disk(snapshot::DISKS[0])?,
                read_disk(snapshot::DISKS[1])?,
            ],
        })
    }

    fn fingerprint(&self, digest: &str) -> Result<Seal> {
        let archive = Fingerprint::read(&self.archive)?;
        ensure!(archive.size > 0, "empty sandbox base archive");
        Ok(Seal {
            version: engine::SMOLVM_VERSION.trim_end().to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            image: digest.to_owned(),
            archive,
            disks: [
                Fingerprint::read(&self.disks[0])?,
                Fingerprint::read(&self.disks[1])?,
            ],
        })
    }
}

pub fn prepare(config: &crate::Config, digest: &str) -> Result<()> {
    config.sandbox_image()?;
    let archive = Path::new("sandbox.tar");
    Fingerprint::read(&File::open(archive)?)?;
    fs::create_dir(engine::IMAGE_CACHE).context("base preparation requires a fresh runtime")?;
    let share = Path::new(engine::IMAGE_CACHE).join(digest);
    fs::create_dir(&share)?;
    fs::rename(archive, share.join("archive.tar"))?;
    fs::set_permissions(&share, fs::Permissions::from_mode(0o500))?;

    let builder = tempfile::tempdir_in(std::env::current_dir()?)?;
    let state = builder.path();
    engine::link_image_cache(state)?;
    let machine = |action: &str, args: &[&str]| -> Result<()> {
        let output = Command::new(&config.smolvm)
            .env_clear()
            .env("HOME", state)
            .env("PATH", engine::SYSTEM_PATH)
            .env("SMOLVM_IMAGE_SEEDS", "0")
            .current_dir(state)
            .args(["machine", action, "--name", "box", "--state-dir"])
            .arg(state)
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "base machine {action} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    };
    machine(
        "create",
        &[
            "--image",
            &format!("local:{digest}"),
            "--storage",
            "2",
            "--overlay",
            "2",
            "--cpus",
            "1",
            "--mem",
            "512",
            "--stop-on-exit",
            "--",
            "/bin/sleep",
            "180",
        ],
    )?;
    let prepared = machine("start", &[]).and_then(|()| {
        machine(
            "exec",
            &[
                "--timeout",
                "30s",
                "--",
                "/bin/sh",
                "-ec",
                "test ! -e /workspace/repo; test ! -L /workspace/repo; git --version; sync",
            ],
        )
    });
    let stopped = machine("stop", &[]);
    prepared?;
    stopped?;

    let source = snapshot::machine_dir(state)?;
    let dest = Path::new(DIRECTORY);
    fs::create_dir(dest)?;
    for name in snapshot::DISKS {
        for suffix in ["raw", "formatted"] {
            let file = format!("{name}.{suffix}");
            let path = dest.join(&file);
            fs::rename(source.join(file), &path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o400))?;
        }
    }
    builder.close()?;
    Ok(())
}

pub fn seal(digest: &str) -> Result<()> {
    let inputs = Inputs::open(digest).context("opening prepared sandbox base")?;
    let fingerprint = inputs.fingerprint(digest)?;
    let mut hash = Sha256::new();
    io::copy(&mut &inputs.archive, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()) == digest,
        "sandbox base archive digest mismatch"
    );
    ensure!(
        inputs.fingerprint(digest)? == fingerprint,
        "sandbox base changed during sealing"
    );
    for (name, disk) in snapshot::DISKS.into_iter().zip(&inputs.disks) {
        durable(disk)?;
        durable(&snapshot::metadata_file(
            &Path::new(DIRECTORY).join(format!("{name}.formatted")),
        )?)?;
    }
    durable(&inputs.archive)?;
    durable(&engine::open_directory(
        &Path::new(engine::IMAGE_CACHE).join(digest),
    )?)?;
    durable(&engine::open_directory(Path::new(engine::IMAGE_CACHE))?)?;
    let mut seal = NamedTempFile::new_in(DIRECTORY)?;
    serde_json::to_writer(seal.as_file_mut(), &fingerprint)?;
    durable(seal.as_file())?;
    seal.persist(Path::new(DIRECTORY).join(SEAL))?;
    durable(&engine::open_directory(Path::new(DIRECTORY))?)?;
    durable(&engine::open_directory(Path::new("."))?)?;
    Ok(())
}

pub fn open(digest: &str) -> Result<[File; 2]> {
    let inputs = Inputs::open(digest).context("opening prepared sandbox base")?;
    let seal: Seal =
        serde_json::from_reader(snapshot::metadata_file(&Path::new(DIRECTORY).join(SEAL))?)?;
    ensure!(
        inputs.fingerprint(digest)? == seal,
        "sandbox base seal mismatch"
    );
    Ok(inputs.disks)
}
