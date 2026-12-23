//! A text-only mirror of the transcripts: one JSON line per message, one file
//! per transcript at the same relative path. Raw transcript lines carry tool
//! payloads and whole file bodies, so a shell search (`rg`, `jq`, `duckdb`)
//! over them mostly hits output nobody said; the mirror keeps what was said.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use chrono::{DateTime, Local};
use rayon::prelude::*;
use serde::Serialize;

use crate::aggregator::stats::is_human_prompt;
use crate::aggregator::{DailyGroup, SessionInfo};
use crate::domain::{ContentBlock, EntryType, LogEntry, MessageContent};
use crate::infrastructure::{PARSE_BUDGET_BYTES, byte_budget_chunks};
use crate::parser::JsonlParser;

#[derive(Serialize)]
struct Row<'a> {
    session_id: Option<&'a str>,
    /// The subagent that wrote the line, or the ccsight task (`title`,
    /// `summary`) that ran it; `None` in the user's own conversation.
    agent: Option<&'a str>,
    project: &'a str,
    ts: Option<DateTime<Local>>,
    role: &'static str,
    model: Option<&'a str>,
    tools: Vec<&'a str>,
    text: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub written: usize,
    pub removed: usize,
}

/// One transcript and what the aggregator decided about it, so the mirror
/// names the same agent and project every other surface does.
pub struct Transcript {
    pub path: PathBuf,
    pub agent: Option<String>,
    pub project: String,
}

impl Transcript {
    fn of(session: &SessionInfo) -> Self {
        let stem = session.file_path.file_stem().and_then(|s| s.to_str());
        let agent = stem
            .and_then(|s| s.strip_prefix("agent-"))
            .filter(|_| session.is_subagent)
            .map(str::to_string)
            .or_else(|| session.ccsight_generated().map(str::to_string));
        Self {
            path: session.file_path.clone(),
            agent,
            project: session.project_name.clone(),
        }
    }
}

/// Where transcripts live: Claude Code's projects mirror at the mirror root,
/// Cowork's sessions under [`COWORK_DIR`].
pub struct Sources {
    pub projects: PathBuf,
    pub cowork: Option<PathBuf>,
}

const COWORK_DIR: &str = "cowork";

impl Sources {
    fn mirror_of(&self, src: &Path, out_root: &Path) -> Option<PathBuf> {
        if let Ok(rel) = src.strip_prefix(&self.projects) {
            return Some(out_root.join(rel));
        }
        let rel = src.strip_prefix(self.cowork.as_ref()?).ok()?;
        Some(out_root.join(COWORK_DIR).join(rel))
    }
}

/// Mirror every transcript of `groups` into `~/.ccsight/messages/`; a call
/// while another runs in this process returns at once.
pub fn sync_default(groups: &[DailyGroup]) -> SyncStats {
    // Tests call `sync` on their own roots; this one writes the real state dir.
    if cfg!(test) {
        return SyncStats::default();
    }
    exclusive(&SYNCING, || sync_projects_and_cowork(groups))
}

static SYNCING: AtomicBool = AtomicBool::new(false);

/// Runs `job` unless one holding `flag` is still running: two syncs would
/// parse and write the same mirrors twice.
fn exclusive(flag: &AtomicBool, job: impl FnOnce() -> SyncStats) -> SyncStats {
    if flag.swap(true, Ordering::AcqRel) {
        return SyncStats::default();
    }
    struct Reset<'a>(&'a AtomicBool);
    impl Drop for Reset<'_> {
        // Runs on unwind too, so a panicking sync cannot block later ones.
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let _reset = Reset(flag);
    job()
}

fn sync_projects_and_cowork(groups: &[DailyGroup]) -> SyncStats {
    let (Some(projects), Ok(out)) = (
        crate::infrastructure::claude_projects_dir(),
        crate::infrastructure::state_dir::messages_dir(),
    ) else {
        return SyncStats::default();
    };
    let mut by_path = std::collections::BTreeMap::new();
    for session in groups.iter().flat_map(|g| &g.sessions) {
        by_path
            .entry(session.file_path.as_path())
            .or_insert_with(|| Transcript::of(session));
    }
    let transcripts: Vec<Transcript> = by_path.into_values().collect();
    let sources = Sources {
        projects,
        cowork: crate::infrastructure::cowork_source::cowork_root(),
    };
    sync(&transcripts, &sources, &out)
}

/// Bump when a row's shape or meaning changes: every mirror is rewritten.
const FORMAT: u32 = 6;
/// Marker in the mirror root naming the format its files are in.
const FORMAT_FILE: &str = "FORMAT";

/// Rewrite each mirror whose transcript changed, then drop the mirrors whose
/// transcript is gone. A mirror carries its transcript's mtime, so an equal
/// mtime means up to date even when the transcript grew during the write.
pub fn sync(transcripts: &[Transcript], sources: &Sources, out_root: &Path) -> SyncStats {
    let mut stats = SyncStats::default();
    let marker = out_root.join(FORMAT_FILE);
    let on_disk = fs::read_to_string(&marker)
        .ok()
        .and_then(|f| f.trim().parse::<u32>().ok());
    // A newer ccsight keeps these files; writing the older format back would
    // have the two rewrite every mirror in turn.
    if on_disk.is_some_and(|f| f > FORMAT) {
        return stats;
    }
    let current = on_disk == Some(FORMAT);
    let stale: Vec<(&Transcript, PathBuf, SystemTime)> = transcripts
        .iter()
        .filter_map(|t| {
            let out = sources.mirror_of(&t.path, out_root)?;
            let src_mtime = mtime(&t.path)?;
            let up_to_date = current && mtime(&out) == Some(src_mtime);
            (!up_to_date).then_some((t, out, src_mtime))
        })
        .collect();
    for chunk in byte_budget_chunks(&stale, PARSE_BUDGET_BYTES, |(t, ..)| &t.path) {
        stats.written += chunk
            .par_iter()
            .filter(|(t, out, src_mtime)| write_mirror(t, out, *src_mtime).is_ok())
            .count();
    }
    let Ok(top) = fs::read_dir(out_root) else {
        return stats;
    };
    for entry in top.flatten() {
        let path = entry.path();
        let (mirrors, source) = if entry.file_name() == COWORK_DIR {
            (path.clone(), sources.cowork.as_deref())
        } else {
            (out_root.to_path_buf(), Some(sources.projects.as_path()))
        };
        if path.is_dir() {
            stats.removed += prune(&path, &mirrors, source);
            let _ = fs::remove_dir(&path);
        }
    }
    crate::infrastructure::state_dir::sweep_stale_tmps(out_root);
    if !current && out_root.is_dir() {
        let _ = crate::infrastructure::atomic_write_with(&marker, |w| write!(w, "{FORMAT}"));
    }
    stats
}

fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn write_mirror(t: &Transcript, out: &Path, src_mtime: SystemTime) -> io::Result<()> {
    let entries = JsonlParser::parse_file(&t.path).map_err(io::Error::other)?;
    crate::infrastructure::atomic_write_with(out, |w| {
        for row in rows(&entries, t) {
            serde_json::to_writer(&mut *w, &row)?;
            w.write_all(b"\n")?;
        }
        Ok(())
    })?;
    fs::File::options()
        .write(true)
        .open(out)?
        .set_modified(src_mtime)
}

/// A `user` row is a typed prompt, by the rule the prompt counts use; the
/// tool results, wrappers and recaps that also ride `role: user` are left out.
fn rows<'a>(entries: &'a [LogEntry], t: &'a Transcript) -> impl Iterator<Item = Row<'a>> {
    entries.iter().filter_map(move |e| {
        let role = match e.entry_type {
            EntryType::User if is_human_prompt(e) => "user",
            EntryType::Assistant => "assistant",
            _ => return None,
        };
        let message = e.message.as_ref()?;
        let (text, tools) = said(&message.content);
        let model = message.model.as_deref().filter(|_| role == "assistant");
        if text.is_empty() && tools.is_empty() && model.is_none() {
            return None;
        }
        Some(Row {
            session_id: e.session_id.as_deref(),
            agent: t.agent.as_deref(),
            project: &t.project,
            ts: e.timestamp.map(|t| t.with_timezone(&Local)),
            role,
            model,
            tools,
            text,
        })
    })
}

/// The message's own words and the tools it called — not thinking, not tool
/// input or output.
fn said(content: &MessageContent) -> (String, Vec<&str>) {
    match content {
        MessageContent::Empty => (String::new(), Vec::new()),
        MessageContent::Text(s) => (s.trim().to_string(), Vec::new()),
        MessageContent::Blocks(blocks) => {
            let mut text: Vec<&str> = Vec::new();
            let mut tools = Vec::new();
            for b in blocks {
                match b {
                    ContentBlock::Text { text: t } if !t.trim().is_empty() => text.push(t.trim()),
                    ContentBlock::ToolUse { name, .. } => tools.push(name.as_str()),
                    _ => {}
                }
            }
            (text.join("\n"), tools)
        }
    }
}

/// Remove mirrors under `dir` (mirroring `source` from `mirrors`) whose
/// transcript is gone, stranded write tmps, and the directories that leaves
/// empty. No `source` means every mirror there is stale. Returns how many
/// mirrors went.
fn prune(dir: &Path, mirrors: &Path, source: Option<&Path>) -> usize {
    let Ok(read) = fs::read_dir(dir) else {
        return 0;
    };
    crate::infrastructure::state_dir::sweep_stale_tmps(dir);
    let mut removed = 0;
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            removed += prune(&path, mirrors, source);
            let _ = fs::remove_dir(&path);
        } else if path.extension().is_some_and(|x| x == "jsonl")
            && let Ok(rel) = path.strip_prefix(mirrors)
            && !source.is_some_and(|s| s.join(rel).exists())
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A per-test directory under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("ccsight-msgexport-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn line(json: &str) -> String {
        format!("{json}\n")
    }

    fn transcript() -> String {
        [
            r#"{"type":"user","sessionId":"s1","cwd":"/home/u/proj","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":"find the bug"}}"#,
            r#"{"type":"user","sessionId":"s1","isMeta":true,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"injected note"}}"#,
            r#"{"type":"assistant","sessionId":"s1","cwd":"/home/u/proj","timestamp":"2026-01-01T00:00:02Z","message":{"role":"assistant","model":"claude-opus-5-5","content":[{"type":"thinking","thinking":"hidden","signature":"x"},{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/a"}}]}}"#,
            r#"{"type":"user","sessionId":"s1","timestamp":"2026-01-01T00:00:03Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"file body"}]}}"#,
            r#"{"type":"user","sessionId":"s1","isCompactSummary":true,"timestamp":"2026-01-01T00:00:03Z","message":{"role":"user","content":"recap of earlier work"}}"#,
            r#"{"type":"assistant","sessionId":"s1","cwd":"/home/u/proj","timestamp":"2026-01-01T00:00:04Z","message":{"role":"assistant","model":"claude-opus-5-5","content":[{"type":"text","text":"Fixed it."}]}}"#,
            r#"{"type":"system","sessionId":"s1","timestamp":"2026-01-01T00:00:05Z"}"#,
        ]
        .iter()
        .map(|l| line(l))
        .collect()
    }

    fn read_rows(path: &Path) -> Vec<serde_json::Value> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn only_projects(root: &Path) -> Sources {
        Sources {
            projects: root.to_path_buf(),
            cowork: None,
        }
    }

    fn main_of(path: &Path) -> Transcript {
        Transcript {
            path: path.to_path_buf(),
            agent: None,
            project: "proj".to_string(),
        }
    }

    /// `proj/s1.jsonl` under `src`, written with [`transcript`].
    fn one_main(tmp: &Scratch) -> (PathBuf, PathBuf, PathBuf) {
        let (src_root, out_root) = (tmp.path().join("src"), tmp.path().join("out"));
        let main = src_root.join("proj/s1.jsonl");
        fs::create_dir_all(main.parent().unwrap()).unwrap();
        fs::write(&main, transcript()).unwrap();
        (src_root, out_root, main)
    }

    // A user row is a prompt by the rule the prompt counts use: tool
    // results, injected notes and compaction recaps do not show up as one.
    #[test]
    fn a_mirror_keeps_what_was_said_and_drops_tool_payloads() {
        let tmp = Scratch::new("said");
        let (src_root, out_root, main) = one_main(&tmp);
        let sub = src_root.join("proj/s1/subagents/agent-a1.jsonl");
        fs::create_dir_all(sub.parent().unwrap()).unwrap();
        fs::write(&sub, transcript()).unwrap();
        let sub_t = Transcript {
            agent: Some("a1".to_string()),
            ..main_of(&sub)
        };

        let stats = sync(
            &[main_of(&main), sub_t],
            &only_projects(&src_root),
            &out_root,
        );
        assert_eq!(
            stats,
            SyncStats {
                written: 2,
                removed: 0
            }
        );

        let rows = read_rows(&out_root.join("proj/s1.jsonl"));
        let said: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r["role"].as_str().unwrap(), r["text"].as_str().unwrap()))
            .collect();
        assert_eq!(
            said,
            [
                ("user", "find the bug"),
                ("assistant", ""),
                ("assistant", "Fixed it.")
            ]
        );
        assert_eq!(rows[1]["tools"], serde_json::json!(["Read"]));
        assert_eq!(rows[1]["model"], "claude-opus-5-5");
        assert_eq!(rows[0]["agent"], serde_json::Value::Null);
        assert_eq!(rows[0]["session_id"], "s1");
        let sub_rows = read_rows(&out_root.join("proj/s1/subagents/agent-a1.jsonl"));
        assert_eq!(sub_rows[0]["agent"], "a1");
    }

    // The project is the aggregator's, not each line's cwd: a `cd` mid-session
    // would otherwise split one session over two projects.
    #[test]
    fn a_row_names_the_project_the_aggregator_gave_its_session() {
        let tmp = Scratch::new("project");
        let (src_root, out_root, main) = one_main(&tmp);
        let t = Transcript {
            project: "folded-name".to_string(),
            ..main_of(&main)
        };
        sync(&[t], &only_projects(&src_root), &out_root);
        let rows = read_rows(&out_root.join("proj/s1.jsonl"));
        assert!(
            rows.iter().all(|r| r["project"] == "folded-name"),
            "{rows:?}"
        );
    }

    // Agent and project come from the session the aggregator built.
    #[test]
    fn a_transcript_takes_its_agent_and_project_from_its_session() {
        let base = crate::test_helpers::helpers::make_session_with_tokens("p", 1, 1, "m");
        let mut sub = base.clone();
        sub.file_path = PathBuf::from("/p/s/subagents/workflows/wf_1/agent-b2.jsonl");
        sub.is_subagent = true;
        let t = Transcript::of(&sub);
        assert_eq!((t.agent.as_deref(), t.project.as_str()), (Some("b2"), "p"));

        let mut generated = base.clone();
        generated.file_path = PathBuf::from("/p/s2.jsonl");
        generated.is_subagent = true;
        let (opening, label) = crate::aggregator::GENERATED_PROMPTS[0];
        generated.first_user_message = Some(opening.to_string());
        assert_eq!(Transcript::of(&generated).agent.as_deref(), Some(label));

        let mut own = base;
        own.file_path = PathBuf::from("/p/agent-notes.jsonl");
        assert_eq!(
            Transcript::of(&own).agent,
            None,
            "a name alone is not a subagent"
        );
    }

    #[test]
    fn a_mirror_follows_its_transcript_and_goes_with_it() {
        let tmp = Scratch::new("follows");
        let (src_root, out_root, main) = one_main(&tmp);
        let sources = only_projects(&src_root);
        let files = [main_of(&main)];

        assert_eq!(sync(&files, &sources, &out_root).written, 1);
        assert_eq!(
            sync(&files, &sources, &out_root).written,
            0,
            "unchanged is skipped"
        );

        let later = mtime(&main).unwrap() + std::time::Duration::from_secs(5);
        let mut more = transcript();
        more.push_str(&line(
            r#"{"type":"user","sessionId":"s1","timestamp":"2026-01-01T00:01:00Z","message":{"role":"user","content":"one more"}}"#,
        ));
        fs::write(&main, more).unwrap();
        fs::File::options()
            .write(true)
            .open(&main)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(sync(&files, &sources, &out_root).written, 1);
        assert_eq!(read_rows(&out_root.join("proj/s1.jsonl")).len(), 4);

        fs::remove_file(&main).unwrap();
        assert_eq!(sync(&[], &sources, &out_root).removed, 1);
        assert!(
            !out_root.join("proj").exists(),
            "the emptied directory goes too"
        );
    }

    // Cowork sessions live outside the projects root; their mirrors sit under
    // `cowork/` and go once the session does, or once Cowork itself is gone.
    #[test]
    fn a_cowork_session_is_mirrored_under_its_own_directory() {
        let tmp = Scratch::new("cowork");
        let (src_root, out_root) = (tmp.path().join("src"), tmp.path().join("out"));
        let cowork = tmp.path().join("cowork-src");
        let audit = cowork.join("a/local_1/audit.jsonl");
        fs::create_dir_all(audit.parent().unwrap()).unwrap();
        fs::write(&audit, transcript()).unwrap();
        let sources = Sources {
            projects: src_root,
            cowork: Some(cowork),
        };
        assert_eq!(sync(&[main_of(&audit)], &sources, &out_root).written, 1);
        let mirror = out_root.join("cowork/a/local_1/audit.jsonl");
        assert_eq!(read_rows(&mirror)[0]["text"], "find the bug");

        assert_eq!(sync(&[], &sources, &out_root).removed, 0, "still there");
        let gone = Sources {
            cowork: None,
            ..sources
        };
        assert_eq!(sync(&[], &gone, &out_root).removed, 1);
        assert!(!out_root.join("cowork").exists());
    }

    // One sync at a time, and a panicking one frees the next.
    #[test]
    fn a_sync_running_holds_off_the_next_and_frees_it_on_unwind() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let mut ran = false;
        exclusive(&FLAG, || {
            assert_eq!(exclusive(&FLAG, || unreachable!()), SyncStats::default());
            ran = true;
            SyncStats::default()
        });
        assert!(ran);
        let panicked = std::panic::catch_unwind(|| exclusive(&FLAG, || panic!("sync failed")));
        assert!(panicked.is_err());
        let mut again = false;
        exclusive(&FLAG, || {
            again = true;
            SyncStats::default()
        });
        assert!(again, "the flag was freed on unwind");
    }

    // A process killed mid-write strands its tmp; the next sync clears it.
    #[test]
    fn a_stranded_write_tmp_is_swept() {
        let tmp = Scratch::new("tmps");
        let (src_root, out_root, main) = one_main(&tmp);
        let sources = only_projects(&src_root);
        sync(&[main_of(&main)], &sources, &out_root);
        let stranded = out_root.join("proj/s1.json.tmp.1");
        fs::write(&stranded, "half").unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(7200);
        fs::File::options()
            .write(true)
            .open(&stranded)
            .unwrap()
            .set_modified(old)
            .unwrap();
        sync(&[main_of(&main)], &sources, &out_root);
        assert!(!stranded.exists());
    }

    #[test]
    fn a_transcript_outside_the_source_root_is_not_mirrored() {
        let tmp = Scratch::new("outside");
        let elsewhere = tmp.path().join("elsewhere.jsonl");
        fs::write(&elsewhere, transcript()).unwrap();
        let out_root = tmp.path().join("out");
        let stats = sync(
            &[main_of(&elsewhere)],
            &only_projects(&tmp.path().join("src")),
            &out_root,
        );
        assert_eq!(stats, SyncStats::default());
        assert!(!out_root.exists());
    }

    // `ts` carries the local offset: MCP answers in local days, and a UTC
    // stamp would put late-evening messages on the next day for `jq`/`duckdb`.
    #[test]
    fn a_row_time_carries_the_local_offset() {
        let tmp = Scratch::new("localts");
        let (src_root, out_root, main) = one_main(&tmp);
        sync(&[main_of(&main)], &only_projects(&src_root), &out_root);
        let first = fs::read_to_string(out_root.join("proj/s1.jsonl")).unwrap();
        let row: serde_json::Value = serde_json::from_str(first.lines().next().unwrap()).unwrap();
        let ts = chrono::DateTime::parse_from_rfc3339(row["ts"].as_str().unwrap()).unwrap();
        let local = ts.with_timezone(&chrono::Local);
        assert_eq!(
            ts.offset().local_minus_utc(),
            local.offset().local_minus_utc()
        );
    }

    // A format change rewrites every mirror, even one whose transcript is
    // unchanged: a mirror half in the old shape misleads every query.
    #[test]
    fn a_new_mirror_format_rewrites_unchanged_mirrors() {
        let tmp = Scratch::new("format");
        let (src_root, out_root, main) = one_main(&tmp);
        let sources = only_projects(&src_root);
        let files = [main_of(&main)];
        assert_eq!(sync(&files, &sources, &out_root).written, 1);
        fs::write(out_root.join(FORMAT_FILE), "0").unwrap();
        assert_eq!(sync(&files, &sources, &out_root).written, 1);
        assert_eq!(sync(&files, &sources, &out_root).written, 0);
        assert_eq!(
            sync(&files, &sources, &out_root).removed,
            0,
            "the marker is not a mirror"
        );
    }

    // Two versions running at once must not rewrite each other's mirrors.
    #[test]
    fn mirrors_of_a_newer_format_are_left_alone() {
        let tmp = Scratch::new("newer");
        let (src_root, out_root, main) = one_main(&tmp);
        let sources = only_projects(&src_root);
        let files = [main_of(&main)];
        assert_eq!(sync(&files, &sources, &out_root).written, 1);
        let marker = out_root.join(FORMAT_FILE);
        fs::write(&marker, (FORMAT + 1).to_string()).unwrap();
        fs::write(&main, transcript() + &transcript()).unwrap();
        assert_eq!(sync(&files, &sources, &out_root).written, 0);
        assert_eq!(
            fs::read_to_string(&marker).unwrap(),
            (FORMAT + 1).to_string()
        );
    }
}
