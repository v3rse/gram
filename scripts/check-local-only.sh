#!/bin/sh
# Check the actual executable, including prebuilt inputs to the bundle scripts.
set -eu
binary=${1:?Pass the gram executable}
if [ "$("$binary" build-info)" != local-only ]; then
    echo "Build gram with --features local-only for a tester bundle." >&2
    exit 1
fi
# Independent of the build marker. Local inference needs the shared streaming
# codec, but never an external service URL, client or credential variable.
forbidden='api\.openai\.com|api\.anthropic\.com|generativelanguage\.googleapis\.com|openrouter\.ai|127\.0\.0\.1:(11434|8080)/v1|GRAM_[A-Z_]+_API_KEY|OpenAiCompatible|OpenAiGoogleOpenRouter|OpenCode uses|API key|Choose another Provider|Rewrite provider|Local provider|invalid_api_key|org\.freedesktop\.Secret\.Service'
if LC_ALL=C grep -aEq "$forbidden" "$binary"; then
    echo "External inference or credential code found in the tester executable." >&2
    exit 1
else
    status=$?
    [ "$status" -eq 1 ] || exit "$status"
fi
