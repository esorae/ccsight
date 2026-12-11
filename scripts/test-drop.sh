#!/usr/bin/env bash
# Green tests say nothing about a test that is gone, so fewer tests or more
# `#[ignore]`s since <base> fail unless CCSIGHT_ALLOW_TEST_DROP=1 says so.
# usage: scripts/test-drop.sh [base [rev]]   (default: origin/main HEAD)
set -euo pipefail

base="${1:-origin/main}"
rev="${2:-HEAD}"

# Each `#[test]` / `#[ignore]` line with the fn its hunk names after it.
report=$(git diff -U0 "$base" "$rev" -- '*.rs' | awk '
    /^[-+][[:space:]]*#\[test\]/ { kind = "test"; sign = substr($0, 1, 1); next_fn = 1; next }
    /^[-+][[:space:]]*#\[ignore/ { sign = substr($0, 1, 1); print sign "ignore"; next }
    next_fn && /^[-+][[:space:]]*(pub(\([a-z]+\))? )?(async )?fn / {
        name = $0; sub(/^[-+][[:space:]]*(pub(\([a-z]+\))? )?(async )?fn /, "", name); sub(/[(<].*/, "", name)
        print sign kind " " name; next_fn = 0; next
    }
    /^[-+]/ && !/^[-+][[:space:]]*#\[/ { if (next_fn) { print sign kind " ?"; next_fn = 0 } }
')

count() { printf '%s\n' "$report" | grep -c "^$1" || true; }
removed=$(count '-test')
added=$(count '+test')
ignores=$(( $(count '+ignore') - $(count '-ignore') ))

if [ "$removed" -le "$added" ] && [ "$ignores" -le 0 ]; then
    exit 0
fi

echo "tests since $base: $added added, $removed removed; #[ignore] net $ignores"
printf '%s\n' "$report" | grep '^-test' | sed 's/^-test /  removed: /' || true
if [ "${CCSIGHT_ALLOW_TEST_DROP:-}" = "1" ]; then
    echo "CCSIGHT_ALLOW_TEST_DROP=1 — let through."
    exit 0
fi
exit 1
