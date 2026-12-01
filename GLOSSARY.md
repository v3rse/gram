# Glossary

## Correction

A specific, small fix to text the user typed: spelling, grammar, punctuation, or clarity. Each correction can be accepted or rejected on its own.

_Avoid_: fix, edit, suggestion (when the correction is meant)

## Rewrite

A new version of a selected passage, made on the user's request for a chosen tone or purpose. Unlike a correction, it replaces the passage as a whole.

_Avoid_: rephrase, generate

## Text access

gram's ability to reach the field the user is typing in, inside another app. It is exactly three jobs: read the text, locate part of it on screen, and replace part of it. Everything gram does in other apps goes through these three jobs.

_Avoid_: injection, hooking, scraping

## Apply-and-undo

The flow where gram applies all Corrections at once, briefly shows what changed, and lets one keystroke revert them all.

_Avoid_: auto-fix, autocorrect

## Review

The flow where gram shows the proposed Corrections and the user accepts or rejects each one. The user chooses Review or Apply-and-undo with a keystroke each time they trigger gram.

_Avoid_: popup, suggestion mode

## Protected text

Text gram never changes, whatever an engine proposes: names, numbers, URLs, email addresses, code, Markdown marks, and words in the user's dictionary. A Correction that touches protected text is dropped.

_Avoid_: guarded text, safe text

## Provider

Where the model that does a job runs: on the user's machine (local), or at a service the user brings, such as an API key or an installed OpenCode. Corrections always run locally; the user picks the provider for Rewrites.

_Avoid_: backend, engine (when the provider is meant)
