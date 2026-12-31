use crate::manifest::{InputSpec, Manifest};
use std::collections::BTreeMap;

pub type InputValues = BTreeMap<String, String>;

fn default_max_len(input_type: &str) -> usize {
    match input_type {
        "password" => 128,
        "port" => 5,
        "bool" => 5,
        _ => 256,
    }
}

fn check_value(spec: &InputSpec, value: &str) -> Result<(), String> {
    let max = if spec.max_len == 0 {
        default_max_len(&spec.input_type)
    } else {
        spec.max_len
    };
    if value.chars().count() > max {
        return Err(format!("{} is longer than {max} characters", spec.label));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(format!("{} cannot contain control characters", spec.label));
    }
    if !spec.pattern.is_empty() {
        let pattern = regex::Regex::new(&spec.pattern)
            .map_err(|_| format!("{} has an invalid pattern", spec.label))?;
        if !pattern.is_match(value) {
            return Err(format!("{} does not match the required format", spec.label));
        }
    }
    Ok(())
}

pub fn validate_inputs(manifest: &Manifest, provided: &InputValues) -> Result<InputValues, String> {
    let mut resolved = InputValues::new();
    for spec in &manifest.inputs {
        let raw = provided
            .get(&spec.id)
            .cloned()
            .or_else(|| spec.default.clone())
            .unwrap_or_default();
        let value = raw.trim().to_string();
        if spec.required && value.is_empty() {
            return Err(format!("{} is required", spec.label));
        }
        if value.is_empty() {
            resolved.insert(spec.id.clone(), value);
            continue;
        }
        check_value(spec, &value)?;
        match spec.input_type.as_str() {
            "port" => {
                let port: u16 = value
                    .parse()
                    .map_err(|_| format!("{} must be a port number", spec.label))?;
                if port == 0 {
                    return Err(format!("{} must be a port number", spec.label));
                }
            }
            "bool" => {
                if !matches!(value.as_str(), "true" | "false" | "1" | "0") {
                    return Err(format!("{} must be true or false", spec.label));
                }
            }
            "select" if !spec.options.iter().any(|opt| opt == &value) => {
                return Err(format!("{} is not an allowed value", spec.label));
            }
            _ => {}
        }
        resolved.insert(spec.id.clone(), value);
    }
    Ok(resolved)
}

/// Environment variable a secret input is passed through. The compose template
/// refers to it as `${AMUD_IN_<ID>}`; the value itself never enters the YAML.
pub fn secret_env_name(input_id: &str) -> String {
    format!("AMUD_IN_{}", input_id.to_ascii_uppercase())
}
