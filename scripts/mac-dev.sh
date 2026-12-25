#!/usr/bin/env bash
# Build and sign the macOS dev gram.app bundle (and optionally an unsigned .dmg).
#
# By default, signs with a stable local code-signing identity so macOS
# Accessibility grants survive rebuilds:
#   1. --identity <id> or $GRAM_MACOS_SIGN_IDENTITY if specified
#   2. An existing valid "gram Dev" identity in the login keychain
#   3. An existing valid "Apple Development:" identity in the login keychain
#   4. Otherwise creates a self-signed "gram Dev" certificate in the login
#      keychain once and trusts it for Code Signing in the user trust domain
#      (no sudo).
#
# Dev builds never fall back to ad-hoc signing. Pass --ad-hoc only in CI.
set -euo pipefail

BUNDLE_ID="io.github.v3rse.gram"
LOCAL_CERT_NAME="gram Dev"

die() {
    printf 'mac-dev: %s\n' "$1" >&2
    exit 1
}

usage() {
    cat <<'EOF'
Usage: scripts/mac-dev.sh [options]

Build, package, and sign gram.app on Apple Silicon macOS.

Options:
  --release           Build with `cargo build --locked --release -p gram --features local-only` (default: debug)
  --binary <path>     Package an existing `gram` binary instead of running cargo build
  --out <dir>         Output directory (default: target/macos-dev)
  --identity <id>     Code-signing identity name or 40-char SHA-1 (overrides auto-selection)
  --ad-hoc            Sign ad-hoc (`-`); intended for CI only (resets Accessibility grants)
  --correction-assets Stage verified Proofbird and ONNX Runtime assets (requires uv)
  --dmg               Also create a Local-only unsigned .dmg in <out>/gram-<version>-arm64.dmg
  --dmg-out <path>    Write the unsigned .dmg to an explicit path (implies --dmg)
  -h, --help          Show this help text

Environment:
  GRAM_MACOS_SIGN_IDENTITY   Default signing identity when --identity is not passed.
EOF
}

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
release=0
binary=
out=
explicit_id=${GRAM_MACOS_SIGN_IDENTITY:-}
ad_hoc=0
correction_assets=0
build_dmg=0
dmg_out=

while [ $# -gt 0 ]; do
    case $1 in
        --release)
            release=1
            shift
            ;;
        --binary)
            [ $# -ge 2 ] || die "--binary requires a path"
            binary=$2
            shift 2
            ;;
        --out)
            [ $# -ge 2 ] || die "--out requires a directory"
            out=$2
            shift 2
            ;;
        --identity)
            [ $# -ge 2 ] || die "--identity requires a certificate name or SHA-1"
            explicit_id=$2
            shift 2
            ;;
        --ad-hoc)
            ad_hoc=1
            shift
            ;;
        --correction-assets)
            correction_assets=1
            shift
            ;;
        --dmg)
            build_dmg=1
            shift
            ;;
        --dmg-out)
            [ $# -ge 2 ] || die "--dmg-out requires a path"
            build_dmg=1
            dmg_out=$2
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "Unknown argument: $1 (pass --help for usage)"
            ;;
    esac
done

if [ "$(uname -s)" != "Darwin" ]; then
    die "scripts/mac-dev.sh must be run on macOS (Darwin)."
fi

if [ "$ad_hoc" -eq 1 ] && [ -n "$explicit_id" ]; then
    die "--ad-hoc cannot be combined with --identity or GRAM_MACOS_SIGN_IDENTITY."
fi

if [ "$explicit_id" = "-" ]; then
    die "Ad-hoc signing ('-') is not allowed in dev mode; use --ad-hoc only for CI."
fi

for tool in codesign plutil iconutil python3 security xattr; do
    command -v "$tool" >/dev/null 2>&1 || die "Required macOS tool not found: $tool"
done
if [ "$correction_assets" -eq 1 ]; then
    command -v uv >/dev/null 2>&1 || die "--correction-assets requires uv."
fi
if [ "$build_dmg" -eq 1 ]; then
    command -v hdiutil >/dev/null 2>&1 || die "Required macOS tool not found: hdiutil"
fi

out=${out:-$repo/target/macos-dev}
case $out in
    /*) ;;
    *) out=$PWD/$out ;;
esac
[ "$out" != "/" ] || die "Refusing to write to /."

if [ -n "$binary" ]; then
    case $binary in
        /*) ;;
        *) binary=$PWD/$binary ;;
    esac
    [ -f "$binary" ] || die "Binary not found: $binary"
else
    if [ "$release" -eq 1 ]; then
        (cd "$repo" && cargo build --locked --release -p gram --features local-only)
        binary=$repo/target/release/gram
    elif [ "$build_dmg" -eq 1 ]; then
        (cd "$repo" && cargo build --locked -p gram --features local-only)
        binary=$repo/target/debug/gram
    else
        (cd "$repo" && cargo build --locked -p gram)
        binary=$repo/target/debug/gram
    fi
    [ -f "$binary" ] || die "Expected built binary not found: $binary"
fi

if [ "$release" -eq 1 ] || [ "$build_dmg" -eq 1 ]; then
    "$repo/scripts/check-local-only.sh" "$binary"
fi
version=$("$binary" version 2>/dev/null | awk 'NR==1 { print $1 }' || true)
case $version in
    ''|*[!0-9A-Za-z._+-]*)
        die "Could not read a valid version from $binary version (got: '${version:-empty}')."
        ;;
esac

plist_template=$repo/packaging/macos/Info.plist
icon_source=$repo/assets/icon/gram.icns
hicolor_dir=$repo/assets/icon/hicolor
[ -f "$plist_template" ] || die "Missing Info.plist template: $plist_template"
[ -f "$icon_source" ] || die "Missing base icon archive: $icon_source"

app_dir=$out/gram.app
staging=$out/gram.app.staging
tmp=$(mktemp -d)
chmod 700 "$tmp"
cleanup() {
    rm -rf "$tmp" "$staging"
}
trap cleanup EXIT

find_valid_identity_by_sha() {
    local target=$1
    security find-identity -v -p codesigning 2>/dev/null | awk -v target="$target" '
        toupper($2) == toupper(target) && $2 ~ /^[0-9A-Fa-f]{40}$/ { print $2; exit }
    '
}

find_valid_identity_by_prefix() {
    local prefix=$1
    security find-identity -v -p codesigning 2>/dev/null | awk -v prefix="$prefix" '
        index($0, prefix) > 0 && $2 ~ /^[0-9A-Fa-f]{40}$/ { print $2; exit }
    '
}

resolve_login_keychain() {
    local kc
    kc=$(security login-keychain 2>/dev/null | sed -n 's/^[[:space:]]*"\{0,1\}\([^"]*\)"\{0,1\}[[:space:]]*$/\1/p' | head -n 1 || true)
    if [ -z "$kc" ]; then
        kc=$HOME/Library/Keychains/login.keychain-db
    fi
    [ -f "$kc" ] || die "Login keychain not found at $kc."
    printf '%s\n' "$kc"
}

ensure_local_signing_identity() {
    local sha login_kc openssl_bin
    sha=$(find_valid_identity_by_prefix "\"$LOCAL_CERT_NAME\"")
    if [ -n "$sha" ]; then
        printf '%s\n' "$sha"
        return 0
    fi

    sha=$(find_valid_identity_by_prefix '"Apple Development:')
    if [ -n "$sha" ]; then
        printf '%s\n' "$sha"
        return 0
    fi

    login_kc=$(resolve_login_keychain)

    # Reuse an existing untrusted cert if a previous run imported it before trust succeeded.
    if ! (security find-certificate -c "$LOCAL_CERT_NAME" -p "$login_kc" > "$tmp/cert.pem" 2>/dev/null && [ -s "$tmp/cert.pem" ]); then
        if [ -x /usr/bin/openssl ]; then
            openssl_bin=/usr/bin/openssl
        else
            openssl_bin=$(command -v openssl || true)
            [ -n "$openssl_bin" ] || die "openssl is required to create the '$LOCAL_CERT_NAME' signing certificate."
        fi

        cat > "$tmp/openssl.cnf" <<EOF
[ req ]
default_bits       = 2048
distinguished_name = req_distinguished_name
x509_extensions    = v3_codesign
prompt             = no

[ req_distinguished_name ]
CN = $LOCAL_CERT_NAME

[ v3_codesign ]
basicConstraints       = critical, CA:false
keyUsage               = critical, digitalSignature
extendedKeyUsage       = critical, codeSigning
subjectKeyIdentifier   = hash
EOF

        "$openssl_bin" req -x509 -newkey rsa:2048 -nodes \
            -keyout "$tmp/key.pem" -out "$tmp/cert.pem" \
            -days 3650 -config "$tmp/openssl.cnf" >/dev/null 2>&1 \
            || die "Failed to generate self-signed certificate '$LOCAL_CERT_NAME'."

        "$openssl_bin" pkcs12 -export \
            -inkey "$tmp/key.pem" -in "$tmp/cert.pem" \
            -out "$tmp/identity.p12" -name "$LOCAL_CERT_NAME" -passout pass: >/dev/null 2>&1 \
            || die "Failed to pack PKCS#12 identity for '$LOCAL_CERT_NAME'."

        security import "$tmp/identity.p12" \
            -k "$login_kc" \
            -P "" \
            -T /usr/bin/codesign \
            -T /usr/bin/security >/dev/null \
            || die "Failed to import '$LOCAL_CERT_NAME' into $login_kc."
    fi

    # Trust strictly for code signing in the user trust domain (never sudo / -d).
    if ! security add-trusted-cert -r trustRoot -p codeSign -k "$login_kc" "$tmp/cert.pem"; then
        die "Could not trust '$LOCAL_CERT_NAME' for code signing. Run from a macOS GUI terminal session (or open Keychain Access -> login -> '$LOCAL_CERT_NAME' -> Trust -> Code Signing: Always Trust) and re-run."
    fi

    sha=$(find_valid_identity_by_prefix "\"$LOCAL_CERT_NAME\"")
    [ -n "$sha" ] || die "Created '$LOCAL_CERT_NAME', but 'security find-identity -v -p codesigning' still does not report it as valid."
    printf '%s\n' "$sha"
}

if [ "$ad_hoc" -eq 1 ]; then
    sign_id="-"
    printf 'mac-dev: using ad-hoc signing (CI only; Accessibility grants will not survive rebuilds)\n'
elif [ -n "$explicit_id" ]; then
    case $explicit_id in
        [0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f])
            sign_id=$(find_valid_identity_by_sha "$explicit_id")
            ;;
        *)
            sign_id=$(find_valid_identity_by_prefix "\"$explicit_id\"")
            ;;
    esac
    [ -n "$sign_id" ] || die "Signing identity not found or untrusted for code signing: $explicit_id"
else
    sign_id=$(ensure_local_signing_identity)
fi

# Build a native macOS .icns via iconutil from the repo's hicolor PNGs and the
# 1024 px ic10 PNG inside assets/icon/gram.icns so non-Retina and Retina slots match Apple's tool.
iconset=$tmp/gram.iconset
mkdir -p "$iconset"
cp "$hicolor_dir/16x16/apps/gram.png" "$iconset/icon_16x16.png"
cp "$hicolor_dir/32x32/apps/gram.png" "$iconset/icon_16x16@2x.png"
cp "$hicolor_dir/32x32/apps/gram.png" "$iconset/icon_32x32.png"
cp "$hicolor_dir/64x64/apps/gram.png" "$iconset/icon_32x32@2x.png"
cp "$hicolor_dir/128x128/apps/gram.png" "$iconset/icon_128x128.png"
cp "$hicolor_dir/256x256/apps/gram.png" "$iconset/icon_128x128@2x.png"
cp "$hicolor_dir/256x256/apps/gram.png" "$iconset/icon_256x256.png"
cp "$hicolor_dir/512x512/apps/gram.png" "$iconset/icon_256x256@2x.png"
cp "$hicolor_dir/512x512/apps/gram.png" "$iconset/icon_512x512.png"

python3 - "$icon_source" "$iconset/icon_512x512@2x.png" <<'PY'
import pathlib
import struct
import sys

icns = pathlib.Path(sys.argv[1]).read_bytes()
out = pathlib.Path(sys.argv[2])
if icns[:4] != b"icns":
    raise SystemExit("Invalid icns header")

offset = 8
while offset + 8 <= len(icns):
    tag = icns[offset:offset + 4]
    length = struct.unpack(">I", icns[offset + 4:offset + 8])[0]
    if length < 8 or offset + length > len(icns):
        raise SystemExit("Corrupt icns chunk")
    if tag == b"ic10":
        payload = icns[offset + 8:offset + length]
        if not payload.startswith(b"\x89PNG\r\n\x1a\n"):
            raise SystemExit("ic10 chunk is not a PNG")
        out.write_bytes(payload)
        sys.exit(0)
    offset += length

raise SystemExit("Missing ic10 (1024x1024 PNG) chunk in assets/icon/gram.icns")
PY

iconutil -c icns -o "$tmp/gram.icns" "$iconset"

mkdir -p "$out"
rm -rf "$staging"
mkdir -p "$staging/Contents/MacOS" "$staging/Contents/Resources"
sed "s/@VERSION@/$version/g" "$plist_template" > "$staging/Contents/Info.plist"
plutil -lint -s "$staging/Contents/Info.plist"
printf 'APPL????' > "$staging/Contents/PkgInfo"
cp "$binary" "$staging/Contents/MacOS/gram"
chmod 755 "$staging/Contents/MacOS/gram"
cp "$tmp/gram.icns" "$staging/Contents/Resources/gram.icns"
if [ "$correction_assets" -eq 1 ]; then
    runtime=$(uv run "$repo/scripts/prepare-proofbird.py" --stage-macos-bundle "$staging/Contents")
    cp "$repo/NOTICE" "$repo/LICENSE" "$staging/Contents/Resources/"
    codesign --verify --strict "$runtime"
    runtime_size=$(stat -f %z "$runtime")
    runtime_hash=$(shasum -a 256 < "$runtime")
fi
xattr -cr "$staging"

# Sign the enclosing app only. The pinned dylib already carries Microsoft's signature.
codesign --force --sign "$sign_id" "$staging"
if [ "$correction_assets" -eq 1 ]; then
    [ -f "$runtime" ] && [ ! -L "$runtime" ] &&
        [ "$(stat -f %z "$runtime")" = "$runtime_size" ] &&
        [ "$(shasum -a 256 < "$runtime")" = "$runtime_hash" ] ||
        die "Signing changed the pinned dylib."
fi
codesign --verify --deep --strict --verbose=2 "$staging"
rm -rf "$app_dir"
mv "$staging" "$app_dir"

printf 'mac-dev: signed %s (%s)\n' "$app_dir" "$BUNDLE_ID"
codesign -dvv "$app_dir" 2>&1 | grep -E '^(Identifier|Format|CodeDirectory|Authority|TeamIdentifier)=' || true

if [ "$build_dmg" -eq 1 ]; then
    dmg_path=${dmg_out:-$out/gram-$version-arm64.dmg}
    case $dmg_path in
        /*) ;;
        *) dmg_path=$PWD/$dmg_path ;;
    esac
    mkdir -p "$(dirname "$dmg_path")"
    dmg_stage=$tmp/dmg
    mkdir -p "$dmg_stage"
    ditto "$app_dir" "$dmg_stage/gram.app"
    ln -s /Applications "$dmg_stage/Applications"
    rm -f "$dmg_path"
    "$repo/scripts/hdiutil-retry.sh" create \
        -volname "gram" \
        -srcfolder "$dmg_stage" \
        -ov \
        -format UDZO \
        "$dmg_path" >/dev/null
    "$repo/scripts/hdiutil-retry.sh" verify "$dmg_path" >/dev/null
    printf 'mac-dev: created unsigned dmg %s\n' "$dmg_path"
fi
