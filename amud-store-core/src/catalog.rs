use crate::manifest::{load_manifest, Manifest};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub apps: Vec<Manifest>,
}

pub fn catalog_dir() -> PathBuf {
    if let Ok(dir) = env::var("AMUD_STORE_CATALOG") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    for candidate in ["store-catalog", "../store-catalog", "/app/store-catalog"] {
        let path = PathBuf::from(candidate);
        if path.is_dir() {
            return path;
        }
    }
    PathBuf::from("store-catalog")
}

pub fn load_catalog(dir: &Path) -> Result<Catalog, String> {
    let mut apps = Vec::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("read catalog {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest_path = path.join("manifest.toml");
        if manifest_path.is_file() {
            apps.push(load_manifest(&manifest_path)?);
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    Ok(Catalog { apps })
}

impl Catalog {
    pub fn get(&self, id: &str) -> Option<&Manifest> {
        self.apps.iter().find(|app| app.id == id)
    }
}
