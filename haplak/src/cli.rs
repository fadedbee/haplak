//! Every app binary's command line, from [`App::run`]:
//!
//! ```text
//! shop --config FILE [flags]            serve (the default)
//! shop cluster-config --dir DIR [--nodes 3] [--base-port 7400] [--http-base 8080]
//! shop verify --config FILE...          the stopped nodes' databases are identical, or which differ
//! shop status --config FILE             the node's state and last applied slot (from its /up)
//! shop check-upgrade --config FILE      what would happen to the node's data if this program replaced the one it runs
//! shop route --config FILE              the node's route.json, for haplak-mux
//! shop console --config FILE [COMMAND]  looks at the stopped node's data (haplak_db::console)
//! shop --config FILE [flags] show-config  the config the node would run with, as JSON
//! shop export ... / shop import ...     with the `export` feature
//! ```

use crate::app::{App, Context, Result};
use crate::config::Config;
use clap::parser::ValueSource;
use clap::{ArgMatches, Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use haplak_config::DevConfig;
use haplak_db::Models;
use haplak_db::console::{Console, File, file_inventory};
use haplak_db::pure::console::{Command as Ask, parse};
use haplak_db::pure::store::Snapshot;
use haplak_db::pure::upgrade::{Inventory, Verdict, judge, verdict};
use std::io::{BufRead, ErrorKind, IsTerminal, Read, Write};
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
    /// Say what would happen to the node's data if this program replaced the one it runs:
    /// kept, migrated or refused. It changes nothing. The node is asked if it's running, else
    /// its database file is read. It exits with 0 (kept), 5 (kept, and still being migrated), 10
    /// (it will be migrated), 20 (refused: this program can't use it), or 30 (it can't tell).
    CheckUpgrade(CheckUpgradeArgs),
    /// Print the node's route for haplak-mux (its `route.json`): its zone, names and
    /// ports, from its config. Nothing secret is in it.
    Route,
    /// Print the config the node would run with, as JSON: the file, the flags given
    /// before `show-config` over it, and every default (the app's settings included).
    ShowConfig,
    /// Look at a stopped node's data, at a prompt or with one command (`help` lists them).
    /// It only reads.
    Console(ConsoleArgs),
    /// Export a stopped node's database (JSON, MariaDB or PostgreSQL).
    #[cfg(feature = "export")]
    Export(haplak_export::cli::ExportArgs),
    /// Restore a JSON export into a new, empty cluster, through this node.
    #[cfg(feature = "export")]
    Import(haplak_export::cli::ImportArgs),
}

#[derive(Args)]
struct CheckUpgradeArgs {
    /// Print what was found as JSON.
    #[arg(long)]
    json: bool,
    /// Instead, print what the node holds: how many rows each model has.
    #[arg(long, conflicts_with = "json")]
    contents: bool,
}

#[derive(Args)]
struct ConsoleArgs {
    /// Show the fields marked `#[export(skip)]` too (those marked `#[secret]` never are).
    #[arg(long)]
    show_hidden: bool,
    /// Answer as JSON, for `jq` (only `log` can).
    #[arg(long)]
    json: bool,
    /// One command to answer, such as `last 20 Order`, instead of a prompt. Quote a query
    /// whole, so the shell keeps its quotes and `*`: `'select * FROM Order WHERE note = "gift"'`.
    #[arg(value_name = "COMMAND", allow_negative_numbers = true)]
    command: Vec<String>,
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
                tokio::select! {
                    () = stopping() => {}
                    // Its data would only get older: better to exit, for DNS and haplak-mux to
                    // send visitors elsewhere, and for systemd to try again.
                    why = running.failed() => {
                        eprintln!("{bin}: n{id} has stopped: {why}");
                        std::process::exit(1);
                    }
                }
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
            let config = shown(effective(settings, one("show-config")?, &matches)?);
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
        Some(Cmd::CheckUpgrade(args)) => {
            let config = Config::from_matches(one("check-upgrade")?, &matches)?;
            std::process::exit(if args.contents { contents(&config) } else { check_upgrade(&config, &app.models()?, args.json) });
        }
        Some(Cmd::Console(args)) => {
            let config = Config::from_matches(one("console")?, &matches)?;
            let (models, file) = (app.models()?, File::open(&config.db.path)?);
            let mut console = Console::new(&models, file.snapshot()).show_hidden(args.show_hidden).crate_path("haplak::db");
            if let Some(dir) = &config.node.data_dir {
                console = console.log_dir(dir);
            }
            let mut out = std::io::stdout().lock();
            let done = if args.command.is_empty() {
                let input = std::io::stdin().lock();
                let prompt = input.is_terminal().then(|| format!("{bin}> "));
                prompt_loop(&console, input, &mut out, prompt.as_deref())
            } else {
                let mut words = args.command.clone();
                if args.json {
                    words.push("--json".into());
                }
                match parse(&typed(&words))? {
                    Some(command) => writeln!(out, "{}", console.answer(&command)?),
                    None => Ok(()),
                }
            };
            match done {
                // Whatever read the answers (`head`, say) has had enough.
                Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
                done => Ok(done?),
            }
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
/// `config` as `show-config` prints it: with the defaults that are `None` until given (so that
/// a flag's default doesn't override the file's value) filled in, as the node would take them.
fn shown(mut config: Config) -> Config {
    config.rehome.get_or_insert_with(Default::default);
    config
}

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

/// The console's command, from words the shell has taken the quotes off: one with spaces in it
/// gets them back. A query (`select`, `explain` or `rust`) is the rest of the line as written,
/// so it is passed as it is.
fn typed(words: &[String]) -> String {
    let first = words.first().and_then(|w| w.split_whitespace().next()).unwrap_or_default().to_lowercase();
    if ["select", "explain", "rust"].contains(&first.as_str()) {
        return words.join(" ");
    }
    let word = |w: &String| if w.contains(char::is_whitespace) && !w.contains('"') { format!("\"{w}\"") } else { w.clone() };
    words.iter().map(word).collect::<Vec<_>>().join(" ")
}

/// Answers each line of `input`, until `quit` or its end. `prompt` is written before each, for
/// a person.
fn prompt_loop<S: Snapshot>(console: &Console<S>, input: impl BufRead, out: &mut impl Write, prompt: Option<&str>) -> std::io::Result<()> {
    if prompt.is_some() {
        writeln!(out, "Reading only. Type help for the commands.")?;
    }
    let ask = |out: &mut dyn Write| prompt.map_or(Ok(()), |p| write!(out, "{p}").and_then(|()| out.flush()));
    ask(out)?;
    for line in input.lines() {
        match parse(&line?) {
            Ok(Some(Ask::Quit)) => return Ok(()),
            Ok(Some(command)) => writeln!(out, "{}", console.answer(&command).unwrap_or_else(|e| e))?,
            Ok(None) => {}
            Err(e) => writeln!(out, "{e}")?,
        }
        ask(out)?;
    }
    // Ctrl-D leaves the cursor after the prompt.
    if prompt.is_some() { writeln!(out) } else { Ok(()) }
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
    dev.check()?;
    let dir = args.dir.to_string_lossy().into_owned();
    let mut layout = haplak_config::dev_layout(&dev, &dir, args.cluster.as_deref().unwrap_or(bin));
    // An app without email has no such setting.
    layout.print_mail_text &= cfg!(feature = "mail");
    if cfg!(feature = "mail") && !dev.is_private() && dev.print_mail_text.is_none() {
        println!("emails' text won't be printed, as other machines can reach {}", dev.host);
    }
    let configs = haplak_config::configs(&layout);
    let mut differ = Vec::new();
    let mut upgrade = Vec::new();
    for (name, json) in &configs {
        // Every config is a node's config, or this would be a bug.
        serde_json::from_value::<Config>(json.clone()).map_err(|e| format!("{name}: {e}"))?;
        let path = args.dir.join(name);
        if let Ok(text) = std::fs::read_to_string(&path)
            && let found = serde_json::from_str::<serde_json::Value>(&text).ok()
            && found.as_ref() != Some(json)
        {
            // Written before configs had `rehome`, say, and otherwise the same: it's added.
            match found.map(|f| with_new_settings(f, json)) {
                Some((f, added)) if f == *json => upgrade.push((path, added)),
                _ => differ.push(path.display().to_string()),
            }
        }
    }
    if !differ.is_empty() {
        return Err(format!("{} differ from what cluster-config would write now (other settings?): changed nothing; delete {} to start again", differ.join(", "), args.dir.display()).into());
    }
    std::fs::create_dir_all(&args.dir)?;
    for (name, json) in &configs {
        let path = args.dir.join(name);
        if let Some((_, added)) = upgrade.iter().find(|(p, _)| *p == path) {
            std::fs::write(&path, serde_json::to_string_pretty(json)? + "\n")?;
            println!("added {} to {}", added.join(", "), path.display());
        } else if !path.exists() {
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

/// The settings `cluster-config` has come to write since it first did.
const NEW_SETTINGS: [&str; 3] = ["rehome", "mail", "auth"];

/// `found` with those of [`NEW_SETTINGS`] it lacks, as `wanted` has them, and which they were:
/// for configs written before `cluster-config` wrote them.
fn with_new_settings(mut found: serde_json::Value, wanted: &serde_json::Value) -> (serde_json::Value, Vec<&'static str>) {
    let mut added = Vec::new();
    if let Some(object) = found.as_object_mut() {
        for name in NEW_SETTINGS {
            if let Some(value) = wanted.get(name)
                && !object.contains_key(name)
            {
                object.insert(name.into(), value.clone());
                added.push(name);
            }
        }
    }
    (found, added)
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

/// Where this machine reaches the node's plain HTTP: over a loopback address, if it listens on
/// every address.
fn local_addr(config: &Config) -> SocketAddr {
    let mut addr = config.http;
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() { std::net::Ipv4Addr::LOCALHOST.into() } else { std::net::Ipv6Addr::LOCALHOST.into() });
    }
    addr
}

/// `check-upgrade`'s exit code when the node can't be asked.
const CANNOT_TELL: i32 = 30;

/// `check-upgrade --contents`: how many rows the node holds of each model, and its exit code.
fn contents(config: &Config) -> i32 {
    let id = config.node.id;
    match node_inventory(config) {
        Ok(None) => println!("n{id}: it has no data yet"),
        Ok(Some(inventory)) if inventory.models.is_empty() => println!("n{id}: its data is in another format, so its rows can't be counted"),
        Ok(Some(inventory)) => {
            println!("n{id} holds:");
            for m in inventory.models.values().filter(|m| m.rows > 0) {
                println!("    {}: {} row{}", m.definition.name, m.rows, if m.rows == 1 { "" } else { "s" });
            }
        }
        Err(why) => {
            println!("n{id}: {why}");
            return CANNOT_TELL;
        }
    }
    0
}

/// `check-upgrade`: prints what would happen to the node's data, and the exit code that says so.
fn check_upgrade(config: &Config, models: &Models, json: bool) -> i32 {
    let id = config.node.id;
    let (verdict, found, code) = match models.check_references().map_err(|e| e.to_string()).map(|()| node_inventory(config)) {
        Err(e) => ("refuse", vec![e], 20),
        Ok(Err(why)) => ("cannot-tell", vec![why], CANNOT_TELL),
        Ok(Ok(None)) => ("keep", vec!["it has no data yet".into()], 0),
        Ok(Ok(Some(inventory))) => {
            let found = judge(&inventory, models.code());
            let (name, code) = match verdict(&found) {
                Verdict::Keep => ("keep", 0),
                Verdict::Migrating => ("migrating", 5),
                Verdict::Migrate => ("migrate", 10),
                Verdict::Refuse => ("refuse", 20),
            };
            (name, found.iter().map(ToString::to_string).collect(), code)
        }
    };
    if json {
        println!("{}", serde_json::json!({ "node": id, "verdict": verdict, "found": found }));
        return code;
    }
    let says = match verdict {
        "keep" => "its data is kept",
        "migrating" => "its data is kept, and a migration is still in progress",
        "migrate" => "its data is kept, and will be migrated (after which the older program can't be used)",
        "refuse" => "this program can't use its data",
        _ => "can't tell what would happen to its data",
    };
    println!("n{id}: {says}");
    for line in found.iter().flat_map(|f| f.lines()) {
        println!("    {line}");
    }
    code
}

/// What the node holds: as it says itself if it's running, else as its file has it (`None`: it
/// has none).
fn node_inventory(config: &Config) -> Result<Option<Inventory>, String> {
    match get(local_addr(config), crate::up::HOLDS, config.proxy_protocol) {
        Ok((200, body)) => Inventory::parse(&body).map(Some),
        Ok((code, _)) => Err(format!("the program running there is too old to say what it holds (it answered {code})")),
        // Not running, or not serving yet: then the file is in use, and can't be read.
        Err(_) if config.db.path.exists() => file_inventory(&config.db.path).map(Some),
        Err(_) => Ok(None),
    }
}

/// `status`: asks the node's `/up` (over a loopback address, so it answers with its figures)
/// and prints them. Whether the node is up.
fn status(config: &Config) -> Result<bool> {
    let id = config.node.id;
    let addr = local_addr(config);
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
        stream.write_all(&haplak_config::pure::proxy::encode_local())?;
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

    #[test]
    fn the_console_takes_a_command_or_reads_them() {
        let m = Cli::command().try_get_matches_from(["shop", "console", "get", "Reading", "-5", "--config", "a.json", "--show-hidden"]).unwrap();
        let cli = Cli::from_arg_matches(&m).unwrap();
        let Some(Cmd::Console(args)) = cli.cmd else { panic!("not console") };
        assert!(args.show_hidden && !args.json && cli.config == [PathBuf::from("a.json")]);
        assert_eq!(typed(&args.command), "get Reading -5");
        let m = Cli::command().try_get_matches_from(["shop", "console", "log", "2", "--json", "--config", "a.json"]).unwrap();
        let Some(Cmd::Console(args)) = Cli::from_arg_matches(&m).unwrap().cmd else { panic!("not console") };
        assert!(args.json && args.command == ["log", "2"]);
        assert_eq!(typed(&["get".into(), "Product".into(), "a cosy".into()]), "get Product \"a cosy\"");
        let query = r#"select * FROM Order WHERE note = "gift""#;
        assert_eq!(typed(&[query.into()]), query, "a query quoted whole is as written");
        assert_eq!(typed(&["SELECT".into(), "COUNT(*) FROM Order".into()]), "SELECT COUNT(*) FROM Order");

        let (models, store) = (haplak_db::Models::new(), haplak_db::pure::memstore::MemStore::default());
        let console = Console::new(&models, &store);
        let run = |input: &str, prompt: Option<&str>| {
            let mut out = Vec::new();
            prompt_loop(&console, input.as_bytes(), &mut out, prompt).unwrap();
            String::from_utf8(out).unwrap()
        };
        let said = run("dance\n\nget Order 1\nquit\ntables\n", None);
        assert_eq!(said.lines().count(), 2, "an error doesn't end it, and quit does: {said}");
        assert!(run("", Some("shop> ")).ends_with("shop> \n"));
    }

    #[test]
    fn show_config_shows_rehome_when_unset() {
        let parse = |args: &[&str]| Config::from_arg_matches(&Config::command().get_matches_from(args)).unwrap();
        let config = parse(&["app"]);
        assert_eq!(config.rehome, None);
        assert_eq!(serde_json::to_value(shown(config)).unwrap()["rehome"], "auto");
        let off = parse(&["app", "--rehome", "false"]);
        assert_eq!(serde_json::to_value(shown(off)).unwrap()["rehome"], false);
    }

    #[test]
    fn a_config_written_before_a_setting_gets_it() {
        let wanted = serde_json::json!({"http": "127.0.0.1:8081", "rehome": ["127.0.0.1:8080", "127.0.0.1:8081"], "mail": {"print_text": true}});
        assert_eq!(with_new_settings(serde_json::json!({"http": "127.0.0.1:8081"}), &wanted), (wanted.clone(), vec!["rehome", "mail"]));
        let mut before_mail = wanted.clone();
        before_mail.as_object_mut().unwrap().remove("mail");
        assert_eq!(with_new_settings(before_mail, &wanted), (wanted.clone(), vec!["mail"]));
        // One that says otherwise keeps what it says (and so differs).
        let off = serde_json::json!({"http": "127.0.0.1:8081", "rehome": false, "mail": {}});
        assert_eq!(with_new_settings(off.clone(), &wanted), (off, vec![]));
    }
}
