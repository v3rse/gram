#!/usr/bin/env bash
# The build can write only this file on the runner. The proof sees it read-only.
set -euo pipefail
version=${GITHUB_REF_NAME#v}
name=gram-$version-x86_64-unknown-linux-gnu
archive=$RUNNER_TEMP/$name.tar.gz
toolchain=$(dirname "$(dirname "$(rustup which rustc)")")
touch "$archive"

# Keep container output out of the runner's workflow command parser.
marker=$(cat /proc/sys/kernel/random/uuid)
echo "::stop-commands::$marker"
trap 'echo "::$marker::"' EXIT
docker run --rm -i -v "$PWD:/src:ro" -v "$toolchain:/rust:ro" \
    -v "$RUNNER_TEMP/uv-x86_64-unknown-linux-musl/uv:/usr/local/bin/uv:ro" \
    -v "$archive:/bundle" -e "VERSION=$version" -w /src gram-tools bash -euo pipefail <<'BUILD'
export PATH=/rust/bin:$PATH
# The checkout stays read-only. Cargo and CMake write inside this container.
mkdir /work
cp -a . /work/
cd /work
cargo fetch --locked
cargo build --locked --release -j 4 -p gram --features local-only
test "$(target/release/gram version | awk 'NR==1 { print $1 }')" = "$VERSION"
cmake -S addon -B target/addon -G Ninja
cmake --build target/addon -j 4
scripts/build-release.sh --fetch --out target/release-bundle
scripts/check-release-signature.sh target/signature-check
cd target/release-bundle
sha256sum --check *.tar.gz.sha256
cat "gram-$VERSION-x86_64-unknown-linux-gnu.tar.gz" > /bundle
BUILD

printf '%s' "$MESSAGE" | base64 -d > "$RUNNER_TEMP/message"
printf '%s' "$SIGNATURE" | base64 -d > "$RUNNER_TEMP/message.sig"
docker run --rm -i --network none --user "$(id -u):$(id -g)" --cap-drop ALL \
    -v "$PWD/scripts/check-signing-key.sh:/check:ro" -v "$archive:/bundle:ro" \
    -v "$RUNNER_TEMP/message:/tmp/message:ro" -v "$RUNNER_TEMP/message.sig:/tmp/message.sig:ro" \
    -e "VERSION=$version" -e "NAME=$name" gram-tools bash -euo pipefail <<'VERIFY'
tar -xOzf /bundle "$NAME/VERSION" | cmp - <(echo "$VERSION")
tar -xOzf /bundle "$NAME/TARGET" | cmp - <(echo x86_64-unknown-linux-gnu)
/check verify /bundle /tmp
VERIFY
