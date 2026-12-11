#!/usr/bin/env bash
# Claude Code Stop hook: a turn that changed code ends with fmt, clippy and lint
# clean. Exit 2 hands a failure back to Claude once; a second one only reaches
# the user, so a check Claude cannot fix does not loop the turn.
set -u

input=$(cat)
cd "$(git rev-parse --show-toplevel 2>/dev/null)" || exit 0

# A tree that already passed is not re-checked, so a turn without edits is free.
stamp="$(git rev-parse --git-dir)/claude-stop-check.pass"
state=$({
    git diff HEAD -- src scripts Cargo.toml build.rs
    git ls-files -z --others --exclude-standard -- src scripts | xargs -0 cat 2>/dev/null
} | shasum | cut -d' ' -f1)
if [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$state" ]; then
    exit 0
fi

log=$(mktemp)
trap 'rm -f "$log"' EXIT
failed=""
cargo fmt -- --check >"$log" 2>&1 || failed="cargo fmt -- --check"
[ -z "$failed" ] && { cargo clippy --quiet -- -D warnings >"$log" 2>&1 || failed="cargo clippy -- -D warnings"; }
[ -z "$failed" ] && { bash scripts/lint.sh >"$log" 2>&1 || failed="bash scripts/lint.sh"; }

if [ -z "$failed" ]; then
    printf '%s' "$state" >"$stamp"
    exit 0
fi

if printf '%s' "$input" | grep -q '"stop_hook_active"[[:space:]]*:[[:space:]]*true'; then
    printf '{"systemMessage": "stop check: %s still fails"}\n' "$failed"
    exit 0
fi
{
    echo "$failed failed — fix it before ending the turn:"
    tail -n 40 "$log"
} >&2
exit 2
