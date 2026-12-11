#!/usr/bin/env bash
# Stage the Lexical composer fixture for scripts/check-chromium.sh (suite "lexical").
#
#   scripts/qa/prepare-lexical.sh [DIR]
#
# Installs a pinned Lexical from npm into DIR (default target/qa-lexical) without running
# package scripts, then writes DIR/index.html from scripts/fixtures/lexical-composer.html
# with an import map, so the page runs from file:// and loads nothing from the network.
# Prints DIR. Run it before the private session: it needs npm, jq and the network once.
set -euo pipefail

repo=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
dir=${1:-$repo/target/qa-lexical}
version=0.53.0

command -v npm >/dev/null || { echo 'SKIP: npm is needed to stage Lexical.' >&2; exit 77; }
mkdir -p "$dir"
dir=$(realpath -- "$dir")
if [[ $(jq -r .version "$dir/node_modules/lexical/package.json" 2>/dev/null) != "$version" ]]; then
    printf '{"private":true}\n' >"$dir/package.json"
    npm install --prefix "$dir" --ignore-scripts --no-audit --no-fund --silent \
        "lexical@$version" "@lexical/rich-text@$version" "@lexical/history@$version" >&2
fi

python3 -I - "$dir" "$repo/scripts/fixtures/lexical-composer.html" <<'PY'
import json, sys
from pathlib import Path

dir, page = Path(sys.argv[1]), Path(sys.argv[2])
modules = dir / 'node_modules'
imports = {}


def pick(target):
    """The browser ESM file for one export, following the usual conditions."""
    while isinstance(target, dict):
        for condition in ('browser', 'import', 'production', 'default'):
            if condition in target:
                target = target[condition]
                break
        else:
            return None
    return target


manifests = [*modules.glob('*/package.json'), *modules.glob('@*/*/package.json')]
for manifest in sorted(manifests):
    package = json.loads(manifest.read_text())
    exports = package.get('exports')
    if isinstance(exports, str) or (isinstance(exports, dict) and not any(k.startswith('.') for k in exports)):
        exports = {'.': exports}
    for key, target in (exports or {}).items():
        target = pick(target)
        if not key.startswith('.') or '*' in key or not isinstance(target, str):
            continue
        if not target.endswith(('.js', '.mjs')):
            continue
        name = package['name'] + key[1:]
        imports[name] = './' + str((manifest.parent / target).resolve().relative_to(dir))
missing = [name for name in ('lexical', '@lexical/rich-text', '@lexical/history') if name not in imports]
if missing:
    sys.exit(f'Lexical exports not found: {missing}')
text = page.read_text()
marker = '<!-- IMPORTMAP -->'
assert marker in text
importmap = '<script type="importmap">' + json.dumps({'imports': imports}) + '</script>'
(dir / 'index.html').write_text(text.replace(marker, importmap))
PY
printf '%s\n' "$dir"
