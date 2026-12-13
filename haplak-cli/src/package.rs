//! `haplak package`: builds the app (or haplak-mux) as a static Linux binary for each kind
//! of host its `deploy.json` names, and writes a `.deb` of it into `target/haplak/` (the
//! files from [`crate::core::package`]). It never installs anything itself.

use crate::core::package;
use haplak_config::{DeployConfig, debian_arch};
use std::path::{Path, PathBuf};
use std::process::Command;

/// What to package.
pub struct Request<'a> {
    /// The app's directory.
    pub dir: &'a Path,
    /// The app's binary's name [default: from its Cargo.toml].
    pub app: Option<&'a str>,
    /// The `staging-` package (from `deploy/staging/deploy.json`).
    pub staging: bool,
    /// haplak-mux's package instead of the app's.
    pub mux: bool,
    /// These targets [default: every one `deploy.json` uses].
    pub targets: Vec<String>,
    /// This binary, already built, instead of building one (for one target).
    pub binary: Option<PathBuf>,
}

/// Writes the packages; each one's target and path.
pub fn package(req: &Request) -> Result<Vec<(String, PathBuf)>, String> {
    let manifest = req.dir.join("Cargo.toml");
    let cargo_toml = std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e} (run this in the app's directory, or give --dir)", manifest.display()))?;
    let app = match req.app {
        Some(a) => a.to_string(),
        None => crate::core::deploy::app_name(&cargo_toml).ok_or_else(|| format!("{}: no package or binary name (give --app)", manifest.display()))?,
    };
    let kind = crate::core::deploy::dir_name(req.staging);
    let deploy_json = req.dir.join("deploy").join(kind).join("deploy.json");
    let text = std::fs::read_to_string(&deploy_json).map_err(|e| format!("{}: {e} (run haplak deploy init{} first)", deploy_json.display(), if req.staging { " --staging" } else { "" }))?;
    let deploy: DeployConfig = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", deploy_json.display()))?;
    let targets: Vec<String> = if req.targets.is_empty() { deploy.targets().into_iter().map(str::to_string).collect() } else { req.targets.clone() };
    if req.binary.is_some() && targets.len() != 1 {
        return Err(format!("--binary is for one target, but deploy.json uses {}: give --target too", targets.join(" and ")));
    }
    for t in &targets {
        debian_arch(t)?;
    }
    let out = req.dir.join("target").join("haplak");
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut written = Vec::new();
    for target in &targets {
        let (name, bytes) = if req.mux {
            let (binary, version) = match &req.binary {
                Some(b) => (read(b)?, mux_version(req.dir)?),
                None => build_mux(req.dir, target)?,
            };
            package::mux_deb(&version, target, binary)?
        } else {
            let version = package::cargo_version(&cargo_toml).ok_or_else(|| format!("{}: no [package] version", manifest.display()))?;
            let binary = match &req.binary {
                Some(b) => read(b)?,
                None => read(&build(req.dir, target, &["--bin", &app])?)?,
            };
            package::app_deb(&app, &deploy, &version, target, binary)?
        };
        let path = out.join(name);
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        written.push((target.clone(), path));
    }
    Ok(written)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// How a target is built: `cargo zigbuild`, which cross-builds for any Linux from any OS,
/// C code (ring's, zstd's) included, with Zig as its C compiler. (A plain `cargo build`
/// for a musl target fails on that C code without a musl cross-compiler.)
fn builder(target: &str) -> Result<&'static str, String> {
    let ok = Command::new("cargo").args(["zigbuild", "--version"]).output().is_ok_and(|o| o.status.success());
    if ok {
        return Ok("zigbuild");
    }
    Err(format!(
        "building for {target} needs cargo-zigbuild and Zig, which aren't installed. Install them (once) with:\n\n    \
         cargo install --locked cargo-zigbuild\n    \
         rustup target add {target}\n    \
         pip3 install ziglang     # or Zig from https://ziglang.org/download/\n\n\
         then run this again. (haplak never installs anything itself; --binary packages a binary built otherwise.)"
    ))
}

/// Builds in `dir` for `target`, release, with `args` (`--bin shop`, say); the binary.
fn build(dir: &Path, target: &str, args: &[&str]) -> Result<PathBuf, String> {
    let how = builder(target)?;
    eprintln!("haplak: cargo {how} --release --target {target} {}", args.join(" "));
    let out = Command::new("cargo")
        .current_dir(dir)
        .args([how, "--release", "--target", target, "--message-format=json-render-diagnostics"])
        .args(args)
        .stderr(std::process::Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo {how}: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo {how} --release --target {target} failed"));
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| v.get("executable").and_then(|e| e.as_str()).map(PathBuf::from))
        .next_back()
        .ok_or_else(|| format!("cargo {how} built no binary"))
}

/// Where the app's haplak comes from (`cargo metadata`): its directory, if it's a path
/// dependency, and its version.
fn haplak_source(dir: &Path) -> Result<(Option<PathBuf>, String), String> {
    let out = Command::new("cargo").current_dir(dir).args(["metadata", "--format-version", "1"]).output().map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    let haplak = meta["packages"].as_array().into_iter().flatten().find(|p| p["name"] == "haplak").ok_or("the app doesn't depend on haplak")?;
    let version = haplak["version"].as_str().unwrap_or_default().to_string();
    let path = if haplak["source"].is_null() { Path::new(haplak["manifest_path"].as_str().unwrap_or_default()).parent().map(Path::to_path_buf) } else { None };
    Ok((path, version))
}

/// The version of haplak-mux that goes with the app's haplak.
fn mux_version(dir: &Path) -> Result<String, String> {
    let (path, version) = haplak_source(dir)?;
    match path {
        Some(p) => {
            let manifest = p.join("../haplak-mux/Cargo.toml");
            let text = std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
            package::cargo_version(&text).ok_or_else(|| format!("{}: no version", manifest.display()))
        }
        None => Ok(version),
    }
}

/// Builds haplak-mux for `target`, from the same place as the app's haplak (a checkout
/// beside it, or the same version from crates.io), in a crate of its own under
/// `target/haplak/`; the binary and its version.
fn build_mux(dir: &Path, target: &str) -> Result<(Vec<u8>, String), String> {
    let (path, version) = haplak_source(dir)?;
    let dependency = match &path {
        Some(p) => format!("{{ path = {:?} }}", p.join("../haplak-mux").canonicalize().map_err(|e| format!("{}: {e}", p.join("../haplak-mux").display()))?),
        None => format!("\"={version}\""),
    };
    let crate_dir = dir.join("target/haplak/mux-build");
    std::fs::create_dir_all(&crate_dir).map_err(|e| format!("{}: {e}", crate_dir.display()))?;
    let manifest = format!(
        "# Written by `haplak package --mux`: builds haplak-mux for this app's hosts.\n\
         [package]\nname = \"haplak-mux-build\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
         [[bin]]\nname = \"haplak-mux\"\npath = \"main.rs\"\n\n\
         [dependencies]\nhaplak-mux = {dependency}\n\n\
         # A workspace of its own, not the app's.\n[workspace]\n"
    );
    let write = |name: &str, text: &str| std::fs::write(crate_dir.join(name), text).map_err(|e| format!("{}: {e}", crate_dir.join(name).display()));
    write("Cargo.toml", &manifest)?;
    write("main.rs", "fn main() {\n    haplak_mux::cli::main()\n}\n")?;
    let binary = build(&crate_dir, target, &[])?;
    Ok((read(&binary)?, mux_version(dir)?))
}
