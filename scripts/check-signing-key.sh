#!/bin/sh
# Prove the release signing key is the one the packaged gram binary will check.
#
# Two steps, so the packaged binary never runs where the private key is:
#
#   GRAM_SIGNING_KEY=... scripts/check-signing-key.sh sign   <dir>
#       Signs a fixture message with the key. Writes <dir>/message and <dir>/message.sig.
#       The key goes to openssl on standard input and is never written to a file.
#
#   scripts/check-signing-key.sh verify <bundle.tar.gz> <dir>
#       Unpacks gram from the bundle exactly as it ships and runs
#       `gram verify-signature <dir>/message <dir>/message.sig`.
#       gram checks the signature with the public key compiled into it. This is the key
#       update checks use, whatever file or build setting supplied it.
#
# The fixture is not a release manifest. gram's updater refuses it.
set -eu
set +x

die() {
    printf '%s\n' "$1" >&2
    exit 1
}

mode=${1:?Pass sign or verify}
case $mode in
    sign)
        dir=${2:?Pass a directory}
        key_text=${GRAM_SIGNING_KEY:-}
        if [ -z "$key_text" ]; then
            die "GRAM_SIGNING_KEY is not set. A tagged release is not signed with a placeholder."
        fi
        case $dir in
            /tmp | /tmp/*) die "Refusing to write the signing check to /tmp." ;;
        esac
        mkdir -p "$dir"
        chmod 700 "$dir"
        printf 'gram-key-check\n%s\n' "$(date +%s)-$$" > "$dir/message"
        if [ -f "$key_text" ]; then
            openssl pkeyutl -sign -inkey "$key_text" -rawin -in "$dir/message" -out "$dir/message.sig"
        else
            printf '%s\n' "$key_text" | openssl pkeyutl -sign -inkey /dev/stdin -rawin -in "$dir/message" -out "$dir/message.sig"
        fi
        printf '%s\n' "Signed a key-check fixture."
        ;;
    verify)
        bundle=${2:?Pass the bundle}
        dir=${3:?Pass the directory the sign step used}
        [ -f "$dir/message" ] && [ -f "$dir/message.sig" ] || die "The sign step has not run."
        rm -rf "$dir/packaged"
        mkdir -p "$dir/packaged"
        tar -xzf "$bundle" -C "$dir/packaged" --wildcards '*/gram'
        binary=$(echo "$dir"/packaged/*/gram)
        [ -x "$binary" ] || die "The bundle has no gram binary."
        if ! "$binary" verify-signature "$dir/message" "$dir/message.sig"; then
            die "The packaged gram does not hold the key this release is signed with. Refusing to sign."
        fi
        ;;
    *)
        die "Pass sign or verify."
        ;;
esac
