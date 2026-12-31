use crate::catalog::{catalog_dir, load_catalog};
use crate::docker::{CommandRunner, DockerDriver};
use crate::driver::{InstallDriver, JobLog};
use crate::inputs::{validate_inputs, InputValues};
use crate::manifest::load_manifest;
use crate::render::dry_run_plan;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn catalog_root() -> PathBuf {
    let dir = catalog_dir();
    if dir.ends_with("store-catalog") {
        dir
    } else {
        PathBuf::from("../store-catalog")
    }
}

#[test]
fn catalog_loads_starter_manifests() {
    let catalog = load_catalog(&catalog_root()).expect("catalog");
    assert!(catalog.get("pihole").is_some());
    assert!(catalog.get("adguard-home").is_some());
    assert!(catalog.get("uptime-kuma").is_some());
}

#[test]
fn rejects_missing_digest() {
    let dir = std::env::temp_dir().join("amud-store-bad-manifest");
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(
        dir.join("manifest.toml"),
        r#"
schema_version = 1
id = "bad"
name = "Bad"
version = "1"
category = "Test"
icon = ""
description = "x"
targets = ["docker"]
[healthcheck]
url = "http://127.0.0.1/"
[integration]
integration_type = "pihole"
url = "http://127.0.0.1"
[docker]
compose = "compose.yml"
[[sources]]
kind = "image"
ref = "example/app:1"
digest = ""
"#,
    )
    .unwrap();
    std::fs::write(dir.join("compose.yml"), "services: {}\n").unwrap();
    let err = load_manifest(&dir.join("manifest.toml")).unwrap_err();
    assert!(err.contains("digest"));
}

#[test]
fn validates_required_password_and_port() {
    let catalog = load_catalog(&catalog_root()).unwrap();
    let manifest = catalog.get("pihole").unwrap();
    let mut inputs = InputValues::new();
    inputs.insert("web_port".into(), "8081".into());
    inputs.insert("dns_port".into(), "53".into());
    assert!(validate_inputs(manifest, &inputs).is_err());
    inputs.insert("password".into(), "secret".into());
    assert!(validate_inputs(manifest, &inputs).is_ok());
    inputs.insert("web_port".into(), "nope".into());
    assert!(validate_inputs(manifest, &inputs).is_err());
}

#[test]
fn dry_run_substitutes_ports_and_redacts_password() {
    let catalog = load_catalog(&catalog_root()).unwrap();
    let manifest = catalog.get("pihole").unwrap();
    let mut inputs = InputValues::new();
    inputs.insert("web_port".into(), "18081".into());
    inputs.insert("dns_port".into(), "5353".into());
    inputs.insert("password".into(), "super-secret".into());
    inputs.insert("timezone".into(), "UTC".into());
    let inputs = validate_inputs(manifest, &inputs).unwrap();
    let plan = dry_run_plan(manifest, "docker", &inputs).unwrap();
    let compose = &plan.files[0].contents;
    assert!(compose.contains("18081:80"));
    assert!(compose.contains("5353:53"));
    assert!(!compose.contains("super-secret"));
    assert!(compose.contains("********"));
    assert!(plan.commands.iter().any(|c| c.contains("compose")));
}

struct FakeRunner {
    calls: Mutex<Vec<String>>,
}

impl CommandRunner for FakeRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        _cwd: &Path,
        log: JobLog<'_>,
    ) -> Result<String, String> {
        let line = format!("{program} {}", args.join(" "));
        self.calls.lock().unwrap().push(line.clone());
        log(&line);
        Ok("running".into())
    }
}

#[test]
fn docker_driver_uses_injected_runner() {
    let catalog = load_catalog(&catalog_root()).unwrap();
    let manifest = catalog.get("uptime-kuma").unwrap();
    let mut inputs = InputValues::new();
    inputs.insert("web_port".into(), "3001".into());
    inputs.insert("status_slug".into(), "default".into());
    let inputs = validate_inputs(manifest, &inputs).unwrap();
    let work = std::env::temp_dir().join("amud-store-docker-test");
    let _ = std::fs::remove_dir_all(&work);
    let runner = Arc::new(FakeRunner {
        calls: Mutex::new(Vec::new()),
    });
    let driver = DockerDriver::with_runner(work.clone(), runner.clone());
    let mut logs = Vec::new();
    driver
        .install(manifest, &inputs, &mut |line| logs.push(line.to_string()))
        .unwrap();
    let calls = runner.calls.lock().unwrap().clone();
    assert!(calls.iter().any(|c| c.contains("pull")));
    assert!(calls.iter().any(|c| c.contains("up -d")));
    assert!(work.join("uptime-kuma/compose.yml").is_file());
}
