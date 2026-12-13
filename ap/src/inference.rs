use crate::hosted::{Models, valid_model_id};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

const MANIFEST: &str = "inference.json";
pub const GATEWAY_TOKEN: &str = "model/config/gateway.token";
pub const GATEWAY_SOCKET: &str = "runtime/gateway.sock";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderKey {
    url: String,
    model: String,
    api_key: String,
}

impl ProviderKey {
    pub fn receive() -> Result<Vec<Self>> {
        let input = io::stdin().lock();
        ensure!(!input.is_terminal(), "pipe provider keys over stdin");
        Self::read(input)
    }

    pub fn read(input: impl Read) -> Result<Vec<Self>> {
        let mut bytes = Vec::new();
        input.take(16385).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 16384, "provider key input too large");
        let keys: Vec<Self> = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid provider key input"))?;
        ensure!(
            (1..=2).contains(&keys.len()),
            "expected one or two provider keys"
        );
        for key in &keys {
            let token = key.api_key.trim_end_matches('=');
            ensure!(
                (24..=4096).contains(&key.api_key.len())
                    && key.api_key.len() - token.len() <= 2
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._~+/-".contains(&b))
                    && !key.api_key.starts_with("sk-ant-oat"),
                "invalid provider API key"
            );
        }
        Ok(keys)
    }
}

pub struct Inference {
    manifest: Manifest,
    pub hosts: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    session_request_limit: u32,
    #[serde(
        default,
        deserialize_with = "route",
        skip_serializing_if = "Option::is_none"
    )]
    pi: Option<Route>,
    #[serde(
        default,
        deserialize_with = "route",
        skip_serializing_if = "Option::is_none"
    )]
    claude: Option<Route>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Route {
    url: String,
    model: String,
}

fn route<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Route>, D::Error> {
    struct RouteObject;
    impl<'de> de::Visitor<'de> for RouteObject {
        type Value = Option<Route>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an inference route object")
        }

        fn visit_map<M: de::MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
            Route::deserialize(de::value::MapAccessDeserializer::new(map)).map(Some)
        }
    }
    deserializer.deserialize_map(RouteObject)
}

fn https_host(url: &str, path: &str) -> Option<String> {
    let authority = url.strip_prefix("https://")?.strip_suffix(path)?;
    let host = if let Some((host, port)) = authority.split_once(':') {
        if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 {
            return None;
        }
        host
    } else {
        authority
    };
    let (_, suffix) = host.rsplit_once('.')?;
    if host.len() > 253
        || !suffix.bytes().any(|b| b.is_ascii_alphabetic())
        || suffix.eq_ignore_ascii_case("localhost")
        || !host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let parsed = reqwest::Url::parse(url).ok()?;
    (parsed.domain()? == host).then_some(host)
}

impl Manifest {
    fn routes(&self) -> impl Iterator<Item = (&'static str, &'static str, &Route)> {
        [
            ("pi", "/v1/chat/completions", self.pi.as_ref()),
            ("claude", "/v1/messages", self.claude.as_ref()),
        ]
        .into_iter()
        .filter_map(|(name, path, route)| route.map(|route| (name, path, route)))
    }
}

impl Inference {
    pub fn load(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join(MANIFEST);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("opening inference.json"),
        };
        ensure!(meta.is_file(), "invalid inference.json file");
        let bytes = fs::read(path)?;
        ensure!(
            bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{'),
            "inference.json must be a JSON object"
        );
        let manifest: Manifest =
            serde_json::from_slice(&bytes).context("invalid inference.json")?;
        ensure!(
            (1..=1_000_000).contains(&manifest.session_request_limit),
            "inference.json session_request_limit must be between 1 and 1000000"
        );
        let mut hosts = Vec::new();
        for (name, path, route) in manifest.routes() {
            ensure!(
                valid_model_id(&route.model),
                "invalid inference.json {name} model ID"
            );
            let host = https_host(&route.url, path)
                .with_context(|| format!("invalid inference.json {name} upstream URL"))?;
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        ensure!(
            !hosts.is_empty(),
            "inference.json must configure at least one route"
        );
        Ok(Some(Self { manifest, hosts }))
    }

    pub fn validate_models(&self, models: Option<&Models>) -> Result<()> {
        let models = models.context("inference.json requires hosted.json")?;
        ensure!(
            self.manifest
                .routes()
                .map(|(name, _, _)| name)
                .eq(models.configured().map(|(name, _)| name)),
            "inference.json routes must exactly match hosted.json harnesses"
        );
        Ok(())
    }

    pub fn install_keys(&self, dir: &Path, broker: &mut Value, keys: &[ProviderKey]) -> Result<()> {
        for key in keys {
            let (name, _, _) = self
                .manifest
                .routes()
                .find(|(_, _, route)| route.url == key.url && route.model == key.model)
                .context("provider key does not match an inference route")?;
            let filename = format!("{name}.key.json");
            let data = serde_json::to_vec(key)?;
            ensure!(data.len() <= 8192, "provider key file too large");
            let mut file = OpenOptions::new()
                .write(true)
                .mode(0o600)
                .create_new(true)
                .open(dir.join(&filename))
                .context("creating unique provider key file")?;
            file.write_all(&data)?;
            file.sync_all()?;
            broker[format!("BROKER_{}_UPSTREAM_API_KEY_FILE", name.to_ascii_uppercase())] =
                format!("/config/{filename}").into();
        }
        Ok(())
    }

    pub fn configure(&self, dir: &Path, broker: &mut Value, token: &str) -> Result<()> {
        fs::write(dir.join(MANIFEST), serde_json::to_vec(&self.manifest)?)?;
        let path = dir.join(GATEWAY_TOKEN);
        fs::create_dir_all(path.parent().context("missing model config directory")?)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        broker["BROKER_GATEWAY_TOKEN"] = token.into();
        broker["BROKER_SESSION_REQUEST_LIMIT"] =
            self.manifest.session_request_limit.to_string().into();
        for (name, _, route) in self.manifest.routes() {
            let prefix = format!("BROKER_{}_UPSTREAM", name.to_ascii_uppercase());
            broker[format!("{prefix}_URL")] = route.url.as_str().into();
            broker[format!("{prefix}_MODEL")] = route.model.as_str().into();
        }
        Ok(())
    }
}
