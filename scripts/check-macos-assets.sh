#!/usr/bin/env bash
# Stage the real pinned assets, then exercise Fix or Rewrite without IP access.
set -euo pipefail

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$repo"
check=fix_from_dev_bundle
bundle_args=(--correction-assets)
build_dmg=0
dmg_out=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --rewrite)
            check=rewrite_with_bundled_supervisor
            shift
            ;;
        --dmg)
            build_dmg=1
            shift
            ;;
        --binary|--identity|--dmg-out)
            if [ "$#" -lt 2 ]; then
                printf 'check-macos-assets: %s requires a value\n' "$1" >&2
                exit 1
            fi
            if [ "$1" = --dmg-out ]; then
                build_dmg=1
                dmg_out=$2
            else
                bundle_args+=("$1" "$2")
            fi
            shift 2
            ;;
        --out)
            printf 'check-macos-assets: the fixture uses a temporary output directory\n' >&2
            exit 1
            ;;
        -h|--help)
            printf '%s\n' 'Usage: scripts/check-macos-assets.sh [--rewrite] [--dmg] [mac-dev.sh options except --out]' \
                '  --dmg  Run from a temporary read-only disk image. --dmg-out <path> keeps the image.'
            exit 0
            ;;
        *)
            bundle_args+=("$1")
            shift
            ;;
    esac
done
scratch=$(mktemp -d /tmp/gram-assets.XXXXXX)
mount_dir="$scratch/mount"
mounted=0
cleanup() {
    if [ "$mounted" -eq 1 ]; then
        scripts/hdiutil-retry.sh detach "$mount_dir" -quiet || exit 1
        printf 'check-macos-assets: detached the test image\n'
    fi
    # Never recursively remove a mount point, even after an interrupted attach.
    if [ -d "$mount_dir" ]; then
        rmdir "$mount_dir" || exit 1
    fi
    rm -rf "$scratch"
}
trap cleanup EXIT

export GRAM_LOCAL_DATA="$scratch/Library/Application Support/gram"
export XDG_CACHE_HOME="$scratch/cache"
export TMPDIR="$scratch/tmp"
mkdir -p "$TMPDIR"

if [ "$build_dmg" -eq 1 ]; then
    dmg_out=${dmg_out:-$scratch/gram-arm64.dmg}
    bundle_args+=(--dmg-out "$dmg_out")
fi
scripts/mac-dev.sh "${bundle_args[@]}" --out "$scratch"
cargo test --locked -p gram --test local_real -- --ignored --exact real_download
cargo test --locked -p gram --test macos_assets --no-run

GRAM_MACOS_APP="$scratch/gram.app"
if [ "$build_dmg" -eq 1 ]; then
    rm -rf "$GRAM_MACOS_APP"
    mkdir "$mount_dir"
    scripts/hdiutil-retry.sh attach "$dmg_out" -nobrowse -readonly -mountpoint "$mount_dir"
    mounted=1
    GRAM_MACOS_APP="$mount_dir/gram.app"
    codesign --verify --deep --strict --verbose=2 "$GRAM_MACOS_APP"
    resources="$GRAM_MACOS_APP/Contents/Resources"
    for file in LICENSE NOTICE proofbird/NOTICE ONNXRuntime-LICENSE ONNXRuntime-ThirdPartyNotices.txt; do
        test -s "$resources/$file"
    done
    cmp "$repo/LICENSE" "$resources/LICENSE"
    cmp "$repo/NOTICE" "$resources/NOTICE"
    grep -Fq 'FP32 model.onnx to per-tensor int8' "$resources/NOTICE"
    grep -Fq 'model.per-tensor.onnx' "$resources/NOTICE"
    upstream_hash=$(shasum -a 256 < "$resources/proofbird/NOTICE" | cut -d ' ' -f1)
    test "$upstream_hash" = b1db6f06881c41881f7defbde425122f6c4c29c1eaec33fea7c43bde4170e7a3
    binary="$GRAM_MACOS_APP/Contents/MacOS/gram"
    test "$("$binary" target)" = aarch64-apple-darwin
    if [ -n "${GRAM_EXPECTED_VERSION:-}" ] && [ "$("$binary" version)" != "$GRAM_EXPECTED_VERSION" ]; then
        printf 'check-macos-assets: mounted gram version differs from the release version.\n' >&2
        exit 1
    fi
    scripts/check-local-only.sh "$binary"
    printf 'check-macos-assets: verified the mounted Local-only arm64 app and notices\n'
fi
export GRAM_MACOS_APP
# llama-server and its client still need Unix sockets. Block IP for the tests and their children.
profile='(version 1) (allow default) (deny network-bind (local ip "*:*")) (deny network-outbound (remote ip "*:*"))'
/usr/bin/sandbox-exec -p "$profile" cargo test --locked --offline -p gram --test macos_assets -- --ignored --exact "$check"
