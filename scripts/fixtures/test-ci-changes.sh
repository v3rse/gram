#!/usr/bin/env bash
set -euo pipefail

classifier="$(cd "$(dirname "$0")/.." && pwd)/ci-changes.sh"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
git init -q
mkdir -p crates docs site
touch crates/native.rs docs/guide.md site/index.html
commit() {
  git add -A
  git -c user.name=Fixture -c user.email=fixture@users.noreply.github.com commit -qm fixture
}
commit
base=$(git rev-parse HEAD)

expect() {
  local description=$1 expected=$2 actual
  actual=$("$classifier" "${3:-$base}")
  if [[ "$actual" != "$expected" ]]; then
    printf '%s: expected\n%s\ngot\n%s\n' "$description" "$expected" "$actual" >&2
    exit 1
  fi
}
docs_only=$'code=false\nmacos=false\nsite=false'
website=$'code=true\nmacos=false\nsite=true'
native=$'code=true\nmacos=true\nsite=false'
mixed=$'code=true\nmacos=true\nsite=true'

echo doc > docs/guide.md
commit
expect 'docs only' "$docs_only"

echo site > site/index.html
commit
expect 'website and docs' "$website"

echo native > $'crates/newline\nREADME.md'
commit
expect 'website and native, including a newline in a path' "$mixed"

git reset -q --hard "$base"
git mv crates/native.rs site/native.rs
commit
expect 'native moved into website' "$mixed"

git reset -q --hard "$base"
git mv site/index.html crates/index.html
commit
expect 'website moved into native' "$mixed"

git reset -q --hard "$base"
git mv site/index.html site/new.html
commit
expect 'move within website' "$mixed"

git reset -q --hard "$base"
echo native > crates/native.rs
commit
expect 'native only' "$native"
expect 'unknown base' "$mixed" 1111111111111111111111111111111111111111
expect 'new branch' "$mixed" 0000000000000000000000000000000000000000
divergent=$(git rev-parse HEAD)
git reset -q --hard "$base"
expect 'divergent base' "$mixed" "$divergent"

printf 'CI diff classifier fixtures passed.\n'
