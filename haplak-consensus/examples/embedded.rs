//! Embeds a 3-node QuePaxa cluster in one process, configured with structs
//! rather than config files.  Run with `cargo run -p haplak-consensus --example embedded`.

use haplak_consensus::{NodeConfig, Peer, Timing};
use std::time::Duration;

fn main() -> std::io::Result<()> {
    let dir = std::env::temp_dir().join(format!("haplak-consensus-embedded-{}", std::process::id()));
    let peers: Vec<Peer> = (0..3).map(|i| Peer::new(i, ([127, 0, 0, 1], 7200 + i).into())).collect();

    let nodes = (0..3)
        .map(|i| {
            haplak_consensus::spawn(NodeConfig {
                id: i,
                peers: peers.clone(),
                data_dir: Some(dir.join(format!("n{i}"))),
                seed: 7,
                quiet: true,
                secret: Some(haplak_consensus::TEST_SECRET.into()),
                timing: Timing { hedge_delay_ms: 50, ..Timing::default() },
                ..NodeConfig::default()
            })
        })
        .collect::<std::io::Result<Vec<_>>>()?;

    for (k, text) in ["alpha", "beta", "gamma", "delta"].into_iter().enumerate() {
        let node = &nodes[k % nodes.len()];
        match node.submit_wait(text, Duration::from_secs(5)) {
            Ok((slot, id)) => println!("n{} committed {text:?} at slot {slot} (id {id})", node.id()),
            Err(e) => println!("n{} failed to commit {text:?}: {e}", node.id()),
        }
    }

    std::thread::sleep(Duration::from_millis(100));
    for node in &nodes {
        println!("n{} log: {:?}", node.id(), node.log());
    }
    for node in nodes {
        node.shutdown()?;
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
