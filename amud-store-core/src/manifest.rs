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
    }
    let mut saw_image = false;
    for source in &manifest.sources {
        match source.kind.as_str() {
            "image" => {
                saw_image = true;
                if !source.digest.starts_with("sha256:") || source.digest.len() != 71 {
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
        if manifest.docker.is_none() {
            return Err(format!("{}: docker.compose required", manifest.id));
        }
        if !saw_image {
            return Err(format!(
                "{}: docker target needs a pinned image",
                manifest.id
            ));
        }
    }
    Ok(())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
