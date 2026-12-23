// Best-effort cleanup / IO across state_dir.rs and friends: `let _ =
// remove_file(...)` etc. are intentional fire-and-forget (a stale file
// that fails to delete isn't an error the caller should react to).
#![allow(clippy::let_underscore_must_use)]

//! ccsight library: the byte seams plus the bounded dependency closure they
//! need. The TUI / MCP / aggregator / run loop stay in the binary (`main.rs`),
//! which re-exports these modules so `crate::` paths resolve in both crates.
//!
//! Not a stable API: the modules are `pub` only so the binary can reach them,
//! and `#[doc(hidden)]` keeps them out of the semver contract, so a field added
//! to a seam's type ships in a patch release.

#[doc(hidden)]
pub mod domain;
#[doc(hidden)]
pub mod parser;
#[doc(hidden)]
pub mod pins;

/// Light path / atomic-write helpers the config-loader seam needs. The heavy
/// infrastructure (live_sessions, cache, search_index, …) stays in the binary;
/// only these two self-contained leaves move here, re-exported by the binary's
/// `infrastructure` module so `crate::infrastructure::…` paths are unchanged.
#[doc(hidden)]
pub mod infrastructure {
    pub mod atomic;
    pub mod state_dir;

    pub use atomic::{atomic_write, atomic_write_with, set_aside_corrupt, with_file_lock};
    pub use state_dir::{
        cache_path, ensure_private_state_root, index_dir, migrate_legacy_state_dirs, pins_path,
        search_history_path,
    };
}
