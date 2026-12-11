//! CPU and memory of the processes each Claude Code session started,
//! including ones left running after it ended. Only certain evidence
//! assigns a process; one with none is left out, never guessed.

use std::collections::{HashMap, HashSet};

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const PID_VAR: &str = "CLAUDE_PID=";
const SESSION_VAR: &str = "CLAUDE_CODE_SESSION_ID=";

#[derive(Debug, Clone, PartialEq)]
pub struct ProcSample {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    /// File name of the script an interpreter runs, to tell same-named
    /// processes apart.
    pub script: Option<String>,
    pub rss_bytes: u64,
    /// Percent of one core since the previous scan; `None` for a process
    /// that scan did not see.
    pub cpu_percent: Option<f32>,
    /// Seconds since the epoch: a reused pid starts later than its first owner.
    pub start_time: u64,
    pub claude_pid: Option<u32>,
    pub session_id: Option<String>,
}

impl ProcSample {
    pub fn label(&self) -> String {
        match &self.script {
            Some(script) => format!("{} {script}", self.name),
            None => self.name.clone(),
        }
    }
}

/// Only a path-shaped or script-named argument is read, and only its file
/// name: an arbitrary argument can carry a token, which must not reach the
/// screen or an MCP caller.
fn script_name(args: &[String]) -> Option<String> {
    let arg = args.iter().skip(1).find(|a| !a.starts_with('-'))?;
    if arg
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '=' | '?' | '&' | ':'))
    {
        return None;
    }
    let file = arg.rsplit('/').next().filter(|f| !f.is_empty())?;
    let scripted = std::path::Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| crate::language::for_extension(&e.to_ascii_lowercase()) != "Other");
    (arg.contains('/') || scripted).then(|| file.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Owner {
    Live(String),
    Leftover(String),
}

/// One group's processes, heaviest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcessGroup {
    pub processes: Vec<ProcSample>,
}

impl ProcessGroup {
    pub fn rss_bytes(&self) -> u64 {
        self.processes.iter().map(|p| p.rss_bytes).sum()
    }

    /// Sum of the members measured so far: a session spawns short-lived
    /// processes every poll, so waiting for all of them would never show one.
    pub fn cpu_percent(&self) -> Option<f32> {
        let measured: Vec<f32> = self
            .processes
            .iter()
            .filter_map(|p| p.cpu_percent)
            .collect();
        (!measured.is_empty()).then(|| measured.iter().sum())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcessUsage {
    /// Keyed by the live session's id.
    pub live: HashMap<String, ProcessGroup>,
    /// Left behind by ended sessions, keyed by their session id (or
    /// `pid <n>` when only `CLAUDE_PID` was set), heaviest group first.
    pub leftovers: Vec<(String, ProcessGroup)>,
}

/// A running session as `~/.claude/sessions` records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveKey {
    pub pid: u32,
    pub session_id: String,
    /// Seconds since the epoch, written after its `claude` started.
    pub started_at: Option<u64>,
}

/// Assigns `samples` to the live sessions in `live` or to ended sessions.
pub fn attribute(samples: Vec<ProcSample>, live: &[LiveKey]) -> ProcessUsage {
    let by_pid: HashMap<u32, &ProcSample> = samples.iter().map(|p| (p.pid, p)).collect();
    // A process that started after the session did holds a reused pid, so
    // that session's `claude` is gone and its record no longer proves life.
    let live_pid: HashMap<u32, (&str, u64)> = live
        .iter()
        .filter_map(|k| {
            let claude = by_pid.get(&k.pid)?;
            k.started_at
                .is_none_or(|s| claude.start_time <= s)
                .then_some((k.pid, (k.session_id.as_str(), claude.start_time)))
        })
        .collect();
    let live_sid: HashSet<&str> = live
        .iter()
        .filter(|k| live_pid.contains_key(&k.pid) || !by_pid.contains_key(&k.pid))
        .map(|k| k.session_id.as_str())
        .collect();
    let mut memo: HashMap<u32, Option<Owner>> = HashMap::new();
    let owners: Vec<Option<Owner>> = samples
        .iter()
        .map(|p| {
            resolve(
                p.pid,
                &by_pid,
                &live_pid,
                &live_sid,
                &mut memo,
                &mut HashSet::new(),
            )
        })
        .collect();

    let mut usage = ProcessUsage::default();
    let mut leftovers: HashMap<String, ProcessGroup> = HashMap::new();
    for (sample, owner) in samples.into_iter().zip(owners) {
        match owner {
            Some(Owner::Live(sid)) => usage.live.entry(sid).or_default().processes.push(sample),
            Some(Owner::Leftover(key)) => leftovers.entry(key).or_default().processes.push(sample),
            None => {}
        }
    }
    for group in usage.live.values_mut().chain(leftovers.values_mut()) {
        sort_heaviest_first(&mut group.processes);
    }
    usage.leftovers = leftovers.into_iter().collect();
    usage.leftovers.sort_by(|a, b| {
        b.1.rss_bytes()
            .cmp(&a.1.rss_bytes())
            .then_with(|| a.0.cmp(&b.0))
    });
    usage
}

fn sort_heaviest_first(processes: &mut [ProcSample]) {
    processes.sort_by(|a, b| {
        b.rss_bytes
            .cmp(&a.rss_bytes)
            .then_with(|| a.pid.cmp(&b.pid))
    });
}

/// A live `claude` itself, its `CLAUDE_PID`, a parent chain to one, then the
/// own env. `CLAUDE_PID` beats the id, which changes on `/clear`; the parent
/// chain beats it too, as stdio MCP servers keep the id they started with.
fn resolve(
    pid: u32,
    by_pid: &HashMap<u32, &ProcSample>,
    live_pid: &HashMap<u32, (&str, u64)>,
    live_sid: &HashSet<&str>,
    memo: &mut HashMap<u32, Option<Owner>>,
    visiting: &mut HashSet<u32>,
) -> Option<Owner> {
    if let Some(known) = memo.get(&pid) {
        return known.clone();
    }
    let sample = by_pid.get(&pid)?;
    // A parent loop (pid reuse mid-scan) must end the walk, not recurse forever.
    if !visiting.insert(pid) {
        return None;
    }
    // A process older than that `claude` got its `CLAUDE_PID` from another one.
    let live_owner = |claude: u32| {
        let (sid, started) = live_pid.get(&claude)?;
        (sample.start_time >= *started).then(|| Owner::Live((*sid).to_owned()))
    };
    let owner = live_owner(pid)
        .or_else(|| sample.claude_pid.and_then(live_owner))
        .or_else(|| {
            let parent = sample.parent.filter(|p| *p > 1)?;
            let inherited = resolve(parent, by_pid, live_pid, live_sid, memo, visiting);
            match inherited {
                Some(Owner::Live(_)) => inherited,
                _ => own_env_owner(sample, live_sid).or(inherited),
            }
        })
        .or_else(|| own_env_owner(sample, live_sid));
    visiting.remove(&pid);
    memo.insert(pid, owner.clone());
    owner
}

/// What the process's own environment says once no live `claude` claimed it.
fn own_env_owner(sample: &ProcSample, live_sid: &HashSet<&str>) -> Option<Owner> {
    match (&sample.session_id, sample.claude_pid) {
        (Some(sid), _) if live_sid.contains(sid.as_str()) => Some(Owner::Live(sid.clone())),
        (Some(sid), _) => Some(Owner::Leftover(sid.clone())),
        (None, Some(claude)) => Some(Owner::Leftover(format!("pid {claude}"))),
        (None, None) => None,
    }
}

/// CPU is the delta of each process's accumulated CPU time since the
/// previous scan, not sysinfo's own figure: that one reads a process new to
/// the table as idle, and on macOS keeps a stopped process's last value.
pub struct ProcessScanner {
    sys: System,
    /// pid → (start time, accumulated CPU ms) at `prev_at`.
    prev: HashMap<u32, (u64, u64)>,
    prev_at: Option<std::time::Instant>,
}

/// `None` unless the same process (pid and start time) was seen before.
fn cpu_since(prev: Option<&(u64, u64)>, start: u64, cpu_ms: u64, elapsed_ms: f64) -> Option<f32> {
    let (_, prev_ms) = prev.filter(|(s, _)| *s == start)?;
    (elapsed_ms > 0.0).then(|| (cpu_ms.saturating_sub(*prev_ms) as f64 / elapsed_ms * 100.0) as f32)
}

impl ProcessScanner {
    pub fn new() -> Option<Self> {
        System::new().ok().map(|sys| Self {
            sys,
            prev: HashMap::new(),
            prev_at: None,
        })
    }

    pub fn scan(&mut self) -> Vec<ProcSample> {
        let kind = ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .with_environ(UpdateKind::OnlyIfNotSet);
        self.sys
            .refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        let now = std::time::Instant::now();
        let elapsed_ms = self
            .prev_at
            .replace(now)
            .map_or(0.0, |t| now.duration_since(t).as_secs_f64() * 1000.0);
        let prev = std::mem::take(&mut self.prev);
        self.sys
            .processes()
            .values()
            .filter(|p| p.thread_kind().is_none())
            .map(|p| {
                let pid = p.pid().as_u32();
                let cpu_ms = p.accumulated_cpu_time();
                self.prev.insert(pid, (p.start_time(), cpu_ms));
                let env = |prefix: &str| {
                    p.environ()
                        .iter()
                        .find_map(|e| e.to_str()?.strip_prefix(prefix).map(str::to_owned))
                };
                ProcSample {
                    pid,
                    parent: p.parent().map(sysinfo::Pid::as_u32),
                    name: p.name().to_string_lossy().into_owned(),
                    script: script_name(
                        &p.cmd()
                            .iter()
                            .map(|a| a.to_string_lossy().into_owned())
                            .collect::<Vec<_>>(),
                    ),
                    rss_bytes: p.memory(),
                    cpu_percent: cpu_since(prev.get(&pid), p.start_time(), cpu_ms, elapsed_ms),
                    start_time: p.start_time(),
                    claude_pid: env(PID_VAR).and_then(|v| v.parse().ok()),
                    session_id: env(SESSION_VAR),
                }
            })
            .collect()
    }
}

/// The sessions whose process is running.
pub fn live_keys(sessions: &[super::live_sessions::LiveSession]) -> Vec<LiveKey> {
    sessions
        .iter()
        .filter(|s| s.is_live && s.pid != 0)
        .map(|s| LiveKey {
            pid: s.pid,
            session_id: s.session_id.clone(),
            started_at: s.started_at.and_then(|t| u64::try_from(t.timestamp()).ok()),
        })
        .collect()
}

/// One-shot usage for a caller without a long-lived scanner: two scans the
/// minimum interval apart, so CPU is measured rather than reported as idle.
pub fn sample_usage(sessions: &[super::live_sessions::LiveSession]) -> Option<ProcessUsage> {
    let mut scanner = ProcessScanner::new()?;
    scanner.scan();
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    Some(attribute(scanner.scan(), &live_keys(sessions)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: u32, rss: u64) -> ProcSample {
        ProcSample {
            pid,
            parent: Some(parent),
            name: format!("p{pid}"),
            script: None,
            rss_bytes: rss,
            cpu_percent: Some(1.0),
            start_time: 100,
            claude_pid: None,
            session_id: None,
        }
    }

    fn with_env(mut p: ProcSample, claude: Option<u32>, sid: Option<&str>) -> ProcSample {
        p.claude_pid = claude;
        p.session_id = sid.map(str::to_owned);
        p
    }

    fn live(pid: u32, sid: &str) -> LiveKey {
        LiveKey {
            pid,
            session_id: sid.to_owned(),
            started_at: Some(100),
        }
    }

    fn started(mut p: ProcSample, at: u64) -> ProcSample {
        p.start_time = at;
        p
    }

    fn pids(group: &ProcessGroup) -> Vec<u32> {
        group.processes.iter().map(|p| p.pid).collect()
    }

    #[test]
    fn descendants_of_a_live_claude_belong_to_its_session() {
        let samples = vec![proc(10, 1, 300), proc(11, 10, 200), proc(12, 11, 100)];
        let usage = attribute(samples, &[live(10, "a")]);
        assert_eq!(pids(&usage.live["a"]), vec![10, 11, 12]);
        assert_eq!(usage.live["a"].rss_bytes(), 600);
        assert!(usage.leftovers.is_empty());
    }

    #[test]
    fn an_orphan_naming_a_live_claude_pid_stays_with_that_session() {
        let samples = vec![
            proc(10, 1, 300),
            with_env(proc(20, 1, 50), Some(10), Some("before-clear")),
        ];
        let usage = attribute(samples, &[live(10, "a")]);
        assert_eq!(pids(&usage.live["a"]), vec![10, 20]);
        assert!(usage.leftovers.is_empty());
    }

    #[test]
    fn a_child_of_a_live_claude_with_a_stale_session_id_stays_live() {
        let samples = vec![
            proc(10, 1, 300),
            with_env(proc(11, 10, 50), None, Some("startup-id")),
        ];
        let usage = attribute(samples, &[live(10, "a")]);
        assert_eq!(pids(&usage.live["a"]), vec![10, 11]);
        assert!(usage.leftovers.is_empty());
    }

    #[test]
    fn an_orphan_whose_claude_ended_is_a_leftover_of_its_session() {
        let samples = vec![
            with_env(proc(20, 1, 50), Some(99), Some("ended")),
            proc(21, 20, 70),
            with_env(proc(30, 1, 10), Some(98), None),
        ];
        let usage = attribute(samples, &[live(10, "a")]);
        assert!(usage.live.is_empty());
        let keys: Vec<&str> = usage.leftovers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["ended", "pid 98"]);
        assert_eq!(pids(&usage.leftovers[0].1), vec![21, 20]);
    }

    #[test]
    fn a_session_id_alone_attaches_to_its_live_session() {
        let samples = vec![with_env(proc(20, 1, 50), None, Some("a"))];
        let usage = attribute(samples, &[live(10, "a")]);
        assert_eq!(pids(&usage.live["a"]), vec![20]);
    }

    #[test]
    fn a_process_without_evidence_is_left_out() {
        let samples = vec![proc(10, 1, 300), proc(40, 1, 999), proc(41, 40, 5)];
        let usage = attribute(samples, &[live(10, "a")]);
        assert_eq!(pids(&usage.live["a"]), vec![10]);
        assert!(usage.leftovers.is_empty());
    }

    #[test]
    fn a_parent_loop_ends_the_walk() {
        let samples = vec![proc(50, 51, 1), proc(51, 50, 1)];
        let usage = attribute(samples, &[]);
        assert!(usage.live.is_empty() && usage.leftovers.is_empty());
    }

    #[test]
    fn a_pid_reused_after_the_session_started_is_not_that_session() {
        let samples = vec![
            started(proc(10, 1, 300), 500),
            proc(11, 10, 50),
            with_env(proc(20, 1, 40), None, Some("a")),
        ];
        let usage = attribute(samples, &[live(10, "a")]);
        assert!(usage.live.is_empty());
        let keys: Vec<&str> = usage.leftovers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["a"]);
    }

    #[test]
    fn an_orphan_older_than_the_live_claude_on_its_pid_is_a_leftover() {
        let samples = vec![
            started(proc(10, 1, 300), 90),
            with_env(started(proc(20, 1, 40), 50), Some(10), None),
        ];
        let usage = attribute(samples, &[live(10, "a")]);
        assert_eq!(pids(&usage.live["a"]), vec![10]);
        assert_eq!(usage.leftovers[0].0, "pid 10");
    }

    #[test]
    fn cpu_is_measured_only_against_the_same_process() {
        assert_eq!(cpu_since(None, 1, 500, 1000.0), None);
        assert_eq!(cpu_since(Some(&(2, 0)), 1, 500, 1000.0), None);
        assert_eq!(cpu_since(Some(&(1, 0)), 1, 500, 0.0), None);
        assert_eq!(cpu_since(Some(&(1, 100)), 1, 600, 1000.0), Some(50.0));
        assert_eq!(cpu_since(Some(&(1, 600)), 1, 600, 1000.0), Some(0.0));
    }

    #[test]
    fn a_script_shows_only_its_file_name_and_never_a_bare_argument() {
        let args = |a: &[&str]| a.iter().map(ToString::to_string).collect::<Vec<_>>();
        let cases: &[(&[&str], Option<&str>)] = &[
            (
                &["node", "/app/node_modules/.bin/vite", "--port", "1"],
                Some("vite"),
            ),
            (&["python3", "-u", "server.py"], Some("server.py")),
            (&["node", "--inspect", "./dist/main.mjs"], Some("main.mjs")),
            (&["bash", "-c", "sleep 5"], None),
            (&["tool", "opaque-value"], None),
            (&["curl", "https://host/path"], None),
            (&["tool", "--token=abc"], None),
            (&["node"], None),
        ];
        for (argv, want) in cases {
            assert_eq!(script_name(&args(argv)).as_deref(), *want, "{argv:?}");
        }
    }

    #[test]
    fn group_cpu_sums_the_measured_members_and_is_unknown_without_any() {
        let unmeasured = |pid| {
            let mut p = proc(pid, 1, 1);
            p.cpu_percent = None;
            p
        };
        let mixed = ProcessGroup {
            processes: vec![unmeasured(10), proc(11, 10, 1), proc(12, 10, 1)],
        };
        assert_eq!(mixed.cpu_percent(), Some(2.0));
        let none = ProcessGroup {
            processes: vec![unmeasured(10)],
        };
        assert_eq!(none.cpu_percent(), None);
    }
}
