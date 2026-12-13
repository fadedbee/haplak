//! `haplak-mux`'s command line (see the crate's documentation): [`main`] is the binary's
//! whole `main`, so a crate that builds the binary elsewhere (`haplak package --mux`)
//! needs only to call it.

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use crate::core::table::Table;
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
    /// Print the host's firewall (nftables), from the routes.
    Firewall {
        /// Load it now (as root), and keep it for every boot.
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
                println!("{}: {} -> http {}, https {}, dns {}; ports {} to {}: {state}", r.package, r.zone, r.http, show(r.https), show(r.dns), r.block().start, r.block().end - 1);
            }
            if let Err(e) = Table::build(all) {
                println!("these routes conflict: {e}");
            }
            if let Some(why) = serve::refused(&config.state_dir) {
                println!("the running mux refused the last set of routes: {why}");
            }
            Ok(())
        }
        Some(Cmd::Firewall { apply }) => {
            let ruleset = haplak_config::core::firewall::ruleset(&routes::load(&config.routes_dir)?, config.ssh_port);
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

/// Writes the ruleset to `path`, loads it, and has nftables load it at every boot.
fn apply_firewall(path: &std::path::Path, ruleset: &str) -> Result<(), String> {
    let run = |cmd: &str, args: &[&str]| -> Result<(), String> {
        let status = std::process::Command::new(cmd).args(args).status().map_err(|e| format!("{cmd}: {e}"))?;
        if status.success() { Ok(()) } else { Err(format!("{cmd} {} failed ({status})", args.join(" "))) }
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, ruleset).map_err(|e| format!("{}: {e}", path.display()))?;
    let shown = path.display().to_string();
    run("nft", &["-f", &shown])?;
    let conf = std::path::Path::new("/etc/nftables.conf");
    let include = format!("include \"{shown}\"");
    let text = std::fs::read_to_string(conf).unwrap_or_default();
    if !text.contains(&include) {
        std::fs::write(conf, format!("{text}{}{include}\n", if text.is_empty() || text.ends_with('\n') { "" } else { "\n" })).map_err(|e| format!("{}: {e}", conf.display()))?;
    }
    run("systemctl", &["enable", "--quiet", "nftables"])
}
