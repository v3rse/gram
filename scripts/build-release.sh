#!/bin/sh
# Build the Linux x86-64 tester bundle and its SHA-256 file.
#
# Pack gram, the fcitx5 add-on, desktop files and notices. The build signs
# the archive when GRAM_SIGNING_KEY is set (GRAM-46)
# and it does not publish a GitHub release.
#
#   scripts/build-release.sh --out target/release-bundle
set -eu

die() {
    printf '%s\n' "$1" >&2
    exit 1
}

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)

hash_of() {
    sha256sum "$1" | awk 'NR==1 { print $1 }'
}

version=
target=
binary=
addon=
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

binary=${binary:-$repo/target/release/gram}
addon=${addon:-$repo/target/addon/libgramaddon.so}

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

if [ "$fixture" -eq 0 ]; then
    [ "$target" = x86_64-unknown-linux-gnu ] || die "Unsupported Linux release target: $target"
    "$repo/scripts/check-local-only.sh" "$binary"
elif [ -n "${GRAM_SIGNING_KEY:-}" ]; then
    die "Fixture bundles cannot be signed."
fi

for need in "$binary" "$addon" "$notice" "$desktop" "$unit" "$license" "$addon_descriptor" "$icon_dir/gram.svg"; do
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

name=gram-$version-$target
work=$out/work
rm -rf "$work"
stage=$work/$name
mkdir -p "$stage/lib" \
    "$stage/share/icons/hicolor/scalable/apps" \
    "$stage/share/icons/hicolor/symbolic/apps"
cp "$binary" "$stage/gram"
chmod 755 "$stage/gram"
cp "$addon" "$stage/lib/libgramaddon.so"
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
printf '%s\n' "$version" > "$stage/VERSION"
printf '%s\n' "$target" > "$stage/TARGET"
if [ -n "$licenses" ]; then
    cp "$licenses" "$stage/share/THIRD_PARTY_LICENSES.txt"
else
    "$binary" licenses > "$stage/share/THIRD_PARTY_LICENSES.txt"
fi
(cd "$stage" && sha256sum gram lib/libgramaddon.so > share/SHA256SUMS)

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
