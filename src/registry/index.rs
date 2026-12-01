use anyhow::Result;
use std::path::Path;

use crate::storage::cache::Cache;

pub struct RegistryIndex;

impl RegistryIndex {
    /// Packages in a synced registry whose name contains `query`, case-insensitive.
    ///
    /// `registry_dir` is the directory the registry keeps its `.repo` files in
    /// (`Registry::get_registry_dir`, `ora-registry` by default) — the same one install
    /// and sync read. This used to join a fixed `packages/`, which no registry has.
    pub async fn search_packages(
        registry_name: &str,
        registry_dir: &str,
        query: &str,
    ) -> Result<Vec<String>> {
        let dir = Cache::registry_path(registry_name)?.join(registry_dir);
        let query = query.to_lowercase();
        Ok(Self::package_names(&dir)
            .into_iter()
            .filter(|name| name.to_lowercase().contains(&query))
            .collect())
    }

    /// Reserved for future use when listing all packages is needed.
    #[allow(dead_code)]
    pub async fn list_all_packages(registry_name: &str, registry_dir: &str) -> Result<Vec<String>> {
        let dir = Cache::registry_path(registry_name)?.join(registry_dir);
        Ok(Self::package_names(&dir))
    }

    /// The `.repo` stems in `dir`, sorted; nothing when it does not exist.
    fn package_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let file_name = entry.file_name();
                let name = file_name.to_str()?;
                name.strip_suffix(".repo").map(str::to_string)
            })
            .collect();
        names.sort();
        names
    }
}
