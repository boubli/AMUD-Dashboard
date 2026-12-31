//! Declarative AMUD Store engine: catalog parsing, input validation, dry-run, and install drivers.

pub mod catalog;
pub mod docker;
pub mod driver;
pub mod inputs;
pub mod local;
pub mod manifest;
pub mod preflight;
pub mod proxmox;
pub mod render;

pub use catalog::{catalog_dir, load_catalog, Catalog};
pub use docker::{store_dir, DockerDriver};
pub use driver::{driver_for, DriverStatus, InstallDriver, JobLog};
pub use inputs::{secret_env_name, validate_inputs, InputValues};
pub use local::LocalBinaryDriver;
pub use manifest::{load_manifest, manifest_fingerprint, Manifest};
pub use preflight::{check_host_ports, compose_version, docker_preflight, StorePreflight};
pub use proxmox::ProxmoxLxcDriver;
pub use render::{
    dry_run_plan, redact_inputs, render_integration_secret, render_integration_url, DryRunPlan,
};

#[cfg(test)]
mod tests;
