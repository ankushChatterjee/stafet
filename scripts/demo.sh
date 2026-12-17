#!/usr/bin/env bash
# A whole run on this machine, with scripted agents from examples/: no
# model, no network. Starts the database, a dev server and a runner in a
# temporary state folder, posts a few tasks, shows what happened, and
# cleans up after itself, on Ctrl-C too.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
# The first free port from 7181, unless STAFET_DEMO_PORT names one.
port="${STAFET_DEMO_PORT:-}"
if [ -z "$port" ]; then
  for port in $(seq 7181 7199); do
    (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null || break
  done
fi

build_log="$(mktemp -t stafet-build)"
cargo build -q -p stafet 2>"$build_log" || { cat "$build_log" >&2; rm -f "$build_log"; exit 1; }
rm -f "$build_log"
bin="$root/target/debug"
export PATH="$bin:$PATH"   # the agents call stafet too
export STAFET_HOME="$(mktemp -d -t stafet-demo)"
db_was_running=yes
scripts/db.sh status | grep -q running || db_was_running=no
admin_url="$(scripts/db.sh start)"
db="stafet_demo_$$"
export STAFET_DATABASE_URL="${admin_url%/*}/$db"

# psql from the same Postgres scripts/db.sh runs.
pg_bin() {
  local d
  for d in "${STAFET_PG_BIN:-}" "$(dirname "$(command -v psql 2>/dev/null || echo /none/x)")" \
    /opt/homebrew/opt/postgresql@*/bin /usr/local/opt/postgresql@*/bin /usr/lib/postgresql/*/bin \
    /Applications/Postgres.app/Contents/Versions/latest/bin /Users/Shared/DBngin/postgresql/*/bin; do
    [ -n "$d" ] && [ -x "$d/psql" ] && { echo "$d"; return; }
  done
  echo "no psql found: set STAFET_PG_BIN" >&2; exit 1
}
psql="$(pg_bin)/psql"
"$psql" -q "$admin_url" -c "create database $db" >/dev/null

pids=()
cleanup() {
  trap - EXIT INT TERM
  for p in "${pids[@]:-}"; do [ -n "$p" ] && kill -INT "$p" 2>/dev/null || true; done
  for p in "${pids[@]:-}"; do [ -n "$p" ] && wait "$p" 2>/dev/null || true; done
  "$psql" -q "$admin_url" -c "drop database if exists $db with (force)" >/dev/null 2>&1 || true
  [ "$db_was_running" = no ] && scripts/db.sh stop >/dev/null
  rm -rf "$STAFET_HOME"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# Shows a command, then runs it.
run() { printf '\n$ %s\n' "$*"; "$@"; }

# Starts a process in the background; waits for its first line.
start() {
  local log="$STAFET_HOME/$1.log"; shift
  "$@" >"$log" 2>"$log.err" &
  pids+=($!)
  for _ in $(seq 100); do [ -s "$log" ] && break; sleep 0.1; done
  [ -s "$log" ] || { cat "$log.err" >&2; exit 1; }
  cat "$log"
}

printf '$ stafet serve --dev\n'
start server stafet serve --dev --listen "127.0.0.1:$port"
run stafet team demo --member "$(stafet whoami | awk '$1 == "principal" {print $2}')"
run stafet agent apply examples/echo
run stafet agent apply examples/reviewer
run stafet runner enroll demo --agent agent:demo/echo --agent agent:demo/reviewer
run stafet grant runner:demo host pool:demo
printf '\n$ stafet runner start demo\n'
start runner stafet runner start demo

# The helper: agent:inbox routes tasks posted with no `for`, by rules;
# agent:feed links posts to open tasks, with a scripted decider. Each part
# signs in with its own key. examples/helper/helper.yaml says how.
echo
echo '$ stafet api-key new agent:inbox ... (and agent:feed)'
stafet api-key new agent:inbox --name demo-inbox --ttl 1d --out "$STAFET_HOME/inbox.token" >/dev/null
stafet api-key new agent:feed --name demo-feed --ttl 1d --out "$STAFET_HOME/feed.token" >/dev/null
run stafet grant agent:inbox read channel:demo
run stafet grant agent:feed read channel:demo
for c in feed helper; do
  run stafet grant agent:feed read channel:$c
  run stafet grant agent:feed post channel:$c
done
run stafet grant agent:demo/reviewer read channel:demo
cp examples/helper/helper.yaml examples/helper/rules.yaml "$STAFET_HOME/"
sed -i.bak "s#\.\./deciders/link-all.sh#$root/examples/deciders/link-all.sh#" "$STAFET_HOME/helper.yaml"
printf '\n$ stafet helper start --config examples/helper/helper.yaml\n'
STAFET_URL="http://127.0.0.1:$port" \
  STAFET_INBOX_TOKEN="$(cat "$STAFET_HOME/inbox.token")" \
  STAFET_FEED_TOKEN="$(cat "$STAFET_HOME/feed.token")" \
  start helper stafet helper start --config "$STAFET_HOME/helper.yaml"

new() { stafet task new demo "$1" --for "$2" | awk '{print $2}'; }
echo
echo '$ stafet task new demo ... (three tasks, one with no --for)'
hello="$(new "say hello to the demo" agent:demo/echo)"
review="$(stafet task new demo "the login change" --label kind=review | awk '{print $2}')"
unclear="$(new "the unclear one" agent:demo/reviewer)"
stafet task wait "$hello" --timeout 30s >/dev/null
stafet task wait "$review" --timeout 30s >/dev/null
for _ in $(seq 50); do
  stafet --json task show "$unclear" | grep -q '"state": "blocked"' && break; sleep 0.2
done

# The unclear task is open, so a post that matters to it reaches its
# agent's feed.
run stafet post demo "the login service is frozen until Friday"
entry=""
for _ in $(seq 50); do
  entry="$(stafet --json read feed/demo/reviewer 2>/dev/null | grep -o '"id": "msg_[0-9a-f]*"' | head -1 | cut -d'"' -f4 || true)"
  [ -n "$entry" ] && break; sleep 0.2
done
[ -n "$entry" ] || { echo "the feed wrote no entry" >&2; exit 1; }

run stafet task list --state all
run stafet read "$review"
run stafet task show "$unclear"
run stafet read "$entry"
echo
