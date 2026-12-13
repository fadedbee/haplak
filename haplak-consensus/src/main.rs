use clap::{Args, Parser, Subcommand};
use haplak_consensus::config::NodeConfig;
use haplak_consensus::sim::{self, SimConfig};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "haplak-consensus", version, about = "QuePaxa consensus: replicated node, client and simulator")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a replica until killed.
    Node(NodeArgs),
    /// Append a string to the log via a running node, waiting for it to commit.
    Submit(SubmitArgs),
    /// Run the deterministic min-heap simulation of the demo scenario.
    Sim(SimConfig),
    /// Print the effective node configuration as JSON (a starting point for a config file).
    Config(NodeArgs),
}

#[derive(Args)]
struct NodeArgs {
    /// JSON config file; when given, no other node options may be used.
    #[arg(long, short, exclusive = true)]
    config: Option<PathBuf>,
    #[command(flatten)]
    node: NodeConfig,
}

impl NodeArgs {
    fn resolve(self) -> Result<NodeConfig, String> {
        let cfg = match &self.config {
            Some(path) => NodeConfig::load(path)?,
            None => self.node,
        };
        cfg.normalise()
    }
}

#[derive(Args)]
struct SubmitArgs {
    /// A node's client address on this host: 127.0.0.1 or [::1] with the node's `client_port`.
    #[arg(long, value_name = "HOST:PORT")]
    to: SocketAddr,
    /// Give up after this many ms (the string may still be committed later).
    #[arg(long, default_value_t = 5000)]
    timeout_ms: u64,
    /// Idempotency key: resubmitting with the same key never commits the string twice.
    #[arg(long)]
    key: Option<String>,
    /// The string to append.
    text: String,
}

fn main() -> ExitCode {
    match Cli::parse().cmd {
        Cmd::Node(args) => {
            let cfg = match args.resolve() {
                Ok(cfg) => cfg,
                Err(e) => return fail(&e),
            };
            match haplak_consensus::spawn(cfg).and_then(|node| node.join()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(&e.to_string()),
            }
        }
        Cmd::Submit(args) => match haplak_consensus::client::submit(args.to, &args.text, args.key.as_deref(), Duration::from_millis(args.timeout_ms)) {
            Ok((slot, id)) => {
                println!("committed slot {slot} id {id}");
                ExitCode::SUCCESS
            }
            Err(e) => fail(&e),
        },
        Cmd::Sim(cfg) => {
            let report = sim::run(&cfg);
            report.print(&cfg);
            if report.problems.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Cmd::Config(args) => match args.resolve() {
            Ok(cfg) => {
                println!("{}", serde_json::to_string_pretty(&cfg).expect("config serialises"));
                ExitCode::SUCCESS
            }
            Err(e) => fail(&e),
        },
    }
}

fn fail(msg: &str) -> ExitCode {
    eprintln!("haplak-consensus: {msg}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// Every node option conflicts with --config, and the options themselves
    /// still parse with it absent.
    #[test]
    fn config_conflicts_with_every_other_option() {
        let cmd = Cli::command();
        let node = cmd.find_subcommand("node").expect("node subcommand");
        for arg in node.get_arguments().filter(|a| a.get_long().is_some_and(|l| l != "config" && l != "help")) {
            let id = arg.get_id().as_str();
            let mut argv = vec!["haplak-consensus".to_string(), "node".into(), "--config".into(), "x.json".into()];
            if id != "dns" && cfg!(feature = "dns") && arg.get_long().is_some_and(|l| l.starts_with("dns-")) {
                argv.push("--dns".into()); // the --dns-* options need it
            }
            argv.push(format!("--{}", arg.get_long().unwrap()));
            if arg.get_action().takes_values() {
                // A valid value, so that parsing reaches the conflict check.
                let value = match id {
                    "peers" => "0=127.0.0.1:1",
                    "addrs" => "0=192.0.2.1",
                    "listen" => "127.0.0.1:1",
                    "adaptive_hedging" => "true",
                    _ => "1",
                };
                argv.push(value.into());
            }
            let err = Cli::try_parse_from(argv).err().unwrap_or_else(|| panic!("--config does not conflict with {id}"));
            assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict, "--config does not conflict with {id}: {err}");
            let long = format!("--{}", arg.get_long().unwrap());
            assert!(err.to_string().contains(&long), "the error names {long}: {err}");
        }
    }

    #[cfg(feature = "dns")]
    #[test]
    fn dns_is_off_unless_asked_for() {
        let parse = |args: &[&str]| Cli::try_parse_from(["haplak-consensus", "node"].iter().chain(args)).map(|c| match c.cmd {
            Cmd::Node(n) => n.node.dns,
            _ => unreachable!(),
        });
        assert_eq!(parse(&[]).unwrap(), None);
        assert_eq!(parse(&["--dns"]).unwrap(), Some(haplak_consensus::dns::DnsConfig { enable: true, ..Default::default() }));
        assert_eq!(parse(&["--dns", "--dns-zone", "x.example"]).unwrap().unwrap().zone, "x.example");
        assert_eq!(parse(&["--dns-zone", "x.example"]).unwrap_err().kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }
}
