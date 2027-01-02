//! haplak-mux's config: `/etc/haplak/haplak-mux/config.json`, and the same fields as flags.
//! Each flag given on the command line overrides its field in the file.

use clap::parser::ValueSource;
use clap::{ArgMatches, Args, FromArgMatches};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Where the config file is, unless `--config` says.
pub const CONFIG: &str = "/etc/haplak/haplak-mux/config.json";

/// What haplak-mux does, and where it looks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Args)]
#[serde(default, deny_unknown_fields)]
pub struct MuxConfig {
    /// Where traffic for names no app claims goes (another web server on the host, say).
    #[command(flatten)]
    pub fallback: Fallback,
    /// Send the fallbacks a PROXY protocol v2 header too (if they read one).
    #[arg(long)]
    pub fallback_proxy_protocol: bool,
    /// How long a connection may take to send its ClientHello or request head.
    #[arg(long, value_name = "MS", default_value_t = 5000)]
    pub sniff_timeout_ms: u64,
    /// How long an app's DNS may take to answer a query over UDP.
    #[arg(long, value_name = "MS", default_value_t = 2000)]
    pub dns_timeout_ms: u64,
    /// How long to go on trying an app that refuses a connection, as one does while it restarts
    /// (for an upgrade, say). After that, the connection is closed.
    #[arg(long, value_name = "MS", default_value_t = 1500)]
    pub restart_wait_ms: u64,
    /// The most connections open at once. The next are closed. Each takes two open files, so
    /// the service's LimitNOFILE must be over twice this.
    #[arg(long, value_name = "N", default_value_t = 10_000)]
    pub max_connections: usize,
    /// The most connections open at once from one network: an IPv4 address, or an IPv6 /64.
    #[arg(long, value_name = "N", default_value_t = 500)]
    pub max_per_network: usize,
    /// How long a connection may say nothing, either way, before it's closed. It must be longer
    /// than an app's quietest connections stay quiet: 29 minutes, for a mail app waiting for new
    /// mail.
    #[arg(long, value_name = "MS", default_value_t = 3_600_000)]
    pub idle_timeout_ms: u64,
    /// The most DNS queries over UDP waiting for an app's answer at once. More are dropped, and
    /// resolvers ask again.
    #[arg(long, value_name = "N", default_value_t = 1000)]
    pub max_dns_queries: usize,
    /// Where each app's `route.json` is: `<dir>/<package>/route.json`.
    #[arg(long, value_name = "DIR", default_value = "/etc/haplak")]
    pub routes_dir: PathBuf,
    /// Where the running mux keeps its state (the last refused set of routes), for `status`.
    #[arg(long, value_name = "DIR", default_value = "/run/haplak-mux")]
    pub state_dir: PathBuf,
    /// Where to listen for HTTPS, unless systemd passes the sockets.
    #[arg(long, value_name = "HOST:PORT", default_value = "[::]:443")]
    pub listen_https: SocketAddr,
    /// Where to listen for HTTP, unless systemd passes the sockets.
    #[arg(long, value_name = "HOST:PORT", default_value = "[::]:80")]
    pub listen_http: SocketAddr,
    /// Where to listen for DNS (UDP and TCP), unless systemd passes the sockets.
    #[arg(long, value_name = "HOST:PORT", default_value = "[::]:53")]
    pub listen_dns: SocketAddr,
    /// The host's ssh port, which the firewall lets in.
    #[arg(long, value_name = "PORT", default_value_t = 22)]
    pub ssh_port: u16,
    /// Where to listen for each public port apps claim, unless systemd passes the sockets
    /// (`{"25": "127.0.0.1:2525"}`): for development and tests, in the file only.
    #[arg(skip)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub listen_ports: BTreeMap<u16, SocketAddr>,
}

/// The fallback backends: each optional.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Args)]
#[serde(default, deny_unknown_fields)]
pub struct Fallback {
    /// TLS connections with no SNI, or a name no app claims [default: closed].
    #[arg(long = "fallback-https", id = "fallback_https", value_name = "HOST:PORT")]
    pub https: Option<SocketAddr>,
    /// HTTP requests for a name no app claims [default: 421 Misdirected Request].
    #[arg(long = "fallback-http", id = "fallback_http", value_name = "HOST:PORT")]
    pub http: Option<SocketAddr>,
    /// DNS queries for a name no app claims [default: REFUSED].
    #[arg(long = "fallback-dns", id = "fallback_dns", value_name = "HOST:PORT")]
    pub dns: Option<SocketAddr>,
}

impl Default for MuxConfig {
    fn default() -> MuxConfig {
        let cmd = MuxConfig::augment_args(clap::Command::new("defaults")).no_binary_name(true);
        MuxConfig::from_arg_matches(&cmd.get_matches_from(Vec::<String>::new())).expect("the defaults parse")
    }
}

impl MuxConfig {
    /// The file at `path` (if it exists; else every default), then each of these flags given
    /// on the command line over it.
    pub fn from_matches(path: &Path, matches: &ArgMatches) -> Result<MuxConfig, String> {
        let flags = MuxConfig::from_arg_matches(matches).map_err(|e| e.to_string())?;
        let mut config = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str::<serde_json::Value>(&text).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(flags),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let given = serde_json::to_value(&flags).map_err(|e| e.to_string())?;
        let cmd = MuxConfig::augment_args(clap::Command::new("mux"));
        for id in cmd.get_arguments().map(|a| a.get_id().as_str()) {
            if matches.value_source(id) != Some(ValueSource::CommandLine) {
                continue;
            }
            let path: Vec<&str> = match id.strip_prefix("fallback_") {
                Some(rest) if id != "fallback_proxy_protocol" => vec!["fallback", rest],
                _ => vec![id],
            };
            let value = path.iter().fold(&given, |v, k| &v[k]).clone();
            haplak_config::overlay(&mut config, &path, value);
        }
        serde_json::from_value(config).map_err(|e| format!("{} with the flags given: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[derive(clap::Parser)]
    struct Cli {
        #[command(flatten)]
        config: MuxConfig,
    }

    #[test]
    fn the_file_then_the_flags() {
        Cli::command().debug_assert();
        let dir = std::env::temp_dir().join(format!("haplak-mux-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        std::fs::write(&file, r#"{"fallback": {"https": "127.0.0.1:8443", "http": "127.0.0.1:8080", "dns": null}, "sniff_timeout_ms": 100, "listen_ports": {"25": "127.0.0.1:2525"}}"#).unwrap();
        let m = Cli::command().get_matches_from(["mux", "--fallback-http", "127.0.0.1:9090", "--dns-timeout-ms", "7"]);
        let c = MuxConfig::from_matches(&file, &m).unwrap();
        assert_eq!(c.fallback.https, Some("127.0.0.1:8443".parse().unwrap()), "the file's");
        assert_eq!(c.fallback.http, Some("127.0.0.1:9090".parse().unwrap()), "the flag's");
        assert_eq!((c.sniff_timeout_ms, c.dns_timeout_ms, c.listen_https.port()), (100, 7, 443));
        assert_eq!(c.listen_ports.get(&25), Some(&"127.0.0.1:2525".parse().unwrap()), "kept beside the flags");
        let none = MuxConfig::from_matches(&dir.join("absent.json"), &Cli::command().get_matches_from(["mux"])).unwrap();
        assert_eq!(none, MuxConfig::default());
        assert_eq!((none.max_connections, none.max_per_network, none.idle_timeout_ms, none.max_dns_queries), (10_000, 500, 3_600_000, 1000));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
