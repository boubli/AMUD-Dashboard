use crate::docker::{pin_community_images, store_dir, CommandRunner, RealCommandRunner};
use crate::driver::{DriverStatus, InstallDriver, JobLog};
use crate::inputs::InputValues;
use crate::manifest::Manifest;
use crate::render::{render_compose, DryRunPlan, RenderedFile};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub struct ProxmoxLxcDriver {
    runner: Arc<dyn CommandRunner>,
}

impl Default for ProxmoxLxcDriver {
    fn default() -> Self {
        Self {
            runner: Arc::new(RealCommandRunner),
        }
    }
}

fn input<'a>(inputs: &'a InputValues, key: &str, fallback: &'a str) -> &'a str {
    inputs
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback)
}

fn hostname_for(manifest: &Manifest, inputs: &InputValues) -> String {
    let value = input(inputs, "hostname", "");
    if value.trim().is_empty() {
        format!("amud-{}", manifest.id)
    } else {
        value.to_string()
    }
}

pub fn dry_run(manifest: &Manifest, inputs: &InputValues) -> DryRunPlan {
    let vmid = input(inputs, "vmid", "<next free VMID>");
    let hostname = hostname_for(manifest, inputs);
    let memory = input(inputs, "memory", "1024");
    let disk = input(inputs, "disk", "8");
    let template = input(inputs, "template", "<cached Debian or Ubuntu template>");
    let compose = render_compose(manifest, inputs).unwrap_or_else(|err| err);
    DryRunPlan {
        app_id: manifest.id.clone(),
        driver: "proxmox_lxc".into(),
        commands: vec![
            format!("pct create {vmid} {template} --hostname {hostname} --memory {memory} --rootfs local-lvm:{disk} --features nesting=1,keyctl=1 --net0 name=eth0,bridge=vmbr0,ip=dhcp --unprivileged 1"),
            format!("pct start {vmid}"),
            format!("pct exec {vmid} -- docker compose -p amud-{} up -d", manifest.id),
        ],
        files: vec![RenderedFile {
            path: format!("amud-{}/compose.yml", manifest.id),
            contents: compose,
        }],
        notes: vec![
            format!("VMID: {vmid}"),
            format!("Hostname: {hostname}"),
            format!("Template: {template}"),
            format!("CPU: 1, RAM: {memory} MB, disk: {disk} GB"),
            "Dry-run only. The LXC is created only after install is confirmed.".into(),
            "Community helper scripts from the internet are not executed.".into(),
        ],
    }
}

fn run(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
    log: JobLog<'_>,
) -> Result<String, String> {
    runner.run(
        program,
        &args.iter().map(|s| (*s).to_string()).collect::<Vec<_>>(),
        Path::new("."),
        log,
    )
}

fn find_template(explicit: &str) -> Result<String, String> {
    if !explicit.trim().is_empty() {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Ok(explicit.trim().to_string());
        }
        let cached = PathBuf::from("/var/lib/vz/template/cache").join(explicit.trim());
        if cached.is_file() {
            return Ok(cached.display().to_string());
        }
        return Err(format!("LXC template {explicit} was not found"));
    }
    let cache = Path::new("/var/lib/vz/template/cache");
    let entries = fs::read_dir(cache).map_err(|_| {
        "No LXC template cache found. Download a Debian or Ubuntu template in Proxmox before installing.".to_string()
    })?;
    let mut matches = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if (name.contains("debian") || name.contains("ubuntu"))
            && (name.ends_with(".tar.zst")
                || name.ends_with(".tar.xz")
                || name.ends_with(".tar.gz"))
        {
            matches.push(entry.path());
        }
    }
    matches.sort();
    matches
        .into_iter()
        .next()
        .map(|path| path.display().to_string())
        .ok_or_else(|| {
            "No Debian or Ubuntu LXC template is cached. Download one in Proxmox (CT Templates) before installing.".into()
        })
}

fn next_vmid(
    runner: &dyn CommandRunner,
    explicit: &str,
    log: JobLog<'_>,
) -> Result<String, String> {
    if !explicit.trim().is_empty() {
        if explicit.chars().all(|c| c.is_ascii_digit()) {
            return Ok(explicit.trim().to_string());
        }
        return Err("VMID must be a number".into());
    }
    if let Ok(out) = run(runner, "pvesh", &["get", "/cluster/nextid"], log) {
        let id = out.trim().trim_matches('"').to_string();
        if id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty() {
            return Ok(id);
        }
    }
    Err("could not allocate a free Proxmox VMID".into())
}

fn storage_name(runner: &dyn CommandRunner, log: JobLog<'_>) -> String {
    if let Ok(out) = run(runner, "pvesm", &["status"], log) {
        for line in out.lines().skip(1) {
            let name = line.split_whitespace().next().unwrap_or("");
            if name == "local-lvm" || name == "local" {
                return name.to_string();
            }
        }
        if let Some(name) = out
            .lines()
            .nth(1)
            .and_then(|line| line.split_whitespace().next())
        {
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    "local-lvm".into()
}

fn write_project(
    manifest: &Manifest,
    inputs: &InputValues,
    log: JobLog<'_>,
) -> Result<PathBuf, String> {
    let root = store_dir();
    fs::create_dir_all(&root).map_err(|e| format!("create {}: {e}", root.display()))?;
    let dir = root.join(&manifest.id);
    fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let rendered = render_compose(manifest, inputs)?;
    fs::write(dir.join("compose.yml"), rendered.as_bytes())
        .map_err(|e| format!("write compose: {e}"))?;
    let mut env_body = String::new();
    for spec in &manifest.inputs {
        if spec.input_type == "password" {
            let value = inputs.get(&spec.id).map(String::as_str).unwrap_or("");
            env_body.push_str(&format!(
                "{}=\"{}\"\n",
                crate::inputs::secret_env_name(&spec.id),
                value.replace('\\', "\\\\").replace('"', "\\\"")
            ));
        }
    }
    fs::write(dir.join(".amud.env"), env_body.as_bytes()).map_err(|e| format!("write env: {e}"))?;
    log(&format!("Wrote {}", dir.join("compose.yml").display()));
    Ok(dir)
}

fn ct_ip(runner: &dyn CommandRunner, vmid: &str, log: JobLog<'_>) -> Result<String, String> {
    for _ in 0..20 {
        if let Ok(out) = run(runner, "pct", &["exec", vmid, "--", "hostname", "-I"], log) {
            if let Some(ip) = out.split_whitespace().find(|part| part.contains('.')) {
                return Ok(ip.to_string());
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
    Err(format!("container {vmid} did not get an IPv4 address"))
}

fn ensure_docker(runner: &dyn CommandRunner, vmid: &str, log: JobLog<'_>) -> Result<(), String> {
    if run(
        runner,
        "pct",
        &["exec", vmid, "--", "docker", "compose", "version"],
        log,
    )
    .is_ok()
    {
        return Ok(());
    }
    log("Installing Docker from distribution packages inside the container");
    run(
        runner,
        "pct",
        &[
            "exec",
            vmid,
            "--",
            "bash",
            "-lc",
            "export DEBIAN_FRONTEND=noninteractive; apt-get update && apt-get install -y docker.io docker-compose-v2 || apt-get install -y docker.io docker-compose-plugin; systemctl enable --now docker || service docker start",
        ],
        log,
    )?;
    run(
        runner,
        "pct",
        &["exec", vmid, "--", "docker", "compose", "version"],
        log,
    )?;
    Ok(())
}

fn vmid_path(manifest: &Manifest) -> PathBuf {
    store_dir().join(&manifest.id).join("vmid")
}

fn read_vmid(manifest: &Manifest) -> Result<String, String> {
    fs::read_to_string(vmid_path(manifest))
        .map(|text| text.trim().to_string())
        .map_err(|_| format!("no Proxmox VMID recorded for {}", manifest.id))
}

impl InstallDriver for ProxmoxLxcDriver {
    fn id(&self) -> &'static str {
        "proxmox_lxc"
    }

    fn install(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        let dir = write_project(manifest, inputs, log)?;
        let template = find_template(input(inputs, "template", ""))?;
        let vmid = next_vmid(self.runner.as_ref(), input(inputs, "vmid", ""), log)?;
        let hostname = hostname_for(manifest, inputs);
        let memory = input(inputs, "memory", "1024");
        let disk = input(inputs, "disk", "8");
        let storage = storage_name(self.runner.as_ref(), log);
        log(&format!(
            "Creating LXC {vmid} ({hostname}) from {template}, {memory} MB RAM, {disk} GB disk"
        ));
        run(
            self.runner.as_ref(),
            "pct",
            &[
                "create",
                &vmid,
                &template,
                "--hostname",
                &hostname,
                "--memory",
                memory,
                "--cores",
                "1",
                "--rootfs",
                &format!("{storage}:{disk}"),
                "--net0",
                "name=eth0,bridge=vmbr0,ip=dhcp",
                "--features",
                "nesting=1,keyctl=1",
                "--unprivileged",
                "1",
                "--onboot",
                "1",
            ],
            log,
        )?;
        fs::write(dir.join("vmid"), vmid.as_bytes()).map_err(|e| format!("write vmid: {e}"))?;
        run(self.runner.as_ref(), "pct", &["start", &vmid], log)?;
        thread::sleep(Duration::from_secs(3));
        ensure_docker(self.runner.as_ref(), &vmid, log)?;
        let guest_dir = format!("/opt/amud/store/{}", manifest.id);
        run(
            self.runner.as_ref(),
            "pct",
            &["exec", &vmid, "--", "mkdir", "-p", &guest_dir],
            log,
        )?;
        run(
            self.runner.as_ref(),
            "pct",
            &[
                "push",
                &vmid,
                &dir.join("compose.yml").display().to_string(),
                &format!("{guest_dir}/compose.yml"),
            ],
            log,
        )?;
        run(
            self.runner.as_ref(),
            "pct",
            &[
                "push",
                &vmid,
                &dir.join(".amud.env").display().to_string(),
                &format!("{guest_dir}/.amud.env"),
            ],
            log,
        )?;
        if manifest.community {
            pin_inside_ct(self.runner.as_ref(), &vmid, &guest_dir, &dir, log)?;
        }
        run(
            self.runner.as_ref(),
            "pct",
            &[
                "exec",
                &vmid,
                "--",
                "docker",
                "compose",
                "--env-file",
                ".amud.env",
                "-p",
                &format!("amud-{}", manifest.id),
                "-f",
                &format!("{guest_dir}/compose.yml"),
                "pull",
            ],
            log,
        )?;
        run(
            self.runner.as_ref(),
            "pct",
            &[
                "exec",
                &vmid,
                "--",
                "docker",
                "compose",
                "--env-file",
                ".amud.env",
                "-p",
                &format!("amud-{}", manifest.id),
                "-f",
                &format!("{guest_dir}/compose.yml"),
                "up",
                "-d",
            ],
            log,
        )?;
        let ip = ct_ip(self.runner.as_ref(), &vmid, log)?;
        log(&format!("Container address {ip}"));
        fs::write(dir.join("address"), ip.as_bytes()).ok();
        Ok(())
    }

    fn upgrade(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        let vmid = read_vmid(manifest)?;
        let dir = write_project(manifest, inputs, log)?;
        let guest_dir = format!("/opt/amud/store/{}", manifest.id);
        run(
            self.runner.as_ref(),
            "pct",
            &[
                "push",
                &vmid,
                &dir.join("compose.yml").display().to_string(),
                &format!("{guest_dir}/compose.yml"),
            ],
            log,
        )?;
        if manifest.community {
            pin_inside_ct(self.runner.as_ref(), &vmid, &guest_dir, &dir, log)?;
        }
        run(
            self.runner.as_ref(),
            "pct",
            &[
                "exec",
                &vmid,
                "--",
                "docker",
                "compose",
                "--env-file",
                ".amud.env",
                "-p",
                &format!("amud-{}", manifest.id),
                "-f",
                &format!("{guest_dir}/compose.yml"),
                "up",
                "-d",
            ],
            log,
        )?;
        Ok(())
    }

    fn status(&self, manifest: &Manifest, log: JobLog<'_>) -> Result<DriverStatus, String> {
        let vmid = match read_vmid(manifest) {
            Ok(vmid) => vmid,
            Err(err) => {
                return Ok(DriverStatus {
                    state: "missing".into(),
                    detail: err,
                })
            }
        };
        match run(self.runner.as_ref(), "pct", &["status", &vmid], log) {
            Ok(out) => {
                let address = fs::read_to_string(store_dir().join(&manifest.id).join("address"))
                    .unwrap_or_default();
                Ok(DriverStatus {
                    state: if out.contains("running") {
                        "running"
                    } else {
                        "stopped"
                    }
                    .into(),
                    detail: format!("{} {}", out.trim(), address.trim()),
                })
            }
            Err(err) => Ok(DriverStatus {
                state: "unknown".into(),
                detail: err,
            }),
        }
    }

    fn remove(
        &self,
        manifest: &Manifest,
        delete_volumes: bool,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        let Ok(vmid) = read_vmid(manifest) else {
            log("No Proxmox container recorded; nothing to remove");
            return Ok(());
        };
        let _ = run(self.runner.as_ref(), "pct", &["stop", &vmid], log);
        if delete_volumes {
            run(self.runner.as_ref(), "pct", &["destroy", &vmid], log)?;
        } else {
            log("Container stopped. Disk kept because volume deletion was not confirmed.");
        }
        Ok(())
    }
}

fn pin_inside_ct(
    runner: &dyn CommandRunner,
    vmid: &str,
    guest_dir: &str,
    host_dir: &Path,
    log: JobLog<'_>,
) -> Result<(), String> {
    struct CtRunner<'a> {
        inner: &'a dyn CommandRunner,
        vmid: &'a str,
    }
    impl CommandRunner for CtRunner<'_> {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _cwd: &Path,
            log: JobLog<'_>,
        ) -> Result<String, String> {
            let mut pct_args = vec![
                "exec".into(),
                self.vmid.to_string(),
                "--".into(),
                program.to_string(),
            ];
            pct_args.extend(args.iter().cloned());
            self.inner.run("pct", &pct_args, Path::new("."), log)
        }
    }
    let ct = CtRunner {
        inner: runner,
        vmid,
    };
    pin_community_images(&ct, host_dir, log)?;
    runner.run(
        "pct",
        &[
            "push".into(),
            vmid.to_string(),
            host_dir.join("compose.yml").display().to_string(),
            format!("{guest_dir}/compose.yml"),
        ],
        Path::new("."),
        log,
    )?;
    Ok(())
}
