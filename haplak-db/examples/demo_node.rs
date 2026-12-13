//! One node of `haplak-db/demo.sh`: a haplak-consensus node and a haplak-db database holding a bank
//! of accounts, with writer threads making random transfers between them until a deadline.
//! A transfer moves money between two accounts, or is refused if the payer lacks it, so the
//! total never changes: the demo checks that it hasn't.
//!
//! ```text
//! cargo run --release -p haplak-db --example demo_node -- --config n0.json
//! ```
//!
//! The config file (JSON) holds haplak-consensus's `NodeConfig` (`node`), haplak-db's `DbConfig`
//! (`db`) and the demo's own settings. While running it writes its position to
//! `status_file`; when `stop_file` appears it shuts down cleanly (so its database is
//! durable) and prints the total of every balance.

use clap::Parser;
use haplak_db::{refused, Database, DbConfig, Error, Freshness, Models};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Parser)]
struct Args {
    /// The node's config file (JSON).
    #[arg(long)]
    config: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DemoConfig {
    node: haplak_consensus::NodeConfig,
    db: DbConfig,
    /// Writer threads.
    writers: u32,
    /// Accounts, each starting with `opening_balance`.
    accounts: u32,
    opening_balance: i64,
    /// Write until this time (ms since the Unix epoch).
    write_until_ms: u64,
    /// Where to write `<next slot> <longest log known>` every 100 ms.
    status_file: PathBuf,
    /// Shut down cleanly once this file exists.
    stop_file: PathBuf,
}

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Account {
    #[primary_key]
    id: u32,
    balance: i64,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A small per-thread generator (xorshift), seeded from the clock and the thread.
struct Rand(u64);

impl Rand {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn main() {
    let args = Args::parse();
    let text = std::fs::read_to_string(&args.config).expect("the config file");
    let cfg: DemoConfig = serde_json::from_str(&text).expect("a valid config");
    let id = cfg.node.id;
    let node = haplak_consensus::spawn(cfg.node).expect("the node starts");
    let db = Database::open(node, Models::new().define::<Account>().unwrap(), cfg.db).expect("the database opens");
    println!("n{id}: open at slot {}", db.applied().0);

    // Open the accounts, once for the whole cluster: every node tries, the first to
    // commit wins, and the others find them there.
    let accounts = cfg.accounts;
    let opening = db.write(|tx| {
        if tx.is_empty::<Account>()? {
            for a in 0..accounts {
                tx.insert(Account { id: a, balance: cfg.opening_balance })?;
            }
        }
        Ok(())
    });
    if let Err(e) = opening {
        println!("n{id}: opening the accounts: {e}");
    }

    let (committed, refusals, failures) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    std::thread::scope(|s| {
        for w in 0..cfg.writers {
            let (db, committed, refusals, failures) = (&db, &committed, &refusals, &failures);
            s.spawn(move || {
                let mut r = Rand(now_ms() ^ ((id as u64) << 40) ^ ((w as u64 + 1) << 20) | 1);
                while now_ms() < cfg.write_until_ms {
                    let (from, to, amount) = (r.below(accounts as u64) as u32, r.below(accounts as u64) as u32, 1 + r.below(50) as i64);
                    if from == to {
                        continue;
                    }
                    let result = db.write(|tx| {
                        let mut payer: Account = tx.get(&from)?.ok_or(refused("no-such-account"))?;
                        let mut payee: Account = tx.get(&to)?.ok_or(refused("no-such-account"))?;
                        if payer.balance < amount {
                            return Err(refused("insufficient-funds"));
                        }
                        payer.balance -= amount;
                        payee.balance += amount;
                        tx.update(payer)?;
                        tx.update(payee)?;
                        Ok(())
                    });
                    match result {
                        Ok(_) => committed.fetch_add(1, Ordering::Relaxed),
                        Err(Error::Refused(_)) => refusals.fetch_add(1, Ordering::Relaxed),
                        // Below quorum, the outcome unknown, a node stopping...: carry on.
                        Err(_) => {
                            std::thread::sleep(Duration::from_millis(20));
                            failures.fetch_add(1, Ordering::Relaxed)
                        }
                    };
                }
            });
        }
        // Report the position until told to stop.
        s.spawn(|| {
            while !cfg.stop_file.exists() {
                let line = format!("{} {}\n", db.applied().0, db.node().status().known_decided());
                let _ = std::fs::write(&cfg.status_file, line);
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    });

    let total: i64 = db.read(Freshness::Local, |tx| Ok(tx.all::<Account>()?.iter().map(|a| a.balance).sum())).unwrap_or(-1);
    println!(
        "n{id}: {} transfers committed, {} refused, {} failed (no quorum or node stopping); total balance {total}",
        committed.load(Ordering::Relaxed),
        refusals.load(Ordering::Relaxed),
        failures.load(Ordering::Relaxed)
    );
    db.shutdown().expect("a clean shutdown");
}
