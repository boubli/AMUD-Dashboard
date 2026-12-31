use crate::driver::{DriverStatus, InstallDriver, JobLog};
use crate::inputs::InputValues;
use crate::manifest::Manifest;
use crate::render::{redact_text, render_compose};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        log: JobLog<'_>,
    ) -> Result<String, String>;
}

pub struct RealCommandRunner;

impl CommandRunner for RealCommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        log: JobLog<'_>,
    ) -> Result<String, String> {
        log(&format!("$ {program} {}", args.join(" ")));
        let mut child = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to start {program}: {e}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mut collected = String::new();
        if let Some(out) = stdout {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                log(&line);
                collected.push_str(&line);
                collected.push('\n');
            }
        }
        if let Some(err) = stderr {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                log(&line);
                collected.push_str(&line);
                collected.push('\n');
            }
        }
        let status = child
            .wait()
            .map_err(|e| format!("{program} wait failed: {e}"))?;
        if status.success() {
            Ok(collected)
        } else {
            Err(format!("{program} exited with {status}"))
        }
    }
}

/// Default work directory on Linux hosts. It is absolute on purpose: a service
/// started by systemd has `/` as its working directory unless told otherwise.
#[cfg(unix)]
pub const DEFAULT_STORE_DIR: &str = "/var/lib/amud/store";

/// Where rendered Compose projects are kept: `AMUD_STORE_DIR`, or the default.
pub fn store_dir() -> PathBuf {
    if let Some(dir) = env::var("AMUD_STORE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
    {
        return PathBuf::from(dir);
    }
    #[cfg(unix)]
    {
        PathBuf::from(DEFAULT_STORE_DIR)
    }
    #[cfg(not(unix))]
    {
        let relative = PathBuf::from("data").join("store");
        env::current_dir()
            .map(|cwd| cwd.join(&relative))
            .unwrap_or(relative)
    }
}

pub struct DockerDriver {
    work_root: PathBuf,
    runner: Arc<dyn CommandRunner>,
}

impl DockerDriver {
    pub fn from_env() -> Self {
        Self {
            work_root: store_dir(),
            runner: Arc::new(RealCommandRunner),
        }
    }

    pub fn with_runner(work_root: PathBuf, runner: Arc<dyn CommandRunner>) -> Self {
        Self { work_root, runner }
    }

    fn app_dir(&self, manifest: &Manifest) -> PathBuf {
        self.work_root.join(&manifest.id)
    }

    fn compose_args(manifest: &Manifest, extra: &[&str]) -> Vec<String> {
        let mut args = vec![
            "compose".into(),
            "-p".into(),
            format!("amud-{}", manifest.id),
            "-f".into(),
            "compose.yml".into(),
        ];
        args.extend(extra.iter().map(|s| (*s).to_string()));
        args
    }

    fn write_compose(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<PathBuf, String> {
        let dir = self.app_dir(manifest);
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        let rendered = render_compose(manifest, inputs)?;
        let path = dir.join("compose.yml");
        fs::write(&path, rendered.as_bytes()).map_err(|e| format!("write compose: {e}"))?;
        log(&format!("Wrote {}", path.display()));
        Ok(dir)
    }
}

impl InstallDriver for DockerDriver {
    fn id(&self) -> &'static str {
        "docker"
    }

    fn install(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        let dir = self.write_compose(manifest, inputs, log)?;
        self.runner.run(
            "docker",
            &Self::compose_args(manifest, &["pull"]),
            &dir,
            &mut |line| log(&redact_text(line, manifest, inputs)),
        )?;
        self.runner.run(
            "docker",
            &Self::compose_args(manifest, &["up", "-d"]),
            &dir,
            &mut |line| log(&redact_text(line, manifest, inputs)),
        )?;
        Ok(())
    }

    fn upgrade(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        self.install(manifest, inputs, log)
    }

    fn status(&self, manifest: &Manifest, log: JobLog<'_>) -> Result<DriverStatus, String> {
        let dir = self.app_dir(manifest);
        if !dir.join("compose.yml").is_file() {
            return Ok(DriverStatus {
                state: "missing".into(),
                detail: "compose file not found".into(),
            });
        }
        match self.runner.run(
            "docker",
            &Self::compose_args(manifest, &["ps", "--format", "json"]),
            &dir,
            log,
        ) {
            Ok(out) => {
                let running = out.contains("running") || out.contains("\"State\":\"running\"");
                Ok(DriverStatus {
                    state: if running { "running" } else { "stopped" }.into(),
                    detail: out.trim().chars().take(400).collect(),
                })
            }
            Err(err) => Ok(DriverStatus {
                state: "unknown".into(),
                detail: err,
            }),
        }
    }

    fn remove(&self, manifest: &Manifest, log: JobLog<'_>) -> Result<(), String> {
        let dir = self.app_dir(manifest);
        if dir.join("compose.yml").is_file() {
            self.runner.run(
                "docker",
                &Self::compose_args(manifest, &["down", "-v"]),
                &dir,
                log,
            )?;
        } else {
            log("No compose project found; nothing to remove");
        }
        Ok(())
    }
}
