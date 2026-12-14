use anyhow::{Context, Result, ensure};
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt},
};

fn status_field<'a>(status: &'a str, name: &str) -> Result<&'a str> {
    status
        .lines()
        .find_map(|line| line.split_once(':').filter(|(key, _)| *key == name))
        .map(|(_, value)| value.trim())
        .with_context(|| format!("missing {name} in process status"))
}

fn unprivileged(status: &str) -> Result<(u32, u32)> {
    let ids = |name| -> Result<u32> {
        let ids = status_field(status, name)?
            .split_whitespace()
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            matches!(ids.as_slice(), [a, b, c, d] if *a != 0 && a == b && a == c && a == d),
            "container requires one non-root {name}"
        );
        Ok(ids[0])
    };
    let (uid, gid) = (ids("Uid")?, ids("Gid")?);
    for group in status_field(status, "Groups")?.split_whitespace() {
        ensure!(
            group.parse::<u32>()? == gid,
            "unexpected supplementary group"
        );
    }
    ensure!(
        status_field(status, "NoNewPrivs")? == "1",
        "container requires no-new-privileges"
    );
    for capability in ["CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"] {
        ensure!(
            u64::from_str_radix(status_field(status, capability)?, 16)? == 0,
            "container requires all capabilities dropped ({capability})"
        );
    }
    Ok((uid, gid))
}

fn loopback_only(devices: &str) -> Result<()> {
    let mut names = devices
        .lines()
        .skip(2)
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim()));
    ensure!(
        names.next() == Some("lo") && names.next().is_none(),
        "container requires a loopback-only network namespace"
    );
    Ok(())
}

fn mounts(mountinfo: &str) -> Result<()> {
    for (path, required, filesystem) in [
        ("/", &["ro"][..], None),
        ("/boot-ap", &["ro"], None),
        ("/config", &["ro"], None),
        ("/run/agent-plane", &["ro"], None),
        ("/data", &["rw", "noexec", "nodev", "nosuid"], None),
        ("/tmp", &["rw", "noexec", "nodev", "nosuid"], Some("tmpfs")),
    ] {
        let mut found = false;
        for line in mountinfo.lines() {
            let (entry, fs) = line.split_once(" - ").context("invalid mountinfo entry")?;
            let mut fields = entry.split_whitespace().skip(4);
            let mountpoint = fields.next().context("missing mountpoint")?;
            ensure!(
                path == "/"
                    || !mountpoint
                        .strip_prefix(path)
                        .is_some_and(|suffix| suffix.starts_with('/')),
                "unexpected submount below {path}"
            );
            if mountpoint != path {
                continue;
            }
            ensure!(!found, "unexpected stacked mounts at {path}");
            found = true;
            let options = fields.next().context("missing mount options")?;
            for option in required {
                ensure!(
                    options.split(',').any(|actual| actual == *option),
                    "container requires {path} mounted {option}"
                );
            }
            if let Some(filesystem) = filesystem {
                ensure!(
                    fs.split_whitespace().next() == Some(filesystem),
                    "container requires {path} mounted as {filesystem}"
                );
            }
        }
        ensure!(found, "missing container mount at {path}");
    }
    Ok(())
}

pub fn check() -> Result<()> {
    let (uid, gid) = unprivileged(&fs::read_to_string("/proc/self/status")?)?;
    loopback_only(&fs::read_to_string("/proc/net/dev")?)?;
    let cpu = fs::read_to_string("/sys/fs/cgroup/cpu.max")?;
    let (quota, period) = cpu.trim().split_once(' ').context("missing CPU limits")?;
    ensure!(
        quota.parse::<u64>()? == period.parse::<u64>()?
            && fs::read_to_string("/sys/fs/cgroup/memory.max")?.trim() == "1610612736"
            && fs::read_to_string("/sys/fs/cgroup/pids.max")?.trim() == "128",
        "unexpected harness resource limits"
    );
    mounts(&fs::read_to_string("/proc/self/mountinfo")?)?;
    for path in ["/data", "/tmp"] {
        let directory = fs::symlink_metadata(path)?;
        ensure!(
            directory.is_dir()
                && directory.uid() == uid
                && directory.gid() == gid
                && directory.mode() & 0o7777 == 0o700,
            "container requires {path} owned by {uid}:{gid} with mode 0700"
        );
    }
    for (path, required) in [
        ("/run/agent-plane/control.sock", true),
        ("/run/agent-plane/model.sock", true),
        (
            "/run/agent-plane/sandbox.sock",
            fs::exists("/config/session.token")?,
        ),
        ("/run/agent-plane/mcp.sock", false),
    ] {
        let result = match fs::symlink_metadata(path) {
            Err(error) if !required && error.kind() == io::ErrorKind::NotFound => continue,
            result => result,
        };
        ensure!(
            result
                .with_context(|| format!("checking container socket {path}"))?
                .file_type()
                .is_socket(),
            "invalid container socket {path}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "Uid:\t1634 1634 1634 1634\n\
        Gid:\t2000 2000 2000 2000\nGroups:\t2000\nNoNewPrivs:\t1\n\
        CapInh:\t0000000000000000\nCapPrm:\t0000000000000000\nCapEff:\t0000000000000000\n\
        CapBnd:\t0000000000000000\nCapAmb:\t0000000000000000\n";
    const MOUNTS: &str = "1 0 0:1 / / ro,relatime - overlay overlay rw\n\
        2 1 0:2 /root/boot /boot-ap ro,relatime - ext4 /dev/sda rw\n\
        3 1 0:2 /root/config /config ro,relatime - ext4 /dev/sda rw\n\
        4 1 0:2 /root/sockets /run/agent-plane ro,relatime - ext4 /dev/sda rw\n\
        5 1 0:2 /root/session /data rw,nosuid,nodev,noexec - ext4 /dev/sda rw\n\
        6 1 0:3 / /tmp rw,nosuid,nodev,noexec - tmpfs tmpfs rw\n";

    #[test]
    fn unprivileged_allows_worker_with_distinct_uid_and_gid() {
        assert_eq!(unprivileged(STATUS).unwrap(), (1634, 2000));
        assert!(unprivileged(&STATUS.replace("Groups:\t2000", "Groups:\t")).is_ok());
    }

    #[test]
    fn unprivileged_rejects_root_mixed_ids_groups_or_capabilities() {
        for (old, new) in [
            ("1634 1634 1634 1634", "0 0 0 0"),
            ("1634 1634 1634 1634", "1634 1634 0 1634"),
            ("2000 2000 2000 2000", "0 0 0 0"),
            ("Groups:\t2000", "Groups:\t2000 27"),
            ("NoNewPrivs:\t1", "NoNewPrivs:\t0"),
            ("CapBnd:\t0000000000000000", "CapBnd:\t0000000000000400"),
            ("CapAmb:\t0000000000000000", ""),
        ] {
            assert!(unprivileged(&STATUS.replace(old, new)).is_err(), "{new}");
        }
    }

    #[test]
    fn mounts_requires_read_only_binds_secure_transcript_and_tmpfs() {
        mounts(MOUNTS).unwrap();
        for (old, new) in [
            ("/ / ro,", "/ / rw,"),
            ("/boot-ap ro,", "/boot-ap rw,"),
            ("/config ro,", "/config-shadow ro,"),
            ("/run/agent-plane ro,", "/run/agent-plane rw,"),
            ("/data rw,nosuid,nodev,noexec", "/data rw,nosuid,nodev"),
            ("/data rw,nosuid,nodev,noexec", "/data rw,nodev,noexec"),
            ("/data rw,nosuid,nodev,noexec", "/data rw,nosuid,noexec"),
            (
                "/data rw,nosuid,nodev,noexec",
                "/data ro,nosuid,nodev,noexec",
            ),
            ("- tmpfs tmpfs", "- ext4 /dev/sda"),
        ] {
            assert!(mounts(&MOUNTS.replace(old, new)).is_err(), "{new}");
        }
        assert!(
            mounts(&format!(
                "{MOUNTS}7 5 0:4 / /data/exec rw - tmpfs tmpfs rw\n"
            ))
            .is_err()
        );
    }

    #[test]
    fn loopback_only_rejects_extra_or_missing_interfaces() {
        let header = "Inter-| Receive | Transmit\n face |bytes    |bytes\n";
        assert!(loopback_only(&format!("{header} lo: 0\n")).is_ok());
        assert!(loopback_only(&format!("{header} lo: 0\n eth0: 0\n")).is_err());
        assert!(loopback_only(header).is_err());
    }
}
