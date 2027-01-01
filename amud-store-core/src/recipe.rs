//! Community Compose recipes, such as CasaOS AppStore files.
//!
//! These recipes are not digest-pinned when they arrive. The admin reviews the
//! images, ports, volumes, and rendered Compose file, then the agent pins each
//! image tag to a digest at install time.

use crate::manifest::{DockerSpec, Healthcheck, InputSpec, IntegrationHook, Manifest, SourcePin};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecipePort {
    pub published: String,
    pub target: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecipeVolume {
    pub id: String,
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecipeEnv {
    pub id: String,
    pub name: String,
    pub default: String,
    pub secret: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommunityRecipe {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub icon: String,
    pub compose: String,
    pub images: Vec<String>,
    pub ports: Vec<RecipePort>,
    pub volumes: Vec<RecipeVolume>,
    pub env: Vec<RecipeEnv>,
    pub bind_mounts: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecipeCatalog {
    pub fetched_at: u64,
    pub source: String,
    pub recipes: Vec<CommunityRecipe>,
}

pub fn fold_id(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub fn slug_id(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

fn input_id(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "value".into()
    } else if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("n_{trimmed}")
    } else {
        trimmed
    }
}

fn looks_secret(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["PASS", "SECRET", "TOKEN", "KEY", "API"]
        .iter()
        .any(|needle| upper.contains(needle))
}

fn unquote(value: &str) -> String {
    value
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string()
}

/// Parse one CasaOS-style Compose file into a reviewable recipe.
pub fn parse_casaos_compose(folder: &str, compose: &str) -> Result<CommunityRecipe, String> {
    reject_unsafe_compose(compose)?;
    let id = slug_id(folder);
    if id.is_empty() {
        return Err("recipe id is empty".into());
    }
    let mut images = Vec::new();
    let mut ports = Vec::new();
    let mut volumes: Vec<RecipeVolume> = Vec::new();
    let mut env = Vec::new();
    let mut seen_env = BTreeSet::new();
    let mut pending_target = String::new();
    let mut bind_mounts = false;
    let mut description = String::new();
    let mut in_casaos_description = false;

    for raw in compose.lines() {
        let line = raw.trim().trim_start_matches("- ").trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with("description:") {
            in_casaos_description = true;
            continue;
        }
        if in_casaos_description {
            if let Some(rest) = line.strip_prefix("en_US:") {
                description = unquote(rest);
                in_casaos_description = false;
            } else if !line.starts_with("en_") && !line.starts_with('|') && line.contains(':') {
                in_casaos_description = false;
            }
        }
        if let Some(rest) = line.strip_prefix("image:") {
            let image = unquote(rest);
            if image.contains("://") || image.contains('|') {
                return Err(format!("{id}: unpinned remote source rejected"));
            }
            if !image.is_empty() && !images.contains(&image) {
                images.push(image);
            }
        }
        if let Some(rest) = line.strip_prefix("target:") {
            pending_target = unquote(rest);
            if let Some(volume) = volumes.last_mut() {
                if volume.target.is_empty() {
                    volume.target = pending_target.clone();
                }
            }
        }
        if let Some(rest) = line.strip_prefix("published:") {
            let published = unquote(rest);
            if !published.is_empty() {
                ports.push(RecipePort {
                    published: published.clone(),
                    target: if pending_target.is_empty() {
                        published
                    } else {
                        pending_target.clone()
                    },
                });
            }
        }
        if let Some((published, target)) = line.split_once(':') {
            let published = unquote(published);
            let target = unquote(target.split('/').next().unwrap_or(target));
            if published.chars().all(|c| c.is_ascii_digit())
                && target.chars().all(|c| c.is_ascii_digit())
                && !ports.iter().any(|port| port.published == published)
            {
                ports.push(RecipePort { published, target });
            }
        }
        if let Some(rest) = line.strip_prefix("source:") {
            let source = unquote(rest);
            if source.starts_with('/') || source.contains('$') {
                bind_mounts = true;
                let vol_id = format!("volume_{}", volumes.len() + 1);
                volumes.push(RecipeVolume {
                    id: vol_id,
                    source: source.clone(),
                    target: String::new(),
                });
            }
        }
        if let Some((source, target)) = line.split_once(':') {
            let source = unquote(source);
            if source.starts_with('/') || source.contains('$') {
                bind_mounts = true;
                volumes.push(RecipeVolume {
                    id: format!("volume_{}", volumes.len() + 1),
                    source,
                    target: unquote(target),
                });
            }
        }
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim();
            let value = unquote(value);
            if key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                && !key.is_empty()
                && key != "TZ_PLACEHOLDER"
            {
                let name = key.to_string();
                if seen_env.insert(name.clone()) {
                    env.push(RecipeEnv {
                        id: input_id(&name),
                        secret: looks_secret(&name),
                        default: if value.starts_with('$') {
                            String::new()
                        } else {
                            value
                        },
                        name,
                    });
                }
            }
        }
        for cap in dollar_vars(line) {
            if seen_env.insert(cap.clone()) {
                env.push(RecipeEnv {
                    id: input_id(&cap),
                    secret: looks_secret(&cap),
                    default: if cap == "PUID" || cap == "PGID" {
                        "1000".into()
                    } else if cap == "TZ" {
                        "UTC".into()
                    } else if cap.eq_ignore_ascii_case("AppID") {
                        id.clone()
                    } else {
                        String::new()
                    },
                    name: cap,
                });
            }
        }
    }

    if images.is_empty() {
        return Err(format!("{id}: compose file declares no image"));
    }
    if description.is_empty() {
        description = format!("{folder} community Compose recipe");
    }
    let icon = format!(
        "https://cdn.jsdelivr.net/gh/IceWhaleTech/CasaOS-AppStore@main/Apps/{folder}/icon.png"
    );
    Ok(CommunityRecipe {
        id,
        name: folder.to_string(),
        description,
        category: "Community".into(),
        icon,
        compose: strip_casaos_metadata(compose),
        images,
        ports,
        volumes,
        env,
        bind_mounts,
    })
}

/// Drop CasaOS `x-casaos` metadata so review and install keep the Compose file.
pub fn strip_casaos_metadata(compose: &str) -> String {
    let mut out = Vec::new();
    let mut skip_at: Option<usize> = None;
    for raw in compose.lines() {
        if raw.trim().is_empty() {
            if skip_at.is_none() {
                out.push(raw.to_string());
            }
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if let Some(base) = skip_at {
            if indent > base {
                continue;
            }
            skip_at = None;
        }
        if raw.trim_start().starts_with("x-casaos:") {
            skip_at = Some(indent);
            continue;
        }
        out.push(raw.to_string());
    }
    let mut text = out.join("\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

fn dollar_vars(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'{' {
                j += 1;
                let start = j;
                while j < bytes.len() && bytes[j] != b'}' {
                    j += 1;
                }
                if j > start {
                    out.push(line[start..j].to_string());
                }
            } else {
                let start = j;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > start {
                    out.push(line[start..j].to_string());
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

pub fn reject_unsafe_compose(compose: &str) -> Result<(), String> {
    for needle in [
        "build:",
        "privileged: true",
        "network_mode: host",
        "network_mode: \"host\"",
        "pid: host",
        "ipc: host",
        "/var/run/docker.sock",
        "/run/docker.sock",
    ] {
        if compose.contains(needle) {
            return Err(format!("community compose uses `{needle}`"));
        }
    }
    Ok(())
}

pub fn recipe_hash(recipe: &CommunityRecipe) -> String {
    let mut hasher = Sha256::new();
    hasher.update(recipe.id.as_bytes());
    hasher.update(b"\n");
    hasher.update(recipe.compose.as_bytes());
    hex::encode(hasher.finalize())
}

fn push_input(
    inputs: &mut Vec<InputSpec>,
    id: &str,
    label: &str,
    input_type: &str,
    default: &str,
    required: bool,
) {
    if inputs.iter().any(|item| item.id == id) {
        return;
    }
    inputs.push(InputSpec {
        id: id.to_string(),
        label: label.to_string(),
        input_type: input_type.to_string(),
        required,
        default: if default.is_empty() {
            None
        } else {
            Some(default.to_string())
        },
        advanced: false,
        options: Vec::new(),
        max_len: if input_type == "port" { 5 } else { 256 },
        pattern: String::new(),
    });
}

/// Rewrite a community Compose file into an AMUD template with quoted placeholders.
pub fn rewrite_compose(recipe: &CommunityRecipe) -> String {
    let mut out = strip_casaos_metadata(&recipe.compose);
    let mut replacements: Vec<(String, String)> = Vec::new();
    for port in &recipe.ports {
        let id = format!(
            "port_{}",
            port.published
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
        );
        replacements.push((
            format!("published: \"{}\"", port.published),
            format!("published: \"{{{{{id}}}}}\""),
        ));
        replacements.push((
            format!("published: '{}'", port.published),
            format!("published: \"{{{{{id}}}}}\""),
        ));
        replacements.push((
            format!("published: {}", port.published),
            format!("published: \"{{{{{id}}}}}\""),
        ));
        replacements.push((
            format!("\"{}:{}\"", port.published, port.target),
            format!("\"{{{{{id}}}}}:{}\"", port.target),
        ));
        replacements.push((
            format!("{}:{}", port.published, port.target),
            format!("\"{{{{{id}}}}}:{}\"", port.target),
        ));
    }
    for volume in &recipe.volumes {
        replacements.push((
            format!("source: {}", volume.source),
            format!("source: \"{{{{{}}}}}\"", volume.id),
        ));
        replacements.push((
            format!("source: \"{}\"", volume.source),
            format!("source: \"{{{{{}}}}}\"", volume.id),
        ));
    }
    for volume in &recipe.volumes {
        if !volume.target.is_empty() {
            replacements.push((
                format!("- {}:{}", volume.source, volume.target),
                format!("- \"{{{{{}}}}}:{}\"", volume.id, volume.target),
            ));
            replacements.push((
                format!("- \"{}:{}\"", volume.source, volume.target),
                format!("- \"{{{{{}}}}}:{}\"", volume.id, volume.target),
            ));
        }
    }
    for env in &recipe.env {
        if !env.default.is_empty() {
            replacements.push((
                format!("{}: \"{}\"", env.name, env.default),
                format!("{}: \"{{{{{}}}}}\"", env.name, env.id),
            ));
            replacements.push((
                format!("{}: '{}'", env.name, env.default),
                format!("{}: \"{{{{{}}}}}\"", env.name, env.id),
            ));
            replacements.push((
                format!("{}: {}", env.name, env.default),
                format!("{}: \"{{{{{}}}}}\"", env.name, env.id),
            ));
        }
        replacements.push((
            format!("\"${{{}}}\"", env.name),
            format!("\"{{{{{}}}}}\"", env.id),
        ));
        replacements.push((
            format!("'${{{}}}'", env.name),
            format!("\"{{{{{}}}}}\"", env.id),
        ));
        replacements.push((
            format!("\"${}\"", env.name),
            format!("\"{{{{{}}}}}\"", env.id),
        ));
        replacements.push((
            format!("'${}'", env.name),
            format!("\"{{{{{}}}}}\"", env.id),
        ));
        replacements.push((
            format!("${{{}}}", env.name),
            format!("\"{{{{{}}}}}\"", env.id),
        ));
        replacements.push((format!("${}", env.name), format!("\"{{{{{}}}}}\"", env.id)));
    }
    replacements.sort_by_key(|b| std::cmp::Reverse(b.0.len()));
    for (from, to) in replacements {
        out = out.replace(&from, &to);
    }
    out
}

pub fn recipe_to_manifest(recipe: &CommunityRecipe) -> Result<Manifest, String> {
    reject_unsafe_compose(&recipe.compose)?;
    let template = rewrite_compose(recipe);
    let mut inputs = Vec::new();
    for port in &recipe.ports {
        let id = format!(
            "port_{}",
            port.published
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
        );
        push_input(
            &mut inputs,
            &id,
            &format!("Host port {}", port.published),
            "port",
            &port.published,
            true,
        );
    }
    if inputs.iter().all(|item| item.input_type != "port") {
        push_input(&mut inputs, "web_port", "Web UI port", "port", "8080", true);
    }
    for env in &recipe.env {
        push_input(
            &mut inputs,
            &env.id,
            &env.name,
            if env.secret { "password" } else { "string" },
            &env.default,
            env.secret,
        );
    }
    for volume in &recipe.volumes {
        let default = volume.source.replace("$AppID", &recipe.id);
        push_input(
            &mut inputs,
            &volume.id,
            &format!("Host path for {}", volume.source),
            "string",
            &default,
            true,
        );
        if let Some(spec) = inputs.iter_mut().find(|item| item.id == volume.id) {
            spec.max_len = 512;
        }
    }
    push_input(&mut inputs, "vmid", "Proxmox VMID", "string", "", false);
    push_input(
        &mut inputs,
        "hostname",
        "Container hostname",
        "string",
        &format!("amud-{}", recipe.id),
        false,
    );
    push_input(&mut inputs, "memory", "Memory MB", "string", "1024", false);
    push_input(&mut inputs, "disk", "Disk GB", "string", "8", false);
    push_input(&mut inputs, "template", "LXC template", "string", "", false);
    for id in ["vmid", "hostname", "memory", "disk", "template"] {
        if let Some(spec) = inputs.iter_mut().find(|item| item.id == id) {
            spec.advanced = true;
        }
    }

    let web_port = inputs
        .iter()
        .find(|item| item.input_type == "port")
        .map(|item| item.id.clone())
        .unwrap_or_else(|| "web_port".into());
    let sources = recipe
        .images
        .iter()
        .map(|image| SourcePin {
            kind: "image".into(),
            reference: image.clone(),
            digest: String::new(),
            checksum: String::new(),
        })
        .collect();
    let manifest = Manifest {
        schema_version: 1,
        id: recipe.id.clone(),
        name: recipe.name.clone(),
        version: recipe_hash(recipe).chars().take(12).collect(),
        category: recipe.category.clone(),
        icon: recipe.icon.clone(),
        description: recipe.description.clone(),
        targets: vec!["docker".into(), "proxmox_lxc".into()],
        inputs,
        healthcheck: Healthcheck {
            url: format!("http://127.0.0.1:{{{{{web_port}}}}}/"),
            expect_status: 0,
        },
        integration: IntegrationHook {
            integration_type: String::new(),
            url: format!("http://127.0.0.1:{{{{{web_port}}}}}"),
            api_key_input: String::new(),
            api_key_template: String::new(),
        },
        sources,
        docker: Some(DockerSpec {
            compose: "compose.yml".into(),
            allow_privileged: false,
        }),
        community: true,
        compose_template: template,
        root: PathBuf::new(),
    };
    crate::manifest::validate_manifest(&manifest)?;
    Ok(manifest)
}

pub fn installer_for_capabilities(capabilities: &[String]) -> Option<&'static str> {
    let has = |name: &str| capabilities.iter().any(|cap| cap == name);
    if has("store") && has("docker") {
        Some("docker")
    } else if has("store") && has("proxmox") {
        Some("proxmox_lxc")
    } else if has("store") {
        Some("docker")
    } else {
        None
    }
}

pub fn pin_image_line(image: &str, digest: &str) -> String {
    let reference = image.split('@').next().unwrap_or(image);
    format!("{reference}@{digest}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jellyfin_compose() -> &'static str {
        r#"
services:
  jellyfin:
    image: linuxserver/jellyfin:12.4ubu2604-ls65
    environment:
      TZ: $TZ
      PUID: $PUID
    ports:
      - published: "8097"
        target: 8096
    volumes:
      - type: bind
        source: /DATA/Media
        target: /Media
x-casaos:
  description:
    en_US: Media server
"#
    }

    #[test]
    fn parses_casaos_compose_into_reviewable_inputs() {
        let recipe = parse_casaos_compose("Jellyfin", jellyfin_compose()).unwrap();
        assert_eq!(recipe.id, "jellyfin");
        assert_eq!(recipe.images, vec!["linuxserver/jellyfin:12.4ubu2604-ls65"]);
        assert!(recipe.bind_mounts);
        assert!(recipe.ports.iter().any(|port| port.published == "8097"));
        assert!(recipe.env.iter().any(|env| env.name == "TZ"));
        assert!(recipe.volumes.iter().any(|vol| vol.source == "/DATA/Media"));
        let manifest = recipe_to_manifest(&recipe).unwrap();
        assert!(manifest.community);
        assert!(manifest.compose_template.contains("{{port_8097}}"));
        assert!(!recipe_hash(&recipe).is_empty());
    }

    #[test]
    fn rejects_privileged_or_build_recipes() {
        assert!(
            parse_casaos_compose("bad", "services:\n  app:\n    build: .\n    image: x\n").is_err()
        );
        assert!(parse_casaos_compose(
            "bad",
            "services:\n  app:\n    image: x\n    privileged: true\n"
        )
        .is_err());
    }

    #[test]
    fn strips_casaos_metadata_and_rewrites_literal_env() {
        let compose = r#"
services:
  bazarr:
    environment:
      PGID: "1000"
      PUID: "1000"
      TZ: Europe/London
    image: linuxserver/bazarr:1.6.3
    ports:
      - published: "6767"
        target: 6767
    volumes:
      - type: bind
        source: /DATA/Media/Movies
        target: /movies
    x-casaos:
      envs:
        - container: PUID
x-casaos:
  title:
    en_US: Bazarr
"#;
        let recipe = parse_casaos_compose("Bazarr", compose).unwrap();
        assert!(!recipe.compose.contains("x-casaos"));
        assert!(recipe.env.iter().any(|env| env.name == "PGID"));
        assert!(recipe.volumes.iter().any(|vol| vol.target == "/movies"));
        let manifest = recipe_to_manifest(&recipe).unwrap();
        assert!(manifest.compose_template.contains("{{pgid}}"));
        assert!(manifest.compose_template.contains("{{volume_1}}"));
        assert!(!manifest.compose_template.contains("x-casaos"));
    }

    #[test]
    fn docker_wins_over_proxmox_when_both_are_present() {
        assert_eq!(
            installer_for_capabilities(&[
                "host".into(),
                "docker".into(),
                "store".into(),
                "proxmox".into()
            ]),
            Some("docker")
        );
        assert_eq!(
            installer_for_capabilities(&["host".into(), "proxmox".into(), "store".into()]),
            Some("proxmox_lxc")
        );
        assert_eq!(installer_for_capabilities(&["host".into()]), None);
    }
}
