#!/usr/bin/env bash
# Measures a change's cost instead of guessing it. Not a gate: the numbers
# depend on the machine, so compare runs made on the same one.
# usage: scripts/perf.sh [days]   (synthetic history span, default 365)
set -euo pipefail

days="${1:-365}"
cd "$(git rev-parse --show-toplevel)"

home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
python3 scripts/demo_data.py --home "$home" --days "$days" >/dev/null
cargo build --release --quiet
bin="$PWD/target/release/ccsight"

# BSD time reports bytes; GNU time reports kilobytes.
if /usr/bin/time -l true >/dev/null 2>&1; then
    time_flag=-l
    rss() { awk '/maximum resident set size/ { printf "%.1f MB", $1 / 1048576 }'; }
else
    time_flag=-v
    rss() { awk -F': ' '/Maximum resident set size/ { printf "%.1f MB", $2 / 1024 }'; }
fi

files=$(find "$home/.claude/projects" -name '*.jsonl' | wc -l | tr -d ' ')
echo "synthetic home: $days days, $files transcripts"
# The first run parses every file and writes the cache; the second reads it.
for run in "cold --daily" "warm --daily" "warm --daily --json"; do
    label=${run%% *}
    args=${run#* }
    log=$(mktemp)
    # shellcheck disable=SC2086
    HOME="$home" /usr/bin/time -p $time_flag "$bin" $args >/dev/null 2>"$log"
    printf '%-5s %-16s %6ss  %s\n' "$label" "$args" \
        "$(awk '/^real/ { print $2 }' "$log")" "$(rss <"$log")"
    rm -f "$log"
done
