use crate::secrets::{decrypt_value, encrypt_value};
use amud_store_core::{catalog_dir, load_catalog, validate_inputs, Catalog, InputValues, Manifest};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Job logs are buffered here and flushed in batches. Appending every line
/// straight into SQLite rewrote the whole value under the database lock.
const LOG_CAP: usize = 256 * 1024;
const JOB_TIMEOUT_SECS: i64 = 20 * 60;

struct LogBuf {
    text: String,
    dirty: bool,
}

fn log_bufs() -> &'static Mutex<HashMap<String, LogBuf>> {
    static LOGS: OnceLock<Mutex<HashMap<String, LogBuf>>> = OnceLock::new();
    LOGS.get_or_init(|| Mutex::new(HashMap::new()))
}

static CATALOG: OnceLock<RwLock<Catalog>> = OnceLock::new();

pub(crate) fn ensure_store_schema(conn: &Connection) {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS store_catalog_cache (
            id TEXT PRIMARY KEY,
            version TEXT NOT NULL,
            manifest_json TEXT NOT NULL,
            loaded_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS store_installed (
            node_id TEXT NOT NULL,
            app_id TEXT NOT NULL,
            version TEXT NOT NULL,
            driver TEXT NOT NULL,
            inputs_json TEXT NOT NULL DEFAULT '{}',
            status TEXT NOT NULL DEFAULT 'unknown',
            adopted INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (node_id, app_id)
        );
        CREATE TABLE IF NOT EXISTS store_jobs (
            id TEXT PRIMARY KEY,
            node_id TEXT NOT NULL,
            app_id TEXT NOT NULL,
            action TEXT NOT NULL,
            state TEXT NOT NULL,
            log_text TEXT NOT NULL DEFAULT '',
            register_card INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            finished_at INTEGER,
            inputs_json TEXT NOT NULL DEFAULT '{}',
            driver TEXT NOT NULL DEFAULT 'docker',
            delete_volumes INTEGER NOT NULL DEFAULT 0,
            delete_card INTEGER NOT NULL DEFAULT 0
        );",
    )
    .expect("store schema");
    // Existing databases were created before these columns existed.
    for stmt in [
        "ALTER TABLE store_jobs ADD COLUMN inputs_json TEXT NOT NULL DEFAULT '{}'",
        "ALTER TABLE store_jobs ADD COLUMN driver TEXT NOT NULL DEFAULT 'docker'",
        "ALTER TABLE store_jobs ADD COLUMN delete_volumes INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE store_jobs ADD COLUMN delete_card INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE store_installed ADD COLUMN pinned_images TEXT NOT NULL DEFAULT '[]'",
    ] {
        let _ = conn.execute(stmt, []);
    }
}

pub(crate) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn reload_catalog(conn: &Connection) -> Result<Catalog, String> {
    let catalog = load_catalog(&catalog_dir())?;
    for err in &catalog.errors {
        eprintln!("AMUD Store: skipped manifest: {err}");
    }
    // `store_catalog_cache` was written and never read. The in-memory catalog
    // is the only copy the server uses.
    let _ = conn;
    let lock = CATALOG.get_or_init(|| RwLock::new(Catalog::default()));
    *lock.write().unwrap() = catalog.clone();
    Ok(catalog)
}

pub(crate) fn cached_catalog() -> Catalog {
    CATALOG
        .get()
        .map(|lock| lock.read().unwrap().clone())
        .unwrap_or_default()
}

pub(crate) fn catalog_or_load(conn: &Connection) -> Result<Catalog, String> {
    let cached = cached_catalog();
    if !cached.apps.is_empty() {
        return Ok(cached);
    }
    reload_catalog(conn)
}

pub(crate) fn encrypt_store_inputs(
    manifest: &Manifest,
    inputs: &InputValues,
) -> Result<String, String> {
    let mut stored = BTreeMap::new();
    for spec in &manifest.inputs {
        let mut value = inputs.get(&spec.id).cloned().unwrap_or_default();
        if spec.input_type == "password" && !value.is_empty() {
            value = encrypt_value(&value)
                .map_err(|_| "could not encrypt a Store secret".to_string())?;
        }
        stored.insert(spec.id.clone(), value);
    }
    serde_json::to_string(&stored).map_err(|e| e.to_string())
}

pub(crate) fn decrypt_store_inputs(manifest: &Manifest, raw: &str) -> InputValues {
    let parsed: BTreeMap<String, String> = serde_json::from_str(raw).unwrap_or_default();
    let mut out = InputValues::new();
    for spec in &manifest.inputs {
        let mut value = parsed.get(&spec.id).cloned().unwrap_or_default();
        if spec.input_type == "password" && !value.is_empty() {
            value = decrypt_value(&value).unwrap_or(value);
        }
        out.insert(spec.id.clone(), value);
    }
    out
}

pub(crate) fn manifest_json(manifest: &Manifest) -> Value {
    json!({
        "id": manifest.id,
        "name": manifest.name,
        "version": manifest.version,
        "category": manifest.category,
        "icon": manifest.icon,
        "description": manifest.description,
        "targets": manifest.targets,
        "inputs": manifest.inputs,
        "healthcheck": manifest.healthcheck,
        "integration": manifest.integration,
        "volumes": compose_volume_names(manifest),
    })
}

pub(crate) fn active_job_exists(conn: &Connection, node_id: &str, app_id: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM store_jobs WHERE node_id = ? AND app_id = ? AND state IN ('queued', 'running')",
        params![node_id, app_id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_job(
    conn: &Connection,
    id: &str,
    node_id: &str,
    app_id: &str,
    action: &str,
    register_card: bool,
    inputs_json: &str,
    driver: &str,
    delete_volumes: bool,
    delete_card: bool,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO store_jobs (id, node_id, app_id, action, state, log_text, register_card, created_at, inputs_json, driver, delete_volumes, delete_card)
         VALUES (?, ?, ?, ?, 'queued', '', ?, ?, ?, ?, ?, ?)",
        params![
            id,
            node_id,
            app_id,
            action,
            if register_card { 1 } else { 0 },
            now_secs(),
            inputs_json,
            driver,
            if delete_volumes { 1 } else { 0 },
            if delete_card { 1 } else { 0 }
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn job_belongs_to(conn: &Connection, id: &str, node_id: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM store_jobs WHERE id = ? AND node_id = ?",
        params![id, node_id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

pub(crate) fn append_job_log_for_node(
    state: &crate::models::AppState,
    node_id: &str,
    id: &str,
    line: &str,
) {
    {
        let db = state.db.lock().unwrap();
        if !job_belongs_to(&db, id, node_id) {
            return;
        }
    }
    let mut line = line.chars().take(2000).collect::<String>();
    line.push('\n');
    let mut bufs = log_bufs().lock().unwrap();
    let buf = bufs.entry(id.to_string()).or_insert_with(|| LogBuf {
        text: String::new(),
        dirty: false,
    });
    if buf.text.len() < LOG_CAP {
        let room = LOG_CAP - buf.text.len();
        if line.len() > room {
            buf.text.push_str(&line[..room]);
            buf.text.push_str("\n[log truncated]\n");
        } else {
            buf.text.push_str(&line);
        }
        buf.dirty = true;
    }
    let should_flush =
        buf.text.len() >= LOG_CAP || buf.text.matches('\n').count().is_multiple_of(20);
    drop(bufs);
    if should_flush {
        let db = state.db.lock().unwrap();
        flush_job_log(&db, id);
        let _ = db.execute(
            "UPDATE store_jobs SET state = 'running' WHERE id = ? AND state = 'queued'",
            params![id],
        );
    } else {
        let db = state.db.lock().unwrap();
        let _ = db.execute(
            "UPDATE store_jobs SET state = 'running' WHERE id = ? AND state = 'queued'",
            params![id],
        );
    }
}

fn flush_job_log(conn: &Connection, id: &str) {
    let text = {
        let mut bufs = log_bufs().lock().unwrap();
        let Some(buf) = bufs.get_mut(id) else {
            return;
        };
        if !buf.dirty {
            return;
        }
        buf.dirty = false;
        buf.text.clone()
    };
    let _ = conn.execute(
        "UPDATE store_jobs SET log_text = ? WHERE id = ?",
        params![text, id],
    );
}

pub(crate) fn job_log_text(conn: &Connection, id: &str) -> String {
    flush_job_log(conn, id);
    if let Some(buf) = log_bufs().lock().unwrap().get(id) {
        return buf.text.clone();
    }
    conn.query_row(
        "SELECT log_text FROM store_jobs WHERE id = ?",
        params![id],
        |r| r.get(0),
    )
    .unwrap_or_default()
}

pub(crate) fn finish_job_for_node_detail(
    state: &crate::models::AppState,
    node_id: &str,
    id: &str,
    success: bool,
    error: Option<&str>,
    driver_state: Option<&str>,
    detail: Option<&str>,
) {
    let db = state.db.lock().unwrap();
    if !job_belongs_to(&db, id, node_id) {
        return;
    }
    let address = state
        .nodes_meta
        .read()
        .unwrap()
        .get(node_id)
        .map(|node| node.address.clone())
        .unwrap_or_default();
    finish_job_with_address(&db, id, success, error, driver_state, &address, detail);
}

pub(crate) fn finish_job(
    conn: &Connection,
    id: &str,
    success: bool,
    error: Option<&str>,
    state: Option<&str>,
) {
    finish_job_with_address(conn, id, success, error, state, "", None);
}

fn finish_job_with_address(
    conn: &Connection,
    id: &str,
    success: bool,
    error: Option<&str>,
    state: Option<&str>,
    node_address: &str,
    detail: Option<&str>,
) {
    // The agent already streamed the error as a log line. Appending it again
    // duplicated the last line of every failed job.
    let _ = error;
    flush_job_log(conn, id);
    let current: String = conn
        .query_row(
            "SELECT state FROM store_jobs WHERE id = ?",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or_default();
    if current == "succeeded" || current == "failed" {
        return;
    }
    let job_state = if success { "succeeded" } else { "failed" };
    let _ = conn.execute(
        "UPDATE store_jobs SET state = ?, finished_at = ? WHERE id = ?",
        params![job_state, now_secs(), id],
    );
    log_bufs().lock().unwrap().remove(id);
    if !success {
        return;
    }
    let row: Result<(String, String, String, i64, String, String, i64), _> = conn.query_row(
        "SELECT node_id, app_id, action, register_card, inputs_json, driver, delete_card FROM store_jobs WHERE id = ?",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
    );
    let Ok((node_id, app_id, action, register_card, inputs_json, driver, delete_card)) = row else {
        return;
    };
    match action.as_str() {
        "install" | "upgrade" => {
            let Ok(catalog) = catalog_or_load(conn) else {
                return;
            };
            let Ok(manifest) = crate::store_recipes::resolve_manifest(&catalog, &app_id) else {
                return;
            };
            let inputs = decrypt_store_inputs(&manifest, &inputs_json);
            let status = state.unwrap_or("running");
            if let Err(err) =
                upsert_installed(conn, &node_id, &manifest, &driver, &inputs, status, false)
            {
                eprintln!("AMUD Store: could not record {app_id} on {node_id}: {err}");
                return;
            }
            if let Some(pins) = detail.filter(|text| text.trim().starts_with('[')) {
                let _ = conn.execute(
                    "UPDATE store_installed SET pinned_images = ? WHERE node_id = ? AND app_id = ?",
                    params![pins, node_id, app_id],
                );
            }
            if register_card == 1 {
                let address = detail
                    .and_then(|text| {
                        text.split_whitespace()
                            .find(|part| part.chars().filter(|c| *c == '.').count() == 3)
                    })
                    .unwrap_or(node_address);
                let _ = register_installed_app(conn, &node_id, &app_id, address);
            }
        }
        "remove" => {
            let _ = conn.execute(
                "DELETE FROM store_installed WHERE node_id = ? AND app_id = ?",
                params![node_id, app_id],
            );
            if delete_card == 1 {
                if let Ok(catalog) = catalog_or_load(conn) {
                    if let Ok(manifest) = crate::store_recipes::resolve_manifest(&catalog, &app_id)
                    {
                        let _ = conn.execute(
                            "DELETE FROM apps WHERE lower(name) = lower(?) AND node_tag = ?",
                            params![manifest.name, node_id],
                        );
                    }
                }
            }
        }
        "status" => {
            if let Some(status) = state {
                let _ = conn.execute(
                    "UPDATE store_installed SET status = ?, updated_at = ? WHERE node_id = ? AND app_id = ?",
                    params![status, now_secs(), node_id, app_id],
                );
            }
        }
        _ => {}
    }
}

pub(crate) fn fail_jobs_for_node(conn: &Connection, node_id: &str, reason: &str) {
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM store_jobs WHERE node_id = ? AND state IN ('queued', 'running')")
        .ok()
        .and_then(|mut stmt| {
            stmt.query_map(params![node_id], |r| r.get(0))
                .ok()
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    for id in ids {
        append_local_log(conn, &id, reason);
        finish_job(conn, &id, false, None, None);
    }
}

pub(crate) fn fail_interrupted_jobs(conn: &Connection) {
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM store_jobs WHERE state IN ('queued', 'running')")
        .ok()
        .and_then(|mut stmt| {
            stmt.query_map([], |r| r.get(0))
                .ok()
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    for id in ids {
        append_local_log(conn, &id, "Server restarted before the job finished");
        finish_job(conn, &id, false, None, None);
    }
}

pub(crate) fn fail_timed_out_jobs(conn: &Connection) {
    let cutoff = now_secs() - JOB_TIMEOUT_SECS;
    let ids: Vec<String> = conn
        .prepare(
            "SELECT id FROM store_jobs WHERE state IN ('queued', 'running') AND created_at < ?",
        )
        .ok()
        .and_then(|mut stmt| {
            stmt.query_map(params![cutoff], |r| r.get(0))
                .ok()
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    for id in ids {
        append_local_log(conn, &id, "Job timed out");
        finish_job(conn, &id, false, None, None);
    }
}

fn append_local_log(conn: &Connection, id: &str, line: &str) {
    let mut bufs = log_bufs().lock().unwrap();
    let buf = bufs.entry(id.to_string()).or_insert_with(|| {
        let existing: String = conn
            .query_row(
                "SELECT log_text FROM store_jobs WHERE id = ?",
                params![id],
                |r| r.get(0),
            )
            .unwrap_or_default();
        LogBuf {
            text: existing,
            dirty: false,
        }
    });
    if buf.text.len() < LOG_CAP {
        buf.text.push_str(line);
        buf.text.push('\n');
        buf.dirty = true;
    }
}

pub(crate) fn prune_finished_jobs(conn: &Connection) {
    let _ = conn.execute(
        "DELETE FROM store_jobs WHERE state IN ('succeeded', 'failed') AND id NOT IN (
            SELECT id FROM store_jobs WHERE state IN ('succeeded', 'failed') ORDER BY created_at DESC LIMIT 200
        )",
        [],
    );
}

pub(crate) fn start_job_watchdog(db: std::sync::Arc<std::sync::Mutex<Connection>>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(30));
        if let Ok(conn) = db.lock() {
            flush_dirty_logs(&conn);
            fail_timed_out_jobs(&conn);
        }
    });
}

fn flush_dirty_logs(conn: &Connection) {
    let ids: Vec<String> = log_bufs()
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, buf)| buf.dirty)
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        flush_job_log(conn, &id);
    }
}

pub(crate) fn upsert_installed(
    conn: &Connection,
    node_id: &str,
    manifest: &Manifest,
    driver: &str,
    inputs: &InputValues,
    status: &str,
    adopted: bool,
) -> Result<(), String> {
    let encrypted = encrypt_store_inputs(manifest, inputs)?;
    conn.execute(
        "INSERT INTO store_installed (node_id, app_id, version, driver, inputs_json, status, adopted, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(node_id, app_id) DO UPDATE SET
            version = excluded.version,
            driver = excluded.driver,
            inputs_json = excluded.inputs_json,
            status = excluded.status,
            adopted = excluded.adopted,
            updated_at = excluded.updated_at",
        params![
            node_id,
            manifest.id,
            manifest.version,
            driver,
            encrypted,
            status,
            if adopted { 1 } else { 0 },
            now_secs()
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn register_installed_app(
    conn: &Connection,
    node_id: &str,
    app_id: &str,
    node_address: &str,
) -> Result<i64, String> {
    let catalog = catalog_or_load(conn)?;
    let manifest = crate::store_recipes::resolve_manifest(&catalog, app_id)?;
    let inputs_json: String = conn
        .query_row(
            "SELECT inputs_json FROM store_installed WHERE node_id = ? AND app_id = ?",
            params![node_id, app_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| "{}".into());
    let inputs = decrypt_store_inputs(&manifest, &inputs_json);
    adopt_app(conn, node_id, &manifest, &inputs, None, None, node_address)
}

/// Card URLs in the catalog point at loopback, which is only correct when the
/// browser and the app share a machine. A remote node address replaces it.
pub(crate) fn rewrite_loopback_url(url: &str, address: &str) -> String {
    let address = address.trim();
    if address.is_empty() {
        return url.to_string();
    }
    for host in ["127.0.0.1", "localhost", "[::1]"] {
        if let Some(rest) = url
            .strip_prefix("http://")
            .and_then(|rest| rest.strip_prefix(host))
        {
            if rest.is_empty() || rest.starts_with(':') || rest.starts_with('/') {
                return format!("http://{address}{rest}");
            }
        }
        if let Some(rest) = url
            .strip_prefix("https://")
            .and_then(|rest| rest.strip_prefix(host))
        {
            if rest.is_empty() || rest.starts_with(':') || rest.starts_with('/') {
                return format!("https://{address}{rest}");
            }
        }
    }
    url.to_string()
}

pub(crate) fn compose_volume_names(manifest: &Manifest) -> Vec<String> {
    let Some(docker) = &manifest.docker else {
        return Vec::new();
    };
    let Ok(name) = std::path::Path::new(&docker.compose)
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(())
    else {
        return Vec::new();
    };
    let raw = if !manifest.compose_template.is_empty() {
        manifest.compose_template.clone()
    } else {
        match std::fs::read_to_string(manifest.root.join(name)) {
            Ok(raw) => raw,
            Err(_) => return Vec::new(),
        }
    };
    let mut names = Vec::new();
    let mut in_volumes = false;
    for line in raw.lines() {
        if line.starts_with("volumes:") {
            in_volumes = true;
            continue;
        }
        if in_volumes {
            if !line.starts_with(' ') && !line.starts_with('\t') && !line.trim().is_empty() {
                break;
            }
            let trimmed = line.trim();
            if let Some(vol) = trimmed.strip_suffix(':') {
                if !vol.is_empty() && !vol.contains(' ') {
                    names.push(vol.to_string());
                }
            }
        }
    }
    names
}

pub(crate) fn adopt_app(
    conn: &Connection,
    node_id: &str,
    manifest: &Manifest,
    inputs: &InputValues,
    url_override: Option<&str>,
    secret_override: Option<&str>,
    node_address: &str,
) -> Result<i64, String> {
    let raw_url = url_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| amud_store_core::render_integration_url(manifest, inputs));
    let url = rewrite_loopback_url(&crate::templates::normalize_url(&raw_url), node_address);
    if url.trim().is_empty() {
        return Err("url is required to adopt".into());
    }
    let secret = secret_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| amud_store_core::render_integration_secret(manifest, inputs));
    let encrypted = if secret.is_empty() {
        String::new()
    } else {
        encrypt_value(&secret).map_err(|_| "could not encrypt the adoption secret".to_string())?
    };
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM apps WHERE lower(name) = lower(?) AND node_tag = ?",
            params![manifest.name, node_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if exists == 0 {
        let category = crate::db::resolve_app_category(conn, &manifest.category);
        let sort_order = crate::db::next_app_sort_order(conn);
        conn.execute(
            "INSERT INTO apps (name, url, icon, description, category, node_tag, integration_type, api_key, sort_order, guest_visible, embed_mode) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 'link')",
            params![
                manifest.name,
                url,
                manifest.icon,
                manifest.description,
                category,
                node_id,
                manifest.integration.integration_type,
                encrypted,
                sort_order
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    upsert_installed(conn, node_id, manifest, "adopt", inputs, "adopted", true)?;
    let id: i64 = conn
        .query_row(
            "SELECT id FROM apps WHERE lower(name) = lower(?) AND node_tag = ? ORDER BY id DESC LIMIT 1",
            params![manifest.name, node_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok(id)
}

pub(crate) fn job_json(conn: &Connection, id: &str) -> Option<Value> {
    let log = job_log_text(conn, id);
    conn.query_row(
        "SELECT id, node_id, app_id, action, state, created_at, finished_at FROM store_jobs WHERE id = ?",
        params![id],
        |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "node_id": r.get::<_, String>(1)?,
                "app_id": r.get::<_, String>(2)?,
                "action": r.get::<_, String>(3)?,
                "state": r.get::<_, String>(4)?,
                "log_text": log,
                "created_at": r.get::<_, i64>(5)?,
                "finished_at": r.get::<_, Option<i64>>(6)?,
            }))
        },
    )
    .ok()
}

pub(crate) fn forget_adopted(conn: &Connection, node_id: &str, app_id: &str) -> Result<(), String> {
    let adopted: i64 = conn
        .query_row(
            "SELECT adopted FROM store_installed WHERE node_id = ? AND app_id = ?",
            params![node_id, app_id],
            |r| r.get(0),
        )
        .map_err(|_| "that app is not on the lockfile".to_string())?;
    if adopted != 1 {
        return Err("only an adopted app can be forgotten; remove an installed app instead".into());
    }
    conn.execute(
        "DELETE FROM store_installed WHERE node_id = ? AND app_id = ? AND adopted = 1",
        params![node_id, app_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn stored_inputs(
    conn: &Connection,
    node_id: &str,
    app_id: &str,
    manifest: &Manifest,
) -> Option<InputValues> {
    let raw: String = conn
        .query_row(
            "SELECT inputs_json FROM store_installed WHERE node_id = ? AND app_id = ?",
            params![node_id, app_id],
            |r| r.get(0),
        )
        .ok()?;
    Some(decrypt_store_inputs(manifest, &raw))
}

pub(crate) fn installed_exists(conn: &Connection, node_id: &str, app_id: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM store_installed WHERE node_id = ? AND app_id = ?",
        params![node_id, app_id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

pub(crate) fn installed_json(conn: &Connection) -> Value {
    let mut rows = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT node_id, app_id, version, driver, status, adopted, updated_at FROM store_installed ORDER BY app_id, node_id",
    ) {
        if let Ok(iter) = stmt.query_map([], |r| {
            Ok(json!({
                "node_id": r.get::<_, String>(0)?,
                "app_id": r.get::<_, String>(1)?,
                "version": r.get::<_, String>(2)?,
                "driver": r.get::<_, String>(3)?,
                "status": r.get::<_, String>(4)?,
                "adopted": r.get::<_, i64>(5)? == 1,
                "updated_at": r.get::<_, i64>(6)?,
            }))
        }) {
            for row in iter.flatten() {
                rows.push(row);
            }
        }
    }
    json!({ "installed": rows })
}

pub(crate) fn parse_inputs(value: Option<&Value>) -> InputValues {
    let mut inputs = InputValues::new();
    if let Some(Value::Object(map)) = value {
        for (k, v) in map {
            let rendered = match v {
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            inputs.insert(k.clone(), rendered);
        }
    }
    inputs
}

pub(crate) fn validated_inputs(
    manifest: &Manifest,
    provided: &InputValues,
) -> Result<InputValues, String> {
    validate_inputs(manifest, provided)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE apps (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                url TEXT NOT NULL,
                icon TEXT,
                description TEXT,
                category TEXT DEFAULT 'General',
                node_tag TEXT DEFAULT 'Local',
                integration_type TEXT DEFAULT '',
                api_key TEXT DEFAULT '',
                sort_order INTEGER DEFAULT 0,
                guest_visible INTEGER DEFAULT 1,
                embed_mode TEXT DEFAULT 'link'
            );
            CREATE TABLE categories (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT UNIQUE NOT NULL,
                color TEXT DEFAULT '#64748b',
                sort_order INTEGER DEFAULT 0
            );",
        )
        .unwrap();
        ensure_store_schema(&conn);
        conn
    }

    #[test]
    fn catalog_list_includes_local_packages_without_a_remote_directory() {
        let conn = test_db();
        let catalog = reload_catalog(&conn).expect("catalog");
        let payload = crate::store_directory::merged_catalog_json(
            &catalog,
            &crate::store_directory::DirectoryStatus::default(),
            &crate::store_recipes::RecipeStatus::default(),
            json!([]),
        );
        let apps = payload["apps"].as_array().unwrap();
        assert!(!apps.is_empty());
        assert!(apps.iter().all(|app| app["installable"] == true));
        assert!(payload.get("nodes").is_some());
        assert!(apps[0].get("targets").is_some());
    }

    #[test]
    fn adopt_creates_app_without_job() {
        let _ = crate::secrets::init_secrets_key("data/test-store-adopt.db");
        let conn = test_db();
        let catalog = reload_catalog(&conn).expect("catalog");
        let manifest = catalog.get("uptime-kuma").unwrap();
        let mut inputs = InputValues::new();
        inputs.insert("web_port".into(), "3001".into());
        inputs.insert("status_slug".into(), "homelab".into());
        let inputs = validate_inputs(manifest, &inputs).unwrap();
        let id = adopt_app(&conn, "Local", manifest, &inputs, None, None, "").unwrap();
        let guest: i64 = conn
            .query_row(
                "SELECT guest_visible FROM apps WHERE id = ?",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(guest, 0);
        assert!(id > 0);
        let jobs: i64 = conn
            .query_row("SELECT COUNT(*) FROM store_jobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(jobs, 0);
        let apps: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM apps WHERE integration_type = 'uptime_kuma'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(apps, 1);
        let installed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM store_installed WHERE adopted = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(installed, 1);
    }

    #[test]
    fn non_admin_store_access_is_forbidden() {
        let sessions = std::sync::RwLock::new(std::collections::HashMap::new());
        let headers = axum::http::HeaderMap::new();
        match crate::auth::require_admin_session(&headers, &sessions) {
            Ok(_) => panic!("expected forbidden"),
            Err(err) => assert_eq!(err.status(), axum::http::StatusCode::FORBIDDEN),
        }
    }
}
