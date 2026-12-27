//! One node's config: a JSON file (`--config n0.json`), and the same fields as flags. Each
//! flag given on the command line overrides its field in the file; defaults never do.

use crate::core::places;
use crate::core::rehome::RehomeSetting;
use clap::parser::ValueSource;
use clap::{ArgMatches, Args, Command, FromArgMatches};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// One node's config. Its JSON is the demo app's config file's, field for field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Args)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The node and its peers (QuePaxa's config).
    #[command(flatten)]
    #[serde(default)]
    pub node: haplak_consensus::NodeConfig,
    /// The database file and its timings.
    #[command(flatten)]
    #[serde(default)]
    pub db: haplak_db::DbConfig,
    /// Where to serve the pages.
    #[arg(long, value_name = "HOST:PORT", default_value = "127.0.0.1:8080")]
    pub http: SocketAddr,
    /// A file holding the secret every node signs cookies and forms with (the same file on
    /// every node).
    #[arg(long = "app-secret-file", id = "app_secret_file", value_name = "PATH", default_value = "secret")]
    pub secret_file: PathBuf,
    /// The site's address, for links in emails (`https://shop.example.com`); without it, the
    /// address a request came to.
    #[arg(long, value_name = "URL")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Every HTTP and HTTPS connection starts with a PROXY protocol v2 header giving the
    /// client's address, as haplak-mux sends; a connection without one is refused. For a
    /// node behind haplak-mux only: anyone who can reach its ports could claim any address.
    #[arg(long)]
    #[serde(default)]
    pub proxy_protocol: bool,
    /// Whether a live page whose node has gone may move to another node: `auto` (with the
    /// cluster's DNS and `tls`), `true` (with the cluster's DNS, with or without HTTPS),
    /// `false`, or every node's HOST:PORT, separated by commas (a cluster on one machine; a
    /// list in the file) [default: auto].
    #[arg(long, value_name = "auto|true|false|HOST:PORT,...")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rehome: Option<RehomeSetting>,
    /// Where emails go: without `smtp_host`, to each node's journal (standard error).
    #[cfg(feature = "mail")]
    #[command(flatten)]
    #[serde(default)]
    pub mail: haplak_mail::MailConfig,
    /// Where to serve HTTPS, with `tls` [default: [::]:443, every address]. The `http`
    /// address then only sends visitors there (and answers `/up`).
    // `[::]` in the help text above is an address, not a doc link.
    #[allow(rustdoc::broken_intra_doc_links)]
    #[cfg(feature = "tls")]
    #[arg(long, value_name = "HOST:PORT")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<SocketAddr>,
    /// HTTPS, with a certificate from an ACME server (Let's Encrypt): served only when
    /// present (`--tls`, or a `"tls"` object). It needs the cluster's DNS (`node.dns`).
    #[cfg(feature = "tls")]
    #[command(flatten)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<haplak_tls::TlsConfig>,
    /// Public TCP ports the app serves whole, beside HTTP, HTTPS and DNS (a mail server's 25,
    /// 587 and others), each with where to serve it: behind haplak-mux a loopback port it
    /// forwards to (connections then start with a PROXY header, as `proxy_protocol` says);
    /// in direct form the port itself. `haplak deploy init --ports` writes it; apps find
    /// their addresses with [`Config::port_addr`].
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ports: BTreeMap<u16, SocketAddr>,
    /// The app's own settings (see [`App::settings`](crate::App::settings)): its flags
    /// are the app's, and in the file they're this object's fields.
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub app: Value,
}

/// The HTTPS address when `https` isn't given.
#[cfg(feature = "tls")]
pub const DEFAULT_HTTPS: &str = "[::]:443";

/// A struct of flags with every field at its default, as with no flags given: so a settings
/// struct's `Default` agrees with its flags' defaults.
///
/// ```ignore
/// impl Default for Settings {
///     fn default() -> Settings {
///         haplak::config::defaults()
///     }
/// }
/// ```
pub fn defaults<A: Args + FromArgMatches>() -> A {
    let matches = A::augment_args(Command::new("defaults")).no_binary_name(true).get_matches_from(Vec::<String>::new());
    A::from_arg_matches(&matches).expect("the defaults parse")
}

impl Default for Config {
    /// Every field's default, as with no flags.
    fn default() -> Config {
        Config::from_arg_matches(&Config::command().get_matches_from(["haplak"])).expect("the defaults parse")
    }
}

impl Config {
    /// Reads a config file.
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The config from a parsed command line into which `Config` was flattened: the file
    /// (if given), then each of these flags given on the command line over it. Without a
    /// file, the flags and their defaults.
    pub fn from_matches(file: Option<&Path>, matches: &ArgMatches) -> Result<Config, String> {
        let flags = Config::from_arg_matches(matches).map_err(|e| e.to_string())?;
        let Some(file) = file else { return Ok(flags) };
        let mut config = serde_json::to_value(Config::load(file)?).map_err(|e| e.to_string())?;
        let flags = serde_json::to_value(&flags).map_err(|e| e.to_string())?;
        for (group, id) in given(matches) {
            let path = places::path(&group, &id).ok_or_else(|| format!("--{id}: no place in the config file for {group}'s flags"))?;
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            if places::is_presence(&group, &id) && !lookup(&config, &path).is_null() {
                continue;
            }
            haplak_config::overlay(&mut config, &path, lookup(&flags, &path).clone());
        }
        serde_json::from_value(config).map_err(|e| format!("{} with the flags given: {e}", file.display()))
    }

    /// The flags, as a clap command (for tests and help).
    pub fn command() -> Command {
        Config::augment_args(Command::new("haplak"))
    }

    /// Where to serve public port `port`: its address in `ports`, if it's there.
    pub fn port_addr(&self, port: u16) -> Option<SocketAddr> {
        self.ports.get(&port).copied()
    }

    /// The HTTPS address, with `tls`: `https`, or [`DEFAULT_HTTPS`].
    #[cfg(feature = "tls")]
    pub fn https_addr(&self) -> SocketAddr {
        self.https.unwrap_or_else(|| DEFAULT_HTTPS.parse().expect("an address"))
    }
}

/// Each of `Config`'s flags given on the command line, with the struct that declares it.
fn given(matches: &ArgMatches) -> Vec<(String, String)> {
    let cmd = Config::command();
    cmd.get_arguments()
        .map(|a| a.get_id().as_str())
        .filter(|id| matches.value_source(id) == Some(ValueSource::CommandLine))
        .filter_map(|id| group_of(&cmd, id).map(|g| (g, id.to_string())))
        .collect()
}

/// Each config struct's own flags (named as in [`places::STRUCTS`]), the most deeply placed
/// first: a flag belongs to the first struct whose command has it. (clap's groups can't say:
/// a struct that flattens others gets an empty one.)
fn structs() -> Vec<(&'static str, Command)> {
    fn of<A: Args>(name: &'static str) -> (&'static str, Command) {
        (name, A::augment_args(Command::new(name)))
    }
    vec![
        of::<haplak_consensus::Timing>("Timing"),
        of::<haplak_consensus::BlobsConfig>("BlobsConfig"),
        of::<haplak_consensus::CompactionConfig>("CompactionConfig"),
        of::<haplak_consensus::NodeConfig>("NodeConfig"),
        of::<haplak_db::DbConfig>("DbConfig"),
        #[cfg(feature = "mail")]
        of::<haplak_mail::MailConfig>("MailConfig"),
        #[cfg(feature = "tls")]
        of::<haplak_tls::TlsConfig>("TlsConfig"),
        of::<Config>("Config"),
    ]
}

/// The config struct declaring a flag of `cmd`, or `None` if it isn't one of `Config`'s.
/// QuePaxa's DNS flags (`--dns`, `--dns-*`) are `DnsConfig`'s: whether they exist depends on
/// QuePaxa's `dns` feature, which another crate in a build may turn on, so they are told by
/// their names rather than by naming the type.
fn group_of(cmd: &Command, id: &str) -> Option<String> {
    let arg = cmd.get_arguments().find(|a| a.get_id().as_str() == id)?;
    let name = structs().into_iter().find(|(_, c)| c.get_arguments().any(|a| a.get_id().as_str() == id)).map(|(name, _)| name)?;
    if name == "NodeConfig" && arg.get_long().is_some_and(|l| l == "dns" || l.starts_with("dns-")) {
        return Some("DnsConfig".into());
    }
    Some(name.to_string())
}

fn lookup<'a>(v: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(v, |v, key| v.get(key).unwrap_or(&Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[arg(long)]
        config: Option<PathBuf>,
        #[command(flatten)]
        flags: Config,
    }

    fn parse(args: &[&str]) -> (Option<PathBuf>, ArgMatches) {
        let matches = <Cli as clap::CommandFactory>::command().try_get_matches_from(std::iter::once("app").chain(args.iter().copied())).unwrap();
        (matches.get_one::<PathBuf>("config").cloned(), matches)
    }

    fn file(json: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("haplak-config-{}-{}", std::process::id(), json.len()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("n0.json");
        std::fs::write(&path, json).unwrap();
        path
    }

    #[test]
    fn the_flags_parse_together() {
        Config::command().debug_assert();
        <Cli as clap::CommandFactory>::command().debug_assert();
    }

    #[test]
    fn every_flag_has_a_place_in_the_file() {
        let cmd = Config::command();
        // With DNS and TLS compiled in, the flags as `--dns` and `--tls` give them, so their
        // objects are there.
        let mut args = vec!["app"];
        for presence in ["dns", "tls"] {
            if cmd.get_arguments().any(|a| a.get_id().as_str() == presence) {
                args.push(if presence == "dns" { "--dns" } else { "--tls" });
            }
        }
        let all = Config::from_arg_matches(&cmd.clone().get_matches_from(args)).unwrap();
        let json = serde_json::to_value(&all).unwrap();
        for arg in cmd.get_arguments() {
            let id = arg.get_id().as_str();
            let group = group_of(&cmd, id).unwrap_or_else(|| panic!("--{id}: its struct isn't in places::STRUCTS"));
            let path = places::path(&group, id).unwrap();
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            if places::is_presence(&group, id) {
                assert!(lookup(&json, &path).is_object(), "--{id}: no object at {path:?}");
                continue;
            }
            let (field, parent) = path.split_last().unwrap();
            let object = lookup(&json, parent).as_object().unwrap_or_else(|| panic!("--{id}: no object at {parent:?}"));
            let optional = arg.get_default_values().is_empty() && !matches!(arg.get_action(), clap::ArgAction::SetTrue | clap::ArgAction::Append);
            assert!(object.contains_key(*field) || optional, "--{id}: no field {field:?} at {parent:?}");
        }
    }

    #[test]
    fn flags_override_the_file_and_defaults_dont() {
        let path = file(r#"{"node": {"id": 2, "quiet": true, "cluster": "shop"}, "db": {"path": "n2.redb"}, "http": "127.0.0.1:8082", "secret_file": "s"}"#);
        let p = path.to_str().unwrap();
        let (f, m) = parse(&["--config", p]);
        let c = Config::from_matches(f.as_deref(), &m).unwrap();
        assert_eq!((c.node.id, c.node.quiet, c.node.cluster.as_str(), c.http.port()), (2, true, "shop", 8082), "the file, untouched by defaults");
        let (f, m) = parse(&["--config", p, "--http", "127.0.0.1:9000", "--db-path", "other.redb", "--tick-ms", "7", "--app-secret-file", "t", "--blobs-max-bytes", "9"]);
        let c = Config::from_matches(f.as_deref(), &m).unwrap();
        assert_eq!(c.http.port(), 9000);
        assert_eq!(c.db.path, PathBuf::from("other.redb"));
        assert_eq!(c.node.timing.tick_ms, 7);
        assert_eq!(c.secret_file, PathBuf::from("t"));
        assert_eq!(c.node.blobs.max_bytes, 9);
        assert_eq!((c.node.id, c.node.cluster.as_str()), (2, "shop"), "fields not given keep the file's values");
    }

    #[test]
    fn dns_flags_go_into_the_dns_object() {
        if !Config::command().get_arguments().any(|a| a.get_id().as_str() == "dns") {
            return; // DNS isn't compiled in
        }
        let path = file(r#"{"node": {"id": 0}, "http": "127.0.0.1:8080", "secret_file": "s", "db": {}, "mail": {}}"#);
        let (f, m) = parse(&["--config", path.to_str().unwrap(), "--dns", "--dns-zone", "x.example"]);
        let json = serde_json::to_value(Config::from_matches(f.as_deref(), &m).unwrap()).unwrap();
        assert_eq!(json["node"]["dns"]["zone"], "x.example");
        assert!(json["node"].get("zone").is_none());
    }

    #[test]
    fn without_a_file_the_flags_and_defaults() {
        let (f, m) = parse(&["--id", "1"]);
        let c = Config::from_matches(f.as_deref(), &m).unwrap();
        assert_eq!((c.node.id, c.http.port(), c.secret_file.as_path()), (1, 8080, Path::new("secret")));
    }

    #[test]
    fn the_demo_apps_config_files_still_load() {
        let json = r#"{"node": {"id": 0, "cluster": "c", "data_dir": "d/n0", "quiet": true, "peers": [{"id": 0, "addr": "127.0.0.1:7400"}]}, "db": {"path": "d/n0.redb"}, "http": "127.0.0.1:8080", "secret_file": "d/secret"}"#;
        let c: Config = serde_json::from_str(json).unwrap();
        assert_eq!(c.node.peers.len(), 1);
    }

    #[cfg(feature = "tls")]
    #[test]
    fn every_deployed_config_parses_and_normalises() {
        let deploy = haplak_config::DeployConfig {
            hosts: ["192.0.2.10,ev", "198.51.100.20", "2001:db8::30,hk"].map(|h| h.parse().unwrap()).into(),
            zone: "shop.example".into(),
            agree_tos: true,
            contact: vec!["mailto:ops@shop.example".into()],
            ..Default::default()
        };
        for form in [haplak_config::Form::Mux, haplak_config::Form::Direct] {
            let deploy = haplak_config::DeployConfig { form, port_base: Some(21470), ports: vec![25, 993], ..deploy.clone() };
            let layout = haplak_config::deploy_layout(&deploy, "shop").unwrap();
            for (name, json) in haplak_config::configs(&layout) {
                let c: Config = serde_json::from_value(json).unwrap_or_else(|e| panic!("{name}: {e}"));
                let node = c.node.clone().normalise().unwrap_or_else(|e| panic!("{name}: {e}"));
                let tls = c.tls.clone().expect("tls").normalise(&node).unwrap_or_else(|e| panic!("{name}: {e}"));
                let names = tls.identifiers(&node);
                assert_eq!(names[..2], ["shop.example", "www.shop.example"]);
                assert_eq!(node.name(), [Some("ev"), None, Some("hk")][node.id as usize]);
                assert_eq!(names.contains(&"ev.shop.example".to_string()), node.id == 0, "a name is on its own node's certificate: {names:?}");
                assert_eq!(c.proxy_protocol, form == haplak_config::Form::Mux);
                assert_eq!(c.https_addr().port(), if c.proxy_protocol { 21472 } else { 443 });
                // `shop route`: the same route from the typed config as from its JSON.
                let route = haplak_config::RouteConfig::of_config(&serde_json::to_value(&c).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!((route.form, route.port_base, route.zone.as_str()), (form, 21470, "shop.example"));
                assert_eq!(route.ports, c.ports, "the claimed ports survive the typed config");
                assert_eq!(c.port_addr(993).map(|a| a.port()), Some(if c.proxy_protocol { 21475 } else { 993 }));
            }
        }
    }

    /// `deploy init` checks nodes' names with rules of its own (haplak-config doesn't depend
    /// on haplak-consensus): every name it accepts must be one the nodes start with.
    #[cfg(feature = "tls")]
    #[test]
    fn a_node_accepts_every_name_deploy_init_does() {
        let long = "x".repeat(63);
        let too_long = "x".repeat(64);
        let good = ["ev", "EV", "1st", "f00", "new-york", "node", "node-a", "check", &long];
        let bad = ["", "new_york", "ny.us", "-ny", "ny-", "münchen", "leader", "Leader", "www", "node0", "node2", &too_long];
        // deploy init refuses these too, though a node of three would start: they mislead.
        let only_deploy_init_refuses = ["7", "node3", "node07"];
        // Whether node 0, of three, starts when node 0 has this name.
        let node_accepts = |name: &str| {
            let hosts = ["192.0.2.10", "198.51.100.20", "203.0.113.30"].map(|h| h.parse().unwrap()).into();
            let deploy = haplak_config::DeployConfig { hosts, zone: "shop.example".into(), acme: "none".into(), ..Default::default() };
            let mut layout = haplak_config::deploy_layout(&deploy, "shop").unwrap();
            layout.places[0].name = Some(name.into()); // past deploy init's own check
            let (_, json) = haplak_config::configs(&layout).remove(0);
            serde_json::from_value::<Config>(json).unwrap().node.normalise().is_ok()
        };
        let init_accepts = |name: &str| format!("192.0.2.10,{name}").parse::<haplak_config::Host>().is_ok();
        for name in good {
            assert!(init_accepts(name) && node_accepts(name), "{name:?}");
        }
        for name in bad {
            assert!(!init_accepts(name) && !node_accepts(name), "{name:?}");
        }
        for name in only_deploy_init_refuses {
            assert!(!init_accepts(name) && node_accepts(name), "{name:?}");
        }
    }

    #[test]
    fn every_cluster_config_parses() {
        let layout = haplak_config::dev_layout(&haplak_config::DevConfig { nodes: 5, ..Default::default() }, ".haplak/dev", "shop");
        for (name, json) in haplak_config::configs(&layout) {
            let c: Config = serde_json::from_value(json).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(c.node.peers.len(), 5);
        }
    }
}
