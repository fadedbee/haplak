//! Reading the host's routes: every `<routes_dir>/*/route.json`.

use haplak_config::RouteConfig;
use std::io::ErrorKind;
use std::path::Path;

/// Every route in `dir`, in order of package; directories without a `route.json` (such as
/// haplak-mux's own) are skipped. A file that doesn't parse, or that this user may not look
/// for, is an error, naming it.
pub fn load(dir: &Path) -> Result<Vec<RouteConfig>, String> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.filter_map(|e| e.ok()) {
        let path = entry.path().join("route.json");
        match std::fs::metadata(&path) {
            Ok(_) => paths.push(path),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_directory_that_cannot_be_read_is_an_error_not_no_route() {
        let dir = std::env::temp_dir().join(format!("haplak-mux-routes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("haplak-mux")).unwrap();
        std::fs::write(dir.join("a-file"), "").unwrap();
        assert_eq!(load(&dir), Ok(vec![]), "no route in either");
        let shop = dir.join("shop");
        std::fs::create_dir(&shop).unwrap();
        std::fs::set_permissions(&shop, std::fs::Permissions::from_mode(0o000)).unwrap();
        // (Root may look anywhere.)
        if std::fs::read_dir(&shop).is_err() {
            assert!(load(&dir).unwrap_err().contains("shop/route.json: Permission denied"));
        }
        std::fs::set_permissions(&shop, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
