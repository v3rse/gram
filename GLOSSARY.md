# Glossary

## Correction

A specific, small fix to text the user typed: spelling, grammar, punctuation, or clarity. Each correction can be accepted or rejected on its own.

_Avoid_: fix, edit, suggestion (when the correction is meant)

## Rewrite

A new version of a selected passage, made on the user's request for a chosen tone or purpose. Unlike a correction, it replaces the passage as a whole.

_Avoid_: rephrase, generate

## Text access

gram's ability to reach the field the user is typing in, inside another app. It is exactly four jobs: read the text, locate part of it (or the whole field) on screen, replace part of it, and watch for a change of focus or text. Watch only says that something may have changed and carries no text; gram then reads to confirm. Everything gram does in other apps goes through these four jobs.

_Avoid_: injection, hooking, scraping

## On-request

The trigger mode where gram runs a full check of the focused field or selection when the user presses its hotkey. Always available.

_Avoid_: manual mode

## Always-on

The opt-in trigger mode where gram watches the focused field, checks the text when the user pauses typing, and shows that it found Corrections without changing anything. The user still triggers gram to apply or review them. Off by default. Settings → Writing asks **How much help**: **Quiet hints** turns it on and **Only when asked** turns it off.

_Avoid_: live mode, background checking, autocorrect

## Live spelling

An experiment in Settings → Writing → Try it here. After the user finishes a word, the built-in spelling engine checks it on the device and gram offers one suggestion for that word. Nothing changes until the user accepts. A word the user keeps, or a fix the user undoes, stays as typed for that occurrence only. Off by default, saved as `[live_spelling] practice`, and limited to the practice field. `gram_core::LiveSpelling` holds the state apart from the window.

_Avoid_: autocorrect, live mode

## Spelling in other apps

A separate Linux option in Settings → Labs that shows one local spelling suggestion near the caret. The writer makes any change in the editor. Ignoring the suggestion leaves the word eligible for later checks. Off by default, saved as `[live_spelling] other_apps`.

_Avoid_: autocorrect, live mode

## Apply-and-undo

The flow where gram applies all Corrections without asking, briefly shows what changed, and lets one keystroke revert them all. The local LLM finishes one sentence at a time, and gram applies each when it is ready. It is still one change to revert.

_Avoid_: auto-fix, autocorrect

## Instant spelling-only Fix

An optional experiment in Settings → Labs. Fix uses built-in spelling without a model download or an AI request. Review and Quiet hints keep using the selected Correction engine.

## Peek before Fix

An optional experiment in Settings → Labs. The first Fix shows the proposed Corrections together. The second Fix applies the batch. Typing dismisses it.

## Pre-checked checklist

A Peek before Fix preview with all changes selected. The writer can uncheck changes before the second Fix applies the rest.

## Click to revert

A Labs option that lets the writer undo one change on the Fix result card. The Undo shortcut restores all remaining changes within the same seven seconds.

## Review

The flow where gram shows the proposed Corrections and the user accepts or rejects each one. The user chooses Review or Apply-and-undo with a keystroke each time they trigger gram. Review asks about one step at a time. A step is one Correction, except that an `a`/`an` change and the Correction on the word right after it are one step, because accepting only one of them would leave a new error.

_Avoid_: popup, suggestion mode

## Shortcut

The chord that starts Fix, Review or Rewrite from any app, such as `Super+.`. gram has one for each action. The user sets them in Settings → General. They are stored in the `[hotkeys]` table of `config.toml`.

_Avoid_: hotkey, keybinding, bind (for the chord itself)

## Writing language

The language of the text gram is correcting. It is not the language of gram's own screens. gram supports English only today.

_Avoid_: locale, UI language, app language

## Dictionary

The user's own list of words that gram treats as correct and never changes. Its words are **Protected text**. Settings calls its section **Personal Dictionary**.

_Avoid_: word list, custom words, vocabulary

## Blocklist

The apps gram never reads, whether the user triggers it or **Always-on** is enabled. Password fields are never read in any app, whether or not the app is listed. Settings shows it in Privacy & Apps as **Pause gram in an app**.

_Avoid_: denylist, excluded apps, ignore list

## Protected text

Text gram never changes, whatever an engine proposes: names, numbers, URLs, email addresses, handles, recognized identifiers, paths and shell literals, code, Markdown marks, inline embedded-object placeholders (`U+FFFC`), and words in the user's **Dictionary**. A Correction that touches protected text is dropped.

_Avoid_: guarded text, safe text

## Provider

Where the model that does a job runs: on the user's machine (local), or at a service the user brings, such as an API key or an installed OpenCode. Corrections default to Local AI. In development builds, Bring your own AI uses the selected Rewrite provider.

_Avoid_: backend, engine (when the provider is meant)

## Local model tier

The Qwen3.5 model that gram runs on this computer for local Rewrite and Corrections. Instant spelling-only Fix, Live spelling, Practice and Try it use built-in spelling without a model download. Fast (0.8B) is the default. Balanced (2B) and Accurate (4B) trade speed and memory for accuracy. The old `fast` Correction engine setting now selects Local AI and preserves the chosen model tier.

## Update

A newer gram build that has passed the signature check. gram looks for one once a day when the check is on, and installs it only when you click. The previous version stays on disk.

_Avoid_: silent upgrade, auto-update

## Theme

The appearance of Settings, onboarding, the status orb and writing pop-ups. Settings → Theme offers Cobalt, Graphite and Ember. The system controls light and dark mode for Settings.

## Tray

gram's icon in the desktop's panel, with a short menu. It shows whether gram is active, muted or needs setup. It shows settings only, never text.

_Avoid_: systray, indicator (Always-on has its own indicator)

## Tone

The style a Rewrite aims for, picked from a fixed set: Concise, Friendly or Formal. gram starts with the tone the user picked last.

_Avoid_: style, voice, mode

## Send Feedback

A report that you write and send from Settings. You can include a contact email and a diagnostic summary. You can preview the entire report.

## Reliability stats

Optional reports about the outcome of an action, such as a Fix or Rewrite. They contain fixed codes and counts, never user text. Sharing starts off.
