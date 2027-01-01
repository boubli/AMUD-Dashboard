use crate::inputs::InputValues;
use crate::manifest::Manifest;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;

#[derive(Clone, Debug, Serialize)]
pub struct DryRunPlan {
    pub app_id: String,
    pub driver: String,
    pub commands: Vec<String>,
    pub files: Vec<RenderedFile>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RenderedFile {
    pub path: String,
    pub contents: String,
}

pub fn substitute(template: &str, manifest: &Manifest, inputs: &InputValues) -> String {
    let mut out = template.replace("{{id}}", &manifest.id);
    for (key, value) in inputs {
        out = out.replace(&format!("{{{{{key}}}}}"), value);
    }
    out
}

/// Escapes a value for the inside of a YAML double-quoted scalar, and doubles
/// `$` so Compose does not treat it as a variable reference.
fn yaml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("$$"),
            other => out.push(other),
        }
    }
    out
}

/// Renders a compose template. Every placeholder must sit inside a
/// double-quoted scalar, and the value is escaped for that context. A password
/// is not written into the file at all: the placeholder becomes a reference to
/// an environment variable that Compose reads from a separate file.
pub fn render_compose_template(
    template: &str,
    manifest: &Manifest,
    inputs: &InputValues,
) -> Result<String, String> {
    let mut values: BTreeMap<&str, String> = BTreeMap::new();
    values.insert("id", yaml_escape(&manifest.id));
    for spec in &manifest.inputs {
        let raw = inputs.get(&spec.id).map(String::as_str).unwrap_or("");
        let rendered = if spec.input_type == "password" {
            format!("${{{}}}", crate::inputs::secret_env_name(&spec.id))
        } else {
            yaml_escape(raw)
        };
        values.insert(spec.id.as_str(), rendered);
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(format!("{}: unterminated placeholder", manifest.id));
        };
        let key = after[..end].trim();
        let Some(value) = values.get(key) else {
            return Err(format!(
                "{}: unknown placeholder {{{{{key}}}}}",
                manifest.id
            ));
        };
        // The placeholder has to be inside double quotes on this line, or the
        // escaping above would not protect the YAML structure.
        let line_before = out.rsplit('\n').next().unwrap_or("");
        let quotes_before = line_before.chars().filter(|c| *c == '"').count();
        let line_after = after[end + 2..].split('\n').next().unwrap_or("");
        if quotes_before % 2 == 0 || !line_after.contains('"') {
            return Err(format!(
                "{}: placeholder {{{{{key}}}}} must be inside double quotes",
                manifest.id
            ));
        }
        out.push_str(value);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    if out.contains("{{") {
        return Err(format!("{}: unresolved template placeholders", manifest.id));
    }
    Ok(out)
}

pub fn redact_inputs(manifest: &Manifest, inputs: &InputValues) -> InputValues {
    let mut redacted = inputs.clone();
    for spec in &manifest.inputs {
        if spec.input_type == "password" {
            if let Some(value) = redacted.get_mut(&spec.id) {
                if !value.is_empty() {
                    *value = "********".to_string();
                }
            }
        }
    }
    redacted
}

pub fn redact_text(text: &str, manifest: &Manifest, inputs: &InputValues) -> String {
    let mut out = text.to_string();
    for spec in &manifest.inputs {
        if spec.input_type == "password" {
            if let Some(secret) = inputs.get(&spec.id) {
                if !secret.is_empty() {
                    out = out.replace(secret, "********");
                }
            }
        }
    }
    out
}

pub fn render_compose(manifest: &Manifest, inputs: &InputValues) -> Result<String, String> {
    let docker = manifest
        .docker
        .as_ref()
        .ok_or_else(|| format!("{} has no docker compose template", manifest.id))?;
    let raw = if !manifest.compose_template.is_empty() {
        manifest.compose_template.clone()
    } else {
        let path = manifest.root.join(&docker.compose);
        fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?
    };
    let rendered = render_compose_template(&raw, manifest, inputs)?;
    if manifest.community {
        return Ok(rendered);
    }
    for source in &manifest.sources {
        if source.kind == "image" && !rendered.contains(&source.digest) {
            return Err(format!(
                "{}: compose template is missing pinned digest for {}",
                manifest.id, source.reference
            ));
        }
        if source.kind == "image"
            && rendered.contains(&format!(
                "{}:latest",
                source.reference.split(':').next().unwrap_or("")
            ))
        {
            return Err(format!("{}: unpinned latest tag rejected", manifest.id));
        }
    }
    Ok(rendered)
}

pub fn dry_run_plan(
    manifest: &Manifest,
    driver: &str,
    inputs: &InputValues,
) -> Result<DryRunPlan, String> {
    if !manifest.targets.iter().any(|t| t == driver) {
        return Err(format!("{} does not support driver {driver}", manifest.id));
    }
    let redacted = redact_inputs(manifest, inputs);
    match driver {
        "docker" => {
            let compose = redact_text(&render_compose(manifest, inputs)?, manifest, inputs);
            Ok(DryRunPlan {
                app_id: manifest.id.clone(),
                driver: driver.to_string(),
                commands: vec![
                    format!("docker compose -p amud-{} pull", manifest.id),
                    format!("docker compose -p amud-{} up -d", manifest.id),
                ],
                files: vec![RenderedFile {
                    path: format!("amud-{}/compose.yml", manifest.id),
                    contents: compose,
                }],
                notes: {
                    let mut notes = vec![
                        "Dry-run only. No containers are created until install is confirmed."
                            .into(),
                        format!(
                            "Resolved inputs: {}",
                            serde_json::to_string(&redacted).unwrap_or_default()
                        ),
                    ];
                    if manifest.community {
                        notes.push(
                            "Community image tags are resolved to digests at install time.".into(),
                        );
                    }
                    notes
                },
            })
        }
        "proxmox_lxc" => Ok(crate::proxmox::dry_run(manifest, &redacted)),
        "local_binary" => Ok(crate::local::dry_run(manifest, &redacted)),
        other => Err(format!("unknown driver {other}")),
    }
}

pub fn render_integration_url(manifest: &Manifest, inputs: &InputValues) -> String {
    substitute(&manifest.integration.url, manifest, inputs)
}

pub fn render_integration_secret(manifest: &Manifest, inputs: &InputValues) -> String {
    if !manifest.integration.api_key_template.is_empty() {
        substitute(&manifest.integration.api_key_template, manifest, inputs)
    } else {
        inputs
            .get(&manifest.integration.api_key_input)
            .cloned()
            .unwrap_or_default()
    }
}
