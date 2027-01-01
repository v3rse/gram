#!/usr/bin/env bash
# Test offline Practice, or explicitly stage Local AI for an offline Rewrite.
set -euo pipefail

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$repo"
check=offline_practice_and_bundle_doctor
bundle_args=()
build_dmg=0
release_image=0
dmg_out=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --release-image)
            if [ "$#" -ne 2 ] || [ -z "$2" ] || [ -z "${GRAM_EXPECTED_VERSION:-}" ]; then
                printf 'check-macos-assets: expected a final image path and GRAM_EXPECTED_VERSION.\n' >&2
                exit 1
            fi
            release_image=1
            build_dmg=1
            dmg_out=$2
            shift 2
            ;;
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
                '  --dmg  Run from a temporary read-only disk image. --dmg-out <path> keeps the image.' \
                '  --release-image <path>  Check the existing stapled image on a release tag.'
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

if [ "$release_image" -eq 1 ]; then
    scripts/hdiutil-retry.sh verify "$dmg_out"
else
    if [ "$build_dmg" -eq 1 ]; then
        dmg_out=${dmg_out:-$scratch/gram-arm64.dmg}
        bundle_args+=(--dmg-out "$dmg_out")
    fi
    bundle_args+=(--out "$scratch")
    scripts/mac-dev.sh "${bundle_args[@]}"
fi
if [ "$check" = rewrite_with_bundled_supervisor ]; then
    cargo test --locked -p gram --test local_real -- --ignored --exact real_download
fi
cargo test --locked -p gram --test macos_assets --no-run

GRAM_MACOS_APP="$scratch/gram.app"
if [ "$build_dmg" -eq 1 ]; then
    rm -rf "$GRAM_MACOS_APP"
    mkdir "$mount_dir"
    scripts/hdiutil-retry.sh attach "$dmg_out" -nobrowse -readonly -mountpoint "$mount_dir"
    mounted=1
    GRAM_MACOS_APP="$mount_dir/gram.app"
    if [ "$release_image" -eq 1 ]; then
        python3 -I scripts/sign-macos.py verify-app "$GRAM_MACOS_APP"
    else
        codesign --verify --deep --strict --verbose=2 "$GRAM_MACOS_APP"
    fi
    binary="$GRAM_MACOS_APP/Contents/MacOS/gram"
    test "$("$binary" target)" = aarch64-apple-darwin
    if [ -n "${GRAM_EXPECTED_VERSION:-}" ] && [ "$("$binary" version)" != "$GRAM_EXPECTED_VERSION" ]; then
        printf 'check-macos-assets: mounted gram version differs from the release version.\n' >&2
        exit 1
    fi
    scripts/check-local-only.sh "$binary"
    printf 'check-macos-assets: verified the mounted Local-only arm64 app\n'
fi
python3 -I scripts/release-macos.py check-app "$GRAM_MACOS_APP"
export GRAM_MACOS_APP
# llama-server and its client still need Unix sockets. Block IP for the tests and their children.
profile='(version 1) (allow default) (deny network-bind (local ip "*:*")) (deny network-outbound (remote ip "*:*"))'
/usr/bin/sandbox-exec -p "$profile" cargo test --locked --offline -p gram --test macos_assets -- --ignored --exact "$check"
