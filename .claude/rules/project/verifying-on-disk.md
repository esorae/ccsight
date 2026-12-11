---
paths:
    - src/infrastructure/**
    - src/session_state.rs
    - src/wait_run.rs
---

# Verifying logic changes

Green unit tests are not proof that a fix lands in production. For changes
that depend on on-disk state (snapshot, cache, ~/.claude files), open the
actual files and verify the fix engages:

- `~/.ccsight/live_snapshot.json` — diagnostic singleton; dump with `python3 -c "import json; ..."`
- `~/.ccsight/live_snapshots/<YYYY-MM-DD>-<HHMM>.json` — alive-set history; `ls` to see frozen poll moments, `cat` to inspect a specific snapshot
- `~/.claude/sessions/*.json` — `ls -la` + `cat <pid>.json`, check `kill -0`
- `~/.claude/projects/*/<id>.jsonl` — `wc -l`, `head -1` / `tail -1`

The conversation history has several incidents where a fix passed all unit
tests but did nothing on real data because the test fixtures didn't match
the on-disk shape. When in doubt, dump the actual file before claiming the
fix worked.
