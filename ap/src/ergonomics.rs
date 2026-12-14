use crate::trust::{LocalConfig, discover_and_verify};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
};

pub const HARNESSES: &[&str] = &["claude", "pi", "codex", "agy"];
pub const SCRATCH_PROJECT: &str = "scratch";
const PLANES_FILENAME: &str = "planes.json";
const MAX_PLANES_BYTES: u64 = 64 * 1024;

pub fn is_harness(name: &str) -> bool {
    HARNESSES.contains(&name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchArgs {
    pub harness: Option<String>,
    pub repository: Option<String>,
    pub continue_session: bool,
    pub extra_args: Vec<String>,
}

impl LaunchArgs {
    pub fn parse(args: &[String]) -> Option<Self> {
        let (harness, rest, initial_continue) = match args {
            [] => (None, &[][..], false),
            [first, rest @ ..] if is_harness(first) => (Some(first.clone()), rest, false),
            [first, rest @ ..] if first == "--continue" => (None, rest, true),
            _ => return None,
        };

        let mut repository = None;
        let mut continue_session = initial_continue;
        let mut extra_args = Vec::new();
        let mut after_double_dash = false;

        for arg in rest {
            if after_double_dash {
                extra_args.push(arg.clone());
                continue;
            }
            if arg == "--" {
                after_double_dash = true;
                continue;
            }
            if arg == "--continue" {
                continue_session = true;
                continue;
            }
            if repository.is_none()
                && extra_args.is_empty()
                && !arg.starts_with('-')
                && crate::client::valid_repository(arg)
            {
                repository = Some(arg.clone());
                continue;
            }
            extra_args.push(arg.clone());
        }

        Some(Self {
            harness,
            repository,
            continue_session,
            extra_args,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLaunch {
    pub harness: String,
    pub repository: String,
    pub plane: Option<String>,
    pub template: Option<String>,
    pub model: Option<String>,
    pub continue_session: bool,
    pub extra_args: Vec<String>,
}

pub fn parse_github_remote(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }

    let path = if let Some(rest) = trimmed.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else if let Some((scheme, rest)) = trimmed.split_once("://") {
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "https" | "http" | "ssh" | "git"
        ) {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let host = host_port
            .split_once(':')
            .map_or(host_port, |(host, _)| host);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else {
        return None;
    };

    let path = path.trim_start_matches('/').trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if crate::client::valid_repository(path) {
        Some(path.to_owned())
    } else {
        None
    }
}

pub fn detect_git_repository(dir: &Path) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    parse_github_remote(&stdout)
}

pub fn resolve_repository(
    explicit: Option<&str>,
    local_config: Option<&LocalConfig>,
    cwd: &Path,
) -> String {
    if let Some(repo) = explicit {
        return repo.to_owned();
    }
    if let Some(project) = local_config.and_then(|cfg| cfg.project.as_deref()) {
        return project.to_owned();
    }
    if let Some(repo) = detect_git_repository(cwd) {
        return repo;
    }
    SCRATCH_PROJECT.to_owned()
}

pub fn resolve_launch(
    args: LaunchArgs,
    cwd: &Path,
    home: &Path,
    uid: u32,
) -> Result<Option<ResolvedLaunch>> {
    let discovered = discover_and_verify(cwd, home, uid)?;
    let local_config = discovered.as_ref().map(|d| &d.config);

    let harness = match args.harness {
        Some(harness) => harness,
        None => match local_config {
            None => return Ok(None),
            Some(cfg) => cfg.harness.clone().with_context(|| {
                format!(
                    "no harness specified; run ap <harness> ({}) or set harness in .agent-plane",
                    HARNESSES.join(", ")
                )
            })?,
        },
    };

    let repository = resolve_repository(args.repository.as_deref(), local_config, cwd);

    Ok(Some(ResolvedLaunch {
        harness,
        repository,
        plane: local_config.and_then(|cfg| cfg.plane.clone()),
        template: local_config.and_then(|cfg| cfg.template.clone()),
        model: local_config.and_then(|cfg| cfg.model.clone()),
        continue_session: args.continue_session,
        extra_args: args.extra_args,
    }))
}

pub fn resolve_plane_home(default_home: &Path, uid: u32, plane: Option<&str>) -> Result<PathBuf> {
    let Some(plane) = plane else {
        return Ok(default_home.to_path_buf());
    };
    let planes_path = default_home.join(PLANES_FILENAME);
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&planes_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if plane == "default" {
                return Ok(default_home.to_path_buf());
            }
            bail!(
                "plane '{plane}' is not registered in local config ({})",
                planes_path.display()
            );
        }
        Err(error) => return Err(error).context("opening planes.json"),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == uid && meta.mode() & 0o022 == 0,
        "planes.json must be a regular file owned by the current user and not writable by group or others"
    );
    let mut text = String::new();
    file.take(MAX_PLANES_BYTES + 1)
        .read_to_string(&mut text)
        .context("reading planes.json")?;
    ensure!(
        text.len() as u64 <= MAX_PLANES_BYTES,
        "planes.json is too large"
    );
    let planes: BTreeMap<String, String> =
        serde_json::from_str(&text).context("invalid planes.json")?;
    let path = planes.get(plane).with_context(|| {
        format!(
            "plane '{plane}' is not registered in local config ({})",
            planes_path.display()
        )
    })?;
    let path = PathBuf::from(path);
    ensure!(
        path.is_absolute(),
        "registered plane '{plane}' home must be an absolute path"
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::{CONFIG_FILENAME, trust_path};
    use std::{fs, os::unix::fs::PermissionsExt};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn private_temp_home() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    fn current_uid() -> u32 {
        unsafe { libc::geteuid() }
    }

    #[test]
    fn parses_github_remote_urls() {
        assert_eq!(
            parse_github_remote("https://github.com/speedshop/agent-plane.git").as_deref(),
            Some("speedshop/agent-plane")
        );
        assert_eq!(
            parse_github_remote("https://github.com/speedshop/agent-plane").as_deref(),
            Some("speedshop/agent-plane")
        );
        assert_eq!(
            parse_github_remote("https://github.com/speedshop/agent-plane/").as_deref(),
            Some("speedshop/agent-plane")
        );
        assert_eq!(
            parse_github_remote("https://token@github.com/speedshop/agent-plane.git").as_deref(),
            Some("speedshop/agent-plane")
        );
        assert_eq!(
            parse_github_remote("git@github.com:speedshop/agent-plane.git").as_deref(),
            Some("speedshop/agent-plane")
        );
        assert_eq!(
            parse_github_remote("git@github.com:speedshop/agent-plane").as_deref(),
            Some("speedshop/agent-plane")
        );
        assert_eq!(
            parse_github_remote("ssh://git@github.com/speedshop/agent-plane.git").as_deref(),
            Some("speedshop/agent-plane")
        );
        assert_eq!(
            parse_github_remote("ssh://git@github.com:22/speedshop/agent-plane.git").as_deref(),
            Some("speedshop/agent-plane")
        );
        assert_eq!(
            parse_github_remote("git://github.com/speedshop/agent-plane.git").as_deref(),
            Some("speedshop/agent-plane")
        );

        // Non-GitHub or malformed URLs return None
        assert_eq!(
            parse_github_remote("https://gitlab.com/speedshop/agent-plane.git"),
            None
        );
        assert_eq!(
            parse_github_remote("https://github.com/speedshop/agent-plane/extra"),
            None
        );
        assert_eq!(parse_github_remote("not-a-url"), None);
    }

    #[test]
    fn non_git_directory_falls_back_to_scratch() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(detect_git_repository(dir.path()), None);
        assert_eq!(resolve_repository(None, None, dir.path()), "scratch");
    }

    #[test]
    fn git_directory_infers_origin_remote_and_respects_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let status = Command::new("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        let status = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args([
                "remote",
                "add",
                "origin",
                "git@github.com:speedshop/agent-plane.git",
            ])
            .status()
            .unwrap();
        assert!(status.success());

        // Git remote detected
        assert_eq!(
            resolve_repository(None, None, dir.path()),
            "speedshop/agent-plane"
        );

        // Trusted .agent-plane project takes precedence over git remote
        let local = LocalConfig {
            project: Some("speedshop/override-repo".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_repository(None, Some(&local), dir.path()),
            "speedshop/override-repo"
        );

        // Explicit positional owner/repo takes precedence over .agent-plane and git remote
        assert_eq!(
            resolve_repository(Some("other/repo"), Some(&local), dir.path()),
            "other/repo"
        );
    }

    #[test]
    fn parses_cli_args_for_zero_flag_harnesses() {
        assert_eq!(
            LaunchArgs::parse(&args(&["claude"])),
            Some(LaunchArgs {
                harness: Some("claude".into()),
                repository: None,
                continue_session: false,
                extra_args: vec![],
            })
        );

        assert_eq!(
            LaunchArgs::parse(&args(&["pi", "owner/repo"])),
            Some(LaunchArgs {
                harness: Some("pi".into()),
                repository: Some("owner/repo".into()),
                continue_session: false,
                extra_args: vec![],
            })
        );

        assert_eq!(
            LaunchArgs::parse(&args(&["claude", "--continue"])),
            Some(LaunchArgs {
                harness: Some("claude".into()),
                repository: None,
                continue_session: true,
                extra_args: vec![],
            })
        );

        assert_eq!(
            LaunchArgs::parse(&args(&[
                "codex",
                "owner/repo",
                "--continue",
                "fix the tests"
            ])),
            Some(LaunchArgs {
                harness: Some("codex".into()),
                repository: Some("owner/repo".into()),
                continue_session: true,
                extra_args: vec!["fix the tests".into()],
            })
        );

        assert_eq!(
            LaunchArgs::parse(&args(&["agy", "--", "--continue", "owner/repo"])),
            Some(LaunchArgs {
                harness: Some("agy".into()),
                repository: None,
                continue_session: false,
                extra_args: vec!["--continue".into(), "owner/repo".into()],
            })
        );

        assert_eq!(
            LaunchArgs::parse(&args(&[])),
            Some(LaunchArgs {
                harness: None,
                repository: None,
                continue_session: false,
                extra_args: vec![],
            })
        );

        // Existing subcommands and unknown verbs must not be captured
        assert_eq!(LaunchArgs::parse(&args(&["new", "--github", "a/b"])), None);
        assert_eq!(LaunchArgs::parse(&args(&["resume"])), None);
        assert_eq!(LaunchArgs::parse(&args(&["sessions"])), None);
        assert_eq!(LaunchArgs::parse(&args(&["unknown"])), None);
    }

    #[test]
    fn resolves_bare_ap_from_trusted_agent_plane_config() {
        let home = private_temp_home();
        let dir = tempfile::tempdir().unwrap();
        let uid = current_uid();

        // Bare `ap` without .agent-plane returns Ok(None) so main prints USAGE
        assert_eq!(
            resolve_launch(
                LaunchArgs::parse(&args(&[])).unwrap(),
                dir.path(),
                home.path(),
                uid
            )
            .unwrap(),
            None
        );

        // With trusted .agent-plane, bare `ap` resolves harness, project, template, model
        fs::write(
            dir.path().join(CONFIG_FILENAME),
            "project: speedshop/agent-plane\nharness: pi\ntemplate: rails\nmodel: claude-sonnet-4-5\n",
        )
        .unwrap();
        trust_path(home.path(), uid, dir.path(), None).unwrap();

        let resolved = resolve_launch(
            LaunchArgs::parse(&args(&[])).unwrap(),
            dir.path(),
            home.path(),
            uid,
        )
        .unwrap()
        .expect("should resolve bare ap");
        assert_eq!(resolved.harness, "pi");
        assert_eq!(resolved.repository, "speedshop/agent-plane");
        assert_eq!(resolved.template.as_deref(), Some("rails"));
        assert_eq!(resolved.model.as_deref(), Some("claude-sonnet-4-5"));
        assert!(!resolved.continue_session);
    }
}
