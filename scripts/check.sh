#!/usr/bin/env bash
# Everything that must pass before a change lands.
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/db.sh start >/dev/null
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
scripts/test-sdks.sh
