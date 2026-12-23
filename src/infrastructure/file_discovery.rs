use std::path::PathBuf;

use anyhow::Result;
use glob::glob;
use serde::Deserialize;

pub struct FileDiscovery;

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ClaudeSettings {
    #[serde(default)]
    cleanup_period_days: Option<u32>,
}

pub struct RetentionWarning {
    pub days: u32,
    pub is_default: bool,
}

pub fn check_cleanup_period() -> Option<RetentionWarning> {
    let home = home::home_dir()?;
    let settings_path = home.join(".claude/settings.json");

    if !settings_path.exists() {
        return Some(RetentionWarning {
            days: 30,
            is_default: true,
        });
    }

    let content = std::fs::read_to_string(&settings_path).ok()?;
    let settings: ClaudeSettings = serde_json::from_str(&content).unwrap_or_default();

    match settings.cleanup_period_days {
        Some(days) if days <= 30 => Some(RetentionWarning {
            days,
            is_default: false,
        }),
        None => Some(RetentionWarning {
            days: 30,
            is_default: true,
        }),
        _ => None,
    }
}

/// Where Claude Code keeps its transcripts, one directory per project.
pub fn claude_projects_dir() -> Option<PathBuf> {
    home::home_dir().map(|h| h.join(".claude").join("projects"))
}

impl FileDiscovery {
    pub fn find_jsonl_files_with_limit(limit: usize) -> Result<Vec<PathBuf>> {
        let claude_projects = claude_projects_dir()
            .ok_or_else(|| anyhow::anyhow!("Could not find home directory"))?;

        // `**/*.jsonl` (globstar) reaches sessions nested under per-project
        // subdirs — Claude Code stores subagent transcripts at
        // `~/.claude/projects/<project>/<session>/subagents/agent-*.jsonl`.
        // A single-level `*/*.jsonl` pattern silently skips them, which
        // can materially undercount tokens / cost for heavy subagent users.
        let mut files: Vec<PathBuf> = if claude_projects.exists() {
            let pattern = claude_projects.join("**/*.jsonl");
            let pattern_str = pattern.to_string_lossy();
            glob(&pattern_str)?
                .filter_map(std::result::Result::ok)
                .collect()
        } else {
            Vec::new()
        };

        // Cowork session logs (Claude Desktop sandbox) live outside `~/.claude/`
        // and use the same JSONL line shape with a few field renames the
        // parser handles. Empty on platforms without the dir. Discovery is
        // silent here — printing to stderr corrupts the TUI; future format
        // breakage surfaces via per-file parse warnings instead.
        files.extend(super::cowork_source::find_cowork_audit_files());

        // One stat per file: a transcript written mid-sort would otherwise
        // compare differently each time, which `sort_by` may panic on.
        files.sort_by_cached_key(|f| {
            std::cmp::Reverse(f.metadata().and_then(|m| m.modified()).ok())
        });

        if limit > 0 && files.len() > limit {
            files.truncate(limit);
        }

        Ok(files)
    }
}

/// Folds every file's (mtime, size) into one value: an append, a new file or a
/// deleted one changes it, so an equal value means nothing to load again.
pub fn files_signature(files: &[PathBuf]) -> u64 {
    files.iter().fold(files.len() as u64, |sig, f| {
        let (mtime, size) = file_stamp(f);
        sig.wrapping_mul(31)
            .wrapping_add(mtime)
            .wrapping_mul(31)
            .wrapping_add(size)
    })
}

/// A file's `(mtime secs, size)`, the version of it a cache entry covers.
pub fn file_stamp(path: &std::path::Path) -> (u64, u64) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (0, 0);
    };
    let secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    (secs, meta.len())
}

/// Transcript bytes parsed at once. Budgeted in bytes, not files: sizes span
/// four orders of magnitude, so a file-count batch would still hold most of
/// the corpus whenever the large transcripts land in one.
pub const PARSE_BUDGET_BYTES: u64 = 256 * 1024 * 1024;

/// Splits `items` into runs whose files sum to at most `budget` bytes; a file
/// over it alone is a run of its own. One that cannot be read counts as zero:
/// the budget guards memory, and that is no reason to change batching.
pub fn byte_budget_chunks<T>(
    items: &[T],
    budget: u64,
    path: impl Fn(&T) -> &std::path::Path,
) -> Vec<&[T]> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut acc = 0u64;
    for (i, item) in items.iter().enumerate() {
        let size = file_stamp(path(item)).1;
        if i > start && acc.saturating_add(size) > budget {
            out.push(&items[start..i]);
            start = i;
            acc = 0;
        }
        acc = acc.saturating_add(size);
    }
    if start < items.len() {
        out.push(&items[start..]);
    }
    out
}

/// Local stub for home directory lookup — avoids pulling in the `dirs` crate.
mod home {
    use std::path::PathBuf;

    pub fn home_dir() -> Option<PathBuf> {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}
