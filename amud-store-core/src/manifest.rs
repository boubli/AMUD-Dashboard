use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    pub icon: String,
    pub description: String,
    pub targets: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<InputSpec>,
    pub healthcheck: Healthcheck,
    pub integration: IntegrationHook,
    #[serde(default)]
    pub sources: Vec<SourcePin>,
    pub docker: Option<DockerSpec>,
    /// Community recipes arrive unpinned. Digests are resolved at install time.
    #[serde(default)]
    pub community: bool,
    /// In-memory Compose template for a community recipe. Local packages keep
    /// the template on disk and checksum it.
    #[serde(skip)]
    pub compose_template: String,
    #[serde(skip)]
    pub root: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InputSpec {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub input_type: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub advanced: bool,
    #[serde(default)]
    pub options: Vec<String>,
    /// Longest accepted value. `0` means the default for the input type.
    #[serde(default)]
    pub max_len: usize,
    /// Optional regular expression the whole value must match.
    #[serde(default)]
    pub pattern: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Healthcheck {
    pub url: String,
    #[serde(default = "default_status")]
    pub expect_status: u16,
}

fn default_status() -> u16 {
    200
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IntegrationHook {
    pub integration_type: String,
    pub url: String,
    #[serde(default)]
    pub api_key_input: String,
    #[serde(default)]
    pub api_key_template: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourcePin {
    pub kind: String,
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub checksum: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DockerSpec {
    pub compose: String,
    /// Host-level powers (`privileged`, host namespaces, added capabilities,
    /// the Docker socket, absolute bind mounts) are refused unless the
    /// manifest sets this.
    #[serde(default)]
    pub allow_privileged: bool,
}

pub fn load_manifest(path: &Path) -> Result<Manifest, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut manifest: Manifest =
        toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
    manifest.root = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    validate_manifest(&manifest)?;
    Ok(manifest)
}

pub fn validate_manifest(manifest: &Manifest) -> Result<(), String> {
    if manifest.schema_version != 1 {
        return Err(format!(
            "{}: unsupported schema_version {}",
            manifest.id, manifest.schema_version
        ));
    }
    if !manifest
        .id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        || manifest.id.is_empty()
    {
        return Err(format!("invalid manifest id {}", manifest.id));
    }
    if manifest.targets.is_empty() {
        return Err(format!("{}: targets required", manifest.id));
    }
    for target in &manifest.targets {
        if !matches!(target.as_str(), "docker" | "proxmox_lxc" | "local_binary") {
            return Err(format!("{}: unknown target {target}", manifest.id));
        }
    }
    for input in &manifest.inputs {
        if !matches!(
            input.input_type.as_str(),
            "string" | "password" | "port" | "bool" | "select"
        ) {
            return Err(format!(
                "{}: unknown input type {}",
                manifest.id, input.input_type
            ));
        }
        if input.input_type == "select" && input.options.is_empty() {
            return Err(format!(
                "{}: select {} needs options",
                manifest.id, input.id
            ));
        }
        if !input
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            || input.id.is_empty()
        {
            return Err(format!("{}: invalid input id {}", manifest.id, input.id));
        }
        if input.max_len > 4096 {
            return Err(format!(
                "{}: {} max_len is too large",
                manifest.id, input.id
            ));
        }
        if !input.pattern.is_empty() {
            regex::Regex::new(&input.pattern).map_err(|e| {
                format!("{}: {} has an invalid pattern: {e}", manifest.id, input.id)
            })?;
        }
    }
    let mut saw_image = false;
    for source in &manifest.sources {
        match source.kind.as_str() {
            "image" => {
                saw_image = true;
                if !manifest.community
                    && (!source.digest.starts_with("sha256:") || source.digest.len() != 71)
                {
                    return Err(format!(
                        "{}: image {} is missing a sha256 digest",
                        manifest.id, source.reference
                    ));
                }
                if source.reference.contains("://") || source.reference.contains('|') {
                    return Err(format!("{}: unpinned remote source rejected", manifest.id));
                }
            }
            "file" => {
                if source.checksum.len() != 64 {
                    return Err(format!(
                        "{}: file {} is missing a sha256 checksum",
                        manifest.id, source.reference
                    ));
                }
                if source.reference.contains("..") {
                    return Err(format!("{}: file source path rejected", manifest.id));
                }
                let file_path = manifest.root.join(&source.reference);
                let bytes = fs::read(&file_path)
                    .map_err(|e| format!("read {}: {e}", file_path.display()))?;
                let actual = hex::encode(Sha256::digest(&bytes));
                if actual != source.checksum {
                    return Err(format!(
                        "{}: checksum mismatch for {}",
                        manifest.id, source.reference
                    ));
                }
            }
            other => return Err(format!("{}: unknown source kind {other}", manifest.id)),
        }
    }
    if manifest.targets.iter().any(|t| t == "docker") {
        let Some(docker) = manifest.docker.as_ref() else {
            return Err(format!("{}: docker.compose required", manifest.id));
        };
        if !saw_image {
            return Err(format!(
                "{}: docker target needs a pinned image",
                manifest.id
            ));
        }
        if manifest.community {
            validate_community_compose(manifest)?;
        } else {
            validate_compose(manifest, docker)?;
        }
    }
    Ok(())
}

/// A compose path is a single file name inside the app directory.
fn compose_file_name(raw: &str) -> Result<&str, String> {
    let name = raw.trim();
    if name.is_empty()
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || Path::new(name).is_absolute()
    {
        return Err(format!("compose path rejected: {raw}"));
    }
    Ok(name)
}

/// The compose template must be checksummed, every image must be pinned by
/// digest and listed in `sources`, and host-level options need an explicit
/// opt-in. The template is read here, at catalog load, so a bad one is
/// reported before anyone tries to install it.
fn validate_compose(manifest: &Manifest, docker: &DockerSpec) -> Result<(), String> {
    let name = compose_file_name(&docker.compose).map_err(|e| format!("{}: {e}", manifest.id))?;
    let covered = manifest
        .sources
        .iter()
        .any(|s| s.kind == "file" && s.reference == name && s.checksum.len() == 64);
    if !covered {
        return Err(format!(
            "{}: compose file {name} needs a checksummed file source",
            manifest.id
        ));
    }
    let path = manifest.root.join(name);
    let raw = fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut images = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("image:") {
            images += 1;
            let image = rest.trim().trim_matches('"').trim_matches('\'');
            let Some((reference, digest)) = image.split_once('@') else {
                return Err(format!(
                    "{}: image {image} is not pinned by digest",
                    manifest.id
                ));
            };
            let listed = manifest
                .sources
                .iter()
                .any(|s| s.kind == "image" && s.reference == reference && s.digest == digest);
            if !listed {
                return Err(format!(
                    "{}: image {image} is not listed in sources",
                    manifest.id
                ));
            }
        }
        if trimmed.starts_with("build:") {
            return Err(format!("{}: compose builds are not allowed", manifest.id));
        }
    }
    if images == 0 {
        return Err(format!("{}: compose file declares no image", manifest.id));
    }
    if !docker.allow_privileged {
        for needle in [
            "privileged: true",
            "network_mode: host",
            "network_mode: \"host\"",
            "pid: host",
            "ipc: host",
            "cap_add:",
            "/var/run/docker.sock",
            "/run/docker.sock",
        ] {
            if raw.contains(needle) {
                return Err(format!(
                    "{}: compose uses `{needle}` without docker.allow_privileged",
                    manifest.id
                ));
            }
        }
        // Absolute bind mounts (`- /host/path:/container`).
        for line in raw.lines() {
            let trimmed = line.trim().trim_start_matches("- ").trim();
            if trimmed.starts_with('/') && trimmed.contains(':') {
                return Err(format!(
                    "{}: absolute bind mount `{trimmed}` needs docker.allow_privileged",
                    manifest.id
                ));
            }
        }
    }
    Ok(())
}

fn validate_community_compose(manifest: &Manifest) -> Result<(), String> {
    let raw = manifest.compose_template.as_str();
    if raw.trim().is_empty() {
        return Err(format!(
            "{}: community compose template is empty",
            manifest.id
        ));
    }
    crate::recipe::reject_unsafe_compose(raw).map_err(|e| format!("{}: {e}", manifest.id))?;
    let mut images = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("image:") {
            images += 1;
        }
        if trimmed.starts_with("build:") {
            return Err(format!("{}: compose builds are not allowed", manifest.id));
        }
    }
    if images == 0 {
        return Err(format!("{}: compose file declares no image", manifest.id));
    }
    Ok(())
}

/// Stable fingerprint of one catalog entry: the manifest and its compose
/// template. A job carries this so the agent can refuse to run a different
/// copy of the app than the one the server showed the admin.
pub fn manifest_fingerprint(manifest: &Manifest) -> String {
    let mut hasher = Sha256::new();
    if manifest.community {
        hasher.update(manifest.id.as_bytes());
        hasher.update(b"\n");
        hasher.update(manifest.compose_template.as_bytes());
        return hex::encode(hasher.finalize());
    }
    if let Ok(bytes) = fs::read(manifest.root.join("manifest.toml")) {
        hasher.update(bytes);
    }
    if let Some(docker) = &manifest.docker {
        if let Ok(name) = compose_file_name(&docker.compose) {
            if let Ok(bytes) = fs::read(manifest.root.join(name)) {
                hasher.update(bytes);
            }
        }
    }
    hex::encode(hasher.finalize())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
