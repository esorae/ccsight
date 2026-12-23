use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, NaiveDate, Timelike, Utc};
use rayon::prelude::*;

use crate::aggregator::TokenStats;
use crate::domain::{EntryType, LogEntry};
use crate::infrastructure::{Cache, PARSE_BUDGET_BYTES, byte_budget_chunks};
use crate::parser::JsonlParser;

pub type ModelTokens = TokenStats;

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub file_path: PathBuf,
    /// Lines added / removed by this session-day's edits.
    pub line_churn: crate::domain::LineChurn,
    pub project_name: String,
    /// First cwd whose official slug matches the storage dir — the verified
    /// `claude -r` cd target for this transcript (see `extract_verified_cwd`).
    pub verified_cwd: Option<String>,
    pub git_branch: Option<String>,
    pub session_first_timestamp: DateTime<Utc>,
    pub day_first_timestamp: DateTime<Utc>,
    pub day_last_timestamp: DateTime<Utc>,
    pub day_input_tokens: u64,
    pub day_output_tokens: u64,
    /// User-role messages submitted on this day. Counts only entries whose
    /// `message.role == User` (slash-command tokens included once per user
    /// turn). Used by the session-detail popup to show conversation depth.
    pub day_user_msgs: u64,
    /// The share of `day_user_msgs` someone typed — `day_user_msgs` also
    /// counts every tool result, which Claude Code files under the user role.
    pub day_prompts: u64,
    /// Tool results that errored / succeeded on this day.
    pub day_tool_errors: usize,
    pub day_tool_successes: usize,
    /// Assistant-role messages emitted on this day. Counted per assistant
    /// entry regardless of whether it carried tool calls or just text.
    pub day_assistant_msgs: u64,
    pub day_tokens_by_model: HashMap<String, ModelTokens>,
    pub day_hourly_activity: HashMap<u8, u64>,
    pub day_hourly_work_tokens: HashMap<u8, u64>,
    pub day_tool_usage: HashMap<String, usize>,
    pub day_language_usage: HashMap<String, usize>,
    pub day_extension_usage: HashMap<String, usize>,
    pub summary: Option<String>,
    pub custom_title: Option<String>,
    pub ai_title: Option<String>,
    /// Most recent user-role message text, trimmed. Shown on Live/Daily row
    /// preview to help recognize "which session was this".
    pub last_user_message: Option<String>,
    /// First user-role message text. Acts as the always-available title
    /// fallback when ai_title / custom_title / summary / name are all
    /// absent — virtually every session has at least one user prompt, so
    /// this keeps line 2 populated with meaningful content instead of "—".
    pub first_user_message: Option<String>,
    pub model: Option<String>,
    pub is_subagent: bool,
    /// The transcript that launched this subagent; `None` for every
    /// non-subagent and for a subagent whose parent id is unknown.
    pub parent_path: Option<PathBuf>,
    pub is_continued: bool,
}

/// The label of one of ccsight's own `claude -p` calls, from the session's
/// first prompt; `None` for the user's own work.
pub(crate) fn generated_label(first_prompt: Option<&str>) -> Option<&'static str> {
    let first = first_prompt?.trim_start();
    GENERATED_PROMPTS
        .iter()
        .find(|(opening, _)| first.starts_with(opening))
        .map(|(_, kind)| *kind)
}

impl SessionInfo {
    /// Minutes from this day's first entry to its last.
    pub fn day_duration_mins(&self) -> i64 {
        (self.day_last_timestamp - self.day_first_timestamp).num_minutes()
    }

    /// This day's usage summed over its models (cache reads / writes included).
    pub fn day_token_total(&self) -> TokenStats {
        let mut total = TokenStats::default();
        for t in self.day_tokens_by_model.values() {
            total.merge(t);
        }
        total
    }

    /// Sum of `day_input_tokens + day_output_tokens` — the "work" (non-cache)
    /// token total used everywhere we display a per-session token count.
    /// Centralised so callers don't keep re-typing the addition.
    pub fn work_tokens(&self) -> u64 {
        self.day_input_tokens + self.day_output_tokens
    }

    /// Label for one of ccsight's own `claude -p` calls (title / summary
    /// generation); `None` for the user's own work.
    pub fn ccsight_generated(&self) -> Option<&'static str> {
        generated_label(
            self.first_user_message
                .as_deref()
                .or(self.summary.as_deref()),
        )
    }

    /// The single representative line for a session, highest priority first:
    /// the user-set custom title, then Anthropic's ai-title, then the legacy
    /// summary. Single source of truth for title precedence — callers add only
    /// their own further fallbacks (session name, first user message).
    pub fn display_title(&self) -> Option<&str> {
        self.custom_title
            .as_deref()
            .or(self.ai_title.as_deref())
            .or(self.summary.as_deref())
    }

    /// True when any of this day's models has no known cost — that
    /// model's share of [`Self::cost`] is silently 0, so displays must mark
    /// the figure ("$?" / "*") instead of presenting it as a real total.
    pub fn has_unpriced_model(&self, calculator: &crate::aggregator::CostCalculator) -> bool {
        self.day_tokens_by_model
            .iter()
            .any(|(model, tokens)| calculator.is_unpriced(model, tokens))
    }

    /// The model a row for this day names. The session's last model when the
    /// day used it (a mid-day `/model` switch shows), else the day's heaviest:
    /// a day's row names only a model that day ran.
    pub fn day_model(&self) -> Option<&str> {
        let used_today = |m: &str| {
            self.day_tokens_by_model
                .get(m)
                .is_some_and(|t| t.work_tokens() > 0)
        };
        match self.model.as_deref() {
            Some(m) if used_today(m) || self.day_tokens_by_model.is_empty() => Some(m),
            last => self
                .day_tokens_by_model
                .iter()
                .filter(|(_, t)| t.work_tokens() > 0)
                .max_by(|a, b| {
                    a.1.work_tokens()
                        .cmp(&b.1.work_tokens())
                        .then_with(|| b.0.cmp(a.0))
                })
                .map(|(m, _)| m.as_str())
                .or(last),
        }
    }

    /// Per-day cost summed over `day_tokens_by_model`. Single source so
    /// every cross-surface view (Overview / Costs / Daily / --daily /
    /// MCP / summaries) agrees. Param-injected calculator keeps it pure.
    pub fn cost(&self, calculator: &crate::aggregator::CostCalculator) -> f64 {
        self.day_tokens_by_model
            .iter()
            .map(|(model, tokens)| {
                calculator
                    .calculate_cost(tokens, Some(model))
                    .unwrap_or(0.0)
            })
            .sum()
    }
}

#[derive(Debug, Clone)]
pub struct DailyGroup {
    pub date: NaiveDate,
    pub sessions: Vec<SessionInfo>,
}

/// Spend of the subagents one session launched. Kept apart from the session's
/// own cost so a total that already sums every transcript can't count it twice.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct SubagentSpend {
    pub(crate) count: usize,
    pub(crate) work_tokens: u64,
    /// Work plus cache, the figure a session's `total` sums.
    pub(crate) all_tokens: u64,
    pub(crate) cost: f64,
    pub(crate) unpriced: bool,
}

impl SubagentSpend {
    fn add(&mut self, s: &SessionInfo, calculator: &crate::aggregator::CostCalculator) {
        self.count += 1;
        self.work_tokens += s.work_tokens();
        self.all_tokens += s.day_token_total().all_tokens();
        self.cost += s.cost(calculator);
        self.unpriced |= s.has_unpriced_model(calculator);
    }
}

impl DailyGroup {
    /// This day's spend by the subagents `parent` launched.
    pub(crate) fn subagent_spend(&self, parent: &Path) -> SubagentSpend {
        let calculator = crate::aggregator::CostCalculator::global();
        let mut spend = SubagentSpend::default();
        for s in &self.sessions {
            if s.parent_path.as_deref() == Some(parent) {
                spend.add(s, calculator);
            }
        }
        spend
    }

    /// [`Self::subagent_spend`] for every parent in one pass — for a caller
    /// that looks up many rows of the same day.
    pub(crate) fn subagent_spend_by_parent(&self) -> HashMap<&Path, SubagentSpend> {
        let calculator = crate::aggregator::CostCalculator::global();
        let mut out: HashMap<&Path, SubagentSpend> = HashMap::new();
        for s in &self.sessions {
            if let Some(parent) = s.parent_path.as_deref() {
                out.entry(parent).or_default().add(s, calculator);
            }
        }
        out
    }

    /// Iterator over sessions excluding subagents — the canonical "user-facing"
    /// session list. Most aggregations skip subagents to avoid double-counting
    /// nested activity that's already attributed to the parent session.
    pub fn user_sessions(&self) -> impl Iterator<Item = &SessionInfo> + '_ {
        self.sessions.iter().filter(|s| !s.is_subagent)
    }

    /// The day's work tokens, subagents included — the figure every per-day
    /// token surface shows, so a day reads the same in each of them.
    pub fn work_tokens(&self) -> u64 {
        self.sessions.iter().map(SessionInfo::work_tokens).sum()
    }

    /// Tokens Anthropic bills for on this day, subagents included. Zero means
    /// the day holds only activity that costs nothing — an abandoned prompt,
    /// system events, or `<synthetic>` assistant replies from failed calls.
    /// One home so the cost surfaces that hide such a day and the Daily view
    /// that labels it cannot disagree on which days those are.
    pub fn billable_tokens(&self) -> u64 {
        self.sessions
            .iter()
            .flat_map(|s| s.day_tokens_by_model.values())
            .map(TokenStats::all_tokens)
            .sum()
    }

    /// This day's cost, subagents included.
    pub fn cost(&self, calculator: &crate::aggregator::CostCalculator) -> f64 {
        self.sessions.iter().map(|s| s.cost(calculator)).sum()
    }
}

/// Every cost figure a view shows, priced slice by slice so the total, the
/// per-model split and the per-day rows are sums of the same numbers.
pub(crate) struct CostSummary {
    pub(crate) total: f64,
    pub(crate) by_model: Vec<(String, f64)>,
    /// Newest first; days with no billable tokens are left out.
    pub(crate) daily: Vec<(NaiveDate, f64)>,
}

pub(crate) fn cost_summary(groups: &[DailyGroup]) -> CostSummary {
    let calculator = crate::aggregator::CostCalculator::global();
    let by_model = calculator.calculate_costs_by_model(
        groups
            .iter()
            .flat_map(|g| &g.sessions)
            .flat_map(|s| &s.day_tokens_by_model),
    );
    let daily: Vec<(NaiveDate, f64)> = groups
        .iter()
        .filter(|g| g.billable_tokens() > 0)
        .map(|g| (g.date, g.cost(calculator)))
        .collect();
    CostSummary {
        total: daily.iter().map(|(_, c)| c).sum(),
        by_model,
        daily,
    }
}

/// The dedup keys one file holds, by who is credited: this file, or another
/// one read before it that holds the same reply.
#[derive(Default)]
pub(crate) struct FileKeys {
    owned: Vec<String>,
    shared: Vec<String>,
}

impl FileKeys {
    /// Whether this file is the first to hold `key`, and so is credited.
    fn claim(&mut self, key: String, global_seen: &mut std::collections::HashSet<String>) -> bool {
        let first = global_seen.insert(key.clone());
        if first {
            self.owned.push(key);
        } else {
            self.shared.push(key);
        }
        first
    }
}

/// Churn an entry contributes once cross-file dedup is applied. A fork or a
/// continuation copies its parent session's tool results — same `uuid` —
/// into its own file, so each copy would count its edits again. Keyed into
/// the set the token hashes use, so the cache's `unique_hashes` restores it.
pub(crate) fn credited_churn(
    entry: &crate::domain::LogEntry,
    global_seen: &mut std::collections::HashSet<String>,
    keys: &mut FileKeys,
) -> crate::domain::LineChurn {
    let churn = entry.line_churn();
    if churn == crate::domain::LineChurn::default() {
        return churn;
    }
    let Some(uuid) = entry.uuid.as_deref() else {
        return churn;
    };
    if keys.claim(format!("churn:{uuid}"), global_seen) {
        churn
    } else {
        crate::domain::LineChurn::default()
    }
}

use std::sync::atomic::{AtomicUsize, Ordering};

/// Files walked / total for the running load. A process global rather than a
/// threaded parameter because the only reader is the render thread, which has
/// no call path into the walk.
static PROGRESS_DONE: AtomicUsize = AtomicUsize::new(0);
static PROGRESS_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// `(files walked, files to walk)`. `(_, 0)` means no pass has started.
pub fn load_progress() -> (usize, usize) {
    (
        PROGRESS_DONE.load(Ordering::Relaxed),
        PROGRESS_TOTAL.load(Ordering::Relaxed),
    )
}

/// One transcript as read, before anything is counted.
struct ParsedFile {
    /// Taken before the read: lines appended mid-parse then leave the cache
    /// entry stale, so the next load re-parses them.
    stamp: (u64, u64),
    /// `None` when the file could not be read.
    entries: Option<Vec<LogEntry>>,
}

impl ParsedFile {
    fn read(file: &Path) -> Self {
        Self {
            stamp: crate::infrastructure::file_stamp(file),
            entries: JsonlParser::parse_file(file).ok(),
        }
    }
}

pub struct DailyGrouper;

impl DailyGrouper {
    pub fn group_by_date_with_shared_cache(
        files: &[PathBuf],
        cache: &mut Option<Cache>,
    ) -> Vec<DailyGroup> {
        Self::group_by_date_counted(files, cache).0
    }

    /// [`Self::group_by_date_with_shared_cache`] plus how many files came from
    /// the cache versus a fresh parse, for the TUI header.
    pub fn group_by_date_counted(
        files: &[PathBuf],
        cache: &mut Option<Cache>,
    ) -> (Vec<DailyGroup>, crate::aggregator::CacheStats) {
        let mut date_map: HashMap<NaiveDate, Vec<SessionInfo>> = HashMap::new();

        // A deleted transcript's replies pass to a file still holding them
        // (a fork, a resumed copy), so those files are read again.
        let orphaned = cache.as_mut().map(Cache::take_orphaned_keys);
        let orphaned = orphaned.unwrap_or_default();

        // Resume/branch rewrites duplicate (msg_id, requestId) across files but
        // bill once, so cache hits' hashes are pre-loaded. Hits are decided
        // ONCE and shared with the walk: a file the walk re-parses anyway
        // (appended to mid-pass) would otherwise be parsed against its own
        // hashes and credit itself nothing.
        let hits: std::collections::HashSet<&PathBuf> =
            cache
                .as_ref()
                .map_or_else(std::collections::HashSet::new, |c| {
                    files
                        .iter()
                        .filter(|f| {
                            c.is_valid(f)
                                && c.get(f).is_some_and(|e| {
                                    orphaned.is_empty()
                                        || !e.shared_hashes.iter().any(|h| orphaned.contains(h))
                                })
                        })
                        .collect()
                });
        let mut global_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Some(c) = cache.as_ref() {
            for cached in hits.iter().filter_map(|f| c.get(f)) {
                for h in &cached.unique_hashes {
                    global_seen.insert(h.clone());
                }
            }
        }

        // Sorted iteration so fresh-parse ordering is deterministic across
        // runs — otherwise glob() order shifts attribute the same hash to
        // different files between runs, churning the cache without changing
        // totals.
        let mut sorted_files: Vec<&PathBuf> = files.iter().collect();
        sorted_files.sort();

        let mut parsed_any = false;
        let mut cache_stats = crate::aggregator::CacheStats {
            cached_files: 0,
            parsed_files: 0,
        };
        PROGRESS_DONE.store(0, Ordering::Relaxed);
        PROGRESS_TOTAL.store(sorted_files.len(), Ordering::Relaxed);
        // Files are parsed in parallel, a bounded chunk ahead of the walk; the
        // walk itself stays in order, since it credits each reply to the
        // first file holding it.
        let misses: Vec<&PathBuf> = sorted_files
            .iter()
            .copied()
            .filter(|f| !hits.contains(*f))
            .collect();
        let mut chunks = byte_budget_chunks(&misses, PARSE_BUDGET_BYTES, |f| f).into_iter();
        let mut parsed_ahead: HashMap<&PathBuf, ParsedFile> = HashMap::new();
        for file in &sorted_files {
            PROGRESS_DONE.fetch_add(1, Ordering::Relaxed);
            let is_hit = hits.contains(*file);
            if !is_hit && !parsed_ahead.contains_key(*file) {
                parsed_ahead = chunks
                    .next()
                    .unwrap_or_default()
                    .par_iter()
                    .map(|f| (*f, ParsedFile::read(f)))
                    .collect();
            }
            let (sessions_by_date, parsed) = Self::get_sessions_by_date(
                file,
                cache,
                &mut global_seen,
                is_hit,
                parsed_ahead.remove(*file),
            );
            if parsed {
                parsed_any = true;
                cache_stats.parsed_files += 1;
            } else {
                cache_stats.cached_files += 1;
            }
            for (date, session) in sessions_by_date {
                date_map.entry(date).or_default().push(session);
            }
        }

        // Save only when we actually parsed something — pure cache-hit runs
        // skip the I/O so warm `--daily` stays fast.
        if parsed_any && let Some(c) = cache.as_ref() {
            let _ = c.save_throttled();
        }

        for sessions in date_map.values_mut() {
            // Stable tiebreak by file_path so two sessions sharing the same
            // `day_last_timestamp` keep a deterministic order across reloads.
            sessions.sort_by(|a, b| {
                b.day_last_timestamp
                    .cmp(&a.day_last_timestamp)
                    .then_with(|| a.file_path.cmp(&b.file_path))
            });
        }

        let mut groups: Vec<DailyGroup> = date_map
            .into_iter()
            .map(|(date, sessions)| DailyGroup { date, sessions })
            .collect();

        groups.sort_by_key(|g| std::cmp::Reverse(g.date));
        file_subagents_under_parent_projects(&mut groups);
        (groups, cache_stats)
    }

    fn get_sessions_by_date(
        file: &Path,
        cache: &mut Option<Cache>,
        global_seen: &mut std::collections::HashSet<String>,
        hit: bool,
        parsed: Option<ParsedFile>,
    ) -> (Vec<(NaiveDate, SessionInfo)>, bool) {
        if hit
            && let Some(c) = cache.as_ref()
            && let Some(cached) = c.get(file)
        {
            // Cache hit: hashes are already in `global_seen` from the
            // pre-load pass at the top of `group_by_date_counted`.
            return (Self::build_sessions_from_cache(file, cached), false);
        }

        let sessions = match parsed {
            Some(parsed) => Self::build_sessions(file, parsed, cache, global_seen),
            None => Self::parse_and_build_sessions(file, cache, global_seen),
        };
        (sessions, true)
    }

    fn build_sessions_from_cache(
        file: &Path,
        cached: &crate::infrastructure::CachedFileStats,
    ) -> Vec<(NaiveDate, SessionInfo)> {
        let project_name = cached
            .project_name
            .clone()
            .unwrap_or_else(|| UNKNOWN_PROJECT.to_string());

        let session_first = cached.first_timestamp.unwrap_or_else(chrono::Utc::now);
        let session_start_date = cached
            .session_date
            .unwrap_or_else(|| session_first.with_timezone(&Local).date_naive());
        let parent_path = cached
            .is_subagent
            .then(|| subagent_parent_path(file, cached.session_id.as_deref()))
            .flatten();
        // ccsight's own `claude -p` calls follow the subagent rule with no
        // parent: their spend counts, but they are not the user's sessions.
        let is_subagent = cached.is_subagent
            || generated_label(
                cached
                    .first_user_message
                    .as_deref()
                    .or(cached.summary.as_deref()),
            )
            .is_some();

        cached
            .daily_stats
            .iter()
            .filter_map(|(date_str, ds)| {
                let date = date_str.parse::<NaiveDate>().ok()?;
                let tokens_by_model: HashMap<String, ModelTokens> = ds
                    .tokens_by_model
                    .iter()
                    .map(|(model, ts)| (model.clone(), ts.clone()))
                    .collect();

                Some((
                    date,
                    SessionInfo {
                        file_path: file.to_path_buf(),
                        project_name: project_name.clone(),
                        verified_cwd: cached.verified_cwd.clone(),
                        git_branch: cached.git_branch.clone(),
                        session_first_timestamp: session_first,
                        day_first_timestamp: ds.first_timestamp.unwrap_or(session_first),
                        day_last_timestamp: ds.last_timestamp.unwrap_or(session_first),
                        line_churn: ds.line_churn,
                        day_input_tokens: ds.input_tokens,
                        day_output_tokens: ds.output_tokens,
                        day_user_msgs: ds.user_msgs,
                        day_prompts: ds.prompts,
                        day_tool_errors: ds.tool_errors,
                        day_tool_successes: ds.tool_successes,
                        day_assistant_msgs: ds.assistant_msgs,
                        day_tokens_by_model: tokens_by_model,
                        day_hourly_activity: ds.hourly_activity.clone(),
                        day_hourly_work_tokens: ds.hourly_work_activity.clone(),
                        day_tool_usage: ds.tool_usage.clone(),
                        day_language_usage: ds.language_usage.clone(),
                        day_extension_usage: ds.extension_usage.clone(),
                        summary: cached.summary.clone(),
                        custom_title: cached.custom_title.clone(),
                        ai_title: cached.ai_title.clone(),
                        last_user_message: cached.last_user_message.clone(),
                        first_user_message: cached.first_user_message.clone(),
                        model: cached.model.clone(),
                        is_subagent,
                        parent_path: parent_path.clone(),
                        is_continued: date != session_start_date,
                    },
                ))
            })
            .collect()
    }

    fn parse_and_build_sessions(
        file: &Path,
        cache: &mut Option<Cache>,
        global_seen: &mut std::collections::HashSet<String>,
    ) -> Vec<(NaiveDate, SessionInfo)> {
        Self::build_sessions(file, ParsedFile::read(file), cache, global_seen)
    }

    fn build_sessions(
        file: &Path,
        parsed: ParsedFile,
        cache: &mut Option<Cache>,
        global_seen: &mut std::collections::HashSet<String>,
    ) -> Vec<(NaiveDate, SessionInfo)> {
        let (modified_secs, file_size) = parsed.stamp;
        let Some(entries) = parsed.entries else {
            return vec![];
        };

        let entries_with_timestamp: Vec<_> =
            entries.iter().filter(|e| e.timestamp.is_some()).collect();

        // Nothing timestamped belongs to no day. Cache that, so the file is a
        // hit next pass instead of a re-parse (and a cache save) every reload.
        if entries_with_timestamp.is_empty() {
            if let Some(c) = cache.as_mut() {
                c.insert(
                    file,
                    crate::infrastructure::CachedFileStats {
                        modified_secs,
                        file_size,
                        ..Default::default()
                    },
                );
            }
            return vec![];
        }

        let session_first = entries_with_timestamp
            .first()
            .expect("entries_with_timestamp is not empty (checked above)")
            .timestamp
            .expect("entry has timestamp (filtered above)");
        let session_start_date = session_first.with_timezone(&Local).date_naive();

        // Project name resolution shares one helper with the cache writer in
        // `stats.rs`. For Cowork audit.jsonl this swaps the sandbox cwd for
        // the metadata's `userSelectedFolders` (real project) or a single
        // `Cowork` bucket; non-cowork files are returned unchanged.
        let project_name = crate::infrastructure::resolve_project_name(
            file,
            Self::extract_project_name_from_entries(&entries),
        )
        .unwrap_or_else(|| UNKNOWN_PROJECT.to_string());
        let verified_cwd = crate::aggregator::extract_verified_cwd(&entries, file);

        // Branch can change mid-session (`git checkout`, worktree switch),
        // so use the LATEST entry's value to match the user's mental model
        // of "what branch was this session on". Other session-representative
        // fields (model, custom title) follow the same `rev().find_map(...)`
        // pattern.
        let git_branch = entries_with_timestamp
            .iter()
            .rev()
            .find_map(|e| e.git_branch.clone());
        // The file name, not the first entry: a main transcript can open on a
        // sidechain entry, while every subagent transcript is `agent-*`.
        let is_subagent = file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("agent-"));

        // One stat() instead of five: each per-field `c.is_valid(file)` was
        // a fresh `fs::metadata` syscall. Hoist the cache lookup to a
        // single Option borrow so the per-field branches reuse it.
        let cached = cache
            .as_ref()
            .filter(|c| c.is_valid(file))
            .and_then(|c| c.get(file));

        let summary = if let Some(cached) = cached {
            cached.summary.clone()
        } else {
            entries
                .iter()
                .rfind(|e| e.entry_type == EntryType::Summary)
                .and_then(|e| e.summary.clone())
        };

        let custom_title = if let Some(cached) = cached {
            cached.custom_title.clone()
        } else {
            entries
                .iter()
                .rfind(|e| e.entry_type == EntryType::CustomTitle)
                .and_then(|e| e.custom_title.clone())
        };
        // Cowork sessions don't emit a `customTitle` entry; pull the curated
        // `title` from sibling metadata json. Non-cowork files: returns None.
        let custom_title =
            custom_title.or_else(|| crate::infrastructure::resolve_cowork_title(file));

        // Anthropic-generated short title; preferred over custom_title and
        // summary in the display precedence.
        let ai_title = if let Some(cached) = cached {
            cached.ai_title.clone()
        } else {
            entries
                .iter()
                .rfind(|e| e.entry_type == EntryType::AiTitle)
                .and_then(|e| e.ai_title.clone())
        };

        // Last user-role message — drives the Live/Daily preview's
        // "remind me what I was doing" line. Cached so unchanged files skip
        // the entries walk.
        let last_user_message = if let Some(cached) = cached {
            cached.last_user_message.clone()
        } else {
            extract_last_user_message(&entries)
        };

        // First user-role message — used as the universal title fallback in
        // the Live tab when no other title source exists.
        let first_user_message = if let Some(cached) = cached {
            cached.first_user_message.clone()
        } else {
            extract_first_user_message(&entries)
        };

        let model = super::extract_session_model(&entries);

        let mut daily_stats: HashMap<NaiveDate, crate::infrastructure::CachedDailyStats> =
            HashMap::new();
        // Stored in the cache so the next run's pre-load pass restores the
        // owned keys to global_seen without re-parsing every file.
        let mut keys = FileKeys::default();
        let session_id_from_entries = crate::aggregator::stats::session_id_of(&entries);

        for entry in &entries {
            if let Some(ts) = entry.timestamp {
                let date = ts.with_timezone(&Local).date_naive();
                let stats = daily_stats.entry(date).or_default();

                if stats.first_timestamp.is_none() || Some(ts) < stats.first_timestamp {
                    stats.first_timestamp = Some(ts);
                }
                if stats.last_timestamp.is_none() || Some(ts) > stats.last_timestamp {
                    stats.last_timestamp = Some(ts);
                }
                stats
                    .line_churn
                    .add(credited_churn(entry, global_seen, &mut keys));

                if let Some(ref message) = entry.message {
                    use crate::domain::MessageContent;
                    // Slash commands appear as `<command-name>/foo</command-name>`
                    // XML metadata in user message text — count them under `command:foo`
                    // so the per-day tool_usage reflects command invocations.
                    if matches!(message.role, crate::domain::Role::User) {
                        stats.user_msgs += 1;
                        if crate::aggregator::stats::is_human_prompt(entry) {
                            stats.prompts += 1;
                        }
                        let text = message.content.extract_text();
                        for cmd in crate::aggregator::stats::extract_command_names(&text) {
                            *stats
                                .tool_usage
                                .entry(format!("command:{cmd}"))
                                .or_insert(0) += 1;
                        }
                    } else if matches!(message.role, crate::domain::Role::Assistant) {
                        stats.assistant_msgs += 1;
                    }
                    if let MessageContent::Blocks(ref blocks) = message.content {
                        for block in blocks {
                            match block {
                                crate::domain::ContentBlock::ToolUse { name, input, .. } => {
                                    let key = crate::aggregator::tool_usage_key(name, input);
                                    *stats.tool_usage.entry(key).or_insert(0) += 1;
                                    let extensions =
                                        crate::language::extensions_from_tool_input(name, input);
                                    if extensions.is_empty() {
                                        // Special filenames (Dockerfile, Makefile, etc.) carry a
                                        // language but no extension — count them under language only.
                                        if let Some(lang) =
                                            crate::language::from_tool_input(name, input)
                                        {
                                            *stats
                                                .language_usage
                                                .entry(lang.to_string())
                                                .or_insert(0) += 1;
                                        }
                                    } else {
                                        for ext in extensions {
                                            let lang = crate::language::for_extension(&ext);
                                            *stats.extension_usage.entry(ext).or_insert(0) += 1;
                                            *stats
                                                .language_usage
                                                .entry(lang.to_string())
                                                .or_insert(0) += 1;
                                        }
                                    }
                                }
                                crate::domain::ContentBlock::ToolResult { is_error, .. } => {
                                    // Not hash-deduped: a result is a call
                                    // outcome, not billed usage.
                                    if *is_error {
                                        stats.tool_errors += 1;
                                    } else {
                                        stats.tool_successes += 1;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }

                    if message.usage.is_some() {
                        // Global dedup: one response repeated across lines
                        // or JSONLs (resume / branch) should bill once.
                        // Skip if another line already credited it.
                        if let Some(hash) = crate::parser::JsonlParser::entry_hash(entry)
                            && !keys.claim(hash, global_seen)
                        {
                            continue;
                        }
                        let model_key = message
                            .model
                            .clone()
                            .unwrap_or_else(|| "unknown".to_string());
                        if !super::is_real_model(&model_key) {
                            continue;
                        }
                        let hour = ts.with_timezone(&Local).hour() as u8;
                        for (key, attempt) in crate::aggregator::billed_message_attempts(
                            &model_key,
                            message,
                            Some(ts),
                        ) {
                            stats.input_tokens += attempt.input_tokens;
                            stats.output_tokens += attempt.output_tokens;
                            stats.tokens_by_model.entry(key).or_default().add(&attempt);
                            let tokens = attempt.input_tokens
                                + attempt.output_tokens
                                + attempt.cache_creation_input_tokens
                                + attempt.cache_read_input_tokens;
                            *stats.hourly_activity.entry(hour).or_insert(0) += tokens;
                            *stats.hourly_work_activity.entry(hour).or_insert(0) +=
                                attempt.work_tokens();
                        }
                    }
                }
            }
        }

        // The entry is the one source a slice is built from, fresh or cached:
        // building both ways from it leaves no second definition to drift.
        let daily_stats = daily_stats
            .into_iter()
            .map(|(date, ds)| (date.to_string(), ds))
            .collect();
        let entry = crate::infrastructure::CachedFileStats {
            modified_secs,
            file_size,
            unique_hashes: keys.owned,
            shared_hashes: keys.shared,
            session_date: Some(session_start_date),
            project_name: Some(project_name),
            verified_cwd,
            session_id: session_id_from_entries,
            git_branch,
            first_timestamp: Some(session_first),
            summary,
            custom_title,
            ai_title,
            last_user_message,
            first_user_message,
            model,
            is_subagent,
            daily_stats,
        };
        let sessions = Self::build_sessions_from_cache(file, &entry);
        if let Some(c) = cache.as_mut() {
            c.insert(file, entry);
        }
        sessions
    }

    fn extract_project_name_from_entries(entries: &[crate::domain::LogEntry]) -> Option<String> {
        super::extract_project_name(entries)
    }
}

/// Title fallback. Shares the prompt test with the prompt count, so a
/// compaction recap or an injected wrapper never becomes the title.
fn extract_first_user_message(entries: &[crate::domain::LogEntry]) -> Option<String> {
    entries
        .iter()
        .find_map(crate::aggregator::stats::human_prompt_text)
}

/// Most recent typed prompt, under the same test as the first.
fn extract_last_user_message(entries: &[crate::domain::LogEntry]) -> Option<String> {
    entries
        .iter()
        .rev()
        .find_map(crate::aggregator::stats::human_prompt_text)
}
/// Lifetime aggregate of one session, summed across every day it appears. The
/// canonical per-session total shared by the Live tab, the session detail popup,
/// and the MCP `live_sessions` tool — consumers must NOT re-sum `day_*` slices
/// themselves. `cost` is a lower bound when `unpriced` is set (a contributing
/// day used a model without a price).
#[derive(Default, Clone)]
pub(crate) struct SessionCumulative {
    pub(crate) days: usize,
    pub(crate) line_churn: crate::domain::LineChurn,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cache_creation: u64,
    pub(crate) cache_read: u64,
    pub(crate) cost: f64,
    pub(crate) unpriced: bool,
    pub(crate) user_msgs: u64,
    pub(crate) prompts: u64,
    pub(crate) assistant_msgs: u64,
    /// `None` when no day matched — avoids coupling a sentinel `Utc::now()` to
    /// the wall clock.
    pub(crate) earliest_start: Option<DateTime<Utc>>,
    pub(crate) total_work_mins: i64,
    /// Summed over every day; `count` counts subagent-days, not transcripts.
    pub(crate) subagents: SubagentSpend,
}

/// Fold one day's `SessionInfo` slice into a running cumulative — the single
/// accumulation site both public entry points share.
impl SessionCumulative {
    /// The session plus the subagents it launched — the end-to-end spend.
    pub(crate) fn cost_with_subagents(&self) -> (f64, bool) {
        (
            self.cost + self.subagents.cost,
            self.unpriced || self.subagents.unpriced,
        )
    }
}

fn fold_session_day(
    cum: &mut SessionCumulative,
    s: &SessionInfo,
    calculator: &crate::aggregator::CostCalculator,
) {
    cum.days += 1;
    cum.line_churn.add(s.line_churn);
    cum.input_tokens += s.day_input_tokens;
    cum.output_tokens += s.day_output_tokens;
    cum.user_msgs += s.day_user_msgs;
    cum.prompts += s.day_prompts;
    cum.assistant_msgs += s.day_assistant_msgs;
    for t in s.day_tokens_by_model.values() {
        cum.cache_creation += t.cache_creation_tokens;
        cum.cache_read += t.cache_read_tokens;
    }
    cum.cost += s.cost(calculator);
    cum.unpriced |= s.has_unpriced_model(calculator);
    cum.earliest_start = Some(match cum.earliest_start {
        Some(prev) if prev < s.day_first_timestamp => prev,
        _ => s.day_first_timestamp,
    });
    cum.total_work_mins += s.day_duration_mins();
}

/// Subagent spend on the day `session` is a slice of.
pub(crate) fn day_subagent_spend(session: &SessionInfo, groups: &[DailyGroup]) -> SubagentSpend {
    let day = session
        .day_first_timestamp
        .with_timezone(&Local)
        .date_naive();
    groups
        .iter()
        .find(|g| g.date == day)
        .map(|g| g.subagent_spend(&session.file_path))
        .unwrap_or_default()
}

/// A subagent works for its parent's project wherever it runs: its own cwd is
/// often a throwaway worktree or scratch dir. With no parent on record it
/// keeps its own cwd, since a guessed project would be worse than an odd one.
const UNKNOWN_PROJECT: &str = "unknown";

fn file_subagents_under_parent_projects(groups: &mut [DailyGroup]) {
    let parents: HashMap<PathBuf, String> = groups
        .iter()
        .flat_map(|g| &g.sessions)
        .filter(|s| s.parent_path.is_none() && s.project_name != UNKNOWN_PROJECT)
        .map(|s| (s.file_path.clone(), s.project_name.clone()))
        .collect();
    for s in groups.iter_mut().flat_map(|g| &mut g.sessions) {
        if let Some(project) = s.parent_path.as_ref().and_then(|p| parents.get(p)) {
            s.project_name.clone_from(project);
        }
    }
}

/// A subagent's entries carry its parent's `sessionId`, and the parent sits in
/// the storage dir — beside the subagent, or above the `<id>/subagents/`
/// folder it lives under at any depth (workflow runs nest one level more).
fn subagent_parent_path(file: &Path, session_id: Option<&str>) -> Option<PathBuf> {
    let dir = file.parent()?;
    let storage = match dir
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "subagents"))
    {
        Some(subagents) => subagents.parent()?.parent()?,
        None => dir,
    };
    let parent = storage.join(format!("{}.jsonl", session_id?));
    (parent != file).then_some(parent)
}

/// Lifetime cumulative for a single session (every day matching `file_path`).
pub(crate) fn compute_session_cumulative(
    file_path: &Path,
    groups: &[DailyGroup],
) -> SessionCumulative {
    let calculator = crate::aggregator::CostCalculator::global();
    let mut cum = SessionCumulative::default();
    for group in groups {
        for s in &group.sessions {
            if s.file_path == *file_path {
                fold_session_day(&mut cum, s, calculator);
            } else if s.parent_path.as_deref() == Some(file_path) {
                cum.subagents.add(s, calculator);
            }
        }
    }
    cum
}

/// Lifetime cumulative for every session in one pass, keyed by `file_path` —
/// the build-once map a per-row consumer (Live tab, MCP `live_sessions`) indexes
/// instead of `compute_session_cumulative` per row (O(rows × slices)). The
/// paired `&SessionInfo` keeps the first slice seen, so date-descending `groups`
/// yield the newest day's model/title (session-representative-value rule).
pub(crate) fn cumulative_by_path(
    groups: &[DailyGroup],
) -> HashMap<&Path, (SessionCumulative, &SessionInfo)> {
    let calculator = crate::aggregator::CostCalculator::global();
    let mut out: HashMap<&Path, (SessionCumulative, &SessionInfo)> = HashMap::new();
    for group in groups {
        for s in &group.sessions {
            let entry = out
                .entry(s.file_path.as_path())
                .or_insert_with(|| (SessionCumulative::default(), s));
            fold_session_day(&mut entry.0, s, calculator);
        }
    }
    for s in groups.iter().flat_map(|g| &g.sessions) {
        if let Some(parent) = s.parent_path.as_deref().and_then(|p| out.get_mut(p)) {
            parent.0.subagents.add(s, calculator);
        }
    }
    out
}

/// Owned cumulative per `file_path`, with no `&SessionInfo` meta — cacheable on
/// `AppState` (a borrowed map can't outlive the groups it points into). This
/// holds the expensive fold (a `cost`/`unpriced` pricing lookup per slice), so
/// memoizing it across frames is what removes the per-frame rebuild cost; a
/// draw pairs a lookup here with one in [`meta_by_path`] for the row's meta.
pub(crate) fn cumulative_owned_by_path(
    groups: &[DailyGroup],
) -> HashMap<PathBuf, SessionCumulative> {
    let calculator = crate::aggregator::CostCalculator::global();
    let mut out: HashMap<PathBuf, SessionCumulative> = HashMap::new();
    for group in groups {
        for s in &group.sessions {
            let entry = out.entry(s.file_path.clone()).or_default();
            fold_session_day(entry, s, calculator);
        }
    }
    for s in groups.iter().flat_map(|g| &g.sessions) {
        if let Some(parent) = s.parent_path.as_deref().and_then(|p| out.get_mut(p)) {
            parent.subagents.add(s, calculator);
        }
    }
    out
}

/// Representative (newest-day) `SessionInfo` per `file_path` — reference-only,
/// no fold and no clone. A per-row consumer pairs a lookup here with a lookup
/// in the memoized [`cumulative_owned_by_path`] cache, so a draw resolves only
/// the handful of visible rows instead of cloning a cumulative for every
/// session. First slice wins, so date-descending `groups` yield the newest day.
pub(crate) fn meta_by_path(groups: &[DailyGroup]) -> HashMap<&Path, &SessionInfo> {
    let mut out: HashMap<&Path, &SessionInfo> = HashMap::new();
    for group in groups {
        for s in &group.sessions {
            out.entry(s.file_path.as_path()).or_insert(s);
        }
    }
    out
}

/// Openings of the prompts ccsight hands `claude -p`, with the label its
/// session shows. Those calls leave transcripts like any session; matching a
/// session's first prompt against these names it as ccsight's own work.
pub(crate) const GENERATED_PROMPTS: &[(&str, &str)] = &[
    (
        "Generate a VERY SHORT title (max 60 chars) for this Claude Code session",
        "ccsight · title generation",
    ),
    (
        "Below is a detailed Claude Code work session.",
        "ccsight · session summary",
    ),
    (
        "Below is a detailed Claude Code work log for one day.",
        "ccsight · day summary",
    ),
];

#[cfg(test)]
mod tests {
    // The cost surfaces hide a zero-billable day and the Daily view labels it;
    // both read this one predicate, so a day cannot be hidden in one and
    // unlabelled in the other.
    #[test]
    fn billable_tokens_counts_every_bucket_and_includes_subagents() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal

        assert_eq!(make_daily_group(date, vec![]).billable_tokens(), 0);

        let zero = make_session_with_tokens("proj", 0, 0, "claude-opus-5");
        assert_eq!(make_daily_group(date, vec![zero]).billable_tokens(), 0);

        let mut a = make_session_with_tokens("proj", 3, 5, "claude-opus-5");
        for t in a.day_tokens_by_model.values_mut() {
            t.cache_creation_tokens = 13;
            t.cache_read_tokens = 17;
        }
        let mut sub = make_session_with_tokens("proj", 7, 11, "claude-opus-5");
        sub.is_subagent = true;
        assert_eq!(make_daily_group(date, vec![a, sub]).billable_tokens(), 56);
    }

    use super::*;

    #[test]
    fn a_day_row_names_a_model_that_day_ran() {
        use crate::test_helpers::helpers::make_session_with_tokens;
        // The session ended on Sonnet, but this day only ran Opus.
        let mut day = make_session_with_tokens("p", 100, 10, "claude-opus-5-5");
        day.model = Some("claude-sonnet-5-5".into());
        assert_eq!(day.day_model(), Some("claude-opus-5-5"));
        // The day that ran the last model keeps it, even when it is lighter.
        let heavy = day.day_tokens_by_model["claude-opus-5-5"].clone();
        let mut light = heavy.clone();
        light.input_tokens = 1;
        day.day_tokens_by_model
            .insert("claude-sonnet-5-5".into(), light);
        assert_eq!(day.day_model(), Some("claude-sonnet-5-5"));
        // No per-model split: fall back to the session's model.
        day.day_tokens_by_model.clear();
        assert_eq!(day.day_model(), Some("claude-sonnet-5-5"));
    }
    use crate::infrastructure::CachedTokenStats;

    // One session-day slice with a distinct path/model and an explicit
    // timestamp so cross-day folding and newest-day meta are both observable.
    fn cum_slice(path: &str, input: u64, output: u64, model: &str, day_ago: i64) -> SessionInfo {
        let ts = Utc::now() - chrono::Duration::days(day_ago);
        SessionInfo {
            file_path: PathBuf::from(path),
            day_first_timestamp: ts,
            day_last_timestamp: ts + chrono::Duration::minutes(30),
            ..crate::test_helpers::helpers::make_session_with_tokens(model, input, output, model)
        }
    }

    #[test]
    fn cumulative_by_path_agrees_with_per_session_compute_and_manual_sum() {
        use crate::test_helpers::helpers::make_daily_group;
        // Group dates are arbitrary labels here — folding keys on file_path, not
        // the day — but derive from today so no fixed calendar literal lands.
        let newer = chrono::Local::now().date_naive();
        let older = newer - chrono::Duration::days(1);
        // Date-descending, as real groups are. Path `/a` spans both days; the
        // newer slice carries model "new" to pin the representative pick.
        let groups = vec![
            make_daily_group(
                newer,
                vec![
                    cum_slice("/a.jsonl", 100, 10, "new", 0),
                    cum_slice("/b.jsonl", 200, 20, "bee", 0),
                ],
            ),
            make_daily_group(older, vec![cum_slice("/a.jsonl", 50, 5, "old", 1)]),
        ];

        let map = cumulative_by_path(&groups);

        // `/a` folds both days; `/b` only one.
        let (cum_a, meta_a) = map.get(Path::new("/a.jsonl")).unwrap();
        assert_eq!(cum_a.input_tokens, 150);
        assert_eq!(cum_a.output_tokens, 15);
        assert_eq!(cum_a.days, 2);
        // Representative meta is the newest day's slice (first inserted).
        assert_eq!(meta_a.model.as_deref(), Some("new"));

        // The map and the single-session entry point must never disagree, and
        // both must equal a manual re-sum of the matching day slices.
        for (path, (cum, meta)) in &map {
            let solo = compute_session_cumulative(path, &groups);
            assert_eq!(cum.input_tokens, solo.input_tokens);
            assert_eq!(cum.output_tokens, solo.output_tokens);
            assert_eq!(cum.cost, solo.cost);
            assert_eq!(cum.days, solo.days);
            assert_eq!(meta.file_path.as_path(), *path);

            let mut manual_in = 0u64;
            let mut manual_days = 0usize;
            for g in &groups {
                for s in g.sessions.iter().filter(|s| s.file_path.as_path() == *path) {
                    manual_in += s.day_input_tokens;
                    manual_days += 1;
                }
            }
            assert_eq!(cum.input_tokens, manual_in);
            assert_eq!(cum.days, manual_days);
        }
    }

    #[test]
    fn display_title_prefers_custom_over_ai_over_summary() {
        let mut s = crate::test_helpers::helpers::make_session_with_tokens("p", 1, 1, "m");
        s.custom_title = Some("CUSTOM".into());
        s.ai_title = Some("AI".into());
        s.summary = Some("SUM".into());
        assert_eq!(s.display_title(), Some("CUSTOM"));
        s.custom_title = None;
        assert_eq!(s.display_title(), Some("AI"), "ai-title is second");
        s.ai_title = None;
        assert_eq!(s.display_title(), Some("SUM"), "summary is last");
        s.summary = None;
        assert_eq!(s.display_title(), None);
    }

    #[test]
    fn cumulative_by_path_folds_cost_cache_and_message_counts() {
        use crate::test_helpers::helpers::make_daily_group;
        // The token-sum test leaves cost/cache/msgs/work_mins at zero (synthetic
        // unpriced models, no cache, no message counts). This pins those fold
        // fields with priced models and an independent re-sum oracle.
        let slice = |model: &str,
                     input: u64,
                     output: u64,
                     cache_c: u64,
                     cache_r: u64,
                     users: u64,
                     assts: u64,
                     day_ago: i64,
                     work_mins: i64| {
            let ts = Utc::now() - chrono::Duration::days(day_ago);
            let mut by_model = HashMap::new();
            by_model.insert(
                model.to_string(),
                crate::aggregator::ModelTokens {
                    input_tokens: input,
                    output_tokens: output,
                    cache_creation_tokens: cache_c,
                    cache_read_tokens: cache_r,
                    cache_creation_5m_tokens: 0,
                    cache_creation_1h_tokens: 0,
                    non_standard_speed: false,
                },
            );
            SessionInfo {
                file_path: PathBuf::from("/s.jsonl"),
                day_first_timestamp: ts,
                day_last_timestamp: ts + chrono::Duration::minutes(work_mins),
                day_input_tokens: input,
                day_output_tokens: output,
                day_user_msgs: users,
                day_assistant_msgs: assts,
                day_tokens_by_model: by_model,
                model: Some(model.to_string()),
                ..crate::test_helpers::helpers::make_session_with_tokens(
                    model, input, output, model,
                )
            }
        };
        let newer = chrono::Local::now().date_naive();
        let older = newer - chrono::Duration::days(1);
        let groups = vec![
            make_daily_group(
                newer,
                vec![slice("claude-opus-4-8", 3000, 800, 100, 50, 4, 5, 0, 30)],
            ),
            make_daily_group(
                older,
                vec![slice("claude-sonnet-4-6", 1000, 200, 20, 10, 2, 3, 1, 12)],
            ),
        ];

        let map = cumulative_by_path(&groups);
        let (cum, _) = map.get(Path::new("/s.jsonl")).unwrap();

        assert!(cum.cost > 0.0, "priced models must fold a non-zero cost");
        assert!(!cum.unpriced, "all models priced → not flagged unpriced");

        // Independent re-sum oracle over every fold field the token test omits.
        let calc = crate::aggregator::CostCalculator::global();
        let (mut cost, mut cc, mut cr, mut um, mut am, mut wm) =
            (0.0, 0u64, 0u64, 0u64, 0u64, 0i64);
        for g in &groups {
            for s in &g.sessions {
                cost += s.cost(calc);
                for t in s.day_tokens_by_model.values() {
                    cc += t.cache_creation_tokens;
                    cr += t.cache_read_tokens;
                }
                um += s.day_user_msgs;
                am += s.day_assistant_msgs;
                wm += s.day_duration_mins();
            }
        }
        assert_eq!(cum.cost, cost);
        assert_eq!(cum.cache_creation, cc);
        assert_eq!(cum.cache_read, cr);
        assert_eq!(cum.user_msgs, um);
        assert_eq!(cum.assistant_msgs, am);
        assert_eq!(cum.total_work_mins, wm);
    }

    fn user_entry(text: &str) -> crate::domain::LogEntry {
        use crate::domain::{ContentBlock, EntryType, LogEntry, Message, MessageContent, Role};
        LogEntry {
            uuid: None,
            parent_uuid: None,
            session_id: None,
            timestamp: None,
            entry_type: EntryType::User,
            message: Some(Message {
                id: None,
                role: Role::User,
                content: MessageContent::Blocks(vec![ContentBlock::Text {
                    text: text.to_string(),
                }]),
                model: None,
                usage: None,
                stop_reason: None,
                stop_details: Default::default(),
            }),
            summary: None,
            custom_title: None,
            ai_title: None,
            cwd: None,
            git_branch: None,
            version: None,
            is_sidechain: false,
            is_compact_summary: false,
            is_meta: false,
            user_type: None,
            request_id: None,
            level: None,
            tool_result_churn: Default::default(),
        }
    }

    #[test]
    fn extract_first_user_message_returns_first_entry() {
        let entries = vec![
            user_entry("first prompt"),
            user_entry("middle"),
            user_entry("last"),
        ];
        assert_eq!(
            extract_first_user_message(&entries),
            Some("first prompt".to_string()),
        );
    }

    #[test]
    fn extract_last_user_message_returns_final_entry() {
        let entries = vec![
            user_entry("first"),
            user_entry("middle"),
            user_entry("final prompt"),
        ];
        assert_eq!(
            extract_last_user_message(&entries),
            Some("final prompt".to_string()),
        );
    }

    #[test]
    fn an_injected_meta_note_is_not_a_prompt() {
        let mut note = user_entry("Continue from where you left off.");
        note.is_meta = true;
        let entries = vec![note.clone(), user_entry("typed"), note.clone()];
        assert_eq!(
            extract_first_user_message(&entries),
            Some("typed".to_string())
        );
        assert_eq!(
            extract_last_user_message(&entries),
            Some("typed".to_string())
        );
        assert!(!crate::aggregator::stats::is_human_prompt(&note));
    }

    #[test]
    fn a_compaction_recap_is_neither_the_first_nor_the_last_prompt() {
        let mut recap = user_entry("summary of the conversation so far");
        recap.is_compact_summary = true;
        let entries = vec![recap.clone(), user_entry("typed"), recap];
        assert_eq!(
            extract_first_user_message(&entries),
            Some("typed".to_string())
        );
        assert_eq!(
            extract_last_user_message(&entries),
            Some("typed".to_string())
        );
    }

    #[test]
    fn extract_user_message_strips_command_wrappers() {
        // System-injected command/system-reminder wrappers should be peeled
        // off so the preview reads as natural prose, not noise.
        let entries = vec![user_entry(
            "<command-name>compact</command-name>\nReal user text after the wrapper.",
        )];
        assert_eq!(
            extract_first_user_message(&entries),
            Some("Real user text after the wrapper.".to_string()),
        );
    }

    #[test]
    fn extract_user_message_skips_empty_after_cleanup() {
        // Pure command-wrapper messages collapse to "" after stripping —
        // the extractor should fall through to the next user entry.
        let entries = vec![
            user_entry("<command-name>foo</command-name>"),
            user_entry("real prompt"),
        ];
        assert_eq!(
            extract_first_user_message(&entries),
            Some("real prompt".to_string()),
        );
    }

    #[test]
    fn extract_user_message_returns_none_for_no_user_entries() {
        let entries: Vec<crate::domain::LogEntry> = vec![];
        assert_eq!(extract_first_user_message(&entries), None);
        assert_eq!(extract_last_user_message(&entries), None);
    }

    #[test]
    fn extract_user_message_skips_unknown_kebab_wrappers() {
        // Wrappers Claude Code may inject in the future (or that aren't on
        // the static strip list) should not bleed into the preview. The
        // extractor falls through to the next user message that's clean.
        let entries = vec![
            user_entry("<local-command-caveat>Caveat: DO NOT respond.</local-command-caveat>"),
            user_entry("<task-notification><task-id>abc</task-id></task-notification>"),
            user_entry("genuine human prompt"),
        ];
        assert_eq!(
            extract_first_user_message(&entries),
            Some("genuine human prompt".to_string()),
        );
        assert_eq!(
            extract_last_user_message(&entries),
            Some("genuine human prompt".to_string()),
        );
    }

    #[test]
    fn extract_user_message_preserves_arrow_prose() {
        // `if x < 3 then` / `<foo>` (single-word) are NOT kebab-cased
        // and so must NOT trigger the system-injection skip.
        let entries = vec![user_entry("compare x < 3 and y > 5 then <foo>")];
        assert_eq!(
            extract_first_user_message(&entries),
            Some("compare x < 3 and y > 5 then <foo>".to_string()),
        );
    }

    #[test]
    fn test_model_tokens_work_tokens() {
        let tokens = ModelTokens {
            input_tokens: 1000,
            output_tokens: 500,
            cache_creation_tokens: 200,
            cache_read_tokens: 300,
            cache_creation_5m_tokens: 0,
            cache_creation_1h_tokens: 0,
            non_standard_speed: false,
        };
        assert_eq!(tokens.work_tokens(), 1500);
    }

    #[test]
    fn test_model_tokens_all_tokens() {
        let tokens = ModelTokens {
            input_tokens: 1000,
            output_tokens: 500,
            cache_creation_tokens: 200,
            cache_read_tokens: 300,
            cache_creation_5m_tokens: 0,
            cache_creation_1h_tokens: 0,
            non_standard_speed: false,
        };
        assert_eq!(tokens.all_tokens(), 2000);
    }

    #[test]
    fn test_model_tokens_all_tokens_zero() {
        let tokens = ModelTokens::default();
        assert_eq!(tokens.all_tokens(), 0);
    }

    #[test]
    fn test_model_tokens_from_cached_token_stats() {
        let cached = CachedTokenStats {
            input_tokens: 100,
            output_tokens: 50,
            cache_creation_tokens: 20,
            cache_read_tokens: 10,
            cache_creation_5m_tokens: 0,
            cache_creation_1h_tokens: 0,
            non_standard_speed: false,
        };
        let model_tokens = cached.clone();

        assert_eq!(model_tokens.input_tokens, 100);
        assert_eq!(model_tokens.output_tokens, 50);
        assert_eq!(model_tokens.cache_creation_tokens, 20);
        assert_eq!(model_tokens.cache_read_tokens, 10);
        assert_eq!(model_tokens.all_tokens(), 180);
    }

    #[test]
    fn test_format_project_path_users() {
        assert_eq!(
            super::super::format_project_path("/Users/alice/work/myapp"),
            "~/work/myapp"
        );
    }

    #[test]
    fn test_format_project_path_users_short() {
        assert_eq!(super::super::format_project_path("/Users/bob"), "~/bob");
    }

    #[test]
    fn test_format_project_path_non_users() {
        assert_eq!(
            super::super::format_project_path("/opt/project"),
            "/opt/project"
        );
    }

    #[test]
    fn test_format_project_path_nested() {
        assert_eq!(
            super::super::format_project_path("/Users/charlie/workspace/deep/nested"),
            "~/workspace/deep/nested"
        );
    }

    #[test]
    fn test_format_project_path_linux_home() {
        assert_eq!(
            super::super::format_project_path("/home/alice/work/myapp"),
            "~/work/myapp"
        );
    }

    #[test]
    fn test_format_project_path_linux_home_short() {
        assert_eq!(super::super::format_project_path("/home/bob"), "~/bob");
    }

    #[test]
    fn test_extract_project_name_from_entries() {
        let entries = vec![crate::domain::LogEntry {
            uuid: None,
            parent_uuid: None,
            session_id: None,
            timestamp: None,
            entry_type: crate::domain::EntryType::User,
            message: None,
            summary: None,
            custom_title: None,
            ai_title: None,
            cwd: Some("/Users/test/projects/myproject".to_string()),
            git_branch: None,
            version: None,
            is_sidechain: false,
            is_compact_summary: false,
            is_meta: false,
            user_type: None,
            request_id: None,
            level: None,
            tool_result_churn: Default::default(),
        }];
        let result = DailyGrouper::extract_project_name_from_entries(&entries);
        assert_eq!(result, Some("~/projects/myproject".to_string()));
    }

    #[test]
    fn test_extract_project_name_no_cwd() {
        let entries = vec![crate::domain::LogEntry {
            uuid: None,
            parent_uuid: None,
            session_id: None,
            timestamp: None,
            entry_type: crate::domain::EntryType::User,
            message: None,
            summary: None,
            custom_title: None,
            ai_title: None,
            cwd: None,
            git_branch: None,
            version: None,
            is_sidechain: false,
            is_compact_summary: false,
            is_meta: false,
            user_type: None,
            request_id: None,
            level: None,
            tool_result_churn: Default::default(),
        }];
        let result = DailyGrouper::extract_project_name_from_entries(&entries);
        assert_eq!(result, None);
    }

    use crate::infrastructure::{CachedDailyStats, CachedFileStats};

    fn make_cached_file_stats(daily_stats: HashMap<String, CachedDailyStats>) -> CachedFileStats {
        CachedFileStats {
            daily_stats,
            ..Default::default()
        }
    }

    fn make_cached_daily(input: u64, output: u64) -> CachedDailyStats {
        CachedDailyStats {
            first_timestamp: Some(chrono::Utc::now()),
            last_timestamp: Some(chrono::Utc::now()),
            input_tokens: input,
            output_tokens: output,
            tokens_by_model: HashMap::new(),
            hourly_activity: HashMap::new(),
            hourly_work_activity: HashMap::new(),
            tool_usage: HashMap::new(),
            language_usage: HashMap::new(),
            extension_usage: HashMap::new(),
            user_msgs: 0,
            prompts: 0,
            tool_errors: 0,
            tool_successes: 0,
            assistant_msgs: 0,
            line_churn: Default::default(),
        }
    }

    #[test]
    fn test_build_sessions_from_cache_basic() {
        let mut tokens_by_model = HashMap::new();
        tokens_by_model.insert(
            "claude-sonnet-4".to_string(),
            CachedTokenStats {
                input_tokens: 1000,
                output_tokens: 500,
                cache_creation_tokens: 0,
                cache_read_tokens: 0,
                cache_creation_5m_tokens: 0,
                cache_creation_1h_tokens: 0,
                non_standard_speed: false,
            },
        );

        let mut ds = make_cached_daily(1000, 500);
        ds.tokens_by_model = tokens_by_model;
        let mut daily_stats = HashMap::new();
        daily_stats.insert("2026-02-25".to_string(), ds); // lint-ok: date-literal

        let mut cached = make_cached_file_stats(daily_stats);
        cached.session_date = Some(NaiveDate::from_ymd_opt(2026, 2, 25).unwrap()); // lint-ok: date-literal
        cached.project_name = Some("~/projects/test".to_string());
        cached.git_branch = Some("main".to_string());
        cached.first_timestamp = Some(chrono::Utc::now());
        cached.summary = Some("test summary".to_string());
        cached.model = Some("claude-sonnet-4".to_string());

        let file = Path::new("/tmp/test_session.jsonl");
        let sessions = DailyGrouper::build_sessions_from_cache(file, &cached);

        assert_eq!(sessions.len(), 1);
        let (date, session) = &sessions[0];
        assert_eq!(*date, NaiveDate::from_ymd_opt(2026, 2, 25).unwrap()); // lint-ok: date-literal
        assert_eq!(session.project_name, "~/projects/test");
        assert_eq!(session.git_branch.as_deref(), Some("main"));
        assert_eq!(session.summary.as_deref(), Some("test summary"));
        assert_eq!(session.day_input_tokens, 1000);
        assert_eq!(session.day_output_tokens, 500);
        assert!(!session.is_subagent);
        assert!(!session.is_continued);
    }

    /// ccsight's own `claude -p` call is spend, not a session: it leaves the
    /// session count and the lists, its tokens stay in the totals.
    #[test]
    fn a_ccsight_generated_transcript_counts_as_spend_not_as_a_session() {
        let mut daily_stats = HashMap::new();
        daily_stats.insert("2026-02-25".to_string(), make_cached_daily(1000, 500)); // lint-ok: date-literal
        let mut cached = make_cached_file_stats(daily_stats);
        cached.first_user_message = Some(format!("{} …", GENERATED_PROMPTS[0].0));
        let sessions =
            DailyGrouper::build_sessions_from_cache(Path::new("/tmp/gen.jsonl"), &cached);
        let (date, session) = sessions[0].clone();
        assert!(session.is_subagent && session.parent_path.is_none());
        let group = DailyGroup {
            date,
            sessions: vec![session],
        };
        assert_eq!(group.user_sessions().count(), 0);
        let stats = crate::aggregator::Stats::from_groups(&[group]);
        assert_eq!(stats.total_sessions_count, 0);
        assert_eq!(stats.total_tokens.work_tokens(), 1500);
    }

    #[test]
    fn test_build_sessions_from_cache_multi_day() {
        let mut daily_stats = HashMap::new();
        daily_stats.insert("2026-02-24".to_string(), make_cached_daily(500, 200)); // lint-ok: date-literal
        daily_stats.insert("2026-02-25".to_string(), make_cached_daily(800, 300)); // lint-ok: date-literal

        let mut cached = make_cached_file_stats(daily_stats);
        cached.session_date = Some(NaiveDate::from_ymd_opt(2026, 2, 24).unwrap()); // lint-ok: date-literal
        cached.project_name = Some("~/projects/multi".to_string());
        cached.first_timestamp = Some(chrono::Utc::now());

        let file = Path::new("/tmp/test_multi.jsonl");
        let sessions = DailyGrouper::build_sessions_from_cache(file, &cached);

        assert_eq!(sessions.len(), 2);
        let has_continued = sessions.iter().any(|(_, s)| s.is_continued);
        let has_original = sessions.iter().any(|(_, s)| !s.is_continued);
        assert!(
            has_continued,
            "multi-day session should have continued entry"
        );
        assert!(has_original, "multi-day session should have original entry");
    }

    #[test]
    fn test_build_sessions_from_cache_no_project_name() {
        let mut ds = make_cached_daily(100, 50);
        ds.first_timestamp = None;
        ds.last_timestamp = None;
        let mut daily_stats = HashMap::new();
        daily_stats.insert("2026-02-25".to_string(), ds); // lint-ok: date-literal

        let cached = make_cached_file_stats(daily_stats);

        let file = Path::new("/tmp/test_noname.jsonl");
        let sessions = DailyGrouper::build_sessions_from_cache(file, &cached);

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].1.project_name, "unknown");
    }

    #[test]
    fn test_build_sessions_from_cache_subagent() {
        let mut ds = make_cached_daily(100, 50);
        ds.first_timestamp = None;
        ds.last_timestamp = None;
        let mut daily_stats = HashMap::new();
        daily_stats.insert("2026-02-25".to_string(), ds); // lint-ok: date-literal

        let mut cached = make_cached_file_stats(daily_stats);
        cached.project_name = Some("~/projects/task".to_string());
        cached.is_subagent = true;
        cached.session_id = Some("parent-id".to_string());

        let file = Path::new("/tmp/agent-test.jsonl");
        let sessions = DailyGrouper::build_sessions_from_cache(file, &cached);

        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].1.is_subagent);
        assert_eq!(
            sessions[0].1.parent_path.as_deref(),
            Some(Path::new("/tmp/parent-id.jsonl"))
        );
    }

    #[test]
    fn test_parse_and_build_sessions_basic() {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ccsight_grouping_test_{id}.jsonl"));

        let entries = vec![
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-02-25T10:00:00Z",
                "cwd": "/Users/test/projects/myproject",
                "message": {"role": "user", "content": "hello"}
            }),
            serde_json::json!({
                "type": "assistant",
                "timestamp": "2026-02-25T10:01:00Z",
                "message": {
                    "role": "assistant",
                    "content": "hi",
                    "model": "claude-sonnet-4-20250514",
                    "usage": {"input_tokens": 100, "output_tokens": 50}
                }
            }),
        ];

        {
            let mut f = std::fs::File::create(&path).unwrap();
            for e in &entries {
                writeln!(f, "{}", serde_json::to_string(e).unwrap()).unwrap();
            }
        }

        let sessions = DailyGrouper::parse_and_build_sessions(
            &path,
            &mut None,
            &mut std::collections::HashSet::new(),
        );
        std::fs::remove_file(&path).ok();

        assert_eq!(sessions.len(), 1);
        let (_, session) = &sessions[0];
        assert_eq!(session.project_name, "~/projects/myproject");
        assert_eq!(session.day_input_tokens, 100);
        assert_eq!(session.day_output_tokens, 50);
        assert!(!session.is_subagent);
    }

    // The entry records the stamp taken before the read, not one taken after:
    // a line appended mid-parse must leave the entry stale, not covered.
    #[test]
    fn the_cache_entry_records_the_pre_parse_stamp() {
        let path =
            std::env::temp_dir().join(format!("ccsight_stamp_test_{}.jsonl", std::process::id()));
        let line = serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-02-25T10:01:00Z",
            "message": {"role": "assistant", "content": "hi", "usage": {"input_tokens": 1, "output_tokens": 1}}
        });
        std::fs::write(&path, format!("{line}\n")).unwrap();
        let mut cache = Some(crate::infrastructure::Cache::new_empty());
        let parsed = ParsedFile {
            stamp: (7, 3),
            ..ParsedFile::read(&path)
        };
        let _ = DailyGrouper::build_sessions(
            &path,
            parsed,
            &mut cache,
            &mut std::collections::HashSet::new(),
        );
        let entry = cache.as_ref().and_then(|c| c.get(&path)).cloned();
        std::fs::remove_file(&path).ok();
        let entry = entry.expect("an entry is written");
        assert_eq!((entry.modified_secs, entry.file_size), (7, 3));
    }

    #[test]
    fn parse_and_build_sessions_writes_full_cache_entry() {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ccsight_partial_cache_test_{id}.jsonl"));

        let entries = vec![
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-02-25T10:00:00Z",
                "cwd": "/Users/test/projects/myproject",
                "message": {"role": "user", "content": "hello"}
            }),
            serde_json::json!({
                "type": "assistant",
                "timestamp": "2026-02-25T10:01:00Z",
                "message": {
                    "role": "assistant",
                    "content": "hi",
                    "model": "claude-sonnet-4-20250514",
                    "usage": {"input_tokens": 100, "output_tokens": 50}
                }
            }),
        ];
        {
            let mut f = std::fs::File::create(&path).unwrap();
            for e in &entries {
                writeln!(f, "{}", serde_json::to_string(e).unwrap()).unwrap();
            }
        }

        let mut cache = Some(crate::infrastructure::Cache::new_empty());
        let _ = DailyGrouper::parse_and_build_sessions(
            &path,
            &mut cache,
            &mut std::collections::HashSet::new(),
        );
        std::fs::remove_file(&path).ok();

        let entry = cache.as_ref().unwrap().get(&path).expect("cache entry");
        assert!(
            !entry.daily_stats.is_empty(),
            "per-day stats must be populated"
        );
        let day_sum =
            |f: fn(&CachedDailyStats) -> u64| entry.daily_stats.values().map(f).sum::<u64>();
        assert_eq!(day_sum(|d| d.input_tokens), 100);
        assert_eq!(day_sum(|d| d.output_tokens), 50);
    }

    // A fork or continuation copies its parent session's tool results — same
    // `uuid` — into its own file. Both aggregation paths, cold and from the
    // cache, must count such an edit once, or Edits reads high by every copy.
    #[test]
    fn ccsight_generation_sessions_are_recognised_by_their_first_prompt() {
        use crate::test_helpers::helpers::make_session;
        let mut s = make_session("proj", None, None);
        s.first_user_message = Some(
            "Generate a VERY SHORT title (max 60 chars) for this Claude Code session, ...".into(),
        );
        assert_eq!(s.ccsight_generated(), Some("ccsight · title generation"));
        s.first_user_message = Some("fix the flaky test".into());
        assert_eq!(
            s.ccsight_generated(),
            None,
            "the user's own work was flagged"
        );
    }

    #[test]
    fn a_tool_result_copied_into_another_file_counts_its_churn_once() {
        use crate::aggregator::Stats;
        use crate::infrastructure::Cache;
        let dir = std::env::temp_dir().join(format!("ccsight-churn-dup-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let edit = |uuid: &str, ts: &str| {
            serde_json::json!({
                "type": "user", "uuid": uuid, "timestamp": ts,
                "cwd": "/tmp/proj", "sessionId": "s",
                "toolUseResult": {"type": "update",
                    "structuredPatch": [{"lines": ["+a", "+b", "-c"]}]}
            })
            .to_string()
        };
        let original = dir.join("a.jsonl");
        let fork = dir.join("b.jsonl");
        std::fs::write(&original, edit("shared", "2026-02-25T10:00:00Z") + "\n").unwrap();
        std::fs::write(
            &fork,
            edit("shared", "2026-02-25T10:00:00Z")
                + "\n"
                + &edit("own", "2026-02-25T11:00:00Z")
                + "\n",
        )
        .unwrap();
        let files = vec![original, fork];
        let expected = crate::domain::LineChurn {
            added: 4,
            removed: 2,
        };

        let grouped_churn = |groups: &[DailyGroup]| {
            let mut c = crate::domain::LineChurn::default();
            for s in groups.iter().flat_map(|g| g.sessions.iter()) {
                c.add(s.line_churn);
            }
            c
        };
        let mut cache = Some(Cache::new_empty());
        let cold = DailyGrouper::group_by_date_with_shared_cache(&files, &mut cache);
        assert_eq!(grouped_churn(&cold), expected, "cold");
        assert_eq!(
            Stats::from_groups(&cold).line_churn,
            expected,
            "folded totals"
        );

        // Warm: every file is a cache hit, restored from `unique_hashes`.
        let warm = DailyGrouper::group_by_date_with_shared_cache(&files, &mut cache);
        assert_eq!(grouped_churn(&warm), expected, "warm");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The pre-load and the walk must agree on which files are cache hits. A
    // file appended to after its entry was written is re-parsed; had its own
    // hashes been pre-loaded, it would be parsed against them and credit
    // itself nothing — and cache the zero.
    #[test]
    fn a_reparsed_file_is_not_deduped_against_its_own_cached_hashes() {
        use crate::infrastructure::Cache;
        let dir = std::env::temp_dir().join(format!("ccsight-selfdedup-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("s.jsonl");
        let line = |id: &str, out: u64| {
            serde_json::json!({
                "type": "assistant", "uuid": id, "requestId": id,
                "timestamp": "2026-02-25T10:00:00Z", "cwd": "/tmp/proj", "sessionId": "s",
                "message": {"id": id, "role": "assistant", "model": "claude-opus-5",
                    "content": "hi", "usage": {"input_tokens": 1, "output_tokens": out}}
            })
            .to_string()
                + "\n"
        };
        std::fs::write(&file, line("m1", 50)).unwrap();
        let files = vec![file.clone()];
        let mut cache = Some(Cache::new_empty());
        let _ = DailyGrouper::group_by_date_with_shared_cache(&files, &mut cache);
        let entry = cache
            .as_ref()
            .and_then(|c| c.get(&file))
            .expect("entry written");
        assert!(
            !entry.unique_hashes.is_empty(),
            "fixture must carry a dedup hash"
        );

        std::fs::write(&file, line("m1", 50) + &line("m2", 7)).unwrap();
        let groups = DailyGrouper::group_by_date_with_shared_cache(&files, &mut cache);
        let output: u64 = groups
            .iter()
            .flat_map(|g| g.sessions.iter())
            .map(|s| s.day_output_tokens)
            .sum();
        assert_eq!(output, 57, "the file was deduped against its own hashes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Two transcripts hold one reply and the first is credited with it. Once
    // that file is deleted, the copy is what still shows the spend.
    #[test]
    fn a_deleted_transcripts_replies_pass_to_the_copy_still_holding_them() {
        use crate::infrastructure::Cache;
        let dir = std::env::temp_dir().join(format!("ccsight-orphan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reply = |id: &str, out: u64| {
            let message = serde_json::json!({
                "id": id, "role": "assistant", "model": "claude-opus-5",
                "content": "hi", "usage": {"input_tokens": 1, "output_tokens": out}
            });
            assistant_line(id, Some(id), "2026-02-25T10:00:00Z", message).to_string() + "\n"
        };
        let (original, fork) = (dir.join("a.jsonl"), dir.join("b.jsonl"));
        std::fs::write(&original, reply("m1", 50)).unwrap();
        std::fs::write(&fork, reply("m1", 50) + &reply("m2", 7)).unwrap();
        let output = |files: &[PathBuf], cache: &mut Option<Cache>| -> u64 {
            DailyGrouper::group_by_date_with_shared_cache(files, cache)
                .iter()
                .flat_map(|g| &g.sessions)
                .map(|s| s.day_output_tokens)
                .sum()
        };
        let mut cache = Some(Cache::new_empty());
        let both = [original.clone(), fork.clone()];
        assert_eq!(output(&both, &mut cache), 57);
        let only_fork = [fork];
        // Left out of this run but still on disk: its replies stay its own.
        assert_eq!(output(&only_fork, &mut cache), 7);
        std::fs::remove_file(&original).unwrap();
        assert_eq!(output(&only_fork, &mut cache), 57);
        assert_eq!(output(&only_fork, &mut cache), 57, "and stays so when warm");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_parent_without_a_project_leaves_its_subagents_project_alone() {
        let mut parent = crate::test_helpers::helpers::make_session(UNKNOWN_PROJECT, None, None);
        parent.file_path = PathBuf::from("/p.jsonl");
        let mut sub = crate::test_helpers::helpers::make_session("~/app", None, None);
        sub.parent_path = Some(PathBuf::from("/p.jsonl"));
        let today = Local::now().date_naive();
        let mut groups = [crate::test_helpers::helpers::make_daily_group(
            today,
            vec![parent, sub],
        )];
        file_subagents_under_parent_projects(&mut groups);
        assert_eq!(groups[0].sessions[1].project_name, "~/app");
    }

    /// Walks `lines` as one fresh transcript: `(date, input, output)` for
    /// each day that used tokens.
    fn tokens_by_day(name: &str, lines: &[serde_json::Value]) -> Vec<(String, u64, u64)> {
        let dir = std::env::temp_dir().join(format!("ccsight-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("s.jsonl");
        let body: String = lines.iter().map(|l| l.to_string() + "\n").collect();
        std::fs::write(&file, body).unwrap();
        let groups = DailyGrouper::group_by_date_with_shared_cache(&[file], &mut None);
        let _ = std::fs::remove_dir_all(&dir);
        let mut days: Vec<(String, u64, u64)> = groups
            .iter()
            .map(|g| {
                let sum = |f: fn(&SessionInfo) -> u64| g.sessions.iter().map(f).sum();
                let input = sum(|s| s.day_input_tokens);
                (g.date.to_string(), input, sum(|s| s.day_output_tokens))
            })
            .filter(|(_, input, output)| input + output > 0)
            .collect();
        days.sort();
        days
    }

    fn assistant_line(
        uuid: &str,
        request_id: Option<&str>,
        ts: &str,
        message: serde_json::Value,
    ) -> serde_json::Value {
        let mut line = serde_json::json!({
            "type": "assistant", "uuid": uuid, "timestamp": ts,
            "cwd": "/tmp/proj", "sessionId": "s", "message": message,
        });
        if let Some(r) = request_id {
            line["requestId"] = r.into();
        }
        line
    }

    // A response logged as one line per content block repeats its whole
    // usage on every line; with no request id the message id still names it.
    #[test]
    fn a_response_split_per_block_without_a_request_id_bills_once() {
        let ts = "2026-02-25T10:00:00Z"; // lint-ok: date-literal
        let block = |uuid: &str, kind: &str| {
            let message = serde_json::json!({"id": "msg_a", "role": "assistant",
                "model": "claude-opus-5", "content": [{"type": "text", "text": kind}],
                "usage": {"input_tokens": 1, "output_tokens": 40}});
            assistant_line(uuid, None, ts, message)
        };
        let lines = [
            block("u1", "thinking"),
            block("u2", "text"),
            block("u3", "tool_use"),
        ];
        assert_eq!(
            tokens_by_day("split-response", &lines),
            [("2026-02-25".to_string(), 1, 40)] // lint-ok: date-literal
        );
    }

    // A replayed history re-stamps old responses with the replay's time;
    // the response belongs to the day it first ran.
    #[test]
    fn a_replayed_response_stays_on_the_day_it_ran() {
        let message = |output: u64| {
            serde_json::json!({"id": "m1", "role": "assistant",
                "model": "claude-opus-5", "content": "hi",
                "usage": {"input_tokens": 1, "output_tokens": output}})
        };
        // The replay copies the streamed line as well as the settled one.
        let lines = [
            assistant_line("u1", Some("r1"), "2026-02-25T10:00:00Z", message(0)), // lint-ok: date-literal
            assistant_line("u2", Some("r1"), "2026-02-25T10:00:05Z", message(40)), // lint-ok: date-literal
            assistant_line("u3", Some("r1"), "2026-02-27T10:00:00Z", message(0)), // lint-ok: date-literal
            assistant_line("u4", Some("r1"), "2026-02-27T10:00:00Z", message(40)), // lint-ok: date-literal
        ];
        assert_eq!(
            tokens_by_day("replayed-response", &lines),
            [("2026-02-25".to_string(), 1, 40)] // lint-ok: date-literal
        );
    }

    // A streamed line holds partial counts, so it does not date the
    // response the settled line completes.
    #[test]
    fn a_streamed_partial_line_does_not_date_its_response() {
        let message = |output: u64| {
            serde_json::json!({"id": "m1", "role": "assistant",
                "model": "claude-opus-5", "content": "hi",
                "usage": {"input_tokens": 1, "output_tokens": output}})
        };
        let lines = [
            assistant_line("u1", Some("r1"), "2026-02-25T10:00:00Z", message(0)), // lint-ok: date-literal
            assistant_line("u2", Some("r1"), "2026-02-27T10:00:00Z", message(40)), // lint-ok: date-literal
        ];
        assert_eq!(
            tokens_by_day("streamed-response", &lines),
            [("2026-02-27".to_string(), 1, 40)] // lint-ok: date-literal
        );
    }

    // A refusal before any output in an unbilled category costs nothing,
    // so its prompt tokens are not usage either; a billed category's are.
    #[test]
    fn an_unbilled_refusal_adds_no_usage() {
        let refusal = |id: &str, category: &str| {
            let message = serde_json::json!({"id": id, "role": "assistant",
                "model": "claude-opus-5", "content": [], "stop_reason": "refusal",
                "stop_details": {"type": "refusal", "category": category},
                "usage": {"input_tokens": 9, "output_tokens": 0}});
            assistant_line(id, Some(id), "2026-10-20T10:00:00Z", message) // lint-ok: date-literal
        };
        let lines = [refusal("m1", "cyber"), refusal("m2", "bio")];
        assert_eq!(
            tokens_by_day("refusal", &lines),
            [("2026-10-20".to_string(), 9, 0)], // lint-ok: date-literal
            "only the billed category's refusal counts"
        );
    }

    #[test]
    fn a_cache_entry_rebuilds_the_slices_its_fresh_parse_built() {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ccsight_roundtrip_test_{id}.jsonl"));

        let entries = vec![
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-02-25T10:00:00Z",
                "sessionId": "rt-session-1",
                "cwd": "/Users/test/projects/myproject",
                "message": {"role": "user", "content": "hello"}
            }),
            serde_json::json!({
                "type": "assistant",
                "timestamp": "2026-02-25T10:01:00Z",
                "message": {
                    "role": "assistant",
                    "content": [{
                        "type": "tool_use",
                        "id": "tu_1",
                        "name": "Bash",
                        "input": {"command": "ls"}
                    }],
                    "model": "claude-sonnet-4-20250514",
                    "usage": {
                        "input_tokens": 100,
                        "output_tokens": 50,
                        "cache_creation_input_tokens": 200,
                        "cache_read_input_tokens": 300
                    }
                }
            }),
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-02-25T10:02:00Z",
                "message": {"role": "user", "content": [{
                    "type": "tool_result",
                    "tool_use_id": "tu_1",
                    "content": "ok",
                    "is_error": false
                }]}
            }),
            // Carries churn: whichever aggregator parses this file cold must
            // write the same count, or the other one reads the loser's zero
            // back out of the shared cache and trusts it.
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-02-25T10:04:00Z",
                "toolUseResult": {
                    "type": "update",
                    "structuredPatch": [{"lines": [" ctx", "+add1", "+add2", "-del1"]}]
                }
            }),
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-02-25T10:03:00Z",
                "message": {"role": "user", "content": [{
                    "type": "tool_result",
                    "tool_use_id": "tu_2",
                    "content": "fail",
                    "is_error": true
                }]}
            }),
        ];
        {
            let mut f = std::fs::File::create(&path).unwrap();
            for e in &entries {
                writeln!(f, "{}", serde_json::to_string(e).unwrap()).unwrap();
            }
        }

        // Path 1: a fresh parse builds the slices and writes the cache entry.
        let mut cache_a = Some(crate::infrastructure::Cache::new_empty());
        let fresh = DailyGrouper::parse_and_build_sessions(
            &path,
            &mut cache_a,
            &mut std::collections::HashSet::new(),
        );
        let entry_from_grouper = cache_a
            .as_ref()
            .unwrap()
            .get(&path)
            .expect("grouper entry")
            .clone();

        // Path 2: the same slices rebuilt from that entry alone.
        let rebuilt = DailyGrouper::build_sessions_from_cache(&path, &entry_from_grouper);

        std::fs::remove_file(&path).ok();

        // The day slices carry the usage the file's entries billed.
        let usage = entry_from_grouper
            .daily_stats
            .values()
            .flat_map(|d| d.tokens_by_model.values())
            .fold((0, 0, 0, 0), |a, t| {
                (
                    a.0 + t.input_tokens,
                    a.1 + t.output_tokens,
                    a.2 + t.cache_creation_tokens,
                    a.3 + t.cache_read_tokens,
                )
            });
        assert_eq!(usage, (100, 50, 200, 300));
        // The grouper wrote this entry cold; the churn it persisted has to be
        // the real count, not the default a forgotten accumulator leaves.
        assert_eq!(
            entry_from_grouper.daily_stats.values().fold(
                crate::domain::LineChurn::default(),
                |mut a, d| {
                    a.add(d.line_churn);
                    a
                }
            ),
            crate::domain::LineChurn {
                added: 2,
                removed: 1
            },
            "DailyGrouper persisted churn"
        );
        // One typed prompt ("hello"); the tool results under the user role
        // must not count as prompts.
        let prompts = |e: &crate::infrastructure::CachedFileStats| {
            e.daily_stats.values().map(|d| d.prompts).sum::<u64>()
        };
        assert_eq!(
            prompts(&entry_from_grouper),
            1,
            "DailyGrouper persisted prompts"
        );
        // Tool results land on their day, so a filtered view can count them.
        let results = |e: &crate::infrastructure::CachedFileStats| {
            e.daily_stats
                .values()
                .map(|d| (d.tool_successes, d.tool_errors))
                .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
        };
        assert_eq!(
            results(&entry_from_grouper),
            (1, 1),
            "DailyGrouper per-day tool results"
        );

        // Every per-day figure a view reads survives the round trip.
        let figures = |v: &[(NaiveDate, SessionInfo)]| {
            v.iter()
                .map(|(d, s)| {
                    (
                        *d,
                        s.day_input_tokens,
                        s.day_output_tokens,
                        s.day_prompts,
                        s.day_user_msgs,
                        s.day_assistant_msgs,
                        s.day_tool_errors,
                        s.day_tool_successes,
                        s.line_churn,
                        s.day_tool_usage
                            .clone()
                            .into_iter()
                            .collect::<std::collections::BTreeMap<_, _>>(),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            figures(&fresh),
            figures(&rebuilt),
            "a cache rebuild diverged"
        );
    }

    #[test]
    fn test_parse_and_build_sessions_empty_file() {
        let path = std::env::temp_dir().join("ccsight_grouping_empty.jsonl");
        {
            std::fs::File::create(&path).unwrap();
        }
        let sessions = DailyGrouper::parse_and_build_sessions(
            &path,
            &mut None,
            &mut std::collections::HashSet::new(),
        );
        std::fs::remove_file(&path).ok();
        assert!(sessions.is_empty());
    }

    #[test]
    fn test_parse_and_build_sessions_subagent_by_filename() {
        use std::io::Write;
        let path = std::env::temp_dir().join("agent-ccsight_subagent_test.jsonl");
        // A leading line without `sessionId` must not cost the parent link.
        let entries = vec![
            serde_json::json!({"type": "summary", "summary": "s"}),
            serde_json::json!({
                "type": "user",
                "timestamp": "2026-02-25T10:00:00Z",
                "cwd": "/Users/test/projects/task",
                "sessionId": "parent-id",
                "message": {"role": "user", "content": "do task"}
            }),
        ];
        {
            let mut f = std::fs::File::create(&path).unwrap();
            for e in &entries {
                writeln!(f, "{}", serde_json::to_string(e).unwrap()).unwrap();
            }
        }
        let sessions = DailyGrouper::parse_and_build_sessions(
            &path,
            &mut None,
            &mut std::collections::HashSet::new(),
        );
        std::fs::remove_file(&path).ok();

        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].1.is_subagent);
        assert_eq!(
            sessions[0].1.parent_path,
            Some(std::env::temp_dir().join("parent-id.jsonl"))
        );
    }

    #[test]
    fn one_unpriced_slice_leaves_the_rest_of_its_models_cost_counted() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let today = chrono::Local::now().date_naive();
        let priced = make_session_with_tokens("p", 1_000_000, 0, "claude-opus-4-6");
        let mut fast = priced.clone();
        fast.file_path = PathBuf::from("/tmp/test/fast.jsonl");
        if let Some(t) = fast.day_tokens_by_model.get_mut("claude-opus-4-6") {
            t.non_standard_speed = true;
        }
        let expected = priced.cost(crate::aggregator::CostCalculator::global());
        assert!(expected > 0.0);
        let groups = vec![
            make_daily_group(today, vec![priced]),
            make_daily_group(today - chrono::Duration::days(1), vec![fast]),
        ];
        let costs = cost_summary(&groups);
        assert!(
            (costs.total - expected).abs() < 1e-9,
            "total {}",
            costs.total
        );
        assert_eq!(costs.by_model.len(), 1);
        assert!(
            (costs.by_model[0].1 - expected).abs() < 1e-9,
            "per-model {:?}",
            costs.by_model
        );
        let day_sum: f64 = costs.daily.iter().map(|(_, c)| c).sum();
        assert!(
            (day_sum - costs.total).abs() < 1e-9,
            "rows sum to the total"
        );
    }

    // Claude Code names every subagent transcript `agent-*`; a main
    // transcript can still open on a sidechain entry and must stay a session.
    #[test]
    fn a_main_transcript_opening_on_a_sidechain_entry_is_not_a_subagent() {
        use std::io::Write;
        let path = std::env::temp_dir().join("ccsight_sidechain_first_main_test.jsonl");
        let entries = [
            serde_json::json!({
                "type": "user", "isSidechain": true,
                "timestamp": "2026-02-25T10:00:00Z", "sessionId": "main-id",
                "message": {"role": "user", "content": "warm up"}
            }),
            serde_json::json!({
                "type": "user", "isSidechain": false,
                "timestamp": "2026-02-25T10:01:00Z", "sessionId": "main-id",
                "message": {"role": "user", "content": "real prompt"}
            }),
        ];
        {
            let mut f = std::fs::File::create(&path).unwrap();
            for e in &entries {
                writeln!(f, "{}", serde_json::to_string(e).unwrap()).unwrap();
            }
        }
        let sessions = DailyGrouper::parse_and_build_sessions(
            &path,
            &mut None,
            &mut std::collections::HashSet::new(),
        );
        std::fs::remove_file(&path).ok();
        assert_eq!(sessions.len(), 1);
        assert!(!sessions[0].1.is_subagent);
        assert_eq!(sessions[0].1.parent_path, None);
    }

    #[test]
    fn a_subagent_reports_to_the_transcript_its_session_id_names() {
        let flat = Path::new("/p/slug/agent-a.jsonl");
        let nested = Path::new("/p/slug/pid/subagents/agent-a.jsonl");
        let workflow = Path::new("/p/slug/pid/subagents/workflows/wf_1/agent-a.jsonl");
        let want = Some(PathBuf::from("/p/slug/pid.jsonl"));
        assert_eq!(subagent_parent_path(flat, Some("pid")), want);
        assert_eq!(subagent_parent_path(nested, Some("pid")), want);
        assert_eq!(subagent_parent_path(workflow, Some("pid")), want);
        assert_eq!(subagent_parent_path(flat, None), None);
        // A transcript naming itself is not its own parent.
        assert_eq!(
            subagent_parent_path(Path::new("/p/slug/pid.jsonl"), Some("pid")),
            None
        );
    }

    #[test]
    fn a_subagent_counts_under_its_parents_project_on_every_day() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let mut parent = make_session_with_tokens("~/repo", 1_000, 0, "claude-opus-4-6");
        parent.file_path = PathBuf::from("/p/slug/pid.jsonl");
        let sub = |name: &str, parent_path: Option<&str>| {
            let mut s = make_session_with_tokens("~/repo/scratch", 1_000, 0, "claude-opus-4-6");
            s.file_path = PathBuf::from(format!("/p/slug/pid/subagents/{name}.jsonl"));
            s.is_subagent = true;
            s.parent_path = parent_path.map(PathBuf::from);
            s
        };
        let today = chrono::Local::now().date_naive();
        let mut groups = vec![
            make_daily_group(
                today,
                vec![
                    parent.clone(),
                    sub("agent-a", Some("/p/slug/pid.jsonl")),
                    sub("agent-orphan", Some("/p/slug/gone.jsonl")),
                    sub("agent-unowned", None),
                ],
            ),
            make_daily_group(
                today - chrono::Duration::days(1),
                vec![sub("agent-a", Some("/p/slug/pid.jsonl"))],
            ),
        ];
        let before = crate::aggregator::Stats::from_groups(&groups);

        file_subagents_under_parent_projects(&mut groups);

        let project = |day: usize, i: usize| groups[day].sessions[i].project_name.as_str();
        assert_eq!(project(0, 1), "~/repo");
        assert_eq!(project(1, 0), "~/repo", "a later day follows too");
        assert_eq!(project(0, 2), "~/repo/scratch", "no parent on record");
        assert_eq!(project(0, 3), "~/repo/scratch", "no parent at all");
        let after = crate::aggregator::Stats::from_groups(&groups);
        assert_eq!(after.total_tokens, before.total_tokens);
        assert_eq!(after.project_stats["~/repo"].tokens, 3_000);
        assert_eq!(after.project_stats["~/repo"].sessions, 1);
    }

    #[test]
    fn subagent_spend_rides_on_the_parent_without_touching_its_own_cost() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let calculator = crate::aggregator::CostCalculator::global();
        let mut parent = make_session_with_tokens("proj", 1_000_000, 0, "claude-opus-4-6");
        parent.file_path = PathBuf::from("/p/slug/pid.jsonl");
        let sub = |name: &str, day_offset: i64| {
            let mut s = make_session_with_tokens("proj", 1_000_000, 0, "claude-opus-4-6");
            s.file_path = PathBuf::from(format!("/p/slug/pid/subagents/{name}.jsonl"));
            s.is_subagent = true;
            s.parent_path = Some(parent.file_path.clone());
            s.day_first_timestamp -= chrono::Duration::days(day_offset);
            s
        };
        let unit = parent.cost(calculator);
        assert!(unit > 0.0);
        let mut stranger = sub("agent-other", 0);
        stranger.parent_path = Some(PathBuf::from("/p/slug/other.jsonl"));
        let today = chrono::Local::now().date_naive();
        let groups = vec![
            make_daily_group(
                today,
                vec![
                    parent.clone(),
                    sub("agent-a", 0),
                    sub("agent-b", 0),
                    stranger,
                ],
            ),
            make_daily_group(today - chrono::Duration::days(1), vec![sub("agent-a", 1)]),
        ];

        let day = groups[0].subagent_spend(&parent.file_path);
        assert_eq!(
            groups[0]
                .subagent_spend_by_parent()
                .get(parent.file_path.as_path()),
            Some(&day)
        );
        assert_eq!(day.count, 2);
        assert_eq!(day.work_tokens, 2 * parent.work_tokens());
        assert!((day.cost - 2.0 * unit).abs() < 1e-9);
        assert_eq!(day_subagent_spend(&parent, &groups), day);

        let solo = compute_session_cumulative(&parent.file_path, &groups);
        let by_path = cumulative_by_path(&groups);
        let owned = cumulative_owned_by_path(&groups);
        for cum in [
            &solo,
            &by_path[parent.file_path.as_path()].0,
            &owned[&parent.file_path],
        ] {
            assert!(
                (cum.cost - unit).abs() < 1e-9,
                "own cost stays the session's"
            );
            assert!(
                (cum.subagents.cost - 3.0 * unit).abs() < 1e-9,
                "both days' subagents"
            );
            assert!((cum.cost_with_subagents().0 - 4.0 * unit).abs() < 1e-9);
        }
    }
}
