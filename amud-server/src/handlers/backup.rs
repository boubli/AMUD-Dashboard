use super::imports::*;
use axum::body::Body;
use rusqlite::Connection;
use std::sync::Mutex;
use tokio_util::io::ReaderStream;

fn count_table(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap_or(0)
}

async fn spool_backup_field(
    mut field: axum::extract::multipart::Field<'_>,
) -> Result<std::path::PathBuf, &'static str> {
    let path = std::env::temp_dir().join(format!(
        "amud-backup-{}-{}.db",
        std::process::id(),
        crate::store::now_secs()
    ));
    let mut file = tokio::fs::File::create(&path)
        .await
        .map_err(|_| "Failed to read upload")?;
    let mut total = 0usize;
    while let Some(chunk) = field.chunk().await.map_err(|_| "Failed to read upload")? {
        total = total.saturating_add(chunk.len());
        if total > 50 * 1024 * 1024 {
            let _ = tokio::fs::remove_file(&path).await;
            return Err("Backup is larger than 50 MiB");
        }
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
            .await
            .map_err(|_| "Failed to read upload")?;
    }
    Ok(path)
}

fn inspect_backup_path(path: &std::path::Path) -> Result<serde_json::Value, &'static str> {
    let mut header = [0u8; 16];
    let mut file = std::fs::File::open(path).map_err(|_| "Failed to read upload")?;
    use std::io::Read;
    if file.read_exact(&mut header).is_err() || &header != b"SQLite format 3\0" {
        return Err("Invalid SQLite database file");
    }
    let conn = Connection::open(path).map_err(|_| "Invalid or corrupt database")?;
    let stats = serde_json::json!({
        "valid": true,
        "apps": count_table(&conn, "SELECT COUNT(*) FROM apps"),
        "users": count_table(&conn, "SELECT COUNT(*) FROM users"),
        "webhooks": count_table(&conn, "SELECT COUNT(*) FROM webhooks"),
        "categories": count_table(&conn, "SELECT COUNT(*) FROM categories"),
        "rss_feeds": count_table(&conn, "SELECT COUNT(*) FROM apps WHERE integration_type = 'rss'"),
    });
    Ok(stats)
}

fn db_path() -> String {
    std::env::var("DB_PATH").unwrap_or_else(|_| "data/amud.db".to_string())
}

fn remove_wal_sidecars(db_path: &str) {
    let _ = std::fs::remove_file(format!("{db_path}-wal"));
    let _ = std::fs::remove_file(format!("{db_path}-shm"));
}

async fn wal_checkpoint(db: Arc<Mutex<Connection>>) {
    with_db(db, |conn| {
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    })
    .await;
}

pub async fn list_audit_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(resp) = require_admin_session(&headers, &state.sessions) {
        return *resp;
    }

    let scope = AuditScope::parse(query.get("scope").map(|s| s.as_str()).unwrap_or("all"));
    let limit = query
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(30)
        .clamp(1, 200);
    let offset = query
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    let result = with_db(state.db.clone(), move |db| {
        list_audit_page(db, limit, offset, scope)
    })
    .await;
    match result {
        Ok((entries, total)) => Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "entries": entries,
                    "total": total,
                    "limit": limit,
                    "offset": offset,
                    "scope": match scope {
                        AuditScope::Ops => "ops",
                        AuditScope::Updates => "updates",
                        AuditScope::All => "all",
                    },
                })
                .to_string(),
            ))
            .unwrap(),
        Err(message) => Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({ "error": message }).to_string(),
            ))
            .unwrap(),
    }
}

pub async fn clear_audit_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(resp) = require_admin_session(&headers, &state.sessions) {
        return *resp;
    }
    if !validate_csrf(&headers, &state.sessions, Some(&form)) {
        return csrf_forbidden_response();
    }

    let scope = AuditScope::parse(form.get("scope").map(|s| s.as_str()).unwrap_or("all"));
    let admin_user = get_session(&headers, &state.sessions)
        .map(|s| s.username)
        .unwrap_or_else(|| "admin".to_string());
    let headers_clone = headers.clone();
    let scope_label = match scope {
        AuditScope::Ops => "ops",
        AuditScope::Updates => "updates",
        AuditScope::All => "all",
    };

    let result = with_db(state.db.clone(), move |db| {
        let deleted = clear_audit(db, scope)?;
        record_audit_blocking(
            db,
            &headers_clone,
            &admin_user,
            "audit_clear",
            scope_label,
            &format!("deleted {deleted} rows"),
        );
        Ok::<i64, String>(deleted)
    })
    .await;

    match result {
        Ok(deleted) => Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({ "ok": true, "deleted": deleted }).to_string(),
            ))
            .unwrap(),
        Err(message) => Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({ "error": message }).to_string(),
            ))
            .unwrap(),
    }
}

pub async fn export_audit_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(resp) = require_admin_session(&headers, &state.sessions) {
        return *resp;
    }

    let scope = AuditScope::parse(query.get("scope").map(|s| s.as_str()).unwrap_or("all"));
    let result = with_db(state.db.clone(), move |db| {
        list_audit_page(db, 10_000, 0, scope)
    })
    .await;

    match result {
        Ok((entries, _)) => {
            let csv = audit_entries_to_csv(&entries);
            let filename = match scope {
                AuditScope::Ops => "amud-audit-ops.csv",
                AuditScope::Updates => "amud-audit-updates.csv",
                AuditScope::All => "amud-audit.csv",
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
                .header(
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{filename}\""),
                )
                .body(Body::from(csv))
                .unwrap()
        }
        Err(message) => Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({ "error": message }).to_string(),
            ))
            .unwrap(),
    }
}

pub async fn export_backup_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(resp) = require_admin_session(&headers, &state.sessions) {
        return *resp;
    }
    if !validate_csrf(&headers, &state.sessions, Some(&form)) {
        return csrf_forbidden_response();
    }
    let admin_user = get_session(&headers, &state.sessions)
        .map(|s| s.username)
        .unwrap_or_else(|| "admin".to_string());
    let headers = headers.clone();
    with_db(state.db.clone(), move |db| {
        record_audit_blocking(
            db,
            &headers,
            &admin_user,
            "backup_export",
            "amud.db",
            "database download",
        );
        let now = chrono::Utc::now().to_rfc3339();
        db.execute(
            "INSERT INTO settings (key, value) VALUES ('last_backup_export_at', ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![now],
        )
        .ok();
    })
    .await;
    wal_checkpoint(state.db.clone()).await;
    let path = db_path();
    let file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .body(Body::from("backup unavailable"))
                .unwrap();
        }
    };
    let stream = ReaderStream::new(file);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"amud.db\"",
        )
        .body(Body::from_stream(stream))
        .unwrap()
}

pub async fn validate_backup_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    if let Err(resp) = require_admin_session(&headers, &state.sessions) {
        return (*resp).into_response();
    }

    let mut db_path_upload = None;
    let mut csrf = String::new();
    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        if name == "csrf_token" {
            if let Ok(text) = field.text().await {
                csrf = text;
            }
        } else if name == "db_file" {
            match spool_backup_field(field).await {
                Ok(path) => db_path_upload = Some(path),
                Err(message) => {
                    return api_json(
                        StatusCode::BAD_REQUEST,
                        serde_json::json!({"valid": false, "error": message}),
                    )
                    .into_response();
                }
            }
        }
    }

    let mut form_map = HashMap::new();
    form_map.insert("csrf_token".to_string(), csrf);
    if !validate_csrf(&headers, &state.sessions, Some(&Form(form_map))) {
        if let Some(path) = db_path_upload {
            let _ = std::fs::remove_file(path);
        }
        return csrf_forbidden_response().into_response();
    }

    let Some(upload) = db_path_upload else {
        return api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "No database file uploaded"}),
        )
        .into_response();
    };

    let result = inspect_backup_path(&upload);
    let _ = std::fs::remove_file(&upload);
    match result {
        Ok(stats) => api_json(StatusCode::OK, stats).into_response(),
        Err(message) => api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"valid": false, "error": message}),
        )
        .into_response(),
    }
}

pub async fn import_backup_handler(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    if let Err(resp) = require_admin_session(&headers, &state.sessions) {
        return (*resp).into_response();
    }

    let mut db_path_upload = None;
    let mut csrf = String::new();
    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        if name == "csrf_token" {
            if let Ok(text) = field.text().await {
                csrf = text;
            }
        } else if name == "db_file" {
            match spool_backup_field(field).await {
                Ok(path) => db_path_upload = Some(path),
                Err(message) => {
                    return api_json(
                        StatusCode::BAD_REQUEST,
                        serde_json::json!({"error": message}),
                    )
                    .into_response();
                }
            }
        }
    }

    let mut form_map = HashMap::new();
    form_map.insert("csrf_token".to_string(), csrf);
    if !validate_csrf(&headers, &state.sessions, Some(&Form(form_map))) {
        if let Some(path) = db_path_upload {
            let _ = std::fs::remove_file(path);
        }
        return csrf_forbidden_response().into_response();
    }

    let Some(upload) = db_path_upload else {
        return api_json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "No database file uploaded"}),
        )
        .into_response();
    };

    let stats = match inspect_backup_path(&upload) {
        Ok(s) => s,
        Err(message) => {
            let _ = std::fs::remove_file(&upload);
            return api_json(
                StatusCode::BAD_REQUEST,
                serde_json::json!({"error": message}),
            )
            .into_response();
        }
    };

    let admin_user = get_session(&headers, &state.sessions)
        .map(|s| s.username)
        .unwrap_or_else(|| "admin".to_string());
    let headers = headers.clone();
    let audit_details = format!(
        "apps={}, users={}, webhooks={}",
        stats.get("apps").and_then(|v| v.as_i64()).unwrap_or(0),
        stats.get("users").and_then(|v| v.as_i64()).unwrap_or(0),
        stats.get("webhooks").and_then(|v| v.as_i64()).unwrap_or(0),
    );

    let path = db_path();
    let backup_path = format!("{}.bak", path);

    with_db(state.db.clone(), move |db| {
        record_audit_blocking(
            db,
            &headers,
            &admin_user,
            "backup_import",
            "amud.db",
            &audit_details,
        );
    })
    .await;

    wal_checkpoint(state.db.clone()).await;

    if std::path::Path::new(&path).exists() {
        let _ = std::fs::copy(&path, &backup_path);
    }

    if std::fs::copy(&upload, &path).is_err() {
        let _ = std::fs::remove_file(&upload);
        return api_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({"error": "Failed to write database file"}),
        )
        .into_response();
    }
    let _ = std::fs::remove_file(&upload);

    remove_wal_sidecars(&path);

    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        std::process::exit(0);
    });

    api_json(
        StatusCode::OK,
        serde_json::json!({
            "ok": true,
            "message": "Database restored. AMUD is restarting…"
        }),
    )
    .into_response()
}
