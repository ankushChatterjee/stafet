#!/usr/bin/env bash
# E19, by stage. See README.md.
#   NEW=path/to/stafet OLD=path/to/stafet-of-main e19/run.sh compare|ops|near|load|big|aged|policies|agents|path|faults
# Needs a release build of `stafet-experiments`. Results go to
# target/experiments/results; what else the machine was doing, to
# $LOG/background.tsv.
set -uo pipefail
root="$(cd "$(dirname "$0")/../../.." && pwd)"
bin="$root/target/release"
NEW="${NEW:-$bin/stafet}"
LOG="${LOG:-$root/target/experiments/out}"
mkdir -p "$LOG"
ulimit -n 10240 2>/dev/null || true
fail=0

# The CPU of everything that is not ours, every 10 s.
sample() {
  while :; do
    printf '%s\t%s\t%s\n' "$(date +%s)" "$(sysctl -n vm.loadavg | awk '{print $2}')" \
      "$(ps -Ao pcpu=,command= | grep -E 'qemu-system|LM Studio' | grep -v grep | awk '{s+=$1} END {print s+0}')"
    sleep 10
  done >>"$LOG/background.tsv"
}
sample & sampler=$!
trap 'kill $sampler 2>/dev/null' EXIT

# go BINARY COMMAND...: one run against BINARY, stopping if the disk is low.
go() {
  local b="$1"; shift
  [ "$(df -g "$root" | awk 'NR == 2 {print $4}')" -ge 4 ] || { echo "under 4 GB free" >&2; exit 1; }
  echo "$(date +%T) $*"
  STAFET_BIN="$b" "$@" >>"$LOG/$stage.log" 2>&1 || { echo "FAILED: $*" >&2; fail=1; }
}
# both ROUND COMMAND...: main then new, or new then main in even rounds.
# LABEL in the command becomes `main` or `new`.
both() {
  local r="$1"; shift
  local order="main new"; [ $((r % 2)) = 0 ] && order="new main"
  for who in $order; do
    if [ "$who" = main ]; then go "$OLD" "${@/LABEL/main}" --before; else go "$NEW" "${@/LABEL/new}"; fi
  done
}

stage="${1:?a stage}"
case "$stage" in
  compare)
    for r in 1 2 3 4 5; do
      rates=10,25,50,100,200,400,800,1600; [ "$r" -gt 3 ] && rates=100,800,1600
      both "$r" "$bin/e3_load" --part claims --runs 1 --rates "$rates" --label "LABEL-r$r"
      both "$r" "$bin/e3_load" --part delay --runs 1 --label "LABEL-r$r"
      both "$r" "$bin/e19_bench" --part ops --run "$r" --label LABEL
      if [ "$r" -le 3 ]; then
        for n in 100 1000; do
          both "$r" "$bin/e19_bench" --part renew --held "$n" --run "$r" --label "LABEL-$n"
        done
      fi
    done ;;
  ops)
    # More rounds of the short one: its differences are small.
    for r in $(seq 6 15); do both "$r" "$bin/e19_bench" --part ops --run "$r" --label LABEL; done ;;
  near)
    # Added after `compare`: main sustained 400 and not 800.
    for r in 1 2 3; do both "$r" "$bin/e3_load" --part claims --runs 1 --rates 500 --label "LABEL-near500-r$r"
      both "$r" "$bin/e3_load" --part claims --runs 1 --rates 600 --label "LABEL-near600-r$r"; done ;;
  load)
    go "$NEW" "$bin/e3_load" --part claims --copies 2 --runs 3 --label new-c2
    for r in 1 2 3; do both "$r" "$bin/e3_load" --part idle --waiters 5000 --kind claims --label "LABEL-claims-5000-r$r"; done
    go "$NEW" "$bin/e3_load" --part idle --waiters 1000 --kind claims --label new-claims-1000
    for n in 1000 5000; do go "$NEW" "$bin/e3_load" --part idle --waiters "$n" --kind streams --label "new-streams-$n"; done
    go "$NEW" "$bin/e3_load" --part overload --label new
    go "$NEW" "$bin/e3_load" --part overload --stall 8 --label new-stall
    go "$NEW" "$bin/e3_load" --part big --label new ;;
  big)
    # Added after `load`, whose L6 failed: is it the rework?
    for r in 1 2 3; do both "$r" "$bin/e3_load" --part big --runs 1 --label "LABEL-r$r"; done ;;
  aged)
    # Added after `policies`: 100 a second before and after 400, on one board.
    for r in 1 2 3; do both "$r" "$bin/e3_load" --part claims --runs 1 --rates 100,400,100 --label "LABEL-aged-r$r"; done ;;
  policies)
    for r in 1 2 3 4 5; do
      go "$NEW" "$bin/e19_bench" --part policies --run "$r"
      go "$NEW" "$bin/e19_bench" --part depth --rates 100 --run "$r"
      go "$NEW" "$bin/e19_bench" --part can --run "$r"
    done ;;
  agents)
    for r in 1 2 3 4 5; do
      go "$NEW" "$bin/e19_bench" --part forbid --run "$r"
      go "$NEW" "$bin/e19_bench" --part rights --run "$r"
    done ;;
  path)
    for r in 1 2 3; do
      for c in 1 2; do go "$NEW" "$bin/e19_bench" --part path --copies "$c" --run "$r" --label "c$c"; done
    done ;;
  faults)
    for s in 1 2 3 4 5; do go "$NEW" "$bin/e2_faults" --seed "$s" --label e2; done ;;
  *) echo "no stage $stage" >&2; exit 2 ;;
esac
echo "$(date +%T) $stage done, failed=$fail"
exit $fail
