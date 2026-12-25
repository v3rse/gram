#!/bin/sh
# Build the Linux x86-64 tester bundle and its SHA-256 file.
#
# The bundle holds the gram binary, the fcitx5 add-on, the int8 Proofbird
# weights, ONNX Runtime 1.32.0, licences, the systemd user unit and the
# launcher entry. It signs the archive when GRAM_SIGNING_KEY is set (GRAM-46)
# and it does not publish a GitHub release.
#
#   scripts/build-release.sh --fetch --out target/release-bundle
#
# Tests pass the inputs and --fixture. --fixture skips the pinned asset
# checksums. A real bundle refuses weights or a runtime whose SHA-256 is not
# the one in docs/correction-assets.md.
set -eu

die() {
    printf '%s\n' "$1" >&2
    exit 1
}

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)

# Pinned per target in docs/correction-assets.md.
resolve_target_pins() {
    case $1 in
        x86_64-unknown-linux-gnu)
            WEIGHTS_SHA=5526337897d5a46a24843f72044354441f78a0f183fecbb9e9bbcd3b40e64bf5
            RUNTIME_NAME=libonnxruntime.so.1.32.0
            RUNTIME_SHA=6c1585d1bbf45b0712ea4a21b705c5fcb4ba04ff2e30f1fbf81a49faf658638f
            WHEEL_SHA=99e1074c4b2197accd5073052a465361be17b89c093b8ffb6e6bd8f986c52df8
            WHEEL_URL=https://files.pythonhosted.org/packages/a3/81/55845186c20cba59f614991f4065dea148e48eeb9749893768c85ce64327/onnxruntime-1.32.0-cp312-cp312-manylinux_2_28_x86_64.whl
            WHEEL_LIB_PATH=onnxruntime/capi/libonnxruntime.so.1.32.0
            ;;
        aarch64-apple-darwin)
            WEIGHTS_SHA=5526337897d5a46a24843f72044354441f78a0f183fecbb9e9bbcd3b40e64bf5
            RUNTIME_NAME=libonnxruntime.1.32.0.dylib
            RUNTIME_SHA=fa585fabbea65b823b9a8f7e27d46aee3989d1be7e36b528203d3a1fd613aae7
            WHEEL_SHA=d52510bbbcc880c13b826f7d75cdf33ac5cf0bb864d960000fc29ce73f0cb83e
            WHEEL_URL=https://files.pythonhosted.org/packages/6f/a4/480cd367bc135dd9951c89d461cc6af6be9302cd2ce91e231f6cb0e7ee1b/onnxruntime-1.32.0-cp312-cp312-macosx_14_0_arm64.whl
            WHEEL_LIB_PATH=onnxruntime/capi/libonnxruntime.1.32.0.dylib
            ;;
        *)
            WEIGHTS_SHA=
            RUNTIME_NAME=libonnxruntime.so.1.32.0
            RUNTIME_SHA=
            WHEEL_SHA=
            WHEEL_URL=
            WHEEL_LIB_PATH=
            ;;
    esac
}

require_target_pins() {
    if [ -n "$WEIGHTS_SHA" ] && [ -n "$RUNTIME_SHA" ]; then
        return 0
    fi
    die "No pinned release assets are configured for target $target."
}

hash_of() {
    sha256sum "$1" | awk 'NR==1 { print $1 }'
}

version=
target=
binary=
addon=
runtime=
weights=
onnx_license=
onnx_notices=
licenses=
notice=$repo/NOTICE
desktop=$repo/data/gram.desktop
unit=$repo/data/gram.service
license=$repo/LICENSE
addon_descriptor=$repo/data/gram-addon.conf.in
icon_dir=$repo/assets/icon
SYMBOLIC_ICONS='gram.tray-symbolic gram.tray-muted-symbolic gram.tray-needs-setup-symbolic'
ICON_SIZES='16 22 24 32 48 64 128 256 512'
out=
fixture=0
fetch=0

while [ $# -gt 0 ]; do
    case $1 in
        --version)
            version=$2
            shift 2
            ;;
        --target)
            target=$2
            shift 2
            ;;
        --binary)
            binary=$2
            shift 2
            ;;
        --addon)
            addon=$2
            shift 2
            ;;
        --runtime)
            runtime=$2
            shift 2
            ;;
        --weights)
            weights=$2
            shift 2
            ;;
        --onnx-license)
            onnx_license=$2
            shift 2
            ;;
        --onnx-notices)
            onnx_notices=$2
            shift 2
            ;;
        --licenses)
            licenses=$2
            shift 2
            ;;
        --notice)
            notice=$2
            shift 2
            ;;
        --out)
            out=$2
            shift 2
            ;;
        --fixture)
            fixture=1
            shift
            ;;
        --fetch)
            fetch=1
            shift
            ;;
        *)
            die "Unknown argument: $1"
            ;;
    esac
done

out=${out:-$repo/target/release-bundle}
case $out in
    /tmp | /tmp/*) die "Refusing to write the release bundle to /tmp." ;;
    /*) ;;
    *) out=$repo/$out ;;
esac

if [ "$fetch" -eq 1 ]; then
    binary=${binary:-$repo/target/release/gram}
    addon=${addon:-$repo/target/addon/libgramaddon.so}
fi

if [ -n "$binary" ] && [ -f "$binary" ]; then
    reported=$("$binary" version 2>/dev/null | awk 'NR==1 { print $1 }' || true)
    case $reported in
        ''|*[!0-9A-Za-z._+-]*) reported= ;;
    esac
    reported_target=$("$binary" target 2>/dev/null | awk 'NR==1 { print $1 }' || true)
    case $reported_target in
        ''|[!a-z0-9]*|*[!a-z0-9_-]*) reported_target= ;;
    esac
else
    reported=
    reported_target=
fi
if [ -n "$version" ] && [ -n "$reported" ] && [ "$version" != "$reported" ]; then
    die "The bundle version $version does not match the binary's version $reported."
fi
version=${version:-$reported}
if [ -z "$version" ]; then
    die "Pass --version, or a gram binary that prints its version. The bundle does not assume 0.1.0."
fi
if [ -n "$target" ] && [ -n "$reported_target" ] && [ "$target" != "$reported_target" ]; then
    die "The bundle target $target does not match the binary's target $reported_target."
fi
target=${target:-${reported_target:-x86_64-unknown-linux-gnu}}
case $version in
    *[!0-9A-Za-z._+-]*) die "The bundle version is not safe to use in a file name or a URL." ;;
esac
case $target in
    ''|[!a-z0-9]*|*[!a-z0-9_-]*) die "The bundle target is not valid: $target" ;;
esac
[ "${#target}" -le 64 ] || die "The bundle target is too long: $target"

resolve_target_pins "$target"

if [ "$fixture" -eq 0 ]; then
    require_target_pins
    "$repo/scripts/check-local-only.sh" "$binary"
elif [ -n "${GRAM_SIGNING_KEY:-}" ] || [ "$fetch" -eq 1 ]; then
    die "Fixture bundles cannot fetch assets or be signed."
fi

if [ "$fetch" -eq 1 ]; then
    require_target_pins
    [ -n "$WHEEL_URL" ] && [ -n "$WHEEL_SHA" ] && [ -n "$WHEEL_LIB_PATH" ] || \
        die "No pinned ONNX Runtime wheel is configured for target $target."
    cache=$out/cache
    case $cache in
        /tmp | /tmp/*) die "Refusing to download release files into /tmp." ;;
    esac
    mkdir -p "$cache"
    wheel=$cache/onnxruntime-1.32.0.whl
    curl --fail --silent --show-error --location --output "$wheel" "$WHEEL_URL"
    wheel_hash=$(hash_of "$wheel")
    if [ "$wheel_hash" != "$WHEEL_SHA" ]; then
        die "SHA-256 mismatch for the ONNX Runtime wheel. Expected $WHEEL_SHA."
    fi
    runtime=$cache/$RUNTIME_NAME
    onnx_license=$cache/LICENSE
    onnx_notices=$cache/ThirdPartyNotices.txt
    unzip -p "$wheel" "$WHEEL_LIB_PATH" > "$runtime"
    unzip -p "$wheel" onnxruntime/LICENSE > "$onnx_license"
    unzip -p "$wheel" onnxruntime/ThirdPartyNotices.txt > "$onnx_notices"
    model_dir=$(uv run "$repo/scripts/prepare-proofbird.py" | awk 'END { print }')
    weights=$cache/model.per-tensor.onnx
    cp "$model_dir/model.per-tensor.onnx" "$weights"
fi

for need in "$binary" "$addon" "$runtime" "$weights" "$onnx_license" "$onnx_notices" "$notice" "$desktop" "$unit" "$license" "$addon_descriptor" "$icon_dir/gram.svg"; do
    if [ -z "$need" ] || [ ! -f "$need" ]; then
        die "Release input is missing: ${need:-"(not set)"}"
    fi
done
for icon in $SYMBOLIC_ICONS; do
    need=$icon_dir/$icon.svg
    [ -f "$need" ] || die "Release input is missing: $need"
done
for size in $ICON_SIZES; do
    need=$icon_dir/hicolor/${size}x${size}/apps/gram.png
    if [ ! -f "$need" ]; then
        die "Release input is missing: $need"
    fi
done

if [ "$fixture" -eq 0 ]; then
    weights_hash=$(hash_of "$weights")
    runtime_hash=$(hash_of "$runtime")
    if [ "$weights_hash" != "$WEIGHTS_SHA" ]; then
        die "SHA-256 mismatch for model.per-tensor.onnx. Expected $WEIGHTS_SHA."
    fi
    if [ "$runtime_hash" != "$RUNTIME_SHA" ]; then
        die "SHA-256 mismatch for $RUNTIME_NAME. Expected $RUNTIME_SHA."
    fi
else
    weights_hash=$(hash_of "$weights")
    runtime_hash=$(hash_of "$runtime")
fi

name=gram-$version-$target
work=$out/work
rm -rf "$work"
stage=$work/$name
mkdir -p "$stage/lib" "$stage/share/onnxruntime" \
    "$stage/share/icons/hicolor/scalable/apps" \
    "$stage/share/icons/hicolor/symbolic/apps"
cp "$binary" "$stage/gram"
chmod 755 "$stage/gram"
cp "$addon" "$stage/lib/libgramaddon.so"
cp "$runtime" "$stage/lib/$RUNTIME_NAME"
cp "$weights" "$stage/model.per-tensor.onnx"
cp "$desktop" "$stage/share/gram.desktop"
cp "$unit" "$stage/share/gram.service"
cp "$notice" "$stage/share/NOTICE"
cp "$license" "$stage/share/LICENSE"
cp "$addon_descriptor" "$stage/share/gram-addon.conf.in"
cp "$icon_dir/gram.svg" "$stage/share/icons/hicolor/scalable/apps/gram.svg"
for icon in $SYMBOLIC_ICONS; do
    cp "$icon_dir/$icon.svg" "$stage/share/icons/hicolor/symbolic/apps/"
    # The tray advertises share/icons as its IconThemePath. When Quickshell's theme lookup
    # misses, it loads <IconThemePath>/<IconName> as a file, with no extension.
    cp "$icon_dir/$icon.svg" "$stage/share/icons/$icon"
done
for size in $ICON_SIZES; do
    mkdir -p "$stage/share/icons/hicolor/${size}x${size}/apps"
    cp "$icon_dir/hicolor/${size}x${size}/apps/gram.png" \
        "$stage/share/icons/hicolor/${size}x${size}/apps/gram.png"
done
cp "$onnx_license" "$stage/share/onnxruntime/LICENSE"
cp "$onnx_notices" "$stage/share/onnxruntime/ThirdPartyNotices.txt"
printf '%s\n' "$version" > "$stage/VERSION"
printf '%s\n' "$target" > "$stage/TARGET"
if [ -n "$licenses" ]; then
    cp "$licenses" "$stage/share/THIRD_PARTY_LICENSES.txt"
else
    "$binary" licenses > "$stage/share/THIRD_PARTY_LICENSES.txt"
fi
printf '%s  %s\n%s  %s\n' \
    "$weights_hash" model.per-tensor.onnx \
    "$runtime_hash" "lib/$RUNTIME_NAME" \
    > "$stage/share/SHA256SUMS"

mkdir -p "$out"
archive=$out/$name.tar.gz
tar --sort=name --mtime='UTC 2026-01-01' --owner=0 --group=0 --numeric-owner \
    --mode='u=rwX,go=rX' \
    -C "$work" -czf "$archive" "$name"
printf '%s  %s\n' "$(hash_of "$archive")" "$name.tar.gz" > "$archive.sha256"
# The installer that ships with this release knows which release it is, so its
# default URL is this version's bundle and never another.
sed "s/^EMBEDDED_RELEASE_VERSION=''/EMBEDDED_RELEASE_VERSION='$version'/" \
    "$repo/scripts/install.sh" > "$out/install.sh"
chmod 755 "$out/install.sh"
if ! grep -q "^EMBEDDED_RELEASE_VERSION='$version'\$" "$out/install.sh"; then
    die "Could not stamp install.sh with version $version."
fi
if [ -n "${GRAM_SIGNING_KEY:-}" ]; then
    "$repo/scripts/sign-release.sh" "$archive"
fi
printf '%s\n' "$archive"
