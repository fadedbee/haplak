//! Every app binary's command line, from [`App::run`]:
//!
//! ```text
//! shop --config FILE [flags]            serve (the default)
//! shop cluster-config --dir DIR [--nodes 3] [--base-port 7400] [--http-base 8080]
//! shop verify --config FILE...          the stopped nodes' databases are identical, or which differ
//! shop status --config FILE             the node's state and last applied slot (from its /up)
//! shop route --config FILE              the node's route.json, for haplak-mux
//! shop --config FILE [flags] show-config  the config the node would run with, as JSON
//! shop export ... / shop import ...     with the `export` feature
//! ```

use crate::app::{App, Context, Result};
use crate::config::Config;
use clap::parser::ValueSource;
use clap::{ArgMatches, Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use haplak_config::DevConfig;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Parser)]
#[command(about = "A Haplak app: serves one node of its cluster, or runs a subcommand")]
struct Cli {
    /// A node's config file (JSON); flags given as well override its fields. `verify`
    /// takes one per node.
    #[arg(long, global = true, value_name = "FILE")]
    config: Vec<PathBuf>,
    #[command(flatten)]
    flags: Config,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write a config per node, and the cluster's secrets, for a cluster on this machine.
    ClusterConfig(ClusterConfigArgs),
    /// Say whether stopped nodes' databases are identical (one --config per node).
    Verify,
    /// Show the node's state and last applied slot, from its /up.
    Status,
    /// Print the node's route for haplak-mux (its `route.json`): its zone, names and
    /// ports, from its config. Nothing secret is in it.
    Route,
    /// Print the config the node would run with, as JSON: the file, the flags given
    /// before `show-config` over it, and every default (the app's settings included).
    ShowConfig,
    /// Export a stopped node's database (JSON, MariaDB or PostgreSQL).
    #[cfg(feature = "export")]
    Export(haplak_export::cli::ExportArgs),
    /// Restore a JSON export into a new, empty cluster, through this node.
    #[cfg(feature = "export")]
    Import(haplak_export::cli::ImportArgs),
}

#[derive(Args)]
struct ClusterConfigArgs {
    /// Where to write the configs (`n0.json`...) and the secrets.
    #[arg(long, value_name = "DIR")]
    dir: PathBuf,
    /// The cluster's settings, if this file exists; flags given override its fields.
    #[arg(long, value_name = "FILE", default_value = "dev.json")]
    dev_config: PathBuf,
    /// The cluster's name [default: the app's binary's name].
    #[arg(long)]
    cluster: Option<String>,
    #[command(flatten)]
    dev: DevConfig,
}

pub(crate) fn run(app: App, router: impl FnOnce(&Context) -> Result<axum::Router, String>) -> Result<()> {
    let bin = std::env::args().next().map(|a| Path::new(&a).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(a)).unwrap_or_else(|| "app".into());
    // An error is shown as a message (`shop: ...`), not as `main`'s `Debug` would.
    if let Err(e) = command(app, router, &bin) {
        eprintln!("{bin}: {e}");
        std::process::exit(1);
    }
    Ok(())
}

fn command(app: App, router: impl FnOnce(&Context) -> Result<axum::Router, String>, bin: &str) -> Result<()> {
    let bin = bin.to_string();
    let name: &'static str = Box::leak(bin.clone().into_boxed_str()); // once per process
    let settings = app.settings_type();
    let mut cmd = Cli::command().name(name);
    if let Some(s) = settings {
        // The settings struct's doc comment would replace the binary's own description.
        let (about, long_about) = (cmd.get_about().cloned(), cmd.get_long_about().cloned());
        cmd = (s.augment)(cmd);
        cmd = match about {
            Some(about) => cmd.about(about),
            None => cmd.about(None::<&str>),
        };
        cmd = match long_about {
            Some(long) => cmd.long_about(long),
            None => cmd.long_about(None::<&str>),
        };
    }
    let matches = cmd.get_matches();
    let cli = Cli::from_arg_matches(&matches)?;
    let one = |what: &str| -> Result<Option<&Path>> {
        match cli.config.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(one.as_path())),
            _ => Err(format!("{what} takes one --config").into()),
        }
    };
    match &cli.cmd {
        None => {
            let config = effective(settings, one("serving")?, &matches)?;
            tokio::runtime::Runtime::new()?.block_on(async {
                let running = app.start(config, router).await?;
                let id = running.context.node;
                println!("n{id}: serving {}", running.url());
                stopping().await;
                running.stop().await?;
                println!("n{id}: stopped");
                Ok(())
            })
        }
        Some(Cmd::ClusterConfig(args)) => {
            let sub = matches.subcommand_matches("cluster-config").expect("cluster-config's matches");
            cluster_config(args, sub, &bin)
        }
        Some(Cmd::Verify) => {
            if cli.config.is_empty() {
                return Err("verify needs a --config per node".into());
            }
            let paths = cli.config.iter().map(|c| Config::load(c).map(|c| c.db.path)).collect::<Result<Vec<_>, _>>()?;
            let verified = haplak_db::verify(&paths)?;
            println!("{}", verified.report());
            if !verified.agree() {
                std::process::exit(1);
            }
            Ok(())
        }
        Some(Cmd::ShowConfig) => {
            let config = effective(settings, one("show-config")?, &matches)?;
            println!("{}", serde_json::to_string_pretty(&config)?);
            Ok(())
        }
        Some(Cmd::Route) => {
            let config = Config::from_matches(one("route")?, &matches)?;
            let route = haplak_config::RouteConfig::of_config(&serde_json::to_value(&config)?)?;
            println!("{}", serde_json::to_string_pretty(&route)?);
            Ok(())
        }
        Some(Cmd::Status) => {
            let config = Config::from_matches(one("status")?, &matches)?;
            if !status(&config)? {
                std::process::exit(1);
            }
            Ok(())
        }
        #[cfg(feature = "export")]
        Some(Cmd::Export(e)) => {
            let config = Config::from_matches(one("export")?, &matches)?;
            let done = haplak_export::cli::export(e, &config.node, &config.db, &app.models()?)?;
            eprintln!("{}", haplak_export::cli::report(&done));
            Ok(())
        }
        #[cfg(feature = "export")]
        Some(Cmd::Import(i)) => {
            let config = Config::from_matches(one("import")?, &matches)?;
            let db = haplak_db::Database::open(haplak_consensus::spawn(config.node)?, app.models()?, config.db)?;
            let done = haplak_export::cli::import(i, &db);
            db.shutdown()?;
            eprintln!("{}", haplak_export::cli::import_report(&done?));
            Ok(())
        }
    }
}

/// The node's config: the file (if given), the flags given over it, and the app's settings
/// (its `"app"` object, with the settings flags given over it, and their defaults).
fn effective(settings: Option<crate::app::SettingsType>, file: Option<&Path>, matches: &ArgMatches) -> Result<Config> {
    let mut config = Config::from_matches(file, matches)?;
    let Some(s) = settings else {
        if !config.app.is_null() {
            return Err("the config has an \"app\" object, but the app has no settings (App::settings)".into());
        }
        return Ok(config);
    };
    let flags = (s.parse)(matches)?;
    let ids: Vec<String> = (s.augment)(clap::Command::new("settings")).get_arguments().map(|a| a.get_id().to_string()).collect();
    for id in ids.iter().filter(|id| matches.value_source(id) == Some(ValueSource::CommandLine)) {
        haplak_config::overlay(&mut config.app, &[id], flags.get(id).cloned().unwrap_or_default());
    }
    config.app = (s.complete)(&config.app).map_err(|e| match file {
        Some(file) => format!("{}: {e}", file.display()),
        None => e,
    })?;
    Ok(config)
}

/// Ctrl-C or SIGTERM.
async fn stopping() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("a SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

/// `cluster-config`: every node's config and the secrets, written into `--dir` unless there;
/// an existing config that differs from what would be written stops it, changing nothing.
fn cluster_config(args: &ClusterConfigArgs, matches: &ArgMatches, bin: &str) -> Result<()> {
    let dev = dev_config(args, matches)?;
    haplak_config::node_count_problem(dev.nodes)?;
    let dir = args.dir.to_string_lossy().into_owned();
    let layout = haplak_config::dev_layout(&dev, &dir, args.cluster.as_deref().unwrap_or(bin));
    let configs = haplak_config::configs(&layout);
    let mut differ = Vec::new();
    for (name, json) in &configs {
        // Every config is a node's config, or this would be a bug.
        serde_json::from_value::<Config>(json.clone()).map_err(|e| format!("{name}: {e}"))?;
        let path = args.dir.join(name);
        if let Ok(text) = std::fs::read_to_string(&path)
            && serde_json::from_str::<serde_json::Value>(&text).ok().as_ref() != Some(json)
        {
            differ.push(path.display().to_string());
        }
    }
    if !differ.is_empty() {
        return Err(format!("{} differ from what cluster-config would write now (other settings?): changed nothing; delete {} to start again", differ.join(", "), args.dir.display()).into());
    }
    std::fs::create_dir_all(&args.dir)?;
    for (name, json) in &configs {
        let path = args.dir.join(name);
        if !path.exists() {
            std::fs::write(&path, serde_json::to_string_pretty(json)? + "\n")?;
            println!("wrote {}", path.display());
        }
    }
    for secret in [&layout.secret_file, &layout.node_secret_file] {
        let path = Path::new(secret);
        if !path.exists() {
            write_private(path, &haplak_config::new_secret()?)?;
            println!("wrote {} (mode 0600)", path.display());
        }
    }
    Ok(())
}

/// `dev.json` if it exists, then the flags given on the command line over it.
fn dev_config(args: &ClusterConfigArgs, matches: &ArgMatches) -> Result<DevConfig> {
    let Ok(text) = std::fs::read_to_string(&args.dev_config) else { return Ok(args.dev.clone()) };
    let mut json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", args.dev_config.display()))?;
    let flags = serde_json::to_value(&args.dev)?;
    let cmd = DevConfig::augment_args(clap::Command::new("dev"));
    for id in cmd.get_arguments().map(|a| a.get_id().as_str()) {
        if matches.value_source(id) == Some(ValueSource::CommandLine) {
            haplak_config::overlay(&mut json, &[id], flags[id].clone());
        }
    }
    Ok(serde_json::from_value(json).map_err(|e| format!("{}: {e}", args.dev_config.display()))?)
}

/// Writes a file only its owner may read.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

/// `status`: asks the node's `/up` (over a loopback address, so it answers with its figures)
/// and prints them. Whether the node is up.
fn status(config: &Config) -> Result<bool> {
    let id = config.node.id;
    let mut addr = config.http;
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() { std::net::Ipv4Addr::LOCALHOST.into() } else { std::net::Ipv6Addr::LOCALHOST.into() });
    }
    match get(addr, crate::up::PATH, config.proxy_protocol) {
        Ok((code, body)) => {
            let shown = serde_json::from_str::<serde_json::Value>(&body).map(|v| serde_json::to_string_pretty(&v).unwrap_or(body.clone())).unwrap_or(body);
            println!("n{id}: {} ({code})\n{shown}", if code == 200 { "up" } else { "not up" });
            Ok(code == 200)
        }
        Err(e) => {
            println!("n{id}: not running ({addr}: {e})");
            Ok(false)
        }
    }
}

/// A plain HTTP GET: the status code and the body. With `proxy`, the request starts with a
/// PROXY protocol `LOCAL` header, as a node behind haplak-mux expects (`LOCAL`: the
/// connection's own address, loopback, is the client's).
fn get(addr: SocketAddr, path: &str, proxy: bool) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    if proxy {
        stream.write_all(&haplak_config::core::proxy::encode_local())?;
    }
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let code = response.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| std::io::Error::other("not an HTTP response"))?;
    let body = response.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    Ok((code, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_parses() {
        Cli::command().debug_assert();
        let m = Cli::command().try_get_matches_from(["shop", "verify", "--config", "a.json", "--config", "b.json"]).unwrap();
        assert_eq!(Cli::from_arg_matches(&m).unwrap().config, [PathBuf::from("a.json"), PathBuf::from("b.json")]);
        let m = Cli::command().try_get_matches_from(["shop", "--config", "a.json", "status"]).unwrap();
        assert_eq!(Cli::from_arg_matches(&m).unwrap().config, [PathBuf::from("a.json")]);
    }
}
