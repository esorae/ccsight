#!/usr/bin/env bash
# A jscpd clone fails only when a fragment overlaps a line the staged change
# adds, so existing clones pass until touched. Test code is left out.
# usage: scripts/dup-check.sh   (CCSIGHT_ALLOW_DUP=1 lets a clone through)
set -euo pipefail

if ! command -v jscpd >/dev/null 2>&1; then
    echo "jscpd not installed — skipped. Install via 'npm i -g jscpd' to catch copied code locally."
    exit 0
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# The index, not the worktree: added-line numbers come from the staged diff.
git ls-files -z -- 'src/*.rs' | xargs -0 git checkout-index --prefix="$tmp/tree/" --
git diff --cached -U0 --no-color -- 'src/*.rs' > "$tmp/staged.diff"

jscpd "$tmp/tree/src" --format rust --silent --reporters json --output "$tmp/report" \
    --ignore '**/main_tests.rs,**/test_helpers.rs' >/dev/null

status=0
python3 -I - "$tmp/tree" "$tmp/staged.diff" "$tmp/report/jscpd-report.json" <<'PY' || status=$?
import json, re, sys
from pathlib import Path

tree, diff, report = Path(sys.argv[1]), sys.argv[2], sys.argv[3]

added = {}
path = None
for line in open(diff, encoding="utf-8", errors="replace"):
    if line.startswith("+++ "):
        path = line[6:].strip() if line.startswith("+++ b/") else None
    elif path and line.startswith("@@"):
        m = re.search(r"\+(\d+)(?:,(\d+))?", line)
        start, count = int(m.group(1)), int(m.group(2) or 1)
        added.setdefault(path, []).append((start, start + count - 1))

def tests_from(rel):
    for i, text in enumerate((tree / rel).read_text().splitlines(), 1):
        if re.match(r"\s*mod tests\b", text):
            return i
    return float("inf")

def rel(name):
    p = Path(name)
    return str(p.relative_to(tree)) if p.is_absolute() else str(Path("src") / p)

hits = []
for clone in json.load(open(report))["duplicates"]:
    frags = [(rel(f["name"]), f["start"], f["end"]) for f in (clone["firstFile"], clone["secondFile"])]
    if any(start >= tests_from(name) for name, start, _ in frags):
        continue
    if any(a <= end and start <= b for name, start, end in frags for a, b in added.get(name, [])):
        hits.append(frags)

for (a, a1, a2), (b, b1, b2) in hits:
    print(f"  {a}:{a1}-{a2}  ==  {b}:{b1}-{b2}")
sys.exit(1 if hits else 0)
PY
[ "$status" -eq 0 ] && exit 0
echo "copied code in this change: call the existing code, or move it down a layer and share it."
if [ "${CCSIGHT_ALLOW_DUP:-}" = "1" ]; then
    echo "CCSIGHT_ALLOW_DUP=1 — let through."
    exit 0
fi
exit 1
