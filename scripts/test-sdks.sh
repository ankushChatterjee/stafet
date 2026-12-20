#!/usr/bin/env bash
# Both SDKs' tests, against a real `stafet serve --dev` on a database of
# their own, dropped afterwards.
set -euo pipefail
cd "$(dirname "$0")/.."
admin="$(scripts/db.sh start)"
db="stafet_sdks_$$"
scripts/db.sh psql -q -c "create database $db"
trap 'scripts/db.sh psql -q -c "drop database if exists $db with (force)"' EXIT
export STAFET_DATABASE_URL="${admin%/*}/$db"
cargo build -q -p stafet
(cd stafet-sdk-python && python3 -m unittest discover -s tests -t .)
(cd stafet-sdk-typescript && { [ -d node_modules ] || npm ci --silent; } && npm test --silent)
