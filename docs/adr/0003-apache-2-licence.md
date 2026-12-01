# gram is licensed under Apache-2.0 and is free

- Status: accepted (2026-12-01)
- Ticket: GRAM-19 "Grilling: Licence, key storage and settings"
- Inputs: GRAM-5 (bring-your-own providers, branch `research/byo-providers`), ADR 0002 (Proofbird NOTICE and Wikipedia credit)

gram is open source under **Apache-2.0** alone, not an MIT/Apache dual licence, and v1 is free. The user wants the fewest legal surprises: Apache-2.0 has an explicit patent grant, and it is the licence of gram's two Correction engines, Proofbird and Harper, so gram already follows its NOTICE rules. Every dependency is compatible: Hex and Rune are MIT, llama.cpp is MIT, and fcitx5 (which the add-on plugs into) is LGPL.

## Considered

- **MIT, like Hex and Rune.** Shorter and simpler, but it has no patent clause. Hex uses MIT, so this would be the obvious choice to copy, and that makes Apache-2.0 the surprising one.
- **MIT OR Apache-2.0**, the usual Rust dual licence. Rejected because two licences are more to understand, with no gain for a solo project.
- **GPL-3.0-or-later.** It would stop closed forks, but it adds rules about compatibility and sharing source that the user didn't want to manage.
- **Closed or source-available.** Then OpenAI's "Sign in with ChatGPT" plan usage would need an application to OpenAI. v1 doesn't ship that sign-in, but an open, free gram keeps it available without applying.

## Consequences

- A paid gram, if one ever comes, must apply to OpenAI before it offers ChatGPT plan sign-in. Pricing belongs to a later public-release map.
- Before any public release, a licence check (for example `cargo-deny`) runs in CI so that no incompatible dependency gets in.
