#!/bin/bash
# Project linter for ccsight.
# Checks for common pattern violations across all source files. Each rule is a
# self-contained block below numbered #1..#N. To add a new rule: copy an existing
# block, bump the number, and document its intent in the header comment.
#
# Severity: most rules ERROR (block commit); a few stay WARNING when the violation
# is sometimes intentional and depends on review context.
#
# File sets are DISCOVERED dynamically via `find` so future refactors and new
# files (e.g., splitting `src/ui/mod.rs` into `src/ui/popups.rs`) get covered
# automatically without editing this script. Hardcoded paths are limited to the
# very few files whose location is structural (e.g., `src/main.rs`).
#
# Rule index (by number → topic):
#   1   Title spans use Span::styled         (UI files)
#   2   Borders need .border_style           (UI files)
#   3   Date format: %Y-%m-%d / %m-%d        (all Rust files)
#   4   Cost precision (no .4+) + use format_cost (all Rust files)
#   5   No raw u16 subtract on area dims     (UI files)
#   6   sessions iter without subagent filter (main.rs, warning)
#   7   Scroll indicator uses ▲▼ not ↑↓      (UI files)
#   8   Use shorten_project() helper         (UI + summary)
#   9   Use spawn_load_conversation()        (main.rs)
#   10  Use weekday_occurrence_count()       (UI files)
#   11  Use draw_scrollbar() helper          (UI files)
#   12  No legacy conversation_* fields      (main + UI)
#   13  Use ConversationPane::load_from()    (main.rs)
#   14  Avoid raw sessions[idx] index        (warning, allowlists session_indices ctx)
#   15  TextInput / char_indices for UTF-8   (main.rs)
#   16  Generic placeholder identifiers      (mcp__/skill:/agent: literals)
#   17  Denylist of real-world terms         (.lint-forbidden-terms, git-ignored)
#   18  Popup inner height = popup_height-2  (UI files; title_bottom shares border)
#   19  Stale-MCP threshold via is_underutilized (no inline `num_days >= 30`)
#   20  No stderr writes outside cli.rs / panic hook (corrupts TUI)
#   21  Generic placeholder `command:` literals (mirrors #16 for command prefix)
#   22  Saturating sub on inner/popup height too (extends #5 beyond `area.*`)
#   23  No captured numeric values in comments (per CLAUDE.md "Comments")
#   24  Use state.project_label() in render paths
#   25  No literal calendar dates (use offsets or `// lint-ok: date-literal`)
#   26  `try_recv()` must use `match` with Disconnected arm
#   27  No `from_timestamp(0, 0).unwrap()` — use UNIX_EPOCH
#   28  Shell commands via `format!` must use `posix_shell_quote`
#   29  Atomic writes route through infrastructure::atomic_write
#   30  HashMap-sourced single-key sort needs `.then_with(...)` tiebreaker
#   31  No leading `Line::from("")` in popup content vecs (title sits on border)
#   32  Rate suffix `/day` not `/d`           (cross-surface format strings)
#   33  Session unit `/ses` not `/sess`       (UI alignment)
#   34  Date+weekday needs a space before `(%a)`
#   35  Short date dash form `%m-%d` not slash
#   36  Cost precision only `.0` / `.2`        (UI files)
#   37  Percentage via format_pct (not raw `{pct:.0}%`)
#   38  No past-state phrasing in comments
#   39  Cost `${:.0}` routes through format_cost sig-figs
#   40  Test uses save_if_changed_in (not the bare API)
#   41  Comment block length cap (`//`≤5, `//!`≤20)
#   42  (retired)
#   43  Display truncation via text::truncate_with_ellipsis
#   44  No bare subtraction inside `.repeat()` (bar fills)
#   45  Toasts route through state.toast() (not raw toast_message)
#   48  Credential-shaped literals in tracked files
#   53  Scoped rule `paths:` that match no tracked file
#   54  ui views never reach into another view
#   55  Modules reference only lower layers

set -e

# Every file set below is a RELATIVE `find`, and each pipes through `sort`,
# which masks find's exit code. Run from anywhere else and all rules match
# zero files, then report "Lint: OK" — a green gate that checked nothing.
cd "$(dirname "$0")/.."

ERRORS=0

# All Rust sources under src/. Adapts to additions/renames/splits.
ALL_RUST_FILES=$(find src -name '*.rs' -type f 2>/dev/null | sort | tr '\n' ' ')
# UI subset — checks that target ratatui rendering patterns.
UI_FILES=$(find src/ui -name '*.rs' -type f 2>/dev/null | sort | tr '\n' ' ')
# Top-level docs that may also contain text we want to scrub for leaks.
DOC_FILES=$(ls CLAUDE.md README.md .claude/rules/project/*.md 2>/dev/null | tr '\n' ' ')
# Scripts carry prose too (demo vocabulary, tape captions) — same leak surface.
SCRIPT_FILES=$(find scripts examples -type f \( -name '*.py' -o -name '*.sh' -o -name '*.tape' \) 2>/dev/null | sort | tr '\n' ' ')

# Single-file targets kept by name because their role is structural (entry point,
# CLI summary helpers). If these are renamed the lints simply skip — no false
# negatives, but the hint comments here will need updating.
MAIN_FILE="src/main.rs"
SUMMARY_FILE="src/summary.rs"

# A layout change that empties a set must fail loudly, not pass vacuously.
for set_name in ALL_RUST_FILES UI_FILES DOC_FILES SCRIPT_FILES; do
  if [ -z "$(eval "echo \$$set_name" | tr -d ' ')" ]; then
    echo "FATAL: file set $set_name is empty — every rule over it would pass vacuously"
    exit 1
  fi
done
for f in "$MAIN_FILE" "$SUMMARY_FILE"; do
  [ -f "$f" ] || { echo "FATAL: $f missing — rules keyed to it would silently skip"; exit 1; }
done

# 1. Plain string titles (should be Span::styled)
PLAIN_TITLES=$(grep -n '\.title("' $UI_FILES 2>/dev/null || true)
if [ -n "$PLAIN_TITLES" ]; then
    echo "ERROR: Plain string titles found (use Span::styled with theme color):"
    echo "$PLAIN_TITLES"
    ERRORS=$((ERRORS + 1))
fi

PLAIN_FORMAT_TITLES=$(grep -n '\.title(format!' $UI_FILES 2>/dev/null || true)
if [ -n "$PLAIN_FORMAT_TITLES" ]; then
    echo "ERROR: format! titles without Span::styled found:"
    echo "$PLAIN_FORMAT_TITLES"
    ERRORS=$((ERRORS + 1))
fi

# 1b. .title(variable) without Span::styled (multi-line aware)
PLAIN_VAR_TITLES=$(python3 -c "
for fname in '$UI_FILES'.split():
    with open(fname) as f:
        lines = f.read().split('\n')
    for i, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith('.title(') and 'Span::styled' not in stripped and 'Line::from' not in stripped:
            content = stripped[7:].rstrip(';,)')
            # Variables whose name ends in _line are by convention pre-built
            # ratatui Lines (carrying their own per-span styling), so a bare
            # title(x_line) call is the right call. Skip them, and fit_title,
            # which only cuts the styled spans it is handed.
            if content and not content.startswith('\"') and not content.startswith('Span') and not content.startswith('Line') and not content.endswith('_line') and 'fit_title(' not in content:
                print(f'  {fname}:L{i+1}: {stripped}')
" 2>/dev/null || true)
if [ -n "$PLAIN_VAR_TITLES" ]; then
    echo "ERROR: .title(variable) without Span::styled found:"
    echo "$PLAIN_VAR_TITLES"
    ERRORS=$((ERRORS + 1))
fi

# 2. borders(Borders::ALL) without border_style (multi-line aware)
MISSING_BORDER=$(python3 -c "
for fname in '$UI_FILES'.split():
    with open(fname) as f:
        lines = f.read().split('\n')
    for i, line in enumerate(lines):
        if 'borders(Borders::ALL)' in line:
            window = '\n'.join(lines[i:i+8])
            if 'border_style' not in window:
                print(f'  {fname}:L{i+1}: {line.strip()}')
" 2>/dev/null || true)
if [ -n "$MISSING_BORDER" ]; then
    echo "ERROR: borders(Borders::ALL) without border_style:"
    echo "$MISSING_BORDER"
    ERRORS=$((ERRORS + 1))
fi

# 3. Wrong date format (2-digit year %y- or %y/, %m/%d instead of %m-%d,
# %b locale-dependent month). Scans ALL_RUST_FILES so the rule holds
# regardless of where date strings live (tests, helpers, MCP tool args).
WRONG_DATES=$(grep -nE '%y[-/]' $ALL_RUST_FILES 2>/dev/null || true)
WRONG_SLASH=$(grep -n '%m/%d' $ALL_RUST_FILES 2>/dev/null || true)
WRONG_LOCALE=$(grep -n '%b' $ALL_RUST_FILES 2>/dev/null || true)
if [ -n "$WRONG_DATES" ] || [ -n "$WRONG_SLASH" ] || [ -n "$WRONG_LOCALE" ]; then
    echo "ERROR: Non-standard date format found (use %Y-%m-%d or %m-%d):"
    [ -n "$WRONG_DATES" ] && echo "$WRONG_DATES"
    [ -n "$WRONG_SLASH" ] && echo "$WRONG_SLASH"
    [ -n "$WRONG_LOCALE" ] && echo "$WRONG_LOCALE"
    ERRORS=$((ERRORS + 1))
fi

# 4. Cost with .4+ precision (never use .4 or higher)
WRONG_COST=$(grep -nE '\{[a-z_]*:\.[4-9]\}' $UI_FILES 2>/dev/null || true)
if [ -n "$WRONG_COST" ]; then
    echo "ERROR: Cost with .4+ precision found (use .0 or .2):"
    echo "$WRONG_COST"
    ERRORS=$((ERRORS + 1))
fi

# 4b. Direct cost formatting without format_cost() (use format_cost to prevent $-0.00).
# Scan ALL_RUST_FILES so non-UI code (e.g. summary text, MCP responses) also
# routes through `format_cost`. Skip false positives where the value is already
# clamped via `.max(0.0)` or wrapped in `format_cost`.
DIRECT_COST=$(grep -nE 'format!\(".*\$\{.*cost.*:\.[0-9]\}' $ALL_RUST_FILES 2>/dev/null | grep -v 'format_cost\|max(0.0)\|\.max(' || true)
if [ -n "$DIRECT_COST" ]; then
    echo "ERROR: Direct cost formatting (use format_cost() to prevent \$-0.00):"
    echo "$DIRECT_COST"
    ERRORS=$((ERRORS + 1))
fi

# 5. Raw u16 subtraction on area dimensions for popup sizing (use saturating_sub).
# Catches `area.height - N` / `area.width - N` anywhere in UI code, not just popup-sized
# variables. The previous regex only matched `(popup|inner)…area.height - N` and the
# `.min(...)` form, missing plain `area.height - 4` followed by `;` or `,`. Excludes
# saturating_sub itself so the fixed form doesn't trigger.
RAW_SUB=$(python3 -c "
import re
pat = re.compile(r'\barea\.(height|width)\s*-\s*\d')
for fname in '$UI_FILES'.split():
    with open(fname) as f:
        for i, line in enumerate(f.readlines()):
            stripped = line.strip()
            if stripped.startswith('//'):
                continue
            if pat.search(line) and 'saturating_sub' not in line:
                print(f'  {fname}:L{i+1}: {stripped}')
" 2>/dev/null || true)
if [ -n "$RAW_SUB" ]; then
    echo "ERROR: Raw subtraction on area dimensions (use saturating_sub):"
    echo "$RAW_SUB"
    ERRORS=$((ERRORS + 1))
fi

# 6. sessions.iter().enumerate() without subagent filter (main.rs)
UNFILTERED=$(python3 -c "
import re
with open('$MAIN_FILE') as f:
    content = f.read()
    lines = content.split('\n')
issues = []
for i, line in enumerate(lines):
    if '.sessions' in line and 'enumerate' in line and 'iter' in line:
        window = '\n'.join(lines[max(0,i-2):i+3])
        if 'is_subagent' not in window and 'filter' not in window:
            issues.append(f'  L{i+1}: {line.strip()}')
for issue in issues:
    print(issue)
" 2>/dev/null || true)
if [ -n "$UNFILTERED" ]; then
    echo "WARNING: sessions.iter().enumerate() without subagent filter:"
    echo "$UNFILTERED"
    echo "  (Verify this is intentional - selected_session uses filtered indices)"
fi

# 7. Scroll indicator using ↑↓ instead of ▲▼ (in scroll state indicators, not keybind help)
WRONG_SCROLL=$(python3 -c "
for fname in '$UI_FILES'.split():
    with open(fname) as f:
        lines = f.read().split('\n')
    for i, line in enumerate(lines):
        if '↑↓' in line and 'scroll_indicator' in line:
            print(f'  {fname}:L{i+1}: {line.strip()}')
" 2>/dev/null || true)
if [ -n "$WRONG_SCROLL" ]; then
    echo "ERROR: Scroll indicator using ↑↓ instead of ▲▼:"
    echo "$WRONG_SCROLL"
    ERRORS=$((ERRORS + 1))
fi

# 8. Direct project name shortening instead of shorten_project()
DIRECT_PROJECT=$(grep -nE "Path::new.*project_name.*file_name\(\)|rsplit\('/'\)\.next\(\)" $UI_FILES "$SUMMARY_FILE" 2>/dev/null | grep -v 'shorten_project' || true)
if [ -n "$DIRECT_PROJECT" ]; then
    echo "ERROR: Direct project name shortening (use shorten_project()):"
    echo "$DIRECT_PROJECT"
    ERRORS=$((ERRORS + 1))
fi

# 9. Direct ui::load_conversation in main.rs (use spawn_load_conversation)
DIRECT_LOAD=$(python3 -c "
with open('$MAIN_FILE') as f:
    lines = f.readlines()
helper_lines = set()
for i, line in enumerate(lines):
    if 'fn spawn_load_conversation' in line:
        for j in range(max(0,i-1), min(len(lines), i+10)):
            helper_lines.add(j)
for i, line in enumerate(lines):
    if 'ui::load_conversation' in line and i not in helper_lines:
        print(f'  L{i+1}: {line.strip()}')
" 2>/dev/null || true)
if [ -n "$DIRECT_LOAD" ]; then
    echo "ERROR: Direct ui::load_conversation call (use spawn_load_conversation()):"
    echo "$DIRECT_LOAD"
    ERRORS=$((ERRORS + 1))
fi

# 10. Inline weekday occurrence count (use aggregator::buckets::aggregate_weekday_avg /
# weekday_occurrence_count helpers). Scans ALL Rust files since the helper moved
# from `src/ui/` to `src/aggregator/buckets.rs`; keeping the lint UI-only made
# it silently no-op against the helper's actual host file.
INLINE_WEEKDAY=$(python3 -c "
for fname in '$ALL_RUST_FILES'.split():
    with open(fname) as f:
        lines = f.readlines()
    helper_lines = set()
    for i, line in enumerate(lines):
        if 'fn weekday_occurrence_count' in line or 'fn aggregate_weekday_avg' in line:
            for j in range(max(0,i-1), min(len(lines), i+25)):
                helper_lines.add(j)
    for i, line in enumerate(lines):
        if i not in helper_lines and ('calendar_days' in line and ('/ 7' in line or '% 7' in line)):
            print(f'  {fname}:L{i+1}: {line.strip()}')
" 2>/dev/null || true)
if [ -n "$INLINE_WEEKDAY" ]; then
    echo "ERROR: Inline weekday count calculation (use aggregator::buckets helpers):"
    echo "$INLINE_WEEKDAY"
    ERRORS=$((ERRORS + 1))
fi

# 11. Direct ratatui Scrollbar widget (use draw_scrollbar())
DIRECT_SCROLLBAR=$(grep -n 'Scrollbar::new\|ScrollbarState::new' $UI_FILES 2>/dev/null || true)
if [ -n "$DIRECT_SCROLLBAR" ]; then
    echo "ERROR: Direct ratatui Scrollbar widget (use draw_scrollbar()):"
    echo "$DIRECT_SCROLLBAR"
    ERRORS=$((ERRORS + 1))
fi

# 12. Legacy conversation_* fields on AppState (use panes instead)
LEGACY_CONV=$(grep -n 'state\.conversation_messages\|state\.conversation_scroll\|state\.conversation_rendered\|state\.conversation_file_path\|state\.conversation_loading\|state\.conversation_load_task\|state\.conv_search_mode\|state\.conv_search_query\|state\.conv_search_matches\|state\.conv_search_current\|state\.conv_search_saved_scroll\|state\.selected_conversation_message\|state\.conversation_message_lines\|state\.conversation_last_modified\|state\.conversation_reload_check\|state\.last_conversation_width' "$MAIN_FILE" $UI_FILES 2>/dev/null || true)
if [ -n "$LEGACY_CONV" ]; then
    echo "ERROR: Legacy conversation_* fields found (use panes instead):"
    echo "$LEGACY_CONV"
    ERRORS=$((ERRORS + 1))
fi

# 13. Inline pane initialization (use ConversationPane::load_from or open_conversation_in_pane)
INLINE_PANE=$(python3 -c "
with open('$MAIN_FILE') as f:
    lines = f.readlines()
helper_lines = set()
for i, line in enumerate(lines):
    if 'fn load_from' in line or 'fn open_conversation_in_pane' in line:
        for j in range(max(0,i-1), min(len(lines), i+25)):
            helper_lines.add(j)
for i, line in enumerate(lines):
    if 'load_task' in line and 'spawn_load_conversation' in line and i not in helper_lines:
        window = ''.join(lines[max(0,i-15):i+2])
        if 'needs_reload' not in window and 'reload_check' not in window:
            print(f'  L{i+1}: {line.strip()}')
" 2>/dev/null || true)
if [ -n "$INLINE_PANE" ]; then
    echo "ERROR: Inline pane initialization (use ConversationPane::load_from()):"
    echo "$INLINE_PANE"
    ERRORS=$((ERRORS + 1))
fi

# 14. Direct sessions[idx] index access (use .iter().filter().nth() or .get())
# Allowlist: when the surrounding lines build a `session_indices` list via
# `.filter(!is_subagent)`, the resulting `idx` is already a real session position,
# so `group.sessions[idx]` is safe and intentional. Look for that context in a
# 10-line window above the suspected access.
DIRECT_SESSION_IDX=$(python3 -c "
import re
for fname in '$UI_FILES'.split() + ['$MAIN_FILE']:
    with open(fname) as f:
        lines = f.readlines()
    for i, line in enumerate(lines):
        if re.search(r'\.sessions\[[a-z_]+\]', line.strip()):
            window = ''.join(lines[max(0, i-10):i+1])
            if 'session_indices' in window or 'actual_idx' in window:
                continue
            print(f'  {fname}:L{i+1}: {line.strip()}')
" 2>/dev/null || true)
if [ -n "$DIRECT_SESSION_IDX" ]; then
    echo "WARNING: Direct sessions[idx] access (prefer .iter().filter().nth() or .get()):"
    echo "$DIRECT_SESSION_IDX"
fi

# 15. String::remove/insert with cursor (needs char_indices for UTF-8 safety)
UNSAFE_STRING_OP=$(grep -n '\.remove(.*cursor\|\.insert(.*cursor' "$MAIN_FILE" 2>/dev/null | grep -v 'char_indices\|byte_pos' || true)
if [ -n "$UNSAFE_STRING_OP" ]; then
    echo "ERROR: String::remove/insert with cursor without char_indices (UTF-8 unsafe):"
    echo "$UNSAFE_STRING_OP"
    ERRORS=$((ERRORS + 1))
fi

# 16. Real-world identifiers inside `mcp__…`, `skill:…`, `agent:…` literals
# Enforced via SHAPE-based detection — never list real names here, the list itself leaks.
# Approved placeholder shapes (a token-plus-digit or a short single-letter form):
#   mcp__server<digits>__<word>
#   mcp__plugin_<placeholder>_<placeholder>__<word>
#   skill:s<digits>   skill:my-<lowercase-word>   skill:my   skill:my-skill
#   agent:t<digits>   agent:type-<a-z>   agent:ns:type-<a-z>
# Where <placeholder> is `serverN` (any digits or single uppercase) or `orgA`/`serverB` style.
# Anything that does NOT match these shapes is flagged.
DOMAIN_HITS=$(python3 - <<'PYEOF' 2>/dev/null || true
import re, sys, pathlib

# Discover Rust sources under src/ dynamically — picks up any new files added
# in refactors without needing this list updated.
files = sorted(str(p) for p in pathlib.Path("src").rglob("*.rs"))

# Allowed identifier shapes (kept deliberately simple/generic).
allowed_id = re.compile(
    r"^("
    r"server\d+|"            # server1, server2, ...
    r"server[A-Z]|"          # serverA, serverB, ...
    r"org[A-Z]|"             # orgA, orgB, ...
    r"plugin_[a-zA-Z0-9]+_[a-zA-Z0-9]+|"  # plugin_orgA_serverB
    r"my-?[a-z-]*|"          # my, my-skill, my-tool
    r"type-[a-z]|"           # type-a, type-b
    r"ns:type-[a-z]|"        # ns:type-a
    r"s\d+|t\d+|"            # s1, s2, t1, t2
    r"action|"               # placeholder method name used in tests
    r"unknown"               # explicit fallback marker
    r")$"
)

# Patterns that locate identifier positions in source/test strings.
# We only check inside Rust string literals (between double quotes).
mcp_pat   = re.compile(r'mcp__([a-zA-Z0-9_-]+)__([a-zA-Z0-9_-]+)')
skill_pat = re.compile(r'skill:([a-zA-Z0-9_:-]+)')
agent_pat = re.compile(r'agent:([a-zA-Z0-9_:-]+)')

def is_allowed(token: str) -> bool:
    return bool(allowed_id.match(token))

violations = []
for path in files:
    if not pathlib.Path(path).exists():
        continue
    for lineno, line in enumerate(pathlib.Path(path).read_text().splitlines(), 1):
        # Only inspect content that appears inside string literals.
        if '"' not in line:
            continue
        for m in mcp_pat.finditer(line):
            server, _action = m.group(1), m.group(2)
            if server.startswith("plugin_"):
                # plugin_X_Y form: validate both X and Y
                parts = server.split("_", 2)
                if len(parts) >= 3:
                    if not (is_allowed(parts[1]) and is_allowed(parts[2])):
                        violations.append(f"  {path}:L{lineno}: mcp__{server}__…")
                else:
                    violations.append(f"  {path}:L{lineno}: mcp__{server}__…")
            else:
                if not is_allowed(server):
                    violations.append(f"  {path}:L{lineno}: mcp__{server}__…")
        for m in skill_pat.finditer(line):
            tok = m.group(1)
            # Allow nested form like skill:my-skill or skill:s1
            head = tok.split(":")[0]
            if not is_allowed(tok) and not is_allowed(head):
                violations.append(f"  {path}:L{lineno}: skill:{tok}")
        for m in agent_pat.finditer(line):
            tok = m.group(1)
            if not is_allowed(tok):
                # Try first segment for ns:type-a
                head = tok.split(":")[0]
                if not is_allowed(head) and not is_allowed(tok):
                    violations.append(f"  {path}:L{lineno}: agent:{tok}")

if violations:
    print("\n".join(violations))
PYEOF
)
if [ -n "$DOMAIN_HITS" ]; then
    echo "ERROR: Real-world identifiers found inside mcp__/skill:/agent: literals."
    echo "       Use generic placeholders only (e.g. server1, orgA, my-skill, type-a)."
    echo "$DOMAIN_HITS"
    ERRORS=$((ERRORS + 1))
fi

# 17. Local denylist: substring search for terms in `.lint-forbidden-terms`.
# This file is git-ignored (never committed) and lists real org/product/MCP/skill
# identifiers the developer wants to keep out of public source. The example file
# `.lint-forbidden-terms.example` documents the format and is committed.
DENYLIST_FILE=".lint-forbidden-terms"
if [ -f "$DENYLIST_FILE" ]; then
    # Strip comments + blank lines + leading/trailing whitespace, then collect terms.
    DENY_TERMS=$(grep -vE '^\s*(#|$)' "$DENYLIST_FILE" | sed -E 's/^[[:space:]]+//;s/[[:space:]]+$//' | grep -v '^$' || true)
    if [ -n "$DENY_TERMS" ]; then
        # Build a single ERE alternation. Escape regex meta-characters per term, then
        # wrap each with non-alphanumeric (or string-edge) boundaries so substrings
        # of innocent words don't fire (a listed `abc` matches `mcp__abc__tool` but
        # not `crabcake`). Treats `-`, `_`, `:` etc. as word separators.
        ESCAPED=$(printf '%s\n' "$DENY_TERMS" | sed -E 's/[][\\.|^$*+?(){}/-]/\\&/g')
        WRAPPED=$(printf '%s\n' "$ESCAPED" | sed -E 's/^(.*)$/(^|[^A-Za-z0-9])\1([^A-Za-z0-9]|$)/')
        DENY_PATTERN=$(printf '%s\n' "$WRAPPED" | tr '\n' '|' | sed 's/|$//')
        if [ -n "$DENY_PATTERN" ]; then
            # Scan all Rust sources + top-level docs + scripts. The file lists
            # are discovered above so newly added files are automatically covered.
            DENY_HITS=$(grep -nE "$DENY_PATTERN" \
                $ALL_RUST_FILES $DOC_FILES $SCRIPT_FILES 2>/dev/null \
                | grep -v '^Binary' || true)
            if [ -n "$DENY_HITS" ]; then
                echo "ERROR: Forbidden term(s) from .lint-forbidden-terms found in committed files."
                echo "       Replace with a generic placeholder. The denylist file itself is"
                echo "       git-ignored — never commit it."
                echo "$DENY_HITS"
                ERRORS=$((ERRORS + 1))
            fi
        fi
    fi
fi

# 18. Popup inner height over-subtraction.
# ratatui `Block.title_bottom` is rendered onto the bottom border line itself, so the
# inner content area of a bordered popup is exactly `popup_height - 2` (top + bottom
# border). Subtracting 3 or 4 leaves a permanent dead band of empty rows under the
# content and makes cursor-tracking math drift (the rendered viewport disagrees with
# what `scroll + visible_height` claims). Allow `- 2` only; flag anything larger.
POPUP_OVERSUB=$(grep -nE '(popup|inner)[A-Za-z_]*_?height\s*\.\s*saturating_sub\s*\(\s*[3-9][0-9]*\s*\)' $UI_FILES 2>/dev/null \
    | grep -v '^[^:]*:[^:]*:\s*//' || true)
if [ -n "$POPUP_OVERSUB" ]; then
    echo "ERROR: popup_height.saturating_sub(N) with N > 2 (use -2; title_bottom shares the border line):"
    echo "$POPUP_OVERSUB"
    ERRORS=$((ERRORS + 1))
fi

# 19. Stale-MCP threshold via is_underutilized.
# `McpServerStatus::is_underutilized(now, 30)` is the source-of-truth for the
# "stale" predicate (configured AND idle ≥30d OR never used). Re-implementing
# the threshold inline (`num_days() >= 30` / `> 30`) caused an off-by-one drift
# between the Dashboard preview "N stale" count and the popup body's per-row
# `⚠` marker. Allowlist: the function definition itself + retention-warning
# threshold in `file_discovery.rs` (different semantics).
INLINE_STALE=$(python3 -c "
import re
files = '$ALL_RUST_FILES'.split()
pat = re.compile(r'num_days\(\)\s*[><]=?\s*30\b')
for fname in files:
    if fname.endswith('mcp_config.rs') or fname.endswith('file_discovery.rs'):
        continue  # source-of-truth + retention warning
    with open(fname) as f:
        for i, line in enumerate(f):
            stripped = line.strip()
            if stripped.startswith('//'):
                continue
            if pat.search(line):
                print(f'  {fname}:L{i+1}: {stripped}')
" 2>/dev/null || true)
if [ -n "$INLINE_STALE" ]; then
    echo "ERROR: Inline stale threshold (use McpServerStatus::is_underutilized(now, 30)):"
    echo "$INLINE_STALE"
    ERRORS=$((ERRORS + 1))
fi

# 20. stderr writes (eprintln!, writeln!(io::stderr())) outside allowed paths.
# The TUI takes over stdout AND stderr inside ratatui's alternate screen; any
# stray write to stderr corrupts the rendering. Allowed: `cli.rs` (--daily mode
# never enters TUI), `main.rs` panic-hook restoration (already disables raw
# mode), `mcp.rs` (stdio MCP server doesn't render TUI either), and
# `wait_run.rs` (`--wait` is a non-TUI one-shot mode like cli.rs).
STDERR_HITS=$(grep -nE 'eprintln!|writeln!\(\s*io::stderr|\.stderr\(\)' \
    $ALL_RUST_FILES 2>/dev/null \
    | grep -vE '^src/cli\.rs:|^src/main\.rs:|^src/mcp\.rs:|^src/wait_run\.rs:' \
    | grep -v '^[^:]*:[^:]*:\s*//' || true)
if [ -n "$STDERR_HITS" ]; then
    echo "ERROR: stderr write outside cli.rs / main.rs / mcp.rs (corrupts TUI):"
    echo "$STDERR_HITS"
    ERRORS=$((ERRORS + 1))
fi

# 21. command: literal placeholder shape (mirrors #16 for the command: prefix).
# Same rationale as #16 — real command names leak product / org info. Allowed:
# `command:my-cmd` / `command:plugin:my-cmd` / `command:c<digits>`. Anything
# else (e.g. `command:setup-real-product`) gets flagged.
COMMAND_HITS=$(python3 - <<'PYEOF' 2>/dev/null || true
import re, pathlib
allowed = re.compile(
    r"^("
    r"my-?[a-z-]*|"
    r"c\d+|"
    r"plugin:my-?[a-z-]*|"
    r"plugin:c\d+|"
    r"my-cmd|"
    r"unknown"
    r")$"
)
cmd_pat = re.compile(r'command:([a-zA-Z0-9_:-]+)')
violations = []
for path in sorted(str(p) for p in pathlib.Path("src").rglob("*.rs")):
    for lineno, line in enumerate(pathlib.Path(path).read_text().splitlines(), 1):
        if '"' not in line:
            continue
        for m in cmd_pat.finditer(line):
            tok = m.group(1)
            if not allowed.match(tok):
                violations.append(f"  {path}:L{lineno}: command:{tok}")
if violations:
    print("\n".join(violations))
PYEOF
)
if [ -n "$COMMAND_HITS" ]; then
    echo "ERROR: Real-world identifier inside command: literal."
    echo "       Use generic placeholders only (e.g. my-cmd, plugin:my-cmd, c1)."
    echo "$COMMAND_HITS"
    ERRORS=$((ERRORS + 1))
fi

# 23. Captured numeric values in `//` comments (per CLAUDE.md "Comments" rule).
# Catches percentages (`94%`, `100.0%`), magnitude suffixes (`76.2K`, `4.46M`),
# and dollar amounts in narrative comments — they look like illustrations but
# are stale snapshots of user data the moment they're written.
# Exemptions:
#   * `mod tests` blocks — test docstrings document fixture arithmetic that
#     IS the contract and won't drift independently of the assertions.
#   * `src/aggregator/pricing.rs` — rate constants are self-documented inline.
#   * `silent-$0` / `silent $0` — term-of-art for the "model lacks pricing"
#     bug class (like "silent NaN").
NUMERIC_COMMENTS=$(python3 -c "
import re
pct = re.compile(r'(?<![A-Za-z0-9_.])\d+(?:\.\d+)?%')
mag = re.compile(r'(?<![A-Za-z0-9_.])\d+\.\d+[KMGB]\b')
dol = re.compile(r'\\\$\d+(?:\.\d+)?')
silent_zero = re.compile(r'silent[ -]?\\\$0')
for fname in '$ALL_RUST_FILES'.split():
    if fname.endswith('pricing.rs'):
        continue
    with open(fname) as f:
        lines = f.read().split('\n')
    in_tests = False
    test_depth = 0
    for i, line in enumerate(lines):
        stripped = line.strip()
        # Track 'mod tests {' nesting by brace count once entered.
        if not in_tests and re.match(r'mod\s+tests\s*\{', stripped):
            in_tests = True
            test_depth = line.count('{') - line.count('}')
            continue
        if in_tests:
            test_depth += line.count('{') - line.count('}')
            if test_depth <= 0:
                in_tests = False
            continue
        # Find comment start; skip lines without // (avoid false matches in code).
        idx = line.find('//')
        if idx < 0:
            continue
        comment = line[idx:]
        # Strip 'silent-\$0' style term so the dollar regex doesn't trip on it.
        scrubbed = silent_zero.sub('', comment)
        hits = []
        if pct.search(scrubbed):
            hits.append('%')
        if mag.search(scrubbed):
            hits.append('K/M/G/B')
        if dol.search(scrubbed):
            hits.append('\$')
        if hits:
            print(f'  {fname}:L{i+1} [{\",\".join(hits)}]: {stripped}')
" 2>/dev/null || true)
if [ -n "$NUMERIC_COMMENTS" ]; then
    echo "ERROR: Captured numeric values in comments (CLAUDE.md \"Comments\"):"
    echo "$NUMERIC_COMMENTS"
    ERRORS=$((ERRORS + 1))
fi

# 22. Raw subtraction on inner / popup dimensions.
# Extends #5 beyond bare `area.*`. Variables named `inner.height`,
# `popup_area.height`, `popup_height`, etc. carry the same u16-underflow risk
# when subtracted with a literal — use `saturating_sub`.
RAW_SUB_INNER=$(python3 -c "
import re
pat = re.compile(r'\b(inner|popup_?area|popup)[a-zA-Z_]*\.(height|width)\s*-\s*\d')
for fname in '$UI_FILES'.split():
    with open(fname) as f:
        for i, line in enumerate(f.readlines()):
            stripped = line.strip()
            if stripped.startswith('//'):
                continue
            if pat.search(line) and 'saturating_sub' not in line:
                print(f'  {fname}:L{i+1}: {stripped}')
" 2>/dev/null || true)
if [ -n "$RAW_SUB_INNER" ]; then
    echo "ERROR: Raw subtraction on inner/popup dimensions (use saturating_sub):"
    echo "$RAW_SUB_INNER"
    ERRORS=$((ERRORS + 1))
fi

# 24. Direct `shorten_project()` in render paths instead of `state.project_label()`.
# `shorten_project` returns just the basename — when two projects share a basename
# (`/work/dev/foo` vs `/other/area/foo`), it loses the disambiguating context.
# Render paths must go through `state.project_label`, which prepends the parent
# dir on collision. Allowed call sites:
#   - the `shorten_project` definition itself (`text.rs`)
#   - `unwrap_or_else(|| shorten_project(...))` fallback when `project_labels` is missing
#   - `summary.rs` (AI prompt generation, single session, no list to disambiguate against)
SHORTEN_DIRECT=$(python3 -c "
import re
pat = re.compile(r'\bshorten_project\s*\(')
for fname in '$UI_FILES'.split():
    try:
        with open(fname) as f:
            content = f.read()
    except FileNotFoundError:
        continue
    for i, line in enumerate(content.splitlines()):
        stripped = line.strip()
        if stripped.startswith('//') or stripped.startswith('///'):
            continue
        if not pat.search(line):
            continue
        # Allow the definition itself.
        if 'fn shorten_project' in line:
            continue
        # Allow the fallback inside an unwrap_or_else closure (typically '|| shorten_project(...)').
        if 'unwrap_or_else' in line or '||' in line.split('shorten_project')[0]:
            continue
        print(f'  {fname}:L{i+1}: {stripped}')
" 2>/dev/null || true)
if [ -n "$SHORTEN_DIRECT" ]; then
    echo "ERROR: Direct shorten_project() in render path (use state.project_label() so two projects with the same basename stay distinguishable):"
    echo "$SHORTEN_DIRECT"
    ERRORS=$((ERRORS + 1))
fi

# 25. Literal calendar dates in source (per "no captured values" rule).
# Production code MUST NOT call `chrono::Local::now()` / `Utc::now()` outside
# the single top-level draw / event-loop entry point; date-dependent helpers
# take `today: NaiveDate` (or equivalent) as a parameter so they are pure
# functions of their input. Tests then supply a fixed date and stay
# deterministic across runs, timezones, and calendar boundaries.
#
# Reading the clock inside tests via `chrono::Local::now()` is BANNED — it
# couples the test to wall-clock state and silently changes behaviour at
# DST / month / year edges. Use a literal date with the `// lint-ok:
# date-literal` marker; the marker doubles as documentation that the value
# is an intentional, hermetic fixture.
DATE_LITERALS=$(python3 -c "
import os
import re

# Match any ISO date substring 'YYYY-MM-DD' OR from_ymd[_opt](YEAR, ...).
# The substring form catches timestamps in test JSON like 'YYYY-MM-DDTHH:MM:SSZ'
# and bare dates in comments, not just quoted-string literals.
pat = re.compile(r'(\b20[0-9]{2}-[01][0-9]-[0-3][0-9]\b)|(from_ymd(_opt)?\s*\(\s*20[0-9]{2}\b)')

for root, dirs, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        try:
            with open(path) as f:
                content = f.read()
        except FileNotFoundError:
            continue
        for i, line in enumerate(content.splitlines()):
            if not pat.search(line):
                continue
            # Format-spec strings (\"%Y-%m-%d\") are not literal dates.
            if '%Y-%m-%d' in line:
                continue
            # Per-line opt-out marker.
            if 'lint-ok: date-literal' in line:
                continue
            print(f'  {path}:L{i+1}: {line.strip()}')
" 2>/dev/null || true)
if [ -n "$DATE_LITERALS" ]; then
    echo "ERROR: Literal calendar dates in source (use chrono::Local::now() + offsets or add '// lint-ok: date-literal' for genuinely fixed parser fixtures):"
    echo "$DATE_LITERALS"
    ERRORS=$((ERRORS + 1))
fi

# 26. `let Ok(...) = rx.try_recv()` (background-task receivers).
# Holds an mpsc::Receiver via `let Ok(x) = ...` silently swallows the
# `Disconnected` arm — if the spawned thread panics before sending, the
# receiver stays in state forever and the task never re-spawns. Use
# `match rx.try_recv()` with all three arms explicit. Allowed inside
# `search_task` / `conversation_load_task` etc. where the task is
# legitimately one-shot AND the slot is overwritten on the next user
# action; mark the line with `// lint-ok: one-shot-task`.
TRY_RECV_LET_OK=$(grep -rn 'let Ok(.*) = .*\.try_recv()' src/main.rs src/handlers/ 2>/dev/null | \
    grep -v 'lint-ok: one-shot-task' || true)
if [ -n "$TRY_RECV_LET_OK" ]; then
    echo "ERROR: \`let Ok(...) = rx.try_recv()\` swallows \`Disconnected\` (Live polling / data reload / index build all freeze if the worker thread panics). Use \`match rx.try_recv()\` with three arms, or add \`// lint-ok: one-shot-task\` for receivers that are intentionally fire-and-forget:"
    echo "$TRY_RECV_LET_OK"
    ERRORS=$((ERRORS + 1))
fi

# 27. `DateTime::from_timestamp(0, 0).unwrap()` — old chrono API.
# Use `DateTime::<Utc>::UNIX_EPOCH` (chrono ≥ 0.4.26): infallible, no
# `unwrap`, no risk of silent breakage when chrono's API shifts.
FROM_TIMESTAMP_ZERO=$(grep -rn 'from_timestamp(0, 0)\.unwrap()' src/ 2>/dev/null || true)
if [ -n "$FROM_TIMESTAMP_ZERO" ]; then
    echo "ERROR: \`DateTime::from_timestamp(0, 0).unwrap()\` — replace with \`DateTime::<Utc>::UNIX_EPOCH\`:"
    echo "$FROM_TIMESTAMP_ZERO"
    ERRORS=$((ERRORS + 1))
fi

# 28. Shell command strings must route through `posix_shell_quote`.
# Building a shell command via `format!("cd {} && ...")` from user-derived
# data (cwd, session_id read from JSON on disk) is a clipboard injection
# vector. The single quoting helper lives in `src/shell.rs`.
SHELL_FORMAT=$(grep -rn 'format!("cd {' src/ 2>/dev/null | \
    grep -v 'posix_shell_quote' | grep -v 'lint-ok: shell-quote' | \
    grep -v 'src/shell.rs' || true)
if [ -n "$SHELL_FORMAT" ]; then
    echo "ERROR: shell command built via \`format!\` without \`posix_shell_quote\` — clipboard injection risk:"
    echo "$SHELL_FORMAT"
    ERRORS=$((ERRORS + 1))
fi

# 29. Durable atomic writes must route through `infrastructure::atomic_write`.
# The tmp + sync_all + 0o600 + rename + cleanup details live in ONE place
# (src/infrastructure/atomic.rs). Re-rolling them per writer is what let the
# 0o600 and APFS perms-timing diverge across five writers. Two nets:
# (a) any tmp-ish `with_extension("…tmp…")` outside atomic.rs;
# (b) the write-then-rename signature — a file (outside atomic.rs) that calls
#     `fs::rename` AND creates/writes a file without referencing atomic_write.
ATOMIC_HANDROLL=$(grep -rEn 'with_extension\("[^"]*tmp' src/ 2>/dev/null \
    | grep -v 'src/infrastructure/atomic.rs' | grep -v 'lint-ok: atomic-write' || true)
if [ -n "$ATOMIC_HANDROLL" ]; then
    echo "ERROR: hand-rolled atomic write (tmp name) — route durable writes through \`crate::infrastructure::atomic_write\` (atomic.rs is the single home for sync_all / 0o600 / cleanup):"
    echo "$ATOMIC_HANDROLL"
    ERRORS=$((ERRORS + 1))
fi
ATOMIC_SIGNATURE=""
for f in $(grep -rl 'fs::rename(' src/ 2>/dev/null | grep -v 'src/infrastructure/atomic.rs'); do
    if grep -qE 'File::create\(|fs::write\(' "$f" 2>/dev/null \
        && ! grep -q 'atomic_write' "$f" 2>/dev/null \
        && ! grep -q 'lint-ok: atomic-write' "$f" 2>/dev/null; then
        ATOMIC_SIGNATURE="$ATOMIC_SIGNATURE$f"$'\n'
    fi
done
if [ -n "$ATOMIC_SIGNATURE" ]; then
    echo "ERROR: write-then-rename signature outside atomic.rs (file creates/writes AND renames without atomic_write) — hand-rolled persistence loses sync_all / 0o600 / tmp-cleanup:"
    echo "$ATOMIC_SIGNATURE"
    ERRORS=$((ERRORS + 1))
fi

# 30. Single-key sort on HashMap-sourced collections (non-deterministic ties).
# Sorting a Vec by a single value (e.g. `sort_by(|a, b| b.1.cmp(a.1))` or
# `sort_by_key(|t| Reverse(t.1))`) is non-deterministic for tied values
# when the source is a HashMap — HashMap iteration order is randomized
# per instance, so two items with the same count shuffle between frames
# in the UI. Always add a tiebreaker (typically alphabetical on name)
# via `.then_with(|| a.0.cmp(b.0))` so the final order is stable.
# Allowlist `// lint-ok: deterministic-source` for cases sourced from a
# Vec / BTreeMap (already ordered) or where the values are unique.
NONDET_SORT=$(grep -rn 'sort_by(|a, b| b\.1\.cmp(a\.1));' src/ 2>/dev/null | \
    grep -v 'then_with' | grep -v 'lint-ok: deterministic-source' || true)
NONDET_SORT_KEY=$(grep -rn 'sort_by_key(|.| std::cmp::Reverse(.\.1))' src/ 2>/dev/null | \
    grep -v 'then_with' | grep -v 'lint-ok: deterministic-source' || true)
if [ -n "$NONDET_SORT$NONDET_SORT_KEY" ]; then
    echo "ERROR: single-key sort without tiebreaker. If the source is a HashMap, tied values shuffle between frames. Add \`.then_with(|| a.0.cmp(b.0))\` for stable ordering, or annotate with \`// lint-ok: deterministic-source\`:"
    [ -n "$NONDET_SORT" ] && echo "$NONDET_SORT"
    [ -n "$NONDET_SORT_KEY" ] && echo "$NONDET_SORT_KEY"
    ERRORS=$((ERRORS + 1))
fi

# 31. Popup content vecs must not start with a blank `Line::from("")`.
# The popup title is rendered onto the top border line itself, so any
# leading empty Line shifts every section down one row and visually
# desyncs the popup from its siblings (Dashboard / Insights / Tools
# detail popups all begin with substantive content). This has bitten
# the per-project popup, Live preview, Help popup, and Insights detail
# at different times — same diagnosis every time: someone added an
# initial blank "for breathing room" without seeing it doubled up.
#
# Pattern: `vec![Line::from("")` followed by `,` or `]` (single- or
# multi-element vec where blank is the first item).
# Exempt: `vec![Line::from(""); N]` (deliberate N-row padding — the
# `;` distinguishes the repeat form).
LEADING_BLANK_LINE=$(python3 -c "
import os, re
# Match: vec![Line::from(\"\")<sep>  where <sep> is comma or close-bracket
# (not semicolon — that is the repeat form vec![Line::from(\"\"); N]).
pat = re.compile(r'vec!\[Line::from\(\"\"\)\s*[,\]]')
hits = []
for root, _, files in os.walk('src/ui'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                if 'lint-ok: leading-blank' in line:
                    continue
                if pat.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$LEADING_BLANK_LINE" ]; then
    echo "ERROR: popup content starts with \`Line::from(\"\")\`. The title sits on the top border; a leading blank desyncs this popup from its siblings. Drop the empty Line (use \`Vec::new()\` and push content), or annotate with \`// lint-ok: leading-blank\`:"
    echo "$LEADING_BLANK_LINE"
    ERRORS=$((ERRORS + 1))
fi

# 32. Cross-surface rate-unit consistency: `/day` (not `/d`) in format strings.
# Dashboard and Insights compute per-day rates; the displayed suffix has to
# agree across surfaces or the same metric reads differently between tabs.
# Pattern: `/d` immediately followed by a string-terminator or whitespace
# inside a string literal (catches `"avg ${X}/d"`, `"X/d "`, `"X/d)"`).
# Annotate legitimate uses with `// lint-ok: rate-suffix-d`.
RATE_SUFFIX_D=$(python3 -c "
import os, re
# /d preceded by a value-like character (digit, } from interpolation,
# K/M/B unit suffix) and followed by a string terminator. Filters out
# paths like '~/projects/d' and key abbrevs like 'u/d Page scroll'.
pat = re.compile(r'[\\d\\}KMBkT]/d[\"\\s\\),\\]]')
hits = []
for root, _, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                if 'lint-ok: rate-suffix-d' in line:
                    continue
                stripped = line.lstrip()
                if stripped.startswith('//') or stripped.startswith('///'):
                    continue
                if pat.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$RATE_SUFFIX_D" ]; then
    echo "ERROR: per-day rate suffix \`/d\` (use \`/day\` for cross-surface consistency):"
    echo "$RATE_SUFFIX_D"
    ERRORS=$((ERRORS + 1))
fi

# 33. Session unit: `/ses` (3-char) — `/sess` (4-char) breaks alignment with
# the Insights metrics card's existing column width budget.
SESS_SUFFIX=$(python3 -c "
import os, re
pat = re.compile(r'/sess\\b')
hits = []
for root, _, files in os.walk('src/ui'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                stripped = line.lstrip()
                if stripped.startswith('//') or stripped.startswith('///'):
                    continue
                if pat.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$SESS_SUFFIX" ]; then
    echo "ERROR: session-rate suffix \`/sess\` (use \`/ses\`):"
    echo "$SESS_SUFFIX"
    ERRORS=$((ERRORS + 1))
fi

# 34. Compact date with weekday needs a separator between date and \`(%a)\`.
# Daily header uses \`%Y-%m-%d (%a)\` (space + paren); Dashboard \`%m-%d(%a)\`
# (no space) reads as a typo and breaks visual rhythm. Use either form with
# the space — short (\`%m-%d (%a)\`) or full (\`%Y-%m-%d (%a)\`).
WEEKDAY_NO_SPACE=$(python3 -c "
import os, re
pat = re.compile(r'%[Yymd][^\"]*%[md]\(%a\)')
hits = []
for root, _, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                stripped = line.lstrip()
                if stripped.startswith('//') or stripped.startswith('///'):
                    continue
                if pat.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$WEEKDAY_NO_SPACE" ]; then
    echo "ERROR: date+weekday with no separator (use \"... (%a)\" with a space):"
    echo "$WEEKDAY_NO_SPACE"
    ERRORS=$((ERRORS + 1))
fi

# 35. Short date format: slash form (\`%m/%d\`) drifts from the dash form
# used everywhere else (\`%m-%d\`). Keep one form so date columns line up
# the same way on every surface.
SLASH_DATE=$(python3 -c "
import os, re
pat = re.compile(r'%-?m/%-?d')
hits = []
for root, _, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                stripped = line.lstrip()
                if stripped.startswith('//') or stripped.startswith('///'):
                    continue
                if pat.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$SLASH_DATE" ]; then
    echo "ERROR: short date uses slash form (use \"%m-%d\" / \"%Y-%m-%d\"):"
    echo "$SLASH_DATE"
    ERRORS=$((ERRORS + 1))
fi

# 36. Cost precision: \`\${:.1}\` / \`\${:.3+}\` violates the Cost Precision
# rule (only \`:.0\` for compact, \`:.2\` for detailed). 1-decimal cost is
# visually neither — read confusion with timestamps in dense rows.
COST_PRECISION=$(python3 -c "
import os, re
pat = re.compile(r'\\\$\{:\.([13456789])\}')
hits = []
for root, _, files in os.walk('src/ui'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                stripped = line.lstrip()
                if stripped.startswith('//') or stripped.startswith('///'):
                    continue
                if pat.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$COST_PRECISION" ]; then
    echo "ERROR: cost precision other than :.0 or :.2 (per Cost Precision rule):"
    echo "$COST_PRECISION"
    ERRORS=$((ERRORS + 1))
fi

# 37. Percentage formatting: direct \`{pct:.0}%\` on a computed ratio bypasses
# the \`<1%\` indicator that \`text::format_pct\` / \`format_pct_f64\` provide,
# so genuinely small non-zero shares render as \`0%\` and become
# indistinguishable from true zeroes (Projects, Models, Tools detail).
# Use the helpers instead; the only exception is for signed deltas
# (month-over-month \`↑+N%\` / \`↓-N%\`) and the Hourly Avg 1-decimal column.
PCT_DIRECT=$(python3 -c "
import os, re
# Match \`{var:.0}%\` literal in format strings (any var name).
pat = re.compile(r'\{[a-zA-Z_][a-zA-Z0-9_]*:\.\0%\}|format!\(.*\"[^\"]*\{[a-zA-Z_][a-zA-Z0-9_]*:\.0\}%')
# Allowed surrounding text — signed delta or 1-decimal sites.
allow_re = re.compile(r'↑\+\{|↓\{|:\.1\}%|>4\.1\}%')
hits = []
for root, _, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                stripped = line.lstrip()
                if stripped.startswith('//'):
                    continue
                if '{pct:.0}%' in line and not allow_re.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$PCT_DIRECT" ]; then
    echo "ERROR: direct \`{pct:.0}%\` format bypasses <1% indicator — use crate::text::format_pct or format_pct_f64:"
    echo "$PCT_DIRECT"
    ERRORS=$((ERRORS + 1))
fi

# 38. Past-state descriptions in comments: phrasings like "earlier this
# used X" / "previously the popup hid Y" / "was renamed from Z" force the
# reader to know a prior state the file no longer reflects. Rephrase the
# rule positively, in terms a reader can verify against current code. Past
# context belongs in the commit message / PR description. Applies to test
# blocks too (only the captured-value rule #23 exempts `mod tests`).
PAST_STATE=$(python3 -c "
import os, re
# Phrases that almost always describe what the code USED to do.
# Word-boundaries keep \`once per call\` / \`at most once\` valid.
pat = re.compile(
    r'\b(earlier(\s+(this|the|it|we|they|a|an|version))?|'
    r'previously|'
    r'used\s+to\s+(be|have|return|use|read|store|live|do|call|render|use|exist)|'
    r'was\s+(renamed|deprecated|removed|replaced|moved)|'
    r'pre-v\d|in\s+v\d)\b',
    re.IGNORECASE,
)
hits = []
for root, _, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                stripped = line.strip()
                # Only \`//\` and \`///\` comments. Docstrings (\`///\`) describing
                # fixture arithmetic inside test blocks are exempt from this
                # rule; regular \`//\` comments are not — they describe runtime
                # behavior that the file should keep documenting honestly.
                if not stripped.startswith('//'):
                    continue
                if pat.search(line):
                    hits.append(f'  {path}:L{i}: {stripped[:140]}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$PAST_STATE" ]; then
    echo "ERROR: past-state phrasing in comment — rephrase as a present-tense invariant (see CLAUDE.md Comments):"
    echo "$PAST_STATE"
    ERRORS=$((ERRORS + 1))
fi

# 39. Direct `${...:.0}` format on a cost value bypasses `format_cost`'s
# two-sig-fig rule (sub-$1 → 2 decimals, $1-$10 → 1 decimal). Display
# callers must route cost values through `format_cost(_, 0)` so sig-figs
# stay consistent across surfaces. The one site inside `format_cost`'s
# body is the helper itself and is exempt. `src/cli.rs` keeps the precise
# 2-decimal form for stdout, also exempt.
COST_DIRECT=$(python3 -c "
import os, re
pat = re.compile(r'format!\(\"\\\$\\{[^\"]*\.0[\"}]')
hits = []
for root, _, files in os.walk('src'):
    if root.startswith(os.path.join('src', 'cli')) or root == 'src/cli':
        continue
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        if fname == 'cli.rs':
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                # The implementation of format_cost itself is the only
                # legitimate site for the raw \`\${c:.0}\` form.
                if 'fn format_cost' in line or '0 => format!' in line:
                    continue
                if pat.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()[:140]}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$COST_DIRECT" ]; then
    echo "ERROR: direct \`format!(\"\${...:.0}\", ...)\` bypasses format_cost sig-figs — route through crate::ui::format_cost(_, 0):"
    echo "$COST_DIRECT"
    ERRORS=$((ERRORS + 1))
fi

# 40. Test code calling `LiveSnapshot::save_if_changed(` (no `_in` suffix)
# writes into the user's real `~/.ccsight/live_snapshots/` and corrupts
# the Live tab's history. Tests MUST use `save_if_changed_in(&tmpdir,
# ...)` so fixtures stay isolated. The bare API is reserved for the
# polling thread.
TEST_REAL_DIR=$(python3 -c "
import os, re
pat = re.compile(r'LiveSnapshot::save_if_changed\(')
hits = []
for root, _, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            in_test_block = False  # reset per file
            for i, line in enumerate(f, 1):
                # Only trigger on actual test module bodies. The bare
                # #[cfg(test)] attribute is also used on top-of-file
                # test-only imports/re-exports, so flagging on it would
                # mis-tag the entire file as test code.
                if re.search(r'^\s*mod\s+tests?\s*\{', line):
                    in_test_block = True
                if in_test_block and pat.search(line):
                    hits.append(f'  {path}:L{i}: {line.rstrip()[:140]}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$TEST_REAL_DIR" ]; then
    echo "ERROR: test code is calling \`LiveSnapshot::save_if_changed(\` — use save_if_changed_in(&tmpdir, ...) so test fixtures don't leak into ~/.ccsight/live_snapshots/:"
    echo "$TEST_REAL_DIR"
    ERRORS=$((ERRORS + 1))
fi

# 41. Comment block length cap (see CLAUDE.md Comments / Length):
#   - `//` and `///` blocks: max 5 lines
#   - `//!` module-doc blocks: max 20 lines
# Overflow → trim to the invariant or push narrative into the commit
# message. Escape hatch: `// lint-ok: long-comment` on the first line.
LONG_COMMENTS=$(python3 -c "
import os, re
hits = []
for root, _, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            lines = f.readlines()
        i = 0
        while i < len(lines):
            stripped = lines[i].lstrip()
            if not stripped.startswith('//'):
                i += 1
                continue
            start = i
            # Block type from first line.
            if stripped.startswith('//!'):
                kind, cap = 'module-doc', 20
            elif stripped.startswith('///'):
                kind, cap = 'item-doc', 5
            else:
                kind, cap = 'inline', 5
            while i < len(lines) and lines[i].lstrip().startswith('//'):
                i += 1
            length = i - start
            if length <= cap:
                continue
            # Escape hatch on the first line.
            if 'lint-ok: long-comment' in lines[start]:
                continue
            hits.append(f'  {path}:L{start+1}: {kind} block of {length} lines (cap {cap})')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$LONG_COMMENTS" ]; then
    echo 'ERROR: comment block exceeds length cap — trim to the invariant or mark with `// lint-ok: long-comment` on the first line (see CLAUDE.md Comments / Length):'
    echo "$LONG_COMMENTS"
    ERRORS=$((ERRORS + 1))
fi

# 43. Display-name truncation must route through `text::truncate_with_ellipsis`.
# Re-rolling a width-aware loop (`UnicodeWidthChar::width` + `…`) or a char-count
# cut (`chars().take(n)` + `…`) drifts the ellipsis and miscounts CJK width,
# bypassing the "long names end with …" rule. Flag both shapes outside text.rs.
# Width measurers and the no-ellipsis `truncate_to_display_width` are unaffected
# (no `…`). Escape hatch: `// lint-ok: truncate`.
TRUNC_DUP=$(python3 - <<'PYEOF' 2>/dev/null || true
import os, re
take = re.compile(r'\.chars\(\)\.take\(')
hits = []
for root, _, files in os.walk('src'):
    for fname in files:
        if not fname.endswith('.rs') or fname == 'text.rs':
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            lines = f.readlines()
        for i, line in enumerate(lines):
            if 'lint-ok: truncate' in line:
                continue
            # char-count truncator: chars().take(...) with an ellipsis nearby.
            if take.search(line) and '…' in ''.join(lines[i:i+3]):
                hits.append(f'  {path}:L{i+1}: {line.strip()}')
                continue
            # width-aware truncator dup: ellipsis output with a width loop above.
            ell_out = ("push('…')" in line) or ('…\"' in line)
            if ell_out and 'UnicodeWidthChar::width' in ''.join(lines[max(0, i - 12):i]):
                hits.append(f'  {path}:L{i+1}: {line.strip()}')
print('\n'.join(hits))
PYEOF
)
if [ -n "$TRUNC_DUP" ]; then
    echo "ERROR: re-rolled display truncation — call crate::text::truncate_with_ellipsis (single home, CJK-width-aware) instead of chars().take()+… or a width loop+…:"
    echo "$TRUNC_DUP"
    ERRORS=$((ERRORS + 1))
fi

# 44. Bar fills must not bare-subtract inside `.repeat()` — `width - filled`
# panics on `usize` underflow when `filled > width` (ratio > 1 from an
# out-of-range value). Use `crate::text::hbar(filled, width)` for the standard
# `█`/`░` bar, or `width.saturating_sub(filled)` / `filled.min(width)` for
# styled-span or custom-glyph bars.
REPEAT_BARE_SUB=$(python3 -c "
import os, re
pat = re.compile(r'\.repeat\([^)]*[A-Za-z0-9_)] - [A-Za-z0-9_(][^)]*\)')
hits = []
for root, _, files in os.walk('src/ui'):
    for fname in files:
        if not fname.endswith('.rs'):
            continue
        path = os.path.join(root, fname)
        with open(path) as f:
            for i, line in enumerate(f, 1):
                if 'lint-ok: repeat-sub' in line:
                    continue
                m = pat.search(line)
                if m and 'saturating_sub' not in m.group(0) and '.min(' not in m.group(0):
                    hits.append(f'  {path}:L{i}: {line.strip()}')
print('\n'.join(hits))
" 2>/dev/null || true)
if [ -n "$REPEAT_BARE_SUB" ]; then
    echo "ERROR: bare subtraction inside .repeat() — underflow panics when filled > width. Use crate::text::hbar(filled, width) or width.saturating_sub(filled):"
    echo "$REPEAT_BARE_SUB"
    ERRORS=$((ERRORS + 1))
fi

# 45. Toasts must route through `state.toast(msg)`. Setting `toast_message`
# directly risks leaving `toast_time` unset, which strands the toast on screen
# (it never expires). Matches the assignment alone (`toast_message =`) so a
# line-wrapped `Some(...)` on the next line is still caught. The only
# sanctioned assignment is inside `AppState::toast` itself.
# `= None` clears a toast (no toast_time needed) and is allowed; only a raw
# `Some(...)` assignment risks the stranded-toast footgun.
TOAST_RAW=$(grep -rnE '\.toast_message\s*=([^=]|$)' src/ 2>/dev/null \
    | grep -v 'self.toast_message = Some(msg.into())' \
    | grep -v 'toast_message = None' || true)
if [ -n "$TOAST_RAW" ]; then
    echo "ERROR: raw \`toast_message = Some(...)\` — call \`state.toast(msg)\` so toast_time is set together (an unset toast_time strands the toast):"
    echo "$TOAST_RAW"
    ERRORS=$((ERRORS + 1))
fi

# 46. Bar-gradient intensity must route through `theme::bar_intensity(ratio)`.
# The floor/cap constants live in exactly one place; a re-inlined
# `ratio * 0.7 + 0.3` silently drifts when the palette curve is tuned.
INTENSITY_INLINE=$(grep -rnE '\*\s*0\.7\s*\+\s*0\.3' src/ 2>/dev/null \
    | grep -v 'lint #46' || true)
if [ -n "$INTENSITY_INLINE" ]; then
    echo "ERROR: inline bar-intensity math — use theme::bar_intensity(ratio) (single source of the floor/cap curve):"
    echo "$INTENSITY_INLINE"
    ERRORS=$((ERRORS + 1))
fi

# 47. Raw `Color::Rgb(...)` or a named terminal color (`Color::DarkGray`…)
# outside the theme palette. Ad-hoc colors fork
# the design system; new hues belong in `ui/mod.rs::theme` (const or ramp).
# Sanctioned constructors carry `lint-ok: raw-rgb` on the same or next line.
RAW_RGB=$(grep -rnE 'Color::Rgb\(|Color::(Black|Red|Green|Yellow|Blue|Magenta|Cyan|Gray|DarkGray|White|Indexed|Light[A-Za-z]+)\b' src/ 2>/dev/null \
    | grep -vE '(pub )?const [A-Z_]+: Color = ' \
    | grep -v 'lint-ok: raw-rgb' || true)
if [ -n "$RAW_RGB" ]; then
    # A multi-line construction may carry the marker on the following line;
    # re-check each hit with one line of trailing context.
    RAW_RGB=$(echo "$RAW_RGB" | while IFS=: read -r f l _; do
        if ! sed -n "${l},$((l + 1))p" "$f" | grep -q 'lint-ok: raw-rgb'; then
            echo "$f:$l"
        fi
    done)
fi
if [ -n "$RAW_RGB" ]; then
    echo "ERROR: raw Color::Rgb / named Color outside the theme palette — add the color to ui/mod.rs::theme (const or ramp), or mark a genuine constructor with 'lint-ok: raw-rgb':"
    echo "$RAW_RGB"
    ERRORS=$((ERRORS + 1))
fi

# 48. Credential-shaped literals. Complements lint #17, which only matches
# terms already in a git-ignored denylist and therefore never runs on CI.
# These are provider token formats, so the length quantifiers keep a bare
# prefix mentioned in prose from matching. Scans every tracked text file —
# a key is as harmful in a workflow or a doc as it is in `src/`.
SECRETS=$(git ls-files -z 2>/dev/null | xargs -0 grep -nIE \
    -e 'AKIA[0-9A-Z]{16}' \
    -e '(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36}' \
    -e 'sk-ant-[A-Za-z0-9_-]{20,}' \
    -e 'xox[baprs]-[A-Za-z0-9-]{10,}' \
    -e '-----BEGIN [A-Z ]*PRIVATE KEY-----' \
    -e 'AIza[0-9A-Za-z_-]{35}' \
    -e '[a-z][a-z0-9+.-]+://[^/[:space:]:@]+:[^/[:space:]@]+@' \
    2>/dev/null | grep -v 'lint-ok: credential-shape' || true)
if [ -n "$SECRETS" ]; then
    echo "ERROR: credential-shaped literal in a tracked file — rotate the value, then remove it from the file AND from history (this repo is public):"
    echo "$SECRETS"
    ERRORS=$((ERRORS + 1))
fi

# 49. Space inside a bottom-bar action. `help_bar` joins pairs with a single
# space, so `("y", "copy resume")` renders as `y:copy resume s:summary` and
# reads as three hints instead of two. Hyphenate multi-word actions.
BAR_ACTION_SPACE=$(grep -rn '("[^"]*", "[^"]* [^"]*")' src/ui/ 2>/dev/null \
    | grep -v 'lint-ok: bar-action-space' || true)
if [ -n "$BAR_ACTION_SPACE" ]; then
    echo "ERROR: bottom-bar action contains a space — hyphenate it, the single-space separator makes it read as two hints:"
    echo "$BAR_ACTION_SPACE"
    ERRORS=$((ERRORS + 1))
fi

# 50. Percentage truncated to an integer instead of routed through
# `text::format_pct`. A share under 1% floors to `0%`, which reads as "none"
# beside a non-zero count. Signed month-over-month deltas use `as i32` and are
# a different quantity, so only the unsigned share form is matched.
RAW_PCT=$(grep -rn 'as f64 \* 100\.0) as u32\|as f64 / .* \* 100\.0) as u32' src/ 2>/dev/null \
    | grep -v 'lint-ok: raw-pct' || true)
if [ -n "$RAW_PCT" ]; then
    echo "ERROR: integer-truncated percentage — use crate::text::format_pct so a sub-1% share reads '<1%' instead of '0%':"
    echo "$RAW_PCT"
    ERRORS=$((ERRORS + 1))
fi

# 52. A public gray in the theme. Text grays stay private behind role names
# (`TIME`, `LABEL`, `VALUE`…) because two grays a few points apart read as one
# and callers then pick by shade, forking the same role across screens. A new
# `pub const` whose channels sit within a narrow band is that fork in the
# making; add a role alias to an existing private gray instead. The listed
# names are structural (fills, backgrounds, lines, extremes), not text tiers.
PUBLIC_GRAYS=$(python3 -c "
import re
allowed = {'FAINT', 'BORDER', 'SEPARATOR', 'TEXT_BRIGHT', 'TEXT_DARK', 'HEATMAP_EMPTY', 'SEARCH_MATCH'}
for fname in '$UI_FILES'.split():
  for i, line in enumerate(open(fname).read().split('\\n')):
    m = re.match(r'\\s*pub const ([A-Z_]+): Color = Color::Rgb\\((\\d+), (\\d+), (\\d+)\\)', line)
    if not m or m.group(1) in allowed:
        continue
    rgb = [int(m.group(k)) for k in (2, 3, 4)]
    if max(rgb) - min(rgb) <= 30:
        print(f'{fname}:{i+1}: {line.strip()}')
" 2>/dev/null || true)
if [ -n "$PUBLIC_GRAYS" ]; then
    echo "ERROR: public gray in ui::theme — alias an existing private gray under a role name instead:"
    echo "$PUBLIC_GRAYS"
    ERRORS=$((ERRORS + 1))
fi

# 51. Test that writes the real state dir (search index or cache).
# `SearchIndex::build` / `update_or_build` resolve `~/.ccsight/index`, and
# building there starts by deleting the directory — so a test that reaches for
# them wipes the developer's own index and passes anyway. `build_in` takes the
# directory, so tests point it at a temp dir. `// lint-ok: real-index` marks a
# test that deliberately works on real data. The cache likewise: `load_data`
# and a bare `Cache::load()` save it back when they aggregate, so a build with
# another `CACHE_VERSION` leaves the installed release a cache it rejects.
# `load_data_with` + `Cache::read_only` read without writing;
# `// lint-ok: real-cache` marks a deliberate write.
REAL_INDEX_IN_TESTS=$(python3 -c "
import re
for fname in '$ALL_RUST_FILES'.split():
    with open(fname) as f:
        lines = f.read().split('\n')
    in_tests = False
    depth = 0
    for i, line in enumerate(lines):
        stripped = line.strip()
        if not in_tests and re.match(r'mod\s+tests\s*\{', stripped):
            in_tests = True
            depth = line.count('{') - line.count('}')
            continue
        if in_tests:
            depth += line.count('{') - line.count('}')
            if depth <= 0:
                in_tests = False
                continue
            if 'lint-ok: real-index' in line or 'lint-ok: real-cache' in line:
                continue
            if re.search(r'SearchIndex::(build|clear_index)\(|update_or_build\(', line):
                print(f'{fname}:{i+1}: {stripped}')
            elif re.search(r'\bload_data\(|Cache::load\(\)', line):
                print(f'{fname}:{i+1}: {stripped}  [real cache: load_data_with + Cache::read_only]')
" 2>/dev/null || true)
if [ -n "$REAL_INDEX_IN_TESTS" ]; then
    echo "ERROR: test writes the real ~/.ccsight state — index: use SearchIndex::build_in with a temp dir; cache: use load_data_with + Cache::read_only:"
    echo "$REAL_INDEX_IN_TESTS"
    ERRORS=$((ERRORS + 1))
fi

# 53. A scoped rule whose `paths:` match no tracked file. Claude loads a rule
# only when it touches a matching file, so a renamed or deleted target makes
# the rule silently never load again.
STALE_RULE_PATHS=""
for rule in .claude/rules/project/*.md; do
    [ -f "$rule" ] || continue
    globs=$(awk '/^---$/ { n++; next } n == 1 && /^ *- / { sub(/^ *- */, ""); print }' "$rule")
    if [ -z "$globs" ]; then
        STALE_RULE_PATHS="$STALE_RULE_PATHS$rule: no paths: frontmatter"$'\n'
        continue
    fi
    while IFS= read -r glob; do
        if [ -z "$(git ls-files -c -- ":(glob)$glob" 2>/dev/null | head -n 1)" ]; then
            STALE_RULE_PATHS="$STALE_RULE_PATHS$rule: $glob"$'\n'
        fi
    done <<< "$globs"
done
if [ -n "$STALE_RULE_PATHS" ]; then
    echo "ERROR: scoped rule paths match no tracked file — point them at the renamed file or drop the entry:"
    printf '%s' "$STALE_RULE_PATHS"
    ERRORS=$((ERRORS + 1))
fi

# 54. A ui view reaching into another view. The ui layers one way: views
# (every `src/ui/*.rs` outside the shared set below) draw from the shared
# layer, never from each other, so a helper two views need moves down to the
# shared layer. Views import by name (`use super::{..}`, no glob), which keeps
# the parent's view imports out of reach; a new ui file is a view by default.
UI_LAYER=$(python3 -c "
import os, re
shared = {'mod', 'responsive', 'highlight', 'pane_search', 'charts'}
names = sorted(f[:-3] for f in os.listdir('src/ui') if f.endswith('.rs'))
views = [n for n in names if n not in shared]
def code(path):
    text = open(path).read()
    i = text.find('\nmod tests {')
    return re.sub(r'//[^\n]*', '', text if i < 0 else text[:i])
mod = code('src/ui/mod.rs')
from_views = set()
for m in re.finditer(r'^(?:pub(?:\([^)]*\))? )?use (\w+)::([^;]+);', mod, re.M):
    if m.group(1) in views:
        from_views |= set(re.findall(r'\w+', m.group(2).split(' as ')[-1]))
for v in views:
    path = f'src/ui/{v}.rs'
    body = code(path)
    if re.search(r'^use super::\*;', body, re.M):
        print(f'{path}: glob import from the ui root (import by name)')
    for o in views:
        if o != v and re.search(r'(?:(?<![\w:])|super::|crate::ui::)' + o + r'::', body):
            print(f'{path}: reaches into the {o} view')
    for m in re.finditer(r'^use super::\{?([^;]*)\}?;', body, re.M):
        for n in sorted(set(re.findall(r'\w+', m.group(1))) & from_views):
            print(f'{path}: imports {n}, which the ui root takes from a view')
" 2>&1)
if [ -n "$UI_LAYER" ]; then
    echo "ERROR: a ui view depends on another view — move the shared helper into the shared layer (ui/mod.rs, charts, responsive, highlight, pane_search):"
    echo "$UI_LAYER"
    ERRORS=$((ERRORS + 1))
fi

# 55. A module reaching up the crate's layers. Each top-level module sits in
# one layer below and references only modules in lower layers — never its
# own layer's siblings, never `main.rs`'s items. A name re-exported at the
# crate root counts as the module that defines it. A new module must be
# placed in a layer before it can pass.
LAYERS=$(python3 -c "
import glob, os, re
layers = [
    ['domain', 'text', 'shell', 'language'],
    ['parser', 'tokens'],
    ['infrastructure'],
    ['pins', 'search_history'],
    ['aggregator'],
    ['session_state', 'search', 'conversation', 'summary', 'cli'],
    ['derived'],
    ['state'],
    ['view_model'],
    ['ui', 'handlers', 'mcp_stdio'],
    ['mcp', 'wait_run'],
]
rank = {m: i for i, layer in enumerate(layers) for m in layer}
rank['main'] = len(layers)
exempt = {'main', 'main_tests', 'lib', 'test_helpers'}
def code(path):
    text = open(path).read()
    i = text.find('\nmod tests {')
    return re.sub(r'//[^\n]*', '', text if i < 0 else text[:i])
def top(path):
    return path[4:].split('/')[0].removesuffix('.rs')
for m in sorted({top(p) for p in glob.glob('src/**/*.rs', recursive=True)} - exempt - set(rank)):
    print(f'src/{m}: not placed in a layer')
def module_body(m):
    path = f'src/{m}.rs' if os.path.exists(f'src/{m}.rs') else f'src/{m}/mod.rs'
    return code(path)
main = code('src/main.rs')
root = {n: 'main' for n in re.findall(r'^(?:pub(?:\(crate\))? )?(?:fn|struct|enum|const|static) (\w+)', main, re.M)}
for m in re.finditer(r'^pub(?:\(crate\))? use (\w+)::([^;]+);', main, re.M):
    src, tail = m.group(1), m.group(2).strip()
    if src not in rank:
        continue
    if tail == '*':
        names = re.findall(r'^pub(?:\(crate\))? (?:fn|struct|enum|const|static|type|trait) (\w+)', module_body(src), re.M)
    else:
        names = re.findall(r'\w+', tail[tail.find('{'):] if '{' in tail else tail.split('::')[-1])
    for n in names:
        root[n] = src
def targets(body):
    for m in re.finditer(r'(?<![\w:])crate::(\w+)', body):
        yield m.group(1)
    for m in re.finditer(r'(?<![\w:])crate::\{([^;]*)\}', body, re.S):
        depth, outer = 0, ''
        for ch in m.group(1):
            depth += (ch == '{') - (ch == '}')
            outer += ch if depth == 0 and ch not in '{}' else ''
        for part in outer.split(','):
            w = re.match(r'\s*(\w+)', part)
            if w:
                yield w.group(1)
for path in sorted(glob.glob('src/**/*.rs', recursive=True)):
    me = top(path)
    if me in exempt or me not in rank:
        continue
    seen = set()
    for t in targets(code(path)):
        src = t if t in rank else root.get(t)
        if src is None or src == me or (src, t) in seen:
            continue
        seen.add((src, t))
        if rank[src] >= rank[me]:
            via = '' if t == src else f' (crate::{t})'
            print(f'{path}: {me} reaches up to {src}{via}')
" 2>&1)
if [ -n "$LAYERS" ]; then
    echo "ERROR: a module depends on its own layer or one above — move the shared code down (layer list: lint #55 in scripts/lint.sh):"
    echo "$LAYERS"
    ERRORS=$((ERRORS + 1))
fi

if [ $ERRORS -eq 0 ]; then
    echo "Lint: OK"
else
    echo ""
    echo "Lint: $ERRORS issue(s) found"
    exit 1
fi
