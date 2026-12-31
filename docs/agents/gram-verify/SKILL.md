---
name: gram-verify
description: Run private gram desktop checks and assess the evidence for one build and model.
---

# Verify a gram build

Use Python 3.11 or later and Git. Read the [desktop rules](../../development.md#5-live--headless-desktop-checks)
and the [feature map](../../verification.md). Use only disposable data and the platform driver's isolated session.
Stop at a credential prompt. Leave live acceptance and signed-in checks to a person.

1. Prepare the candidate and a trusted local model. Export `GRAM_ACCEPTANCE_REWRITE_DIR` with the absolute path to the fixture's `gram/rewrite` directory. On Linux, export `GRAM_CHECK_ELECTRON` with the Electron executable path.
2. Use a fresh private directory outside the checkout. Run only the matching command on the test host. Keep every attempt, even after a failure.

```sh
proof=$(mktemp -d)
scripts/gram-qa verify --platform linux --build target --model balanced --repeat 2 --output "$proof/linux"
```

Only on an authorized, dedicated Apple Silicon test desktop with existing permissions, explicitly allow desktop input.
Without this flag, the runner will not start the Mac driver. Never use a personal or work session.

```sh
proof=$(mktemp -d)
scripts/gram-qa verify --platform macos --macos-isolated-session --build target/macos-dev/gram.app --model balanced --repeat 2 --output "$proof/mac"
```

Before each Mac attempt, the runner prints a reminder and keeps driver output private.
The 25 seconds start when Gram opens. If [Welcome](../../macos-acceptance.md#run-the-desktop-cases) appears inactive, click its title bar once.

3. Inspect each numbered directory and its sibling log. Read the first Fix result before any retry.
4. Run the strict report for each candidate on its host. Include every run directory for that candidate and tier.

```sh
scripts/gram-qa report --platform linux --build target --model balanced "$proof/linux"
scripts/gram-qa report --platform macos --build target/macos-dev/gram.app --model balanced "$proof/mac"
```

If a person supplies [named app observations](../../verification.md#signed-in-apps), add `--manual DIR` for each set.
If an account or a driver is unavailable, report the gap. Never use a fixture to fill it.
Run Fast separately with `--model fast` and a new output directory.

Record each exit code. Exit 1 means a failure. Exit 2 means incomplete evidence or invalid input.
Exit 0 covers the requested scope only. The strict report also requires named apps.
Keep raw output private. Share only the build identity, scope, outcomes and remaining checks.
A person must review the evidence and finish the [Linux](../../acceptance-checklist.md) or [Mac](../../macos-acceptance.md) checklist before release.
