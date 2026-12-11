---
paths:
    - src/lib.rs
    - Cargo.toml
    - src/infrastructure/atomic.rs
    - src/infrastructure/state_dir.rs
---

# Library / binary split

`src/lib.rs` (crate `ccsight`) holds the byte seams plus their bounded
dependency closure — `parser`, `pins`, and the leaf
`infrastructure::{atomic, state_dir}` / `domain` they need. The TUI, MCP,
aggregator, and run loops stay in the binary. **Nothing outside the binary
consumes the lib**: its modules are `#[doc(hidden)]`, outside the semver
contract, so changing a seam's types needs no major release (cargo-semver-checks
reports doc-hidden items as non-public).
**Invariant while it stands:** the binary re-exports the lib modules so
`crate::…` paths resolve identically in both crates — moving a module into the
lib means adding the matching `pub(crate) use ccsight::…` re-export (and
lib-side `pub` for anything the binary calls). The seams are `pub fn(&[u8])`:
`parser::JsonlParser::parse_entries`,
`pins::Pins::from_bytes`. `session_state.rs` (binary) holds the pure
session-state detection (JSONL tail read + classification) shared by the MCP
`live_sessions` tool and `--wait`; the one-shot `--wait` loop lives in
`wait_run.rs`.
