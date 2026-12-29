//! `haplak-mux`'s command line (see the crate's documentation): [`main`] is the binary's
//! whole `main`, so a crate that builds the binary elsewhere (`haplak package --mux`)
//! needs only to call it.

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use crate::pure::table::Table;
use crate::listeners::Listeners;
use crate::{Mux, MuxConfig, routes, serve};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "haplak-mux", version, about = "Many clustered Haplak apps on one host: forwards ports 443, 80 and 53 to each by name")]
struct Cli {
    /// The config file (JSON); flags given as well override its fields.
    #[arg(long, global = true, value_name = "FILE", default_value = crate::config::CONFIG)]
    config: PathBuf,
    #[command(flatten)]
    flags: MuxConfig,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Say whether a route (an app's new route.json) fits with the host's others: no name
    /// claimed twice, no port blocks overlapping. Packages' install scripts run it.
    Check {
        /// The route.json to check (it replaces the installed route of its package).
        file: PathBuf,
    },
    /// List each route, whether its node answers, and the last set of routes refused.
    Status,
    /// Print the socket unit for the ports the routes claim whole (haplak-mux-ports.socket),
    /// from the routes.
    Ports {
        /// Write it now (as root), start it, and restart haplak-mux to take its sockets, if
        /// it changed; with no port claimed, stop and remove it. Packages' install scripts
        /// run this.
        #[arg(long)]
        apply: bool,
    },
    /// Print the host's firewall rules (for ufw), from the routes.
    Firewall {
        /// Apply them now with ufw (as root), replacing the apps' earlier rules, and turn ufw on.
        #[arg(long)]
        apply: bool,
    },
}

/// Runs the command line, exiting with a message on failure.
pub fn main() {
    if let Err(e) = run() {
        eprintln!("haplak-mux: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).map_err(|e| e.to_string())?;
    let config = MuxConfig::from_matches(&cli.config, &matches)?;
    match cli.cmd {
        None => {
            let mux = Mux::new(config.clone())?;
            let listeners = Listeners::open(&config)?;
            eprintln!("haplak-mux: {} route(s); listening on {}", mux.table().routes().len(), listeners.describe());
            for r in mux.table().routes() {
                eprintln!("haplak-mux: {} ({}{})", r.package, r.zone, r.names.iter().map(|n| format!(", {n}")).collect::<String>());
            }
            if let Some(why) = serve::too_few_files(&config) {
                eprintln!("haplak-mux: {why}");
            }
            tokio::runtime::Runtime::new().map_err(|e| e.to_string())?.block_on(serve::serve(mux, listeners))
        }
        Some(Cmd::Check { file }) => {
            let new = routes::read(&file)?;
            new.check()?;
            let package = new.package.clone();
            Table::build(routes::with(routes::load(&config.routes_dir)?, new)).map_err(|e| format!("{}: {e}", file.display()))?;
            println!("haplak-mux: {package}'s route fits");
            Ok(())
        }
        Some(Cmd::Status) => {
            let all = routes::load(&config.routes_dir)?;
            if all.is_empty() {
                println!("no routes in {}", config.routes_dir.display());
            }
            for r in &all {
                let state = match serve::up(r) {
                    Ok(200) => "up".to_string(),
                    Ok(code) => format!("not up ({code})"),
                    Err(e) => format!("not answering ({e})"),
                };
                let claimed: String = r.ports.iter().map(|(p, a)| format!(", port {p} {a}")).collect();
                println!("{}: {} -> http {}, https {}, dns {}{claimed}; ports {} to {}: {state}", r.package, r.zone, r.http, show(r.https), show(r.dns), r.block().start, r.block().end - 1);
            }
            if let Err(e) = Table::build(all) {
                println!("these routes conflict: {e}");
            }
            if let Some(why) = serve::refused(&config.state_dir) {
                println!("the running mux refused the last set of routes: {why}");
            }
            Ok(())
        }
        Some(Cmd::Ports { apply }) => {
            let table = Table::build(routes::load(&config.routes_dir)?)?;
            let unit = crate::pure::ports::socket_unit(&table.claimed_ports());
            if apply {
                return apply_ports(std::path::Path::new(crate::pure::ports::PATH), unit.as_deref());
            }
            match unit {
                Some(unit) => print!("{unit}"),
                None => eprintln!("haplak-mux: no app here claims a port, so there's no {}", crate::pure::ports::UNIT),
            }
            Ok(())
        }
        Some(Cmd::Firewall { apply }) => {
            let ruleset = haplak_config::pure::firewall::ruleset(&routes::load(&config.routes_dir)?, config.ssh_port);
            if !apply {
                print!("{ruleset}");
                return Ok(());
            }
            let path = serve::firewall_path(&cli.config);
            apply_firewall(&path, &ruleset)
        }
    }
}

fn show(a: Option<std::net::SocketAddr>) -> String {
    a.map(|a| a.to_string()).unwrap_or_else(|| "-".into())
}

/// Writes `unit` at `path` (or removes it, if `None`), starts it, and restarts haplak-mux to
/// take its sockets (systemd passes sockets only to a starting service). Nothing is done if
/// the unit is as it was, so installing a web app doesn't restart the mux.
fn apply_ports(path: &std::path::Path, unit: Option<&str>) -> Result<(), String> {
    use crate::pure::ports::UNIT;
    let before = std::fs::read_to_string(path).ok();
    if before.as_deref() == unit {
        return Ok(());
    }
    let systemctl = |args: &[&str]| -> Result<(), String> {
        let out = std::process::Command::new("systemctl").args(args).output().map_err(|e| format!("systemctl: {e}"))?;
        if out.status.success() { Ok(()) } else { Err(format!("systemctl {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())) }
    };
    // The old sockets close first, so a port no longer claimed is let go.
    if before.is_some() {
        let _ = systemctl(&["disable", "--now", "--quiet", UNIT]);
    }
    match unit {
        Some(text) => {
            std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            systemctl(&["daemon-reload"])?;
            systemctl(&["enable", "--now", "--quiet", UNIT])?;
        }
        None => {
            std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
            systemctl(&["daemon-reload"])?;
        }
    }
    systemctl(&["try-restart", "haplak-mux.service"])
}

/// Applies `ruleset` with ufw: deletes the rules marked as the apps' (`haplak:<package>`), adds
/// the ruleset's, denies everything else arriving, and turns ufw on (it keeps its rules for
/// every boot). Keeps the ruleset at `path`, which tells later installs the firewall is on.
/// Removes the nftables table earlier versions used instead, if it's there.
fn apply_firewall(path: &std::path::Path, ruleset: &str) -> Result<(), String> {
    use haplak_config::pure::firewall;
    let run = |args: &[&str]| -> Result<String, String> {
        let out = std::process::Command::new("ufw").args(args).output().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "ufw isn't installed: apt install ufw".to_string(),
            _ => format!("ufw: {e}"),
        })?;
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if out.status.success() { Ok(said) } else { Err(format!("ufw {} failed: {}", args.join(" "), said.trim())) }
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, ruleset).map_err(|e| format!("{}: {e}", path.display()))?;
    remove_old_nftables();
    for n in firewall::marked(&run(&["status", "numbered"])?, None) {
        run(&["--force", "delete", &n.to_string()])?;
    }
    for rule in firewall::rules_in(ruleset) {
        run(&rule.split(' ').collect::<Vec<_>>())?;
    }
    run(&["default", "deny", "incoming"])?;
    run(&["--force", "enable"]).map(|_| ())
}

/// Deletes the nftables table (`inet haplak`) earlier versions loaded, and its line in
/// `/etc/nftables.conf`, if they're there: they'd drop what ufw lets in.
fn remove_old_nftables() {
    let _ = std::process::Command::new("nft").args(["delete", "table", "inet", "haplak"]).output();
    let conf = std::path::Path::new("/etc/nftables.conf");
    if let Ok(text) = std::fs::read_to_string(conf) {
        let kept: String = text.lines().filter(|l| !(l.contains("/etc/haplak/") && l.contains("firewall.nft"))).map(|l| format!("{l}\n")).collect();
        if kept != text {
            let _ = std::fs::write(conf, kept);
        }
    }
}
