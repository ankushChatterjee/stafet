#!/usr/bin/env bash
# Puts the OpenBao that Stafet is tested with in a folder: scripts/get-bao.sh DIR
# It is the program `stafet serve` runs as its credential store
# (docs/07_secrets.md). To move to a newer one, change the version and the
# sums, from the release's checksums file, and run scripts/check.sh.
set -euo pipefail
version=2.7.4
dir=${1:?usage: scripts/get-bao.sh DIR}
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) for=linux_amd64 sum=07da74902ea02b35acf06dd5e446e02fd8dd982f82ca06a0ae6c4e27a38d0cd4 ;;
  Linux-aarch64) for=linux_arm64 sum=983ce6e4c9bc431d2f8767f72286bb4989859c3526ecc30c529d2c36a7c098b8 ;;
  Darwin-arm64) for=darwin_arm64 sum=b6eeaff4e61f884b497ce7eaf5324e9689747b93f5138dac9f53fdc915859791 ;;
  Darwin-x86_64) for=darwin_amd64 sum=e2a123f91a24b9c068ad5709c3fc5f81b716190a7129b7ec3497a55fc746115e ;;
  *) echo "no OpenBao for $(uname -sm)" >&2; exit 1 ;;
esac
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL -o "$tmp/bao.tar.gz" \
  "https://github.com/openbao/openbao/releases/download/v$version/openbao_${version}_$for.tar.gz"
if command -v sha256sum >/dev/null; then check=(sha256sum); else check=(shasum -a 256); fi
echo "$sum  $tmp/bao.tar.gz" | "${check[@]}" -c - >/dev/null
tar -xzf "$tmp/bao.tar.gz" -C "$tmp" bao
mkdir -p "$dir"
install -m 755 "$tmp/bao" "$dir/bao"
"$dir/bao" version
