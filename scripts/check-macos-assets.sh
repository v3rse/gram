#!/usr/bin/env bash
# Stage the real pinned assets, then exercise Fix or Rewrite without IP access.
set -euo pipefail

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$repo"
check=fix_from_dev_bundle
bundle_args=(--correction-assets)
while [ "$#" -gt 0 ]; do
    case "$1" in
        --rewrite)
            check=rewrite_with_bundled_supervisor
            shift
            ;;
        --binary|--identity|--dmg-out)
            if [ "$#" -lt 2 ]; then
                printf 'check-macos-assets: %s requires a value\n' "$1" >&2
                exit 1
            fi
            bundle_args+=("$1" "$2")
            shift 2
            ;;
        --out)
            printf 'check-macos-assets: the fixture uses a temporary output directory\n' >&2
            exit 1
            ;;
        -h|--help)
            printf '%s\n' 'Usage: scripts/check-macos-assets.sh [--rewrite] [mac-dev.sh options except --out]'
            exit 0
            ;;
        *)
            bundle_args+=("$1")
            shift
            ;;
    esac
done
scratch=$(mktemp -d /tmp/gram-assets.XXXXXX)
trap 'rm -rf "$scratch"' EXIT

export GRAM_LOCAL_DATA="$scratch/Library/Application Support/gram"
export XDG_CACHE_HOME="$scratch/cache"
export TMPDIR="$scratch/tmp"
mkdir -p "$TMPDIR"

scripts/mac-dev.sh "${bundle_args[@]}" --out "$scratch"
cargo test --locked -p gram --test local_real -- --ignored --exact real_download
cargo test --locked -p gram --test macos_assets --no-run

export GRAM_MACOS_APP="$scratch/gram.app"
# llama-server and its client still need Unix sockets. Block IP for the tests and their children.
profile='(version 1) (allow default) (deny network-bind (local ip "*:*")) (deny network-outbound (remote ip "*:*"))'
/usr/bin/sandbox-exec -p "$profile" cargo test --locked --offline -p gram --test macos_assets -- --ignored --exact "$check"
