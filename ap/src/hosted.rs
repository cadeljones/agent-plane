use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

pub const BROKER_HOST_KEY: &str = "broker/config/host.key";
pub const RUNTIME_HOST_KEY: &str = "runtime/harnesses/host.key";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Pi,
    Claude,
    Codex,
    Agy,
}

impl Harness {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pi => "pi",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "pi" => Ok(Self::Pi),
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "agy" => Ok(Self::Agy),
            _ => bail!("unsupported harness '{value}'"),
        }
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Models {
    #[serde(
        default,
        deserialize_with = "model",
        skip_serializing_if = "Option::is_none"
    )]
    pi: Option<String>,
    #[serde(
        default,
        deserialize_with = "model",
        skip_serializing_if = "Option::is_none"
    )]
    claude: Option<String>,
    #[serde(
        default,
        deserialize_with = "model",
        skip_serializing_if = "Option::is_none"
    )]
    codex: Option<String>,
    #[serde(
        default,
        deserialize_with = "model",
        skip_serializing_if = "Option::is_none"
    )]
    agy: Option<String>,
}

fn model<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    let model = String::deserialize(deserializer)?;
    if !valid_model_id(&model) {
        return Err(serde::de::Error::custom("invalid model ID"));
    }
    Ok(Some(model))
}

pub fn valid_model_id(model: &str) -> bool {
    let mut bytes = model.bytes();
    model.len() <= 200
        && bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || b"_.:/-".contains(&b))
}

impl Models {
    pub(crate) fn for_harness(&self, harness: &str) -> Option<&str> {
        self.configured()
            .find_map(|(name, model)| (name == harness).then_some(model))
    }

    pub fn configured(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("pi", self.pi.as_deref()),
            ("claude", self.claude.as_deref()),
            ("codex", self.codex.as_deref()),
            ("agy", self.agy.as_deref()),
        ]
        .into_iter()
        .filter_map(|(harness, model)| model.map(|model| (harness, model)))
    }

    pub fn load(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("hosted.json");
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("opening hosted.json"),
        };
        ensure!(meta.is_file(), "invalid hosted.json file");
        let bytes = fs::read(path)?;
        ensure!(
            bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{'),
            "hosted.json must be a JSON object"
        );
        let models: Self = serde_json::from_slice(&bytes).context("invalid hosted.json")?;
        models.validate()?;
        Ok(Some(models))
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.configured().next().is_some(),
            "hosted.json must configure at least one model"
        );
        Ok(())
    }
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Hosted {
    pub models: Models,
    host_key: String,
}

impl Hosted {
    pub fn generate(bundle: &Path) -> Result<Option<Self>> {
        let Some(models) = Models::load(bundle)? else {
            return Ok(None);
        };
        let mut bytes = [0u8; 32];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let host_key = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(Some(Self { models, host_key }))
    }

    pub fn load(dir: &Path, key_path: &str) -> Result<Option<Self>> {
        let Some(models) = Models::load(dir)? else {
            return Ok(None);
        };
        let host_key = fs::read_to_string(dir.join(key_path))?;
        let hosted = Self { models, host_key };
        hosted.validate()?;
        Ok(Some(hosted))
    }

    pub fn validate(&self) -> Result<()> {
        self.models.validate()?;
        ensure!(
            self.host_key.len() == 64
                && self
                    .host_key
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid harness host key"
        );
        Ok(())
    }

    pub fn save_models(&self, dir: &Path) -> Result<()> {
        fs::write(dir.join("hosted.json"), serde_json::to_vec(&self.models)?)?;
        Ok(())
    }

    pub fn configure_broker(&self, dir: &Path, settings: &mut serde_json::Value) -> Result<()> {
        self.write_key(&dir.join(BROKER_HOST_KEY))?;
        settings["BROKER_HOST_KEY_FILE"] = "/config/host.key".into();
        for (harness, model) in self.models.configured() {
            settings[format!("BROKER_{}_MODEL", harness.to_ascii_uppercase())] = model.into();
        }
        Ok(())
    }

    pub fn install_runtime(&self, bundle: &Path, dir: &Path) -> Result<()> {
        let names = self.models.configured().map(|(name, _)| name);
        Self::copy_assets(bundle, &dir.join("runtime/harnesses"), names)?;
        self.write_key(&dir.join(RUNTIME_HOST_KEY))
    }

    fn copy_assets(
        bundle: &Path,
        dest: &Path,
        names: impl Iterator<Item = &'static str>,
    ) -> Result<()> {
        let source = bundle.join("harnesses");
        for path in [&source, &source.join("boot")] {
            let meta = fs::symlink_metadata(path)
                .with_context(|| format!("opening bundle directory {}", path.display()))?;
            ensure!(meta.is_dir(), "invalid bundle directory {}", path.display());
        }
        fs::create_dir_all(dest.join("boot"))?;
        let copy = |name: &str, mode| {
            crate::services::copy_bundle_file(
                bundle,
                &format!("harnesses/{name}"),
                &dest.join(name),
                mode,
            )
        };
        copy("boot/ap-harness-guest", 0o700)?;
        for harness in names {
            copy(&format!("{harness}.tar"), 0o600)?;
        }
        Ok(())
    }

    pub fn upgrade_runtime_assets(bundle: &Path, dir: &Path) -> Result<()> {
        use rustix::fs::{CWD, RenameFlags, renameat_with};

        let runtime = dir.join("runtime");
        let installed = runtime.join("harnesses");
        let boot = installed.join("boot");
        for path in [&installed, &boot] {
            ensure!(
                fs::symlink_metadata(path)
                    .context("hosted harnesses are not installed")?
                    .is_dir(),
                "invalid installed harness directory"
            );
        }
        for entry in fs::read_dir(&boot)? {
            let entry = entry?;
            ensure!(
                entry.file_name() == "ap-harness-guest" && entry.file_type()?.is_file(),
                "unexpected entry in installed harness boot directory"
            );
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&installed)? {
            let entry = entry?;
            if entry.file_name() == "boot" {
                continue;
            }
            ensure!(
                entry.file_type()?.is_file(),
                "invalid installed harness file"
            );
            match entry.file_name().to_str() {
                Some("host.key") => (),
                Some("pi.tar") => names.push("pi"),
                Some("claude.tar") => names.push("claude"),
                _ => anyhow::bail!("unexpected entry in installed harness directory"),
            }
        }
        ensure!(!names.is_empty(), "no installed harness images");
        let stage = tempfile::tempdir_in(&runtime)?;
        Self::copy_assets(bundle, stage.path(), names.into_iter())?;
        fs::hard_link(installed.join("host.key"), stage.path().join("host.key"))?;
        File::open(stage.path().join("boot"))?.sync_all()?;
        File::open(stage.path())?.sync_all()?;
        renameat_with(CWD, stage.path(), CWD, &installed, RenameFlags::EXCHANGE)
            .context("atomically replacing the harness images and guest")?;
        File::open(runtime)?
            .sync_all()
            .context("harnesses replaced but directory sync failed")?;
        stage
            .close()
            .context("harnesses replaced but old assets could not be removed")?;
        Ok(())
    }

    fn write_key(&self, path: &Path) -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(self.host_key.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }
}
