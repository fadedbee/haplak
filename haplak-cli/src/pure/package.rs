//! What `haplak package` puts in each `.deb`: only the program (its binary, its systemd
//! unit and its maintainer scripts), so a package holds nothing secret and is the same for
//! every node. Each node's config and the cluster's secrets are copied by deploy.sh.

use crate::pure::deb::{self, Control, Entry};
use haplak_config::pure::config::DeployConfig;
use haplak_config::pure::route::{Form, MUX, debian_arch};

const UNIT: &str = include_str!("../../snippets/package/app.service.txt");
pub const POSTINST: &str = include_str!("../../snippets/package/postinst.txt");
pub const PRERM: &str = include_str!("../../snippets/package/prerm.txt");
pub const POSTRM: &str = include_str!("../../snippets/package/postrm.txt");
const MUX_SOCKET: &str = include_str!("../../snippets/package/haplak-mux.socket.txt");
const MUX_SERVICE: &str = include_str!("../../snippets/package/haplak-mux.service.txt");
pub const MUX_POSTINST: &str = include_str!("../../snippets/package/haplak-mux-postinst.txt");
pub const MUX_PRERM: &str = include_str!("../../snippets/package/haplak-mux-prerm.txt");
pub const MUX_POSTRM: &str = include_str!("../../snippets/package/haplak-mux-postrm.txt");

/// Where units go: `/usr/lib`, which systemd always reads, and which merged-`/usr`
/// systems (every Debian since 12) require of packages.
const UNITS: &str = "usr/lib/systemd/system";

/// A package's file name: `shop_0.1.0_amd64.deb`.
pub fn file_name(package: &str, version: &str, arch: &str) -> String {
    format!("{package}_{version}_{arch}.deb")
}

/// The package for the app whose binary is `app`, deployed as `deploy` says, at
/// `version`, built for `target`: its file name and bytes.
pub fn app_deb(app: &str, deploy: &DeployConfig, version: &str, target: &str, binary: Vec<u8>) -> Result<(String, Vec<u8>), String> {
    let package = deploy.package(app)?;
    let arch = debian_arch(target)?;
    let fill = |t: &str| t.replace("{{package}}", &package).replace("{{form}}", deploy.form.as_str());
    let control = Control {
        package: package.clone(),
        version: version.into(),
        arch: arch.into(),
        maintainer: format!("{package}'s operators <root@localhost>"),
        description: format!(
            "{package}, one node of its Haplak cluster\n\
             The app {app}, packaged by haplak package. Its config and secrets aren't in\n\
             the package: deploy.sh puts them in /etc/haplak/{package}/."
        ),
        depends: if deploy.form == Form::Mux { vec![MUX.into()] } else { Vec::new() },
    };
    let files = [Entry::new(format!("usr/bin/{package}"), 0o755, binary), Entry::new(format!("{UNITS}/{package}.service"), 0o644, unit(&package, deploy)?)];
    let scripts = [("postinst", fill(POSTINST)), ("prerm", fill(PRERM)), ("postrm", fill(POSTRM))];
    Ok((file_name(&package, version, arch), deb::deb(&control, &scripts, &files)))
}

/// haplak-mux's package, at `version`, built for `target`.
pub fn mux_deb(version: &str, target: &str, binary: Vec<u8>) -> Result<(String, Vec<u8>), String> {
    let arch = debian_arch(target)?;
    let control = Control {
        package: MUX.into(),
        version: version.into(),
        arch: arch.into(),
        maintainer: "haplak-mux's operators <root@localhost>".into(),
        description: "In front of every Haplak app on a host\n\
             haplak-mux owns ports 443, 80 and 53, and forwards each connection or query to\n\
             the Haplak app on the host that claims its name, decrypting nothing."
            .into(),
        depends: Vec::new(),
    };
    let files = [
        Entry::new(format!("usr/bin/{MUX}"), 0o755, binary),
        Entry::new(format!("{UNITS}/{MUX}.socket"), 0o644, MUX_SOCKET),
        Entry::new(format!("{UNITS}/{MUX}.service"), 0o644, MUX_SERVICE),
    ];
    let scripts = [("postinst", MUX_POSTINST.to_string()), ("prerm", MUX_PRERM.to_string()), ("postrm", MUX_POSTRM.to_string())];
    Ok((file_name(MUX, version, arch), deb::deb(&control, &scripts, &files)))
}

/// The app's systemd unit. Behind haplak-mux it has no privileges at all (it binds only
/// high ports); in direct form, only to bind ports below 1024. Production gets twice
/// staging's share of CPU and disk; staging, a cap on memory.
pub fn unit(package: &str, deploy: &DeployConfig) -> Result<String, String> {
    let (after, capabilities) = match deploy.form {
        Form::Mux => (" haplak-mux.socket", "# No privileges at all: behind haplak-mux it binds only high ports.\nCapabilityBoundingSet=\nAmbientCapabilities="),
        Form::Direct => ("", "# Ports below 1024 (DNS, HTTP and HTTPS), and nothing else of root's.\nAmbientCapabilities=CAP_NET_BIND_SERVICE\nCapabilityBoundingSet=CAP_NET_BIND_SERVICE"),
    };
    let resources = if deploy.staging {
        let max = memory_bytes(&deploy.staging_memory_max).ok_or_else(|| format!("staging_memory_max {:?}: a size, such as 1G", deploy.staging_memory_max))?;
        format!(
            "# Half production's share of the host's CPU and disk, and a cap on memory, so a\n\
             # leaking staging build slows, then is killed, without starving production.\n\
             CPUWeight=50\nIOWeight=50\nMemoryHigh={}\nMemoryMax={}",
            max / 10 * 9,
            deploy.staging_memory_max
        )
    } else {
        "# Its share of the host's CPU and disk, beside other apps' (a staging- package\n# gets half).\nCPUWeight=100\nIOWeight=100".to_string()
    };
    Ok(UNIT.replace("{{package}}", package).replace("{{after}}", after).replace("{{capabilities}}", capabilities).replace("{{resources}}", &resources))
}

/// A size as systemd writes it (`512M`, `1G`), in bytes.
pub fn memory_bytes(size: &str) -> Option<u64> {
    let shift = match size.chars().last()? {
        c if c.is_ascii_digit() => 0,
        'K' => 10,
        'M' => 20,
        'G' => 30,
        'T' => 40,
        _ => return None,
    };
    let digits = if shift == 0 { size } else { &size[..size.len() - 1] };
    let unit = 1u64 << shift;
    digits.parse::<u64>().ok()?.checked_mul(unit)
}

/// The haplak-mux that's packaged for an app whose haplak is from crates.io, where each crate has
/// a version of its own. Raise it with haplak-mux's (a test fails until it is).
pub const MUX_VERSION: &str = "0.5.2";

/// The feature that gives the app HTTPS, as cargo is told of it (`haplak/tls`), from the app's
/// `cargo metadata`: by the name the app calls haplak. `None` if it doesn't depend on haplak
/// itself (but on a crate that does, say), and so must turn `tls` on its own way.
pub fn tls_feature(metadata: &serde_json::Value) -> Option<String> {
    let app = metadata["packages"].as_array()?.iter().find(|p| p["id"] == metadata["resolve"]["root"])?;
    let haplak = app["dependencies"].as_array()?.iter().find(|d| d["name"] == "haplak" && d["kind"].is_null())?;
    Some(format!("{}/tls", haplak["rename"].as_str().unwrap_or("haplak")))
}

/// The version in a `Cargo.toml`'s `[package]`.
pub fn cargo_version(cargo_toml: &str) -> Option<String> {
    let mut in_package = false;
    for line in cargo_toml.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package && let Some(v) = line.strip_prefix("version").map(str::trim).and_then(|l| l.strip_prefix('=')) {
            return Some(v.trim().trim_matches('"').to_string());
        }
    }
    None
}

/// What `cargo zigbuild --help` showed, when `haplak package` checks it can build. (Not
/// `--version`, which cargo-zigbuild 0.25 refuses after `zigbuild`.)
#[derive(Debug, PartialEq, Eq)]
pub enum ZigbuildCheck {
    Ok,
    /// Cargo has no `zigbuild` command: cargo-zigbuild isn't installed, or isn't on the PATH.
    Missing,
    /// It ran, and failed: what it printed.
    Failed(String),
}

impl ZigbuildCheck {
    /// From whether the command succeeded, and what it printed (cargo says "no such command"
    /// for a subcommand it can't find).
    pub fn of(success: bool, output: &str) -> ZigbuildCheck {
        match (success, output.contains("no such command")) {
            (true, _) => ZigbuildCheck::Ok,
            (false, true) => ZigbuildCheck::Missing,
            (false, false) => ZigbuildCheck::Failed(output.trim().to_string()),
        }
    }
}

/// What to tell someone building for `target` when the check didn't pass.
pub fn zigbuild_problem(target: &str, check: &ZigbuildCheck) -> Option<String> {
    let install = format!(
        "    cargo install --locked cargo-zigbuild\n    rustup target add {target}\n    pip3 install ziglang     # or Zig from https://ziglang.org/download/"
    );
    match check {
        ZigbuildCheck::Ok => None,
        ZigbuildCheck::Missing => Some(format!(
            "building for {target} needs cargo-zigbuild and Zig, and cargo-zigbuild isn't installed. Install them (once) with:\n\n{install}\n\n\
             then run this again. (haplak never installs anything itself; --binary packages a binary built otherwise.)"
        )),
        ZigbuildCheck::Failed(output) => {
            let said = if output.is_empty() { "    (it printed nothing)".to_string() } else { output.lines().map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n") };
            Some(format!(
                "building for {target} needs cargo-zigbuild and Zig. cargo-zigbuild is installed, but `cargo zigbuild --help` failed:\n\n{said}\n\n\
                 It finds Zig as `zig` on the PATH, or as the ziglang Python package, imported by the `python3` on the PATH \
                 (so not from a virtualenv that isn't active). If either is missing, install it:\n\n{install}\n\n\
                 then run this again."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deploy() -> DeployConfig {
        DeployConfig { hosts: vec!["192.0.2.10".parse().unwrap()], zone: "shop.example".into(), agree_tos: true, ..DeployConfig::default() }
    }

    #[test]
    fn https_by_the_apps_own_name_for_haplak() {
        let app = |dependencies| serde_json::json!({"resolve": {"root": "app"}, "packages": [
            {"id": "haplak", "name": "haplak", "dependencies": []}, {"id": "app", "name": "poll", "dependencies": dependencies}]});
        let (dev, its) = (serde_json::json!({"name": "haplak", "kind": "dev", "rename": null}), |rename: Option<&str>| serde_json::json!({"name": "haplak", "kind": null, "rename": rename}));
        assert_eq!(tls_feature(&app(serde_json::json!([dev, its(None)]))).as_deref(), Some("haplak/tls"));
        assert_eq!(tls_feature(&app(serde_json::json!([its(Some("web"))]))).as_deref(), Some("web/tls"));
        assert_eq!(tls_feature(&app(serde_json::json!([dev]))), None, "only its tests");
        assert_eq!(tls_feature(&serde_json::json!({})), None);
    }

    #[test]
    fn units_by_form_and_package() {
        let mux = unit("shop", &deploy()).unwrap();
        assert!(mux.contains("ExecStart=/usr/bin/shop --config /etc/haplak/shop/config.json"));
        assert!(mux.contains("StateDirectory=haplak/shop\n"));
        assert!(mux.contains("CapabilityBoundingSet=\n") && !mux.contains("CAP_NET_BIND_SERVICE"), "{mux}");
        assert!(mux.contains("After=network-online.target haplak-mux.socket"));
        assert!(mux.contains("CPUWeight=100") && !mux.contains("MemoryMax"));
        let direct = unit("shop", &DeployConfig { form: Form::Direct, ..deploy() }).unwrap();
        assert!(direct.contains("AmbientCapabilities=CAP_NET_BIND_SERVICE"), "{direct}");
        let staging = unit("staging-shop", &DeployConfig { staging: true, staging_memory_max: "512M".into(), ..deploy() }).unwrap();
        assert!(staging.contains("CPUWeight=50\nIOWeight=50\nMemoryHigh=483183819\nMemoryMax=512M"), "{staging}");
        assert!(staging.contains("User=staging-shop"));
        for u in [mux, direct, staging] {
            assert!(!u.contains("{{"), "{u}");
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(memory_bytes("1G"), Some(1 << 30));
        assert_eq!(memory_bytes("512M"), Some(512 << 20));
        assert_eq!(memory_bytes("4096"), Some(4096));
        assert_eq!(memory_bytes("1X"), None);
        assert_eq!(memory_bytes(""), None);
    }

    #[test]
    fn a_package_per_form() {
        let (name, bytes) = app_deb("shop", &deploy(), "0.1.0", "x86_64-unknown-linux-musl", b"binary".to_vec()).unwrap();
        assert_eq!(name, "shop_0.1.0_amd64.deb");
        assert!(bytes.starts_with(b"!<arch>\n"));
        let (name, _) = app_deb("shop", &DeployConfig { staging: true, ..deploy() }, "0.1.0", "aarch64-unknown-linux-musl", vec![]).unwrap();
        assert_eq!(name, "staging-shop_0.1.0_arm64.deb");
        assert!(app_deb("shop", &deploy(), "0.1.0", "x86_64-unknown-linux-gnu", vec![]).unwrap_err().contains("musl"));
        assert_eq!(mux_deb("0.1.0", "x86_64-unknown-linux-musl", vec![]).unwrap().0, "haplak-mux_0.1.0_amd64.deb");
    }

    #[test]
    fn scripts_have_no_placeholders_left() {
        for (name, text) in [("postinst", POSTINST), ("prerm", PRERM), ("postrm", POSTRM)] {
            let filled = text.replace("{{package}}", "shop").replace("{{form}}", "mux");
            assert!(!filled.contains("{{"), "{name}");
            assert!(filled.starts_with("#!/bin/sh\n"), "{name}");
        }
    }

    #[test]
    fn the_version() {
        assert_eq!(cargo_version("[package]\nname = \"shop\"\nversion = \"0.2.1\"\n[dependencies]\nversion = \"9\"\n").as_deref(), Some("0.2.1"));
        assert_eq!(cargo_version("[dependencies]\nversion = \"9\"\n"), None);
    }

    #[test]
    fn a_failed_zigbuild_check_says_why() {
        assert_eq!(ZigbuildCheck::of(true, "Usage: cargo-zigbuild zigbuild [OPTIONS]"), ZigbuildCheck::Ok);
        assert_eq!(zigbuild_problem("x86_64-unknown-linux-musl", &ZigbuildCheck::Ok), None);
        let missing = ZigbuildCheck::of(false, "error: no such command: `zigbuild`\n\nhelp: view all installed commands with `cargo --list`");
        assert_eq!(missing, ZigbuildCheck::Missing);
        let told = zigbuild_problem("x86_64-unknown-linux-musl", &missing).unwrap();
        assert!(told.contains("cargo-zigbuild isn't installed") && told.contains("cargo install --locked cargo-zigbuild"), "{told}");
        // Installed, but failing: its own words, and where Zig is looked for.
        let failed = ZigbuildCheck::of(false, "Error: Failed to find zig\n");
        let told = zigbuild_problem("x86_64-unknown-linux-musl", &failed).unwrap();
        assert!(told.contains("cargo-zigbuild is installed, but") && told.contains("    Error: Failed to find zig"), "{told}");
        assert!(told.contains("`zig` on the PATH") && told.contains("virtualenv"), "{told}");
        assert!(zigbuild_problem("t", &ZigbuildCheck::of(false, "")).unwrap().contains("(it printed nothing)"));
    }
}
