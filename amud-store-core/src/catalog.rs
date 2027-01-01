use crate::manifest::{load_manifest, Manifest};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub apps: Vec<Manifest>,
    /// Manifests that were skipped, one message each. A broken app must not
    /// hide the rest of the catalog, but callers should surface these.
    pub errors: Vec<String>,
}

/// Where native installs place the catalog (see the installer scripts).
const SYSTEM_CATALOG_DIR: &str = "/opt/amud/store-catalog";

pub fn catalog_dir() -> PathBuf {
    if let Ok(dir) = env::var("AMUD_STORE_CATALOG") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let mut candidates: Vec<PathBuf> = vec![
        PathBuf::from("store-catalog"),
        PathBuf::from("../store-catalog"),
    ];
    // The working directory of a service is not reliable (systemd defaults to
    // `/`), so also look beside the executable and in the fixed install paths.
    if let Some(dir) = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        candidates.push(dir.join("store-catalog"));
    }
    candidates.push(PathBuf::from(SYSTEM_CATALOG_DIR));
    candidates.push(PathBuf::from("/app/store-catalog"));
    for path in candidates {
        if path.is_dir() {
            return path;
        }
    }
    PathBuf::from("store-catalog")
}

/// Loads every app under `dir`. Fails only when the directory itself cannot be
/// read; a manifest that does not validate is skipped and reported in
/// [`Catalog::errors`].
pub fn load_catalog(dir: &Path) -> Result<Catalog, String> {
    let mut apps = Vec::new();
    let mut errors = Vec::new();
    if !dir.is_dir() {
        return Ok(Catalog::default());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("read catalog {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                errors.push(format!("read catalog entry: {e}"));
                continue;
            }
        };
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest_path = path.join("manifest.toml");
        if manifest_path.is_file() {
            match load_manifest(&manifest_path) {
                Ok(manifest) => apps.push(manifest),
                Err(err) => errors.push(err),
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    errors.sort();
    Ok(Catalog { apps, errors })
}

impl Catalog {
    pub fn get(&self, id: &str) -> Option<&Manifest> {
        self.apps.iter().find(|app| app.id == id)
    }
}
