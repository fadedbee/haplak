//! Runs one node of the app: `shop --config n0.json`. `./run.sh` runs a
//! cluster of them on this machine.

fn main() -> haplak::Result<()> {
    shop::app()?.run(shop::router)
}
