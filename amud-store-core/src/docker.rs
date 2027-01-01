use crate::driver::{DriverStatus, InstallDriver, JobLog};
use crate::inputs::{secret_env_name, InputValues};
use crate::manifest::Manifest;
use crate::render::{redact_text, render_compose, substitute};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long one `docker` invocation may run before it is killed.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long the declared healthcheck may take to pass after `up`.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(90);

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

fn command_timeout() -> Duration {
    env::var("AMUD_STORE_CMD_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
        .unwrap_or(COMMAND_TIMEOUT)
}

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
        // Both pipes are read at the same time. Reading one to the end first
        // deadlocks once the other fills its buffer, and Compose writes its
        // progress to stderr.
        let (tx, rx) = mpsc::channel::<String>();
        for pipe in [
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let deadline = Instant::now() + command_timeout();
        let mut collected = String::new();
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => {
                    log(&line);
                    collected.push_str(&line);
                    collected.push('\n');
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!(
                            "{program} timed out after {}s and was stopped",
                            command_timeout().as_secs()
                        ));
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{program} timed out after {}s and was stopped",
                        command_timeout().as_secs()
                    ));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(format!("{program} wait failed: {e}")),
            }
        };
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

fn restrict(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

/// Writes `KEY="value"` with the characters Compose treats specially escaped.
fn env_line(key: &str, value: &str) -> String {
    let mut escaped = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '$' => escaped.push_str("$$"),
            other => escaped.push(other),
        }
    }
    format!("{key}=\"{escaped}\"\n")
}

pub struct DockerDriver {
    work_root: PathBuf,
    runner: Arc<dyn CommandRunner>,
    check_health: bool,
}

impl DockerDriver {
    pub fn from_env() -> Self {
        Self {
            work_root: store_dir(),
            runner: Arc::new(RealCommandRunner),
            check_health: true,
        }
    }

    pub fn with_runner(work_root: PathBuf, runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            work_root,
            runner,
            // Tests inject a runner and have no container to probe.
            check_health: false,
        }
    }

    fn app_dir(&self, manifest: &Manifest) -> PathBuf {
        self.work_root.join(&manifest.id)
    }

    fn compose_args(manifest: &Manifest, extra: &[&str]) -> Vec<String> {
        let mut args = vec![
            "compose".into(),
            "--env-file".into(),
            ".amud.env".into(),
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
        fs::create_dir_all(&self.work_root)
            .map_err(|e| format!("create {}: {e}", self.work_root.display()))?;
        restrict(&self.work_root, 0o700);
        let dir = self.app_dir(manifest);
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        restrict(&dir, 0o700);
        let rendered = render_compose(manifest, inputs)?;
        let path = dir.join("compose.yml");
        fs::write(&path, rendered.as_bytes()).map_err(|e| format!("write compose: {e}"))?;
        restrict(&path, 0o600);

        let mut env_body = String::new();
        for spec in &manifest.inputs {
            if spec.input_type == "password" {
                let value = inputs.get(&spec.id).map(String::as_str).unwrap_or("");
                env_body.push_str(&env_line(&secret_env_name(&spec.id), value));
            }
        }
        let env_path = dir.join(".amud.env");
        fs::write(&env_path, env_body.as_bytes()).map_err(|e| format!("write env: {e}"))?;
        restrict(&env_path, 0o600);
        log(&format!("Wrote {}", path.display()));
        Ok(dir)
    }

    fn wait_healthy(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        let url = substitute(&manifest.healthcheck.url, manifest, inputs);
        let expect = manifest.healthcheck.expect_status;
        let deadline = Instant::now() + HEALTH_TIMEOUT;
        log(&format!("Waiting for {url}"));
        let mut last = String::from("no response");
        while Instant::now() < deadline {
            match probe_http(&url) {
                Ok(status) if healthcheck_ok(status, expect) => {
                    log(&format!("Healthcheck passed ({status})"));
                    return Ok(());
                }
                Ok(status) => last = format!("HTTP {status}"),
                Err(err) => last = err,
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        Err(format!(
            "healthcheck did not pass within {}s ({last})",
            HEALTH_TIMEOUT.as_secs()
        ))
    }
}

fn healthcheck_ok(status: u16, expect: u16) -> bool {
    if expect == 0 {
        (200..400).contains(&status)
    } else {
        status == expect
    }
}

/// Pin every community image tag to the digest Docker just pulled.
pub fn pin_community_images(
    runner: &dyn CommandRunner,
    dir: &Path,
    log: JobLog<'_>,
) -> Result<Vec<String>, String> {
    let path = dir.join("compose.yml");
    let raw = fs::read_to_string(&path).map_err(|e| format!("read compose: {e}"))?;
    let mut pinned = raw.clone();
    let mut recorded = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("image:") else {
            continue;
        };
        let image = rest.trim().trim_matches('"').trim_matches('\'').to_string();
        if image.is_empty() || image.contains('@') {
            continue;
        }
        runner.run(
            "docker",
            &["pull".into(), image.clone()],
            dir,
            log,
        )?;
        let digest_ref = runner.run(
            "docker",
            &[
                "inspect".into(),
                "--format".into(),
                "{{index .RepoDigests 0}}".into(),
                image.clone(),
            ],
            dir,
            log,
        )?;
        let digest_ref = digest_ref.lines().next().unwrap_or("").trim().to_string();
        let Some((_, digest)) = digest_ref.split_once('@') else {
            return Err(format!("could not resolve a digest for {image}"));
        };
        if !digest.starts_with("sha256:") || digest.len() != 71 {
            return Err(format!("docker inspect returned a bad digest for {image}"));
        }
        let replacement = format!("{image}@{digest}");
        pinned = pinned.replace(&image, &replacement);
        recorded.push(replacement);
        log(&format!("Pinned {image} to {digest}"));
    }
    fs::write(&path, pinned.as_bytes()).map_err(|e| format!("write pinned compose: {e}"))?;
    fs::write(
        dir.join("pins.json"),
        serde_json::to_vec(&recorded).unwrap_or_else(|_| b"[]".to_vec()),
    )
    .map_err(|e| format!("write pins: {e}"))?;
    Ok(recorded)
}

/// Minimal HTTP GET for a healthcheck on the agent's own host. Only `http` is
/// accepted: catalog healthchecks point at a published local port.
fn probe_http(url: &str) -> Result<u16, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "healthcheck url must be http".to_string())?;
    let (hostport, path) = match rest.split_once('/') {
        Some((host, path)) => (host, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) => (
            host,
            port.parse::<u16>()
                .map_err(|_| "bad healthcheck port".to_string())?,
        ),
        None => (hostport, 80),
    };
    let addr = (host, port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or_else(|| "healthcheck host did not resolve".to_string())?;
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut buf = [0u8; 64];
    let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
    let head = String::from_utf8_lossy(&buf[..n]);
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| "healthcheck returned no status".to_string())?;
    Ok(status)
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
        let redact = |line: &str| redact_text(line, manifest, inputs);
        if manifest.community {
            pin_community_images(self.runner.as_ref(), &dir, log)?;
        }
        self.runner.run(
            "docker",
            &Self::compose_args(manifest, &["pull"]),
            &dir,
            &mut |line| log(&redact(line)),
        )?;
        let up = self.runner.run(
            "docker",
            &Self::compose_args(manifest, &["up", "-d"]),
            &dir,
            &mut |line| log(&redact(line)),
        );
        up?;
        if self.check_health {
            if let Err(err) = self.wait_healthy(manifest, inputs, log) {
                log("Healthcheck failed; stopping the containers and keeping volumes");
                let _ = self.runner.run(
                    "docker",
                    &Self::compose_args(manifest, &["down"]),
                    &dir,
                    &mut |line| log(&redact(line)),
                );
                return Err(err);
            }
        }
        Ok(())
    }

    fn upgrade(
        &self,
        manifest: &Manifest,
        inputs: &InputValues,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        let dir = self.write_compose(manifest, inputs, log)?;
        let redact = |line: &str| redact_text(line, manifest, inputs);
        if manifest.community {
            pin_community_images(self.runner.as_ref(), &dir, log)?;
        }
        self.runner.run(
            "docker",
            &Self::compose_args(manifest, &["pull"]),
            &dir,
            &mut |line| log(&redact(line)),
        )?;
        self.runner.run(
            "docker",
            &Self::compose_args(manifest, &["up", "-d"]),
            &dir,
            &mut |line| log(&redact(line)),
        )?;
        if self.check_health {
            // An upgrade that fails its healthcheck is left running so the
            // operator can read the container logs. The previous lockfile
            // entry is kept by the server.
            self.wait_healthy(manifest, inputs, log)?;
        }
        Ok(())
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

    fn remove(
        &self,
        manifest: &Manifest,
        delete_volumes: bool,
        log: JobLog<'_>,
    ) -> Result<(), String> {
        let dir = self.app_dir(manifest);
        if dir.join("compose.yml").is_file() {
            let extra: &[&str] = if delete_volumes {
                &["down", "-v"]
            } else {
                &["down"]
            };
            self.runner
                .run("docker", &Self::compose_args(manifest, extra), &dir, log)?;
        } else {
            log("No compose project found; nothing to remove");
        }
        Ok(())
    }
}
