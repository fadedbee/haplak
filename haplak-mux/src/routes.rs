//! Reading the host's routes: every `<routes_dir>/*/route.json`.

use haplak_config::RouteConfig;
use std::path::Path;

/// Every route in `dir`, in order of package; directories without a `route.json` (such as
/// haplak-mux's own) are skipped. A file that doesn't parse is an error, naming it.
pub fn load(dir: &Path) -> Result<Vec<RouteConfig>, String> {
    let mut paths: Vec<_> = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.filter_map(|e| e.ok()).map(|e| e.path().join("route.json")).filter(|p| p.is_file()).collect();
    paths.sort();
    paths.iter().map(|p| read(p)).collect()
}

/// One `route.json`.
pub fn read(path: &Path) -> Result<RouteConfig, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// `routes` with `new` in place of the route of the same package (or added).
pub fn with(mut routes: Vec<RouteConfig>, new: RouteConfig) -> Vec<RouteConfig> {
    routes.retain(|r| r.package != new.package);
    routes.push(new);
    routes.sort_by(|a, b| a.package.cmp(&b.package));
    routes
}
