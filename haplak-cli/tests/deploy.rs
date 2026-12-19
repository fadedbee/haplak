//! `haplak deploy init`: it writes `deploy/production/` (or `staging/`) for an app, keeps
//! its secrets, refuses to change what it wrote with other settings, and the `deploy.sh`
//! it writes shows (with `--dry-run`) what it would run on each host. `haplak package`
//! writes a package dpkg can read.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

fn haplak(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_haplak")).args(args).output().expect("the creator runs")
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// An app's directory, with only its `Cargo.toml`.
fn app(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-cli-deploy-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"shop-ch20\"\n\n[[bin]]\nname = \"shop\"\npath = \"src/main.rs\"\n").unwrap();
    dir
}

const HOSTS: [&str; 6] = ["--host", "192.0.2.10", "--host", "198.51.100.20", "--host", "203.0.113.30"];

fn init_without_zone(dir: &std::path::Path, more: &[&str]) -> Output {
    let mut args = vec!["deploy", "init", "--dir", dir.to_str().unwrap()];
    args.extend(HOSTS);
    args.extend(["--agree-tos", "--contact", "mailto:ops@shop.example"]);
    args.extend(more);
    haplak(&args)
}

fn init(dir: &std::path::Path, more: &[&str]) -> Output {
    let mut args = vec!["deploy", "init", "--dir", dir.to_str().unwrap()];
    args.extend(HOSTS);
    args.extend(["--zone", "shop.example", "--agree-tos", "--contact", "mailto:ops@shop.example"]);
    args.extend(more);
    haplak(&args)
}

#[test]
fn deploy_init_writes_the_files_once() {
    let dir = app("once");
    let out = init(&dir, &[]);
    assert!(out.status.success(), "{}", text(&out));
    let deploy = dir.join("deploy/production");
    for f in ["deploy.json", "n0/config.json", "n2/config.json", "deploy.sh", "host.sh", "README.md", ".gitignore", "secret", "node-secret"] {
        assert!(deploy.join(f).exists(), "no deploy/production/{f}");
    }
    let mode = |f: &str| std::fs::metadata(deploy.join(f)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("secret"), mode("node-secret")), (0o600, 0o600));
    assert_eq!(mode("deploy.sh"), 0o755);
    let secret = std::fs::read_to_string(deploy.join("secret")).unwrap();
    assert_eq!(secret.len(), 64);
    assert_ne!(secret, std::fs::read_to_string(deploy.join("node-secret")).unwrap(), "two secrets, not one");

    // Again, with the same settings: nothing changes, the secrets included.
    let again = init(&dir, &[]);
    assert!(again.status.success() && text(&again).contains("up to date"), "{}", text(&again));
    assert_eq!(std::fs::read_to_string(deploy.join("secret")).unwrap(), secret);

    // With others: refused, changing nothing.
    let other = init(&dir, &["--acme", "staging"]);
    assert!(!other.status.success());
    assert!(text(&other).contains("changed nothing"), "{}", text(&other));
    assert!(std::fs::read_to_string(deploy.join("n0/config.json")).unwrap().contains("acme-v02.api.letsencrypt.org"));

    // A staging- package beside it: its own directory, secrets, zone and ports.
    let staging = init_without_zone(&dir, &["--staging"]);
    assert!(staging.status.success(), "{}", text(&staging));
    let config = std::fs::read_to_string(dir.join("deploy/staging/n0/config.json")).unwrap();
    assert!(config.contains("\"zone\": \"staging-shop.example\""), "production's sibling: {config}");
    assert!(config.contains("\"cluster\": \"staging-shop\""), "{config}");
    assert_ne!(std::fs::read_to_string(dir.join("deploy/staging/secret")).unwrap(), secret, "secrets of its own");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn certificates_need_the_terms_agreed() {
    let dir = app("terms");
    let mut args = vec!["deploy", "init", "--dir", dir.to_str().unwrap()];
    args.extend(HOSTS);
    args.extend(["--zone", "shop.example"]);
    let out = haplak(&args);
    assert!(!out.status.success());
    assert!(text(&out).contains("--agree-tos"), "{}", text(&out));
    assert!(!dir.join("deploy").exists(), "nothing written");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deploy_sh_dry_run_shows_each_hosts_commands() {
    let dir = app("dry");
    assert!(init(&dir, &["--host-target", "198.51.100.20=aarch64-unknown-linux-musl"]).status.success());
    let out = Command::new("bash").arg(dir.join("deploy/production/deploy.sh")).arg("--dry-run").arg("1").output().unwrap();
    let shown = text(&out);
    assert!(out.status.success(), "{shown}");
    assert!(shown.contains("+ haplak package \n") || shown.contains("+ haplak package\n"), "{shown}");
    assert!(shown.contains("+ haplak package --mux"), "behind haplak-mux: {shown}");
    assert!(shown.contains("deploy.sh: checking node 1, on 198.51.100.20 (aarch64-unknown-linux-musl)"), "{shown}");
    assert!(shown.contains("+ scp -q deploy/production/host.sh deploy/production/n1/config.json deploy/production/secret"), "{shown}");
    assert!(shown.contains("+ scp -q target/haplak/shop-for-aarch64-unknown-linux-musl.deb 198.51.100.20:.shop-deploy/app.deb"), "{shown}");
    for command in ["check", "install 198.51.100.20"] {
        assert!(shown.contains(&format!("+ ssh -t 198.51.100.20 sudo sh .shop-deploy/host.sh {command}\n")), "{shown}");
    }
    assert!(!shown.contains("node 0") && !shown.contains("node 2"), "node 1 only: {shown}");

    // A wipe's shows its order: node 0 moves, then node 1 is the switch, then node 2.
    let out = Command::new("bash").arg(dir.join("deploy/production/deploy.sh")).args(["wipe", "--dry-run"]).output().unwrap();
    let shown = text(&out);
    assert!(out.status.success(), "{shown}");
    let steps: Vec<&str> = shown.lines().filter_map(|l| l.split_once("host.sh ").map(|(_, c)| c)).filter(|c| !c.starts_with("check") && !c.starts_with("deploy/")).collect();
    assert_eq!(steps, ["contents", "swap 192.0.2.10", "swap 198.51.100.20", "release 192.0.2.10", "release 198.51.100.20", "swap 203.0.113.30", "release", "wait"], "{shown}");
    assert!(!dir.join("deploy/production/wipe").exists(), "it changes nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deploy_sh_takes_nodes_by_name_or_number() {
    let dir = app("names");
    let mut args = vec!["deploy", "init", "--dir", dir.to_str().unwrap(), "--zone", "shop.example", "--acme", "none"];
    args.extend(["--host", "192.0.2.10,ev", "--host", "198.51.100.20,1st", "--host", "203.0.113.30"]);
    let out = haplak(&args);
    assert!(out.status.success(), "{}", text(&out));
    let run = |args: &[&str]| {
        let out = Command::new("bash").arg(dir.join("deploy/production/deploy.sh")).arg("--dry-run").args(args).output().unwrap();
        (out.status.success(), text(&out))
    };
    let deployed = |args: &[&str]| {
        let (ok, shown) = run(args);
        assert!(ok, "{args:?}: {shown}");
        shown.lines().filter_map(|l| l.strip_prefix("deploy.sh: upgrading node ")).map(|l| l.split(" on ").next().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(deployed(&[]), ["0 (ev),", "1 (1st),", "2,"]);
    assert_eq!(deployed(&["ev"]), ["0 (ev),"]);
    assert_eq!(deployed(&["EV"]), ["0 (ev),"]);
    assert_eq!(deployed(&["1st"]), ["1 (1st),"], "a name, though it starts with a digit");
    assert_eq!(deployed(&["2", "0"]), ["2,", "0 (ev),"], "in the order given");
    for (arg, why) in [("ny", "no node ny"), ("3", "no node 3"), ("1a", "no node 1a"), ("08", "no node 08"), ("", "unknown argument"), ("--force", "unknown argument"), ("check", "comes first")] {
        let (ok, shown) = run(&[arg]);
        assert!(!ok && shown.contains(why) && !shown.contains("packaging"), "{arg:?}: {shown}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bad_name_is_refused_before_anything_is_written() {
    let dir = app("bad-name");
    for (host, why) in [("203.0.113.30,www", "already means"), ("203.0.113.30,new_york", "letters, digits"), ("203.0.113.30,EV", "two nodes are named ev")] {
        let out = haplak(&["deploy", "init", "--dir", dir.to_str().unwrap(), "--zone", "shop.example", "--acme", "none", "--host", "192.0.2.10,ev", "--host", "198.51.100.20", "--host", host]);
        assert!(!out.status.success() && text(&out).contains(why), "{host}: {}", text(&out));
        assert!(!dir.join("deploy").exists(), "nothing written");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn package_writes_a_deb_dpkg_reads() {
    if Command::new("dpkg-deb").arg("--version").output().is_err() {
        eprintln!("skipped: no dpkg-deb");
        return;
    }
    let dir = app("package");
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"shop-ch20\"\nversion = \"0.2.0\"\n\n[[bin]]\nname = \"shop\"\npath = \"src/main.rs\"\n").unwrap();
    assert!(init(&dir, &[]).status.success());
    std::fs::write(dir.join("shop-binary"), b"\x7fELF pretend").unwrap();
    let out = haplak(&["package", "--dir", dir.to_str().unwrap(), "--binary", dir.join("shop-binary").to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out));
    let deb = dir.join("target/haplak/shop_0.2.0_amd64.deb");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), format!("x86_64-unknown-linux-musl {}", deb.display()));
    let info = Command::new("dpkg-deb").arg("--info").arg(&deb).output().unwrap();
    let info = String::from_utf8_lossy(&info.stdout);
    assert!(info.contains("Package: shop") && info.contains("Version: 0.2.0") && info.contains("Depends: haplak-mux"), "{info}");
    let unit = Command::new("dpkg-deb").arg("--fsys-tarfile").arg(&deb).output().unwrap();
    assert!(String::from_utf8_lossy(&unit.stdout).contains("ExecStart=/usr/bin/shop --config /etc/haplak/shop/config.json"));
    // Without deploy.json: says what to run first.
    let none = haplak(&["package", "--staging", "--dir", dir.to_str().unwrap(), "--binary", "x"]);
    assert!(text(&none).contains("haplak deploy init --staging"), "{}", text(&none));
    let _ = std::fs::remove_dir_all(&dir);
}
