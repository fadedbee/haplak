//! `haplak deploy init`: writes `deploy/production/` (or `deploy/staging/`) in an app's
//! directory (the files from [`crate::core::deploy`], and the secrets), refusing to change
//! a file that's there and differs.

use crate::core::deploy::{self, SECRETS};
use haplak_config::DeployConfig;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Writes `dir/deploy/production/` (or `staging/`) for the app (its binary's name, or the
/// one in `dir/Cargo.toml`); the paths written. A `staging-` package without a zone gets
/// production's sibling: `staging-shop.example.com` for `shop.example.com`.
pub fn init(dir: &Path, app: Option<&str>, config: &DeployConfig) -> Result<Vec<String>, String> {
    let mut config = config.clone();
    if config.zone.is_empty() {
        if !config.staging {
            return Err("--zone: the domain the cluster serves, such as shop.example.com".into());
        }
        let production = dir.join("deploy/production/deploy.json");
        let text = std::fs::read_to_string(&production).map_err(|_| format!("--zone: the staging cluster's own domain, such as staging-shop.example.com (with {} there, its sibling would be suggested)", production.display()))?;
        let zone = serde_json::from_str::<DeployConfig>(&text).map_err(|e| format!("{}: {e}", production.display()))?.zone;
        config.zone = haplak_config::staging_zone(&zone);
    }
    let config = &config;
    let app = match app {
        Some(a) => a.to_string(),
        None => {
            let manifest = dir.join("Cargo.toml");
            let text = std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e} (run this in the app's directory, or give --dir)", manifest.display()))?;
            deploy::app_name(&text).ok_or_else(|| format!("{}: no package or binary name (give --app)", manifest.display()))?
        }
    };
    let files = deploy::files(&app, config)?;
    let out = dir.join("deploy").join(deploy::dir_name(config.staging));
    let differ: Vec<String> = files
        .iter()
        .filter(|f| std::fs::read_to_string(out.join(&f.path)).is_ok_and(|text| text != f.text))
        .map(|f| out.join(&f.path).display().to_string())
        .collect();
    if !differ.is_empty() {
        return Err(format!("{} differ from what deploy init would write now (edited, or other settings?): changed nothing; delete them to write them again", differ.join(", ")));
    }
    let mut written = Vec::new();
    for f in &files {
        let path = out.join(&f.path);
        if path.exists() {
            continue;
        }
        std::fs::create_dir_all(path.parent().expect("under deploy/")).map_err(|e| format!("{}: {e}", out.display()))?;
        std::fs::write(&path, &f.text).map_err(|e| format!("{}: {e}", path.display()))?;
        if f.executable {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        written.push(path.display().to_string());
    }
    for name in SECRETS {
        let path = out.join(name);
        if !path.exists() {
            let secret = haplak_config::new_secret().map_err(|e| format!("a new secret: {e}"))?;
            write_private(&path, &secret).map_err(|e| format!("{}: {e}", path.display()))?;
            written.push(format!("{} (mode 0600)", path.display()));
        }
    }
    Ok(written)
}

/// Writes a file only its owner may read.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}
