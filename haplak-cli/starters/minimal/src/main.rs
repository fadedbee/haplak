//! Runs one node of the app: `haplak-starter-minimal --config n0.json`.
//! `./run.sh` runs a cluster of them on this machine.

fn main() -> haplak::Result<()> {
    haplak_starter_minimal::app()?.run(haplak_starter_minimal::router)
}
