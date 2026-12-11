---
paths:
    - src/parser.rs
    - src/pins.rs
    - src/domain.rs
---

# Byte-seam hardening (two drivers)

`parse_entries` and `Pins::from_bytes` take bytes straight off disk — a JSONL
read while Claude Code is mid-write, a hand-edited `pins.json`. Both are
guarded two ways, next to the seam:

- **Property tests** (`proptest!`) carry the invariants a non-panic oracle
  can't express — "a read failure yields `None`, never an empty pin set";
  "an accepted entry re-parses". They run on the per-commit gate, where a
  seam regression has to surface; `release-verify.yml` re-runs the suite with
  a large `PROPTEST_CASES` for depth. Reach for `#[ignore]` only when a test
  is genuinely slow or needs an environment CI lacks — measure before
  assuming, and say which it is in the attribute's reason string.
- **Seam regression tests** (`SEAM_INPUTS` in each seam's `mod tests`): a
  fixed table of adversarial blobs, each row carrying its expected outcome —
  a table asserting only "did not panic" passes for a seam that silently
  drops everything. Pick blobs from the shapes that seam's own input takes.
  Inline `&[u8]` literals rather than files on disk so a review diff shows
  the bytes; a corpus directory would render as "Binary files differ".

Reading a new value out of a foreign payload on `LogEntry` (`toolUseResult`
and friends) is a seam change: those fields carry third-party JSON of unknown
shape and depth. `#[serde(untagged)]` and `serde_json::Value` both buffer the
value through a depth-limited path, so a nested payload fails the WHOLE entry
and takes its tokens with it — write a `deserialize_map` visitor that
`IgnoredAny`s everything it does not need.

Adding a seam invariant = add it to the proptest AND the `SEAM_INPUTS` table.
Coverage-guided fuzzing (cargo-fuzz) is deliberately absent: a seam's input
arrives on the same machine, from Claude Code or the user's own editor —
never over a network, never from a third party — so the exploration it buys
is narrow next to its cost, and a promoted crash carries whatever bytes
reproduced it (real paths included) inside a file `git diff` renders as
"Binary files differ". Transcripts do embed third-party payloads (fetched
pages, MCP responses), so treat their *content* as untrusted even though
their *provenance* is local.
