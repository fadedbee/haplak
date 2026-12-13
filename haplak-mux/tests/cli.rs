//! `haplak-mux check`, `firewall` and `status`, as packages' install scripts and operators
//! run them.

use haplak_config::{Form, RouteConfig};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn mux(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_haplak-mux"))
        .args(["--config", dir.join("absent.json").to_str().unwrap(), "--routes-dir", dir.join("routes").to_str().unwrap(), "--state-dir", dir.join("state").to_str().unwrap()])
        .args(args)
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn route(package: &str, zone: &str, base: u16) -> RouteConfig {
    let local = |n: u16| format!("127.0.0.1:{}", base + n).parse().unwrap();
    RouteConfig { package: package.into(), form: Form::Mux, zone: zone.into(), names: vec![], port_base: base, http: local(1), https: Some(local(2)), dns: Some(local(3)), peers: vec!["192.0.2.10".parse().unwrap(), "192.0.2.20".parse().unwrap()] }
}

fn write(path: &Path, r: &RouteConfig) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_string_pretty(r).unwrap()).unwrap();
}

fn dir(what: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("haplak-mux-cli-{what}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("routes/haplak-mux")).unwrap(); // its own, without a route
    d
}

#[test]
fn check_refuses_a_name_already_taken() {
    let d = dir("check");
    write(&d.join("routes/shop/route.json"), &route("shop", "shop.example.com", 21470));
    write(&d.join("new/route.json"), &route("blog", "blog.example.org", 30000));
    let ok = mux(&d, &["check", d.join("new/route.json").to_str().unwrap()]);
    assert!(ok.status.success() && text(&ok).contains("blog's route fits"), "{}", text(&ok));
    // A typo: blog's zone is shop's.
    write(&d.join("new/route.json"), &route("blog", "shop.example.com", 30000));
    let typo = mux(&d, &["check", d.join("new/route.json").to_str().unwrap()]);
    assert!(!typo.status.success() && text(&typo).contains("blog's zone shop.example.com and shop's zone shop.example.com overlap"), "{}", text(&typo));
    // A new version of an installed package replaces its route.
    write(&d.join("new/route.json"), &route("shop", "shop.example.com", 21470));
    assert!(mux(&d, &["check", d.join("new/route.json").to_str().unwrap()]).status.success());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_firewall_and_the_status() {
    let d = dir("firewall");
    write(&d.join("routes/shop/route.json"), &route("shop", "shop.example.com", 21470));
    let out = mux(&d, &["firewall"]);
    let nft = text(&out);
    assert!(out.status.success(), "{nft}");
    assert!(nft.contains("ip saddr @peers0_4 meta l4proto { tcp, udp } th dport 21470 accept"), "{nft}");
    assert!(nft.contains("elements = { 192.0.2.10, 192.0.2.20 }"), "{nft}");
    let status = text(&mux(&d, &["status"]));
    assert!(status.contains("shop: shop.example.com -> http 127.0.0.1:21471") && status.contains("not answering"), "{status}");
    std::fs::create_dir_all(d.join("state")).unwrap();
    std::fs::write(d.join("state/refused"), "blog claims www.example.org, which is shop's\n").unwrap();
    assert!(text(&mux(&d, &["status"])).contains("refused the last set of routes: blog claims"));
    let _ = std::fs::remove_dir_all(&d);
}
