#!/usr/bin/env python3
"""Check local links in the contributor entry points and stale branch commands."""
import re
import sys
from pathlib import Path
from urllib.parse import unquote

root = Path(__file__).resolve().parent.parent
sources = {
    root / 'AGENTS.md': None,
    root / 'docs/development.md': ('## 1. Read First', '## 2. Prerequisites'),
    root / 'docs/architecture.md': ('# Architecture', '## Workspace Crates'),
}
errors = []
for source, bounds in sources.items():
    content = source.read_text()
    section = content if bounds is None else content.split(bounds[0], 1)[1].split(bounds[1], 1)[0]
    for link in re.findall(r'(?<!!)\[[^\]]+\]\(([^ )]+)', section):
        if '://' in link or link.startswith('mailto:'):
            continue
        path, _, fragment = unquote(link).partition('#')
        target = (source.parent / path).resolve() if path else source
        if not target.exists():
            errors.append(f'{source.relative_to(root)}: missing {link}')
        elif fragment and target.is_file():
            headings = re.findall(r'^#{1,6}\s+(.+?)\s*#*$', target.read_text(), re.M)
            slugs = [re.sub(r'[^\w\- ]', '', h.lower()).replace(' ', '-') for h in headings]
            if fragment not in slugs:
                errors.append(f'{source.relative_to(root)}: missing anchor {link}')
    if re.search(r'git\s+(?:checkout|switch)\s+(?:-b\s+)?(?:master|develop)\b|git\s+push\s+origin\s+(?:master|develop)\b', content):
        errors.append(f'{source.relative_to(root)}: stale branch example')
if errors:
    print('\n'.join(errors), file=sys.stderr)
    sys.exit(1)
print('Contributor entry points: links and branch examples OK')
