//! Declarative AMUD Store engine: catalog parsing, input validation, dry-run, and install drivers.

pub mod catalog;
pub mod docker;
pub mod driver;
pub mod inputs;
pub mod local;
pub mod manifest;
pub mod proxmox;
pub mod render;

pub use catalog::{catalog_dir, load_catalog, Catalog};
pub use docker::DockerDriver;
pub use driver::{driver_for, DriverStatus, InstallDriver, JobLog};
pub use inputs::{validate_inputs, InputValues};
pub use local::LocalBinaryDriver;
pub use manifest::{load_manifest, Manifest};
pub use proxmox::ProxmoxLxcDriver;
pub use render::{
    dry_run_plan, redact_inputs, render_integration_secret, render_integration_url, DryRunPlan,
};

#[cfg(test)]
mod tests;
