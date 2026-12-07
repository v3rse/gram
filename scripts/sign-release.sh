#!/bin/sh
# Sign a gram release bundle. The private key stays out of the repo.
#
#   GRAM_SIGNING_KEY='-----BEGIN PRIVATE KEY-----...' scripts/sign-release.sh bundle.tar.gz
#
# GRAM_SIGNING_KEY is the PEM text, or a path to a PEM file. When it is unset
# this script prints a note and does not sign.
#
# It writes two files beside the archive:
#   <archive>.manifest      "gram-release-v2\n<version>\n<target>\n<sha256 of the archive>\n"
#   <archive>.manifest.sig  the raw 64-byte ed25519 signature over those exact bytes
# The version and target are read from the archive's VERSION and TARGET files.
# gram and install.sh check the signature on the manifest first, and take the
# version, target, and digest from it.
#
# PEM text is passed to openssl on stdin. This script does not write the
# private key to a file. An optional second argument is a copy of install.sh.
# The public key is written into that copy so the installer can refuse an
# unsigned bundle.
set -eu
# A caller that traces the shell would print the key. Turn tracing off.
set +x
LC_ALL=C
export LC_ALL

die() {
    printf '%s\n' "$1" >&2
    exit 1
}

archive=${1:?Pass the bundle to sign}
install_script=${2:-}
key_text=${GRAM_SIGNING_KEY:-}

if [ -z "$key_text" ]; then
    printf '%s\n' "GRAM_SIGNING_KEY is not set. The bundle is not signed, and gram will refuse it as an update." >&2
    exit 0
fi

case $archive in
    /tmp | /tmp/*) die "Refusing to sign a file in /tmp." ;;
esac

work=$(CDPATH= cd -- "$(dirname "$archive")" && pwd)
archive=$work/$(basename "$archive")
message=$archive.manifest
public=$work/.signing-public.pem
cleanup() {
    rm -f "$public"
}
trap cleanup EXIT

sha=$(sha256sum "$archive" | awk 'NR==1 { print $1 }' | tr 'A-F' 'a-f')
version=$(tar -xOzf "$archive" --wildcards '*/VERSION' 2>/dev/null | awk 'NR==1 { gsub(/[[:space:]]/, ""); print }' || true)
case $version in
    ''|v*|V*|*[!0-9A-Za-z._+-]*) die "The bundle has no valid VERSION file, so it cannot be signed." ;;
esac
[ "${#version}" -le 64 ] || die "The bundle has no valid VERSION file, so it cannot be signed."
target=$(tar -xOzf "$archive" --wildcards '*/TARGET' 2>/dev/null | awk 'NR==1 { gsub(/[[:space:]]/, ""); print }' || true)
case $target in
    ''|[!a-z0-9]*|*[!a-z0-9_-]*) die "The bundle has no valid TARGET file, so it cannot be signed." ;;
esac
[ "${#target}" -le 64 ] || die "The bundle has no valid TARGET file, so it cannot be signed."
printf 'gram-release-v2\n%s\n%s\n%s\n' "$version" "$target" "$sha" > "$message"
if [ -f "$key_text" ]; then
    openssl pkeyutl -sign -inkey "$key_text" -rawin -in "$message" -out "$archive.manifest.sig"
    openssl pkey -in "$key_text" -pubout -out "$public"
else
    printf '%s\n' "$key_text" | openssl pkeyutl -sign -inkey /dev/stdin -rawin -in "$message" -out "$archive.manifest.sig"
    printf '%s\n' "$key_text" | openssl pkey -pubout -out "$public"
fi

if [ -n "$install_script" ]; then
    python3 - "$install_script" "$public" <<'PY'
import pathlib, sys
script, public = sys.argv[1], sys.argv[2]
text = pathlib.Path(script).read_text()
marker = "EMBEDDED_UPDATE_PUBLIC_KEY=''"
if marker not in text:
    raise SystemExit("install.sh has no public-key placeholder")
pem = pathlib.Path(public).read_text().strip().replace("'", "'\\''")
pathlib.Path(script).write_text(
    text.replace(marker, "EMBEDDED_UPDATE_PUBLIC_KEY='" + pem + "'", 1)
)
PY
fi

printf '%s\n%s\n' "$message" "$archive.manifest.sig"
