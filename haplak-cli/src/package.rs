//! `haplak package`: builds the app (or haplak-mux) as a static Linux binary for each kind
//! of host its `deploy.json` names, and writes a `.deb` of it into `target/haplak/` (the
//! files from [`crate::pure::package`]). It never installs anything itself.

use crate::pure::package::{self, ZigbuildCheck, zigbuild_problem};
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
        None => crate::pure::deploy::app_name(&cargo_toml).ok_or_else(|| format!("{}: no package or binary name (give --app)", manifest.display()))?,
    };
    let kind = crate::pure::deploy::dir_name(req.staging);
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
    // With certificates, haplak needs its `tls` feature, which a new app's Cargo.toml doesn't
    // turn on (so that building it to try on a laptop is quicker).
    let tls = if deploy.acme == "none" || req.mux || req.binary.is_some() { None } else { package::tls_feature(&metadata(req.dir)?) };
    let mut args = vec!["--bin", app.as_str()];
    args.extend(tls.iter().flat_map(|t| ["--features", t.as_str()]));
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
                None => read(&build(req.dir, target, &args)?)?,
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
    let check = match Command::new("cargo").args(["zigbuild", "--help"]).output() {
        Ok(out) => {
            let printed = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            ZigbuildCheck::of(out.status.success(), &printed)
        }
        Err(e) => ZigbuildCheck::Failed(format!("cargo: {e}")),
    };
    match zigbuild_problem(target, &check) {
        None => Ok("zigbuild"),
        Some(problem) => Err(problem),
    }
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

/// What `cargo metadata` says of the app.
fn metadata(dir: &Path) -> Result<serde_json::Value, String> {
    let out = Command::new("cargo").current_dir(dir).args(["metadata", "--format-version", "1"]).output().map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))
}

/// The directory of the app's haplak, if it's a path dependency (and not from crates.io).
fn haplak_source(dir: &Path) -> Result<Option<PathBuf>, String> {
    let meta = metadata(dir)?;
    let haplak = meta["packages"].as_array().into_iter().flatten().find(|p| p["name"] == "haplak").ok_or("the app doesn't depend on haplak")?;
    Ok(if haplak["source"].is_null() { Path::new(haplak["manifest_path"].as_str().unwrap_or_default()).parent().map(Path::to_path_buf) } else { None })
}

/// The version of haplak-mux that goes with the app's haplak.
fn mux_version(dir: &Path) -> Result<String, String> {
    match haplak_source(dir)? {
        Some(p) => {
            let manifest = p.join("../haplak-mux/Cargo.toml");
            let text = std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
            package::cargo_version(&text).ok_or_else(|| format!("{}: no version", manifest.display()))
        }
        None => Ok(package::MUX_VERSION.to_string()),
    }
}

/// Builds haplak-mux for `target`, from the same place as the app's haplak (a checkout
/// beside it, or crates.io), in a crate of its own under
/// `target/haplak/`; the binary and its version.
fn build_mux(dir: &Path, target: &str) -> Result<(Vec<u8>, String), String> {
    let dependency = match haplak_source(dir)? {
        Some(p) => format!("{{ path = {:?} }}", p.join("../haplak-mux").canonicalize().map_err(|e| format!("{}: {e}", p.join("../haplak-mux").display()))?),
        None => format!("\"={}\"", package::MUX_VERSION),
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

#[cfg(test)]
mod tests {
    use crate::pure::deb::{self, Control, Entry};
    use crate::pure::package::{MUX_POSTINST, MUX_POSTRM, MUX_PRERM, MUX_VERSION, POSTINST, POSTRM, PRERM, cargo_version};

    /// (From crates.io, there's no haplak-mux beside this.)
    #[test]
    fn the_mux_packaged_is_the_one_beside_this() {
        if let Ok(manifest) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../haplak-mux/Cargo.toml")) {
            assert_eq!(cargo_version(&manifest).as_deref(), Some(MUX_VERSION));
        }
    }

    #[test]
    fn scripts_are_shell() {
        let scripts = [POSTINST, PRERM, POSTRM, MUX_POSTINST, MUX_PRERM, MUX_POSTRM];
        for text in scripts {
            let filled = text
                .replace("{{package}}", "shop")
                .replace("{{form}}", "mux");
            let out = std::process::Command::new("sh")
                .args(["-n", "-c", &filled])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}\n{filled}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// postinst's reader of the ports a route claims, run on a route as `shop route` writes it.
    #[test]
    fn postinst_finds_the_claimed_ports() {
        let line = POSTINST
            .lines()
            .find(|l| l.starts_with("claimed() {"))
            .expect("postinst's claimed()");
        let dir = std::env::temp_dir().join(format!("haplak-cli-claimed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let read = |route: &serde_json::Value| {
            std::fs::write(
                dir.join("route.json"),
                serde_json::to_string_pretty(route).unwrap(),
            )
            .unwrap();
            let out = std::process::Command::new("sh")
                .args([
                    "-c",
                    &format!("{line}\nclaimed {}", dir.join("route.json").display()),
                ])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        let route = serde_json::json!({"package": "mail", "form": "mux", "zone": "mail.example", "port_base": 30000, "http": "127.0.0.1:30001",
            "peers": ["192.0.2.10"], "ports": {"25": "127.0.0.1:30004", "587": "127.0.0.1:30005"}});
        assert_eq!(read(&route), "25\n587\n");
        let mut plain = route.clone();
        plain.as_object_mut().unwrap().remove("ports");
        assert_eq!(read(&plain), "", "none claimed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// dpkg-deb agrees, where it's installed.
    #[test]
    fn dpkg_deb_reads_it() {
        if std::process::Command::new("dpkg-deb")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: no dpkg-deb");
            return;
        }
        let control = Control {
            package: "shop".into(),
            version: "0.1.0".into(),
            arch: "amd64".into(),
            maintainer: "Shop's makers <ops@shop.example>".into(),
            description: "shop, one node of its cluster\nA Haplak app.".into(),
            depends: vec!["haplak-mux".into()],
        };
        let files = [
            Entry::new("usr/bin/shop", 0o755, b"#!/bin/sh\necho shop\n".to_vec()),
            Entry::new(
                "usr/lib/systemd/system/shop.service",
                0o644,
                b"[Unit]\n".to_vec(),
            ),
        ];
        let path = std::env::temp_dir().join(format!("haplak-deb-{}.deb", std::process::id()));
        std::fs::write(
            &path,
            deb::deb(
                &control,
                &[("postinst", "#!/bin/sh\nexit 0\n".into())],
                &files,
            ),
        )
        .unwrap();
        let run = |arg: &str| {
            let o = std::process::Command::new("dpkg-deb")
                .arg(arg)
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "dpkg-deb {arg}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            String::from_utf8_lossy(&o.stdout).into_owned()
        };
        let info = run("--info");
        assert!(
            info.contains("Package: shop")
                && info.contains("Depends: haplak-mux")
                && info.contains("postinst"),
            "{info}"
        );
        let contents = run("--contents");
        assert!(
            contents.contains("-rwxr-xr-x root/root") && contents.contains("./usr/bin/shop"),
            "{contents}"
        );
        assert!(
            contents.contains("./usr/lib/systemd/system/shop.service"),
            "{contents}"
        );
        let _ = std::fs::remove_file(&path);
    }
}
