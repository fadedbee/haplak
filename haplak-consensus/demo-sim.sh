#!/usr/bin/env bash
# QuePaxa simulation: builds the release binary (cargo rebuilds only if
# something changed) and runs `haplak-consensus sim`, the deterministic simulation of
# demo.sh's scenario (see src/sim.rs).  It exits non-zero if the simulation
# reports a problem.
#
# Arguments are passed to `haplak-consensus sim` (see `./demo-sim.sh --help`), e.g.
#   ./demo-sim.sh --seed 42 --schedule random --verbose
#
# Environment: SEED (passed as --seed, as in demo.sh; the simulator's own
# default is 1).

set -u
cd "$(dirname "$0")"

cargo build --release -q -p haplak-consensus || exit 1
BIN="${CARGO_TARGET_DIR:-$(cd .. && pwd)/target}/release/haplak-consensus"

exec "$BIN" sim ${SEED:+--seed "$SEED"} "$@"
