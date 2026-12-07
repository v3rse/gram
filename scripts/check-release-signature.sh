#!/bin/sh
# Prove the release signing script with a throwaway key. The key is deleted
# before this script returns. It is not the release key and it is not uploaded.
set -eu

work=${1:?Pass a directory under the worktree, not /tmp}
case $work in
    /tmp | /tmp/*) printf '%s\n' "Refusing to write the signing check to /tmp." >&2; exit 1 ;;
    /*) ;;
    *) work=$(pwd)/$work ;;
esac

here=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
mkdir -p "$work/pack/gram-fixture"
openssl genpkey -algorithm Ed25519 -out "$work/key.pem"
printf '0.0.0\n' > "$work/pack/gram-fixture/VERSION"
printf 'x86_64-unknown-linux-gnu\n' > "$work/pack/gram-fixture/TARGET"
printf 'gram-fixture\n' > "$work/pack/gram-fixture/payload"
tar -czf "$work/payload" -C "$work/pack" gram-fixture
GRAM_SIGNING_KEY=$(cat "$work/key.pem")
export GRAM_SIGNING_KEY
"$here/sign-release.sh" "$work/payload"
test -s "$work/payload.manifest.sig"
if [ -e "$work/.signing-key.pem" ]; then
    printf '%s\n' "The signer wrote the private key to a file." >&2
    exit 1
fi
sha=$(sha256sum "$work/payload" | awk 'NR==1 { print $1 }')
printf 'gram-release-v2\n0.0.0\nx86_64-unknown-linux-gnu\n%s\n' "$sha" > "$work/expected"
cmp "$work/expected" "$work/payload.manifest"
openssl pkey -in "$work/key.pem" -pubout -out "$work/pub.pem"
openssl pkeyutl -verify -pubin -inkey "$work/pub.pem" -rawin -in "$work/payload.manifest" -sigfile "$work/payload.manifest.sig" >/dev/null
rm -f "$work/key.pem"
printf '%s\n' "Signed and verified a fixture bundle."
