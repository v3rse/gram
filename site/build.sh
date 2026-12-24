#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
out=target/site

for source in site/index.html site/styles.css site/demo/gram-demo.js \
    assets/icon/gram.svg assets/icon/favicon.svg
do
    if [ ! -f "$source" ]; then
        printf 'Site build is missing %s\n' "$source" >&2
        exit 1
    fi
done

mkdir -p "$out/assets" "$out/demo"
cp site/index.html site/styles.css "$out/"
cp assets/icon/gram.svg assets/icon/favicon.svg "$out/assets/"
cp site/demo/gram-demo.js "$out/demo/"
printf 'Built %s\n' "$out"
