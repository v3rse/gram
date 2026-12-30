# Opt-in reliability telemetry

- Status: proposed
- Issue: [#449](https://github.com/v3rse/gram/issues/449)

## Decision

Beta testers can share the outcome of a writing action. This helps us distinguish a refused write from a model failure or an empty result.
Sharing defaults to off for every profile. Welcome and Privacy & Apps use the same switch. Linux terminal Setup asks a separate question with No as the default. The general `--yes` flag cannot grant consent.

The zero-user-text invariant applies before queueing, to the preview and to the wire.
Never collect prose, replacements, clipboard contents, window titles, URLs, document names, Dictionary words or email addresses.
Never include app IDs, model names, provider names, paths, credentials, text lengths, offsets, error messages or log lines.
Core classifies editor metadata locally. Only an enum leaves that step.
[Core events](../../crates/gram-core/src/telemetry.rs) contain numbers and closed enums. No string field or arbitrary map is available to callers.
The [daemon](../../crates/gram/src/telemetry.rs) supplies the envelope. It accepts only a parsed RFC 4122 UUID v4 and limits OS versions to numeric components or a fixed fallback.

Opting in creates a random ID in `config.toml`. A reset creates a new one. Switching off removes it in Settings.
Opt-out, invalid configuration and ID changes stop the worker and clear the queue and preview.
An attempt belongs to the session in which it started. No later session receives its result.
Stopping cannot retract data already sent. The ID links events across restarts. Like any HTTP service, the receiver can see the source IP address.

## Version 1

Send `POST /api/telemetry` to `https://gram.nanaadane.dev` with these headers.

```http
Content-Type: application/json
X-Gram-Schema: 1
User-Agent: gram/<version>
```

The UTF-8 JSON body has exactly these fields. Its size must not exceed 16,384 bytes.

| Key | Value |
| --- | --- |
| `schema_version` | Integer 1 |
| `install_id` | Lowercase hyphenated UUID v4 string |
| `app_version` | Package version string |
| `os` | `linux` or `macos` |
| `os_version` | Major.minor string for the Linux kernel or macOS product version, or `unknown` |
| `arch` | Build architecture string, such as `x86_64` or `aarch64` |
| `events` | Array of 1 to 50 event objects |

Each event has exactly these fields. Include both optional keys with JSON `null` when absent.

| Key | Value |
| --- | --- |
| `ts_ms` | u64, Unix time in milliseconds at completion |
| `flow` | `fix`, `review`, `rewrite`, `always_on_hint`, `undo`, `model_download` |
| `outcome` | `ok`, `partial`, `unconfirmed`, `refused`, `nothing_to_fix`, `cancelled`, `error` |
| `reason` | Fixed reason string below or null |
| `kind` | Fixed error kind string below or null |
| `model_tier` | `fast`, `balanced`, `accurate`, `external`, `unknown` |
| `editor_kind` | `web_chromium`, `web_gecko`, `electron`, `native`, `unknown` |
| `edit_count` | u32, confirmed edits or number of Corrections found for Quiet hints |
| `latency_ms` | u32, elapsed milliseconds including time waiting for a user decision |

The codes reuse the [diagnostic labels](../../crates/gram-core/src/logline.rs).
Reasons are `selection_timeout`, `key_timeout`, `selection_mismatch`, `text_mismatch`, `selected_text_mismatch`, `focus_lost`, `ambiguous_boundary`, `range_unsupported`, `key_post_failed`, `changed`, `access_denied`, `invalid_range`, `unsupported`, `unavailable` and `incomplete`.

Kinds are `text_changed`, `no_field`, `access_denied`, `invalid_range`, `needs_restart`, `unavailable`, `keyring_unavailable`, `keyring_locked`, `platform_unavailable`, `unsupported`, `corrector_unavailable`, `invalid_correction`, `rate_limited`, `timeout`, `auth`, `bad_output`, `download_failed`, `checksum_mismatch`, `download_cancelled`, `blocked_app`, `password`, `player_missing` and `player_failed`.

## Consequences

Writing never waits for the network. A full 100-event queue drops new events. The worker flushes after two seconds or 50 events.
It refuses redirects and proxies, sets a three-second timeout and drops failures without retry or disk storage.
The preview shows the latest recorded event in memory. It does not confirm delivery. Results undercount offline sessions and cannot measure individual writing quality.
