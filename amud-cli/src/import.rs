use amud_import::{parse_homarr_export, parse_homepage_services_yaml, HomarrApp, ImportedApp};
use rusqlite::{params, Connection};
use std::fs;
use std::path::Path;

pub fn run(args: &[String]) -> Result<(), String> {
    let kind = args.first().map(String::as_str).unwrap_or("");
    match kind {
        "homepage" => import_homepage(args),
        "homarr" => import_homarr(args),
        _ => Err(
            "usage: amud-cli import homepage --services <file> [--widgets <file>] [--db <amud.db>]\n       amud-cli import homarr --file <export.json> [--db <amud.db>]"
                .into(),
        ),
    }
}

fn import_homepage(args: &[String]) -> Result<(), String> {
    let services_path =
        flag(args, "--services").ok_or("homepage import needs --services <file>")?;
    let services =
        fs::read_to_string(&services_path).map_err(|e| format!("{services_path}: {e}"))?;
    let apps = parse_homepage_services_yaml(&services)?;
    if let Some(widgets) = flag(args, "--widgets") {
        let yaml = fs::read_to_string(&widgets).map_err(|e| format!("{widgets}: {e}"))?;
        let preview = amud_import::import_preview_json(&services, Some(&yaml))?;
        if flag(args, "--db").is_none() {
            println!(
                "{}",
                serde_json::to_string_pretty(&preview).unwrap_or_default()
            );
            return Ok(());
        }
    }
    finish(args, apps.into_iter().map(from_homepage).collect())
}

fn import_homarr(args: &[String]) -> Result<(), String> {
    let path = flag(args, "--file").ok_or("homarr import needs --file <export.json>")?;
    let json = fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    let apps = parse_homarr_export(&json)?;
    finish(args, apps.into_iter().map(from_homarr).collect())
}

struct Row {
    name: String,
    url: String,
    icon: String,
    description: String,
    category: String,
    integration_type: String,
    api_key: String,
}

fn from_homepage(app: ImportedApp) -> Row {
    Row {
        name: app.name,
        url: app.url,
        icon: app.icon,
        description: app.description,
        category: app.category,
        integration_type: app.integration_type,
        api_key: app.api_key,
    }
}

fn from_homarr(app: HomarrApp) -> Row {
    Row {
        name: app.name,
        url: app.url,
        icon: app.icon,
        description: String::new(),
        category: app.category,
        integration_type: app.integration_type,
        api_key: app.api_key,
    }
}

fn finish(args: &[String], rows: Vec<Row>) -> Result<(), String> {
    let Some(db_path) = flag(args, "--db") else {
        for row in &rows {
            println!("{}\t{}\t{}", row.name, row.url, row.integration_type);
        }
        println!("{} app(s). Pass --db <amud.db> to write them.", rows.len());
        return Ok(());
    };
    if !Path::new(&db_path).exists() {
        return Err(format!("database not found: {db_path}"));
    }
    let db = Connection::open(&db_path).map_err(|e| e.to_string())?;
    let mut imported = 0usize;
    for row in rows {
        let exists: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM apps WHERE lower(name) = lower(?1) OR url = ?2",
                params![row.name, row.url],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if exists > 0 {
            continue;
        }
        let category = resolve_category(&db, &row.category);
        let sort_order: i64 = db
            .query_row(
                "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM apps",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        db.execute(
            "INSERT INTO apps (name, url, icon, description, category, node_tag, sort_order, guest_visible, embed_mode, integration_type, api_key) VALUES (?1, ?2, ?3, ?4, ?5, 'Local', ?6, 1, 'link', ?7, ?8)",
            params![
                row.name,
                row.url,
                row.icon,
                row.description,
                category,
                sort_order,
                row.integration_type,
                row.api_key,
            ],
        )
        .map_err(|e| e.to_string())?;
        imported += 1;
    }
    println!("imported {imported} app(s) into {db_path}");
    Ok(())
}

fn resolve_category(db: &Connection, category: &str) -> String {
    let name = category.trim();
    if !name.is_empty()
        && db
            .query_row(
                "SELECT 1 FROM categories WHERE name = ?1 LIMIT 1",
                params![name],
                |_| Ok(()),
            )
            .is_ok()
    {
        return name.to_string();
    }
    db.query_row(
        "SELECT name FROM categories ORDER BY sort_order ASC, name ASC LIMIT 1",
        [],
        |r| r.get(0),
    )
    .unwrap_or_else(|_| "General".to_string())
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}
