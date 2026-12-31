use crate::driver::{DriverStatus, InstallDriver, JobLog};
use crate::inputs::InputValues;
use crate::manifest::Manifest;
use crate::render::{DryRunPlan, RenderedFile};

pub struct LocalBinaryDriver;

pub fn dry_run(manifest: &Manifest, _inputs: &InputValues) -> DryRunPlan {
    DryRunPlan {
        app_id: manifest.id.clone(),
        driver: "local_binary".into(),
        commands: vec![format!(
            "# local binary install for {} is scaffolded",
            manifest.id
        )],
        files: vec![RenderedFile {
            path: "README.txt".into(),
            contents: "Local binary driver scaffold".into(),
        }],
        notes: vec!["Local binary installs are scaffolded in v1 and are not executed.".into()],
    }
}

impl InstallDriver for LocalBinaryDriver {
    fn id(&self) -> &'static str {
        "local_binary"
    }

    fn install(
        &self,
        _manifest: &Manifest,
        _inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        log("Local binary driver is scaffolded in v1");
        Err("local_binary install is not implemented in v1".into())
    }

    fn upgrade(
        &self,
        _manifest: &Manifest,
        _inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        log("Local binary driver is scaffolded in v1");
        Err("local_binary upgrade is not implemented in v1".into())
    }

    fn status(&self, _manifest: &Manifest, log: JobLog<'_>) -> Result<DriverStatus, String> {
        log("Local binary driver is scaffolded in v1");
        Ok(DriverStatus {
            state: "unsupported".into(),
            detail: "local_binary status is not implemented in v1".into(),
        })
    }

    fn remove(
        &self,
        _manifest: &Manifest,
        _delete_volumes: bool,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        log("Local binary driver is scaffolded in v1");
        Err("local_binary remove is not implemented in v1".into())
    }
}
