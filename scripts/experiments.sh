#!/usr/bin/env bash
# The fault, load and secret-theft experiments of docs/16_testing.md, on
# this machine. Each makes its own Postgres cluster and removes it after;
# results go to target/experiments/results.
#
#   scripts/experiments.sh faults [SEEDS]     E2, seeds 1 to 5 by default
#   scripts/experiments.sh controls           E2 against no-fence and no-sweep builds
#   scripts/experiments.sh load               E3, on a release build
#   scripts/experiments.sh theft              E6, kept and expose: env
#
# The benchmark against another build is research/stafet-experiments/e19/run.sh.
#
# STAFET_BIN overrides the binary under test.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
ulimit -n 10240 2>/dev/null || true
free_gb() { df -g . | awk 'NR == 2 {print $4}'; }
[ "$(free_gb)" -ge 4 ] || { echo "under 4 GB free; stopping" >&2; exit 1; }
cargo build -q -p stafet-experiments
bin="$root/target/debug"

case "${1:-}" in
  faults)
    cargo build -q -p stafet
    for s in ${2:-1 2 3 4 5}; do "$bin/e2_faults" --seed "$s"; done ;;
  controls)
    # Scratch builds, one line broken each, made by hand as docs/16 says;
    # they live in target/experiments/bins/<name>/stafet.
    for c in nofence nosweep; do
      b="$root/target/experiments/bins/$c/stafet"
      [ -x "$b" ] || { echo "no $b: build it first, as docs/16 says" >&2; exit 1; }
      STAFET_BIN="$b" "$bin/e2_faults" --seed 1 --label "control-$c"
    done ;;
  load)
    cargo build -q --release -p stafet
    export STAFET_BIN="${STAFET_BIN:-$root/target/release/stafet}"
    for c in 1 2; do "$bin/e3_load" --part claims --copies "$c"; done
    for n in 1000 5000; do
      for k in claims streams; do "$bin/e3_load" --part idle --waiters "$n" --kind "$k" --label "$k-$n"; done
    done
    "$bin/e3_load" --part delay
    "$bin/e3_load" --part overload
    "$bin/e3_load" --part overload --stall 8 --label stall
    "$bin/e3_load" --part big ;;
  theft)
    cargo build -q -p stafet
    "$bin/e6_theft" --mode kept
    "$bin/e6_theft" --mode env ;;
  *) sed -n '2,14p' "$0" >&2; exit 2 ;;
esac
