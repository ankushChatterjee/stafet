#!/usr/bin/env bash
# A project-local Postgres for development and tests: scripts/db.sh start|stop|status|url|reset|psql [args]
# Data lives in .dev/pg; nothing outside this folder is touched. Binaries: $STAFET_PG_BIN, else the first found.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
data="$root/.dev/pg"; port="${STAFET_PG_PORT:-54329}"
url="postgres://stafet@127.0.0.1:$port/postgres"
find_bin() {
  if [ -n "${STAFET_PG_BIN:-}" ]; then echo "$STAFET_PG_BIN"; return; fi
  local d
  for d in "$(dirname "$(command -v initdb 2>/dev/null || echo /none/x)")" \
    /opt/homebrew/opt/postgresql@*/bin /usr/local/opt/postgresql@*/bin /usr/lib/postgresql/*/bin \
    /Applications/Postgres.app/Contents/Versions/latest/bin /Users/Shared/DBngin/postgresql/*/bin; do
    [ -x "$d/initdb" ] && [ -x "$d/pg_ctl" ] && { echo "$d"; return; }
  done
  echo "no Postgres binaries found: install Postgres 17+, or set STAFET_PG_BIN" >&2; exit 1
}
running() { "$bin/pg_ctl" -D "$data" status >/dev/null 2>&1; }
bin="$(find_bin)"
case "${1:-start}" in
  start)
    if [ ! -f "$data/PG_VERSION" ]; then
      mkdir -p "$root/.dev"
      "$bin/initdb" -D "$data" -U stafet -A trust -E UTF8 --locale=C >"$root/.dev/initdb.log"
    fi
    running || "$bin/pg_ctl" -D "$data" -w -l "$root/.dev/pg.log" \
      -o "-p $port -c listen_addresses=127.0.0.1 -c unix_socket_directories='' -c max_connections=300 -c shared_buffers=128MB" start >/dev/null
    echo "$url" ;;
  stop) running && "$bin/pg_ctl" -D "$data" -m fast stop >/dev/null; echo stopped ;;
  status) running && echo "running  $url" || echo "stopped" ;;
  url) echo "$url" ;;
  psql) shift; exec "$bin/psql" "$url" "$@" ;;
  reset) running && "$bin/pg_ctl" -D "$data" -m immediate stop >/dev/null || true; rm -rf "$data"; exec "$0" start ;;
  *) echo "usage: scripts/db.sh start|stop|status|url|reset|psql [args]" >&2; exit 2 ;;
esac
