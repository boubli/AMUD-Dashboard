//! Live browse catalog of free and open-source self-hosted apps.
//!
//! The Store page does not ship a fixed app list. It downloads the public
//! awesome-selfhosted dataset, keeps only entries with a source repository and
//! a free license, and caches that directory on disk. Installing still requires
//! a pinned local manifest; the directory is what the admin browses.

use amud_store_core::{Catalog, Manifest};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_DIRECTORY_URL: &str =
    "https://codeload.github.com/awesome-selfhosted/awesome-selfhosted-data/tar.gz/refs/heads/master";
const CACHE_MAX_AGE_SECS: u64 = 24 * 60 * 60;
const DOWNLOAD_CAP: usize = 40 * 1024 * 1024;
const EXTRACT_CAP: usize = 24 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectoryApp {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub website: String,
    pub source: String,
    pub icon: String,
    pub licenses: Vec<String>,
    pub platforms: Vec<String>,
    pub tags: Vec<String>,
    pub docker: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Directory {
    pub fetched_at: u64,
    pub source: String,
    pub apps: Vec<DirectoryApp>,
}

#[derive(Clone, Debug, Default)]
pub struct DirectoryStatus {
    pub directory: Directory,
    pub error: Option<String>,
    pub stale: bool,
}

fn cache_lock() -> &'static RwLock<DirectoryStatus> {
    static CACHE: OnceLock<RwLock<DirectoryStatus>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(DirectoryStatus::default()))
}

fn refresh_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn directory_disabled() -> bool {
    matches!(
        std::env::var("AMUD_STORE_DIRECTORY")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "0" | "off" | "false" | "no"
    )
}

fn directory_url() -> Result<String, String> {
    let raw = std::env::var("AMUD_STORE_DIRECTORY_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_DIRECTORY_URL.to_string());
    let url = raw.trim().to_string();
    if url.starts_with("https://")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost")
    {
        Ok(url)
    } else {
        Err("Store directory URL must be https".into())
    }
}

fn cache_path() -> PathBuf {
    let db = std::env::var("DB_PATH").unwrap_or_else(|_| "data/amud.db".to_string());
    Path::new(&db)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("data"))
        .join("store-directory.json")
}

fn fold_id(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn read_disk_cache() -> Option<Directory> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_disk_cache(directory: &Directory) {
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(directory) {
        let _ = std::fs::write(path, text);
    }
}

fn cached_status() -> DirectoryStatus {
    cache_lock().read().unwrap().clone()
}

fn store_status(status: DirectoryStatus) {
    *cache_lock().write().unwrap() = status;
}

fn fresh_enough(directory: &Directory) -> bool {
    directory.fetched_at > 0
        && now_secs().saturating_sub(directory.fetched_at) < CACHE_MAX_AGE_SECS
        && !directory.apps.is_empty()
}

/// Returns the browse directory, refreshing it when the cache is missing or old.
pub async fn directory_snapshot(force: bool) -> DirectoryStatus {
    if directory_disabled() {
        return DirectoryStatus {
            directory: Directory::default(),
            error: Some("Open-source directory is turned off".into()),
            stale: false,
        };
    }

    let memory = cached_status();
    if !force && fresh_enough(&memory.directory) {
        return memory;
    }

    let _guard = refresh_lock().lock().await;
    let memory = cached_status();
    if !force && fresh_enough(&memory.directory) {
        return memory;
    }

    if !force {
        if let Some(disk) = read_disk_cache() {
            if fresh_enough(&disk) {
                let status = DirectoryStatus {
                    directory: disk,
                    error: None,
                    stale: false,
                };
                store_status(status.clone());
                return status;
            }
        }
    }

    match fetch_directory().await {
        Ok(directory) => {
            write_disk_cache(&directory);
            let status = DirectoryStatus {
                directory,
                error: None,
                stale: false,
            };
            store_status(status.clone());
            status
        }
        Err(err) => {
            eprintln!("AMUD Store directory refresh failed: {err}");
            let mut fallback = cached_status();
            if fallback.directory.apps.is_empty() {
                if let Some(disk) = read_disk_cache() {
                    fallback.directory = disk;
                }
            }
            fallback.error = Some(err);
            fallback.stale = !fallback.directory.apps.is_empty();
            store_status(fallback.clone());
            fallback
        }
    }
}

async fn fetch_directory() -> Result<Directory, String> {
    let url = directory_url()?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::limited(4))
        .user_agent("AMUD-Dashboard")
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("directory download failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "directory download failed: HTTP {}",
            response.status()
        ));
    }
    let bytes = crate::http_client::read_body_capped(response, DOWNLOAD_CAP).await?;
    let files = tokio::task::spawn_blocking(move || extract_directory_files(&bytes))
        .await
        .map_err(|e| e.to_string())??;
    let directory = parse_directory_files(&files, &url)?;
    if directory.apps.is_empty() {
        return Err("directory contained no free open-source apps".into());
    }
    Ok(directory)
}

fn extract_directory_files(gz: &[u8]) -> Result<HashMap<String, String>, String> {
    let mut decoder = GzDecoder::new(gz);
    let mut tar = Vec::new();
    decoder
        .by_ref()
        .take((EXTRACT_CAP + 1) as u64)
        .read_to_end(&mut tar)
        .map_err(|e| format!("directory archive is not valid gzip: {e}"))?;
    if tar.len() > EXTRACT_CAP {
        return Err("directory archive is too large".into());
    }
    read_tar_text_files(&tar)
}

fn read_tar_text_files(tar: &[u8]) -> Result<HashMap<String, String>, String> {
    let mut files = HashMap::new();
    let mut offset = 0usize;
    let mut long_name: Option<String> = None;
    let mut pax_path: Option<String> = None;
    while offset + 512 <= tar.len() {
        let header = &tar[offset..offset + 512];
        offset += 512;
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let size = parse_octal(&header[124..136])?;
        let padded = size.div_ceil(512) * 512;
        if offset + size > tar.len() {
            return Err("directory archive ended early".into());
        }
        let data = &tar[offset..offset + size];
        offset += padded;
        let kind = header[156];
        if kind == b'L' {
            long_name = Some(
                String::from_utf8_lossy(data)
                    .trim_end_matches('\0')
                    .to_string(),
            );
            continue;
        }
        if kind == b'x' || kind == b'g' {
            pax_path = pax_value(data, "path").or(pax_path);
            continue;
        }
        let name = long_name
            .take()
            .or_else(|| pax_path.take())
            .unwrap_or_else(|| tar_name(header));
        if kind != 0 && kind != b'0' {
            continue;
        }
        let normalized = name.replace('\\', "/");
        let software = (normalized.contains("/software/") || normalized.starts_with("software/"))
            && normalized.ends_with(".yml");
        let keep = software
            || normalized.ends_with("/licenses-nonfree.yml")
            || normalized == "licenses-nonfree.yml";
        if keep {
            files.insert(normalized, String::from_utf8_lossy(data).into_owned());
        }
    }
    Ok(files)
}

fn tar_name(header: &[u8]) -> String {
    let name = cstr(&header[0..100]);
    let prefix = if header.len() >= 500 {
        cstr(&header[345..500])
    } else {
        String::new()
    };
    if prefix.is_empty() {
        name
    } else {
        format!("{prefix}/{name}")
    }
}

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn parse_octal(bytes: &[u8]) -> Result<usize, String> {
    let text = cstr(bytes);
    if text.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(text.trim(), 8).map_err(|_| "directory archive has a bad size".into())
}

fn pax_value(data: &[u8], key: &str) -> Option<String> {
    let text = String::from_utf8_lossy(data);
    for line in text.lines() {
        let Some((_, rest)) = line.split_once(' ') else {
            continue;
        };
        if let Some(value) = rest.strip_prefix(&format!("{key}=")) {
            return Some(value.to_string());
        }
    }
    None
}

fn parse_directory_files(
    files: &HashMap<String, String>,
    source: &str,
) -> Result<Directory, String> {
    let nonfree = files
        .iter()
        .find(|(name, _)| name.ends_with("licenses-nonfree.yml"))
        .map(|(_, text)| parse_nonfree_licenses(text))
        .unwrap_or_default();
    let mut apps = Vec::new();
    for (name, text) in files {
        let Some(id) = software_id(name) else {
            continue;
        };
        if let Some(app) = parse_software_yaml(&id, text, &nonfree) {
            apps.push(app);
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps.dedup_by(|a, b| a.id == b.id);
    Ok(Directory {
        fetched_at: now_secs(),
        source: source.to_string(),
        apps,
    })
}

fn software_id(path: &str) -> Option<String> {
    let file = path.rsplit('/').next()?;
    let id = file.strip_suffix(".yml")?;
    if (path.contains("/software/") || path.starts_with("software/"))
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
    {
        return Some(id.to_string());
    }
    None
}

fn parse_nonfree_licenses(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("- identifier:") {
            out.insert(unquote(value.trim()));
        } else if let Some(value) = trimmed.strip_prefix("identifier:") {
            out.insert(unquote(value.trim()));
        }
    }
    out
}

fn parse_software_yaml(id: &str, text: &str, nonfree: &BTreeSet<String>) -> Option<DirectoryApp> {
    let mut name = String::new();
    let mut website = String::new();
    let mut source = String::new();
    let mut description = String::new();
    let mut icon = String::new();
    let mut licenses = Vec::new();
    let mut platforms = Vec::new();
    let mut tags = Vec::new();
    let mut archived = false;
    let mut list: Option<&str> = None;

    for line in text.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            let item = line.trim();
            if let Some(value) = item.strip_prefix("- ") {
                let value = unquote(value.trim());
                match list {
                    Some("licenses") => licenses.push(value),
                    Some("platforms") => platforms.push(value),
                    Some("tags") => tags.push(value),
                    _ => {}
                }
            }
            continue;
        }
        list = None;
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = unquote(value.trim());
        match key {
            "name" => name = value,
            "website_url" => website = value,
            "source_code_url" => source = value,
            "description" => description = value,
            "icon_url" => icon = value,
            "archived" => archived = value == "true",
            "licenses" | "platforms" | "tags" => list = Some(key),
            _ => {}
        }
    }

    if archived || name.is_empty() || source.is_empty() || licenses.is_empty() {
        return None;
    }
    if !source.starts_with("https://") && !source.starts_with("http://") {
        return None;
    }
    if licenses.iter().any(|license| nonfree.contains(license)) {
        return None;
    }
    if !icon.starts_with("https://") {
        icon.clear();
    }
    let category = tags.first().cloned().unwrap_or_else(|| "Other".to_string());
    let docker = platforms
        .iter()
        .any(|platform| platform.eq_ignore_ascii_case("docker"));
    Some(DirectoryApp {
        id: id.to_string(),
        name,
        description,
        category,
        website,
        source,
        icon,
        licenses,
        platforms,
        tags,
        docker,
    })
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn manifest_for<'a>(catalog: &'a Catalog, app: &DirectoryApp) -> Option<&'a Manifest> {
    let keys = [fold_id(&app.id), fold_id(&app.name)];
    catalog.apps.iter().find(|manifest| {
        let folded_id = fold_id(&manifest.id);
        let folded_name = fold_id(&manifest.name);
        keys.iter()
            .any(|key| key == &folded_id || key == &folded_name)
    })
}

fn list_item(
    app: &DirectoryApp,
    manifest: Option<&Manifest>,
    recipe: Option<&amud_store_core::CommunityRecipe>,
) -> Value {
    let id = manifest
        .map(|item| item.id.as_str())
        .or_else(|| recipe.map(|item| item.id.as_str()))
        .unwrap_or(app.id.as_str());
    let icon = manifest
        .map(|item| item.icon.clone())
        .filter(|icon| !icon.is_empty())
        .or_else(|| {
            recipe
                .map(|item| item.icon.clone())
                .filter(|icon| !icon.is_empty())
        })
        .unwrap_or_else(|| app.icon.clone());
    json!({
        "id": id,
        "directory_id": app.id,
        "name": app.name,
        "version": manifest.map(|item| item.version.clone()).unwrap_or_default(),
        "category": app.category,
        "icon": icon,
        "description": if app.description.is_empty() {
            manifest.map(|item| item.description.clone()).unwrap_or_default()
        } else {
            app.description.clone()
        },
        "targets": manifest.map(|item| item.targets.clone()).unwrap_or_else(|| {
            if recipe.is_some() {
                vec!["docker".into(), "proxmox_lxc".into()]
            } else {
                Vec::new()
            }
        }),
        "installable": manifest.is_some() || recipe.is_some(),
        "community": recipe.is_some() && manifest.map(|item| item.community).unwrap_or(true),
        "docker": app.docker,
        "licenses": app.licenses,
        "platforms": app.platforms,
        "website": app.website,
        "source": app.source,
    })
}

fn local_only_item(manifest: &Manifest) -> Value {
    json!({
        "id": manifest.id,
        "directory_id": manifest.id,
        "name": manifest.name,
        "version": manifest.version,
        "category": manifest.category,
        "icon": manifest.icon,
        "description": manifest.description,
        "targets": manifest.targets,
        "installable": true,
        "community": manifest.community,
        "docker": manifest.targets.iter().any(|target| target == "docker"),
        "licenses": [],
        "platforms": manifest.targets,
        "website": "",
        "source": "",
    })
}

fn recipe_for_directory_app<'a>(
    catalog: &Catalog,
    recipes: &'a crate::store_recipes::RecipeStatus,
    app: &DirectoryApp,
) -> Option<&'a amud_store_core::CommunityRecipe> {
    if manifest_for(catalog, app).is_some() {
        return None;
    }
    let keys = [fold_id(&app.id), fold_id(&app.name)];
    recipes.catalog.recipes.iter().find(|recipe| {
        let folded_id = fold_id(&recipe.id);
        let folded_name = fold_id(&recipe.name);
        keys.iter()
            .any(|key| key == &folded_id || key == &folded_name)
    })
}

pub fn merged_catalog_json(
    catalog: &Catalog,
    status: &DirectoryStatus,
    recipes: &crate::store_recipes::RecipeStatus,
    nodes: Value,
) -> Value {
    let mut apps = Vec::new();
    let mut matched = BTreeSet::new();
    let mut matched_recipes = BTreeSet::new();
    for app in &status.directory.apps {
        let manifest = manifest_for(catalog, app);
        if let Some(manifest) = manifest {
            matched.insert(manifest.id.clone());
        }
        let recipe = recipe_for_directory_app(catalog, recipes, app);
        if let Some(recipe) = recipe {
            matched_recipes.insert(recipe.id.clone());
        }
        apps.push(list_item(app, manifest, recipe));
    }
    for manifest in &catalog.apps {
        if !matched.contains(&manifest.id) {
            apps.push(local_only_item(manifest));
        }
    }
    for recipe in &recipes.catalog.recipes {
        if matched_recipes.contains(&recipe.id)
            || crate::store_recipes::local_manifest_wins(catalog, recipe)
        {
            continue;
        }
        if let Ok(manifest) = crate::store_recipes::manifest_for_recipe(recipe) {
            apps.push(local_only_item(&manifest));
        }
    }
    apps.sort_by(|a, b| {
        let a_ready = a["installable"].as_bool().unwrap_or(false);
        let b_ready = b["installable"].as_bool().unwrap_or(false);
        b_ready.cmp(&a_ready).then_with(|| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
        })
    });
    let categories = {
        let mut set = BTreeSet::new();
        for app in &apps {
            if let Some(category) = app["category"].as_str() {
                if !category.is_empty() {
                    set.insert(category.to_string());
                }
            }
        }
        set.into_iter().collect::<Vec<_>>()
    };
    json!({
        "apps": apps,
        "nodes": nodes,
        "categories": categories,
        "directory": {
            "count": status.directory.apps.len(),
            "fetched_at": status.directory.fetched_at,
            "source": "awesome-selfhosted",
            "stale": status.stale,
            "error": status.error,
        },
        "recipes": crate::store_recipes::recipes_status_json(recipes),
    })
}

fn community_item_json(
    recipe: &amud_store_core::CommunityRecipe,
    app: Option<&DirectoryApp>,
) -> Option<Value> {
    let manifest = crate::store_recipes::manifest_for_recipe(recipe).ok()?;
    let mut value = crate::store::manifest_json(&manifest);
    if let Some(object) = value.as_object_mut() {
        object.insert("installable".into(), json!(true));
        if let Some(review) = crate::store_recipes::review_json(recipe, &manifest).as_object() {
            for (key, item) in review {
                object.insert(key.clone(), item.clone());
            }
        }
        if let Some(app) = app {
            object.insert("licenses".into(), json!(app.licenses));
            object.insert("platforms".into(), json!(app.platforms));
            object.insert("website".into(), json!(app.website));
            object.insert("source".into(), json!(app.source));
            object.insert("docker".into(), json!(app.docker));
            object.insert("directory_id".into(), json!(app.id));
            if !app.description.is_empty() {
                object.insert("description".into(), json!(app.description));
            }
            if object
                .get("icon")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .is_empty()
            {
                object.insert("icon".into(), json!(app.icon));
            }
        }
    }
    Some(value)
}

pub fn directory_item_json(
    catalog: &Catalog,
    status: &DirectoryStatus,
    recipes: &crate::store_recipes::RecipeStatus,
    id: &str,
) -> Option<Value> {
    if let Some(manifest) = catalog.get(id) {
        let mut value = crate::store::manifest_json(manifest);
        if let Some(object) = value.as_object_mut() {
            object.insert("installable".into(), json!(true));
            object.insert("community".into(), json!(false));
            if let Some(app) = status.directory.apps.iter().find(|app| {
                manifest_for(catalog, app).map(|item| item.id.as_str())
                    == Some(manifest.id.as_str())
            }) {
                object.insert("licenses".into(), json!(app.licenses));
                object.insert("platforms".into(), json!(app.platforms));
                object.insert("website".into(), json!(app.website));
                object.insert("source".into(), json!(app.source));
                object.insert("docker".into(), json!(app.docker));
                if object
                    .get("icon")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .is_empty()
                {
                    object.insert("icon".into(), json!(app.icon));
                }
            }
        }
        return Some(value);
    }
    if let Some(recipe) = crate::store_recipes::recipe_by_id(recipes, id) {
        if !crate::store_recipes::local_manifest_wins(catalog, &recipe) {
            let app = status.directory.apps.iter().find(|app| {
                fold_id(&app.id) == fold_id(&recipe.id)
                    || fold_id(&app.name) == fold_id(&recipe.name)
            });
            return community_item_json(&recipe, app);
        }
    }
    let app = status.directory.apps.iter().find(|app| app.id == id)?;
    if let Some(manifest) = manifest_for(catalog, app) {
        return directory_item_json(catalog, status, recipes, &manifest.id);
    }
    if let Some(recipe) = recipe_for_directory_app(catalog, recipes, app) {
        return community_item_json(recipe, Some(app));
    }
    Some(json!({
        "id": app.id,
        "name": app.name,
        "version": "",
        "category": app.category,
        "icon": app.icon,
        "description": app.description,
        "targets": [],
        "inputs": [],
        "installable": false,
        "community": false,
        "docker": app.docker,
        "licenses": app.licenses,
        "platforms": app.platforms,
        "website": app.website,
        "source": app.source,
        "volumes": [],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn yaml_app() -> &'static str {
        "name: Jellyfin\nwebsite_url: https://jellyfin.org\ndescription: Media server.\nlicenses:\n  - GPL-2.0\nplatforms:\n  - Docker\ntags:\n  - Media Streaming\nsource_code_url: https://github.com/jellyfin/jellyfin\nicon_url: https://example.com/jellyfin.webp\narchived: false\n"
    }

    #[test]
    fn keeps_free_apps_and_drops_nonfree_or_sourceless() {
        let nonfree = parse_nonfree_licenses("- identifier: BUSL-1.1\n");
        let free = parse_software_yaml("jellyfin", yaml_app(), &nonfree).unwrap();
        assert_eq!(free.name, "Jellyfin");
        assert!(free.docker);
        assert_eq!(free.category, "Media Streaming");

        let blocked = yaml_app().replace("GPL-2.0", "BUSL-1.1");
        assert!(parse_software_yaml("jellyfin", &blocked, &nonfree).is_none());

        let no_source = yaml_app().replace(
            "source_code_url: https://github.com/jellyfin/jellyfin\n",
            "",
        );
        assert!(parse_software_yaml("jellyfin", &no_source, &nonfree).is_none());
    }

    #[test]
    fn reads_software_yaml_from_a_gzip_tar() {
        let mut tar = Vec::new();
        tar.extend(tar_entry(
            "awesome-selfhosted-data-master/software/jellyfin.yml",
            yaml_app().as_bytes(),
        ));
        tar.extend(tar_entry(
            "awesome-selfhosted-data-master/licenses-nonfree.yml",
            b"- identifier: BUSL-1.1\n",
        ));
        tar.extend([0u8; 1024]);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar).unwrap();
        let gz = encoder.finish().unwrap();
        let files = extract_directory_files(&gz).unwrap();
        let directory = parse_directory_files(&files, "test").unwrap();
        assert_eq!(directory.apps.len(), 1);
        assert_eq!(directory.apps[0].id, "jellyfin");
    }

    fn tar_entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        let size = format!("{:011o}", data.len());
        header[124..135].copy_from_slice(size.as_bytes());
        header[156] = b'0';
        let mut out = header.to_vec();
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.extend(std::iter::repeat_n(0, pad));
        out
    }
}
