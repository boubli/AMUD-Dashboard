use crate::driver::{DriverStatus, InstallDriver, JobLog};
use crate::inputs::InputValues;
use crate::manifest::Manifest;
use crate::render::{DryRunPlan, RenderedFile};

pub struct ProxmoxLxcDriver;

pub fn dry_run(manifest: &Manifest, inputs: &InputValues) -> DryRunPlan {
    let mut prompt = format!(
        "Proxmox helper prompts for {} (v1 scaffold — no pct create):\n",
        manifest.name
    );
    for spec in &manifest.inputs {
        let value = inputs.get(&spec.id).cloned().unwrap_or_default();
        prompt.push_str(&format!("  {}: {}\n", spec.label, value));
    }
    DryRunPlan {
        app_id: manifest.id.clone(),
        driver: "proxmox_lxc".into(),
        commands: vec![
            "pct create <vmid> <template> --hostname <name>".into(),
            "pct start <vmid>".into(),
        ],
        files: vec![RenderedFile {
            path: "prompts.txt".into(),
            contents: prompt,
        }],
        notes: vec!["Proxmox LXC provisioning is scaffolded in v1 and is not executed.".into()],
    }
}

impl InstallDriver for ProxmoxLxcDriver {
    fn id(&self) -> &'static str {
        "proxmox_lxc"
    }

    fn install(
        &self,
        _manifest: &Manifest,
        _inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        log("Proxmox LXC driver is scaffolded in v1");
        Err("proxmox_lxc install is not implemented in v1".into())
    }

    fn upgrade(
        &self,
        _manifest: &Manifest,
        _inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        log("Proxmox LXC driver is scaffolded in v1");
        Err("proxmox_lxc upgrade is not implemented in v1".into())
    }

    fn status(&self, _manifest: &Manifest, log: JobLog<'_>) -> Result<DriverStatus, String> {
        log("Proxmox LXC driver is scaffolded in v1");
        Ok(DriverStatus {
            state: "unsupported".into(),
            detail: "proxmox_lxc status is not implemented in v1".into(),
        })
    }

    fn remove(
        &self,
        _manifest: &Manifest,
        _delete_volumes: bool,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        log("Proxmox LXC driver is scaffolded in v1");
        Err("proxmox_lxc remove is not implemented in v1".into())
    }
}
