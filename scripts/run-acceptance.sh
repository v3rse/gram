#!/usr/bin/env bash
# Run all scripted live acceptance checks for GRAM-48 in one command.
#
# Every check runs inside scripts/lib/private-session.sh (headless labwc + nested
# Hyprland + private D-Bus/AT-SPI/fcitx5) and never opens windows in your session.
#
# Usage:
#   scripts/run-acceptance.sh [--no-build] [--no-stage-assets] [--only <regex>]
#
# Set GRAM_ACCEPTANCE_REWRITE_DIR to a trusted fixture rewrite directory
# containing the Fast tier and Linux runtime for desktop correction checks.
# By default, ONNX Runtime and Proofbird assets are staged via uv. Pass
# --no-stage-assets only when those assets are already installed (or set
# GRAM_PROOFBIRD_DIR) and libonnxruntime.so.1.32.0 is in target/debug/lib/.
set -euo pipefail

repo=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repo"

build=1
stage_assets=1
only=''

while [[ $# -gt 0 ]]; do
    case $1 in
        --no-build) build=0 ;;
        --stage-assets) stage_assets=1 ;;
        --no-stage-assets) stage_assets=0 ;;
        --only)
            shift
            only=${1:?Pass a regex after --only}
            ;;
        -h | --help)
            sed -n '2,14p' "$0"
            exit 0
            ;;
        *)
            printf 'Unknown option: %s\n' "$1" >&2
            exit 2
            ;;
    esac
    shift
done

if ! command -v labwc >/dev/null 2>&1; then
    printf 'Missing prerequisite: labwc (install with: sudo pacman -S labwc)\n' >&2
    exit 1
fi

log_dir="$repo/target/acceptance-logs"
mkdir -p "$log_dir"

labwc_dir=$(mktemp -d "$repo/target/acceptance-labwc-XXXXXX")
trap 'rm -rf "$labwc_dir"' EXIT
printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' >"$labwc_dir/rc.xml"
export PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $labwc_dir"

if ((build)); then
    echo '==> Building gram, fixtures, and fcitx5 add-on'
    cargo build --locked -p gram -p gram-shell --bins --examples
    cargo build --locked -p gram-linux --example write_check
    cmake -S addon -B target/addon -G Ninja
    cmake --build target/addon
fi

gram_bin="$repo/target/debug/gram"
addon_dir="$repo/target/addon"

proofbird_rev="1b999f25dd798388efa517dd0ab7c8746b90b75c"
proofbird_dir="${GRAM_PROOFBIRD_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/gram/corrections/proofbird/$proofbird_rev}"

if ((stage_assets)); then
    echo '==> Staging ONNX Runtime and Proofbird assets via uv'
    mkdir -p "$repo/target/debug/lib"
    runtime_src=$(uv run scripts/prepare-proofbird.py --runtime)
    cp "$runtime_src" "$repo/target/debug/lib/"
    runtime_pkg=$(dirname -- "$(dirname -- "$runtime_src")")
    cp "$runtime_pkg/LICENSE" "$repo/target/debug/lib/onnxruntime-LICENSE"
    cp "$runtime_pkg/ThirdPartyNotices.txt" "$repo/target/debug/lib/onnxruntime-ThirdPartyNotices.txt"
    proofbird_dir=$(uv run scripts/prepare-proofbird.py)
    export GRAM_PROOFBIRD_DIR="$proofbird_dir"
fi

assets_ready=0
corrections_dir="$labwc_dir/corrections"
if [[ -d $proofbird_dir && -e "$repo/target/debug/lib/libonnxruntime.so.1.32.0" ]]; then
    export GRAM_PROOFBIRD_DIR="$proofbird_dir"
    mkdir -p "$corrections_dir/proofbird"
    ln -s "$proofbird_dir" "$corrections_dir/proofbird/$proofbird_rev"
    assets_ready=1
fi

passed=()
failed=()
skipped=()
# Exit 78: the check ran but a person must look (no judge configured).
# Exit 79: the check failed only in ways a known issue explains.
needs_review=()
expected_failures=()

run_case() {
    local name=$1
    shift
    if [[ -n $only && ! $name =~ $only ]]; then
        return 0
    fi
    local log="$log_dir/$name.log"
    printf '==> %-24s ' "$name"
    if "$@" >"$log" 2>&1; then
        printf 'PASS\n'
        passed+=("$name")
    else
        local rc=$?
        if [[ $rc -eq 77 ]]; then
            printf 'SKIP (exit 77; see %s)\n' "$log"
            skipped+=("$name")
        elif [[ $rc -eq 78 ]]; then
            printf 'NEEDS REVIEW (see %s)\n' "$log"
            needs_review+=("$name")
        elif [[ $rc -eq 79 ]]; then
            printf 'EXPECTED FAILURE (see %s)\n' "$log"
            expected_failures+=("$name ($(grep -m1 -o 'EXPECTED FAILURE (.*)' "$log" || true))")
        else
            printf 'FAIL (exit %d; see %s)\n' "$rc" "$log"
            tail -n 20 "$log" | sed 's/^/    /'
            failed+=("$name")
        fi
    fi
}

skip_case() {
    local name=$1
    local reason=$2
    if [[ -n $only && ! $name =~ $only ]]; then
        return 0
    fi
    printf '==> %-24s SKIP (%s)\n' "$name" "$reason"
    skipped+=("$name ($reason)")
}

run_case check-private-session scripts/check-private-session.sh
run_case check-writes          scripts/check-writes.sh "$gram_bin"
run_case check-flow-guards     scripts/check-flow-guards.sh "$gram_bin"
run_case check-placement       scripts/check-placement.sh "$repo/target/debug"
run_case check-surfaces        scripts/check-surfaces.sh "$repo/target/debug/examples/surfaces" "$log_dir"
run_case check-always-on       scripts/check-always-on.sh "$gram_bin" functional
run_case check-rewrite         scripts/check-rewrite.sh "$gram_bin" "$addon_dir"
run_case check-launcher-restart scripts/check-launcher-restart.sh "$gram_bin"

if command -v wlrctl >/dev/null 2>&1; then
    run_case check-settings scripts/check-settings.sh "$gram_bin"
else
    skip_case check-settings 'wlrctl not installed (yay -S wlrctl)'
fi

if [[ $("$gram_bin" build-info) == local-only ]]; then
    skip_case check-keyring 'The tester has no credential store'
elif command -v wlrctl >/dev/null 2>&1 && command -v gnome-keyring-daemon >/dev/null 2>&1 && [[ -x /usr/lib/gcr-prompter ]]; then
    run_case check-keyring scripts/check-keyring.sh "$gram_bin"
else
    skip_case check-keyring 'wlrctl, gnome-keyring-daemon, or /usr/lib/gcr-prompter missing'
fi

if ((assets_ready)); then
    run_case check-setup-practice scripts/check-setup-practice.sh "$gram_bin" "$corrections_dir"
    run_case check-addon          scripts/check-addon.sh "$gram_bin" "$addon_dir"
    run_case check-chromium       scripts/check-chromium.sh "$gram_bin" "$addon_dir"
    run_case check-privacy        scripts/check-privacy.sh "$gram_bin"
    run_case check-review         scripts/check-review.sh "$gram_bin" "$addon_dir"
    run_case check-reset-reinstall scripts/check-reset-reinstall.sh \
        "$gram_bin" "$addon_dir" "$proofbird_dir" "$repo/target/debug/lib/libonnxruntime.so.1.32.0"
else
    asset_reason='Correction assets/ONNX Runtime missing (omit --no-stage-assets or stage assets first)'
    skip_case check-addon          "$asset_reason"
    skip_case check-chromium       "$asset_reason"
    skip_case check-privacy        "$asset_reason"
    skip_case check-review         "$asset_reason"
    run_case check-setup-practice scripts/check-setup-practice.sh "$gram_bin"
    skip_case check-reset-reinstall "$asset_reason"
fi

# Checklist 2.3, 2.4 and 3.2 (#126). check-placement covers 2.5.
if [[ " ${passed[*]} " == *' check-surfaces '* ]]; then
    surfaces_dir=$(sed -n 's/^Screenshots: //p' "$log_dir/check-surfaces.log" | head -n 1)
    run_case check-surfaces-judge python3 scripts/qa/judge-surfaces.py "$surfaces_dir"
else
    skip_case check-surfaces-judge 'check-surfaces did not pass in this run'
fi
if ((assets_ready)); then
    run_case check-typing-feel scripts/check-chromium.sh "$gram_bin" "$addon_dir" typing
    run_case check-lexical     scripts/check-chromium.sh "$gram_bin" "$addon_dir" lexical
else
    skip_case check-typing-feel "$asset_reason"
    skip_case check-lexical     "$asset_reason"
fi

echo
echo "=== Acceptance summary ==="
printf 'Passed : %d\n' "${#passed[@]}"
printf 'Review : %d\n' "${#needs_review[@]}"
printf 'Expected failures: %d\n' "${#expected_failures[@]}"
printf 'Skipped: %d\n' "${#skipped[@]}"
printf 'Failed : %d\n' "${#failed[@]}"
printf 'Logs   : %s\n' "$log_dir"

if ((${#needs_review[@]} > 0)); then
    printf '\nNeeds review by a person (not counted as passed):\n'
    printf '  - %s\n' "${needs_review[@]}"
fi

if ((${#expected_failures[@]} > 0)); then
    printf '\nExpected failures (known issues, not counted as passed):\n'
    printf '  - %s\n' "${expected_failures[@]}"
fi

if ((${#skipped[@]} > 0)); then
    printf '\nSkipped checks (not counted as passed):\n'
    printf '  - %s\n' "${skipped[@]}"
fi

if ((${#failed[@]} > 0)); then
    printf '\nFailed checks:\n'
    printf '  - %s\n' "${failed[@]}"
    exit 1
fi
