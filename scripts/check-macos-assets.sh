#!/usr/bin/env bash
# Stage the real pinned assets, then exercise Fix or Rewrite without IP access.
set -euo pipefail

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$repo"
check=fix_from_dev_bundle
if [ "${1:-}" = --rewrite ]; then
    check=rewrite_with_bundled_supervisor
    shift
fi
scratch=$(mktemp -d /tmp/gram-assets.XXXXXX)
trap 'rm -rf "$scratch"' EXIT

export GRAM_LOCAL_DATA="$scratch/Library/Application Support/gram"
export XDG_CACHE_HOME="$scratch/cache"
export TMPDIR="$scratch/tmp"
mkdir -p "$TMPDIR"

scripts/mac-dev.sh --correction-assets --out "$scratch" "$@"
cargo test --locked -p gram --test local_real -- --ignored --exact real_download
cargo test --locked -p gram --test macos_assets --no-run

export GRAM_MACOS_APP="$scratch/gram.app"
# llama-server and its client still need Unix sockets. Block IP for the tests and their children.
profile='(version 1) (allow default) (deny network-bind (local ip "*:*")) (deny network-outbound (remote ip "*:*"))'
/usr/bin/sandbox-exec -p "$profile" cargo test --locked --offline -p gram --test macos_assets -- --ignored --exact "$check"
