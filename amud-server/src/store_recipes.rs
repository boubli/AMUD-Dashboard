//! Community Compose recipes matched onto the browse directory.
//!
//! awesome-selfhosted lists apps but does not ship Compose files. Install
//! recipes come from the CasaOS AppStore archive. Local pinned packages still
//! win when both exist for the same app.

use amud_store_core::{
    parse_casaos_compose, recipe_hash, recipe_to_manifest, Catalog, CommunityRecipe, Manifest,
    RecipeCatalog,
};
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_RECIPES_URL: &str =
    "https://codeload.github.com/IceWhaleTech/CasaOS-AppStore/tar.gz/refs/heads/main";
const CACHE_MAX_AGE_SECS: u64 = 24 * 60 * 60;
const DOWNLOAD_CAP: usize = 512 * 1024 * 1024;
const COMPOSE_CAP: usize = 512 * 1024;

#[derive(Clone, Debug, Default)]
pub struct RecipeStatus {
    pub catalog: RecipeCatalog,
    pub error: Option<String>,
    pub stale: bool,
}

fn cache_lock() -> &'static RwLock<RecipeStatus> {
    static CACHE: OnceLock<RwLock<RecipeStatus>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(RecipeStatus::default()))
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

fn recipes_disabled() -> bool {
    matches!(
        std::env::var("AMUD_STORE_RECIPES")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "0" | "off" | "false" | "no"
    )
}

fn recipes_url() -> Result<String, String> {
    let raw = std::env::var("AMUD_STORE_RECIPES_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_RECIPES_URL.to_string());
    let url = raw.trim().to_string();
    if url.starts_with("https://")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost")
    {
        Ok(url)
    } else {
        Err("Store recipe URL must be https".into())
    }
}

fn cache_path() -> PathBuf {
    let db = std::env::var("DB_PATH").unwrap_or_else(|_| "data/amud.db".to_string());
    Path::new(&db)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("data"))
        .join("store-recipes.json")
}

fn fold_id(value: &str) -> String {
    amud_store_core::recipe::fold_id(value)
}

fn read_disk_cache() -> Option<RecipeCatalog> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_disk_cache(catalog: &RecipeCatalog) {
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(catalog) {
        let _ = std::fs::write(path, text);
    }
}

fn cached_status() -> RecipeStatus {
    cache_lock().read().unwrap().clone()
}

fn store_status(status: RecipeStatus) {
    *cache_lock().write().unwrap() = status;
}

fn fresh_enough(catalog: &RecipeCatalog) -> bool {
    catalog.fetched_at > 0
        && now_secs().saturating_sub(catalog.fetched_at) < CACHE_MAX_AGE_SECS
        && !catalog.recipes.is_empty()
}

pub fn cached_recipes() -> RecipeStatus {
    let memory = cached_status();
    if !memory.catalog.recipes.is_empty() {
        return memory;
    }
    if let Some(disk) = read_disk_cache() {
        let status = RecipeStatus {
            stale: !fresh_enough(&disk),
            catalog: disk,
            error: None,
        };
        store_status(status.clone());
        return status;
    }
    memory
}

pub async fn recipes_snapshot(force: bool) -> RecipeStatus {
    if recipes_disabled() {
        return RecipeStatus {
            catalog: RecipeCatalog::default(),
            error: Some("Community recipes are turned off".into()),
            stale: false,
        };
    }

    let memory = cached_status();
    if !force && fresh_enough(&memory.catalog) {
        return memory;
    }

    let _guard = refresh_lock().lock().await;
    let memory = cached_status();
    if !force && fresh_enough(&memory.catalog) {
        return memory;
    }

    if !force {
        if let Some(disk) = read_disk_cache() {
            if fresh_enough(&disk) {
                let status = RecipeStatus {
                    catalog: disk,
                    error: None,
                    stale: false,
                };
                store_status(status.clone());
                return status;
            }
        }
    }

    match fetch_recipes().await {
        Ok(catalog) => {
            write_disk_cache(&catalog);
            let status = RecipeStatus {
                catalog,
                error: None,
                stale: false,
            };
            store_status(status.clone());
            status
        }
        Err(err) => {
            eprintln!("AMUD Store recipe refresh failed: {err}");
            let mut fallback = cached_status();
            if fallback.catalog.recipes.is_empty() {
                if let Some(disk) = read_disk_cache() {
                    fallback.catalog = disk;
                }
            }
            fallback.error = Some(err);
            fallback.stale = !fallback.catalog.recipes.is_empty();
            store_status(fallback.clone());
            fallback
        }
    }
}

async fn fetch_recipes() -> Result<RecipeCatalog, String> {
    let url = recipes_url()?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::limited(4))
        .user_agent("AMUD-Dashboard")
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("recipe download failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "recipe download failed: HTTP {}",
            response.status()
        ));
    }
    let bytes = crate::http_client::read_body_capped(response, DOWNLOAD_CAP).await?;
    let files = tokio::task::spawn_blocking(move || extract_compose_files(&bytes))
        .await
        .map_err(|e| e.to_string())??;
    parse_recipe_files(&files, &url)
}

fn extract_compose_files(gz: &[u8]) -> Result<HashMap<String, String>, String> {
    let mut decoder = GzDecoder::new(gz);
    let mut files = HashMap::new();
    let mut header = [0u8; 512];
    let mut long_name: Option<String> = None;
    let mut pax_path: Option<String> = None;
    loop {
        if !read_exact(&mut decoder, &mut header)? {
            break;
        }
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let size = parse_octal(&header[124..136])?;
        let kind = header[156];
        let mut data = vec![0u8; size];
        if size > 0 && !read_exact(&mut decoder, &mut data)? {
            return Err("recipe archive ended early".into());
        }
        skip_padding(&mut decoder, size)?;
        if kind == b'L' {
            long_name = Some(
                String::from_utf8_lossy(&data)
                    .trim_end_matches('\0')
                    .to_string(),
            );
            continue;
        }
        if kind == b'x' || kind == b'g' {
            pax_path = pax_value(&data, "path").or(pax_path);
            continue;
        }
        let name = long_name
            .take()
            .or_else(|| pax_path.take())
            .unwrap_or_else(|| tar_name(&header));
        if kind != 0 && kind != b'0' {
            continue;
        }
        let normalized = name.replace('\\', "/");
        let Some(folder) = compose_folder(&normalized) else {
            continue;
        };
        if data.len() > COMPOSE_CAP {
            continue;
        }
        files.insert(folder, String::from_utf8_lossy(&data).into_owned());
    }
    Ok(files)
}

fn read_exact<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, String> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err("recipe archive ended early".into()),
            Ok(n) => filled += n,
            Err(e) => return Err(format!("recipe archive is not valid gzip: {e}")),
        }
    }
    Ok(true)
}

fn skip_padding<R: Read>(reader: &mut R, size: usize) -> Result<(), String> {
    let pad = (512 - (size % 512)) % 512;
    if pad == 0 {
        return Ok(());
    }
    let mut buf = [0u8; 512];
    read_exact(reader, &mut buf[..pad])?;
    Ok(())
}

fn compose_folder(path: &str) -> Option<String> {
    let file = path.rsplit('/').next()?;
    if file != "docker-compose.yml" && file != "docker-compose.yaml" {
        return None;
    }
    let parent = path.rsplit('/').nth(1)?;
    if path.contains("/Apps/") || path.starts_with("Apps/") {
        Some(parent.to_string())
    } else {
        None
    }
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
    usize::from_str_radix(text.trim(), 8).map_err(|_| "recipe archive has a bad size".into())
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

fn parse_recipe_files(
    files: &HashMap<String, String>,
    source: &str,
) -> Result<RecipeCatalog, String> {
    let mut recipes = Vec::new();
    for (folder, compose) in files {
        match parse_casaos_compose(folder, compose).and_then(|recipe| {
            recipe_to_manifest(&recipe)?;
            Ok(recipe)
        }) {
            Ok(recipe) => recipes.push(recipe),
            Err(err) => eprintln!("AMUD Store: skipped community recipe {folder}: {err}"),
        }
    }
    recipes.sort_by_key(|recipe| recipe.name.to_lowercase());
    recipes.dedup_by(|a, b| a.id == b.id);
    if recipes.is_empty() {
        return Err("recipe archive contained no usable Compose apps".into());
    }
    Ok(RecipeCatalog {
        fetched_at: now_secs(),
        source: source.to_string(),
        recipes,
    })
}

pub fn recipe_for_keys(status: &RecipeStatus, id: &str, name: &str) -> Option<CommunityRecipe> {
    let keys = [fold_id(id), fold_id(name)];
    status
        .catalog
        .recipes
        .iter()
        .find(|recipe| {
            let folded_id = fold_id(&recipe.id);
            let folded_name = fold_id(&recipe.name);
            keys.iter()
                .any(|key| !key.is_empty() && (key == &folded_id || key == &folded_name))
        })
        .cloned()
}

pub fn recipe_by_id(status: &RecipeStatus, id: &str) -> Option<CommunityRecipe> {
    let folded = fold_id(id);
    status
        .catalog
        .recipes
        .iter()
        .find(|recipe| fold_id(&recipe.id) == folded || recipe.id == id)
        .cloned()
}

pub fn local_manifest_wins(catalog: &Catalog, recipe: &CommunityRecipe) -> bool {
    catalog.apps.iter().any(|manifest| {
        fold_id(&manifest.id) == fold_id(&recipe.id)
            || fold_id(&manifest.name) == fold_id(&recipe.name)
            || fold_id(&manifest.id) == fold_id(&recipe.name)
    })
}

pub fn manifest_for_recipe(recipe: &CommunityRecipe) -> Result<Manifest, String> {
    recipe_to_manifest(recipe)
}

pub fn resolve_manifest(catalog: &Catalog, app_id: &str) -> Result<Manifest, String> {
    if let Some(manifest) = catalog.get(app_id) {
        return Ok(manifest.clone());
    }
    let recipes = cached_recipes();
    let recipe = recipe_by_id(&recipes, app_id).ok_or_else(|| format!("unknown app {app_id}"))?;
    if local_manifest_wins(catalog, &recipe) {
        return catalog
            .apps
            .iter()
            .find(|manifest| {
                fold_id(&manifest.id) == fold_id(&recipe.id)
                    || fold_id(&manifest.name) == fold_id(&recipe.name)
            })
            .cloned()
            .ok_or_else(|| format!("unknown app {app_id}"));
    }
    recipe_to_manifest(&recipe)
}

pub fn review_json(recipe: &CommunityRecipe, manifest: &Manifest) -> Value {
    json!({
        "community": true,
        "recipe_hash": recipe_hash(recipe),
        "images": recipe.images,
        "ports": recipe.ports,
        "volumes": recipe.volumes,
        "env": recipe.env.iter().map(|env| json!({
            "id": env.id,
            "name": env.name,
            "default": if env.secret { "" } else { env.default.as_str() },
            "secret": env.secret,
        })).collect::<Vec<_>>(),
        "bind_mounts": recipe.bind_mounts,
        "compose": if manifest.compose_template.trim().is_empty() {
            recipe.compose.clone()
        } else {
            manifest.compose_template.clone()
        },
        "inputs": manifest.inputs,
        "targets": manifest.targets,
    })
}

pub fn recipes_status_json(status: &RecipeStatus) -> Value {
    json!({
        "count": status.catalog.recipes.len(),
        "fetched_at": status.catalog.fetched_at,
        "source": "casaos-appstore",
        "stale": status.stale,
        "error": status.error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn jellyfin_compose() -> &'static str {
        "services:\n  jellyfin:\n    image: linuxserver/jellyfin:12.4ubu2604-ls65\n    ports:\n      - published: \"8097\"\n        target: 8096\n    volumes:\n      - type: bind\n        source: /DATA/Media\n        target: /Media\n"
    }

    #[test]
    fn matches_a_recipe_to_a_browse_app_by_folded_name() {
        let recipe = parse_casaos_compose("Jellyfin", jellyfin_compose()).unwrap();
        let status = RecipeStatus {
            catalog: RecipeCatalog {
                fetched_at: 1,
                source: "test".into(),
                recipes: vec![recipe],
            },
            error: None,
            stale: false,
        };
        let matched = recipe_for_keys(&status, "jellyfin", "Jellyfin").unwrap();
        assert_eq!(matched.id, "jellyfin");
        assert!(!recipe_hash(&matched).is_empty());
    }

    #[test]
    fn reads_compose_files_from_a_gzip_tar_and_skips_binaries() {
        let mut tar = Vec::new();
        tar.extend(tar_entry(
            "CasaOS-AppStore-main/Apps/Jellyfin/docker-compose.yml",
            jellyfin_compose().as_bytes(),
        ));
        tar.extend(tar_entry(
            "CasaOS-AppStore-main/Apps/Jellyfin/screenshot.png",
            &[0u8, 1, 2, 3, 4],
        ));
        tar.extend([0u8; 1024]);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar).unwrap();
        let gz = encoder.finish().unwrap();
        let files = extract_compose_files(&gz).unwrap();
        assert_eq!(files.len(), 1);
        let catalog = parse_recipe_files(&files, "test").unwrap();
        assert_eq!(catalog.recipes[0].id, "jellyfin");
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
