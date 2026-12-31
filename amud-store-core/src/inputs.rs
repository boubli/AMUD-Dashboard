use crate::manifest::Manifest;
use std::collections::BTreeMap;

pub type InputValues = BTreeMap<String, String>;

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
        if value.contains('\n') || value.contains('\r') {
            return Err(format!("{} cannot contain newlines", spec.label));
        }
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
