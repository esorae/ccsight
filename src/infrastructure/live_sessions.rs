//! Live Claude Code session discovery.
//!
//! Reads `~/.claude/sessions/<pid>.json` — first-party metadata Claude Code
//! writes for every running session. Each file pins `pid → sessionId → cwd`
//! with no ambiguity, so detection is exact (no argv parsing, no temporal
//! heuristics).
//!
//! For "recently paused", scans `~/.claude/projects/**/*.jsonl` for files
//! whose mtime is within the last 24h and whose sessionId is *not* in the
//! active set.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use serde::Deserialize;

/// True when `t` falls on the same local-calendar date as `now`. Used by
/// the live-session sort tier and the row glyph (`◉` today vs `○` older).
/// Local timezone matches the user's mental model — "did I work on this
/// today?" means today in their wall clock, not UTC.
pub fn is_today(t: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    t.with_timezone(&chrono::Local).date_naive() == now.with_timezone(&chrono::Local).date_naive()
}

/// Per-process metadata as written by Claude Code into
/// `~/.claude/sessions/<pid>.json`. Field names match the JSON schema; some
/// are optional because older versions / non-interactive entrypoints may
/// omit them.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionMeta {
    pid: u32,
    session_id: String,
    cwd: PathBuf,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    waiting_for: Option<String>,
    /// Unix ms timestamp.
    #[serde(default)]
    started_at: Option<u64>,
    /// Unix ms timestamp; updated as the session continues.
    #[serde(default)]
    updated_at: Option<u64>,
}

/// A discoverable Claude Code session. Subagents never appear here: they
/// don't run as separate processes (so no `<pid>.json`), and `agent-*.jsonl`
/// artifacts are filtered out of the paused scan since they're not
/// user-resumable on their own.
#[derive(Debug, Clone)]
pub struct LiveSession {
    pub session_id: String,
    pub jsonl_path: Option<PathBuf>,
    pub cwd: PathBuf,
    /// Slug from Claude Code's `name` field — usually ai_title / custom_title
    /// or the `--resume <slug>` argument.
    pub name: Option<String>,
    pub status: Option<String>,
    /// What a `waiting` session is blocked on, such as a permission prompt.
    pub waiting_for: Option<String>,
    pub pid: u32,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub jsonl_mtime: Option<DateTime<Utc>>,
    /// True when the source was a `~/.claude/sessions/<pid>.json` file (and
    /// the PID is still alive). False when the session was reconstructed
    /// from a recent JSONL mtime alone (paused path).
    pub is_live: bool,
    /// Paused-only signal: this session_id appears in the persisted
    /// snapshot of sessions observed alive prior to this ccsight run.
    /// Powers the post-restart "I had this open before reboot" hint via
    /// a `⟳` glyph.
    pub was_recently_live: bool,
}

/// A running session's place in the Live list, first shown first: its glyph,
/// its sort order, the header counts and MCP's `status` all read this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LiveTier {
    Waiting,
    Busy,
    Today,
    Older,
}

/// What a running session's process says it is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveTurn<'a> {
    Busy,
    /// Blocked until the user answers, on what Claude Code names.
    Waiting(&'a str),
    Idle,
}

impl LiveSession {
    pub fn turn(&self) -> LiveTurn<'_> {
        match self.status.as_deref() {
            Some("busy") => LiveTurn::Busy,
            Some("waiting") => LiveTurn::Waiting(self.waiting_for.as_deref().unwrap_or("input")),
            _ => LiveTurn::Idle,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.turn() == LiveTurn::Busy
    }

    pub fn tier(&self, last: DateTime<Utc>, now: DateTime<Utc>) -> LiveTier {
        match self.turn() {
            LiveTurn::Waiting(_) => LiveTier::Waiting,
            LiveTurn::Busy => LiveTier::Busy,
            LiveTurn::Idle if is_today(last, now) => LiveTier::Today,
            LiveTurn::Idle => LiveTier::Older,
        }
    }
}

/// Slugify a path exactly like Claude Code names `~/.claude/projects/`
/// entries: every non-alphanumeric char becomes `-` (not just `/` — `.` and
/// `_` collapse too), so the mapping is NOT reversible. `claude -r` resolves
/// a session by slugifying the current cwd, which makes "slug(candidate) ==
/// storage dir name" the one correct test for a resume target.
pub fn official_project_slug(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn cwd_to_project_dir(cwd: &Path) -> String {
    official_project_slug(&cwd.to_string_lossy())
}

/// Real project paths Claude Code itself recorded as `projects` keys in
/// `~/.claude.json` — secondary resume witnesses for storage dirs whose
/// transcripts carry no usable cwd. Missing / unparsable file → empty.
pub fn claude_json_project_paths() -> Vec<String> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let path = PathBuf::from(home).join(".claude.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| {
            v.get("projects")
                .and_then(|p| p.as_object())
                .map(|o| o.keys().cloned().collect())
        })
        .unwrap_or_default()
}

fn claude_sessions_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude").join("sessions"))
}

fn unix_ms_to_utc(ms: u64) -> Option<DateTime<Utc>> {
    let secs = (ms / 1000) as i64;
    let nsec = ((ms % 1000) * 1_000_000) as u32;
    DateTime::<Utc>::from_timestamp(secs, nsec)
}

/// Cross-platform process-existence check. Uses `kill -0 <pid>` which is
/// POSIX-portable and doesn't require linking libc. ~1ms per check, fine
/// for the typical small (~15) live-session count.
fn is_process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether the process holding `meta.pid` is the one that wrote `meta`. A
/// file outlives a killed session, and the OS hands its pid to a new process,
/// which then started after the session did. Unknown start times pass.
fn is_same_process(meta: &SessionMeta, process_start_secs: Option<u64>) -> bool {
    const CLOCK_SLACK_SECS: u64 = 60;
    match (meta.started_at, process_start_secs) {
        (Some(session_ms), Some(process)) => process <= session_ms / 1000 + CLOCK_SLACK_SECS,
        _ => true,
    }
}

/// Start time (Unix seconds) of each of `pids` still running.
fn process_starts(pids: &[u32]) -> std::collections::HashMap<u32, u64> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let Ok(mut sys) = System::new() else {
        return std::collections::HashMap::new();
    };
    let pids: Vec<sysinfo::Pid> = pids.iter().map(|p| sysinfo::Pid::from_u32(*p)).collect();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&pids),
        false,
        ProcessRefreshKind::nothing(),
    );
    pids.iter()
        .filter_map(|p| Some((p.as_u32(), sys.process(*p)?.start_time())))
        .collect()
}

fn jsonl_path_for(cwd: &Path, session_id: &str) -> Option<PathBuf> {
    Some(locate_jsonl(
        &super::claude_projects_dir()?,
        cwd,
        session_id,
    ))
}

/// Where a live session's transcript is. Claude Code keeps writing under the
/// directory it was launched in, while the pid's cwd follows any later `cd`,
/// so the cwd's own slug, then each ancestor's, then any project holding the
/// id is tried. Nothing on disk yet (no line written) → the cwd's own slug.
fn locate_jsonl(projects: &Path, cwd: &Path, session_id: &str) -> PathBuf {
    let file = format!("{session_id}.jsonl");
    let at = |dir: &Path| projects.join(cwd_to_project_dir(dir)).join(&file);
    cwd.ancestors()
        .map(at)
        .find(|p| p.is_file())
        .or_else(|| {
            std::fs::read_dir(projects)
                .ok()?
                .flatten()
                .map(|e| e.path().join(&file))
                .find(|p| p.is_file())
        })
        .unwrap_or_else(|| at(cwd))
}

fn mtime_utc(path: &Path) -> Option<DateTime<Utc>> {
    let m = std::fs::metadata(path).ok()?;
    let modified = m.modified().ok()?;
    let duration = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    DateTime::<Utc>::from_timestamp(duration.as_secs() as i64, duration.subsec_nanos())
}

/// The session of the nearest `claude` above this process: a tool server it
/// launched learns which conversation is calling it.
pub fn calling_session_id() -> Option<String> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let dir = claude_sessions_dir()?;
    let mut sys = System::new().ok()?;
    let mut pid = sysinfo::get_current_pid().ok()?;
    // A launcher may sit between `claude` and this process; a few hops cover it.
    for _ in 0..8 {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            false,
            ProcessRefreshKind::nothing(),
        );
        pid = sys.process(pid)?.parent()?;
        let meta = std::fs::read_to_string(dir.join(format!("{}.json", pid.as_u32())))
            .ok()
            .and_then(|raw| serde_json::from_str::<SessionMeta>(&raw).ok());
        if let Some(meta) = meta
            && is_same_process(&meta, process_starts(&[meta.pid]).get(&meta.pid).copied())
        {
            return Some(meta.session_id);
        }
    }
    None
}

/// Enumerate live sessions from Claude Code's session metadata directory.
/// Returns sessions whose PID is verifiably alive (stale files are skipped).
pub fn discover_live() -> Vec<LiveSession> {
    let Some(dir) = claude_sessions_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let metas: Vec<SessionMeta> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|raw| serde_json::from_str(&raw).ok())
        .collect();
    let starts = process_starts(&metas.iter().map(|m| m.pid).collect::<Vec<_>>());
    let mut out = Vec::new();
    for meta in metas {
        if !is_process_alive(meta.pid) || !is_same_process(&meta, starts.get(&meta.pid).copied()) {
            continue;
        }
        // Defensive: Claude Code subagents share their parent's PID and so
        // shouldn't produce their own `<pid>.json`, but skip any future
        // entries that explicitly self-identify as agents.
        if meta
            .kind
            .as_deref()
            .is_some_and(|k| k.eq_ignore_ascii_case("agent"))
        {
            continue;
        }
        let jsonl_path = jsonl_path_for(&meta.cwd, &meta.session_id);
        let jsonl_mtime = jsonl_path.as_deref().and_then(mtime_utc);
        out.push(LiveSession {
            session_id: meta.session_id,
            jsonl_path,
            cwd: meta.cwd,
            name: meta.name,
            status: meta.status,
            waiting_for: meta.waiting_for,
            pid: meta.pid,
            started_at: meta.started_at.and_then(unix_ms_to_utc),
            updated_at: meta.updated_at.and_then(unix_ms_to_utc),
            jsonl_mtime,
            is_live: true,
            was_recently_live: false,
        });
    }
    let zero_ts = DateTime::<Utc>::UNIX_EPOCH;
    let now = chrono::Utc::now();
    out.sort_by_key(|s| {
        let ts = s
            .jsonl_mtime
            .or(s.updated_at)
            .or(s.started_at)
            .unwrap_or(zero_ts);
        (s.tier(ts, now), std::cmp::Reverse(ts))
    });
    out
}

/// Read the launch `cwd` from a session JSONL — recorded on message entries,
/// not the leading summary line, so it surfaces within the first few lines.
/// Returns the FIRST match; display-label use only. It is NOT a resume
/// target: the launch cwd can differ from the storage dir after a
/// relocation — resume goes through `AppState::resume_dir` instead.
pub fn read_cwd_from_jsonl(path: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader};
    const MAX_LINES: usize = 100;
    let file = std::fs::File::open(path).ok()?;
    for line in BufReader::new(file)
        .lines()
        .take(MAX_LINES)
        .map_while(Result::ok)
    {
        if !line.contains("\"cwd\"") {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
            && let Some(cwd) = v.get("cwd").and_then(|c| c.as_str())
            && !cwd.is_empty()
        {
            return Some(cwd.to_string());
        }
    }
    None
}

/// Scan `~/.claude/projects/**/*.jsonl` for sessions whose mtime is within
/// `window` of `now` and whose UUID is *not* in `active_ids`. The returned
/// sessions carry minimal metadata: cwd / name / status are unknown from a
/// JSONL alone (callers can enrich from `state.daily_groups`).
pub fn discover_recently_paused(
    active_ids: &std::collections::HashSet<String>,
    window: Duration,
    now: SystemTime,
) -> Vec<LiveSession> {
    let Some(projects) = super::claude_projects_dir() else {
        return Vec::new();
    };
    let cutoff = now - window;
    let Ok(project_entries) = std::fs::read_dir(&projects) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for project_dir in project_entries.flatten() {
        let project_path = project_dir.path();
        if !project_path.is_dir() {
            continue;
        }
        let Ok(jsonl_entries) = std::fs::read_dir(&project_path) else {
            continue;
        };
        for jsonl_entry in jsonl_entries.flatten() {
            let jsonl_path = jsonl_entry.path();
            if jsonl_path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = jsonl_path
                .file_stem()
                .and_then(|n| n.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            // Subagent JSONL artifacts (`agent-<uuid>.jsonl`) are byproducts
            // of a parent session and not user-resumable on their own —
            // listing them in "Recently paused" is noise.
            if stem.starts_with("agent-") {
                continue;
            }
            if active_ids.contains(&stem) {
                continue;
            }
            let Ok(modified) = std::fs::metadata(&jsonl_path).and_then(|m| m.modified()) else {
                continue;
            };
            if modified < cutoff {
                continue;
            }
            let jsonl_mtime = mtime_utc(&jsonl_path);
            // Label source: the JSONL's own `cwd`. When a file carries none,
            // show the raw storage-dir slug — the slug is not reversible
            // (`-` stands for `/`, `.` and `_` alike), so any reconstructed
            // path would be a guess dressed up as a real one.
            let cwd = read_cwd_from_jsonl(&jsonl_path).map_or_else(
                || {
                    let dir_name = project_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    PathBuf::from(dir_name)
                },
                PathBuf::from,
            );
            out.push(LiveSession {
                session_id: stem,
                jsonl_path: Some(jsonl_path),
                cwd,
                name: None,
                status: None,
                waiting_for: None,
                pid: 0,
                started_at: None,
                updated_at: None,
                jsonl_mtime,
                is_live: false,
                was_recently_live: false,
            });
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.jsonl_mtime.unwrap_or(DateTime::<Utc>::UNIX_EPOCH)));
    out
}

/// Mark paused entries that were alive in the prior run's final snapshot
/// (`prior_alive`, frozen at boot), then re-sort so restorable rows float
/// to the top. `prior_alive` is passed in because the snapshot reader and
/// the boot-freeze both live outside this module.
pub fn mark_was_recently_live(
    paused: &mut [LiveSession],
    prior_alive: &std::collections::HashMap<String, super::live_snapshots::LiveSnapshotEntry>,
) {
    for entry in paused.iter_mut() {
        if prior_alive.contains_key(&entry.session_id) {
            entry.was_recently_live = true;
        }
    }
    let zero_ts = DateTime::<Utc>::UNIX_EPOCH;
    // Tier 1: was_recently_live first so restorable hints stay at the top
    // regardless of JSONL mtime. Tier 2: mtime desc. Tier 3: session_id —
    // recovered rows arrive in nondeterministic HashMap order and share a
    // tier (often with tied/None mtime), so without this tiebreaker they
    // shuffle between frames (render-stable sort, lint #30).
    paused.sort_by(|a, b| {
        u8::from(!a.was_recently_live)
            .cmp(&u8::from(!b.was_recently_live))
            .then_with(|| {
                b.jsonl_mtime
                    .unwrap_or(zero_ts)
                    .cmp(&a.jsonl_mtime.unwrap_or(zero_ts))
            })
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // The transcript stays under the launch dir's slug while the pid's cwd
    // follows a `cd`: an ancestor's slug, then any project holding the id,
    // and the cwd's own slug only when nothing is on disk yet.
    // A killed session leaves its file behind; the process later given its pid
    // started after that session did.
    #[test]
    fn a_reused_pid_is_not_the_session_that_had_it() {
        let meta: SessionMeta = serde_json::from_str(
            r#"{"pid": 1, "sessionId": "s", "cwd": "/", "startedAt": 1000000000}"#,
        )
        .unwrap();
        let session_secs = 1_000_000;
        assert!(is_same_process(&meta, Some(session_secs - 7)));
        assert!(!is_same_process(&meta, Some(session_secs + 3600)));
        assert!(is_same_process(&meta, None));
        let me = std::process::id();
        let started = process_starts(&[me])[&me];
        let now = Utc::now().timestamp() as u64;
        assert!(started <= now && now - started < 86_400, "Unix seconds");
    }

    #[test]
    fn a_live_transcript_is_found_after_its_session_changed_directory() {
        let projects = std::env::temp_dir().join(format!("ccsight-locate-{}", std::process::id()));
        let launch = projects.join(cwd_to_project_dir(Path::new("/w/proj")));
        let elsewhere = projects.join("-other-place");
        std::fs::create_dir_all(&launch).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(launch.join("a1.jsonl"), "{}\n").unwrap();
        std::fs::write(elsewhere.join("b2.jsonl"), "{}\n").unwrap();

        let into_subdir = locate_jsonl(&projects, Path::new("/w/proj/app/src"), "a1");
        let unrelated = locate_jsonl(&projects, Path::new("/somewhere/else"), "b2");
        let not_yet = locate_jsonl(&projects, Path::new("/w/proj/app"), "c3");
        std::fs::remove_dir_all(&projects).ok();

        assert_eq!(into_subdir, launch.join("a1.jsonl"));
        assert_eq!(unrelated, elsewhere.join("b2.jsonl"));
        assert_eq!(
            not_yet,
            projects
                .join(cwd_to_project_dir(Path::new("/w/proj/app")))
                .join("c3.jsonl")
        );
    }
    use std::path::PathBuf;

    #[test]
    fn official_slug_collapses_every_non_alphanumeric_char() {
        // Not just `/`: `.`, `_` and `-` all become `-`, matching how Claude
        // Code names `~/.claude/projects/` dirs — which is why the slug can
        // never be reversed back into a path.
        assert_eq!(
            official_project_slug("/home/me/dev/foo.bar_baz-qux"),
            "-home-me-dev-foo-bar-baz-qux"
        );
        assert_eq!(official_project_slug("/a/.claude/x"), "-a--claude-x");
    }

    #[test]
    fn read_cwd_from_jsonl_returns_authoritative_path_with_literal_dash() {
        // The real cwd has a literal `-` (multi-word-dir). Reading it
        // from the JSONL `cwd` field must return it verbatim — the lossy
        // slug reversal would have collapsed it to `multi/word/dir`.
        let tmpdir = std::env::temp_dir().join(format!("ccsight_cwd_{}", std::process::id()));
        std::fs::create_dir_all(&tmpdir).unwrap();
        let jp = tmpdir.join("session.jsonl");
        // Line 1: summary with no cwd (mirrors Claude Code's first line).
        // Line 2: a message entry carrying the authoritative cwd.
        std::fs::write(
            &jp,
            "{\"type\":\"summary\",\"summary\":\"x\"}\n\
             {\"type\":\"user\",\"cwd\":\"/Users/me/dev/multi-word-dir\"}\n",
        )
        .unwrap();
        assert_eq!(
            read_cwd_from_jsonl(&jp).as_deref(),
            Some("/Users/me/dev/multi-word-dir")
        );
        let _ = std::fs::remove_dir_all(&tmpdir);
    }

    #[test]
    fn read_cwd_from_jsonl_none_when_absent() {
        let tmpdir = std::env::temp_dir().join(format!("ccsight_cwd_none_{}", std::process::id()));
        std::fs::create_dir_all(&tmpdir).unwrap();
        let jp = tmpdir.join("nocwd.jsonl");
        std::fs::write(&jp, "{\"type\":\"summary\"}\n{\"type\":\"user\"}\n").unwrap();
        assert!(read_cwd_from_jsonl(&jp).is_none());
        let _ = std::fs::remove_dir_all(&tmpdir);
    }

    fn paused(id: &str, mtime_offset_secs: i64, snapshot_match: bool) -> LiveSession {
        LiveSession {
            session_id: id.to_string(),
            jsonl_path: Some(PathBuf::from(format!("/tmp/{id}.jsonl"))),
            cwd: PathBuf::from("/tmp"),
            name: None,
            status: None,
            waiting_for: None,
            pid: 0,
            started_at: None,
            updated_at: None,
            jsonl_mtime: Some(Utc::now() - chrono::Duration::seconds(mtime_offset_secs)),
            is_live: false,
            was_recently_live: snapshot_match,
        }
    }

    #[test]
    fn mark_sorts_restorable_rows_above_non_restorable_regardless_of_mtime() {
        // Two paused rows with `was_recently_live` pre-set to simulate the
        // outcome of the daily-snapshot lookup. The sort tier must put
        // restorable first even when the non-restorable row has fresher
        // mtime.
        let mut paused_list = vec![
            paused("fresh_non_restorable", 10, false),
            paused("old_restorable", 1000, true),
        ];
        // Empty prior_alive — the rows already carry `was_recently_live`,
        // so we only verify the sort tier honors the pre-set flag.
        let prior_alive = std::collections::HashMap::new();
        mark_was_recently_live(&mut paused_list, &prior_alive);
        assert_eq!(paused_list[0].session_id, "old_restorable");
        assert!(paused_list[0].was_recently_live);
        assert_eq!(paused_list[1].session_id, "fresh_non_restorable");
    }

    #[test]
    fn mark_flags_only_sessions_in_prior_alive() {
        use super::super::live_snapshots::LiveSnapshotEntry;
        // Two paused rows; only "in_prior" is in the frozen prior-alive set.
        // It must get the ⟳ flag (and float to top); the other must not.
        let mut paused_list = vec![
            paused("recent_other", 10, false),
            paused("in_prior", 999, false),
        ];
        let mut prior = std::collections::HashMap::new();
        prior.insert(
            "in_prior".to_string(),
            LiveSnapshotEntry {
                session_id: "in_prior".to_string(),
                cwd: PathBuf::from("/tmp"),
                jsonl_path: Some(PathBuf::from("/tmp/in_prior.jsonl")),
                name: None,
            },
        );
        mark_was_recently_live(&mut paused_list, &prior);
        assert_eq!(paused_list[0].session_id, "in_prior");
        assert!(paused_list[0].was_recently_live);
        assert!(
            !paused_list[1].was_recently_live,
            "session absent from prior_alive must not be ⟳"
        );
    }

    #[test]
    fn is_today_uses_local_calendar_date() {
        use chrono::{Local, TimeZone};
        let now = Local
            .with_ymd_and_hms(2026, 5, 22, 14, 0, 0)
            .unwrap()
            .with_timezone(&Utc);
        let same_morning = Local
            .with_ymd_and_hms(2026, 5, 22, 0, 30, 0)
            .unwrap()
            .with_timezone(&Utc);
        let yesterday_late = Local
            .with_ymd_and_hms(2026, 5, 21, 23, 59, 0)
            .unwrap()
            .with_timezone(&Utc);
        assert!(super::is_today(same_morning, now));
        assert!(!super::is_today(yesterday_late, now));
    }
}
