//! Throughput and CPU cost of a small cluster running in one process.
//!
//!     cargo run --release -p haplak-consensus --example consensus-bench -- --commands 2000 --concurrency 4 [--fsync]
//!
//! Every command is submitted to node 0 (so it stays the leader and the fast
//! path is used) and waited for.  The report gives commands per second, mean
//! latency, and the process's user and system CPU time per command, which
//! is the cheapest proxy for the number and cost of system calls.

use clap::Parser;
use haplak_consensus::{NodeConfig, Peer};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Parser)]
struct Args {
    #[arg(long, default_value_t = 3)]
    nodes: usize,
    #[arg(long, default_value_t = 2000)]
    commands: usize,
    /// Client threads submitting at once.
    #[arg(long, default_value_t = 1)]
    concurrency: usize,
    /// Bytes per command.
    #[arg(long, default_value_t = 32)]
    size: usize,
    #[arg(long)]
    fsync: bool,
    /// Peer frames shorter than this go by UDP [default: the node's default].
    #[arg(long)]
    udp_limit: Option<usize>,
    #[arg(long, default_value_t = 7800)]
    base_port: u16,
    /// Where the nodes keep their files [default: a temporary directory, often tmpfs].
    #[arg(long)]
    data_dir: Option<std::path::PathBuf>,
}

/// (user, system) CPU seconds of this process so far.
fn cpu_seconds() -> (f64, f64) {
    unsafe extern "C" {
        fn sysconf(name: i32) -> i64;
    }
    const SC_CLK_TCK: i32 = 2;
    let ticks = unsafe { sysconf(SC_CLK_TCK) }.max(1) as f64;
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // Fields after the parenthesised command name: utime is the 14th field overall, stime the 15th.
    let rest = stat.rsplit_once(')').map(|(_, r)| r).unwrap_or("");
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let get = |i: usize| fields.get(i).and_then(|f| f.parse::<f64>().ok()).unwrap_or(0.0) / ticks;
    (get(11), get(12))
}

fn main() {
    let args = Args::parse();
    let dir = args.data_dir.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("haplak-consensus-bench-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir);
    let peers: Vec<Peer> =
        (0..args.nodes).map(|i| Peer::new(i as haplak_consensus::NodeId, SocketAddr::from(([127, 0, 0, 1], args.base_port + i as u16)))).collect();
    let nodes: Vec<Arc<haplak_consensus::NodeHandle>> = (0..args.nodes)
        .map(|i| {
            let cfg = NodeConfig {
                id: i as haplak_consensus::NodeId,
                peers: peers.clone(),
                data_dir: Some(dir.join(format!("n{i}"))),
                quiet: true,
                secret: Some(haplak_consensus::TEST_SECRET.into()),
                fsync: args.fsync,
                udp_limit: args.udp_limit.unwrap_or(NodeConfig::default().udp_limit),
                ..NodeConfig::default()
            };
            Arc::new(haplak_consensus::spawn(cfg).expect("node starts"))
        })
        .collect();
    // Warm up: the first slot takes the slow path while the cluster settles.
    nodes[0].submit_wait("warm-up", Duration::from_secs(10)).expect("warm-up committed");

    let text = Arc::new("x".repeat(args.size));
    let (user0, sys0) = cpu_seconds();
    let start = Instant::now();
    let per_thread = args.commands / args.concurrency.max(1);
    let threads: Vec<_> = (0..args.concurrency.max(1))
        .map(|_| {
            let (node, text) = (nodes[0].clone(), text.clone());
            std::thread::spawn(move || {
                let mut total = Duration::ZERO;
                for _ in 0..per_thread {
                    let t = Instant::now();
                    node.submit_wait(text.as_str(), Duration::from_secs(30)).expect("committed");
                    total += t.elapsed();
                }
                total
            })
        })
        .collect();
    let latency: Duration = threads.into_iter().map(|t| t.join().expect("client thread")).sum();
    let elapsed = start.elapsed();
    let (user1, sys1) = cpu_seconds();
    let done = per_thread * args.concurrency.max(1);
    let (user, sys) = (user1 - user0, sys1 - sys0);
    println!(
        "{} nodes, {} commands of {} bytes, concurrency {}, fsync {}, udp_limit {}",
        args.nodes,
        done,
        args.size,
        args.concurrency,
        args.fsync,
        args.udp_limit.unwrap_or(NodeConfig::default().udp_limit)
    );
    println!("elapsed:       {:.2} s  ({:.0} commands/s)", elapsed.as_secs_f64(), done as f64 / elapsed.as_secs_f64());
    println!("mean latency:  {:.2} ms", latency.as_secs_f64() * 1000.0 / done as f64);
    println!(
        "cpu:           user {:.2} s, system {:.2} s  ({:.0} us user + {:.0} us system per command, whole process)",
        user,
        sys,
        user * 1e6 / done as f64,
        sys * 1e6 / done as f64
    );
    for n in nodes {
        let _ = Arc::try_unwrap(n).map(|n| n.shutdown());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
