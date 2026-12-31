use crate::secrets::{decrypt_value, encrypt_value};
use amud_store_core::{catalog_dir, load_catalog, validate_inputs, Catalog, InputValues, Manifest};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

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
            finished_at INTEGER
        );",
    )
    .expect("store schema");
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
    let loaded_at = now_secs();
    for app in &catalog.apps {
        let json = serde_json::to_string(app).unwrap_or_else(|_| "{}".into());
        let _ = conn.execute(
            "INSERT OR REPLACE INTO store_catalog_cache (id, version, manifest_json, loaded_at) VALUES (?, ?, ?, ?)",
            params![app.id, app.version, json, loaded_at],
        );
    }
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

pub(crate) fn encrypt_store_inputs(manifest: &Manifest, inputs: &InputValues) -> String {
    let mut stored = BTreeMap::new();
    for spec in &manifest.inputs {
        let mut value = inputs.get(&spec.id).cloned().unwrap_or_default();
        if spec.input_type == "password" && !value.is_empty() {
            value = encrypt_value(&value).unwrap_or(value);
        }
        stored.insert(spec.id.clone(), value);
    }
    serde_json::to_string(&stored).unwrap_or_else(|_| "{}".into())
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

pub(crate) fn catalog_list_json(catalog: &Catalog, nodes: Value) -> Value {
    let apps: Vec<Value> = catalog
        .apps
        .iter()
        .map(|app| {
            json!({
                "id": app.id,
                "name": app.name,
                "version": app.version,
                "category": app.category,
                "icon": app.icon,
                "description": app.description,
                "targets": app.targets,
            })
        })
        .collect();
    json!({ "apps": apps, "nodes": nodes })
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
    })
}

pub(crate) fn insert_job(
    conn: &Connection,
    id: &str,
    node_id: &str,
    app_id: &str,
    action: &str,
    register_card: bool,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO store_jobs (id, node_id, app_id, action, state, log_text, register_card, created_at) VALUES (?, ?, ?, ?, 'queued', '', ?, ?)",
        params![id, node_id, app_id, action, if register_card { 1 } else { 0 }, now_secs()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn append_job_log(conn: &Connection, id: &str, line: &str) {
    let _ = conn.execute(
        "UPDATE store_jobs SET log_text = log_text || ? || char(10), state = CASE WHEN state = 'queued' THEN 'running' ELSE state END WHERE id = ?",
        params![line, id],
    );
}

pub(crate) fn finish_job(
    conn: &Connection,
    id: &str,
    success: bool,
    error: Option<&str>,
    state: Option<&str>,
) {
    if let Some(err) = error {
        append_job_log(conn, id, err);
    }
    let job_state = if success { "succeeded" } else { "failed" };
    let _ = conn.execute(
        "UPDATE store_jobs SET state = ?, finished_at = ? WHERE id = ?",
        params![job_state, now_secs(), id],
    );
    if !success {
        return;
    }
    let row: Result<(String, String, String, i64), _> = conn.query_row(
        "SELECT node_id, app_id, action, register_card FROM store_jobs WHERE id = ?",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    );
    let Ok((node_id, app_id, action, register_card)) = row else {
        return;
    };
    match action.as_str() {
        "install" | "upgrade" => {
            let status = state.unwrap_or("running");
            let _ = conn.execute(
                "UPDATE store_installed SET status = ?, updated_at = ? WHERE node_id = ? AND app_id = ?",
                params![status, now_secs(), node_id, app_id],
            );
            if register_card == 1 {
                let _ = register_installed_app(conn, &node_id, &app_id);
            }
        }
        "remove" => {
            let _ = conn.execute(
                "DELETE FROM store_installed WHERE node_id = ? AND app_id = ?",
                params![node_id, app_id],
            );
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

pub(crate) fn upsert_installed(
    conn: &Connection,
    node_id: &str,
    manifest: &Manifest,
    driver: &str,
    inputs: &InputValues,
    status: &str,
    adopted: bool,
) {
    let encrypted = encrypt_store_inputs(manifest, inputs);
    let _ = conn.execute(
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
    );
}

pub(crate) fn register_installed_app(
    conn: &Connection,
    node_id: &str,
    app_id: &str,
) -> Result<i64, String> {
    let catalog = catalog_or_load(conn)?;
    let manifest = catalog
        .get(app_id)
        .ok_or_else(|| format!("unknown app {app_id}"))?;
    let inputs_json: String = conn
        .query_row(
            "SELECT inputs_json FROM store_installed WHERE node_id = ? AND app_id = ?",
            params![node_id, app_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| "{}".into());
    let inputs = decrypt_store_inputs(manifest, &inputs_json);
    adopt_app(conn, node_id, manifest, &inputs, None, None)
}

pub(crate) fn adopt_app(
    conn: &Connection,
    node_id: &str,
    manifest: &Manifest,
    inputs: &InputValues,
    url_override: Option<&str>,
    secret_override: Option<&str>,
) -> Result<i64, String> {
    let url = url_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| amud_store_core::render_integration_url(manifest, inputs));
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
        encrypt_value(&secret).unwrap_or(secret)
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
            "INSERT INTO apps (name, url, icon, description, category, node_tag, integration_type, api_key, sort_order, guest_visible, embed_mode) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 'link')",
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
    upsert_installed(conn, node_id, manifest, "adopt", inputs, "adopted", true);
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
    conn.query_row(
        "SELECT id, node_id, app_id, action, state, log_text, created_at, finished_at FROM store_jobs WHERE id = ?",
        params![id],
        |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "node_id": r.get::<_, String>(1)?,
                "app_id": r.get::<_, String>(2)?,
                "action": r.get::<_, String>(3)?,
                "state": r.get::<_, String>(4)?,
                "log_text": r.get::<_, String>(5)?,
                "created_at": r.get::<_, i64>(6)?,
                "finished_at": r.get::<_, Option<i64>>(7)?,
            }))
        },
    )
    .ok()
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
    fn catalog_list_shape_includes_starter_apps() {
        let conn = test_db();
        let catalog = reload_catalog(&conn).expect("catalog");
        let payload = catalog_list_json(&catalog, json!([]));
        let apps = payload["apps"].as_array().unwrap();
        assert!(apps.iter().any(|a| a["id"] == "pihole"));
        assert!(apps.iter().any(|a| a["id"] == "adguard-home"));
        assert!(apps.iter().any(|a| a["id"] == "uptime-kuma"));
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
        let id = adopt_app(&conn, "Local", manifest, &inputs, None, None).unwrap();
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
