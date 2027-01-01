//! Checks that a host can actually run Store jobs before it says it can.

use crate::catalog::{catalog_dir, load_catalog};
use crate::docker::store_dir;
use serde::Serialize;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Serialize)]
pub struct StorePreflight {
    /// Output of `docker compose version --short`.
    pub compose_version: String,
    pub catalog_dir: PathBuf,
    pub catalog_apps: usize,
    pub store_dir: PathBuf,
}

/// Runs `docker compose version`. The Docker driver shells out to the Compose
/// v2 plugin, so the Docker socket alone is not enough.
pub fn compose_version() -> Result<String, String> {
    let output = Command::new("docker")
        .args(["compose", "version", "--short"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!("the `docker` command is not available ({e}); install the Docker CLI and the Compose plugin")
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().next().unwrap_or("").trim();
        return Err(format!(
            "`docker compose` is not available ({detail}); install the Docker Compose v2 plugin"
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Fail if a requested TCP port is already taken on this host.
pub fn check_host_ports(
    manifest: &crate::manifest::Manifest,
    inputs: &crate::inputs::InputValues,
) -> Result<(), String> {
    for spec in &manifest.inputs {
        if spec.input_type != "port" {
            continue;
        }
        let Some(raw) = inputs.get(&spec.id) else {
            continue;
        };
        let port: u16 = raw
            .parse()
            .map_err(|_| format!("{} is not a port number", spec.label))?;
        if std::net::TcpListener::bind(("0.0.0.0", port)).is_err()
            && std::net::TcpListener::bind(("127.0.0.1", port)).is_err()
        {
            return Err(format!(
                "port {port} ({}) is already in use on this host",
                spec.label
            ));
        }
    }
    Ok(())
}

/// Everything the Docker driver needs on this host: the Compose plugin, a
/// readable catalog directory when one is present, and an absolute work
/// directory. Community recipes arrive with the job, so an empty local
/// catalog no longer blocks Store readiness.
pub fn docker_preflight() -> Result<StorePreflight, String> {
    let compose_version = compose_version()?;
    let catalog_dir = catalog_dir();
    let catalog = if catalog_dir.is_dir() {
        load_catalog(&catalog_dir)?
    } else {
        crate::catalog::Catalog::default()
    };
    let store_dir = store_dir();
    if !store_dir.is_absolute() {
        return Err(format!(
            "AMUD_STORE_DIR must be an absolute path (got {})",
            store_dir.display()
        ));
    }
    Ok(StorePreflight {
        compose_version,
        catalog_dir,
        catalog_apps: catalog.apps.len(),
        store_dir,
    })
}
