//! Runs one node of the demo: `haplak-demo --config n0.json`.
//!
//! haplak's subcommands come with it (see `haplak::App::run`):
//!
//! - `haplak-demo --config n0.json export --format postgres -o dump.sql`: a snapshot
//!   of a **stopped** node's database (`--since SLOT` for the changes since an earlier export);
//!   for a running node, an admin downloads `/admin/export` instead.
//! - `haplak-demo --config n0.json import backup.jsonl`: restores a JSON export into
//!   a new cluster, through this node (while the others serve).
//! - `haplak-demo console --config n0.json`: looks at a stopped node's data.
//! - `haplak-demo status --config n0.json`, `verify`, and `cluster-config`.

fn main() -> haplak::Result<()> {
    haplak_demo::app().run(haplak_demo::router)
}
