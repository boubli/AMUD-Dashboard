use crate::docker::DockerDriver;
use crate::inputs::InputValues;
use crate::local::LocalBinaryDriver;
use crate::manifest::Manifest;
use crate::proxmox::ProxmoxLxcDriver;
use serde::Serialize;

pub type JobLog<'a> = &'a mut dyn FnMut(&str);

#[derive(Clone, Debug, Serialize)]
pub struct DriverStatus {
    pub state: String,
    pub detail: String,
}

pub trait InstallDriver {
    fn id(&self) -> &'static str;
    fn install(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String>;
    fn upgrade(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String>;
    fn status(&self, manifest: &Manifest, log: JobLog<'_>) -> Result<DriverStatus, String>;
    /// Stops the app. Volumes are kept unless `delete_volumes` is set.
    fn remove(
        &self,
        manifest: &Manifest,
        delete_volumes: bool,
        log: JobLog<'_>,
    ) -> Result<(), String>;
}

pub fn driver_for(name: &str) -> Result<Box<dyn InstallDriver>, String> {
    match name {
        "docker" => Ok(Box::new(DockerDriver::from_env())),
        "proxmox_lxc" => Ok(Box::new(ProxmoxLxcDriver::default())),
        "local_binary" => Ok(Box::new(LocalBinaryDriver)),
        other => Err(format!("unknown driver {other}")),
    }
}
