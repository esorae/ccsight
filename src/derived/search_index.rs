use std::collections::HashMap;
use std::fs;
use std::ops::Bound;
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, RangeQuery};
use tantivy::schema::{
    FAST, Field, INDEXED, IndexRecordOption, OwnedValue, STORED, STRING, Schema, TextFieldIndexing,
    TextOptions,
};
use tantivy::tokenizer::{LowerCaser, NgramTokenizer, TextAnalyzer};
use tantivy::{
    DocId, Index, IndexReader, IndexWriter, ReloadPolicy, Score, SegmentReader, TantivyDocument,
    Term, doc,
};

use chrono::{Local, NaiveDate};

use crate::aggregator::DailyGroup;
use crate::domain::{EntryType, Role};
use crate::infrastructure::{PARSE_BUDGET_BYTES, byte_budget_chunks};
use crate::parser::JsonlParser;
use crate::search::{SearchMatchType, SearchResult, extract_snippet};

const INDEX_VERSION: u32 = 11;

fn is_index_dir(name: &str) -> bool {
    name == "index" || name.starts_with("index-v")
}
const TOKENIZER_NAME: &str = "ngram23";
const MSG_TS_FIELD: &str = "msg_ts";
/// Age at which a match's recency bonus halves.
const RECENCY_HALF_LIFE_SECS: f64 = 14.0 * 24.0 * 3600.0;

/// A match's relevance multiplier: up to 2 for one written now, falling
/// towards 1 with age, so recency lifts a match but never buries an old one.
fn recency_boost(age_secs: i64) -> Score {
    let age = age_secs.max(0) as f64;
    (1.0 + 0.5f64.powf(age / RECENCY_HALF_LIFE_SECS)) as Score
}

/// `(mtime secs, size)`: two writes within one second differ in size.
type FileStamp = (u64, u64);

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    files: HashMap<String, FileStamp>,
}

struct Fields {
    session_path: Field,
    /// The session a hit belongs to: a subagent's parent, else `session_path`.
    owner_path: Field,
    day_idx: Field,
    session_idx: Field,
    role: Field,
    text: Field,
    msg_ts: Field,
}

struct ParsedDoc {
    session_path: String,
    owner_path: String,
    day_idx: u64,
    session_idx: u64,
    role: String,
    text: String,
    msg_ts: Option<i64>,
}

pub struct SearchIndex {
    reader: IndexReader,
    fields: Fields,
    query_parser: QueryParser,
    /// Opened as it was on disk, short of some message written since.
    pub(crate) behind: bool,
}

fn get_u64(doc: &TantivyDocument, field: Field) -> u64 {
    doc.get_first(field)
        .map(OwnedValue::from)
        .and_then(|v| match v {
            OwnedValue::U64(n) => Some(n),
            _ => None,
        })
        .unwrap_or(0)
}

fn get_i64(doc: &TantivyDocument, field: Field) -> Option<i64> {
    doc.get_first(field)
        .map(OwnedValue::from)
        .and_then(|v| match v {
            OwnedValue::I64(n) => Some(n),
            _ => None,
        })
}

/// Epoch-second bounds of inclusive local dates; UTC seconds keep the stored
/// value independent of the zone the index was built in.
fn local_day_bounds(from: Option<NaiveDate>, to: Option<NaiveDate>) -> (Bound<i64>, Bound<i64>) {
    // A zone that springs forward at midnight has no 00:00 that day; the
    // day then starts at the first hour that exists, not at "unbounded".
    let start_of = |d: NaiveDate| {
        (0..3).find_map(|h| {
            d.and_hms_opt(h, 0, 0)
                .and_then(|t| t.and_local_timezone(Local).earliest())
                .map(|t| t.timestamp())
        })
    };
    let lower = from
        .and_then(start_of)
        .map_or(Bound::Unbounded, Bound::Included);
    let upper = to
        .and_then(|d| d.succ_opt())
        .and_then(start_of)
        .map_or(Bound::Unbounded, Bound::Excluded);
    (lower, upper)
}

fn get_str(doc: &TantivyDocument, field: Field) -> String {
    doc.get_first(field)
        .map(OwnedValue::from)
        .and_then(|v| match v {
            OwnedValue::Str(s) => Some(s),
            _ => None,
        })
        .unwrap_or_default()
}

fn register_tokenizer(index: &Index) {
    let ngram = TextAnalyzer::builder(NgramTokenizer::new(2, 3, false).unwrap())
        .filter(LowerCaser)
        .build();
    index.tokenizers().register(TOKENIZER_NAME, ngram);
}

fn build_file_map(daily_groups: &[DailyGroup]) -> HashMap<String, FileStamp> {
    index_tasks(daily_groups)
        .into_iter()
        .map(|t| {
            let key = t.path.to_string_lossy().to_string();
            (key, crate::infrastructure::file_stamp(&t.path))
        })
        .collect()
}

/// Sessions new or written to since indexing, whose messages the index lacks.
fn changed_file_count(
    old: &HashMap<String, FileStamp>,
    current: &HashMap<String, FileStamp>,
) -> usize {
    current
        .iter()
        .filter(|(path, mtime)| old.get(*path) != Some(*mtime))
        .count()
}

fn parse_session(task: &IndexTask) -> Vec<ParsedDoc> {
    let Ok(entries) = JsonlParser::parse_file(&task.path) else {
        return Vec::new();
    };
    let path_str = task.path.to_string_lossy().to_string();
    let owner_str = task.owner.to_string_lossy().to_string();
    let subagent = task.owner != task.path;

    entries
        .iter()
        .filter(|e| e.entry_type == EntryType::User || e.entry_type == EntryType::Assistant)
        .filter_map(|e| {
            let message = e.message.as_ref()?;
            let text = message.content.extract_text();
            if text.is_empty() {
                return None;
            }
            let role = match (message.role.clone(), subagent) {
                (Role::User, false) => "User",
                (Role::Assistant, false) => "AI",
                (Role::User, true) => "To subagent",
                (Role::Assistant, true) => "Subagent",
                _ => return None,
            };
            Some(ParsedDoc {
                session_path: path_str.clone(),
                owner_path: owner_str.clone(),
                day_idx: task.day_idx as u64,
                session_idx: task.session_idx as u64,
                role: role.to_string(),
                text,
                msg_ts: e.timestamp.map(|t| t.timestamp()),
            })
        })
        .collect()
}

/// Tightened `LogMergePolicy` for 30s-cadence incremental writes:
/// `min_num_segments=3` and `del_docs_ratio_before_merge=0.3` (defaults
/// 8 / 1.0 let segments and `.del` files accumulate forever). Paired
/// with `wait_merging_threads` in `build` / `update_or_build`.
fn install_merge_policy(writer: &IndexWriter) {
    let mut policy = tantivy::indexer::LogMergePolicy::default();
    policy.set_min_num_segments(3);
    policy.set_del_docs_ratio_before_merge(0.3);
    writer.set_merge_policy(Box::new(policy));
}

fn write_docs(writer: &IndexWriter, fields: &Fields, docs: &[ParsedDoc]) -> anyhow::Result<()> {
    for d in docs {
        let mut document = doc!(
            fields.session_path => d.session_path.clone(),
            fields.owner_path => d.owner_path.clone(),
            fields.day_idx => d.day_idx,
            fields.session_idx => d.session_idx,
            fields.role => d.role.clone(),
            fields.text => d.text.clone(),
        );
        if let Some(ts) = d.msg_ts {
            document.add_i64(fields.msg_ts, ts);
        }
        writer.add_document(document)?;
    }
    Ok(())
}

/// One transcript to index, placed at its owning session's newest day.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexTask {
    day_idx: usize,
    session_idx: usize,
    path: PathBuf,
    /// The user session a hit is reported as: a subagent's parent, else `path`.
    owner: PathBuf,
}

/// One task per transcript, at its owner's newest day. A file appears in every
/// day group it was active on, and each task parses the whole file, so a task
/// per appearance indexes a long-running session once per active day — its
/// copies then crowd every other session out of a result page. A subagent is
/// indexed under its parent; one without a parent session is not indexed.
fn index_tasks(daily_groups: &[DailyGroup]) -> Vec<IndexTask> {
    let mut owners: HashMap<&Path, (usize, usize)> = HashMap::new();
    for (day_idx, group) in daily_groups.iter().enumerate() {
        for (session_idx, s) in group.user_sessions().enumerate() {
            owners.entry(&s.file_path).or_insert((day_idx, session_idx));
        }
    }
    let mut seen = std::collections::HashSet::new();
    daily_groups
        .iter()
        .flat_map(|g| g.sessions.iter())
        .filter_map(|s| {
            let owner = if s.is_subagent {
                s.parent_path.as_deref()?
            } else {
                &s.file_path
            };
            let &(day_idx, session_idx) = owners.get(owner)?;
            seen.insert(&s.file_path).then(|| IndexTask {
                day_idx,
                session_idx,
                path: s.file_path.clone(),
                owner: owner.to_path_buf(),
            })
        })
        .collect()
}

/// Sessions in the first-run head commit. `daily_groups` is newest-first,
/// so the head covers the most recent (most-searched) sessions and the
/// early handle makes search usable within seconds of a cold start.
const FIRST_COMMIT_SESSIONS: usize = 200;

/// Parse `tasks` in bounded chunks, writing each chunk before parsing the
/// next. Does not commit — the caller decides commit points, so bounding
/// memory costs no extra segment flushes.
fn index_in_chunks(
    writer: &IndexWriter,
    fields: &Fields,
    tasks: &[IndexTask],
) -> anyhow::Result<()> {
    for chunk in byte_budget_chunks(tasks, PARSE_BUDGET_BYTES, |t| &t.path) {
        let parsed: Vec<ParsedDoc> = chunk.par_iter().flat_map(parse_session).collect();
        write_docs(writer, fields, &parsed)?;
    }
    Ok(())
}

impl SearchIndex {
    pub fn update_or_build(daily_groups: &[DailyGroup]) -> anyhow::Result<Self> {
        Self::update_or_build_with_early(daily_groups, &|_| {})
    }

    /// Same as `update_or_build`, but on a full (first-run) build `early`
    /// receives a read handle right after the head chunk commits, so the
    /// caller can serve searches while the tail is still indexing. The
    /// early handle's snapshot is frozen — the caller must replace it
    /// with the returned final handle.
    pub fn update_or_build_with_early(
        daily_groups: &[DailyGroup],
        early: &dyn Fn(Self),
    ) -> anyhow::Result<Self> {
        let index_dir = Self::index_path()?;

        if !index_dir.exists() {
            return Self::build(daily_groups, early);
        }

        let manifest_path = index_dir.join("manifest.json");
        let manifest = match fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|data| serde_json::from_str::<Manifest>(&data).ok())
        {
            Some(m) if m.version == INDEX_VERSION => m,
            _ => return Self::build(daily_groups, early),
        };

        let current_files = build_file_map(daily_groups);

        // Empty manifest with non-empty data = corrupt (filtered groups
        // were saved at some point); rebuild instead of incrementally
        // re-adding every file every launch.
        if manifest.files.is_empty() && !current_files.is_empty() {
            return Self::build(daily_groups, early);
        }

        Self::update_incremental(daily_groups, &index_dir, &manifest, &current_files)
    }

    /// Read-only: building walks every transcript and writing needs a lock
    /// another ccsight process may hold, so either leaves a caller on a
    /// request timeout with nothing. An out-of-date index is still returned —
    /// callers remap hits by `session_path`, as the TUI does — with how many
    /// sessions it has not caught up on.
    pub(crate) fn open_for_read(daily_groups: &[DailyGroup]) -> Option<(Self, usize)> {
        let index_dir = Self::index_path().ok()?;
        let manifest: Manifest = fs::read_to_string(index_dir.join("manifest.json"))
            .ok()
            .and_then(|data| serde_json::from_str(&data).ok())?;
        if manifest.version != INDEX_VERSION {
            return None;
        }
        let behind = changed_file_count(&manifest.files, &build_file_map(daily_groups));
        let mut index = Self::open_existing(&index_dir).ok()?;
        index.behind = behind > 0;
        Some((index, behind))
    }

    fn build(daily_groups: &[DailyGroup], early: &dyn Fn(Self)) -> anyhow::Result<Self> {
        let index_dir = Self::index_path()?;
        Self::build_in(&index_dir, daily_groups, early, FIRST_COMMIT_SESSIONS)
    }

    /// `index_dir` and `first_chunk` are injectable so tests can build in a
    /// temp dir with a tiny head instead of touching the real index.
    /// A build under `index_dir` for tests outside this module, which must not
    /// reach the developer's real index.
    #[cfg(test)]
    pub(crate) fn build_for_test(
        index_dir: &Path,
        daily_groups: &[DailyGroup],
    ) -> anyhow::Result<Self> {
        Self::build_in(index_dir, daily_groups, &|_| {}, FIRST_COMMIT_SESSIONS)
    }

    fn build_in(
        index_dir: &Path,
        daily_groups: &[DailyGroup],
        early: &dyn Fn(Self),
        first_chunk: usize,
    ) -> anyhow::Result<Self> {
        // Read before the transcripts are: a line written while they are parsed
        // then leaves its file out of date, not silently missing.
        let files = build_file_map(daily_groups);
        if index_dir.exists() {
            // Another ccsight process holding the writer lock is mid-build or
            // mid-update; deleting the directory under it corrupts its index.
            // The probe is dropped before the delete, so no lock outlives it.
            use tantivy::directory::Directory;
            let busy = tantivy::directory::MmapDirectory::open(index_dir).is_ok_and(|d| {
                d.acquire_lock(&tantivy::directory::INDEX_WRITER_LOCK)
                    .is_err()
            });
            if busy {
                anyhow::bail!("search index is being written by another process");
            }
            let _ = fs::remove_dir_all(index_dir);
        }
        fs::create_dir_all(index_dir)?;

        let (schema, fields) = Self::create_schema();
        let dir = tantivy::directory::MmapDirectory::open(index_dir)?;
        let index = Index::open_or_create(dir, schema)?;
        register_tokenizer(&index);

        let mut writer: IndexWriter = index.writer(500_000_000)?;
        install_merge_policy(&writer);

        let tasks = index_tasks(daily_groups);
        let (head, tail) = tasks.split_at(tasks.len().min(first_chunk));
        index_in_chunks(&writer, &fields, head)?;
        writer.commit()?;
        if !tail.is_empty() {
            // Early snapshot covers the head (newest sessions) while the
            // tail is still indexing; skipped when this commit was final.
            if let Ok(handle) = Self::open_existing(index_dir) {
                early(handle);
            }
            index_in_chunks(&writer, &fields, tail)?;
            writer.commit()?;
        }
        // Block until merge threads finish; without this, writer drops
        // mid-merge and pending segments leak across reloads. One-time
        // cost; faster steady-state.
        writer.wait_merging_threads()?;

        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        let query_parser = QueryParser::for_index(&index, vec![fields.text]);

        Self::save_manifest(files, index_dir)?;

        Ok(Self {
            reader,
            fields,
            query_parser,
            behind: false,
        })
    }

    fn open_existing(index_dir: &Path) -> anyhow::Result<Self> {
        let (schema, fields) = Self::create_schema();
        let dir = tantivy::directory::MmapDirectory::open(index_dir)?;
        let index = Index::open_or_create(dir, schema)?;
        register_tokenizer(&index);

        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        let query_parser = QueryParser::for_index(&index, vec![fields.text]);

        Ok(Self {
            reader,
            fields,
            query_parser,
            behind: false,
        })
    }

    fn update_incremental(
        daily_groups: &[DailyGroup],
        index_dir: &Path,
        old_manifest: &Manifest,
        current_files: &HashMap<String, FileStamp>,
    ) -> anyhow::Result<Self> {
        let mut to_delete: Vec<String> = Vec::new();
        let mut to_add_paths: Vec<String> = Vec::new();

        // A transcript this run did not list may only be past its `--limit`;
        // the index is shared, so it leaves only when it is gone from disk.
        let mut files = current_files.clone();
        for (path, old_mtime) in &old_manifest.files {
            match current_files.get(path) {
                None if Path::new(path).exists() => {
                    files.insert(path.clone(), *old_mtime);
                }
                None => to_delete.push(path.clone()),
                Some(new_mtime) if new_mtime != old_mtime => {
                    to_delete.push(path.clone());
                    to_add_paths.push(path.clone());
                }
                _ => {}
            }
        }
        for path in current_files.keys() {
            if !old_manifest.files.contains_key(path) {
                // Also deleted first: a run that died between its commit and
                // its manifest left documents no manifest names.
                to_delete.push(path.clone());
                to_add_paths.push(path.clone());
            }
        }
        if to_delete.is_empty() && to_add_paths.is_empty() {
            return Self::open_existing(index_dir);
        }

        let (schema, fields) = Self::create_schema();
        let dir = tantivy::directory::MmapDirectory::open(index_dir)?;
        let index = Index::open_or_create(dir, schema)?;
        register_tokenizer(&index);

        let mut writer: IndexWriter = index.writer(500_000_000)?;
        install_merge_policy(&writer);

        for path in &to_delete {
            writer.delete_term(Term::from_field_text(fields.session_path, path));
        }

        let to_add: std::collections::HashSet<&str> =
            to_add_paths.iter().map(String::as_str).collect();
        let add_tasks: Vec<IndexTask> = index_tasks(daily_groups)
            .into_iter()
            .filter(|t| to_add.contains(t.path.to_string_lossy().as_ref()))
            .collect();

        index_in_chunks(&writer, &fields, &add_tasks)?;
        writer.commit()?;
        // Same merge-threads barrier as `build` — see the comment there.
        // This is the hot path (called every 30s on reload) so the win
        // compounds: each reload finishes its merges before the next one
        // starts, preventing the 339-segment accumulation we hit before.
        writer.wait_merging_threads()?;

        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        let query_parser = QueryParser::for_index(&index, vec![fields.text]);

        Self::save_manifest(files, index_dir)?;

        Ok(Self {
            reader,
            fields,
            query_parser,
            behind: false,
        })
    }

    pub fn search(&self, query_str: &str, limit: usize, snippet_len: usize) -> Vec<SearchResult> {
        self.search_between(query_str, limit, snippet_len, None, None)
    }

    /// Matches whose message was written between the inclusive local dates.
    /// The bound sits inside the query, so `limit` counts in-range messages and
    /// a session's out-of-range hits can't crowd out its in-range one.
    pub fn search_between(
        &self,
        query_str: &str,
        limit: usize,
        snippet_len: usize,
        from: Option<NaiveDate>,
        to: Option<NaiveDate>,
    ) -> Vec<SearchResult> {
        let mut literal = None;
        let text_query = match self.query_parser.parse_query(query_str) {
            Ok(q) => {
                literal = crate::search::LiteralQuery::parse(query_str);
                q
            }
            Err(_) => {
                let escaped = regex::escape(query_str);
                match self.query_parser.parse_query(&format!("/.*{escaped}.*/")) {
                    Ok(q) => q,
                    Err(_) => return Vec::new(),
                }
            }
        };
        let query: Box<dyn Query> = if from.is_none() && to.is_none() {
            text_query
        } else {
            let (lower, upper) = local_day_bounds(from, to);
            let term = |ts| Term::from_field_i64(self.fields.msg_ts, ts);
            let range = RangeQuery::new(lower.map(term), upper.map(term));
            Box::new(BooleanQuery::new(vec![
                (Occur::Must, text_query),
                (Occur::Must, Box::new(range)),
            ]))
        };

        let searcher = self.reader.searcher();
        let now = chrono::Utc::now().timestamp();
        // Hits the literal check drops would otherwise shrink the answer below
        // `limit` matching messages, so fetch extra and stop at `limit` kept.
        let fetch = if literal.is_some() {
            limit.saturating_mul(4)
        } else {
            limit
        };
        let collector = TopDocs::with_limit(fetch).tweak_score(move |segment: &SegmentReader| {
            let written = segment
                .fast_fields()
                .i64(MSG_TS_FIELD)
                .ok()
                .map(|c| c.first_or_default_col(0));
            move |doc: DocId, score: Score| {
                let ts = written.as_ref().map_or(0, |c| c.get_val(doc));
                score * recency_boost(now - ts)
            }
        });
        // phrase_scorer can panic on a rapidly edited query: read it as no results.
        let search_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            searcher.search(&query, &collector)
        }));
        let Ok(Ok(top_docs)) = search_result else {
            return Vec::new();
        };

        // Keyed by path: a document keeps the position it was indexed at, and
        // an incremental update leaves unchanged files at stale positions, so
        // two sessions can share one.
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut results = Vec::new();
        let mut kept = 0;

        for (_score, doc_address) in top_docs {
            if kept >= limit {
                break;
            }
            let Ok(doc) = searcher.doc::<TantivyDocument>(doc_address) else {
                continue;
            };
            let text = get_str(&doc, self.fields.text);
            if literal.as_ref().is_some_and(|l| !l.matches(&text)) {
                continue;
            }
            kept += 1;

            let day_idx = get_u64(&doc, self.fields.day_idx) as usize;
            let session_idx = get_u64(&doc, self.fields.session_idx) as usize;
            let session_path = get_str(&doc, self.fields.owner_path);

            if !seen.insert(session_path.clone()) {
                continue;
            }

            let role = get_str(&doc, self.fields.role);
            let message_date = get_i64(&doc, self.fields.msg_ts)
                .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
                .map(|t| t.with_timezone(&Local).date_naive());
            let focus = literal
                .as_ref()
                .and_then(|l| l.first_positive())
                .unwrap_or(query_str);
            let snippet = extract_snippet(&text, focus, snippet_len);

            results.push(SearchResult {
                day_idx,
                session_idx,
                snippet: Some(format!("[{role}] {snippet}")),
                match_type: SearchMatchType::Content,
                // The (day_idx, session_idx) pair was captured at index build
                // time. After a project/period filter shrinks the live
                // daily_groups, the caller must remap using this path before
                // pushing the result into `state.search_results`.
                session_path: Some(session_path),
                message_date,
            });
        }

        results
    }

    /// Every version's index, for `--clear-cache`.
    pub fn clear_index() -> anyhow::Result<()> {
        let base = crate::infrastructure::index_dir()?;
        let Some(dir) = base.parent() else {
            return Ok(());
        };
        for entry in fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_index_dir)
            {
                fs::remove_dir_all(&path)?;
            }
        }
        Ok(())
    }

    fn create_schema() -> (Schema, Fields) {
        let mut schema_builder = Schema::builder();
        let session_path = schema_builder.add_text_field("session_path", STRING | STORED);
        let owner_path = schema_builder.add_text_field("owner_path", STRING | STORED);
        let day_idx = schema_builder.add_u64_field("day_idx", STORED);
        let session_idx = schema_builder.add_u64_field("session_idx", STORED);
        let role = schema_builder.add_text_field("role", STRING | STORED);

        let text_indexing = TextFieldIndexing::default()
            .set_tokenizer(TOKENIZER_NAME)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions);
        let text_options = TextOptions::default()
            .set_indexing_options(text_indexing)
            .set_stored();
        let text = schema_builder.add_text_field("text", text_options);
        let msg_ts = schema_builder.add_i64_field(MSG_TS_FIELD, INDEXED | STORED | FAST);

        let schema = schema_builder.build();
        let fields = Fields {
            session_path,
            owner_path,
            day_idx,
            session_idx,
            role,
            text,
            msg_ts,
        };
        (schema, fields)
    }

    /// One directory per index version, for the reason `Cache` keeps one
    /// file per version: an older build still running rebuilds only its own.
    fn index_path() -> anyhow::Result<PathBuf> {
        let path =
            crate::infrastructure::index_dir()?.with_file_name(format!("index-v{INDEX_VERSION}"));
        if let Some(dir) = path.parent() {
            crate::infrastructure::prune_stale_versions(
                dir,
                &path,
                is_index_dir,
                crate::infrastructure::STALE_VERSION_AFTER,
            );
        }
        Ok(path)
    }

    fn save_manifest(files: HashMap<String, FileStamp>, index_dir: &Path) -> anyhow::Result<()> {
        let manifest = Manifest {
            version: INDEX_VERSION,
            files,
        };
        let manifest_path = index_dir.join("manifest.json");
        let json = serde_json::to_string(&manifest)?;
        fs::write(manifest_path, json)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_map(entries: &[(&str, u64)]) -> HashMap<String, FileStamp> {
        entries
            .iter()
            .map(|(p, m)| ((*p).to_string(), (*m, 0)))
            .collect()
    }

    #[test]
    fn a_moved_mtime_or_a_new_session_counts_as_behind() {
        let old = file_map(&[("a.jsonl", 10), ("b.jsonl", 20)]);
        let moved = file_map(&[("a.jsonl", 10), ("b.jsonl", 99)]);
        assert_eq!(changed_file_count(&old, &moved), 1);
        let added = file_map(&[("a.jsonl", 10), ("b.jsonl", 20), ("c.jsonl", 5)]);
        assert_eq!(changed_file_count(&old, &added), 1);
        // A removed session has nothing left to catch up on.
        let removed = file_map(&[("a.jsonl", 10)]);
        assert_eq!(changed_file_count(&old, &removed), 0);
    }

    #[test]
    fn a_multi_day_session_is_indexed_once_at_its_newest_day() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let newer = chrono::Local::now().date_naive();
        let older = newer - chrono::Duration::days(1);
        let at = |p: &str| {
            let mut s = make_session("proj", None, None);
            s.file_path = PathBuf::from(p);
            s
        };
        let groups = vec![
            make_daily_group(newer, vec![at("/s/multi")]),
            make_daily_group(older, vec![at("/s/old"), at("/s/multi")]),
        ];
        let tasks = index_tasks(&groups);
        let multi: Vec<_> = tasks
            .iter()
            .filter(|t| t.path == Path::new("/s/multi"))
            .collect();
        assert_eq!(multi.len(), 1, "indexed once per active day");
        assert_eq!(
            (multi[0].day_idx, multi[0].session_idx),
            (0, 0),
            "not at its newest day"
        );
        assert_eq!(tasks.len(), 2);
    }

    #[test]
    fn a_build_leaves_an_index_alone_while_another_writer_holds_it() {
        let index_dir = std::env::temp_dir().join(format!("ccsight-locked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&index_dir);
        SearchIndex::build_in(&index_dir, &[], &|_| {}, FIRST_COMMIT_SESSIONS).unwrap();

        let (schema, _) = SearchIndex::create_schema();
        let dir = tantivy::directory::MmapDirectory::open(&index_dir).unwrap();
        let held = Index::open_or_create(dir, schema).unwrap();
        let writer: IndexWriter = held.writer(15_000_000).unwrap();

        assert!(
            SearchIndex::build_in(&index_dir, &[], &|_| {}, FIRST_COMMIT_SESSIONS).is_err(),
            "a build must not start under another writer"
        );
        assert!(
            index_dir.join("meta.json").exists(),
            "the held index was deleted"
        );

        drop(writer);
        assert!(SearchIndex::build_in(&index_dir, &[], &|_| {}, FIRST_COMMIT_SESSIONS).is_ok());
        let _ = fs::remove_dir_all(&index_dir);
    }

    // A hit names who wrote the message, and a subagent's side reads as such.
    #[test]
    fn each_message_is_labelled_by_its_writer_and_session_kind() {
        let dir = std::env::temp_dir().join(format!("ccsight-roles-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let line = |kind: &str, uuid: &str| {
            format!(
                r#"{{"type":"{kind}","uuid":"{uuid}","timestamp":"2026-01-10T10:00:00Z","message":{{"role":"{kind}","content":"hi"}}}}"# // lint-ok: date-literal
            )
        };
        fs::write(
            &path,
            [line("user", "u1"), line("assistant", "a1")].join("\n"),
        )
        .unwrap();
        let roles = |owner: &Path| -> Vec<String> {
            let task = IndexTask {
                day_idx: 0,
                session_idx: 0,
                path: path.clone(),
                owner: owner.to_path_buf(),
            };
            parse_session(&task).into_iter().map(|d| d.role).collect()
        };
        assert_eq!(roles(&path), ["User", "AI"]);
        assert_eq!(
            roles(&dir.join("parent.jsonl")),
            ["To subagent", "Subagent"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_identical_map_is_not_behind() {
        let m = file_map(&[("a.jsonl", 10), ("b.jsonl", 20)]);
        assert_eq!(changed_file_count(&m, &m), 0);
    }

    #[test]
    fn test_index_path() {
        let path = SearchIndex::index_path().unwrap();
        assert!(path.to_string_lossy().contains(".ccsight/index"));
    }

    #[test]
    fn test_create_schema() {
        let (schema, _fields) = SearchIndex::create_schema();
        assert!(schema.get_field("text").is_ok());
        assert!(schema.get_field("role").is_ok());
        assert!(schema.get_field("day_idx").is_ok());
        assert!(schema.get_field("session_idx").is_ok());
        assert!(schema.get_field("session_path").is_ok());
    }

    // `build_in`, not `build`: the latter resolves the real user index, and
    // building empty groups there replaces it with an index holding nothing.
    #[test]
    fn test_build_with_empty_groups() {
        let groups: Vec<DailyGroup> = vec![];
        let index_dir = std::env::temp_dir().join(format!("ccsight-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&index_dir);
        let index =
            SearchIndex::build_in(&index_dir, &groups, &|_| {}, FIRST_COMMIT_SESSIONS).unwrap();
        let results = index.search("test", 10, 50);
        assert!(results.is_empty());
        let _ = fs::remove_dir_all(&index_dir);
    }

    // Session sizes span orders of magnitude, so the guard has to be a byte
    // budget: a session-count batch still holds most of the corpus whenever the
    // large transcripts happen to fall in one batch.
    #[test]
    fn byte_budget_chunks_bound_each_batch_and_keep_every_task() {
        let dir = std::env::temp_dir().join(format!("ccsight-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, bytes: usize| -> PathBuf {
            let p = dir.join(name);
            std::fs::write(&p, vec![b'x'; bytes]).unwrap();
            p
        };
        // The first entry is over budget on its own: without the "at least one
        // task per batch" guard that produces an empty leading batch.
        let sizes = [500usize, 100, 100, 100, 500, 100];
        let tasks: Vec<IndexTask> = sizes
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let path = make(&format!("f{i}"), *b);
                IndexTask {
                    day_idx: 0,
                    session_idx: i,
                    owner: path.clone(),
                    path,
                }
            })
            .collect();

        let chunks = byte_budget_chunks(&tasks, 250, |t| &t.path);
        let total: usize = chunks.iter().map(|c| c.len()).sum();
        assert_eq!(total, tasks.len(), "a task went missing");
        assert!(
            chunks.iter().all(|c| !c.is_empty()),
            "an empty batch would flush nothing"
        );
        for c in &chunks {
            let bytes: u64 = c
                .iter()
                .map(|t| std::fs::metadata(&t.path).map_or(0, |m| m.len()))
                .sum();
            assert!(
                bytes <= 250 || c.len() == 1,
                "only a single over-budget file may exceed the budget"
            );
        }
        assert!(chunks.len() > 1, "the budget has to split this input");

        assert!(
            byte_budget_chunks(&[], 250, |t: &IndexTask| &t.path).is_empty(),
            "no tasks means no batches"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The indexer parses in bounded batches so a cold build does not hold the
    // whole corpus of message text at once. Every session still has to reach
    // the index — a dropped batch would be invisible except as a search miss.
    #[test]
    fn every_session_is_indexed_across_parse_chunk_boundaries() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};

        let dir = std::env::temp_dir().join(format!("ccsight-chunkidx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Enough sessions that the byte budget splits them several times over.
        let count = 37usize;
        let mut sessions = Vec::with_capacity(count);
        for i in 0..count {
            let p = dir.join(format!("s{i}.jsonl"));
            std::fs::write(
                &p,
                format!(
                    r#"{{"type":"user","uuid":"u{i}","timestamp":"2026-01-10T10:00:00Z","sessionId":"s{i}","message":{{"role":"user","content":"needle{i} shared"}}}}"#
                ),
            )
            .unwrap();
            let mut sess = make_session("p", None, None);
            sess.file_path = p;
            sessions.push(sess);
        }
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(); // lint-ok: date-literal
        let groups = vec![make_daily_group(date, sessions)];

        let index_dir = dir.join("index");
        let index =
            SearchIndex::build_in(&index_dir, &groups, &|_| {}, FIRST_COMMIT_SESSIONS).unwrap();

        assert_eq!(
            index.search("shared", count + 10, 50).len(),
            count,
            "a parse batch went missing between chunks"
        );
        for i in [0, count / 2, count - 1] {
            assert_eq!(
                index.search(&format!("needle{i}"), 10, 50).len(),
                1,
                "session {i} is not searchable"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    // Recency lifts a match by at most double and never below its own
    // relevance, halving its lift every half-life.
    #[test]
    fn the_recency_boost_lifts_new_matches_without_burying_old_ones() {
        let half = RECENCY_HALF_LIFE_SECS as i64;
        assert!((recency_boost(0) - 2.0).abs() < 1e-6);
        assert!((recency_boost(half) - 1.5).abs() < 1e-6);
        assert!((recency_boost(2 * half) - 1.25).abs() < 1e-6);
        assert!(
            recency_boost(i64::MAX) >= 1.0,
            "an ancient match keeps its relevance"
        );
        assert!(
            recency_boost(-5) <= 2.0,
            "a clock skew past now caps at the newest"
        );
    }

    // Two equally relevant matches come back newest first.
    #[test]
    fn of_equal_matches_the_newer_message_ranks_first() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let dir = std::env::temp_dir().join(format!("ccsight-recency-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let session = |name: &str, days_ago: i64| {
            let at = (chrono::Utc::now() - chrono::Duration::days(days_ago)).to_rfc3339();
            let p = dir.join(format!("{name}.jsonl"));
            std::fs::write(
                &p,
                format!(
                    r#"{{"type":"user","uuid":"{name}","timestamp":"{at}","message":{{"role":"user","content":"needle"}}}}"#
                ),
            )
            .unwrap();
            let mut s = make_session("p", None, None);
            s.file_path = p;
            s
        };
        let today = Local::now().date_naive();
        let groups = vec![
            make_daily_group(today - chrono::Duration::days(90), vec![session("old", 90)]),
            make_daily_group(today, vec![session("new", 0)]),
        ];
        let index =
            SearchIndex::build_in(&dir.join("index"), &groups, &|_| {}, FIRST_COMMIT_SESSIONS)
                .unwrap();
        let order: Vec<String> = index
            .search("needle", 10, 50)
            .into_iter()
            .filter_map(|r| r.session_path)
            .collect();
        assert_eq!(order.len(), 2);
        assert!(order[0].ends_with("new.jsonl"), "{order:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The n-gram index answers "every fragment occurs somewhere", so a hit
    // stands only when its message really holds the words and phrases asked.
    #[test]
    fn a_hit_needs_the_query_words_not_just_their_fragments() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let dir = std::env::temp_dir().join(format!("ccsight-literal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let at = chrono::Utc::now().to_rfc3339();
        let session = |name: &str, text: &str| {
            let p = dir.join(format!("{name}.jsonl"));
            std::fs::write(
                &p,
                format!(
                    r#"{{"type":"user","uuid":"{name}","timestamp":"{at}","message":{{"role":"user","content":"{text}"}}}}"#
                ),
            )
            .unwrap();
            let mut s = make_session("p", None, None);
            s.file_path = p;
            s
        };
        let groups = vec![make_daily_group(
            Local::now().date_naive(),
            vec![
                session("word", "the Needle is here"),
                session("fragments", "nee eed edl dle"),
                session("phrase", "a red apple"),
                session("reversed", "apple is red"),
                session("both", "needle and hay"),
            ],
        )];
        let index =
            SearchIndex::build_in(&dir.join("index"), &groups, &|_| {}, FIRST_COMMIT_SESSIONS)
                .unwrap();
        let names = |q: &str| {
            let mut v: Vec<String> = index
                .search(q, 50, 50)
                .into_iter()
                .filter_map(|r| r.session_path)
                .map(|p| {
                    p.rsplit('/')
                        .next()
                        .unwrap_or("")
                        .trim_end_matches(".jsonl")
                        .to_string()
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(names("needle"), ["both", "word"]);
        assert_eq!(names("\"red apple\""), ["phrase"]);
        assert_eq!(names("+needle +hay"), ["both"]);
        assert_eq!(
            names("needle apple"),
            ["both", "phrase", "reversed", "word"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A subagent's words are part of its parent session: a hit there names the
    // parent. A subagent with no parent session has nowhere to be reported.
    #[test]
    fn a_subagent_hit_is_reported_as_its_parent_session() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let dir = std::env::temp_dir().join(format!("ccsight-subhit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let at = chrono::Utc::now().to_rfc3339();
        let file = |name: &str, text: &str| {
            let p = dir.join(format!("{name}.jsonl"));
            std::fs::write(
                &p,
                format!(
                    r#"{{"type":"assistant","uuid":"{name}","timestamp":"{at}","message":{{"role":"assistant","content":[{{"type":"text","text":"{text}"}}]}}}}"#
                ),
            )
            .unwrap();
            p
        };
        let mut parent = make_session("p", None, None);
        parent.file_path = file("parent", "plain words");
        let mut sub = make_session("p", None, None);
        sub.file_path = file("agent-a1", "needle inside");
        sub.is_subagent = true;
        sub.parent_path = Some(parent.file_path.clone());
        let mut orphan = make_session("p", None, None);
        orphan.file_path = file("orphan", "needle too");
        orphan.is_subagent = true;
        let groups = vec![make_daily_group(
            Local::now().date_naive(),
            vec![parent.clone(), sub, orphan],
        )];

        let index =
            SearchIndex::build_in(&dir.join("index"), &groups, &|_| {}, FIRST_COMMIT_SESSIONS)
                .unwrap();
        let hits = index.search("needle", 10, 50);
        assert_eq!(hits.len(), 1, "the orphan is not indexed");
        assert_eq!(
            hits[0].session_path.as_deref(),
            Some(parent.file_path.to_string_lossy().as_ref())
        );
        assert_eq!((hits[0].day_idx, hits[0].session_idx), (0, 0));
        assert!(
            hits[0]
                .snippet
                .as_deref()
                .unwrap_or("")
                .starts_with("[Subagent]")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_sessions_sharing_a_stale_position_both_come_back() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let dir = std::env::temp_dir().join(format!("ccsight-stalepos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let session = |name: &str| {
            let p = dir.join(format!("{name}.jsonl"));
            std::fs::write(
                &p,
                format!(
                    r#"{{"type":"user","uuid":"{name}","timestamp":"2026-01-10T10:00:00Z","message":{{"role":"user","content":"needle"}}}}"#
                ),
            )
            .unwrap();
            let mut s = make_session("p", None, None);
            s.file_path = p;
            s
        };
        let day = |n: u32| NaiveDate::from_ymd_opt(2026, 1, n).unwrap(); // lint-ok: date-literal
        let index_dir = dir.join("index");
        let a = session("a");
        // `a` is indexed at (0, 0); a newer day then takes position 0 and its
        // new session `b` is indexed there too, while unchanged `a` keeps it.
        drop(
            SearchIndex::build_in(
                &index_dir,
                &[make_daily_group(day(10), vec![a.clone()])],
                &|_| {},
                FIRST_COMMIT_SESSIONS,
            )
            .unwrap(),
        );
        let later = vec![
            make_daily_group(day(11), vec![session("b")]),
            make_daily_group(day(10), vec![a]),
        ];
        let manifest: Manifest = serde_json::from_str(
            &std::fs::read_to_string(index_dir.join("manifest.json")).unwrap(),
        )
        .unwrap();
        let index =
            SearchIndex::update_incremental(&later, &index_dir, &manifest, &build_file_map(&later))
                .unwrap();
        assert_eq!(index.search("needle", 10, 50).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `count` one-line sessions `s0`, `s1`, … under `dir`, all on one day.
    fn one_day(dir: &Path, count: usize) -> Vec<DailyGroup> {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let sessions = (0..count)
            .map(|i| {
                let path = dir.join(format!("s{i}.jsonl"));
                fs::write(&path, message(&format!("needle{i}"))).unwrap();
                let mut s = make_session("p", None, None);
                s.file_path = path;
                s
            })
            .collect();
        let day = NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(); // lint-ok: date-literal
        vec![make_daily_group(day, sessions)]
    }

    fn message(text: &str) -> String {
        format!(
            r#"{{"type":"user","uuid":"{text}","timestamp":"2026-01-10T10:00:00Z","message":{{"role":"user","content":"{text}"}}}}"#
        ) + "\n"
    }

    fn manifest_of(index_dir: &Path) -> Manifest {
        let json = fs::read_to_string(index_dir.join("manifest.json")).unwrap();
        serde_json::from_str(&json).unwrap()
    }

    fn update(groups: &[DailyGroup], index_dir: &Path) -> SearchIndex {
        let manifest = manifest_of(index_dir);
        SearchIndex::update_incremental(groups, index_dir, &manifest, &build_file_map(groups))
            .unwrap()
    }

    #[test]
    fn a_line_written_during_a_build_is_indexed_by_the_next_update() {
        let dir = std::env::temp_dir().join(format!("ccsight-midbuild-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let groups = one_day(&dir, 2);
        let index_dir = dir.join("index");
        // `early` runs once the head is parsed and before the tail is.
        let append = |_: SearchIndex| {
            let path = dir.join("s0.jsonl");
            let old = fs::read_to_string(&path).unwrap();
            fs::write(&path, old + &message("latecomer")).unwrap();
        };
        drop(SearchIndex::build_in(&index_dir, &groups, &append, 1).unwrap());
        assert_eq!(
            update(&groups, &index_dir)
                .search("latecomer", 10, 50)
                .len(),
            1
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_limited_run_leaves_the_sessions_it_did_not_list() {
        let dir = std::env::temp_dir().join(format!("ccsight-limited-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let all = one_day(&dir, 3);
        let index_dir = dir.join("index");
        drop(SearchIndex::build_in(&index_dir, &all, &|_| {}, 10).unwrap());
        let mut limited = all.clone();
        limited[0].sessions.truncate(1);
        fs::remove_file(dir.join("s2.jsonl")).unwrap();

        let index = update(&limited, &index_dir);
        assert_eq!(index.search("needle1", 10, 50).len(), 1, "still on disk");
        assert_eq!(index.search("needle2", 10, 50).len(), 0, "gone from disk");
        let files = manifest_of(&index_dir).files;
        assert_eq!(files.len(), 2, "{files:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    // The documents reached the index, the manifest naming them did not.
    #[test]
    fn a_run_cut_before_its_manifest_leaves_no_second_copy() {
        let dir = std::env::temp_dir().join(format!("ccsight-cut-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let groups = one_day(&dir, 2);
        let index_dir = dir.join("index");
        drop(SearchIndex::build_in(&index_dir, &groups, &|_| {}, 10).unwrap());
        let mut files = manifest_of(&index_dir).files;
        files.retain(|path, _| !path.contains("s1.jsonl"));
        SearchIndex::save_manifest(files, &index_dir).unwrap();

        let index = update(&groups, &index_dir);
        assert_eq!(index.reader.searcher().num_docs(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_date_bound_keeps_only_messages_written_inside_it() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let dir = std::env::temp_dir().join(format!("ccsight-msgdate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let day = |n: u32| NaiveDate::from_ymd_opt(2026, 1, n).unwrap(); // lint-ok: date-literal
        let line = |uuid: &str, d: NaiveDate| {
            let at = d
                .and_hms_opt(12, 0, 0)
                .and_then(|t| t.and_local_timezone(Local).earliest())
                .unwrap()
                .with_timezone(&chrono::Utc)
                .to_rfc3339();
            format!(
                r#"{{"type":"user","uuid":"{uuid}","timestamp":"{at}","message":{{"role":"user","content":"needle"}}}}"#
            )
        };
        let write = |name: &str, lines: &[String]| {
            let p = dir.join(name);
            std::fs::write(&p, lines.join("\n")).unwrap();
            let mut s = make_session("p", None, None);
            s.file_path = p;
            s
        };
        // `a` matches on days 1 and 3 (twice on 3); `b` only on day 2.
        let a = write(
            "a.jsonl",
            &[line("a1", day(1)), line("a3", day(3)), line("a3b", day(3))],
        );
        let b = write("b.jsonl", &[line("b2", day(2))]);
        let groups = vec![
            make_daily_group(day(3), vec![a.clone()]),
            make_daily_group(day(2), vec![b.clone()]),
            make_daily_group(day(1), vec![a.clone()]),
        ];
        let index =
            SearchIndex::build_in(&dir.join("index"), &groups, &|_| {}, FIRST_COMMIT_SESSIONS)
                .unwrap();
        let hits = |from, to, limit| {
            index
                .search_between("needle", limit, 50, from, to)
                .into_iter()
                .map(|r| (r.session_path.unwrap_or_default(), r.message_date))
                .collect::<Vec<_>>()
        };
        let path = |s: &crate::aggregator::SessionInfo| s.file_path.to_string_lossy().into_owned();

        assert_eq!(
            hits(Some(day(1)), Some(day(1)), 10),
            vec![(path(&a), Some(day(1)))]
        );
        // One slot, and `a` holds more matches — the bound must still admit `b`.
        assert_eq!(
            hits(Some(day(2)), Some(day(2)), 1),
            vec![(path(&b), Some(day(2)))]
        );
        assert_eq!(hits(Some(day(3)), None, 10), vec![(path(&a), Some(day(3)))]);
        assert_eq!(hits(None, None, 10).len(), 2);
        assert_eq!(hits(None, None, 1).len(), 1, "the limit admitted more");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn early_handle_serves_head_before_tail_is_indexed() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};

        let dir = std::env::temp_dir().join(format!("ccsight-earlyidx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write_session = |name: &str, word: &str| -> PathBuf {
            let p = dir.join(name);
            std::fs::write(
                &p,
                format!(
                    r#"{{"type":"user","uuid":"u-{word}","timestamp":"2026-01-10T10:00:00Z","sessionId":"s-{word}","message":{{"role":"user","content":"{word}"}}}}"#
                ),
            )
            .unwrap();
            p
        };
        let head_file = write_session("head.jsonl", "alphaword");
        let tail_file = write_session("tail.jsonl", "betaword");

        let mut head_session = make_session("p", None, None);
        head_session.file_path = head_file;
        let mut tail_session = make_session("p", None, None);
        tail_session.file_path = tail_file;
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(); // lint-ok: date-literal
        let groups = vec![make_daily_group(date, vec![head_session, tail_session])];

        // (head hits, tail hits) as seen by the early snapshot.
        let early_seen: std::sync::Mutex<Option<(usize, usize)>> = std::sync::Mutex::new(None);
        let index_dir = dir.join("index");
        let final_index = SearchIndex::build_in(
            &index_dir,
            &groups,
            &|handle| {
                let head = handle.search("alphaword", 10, 50).len();
                let tail = handle.search("betaword", 10, 50).len();
                *early_seen.lock().unwrap() = Some((head, tail));
            },
            1,
        )
        .unwrap();

        assert_eq!(
            *early_seen.lock().unwrap(),
            Some((1, 0)),
            "early snapshot must contain the head chunk only"
        );
        assert_eq!(final_index.search("alphaword", 10, 50).len(), 1);
        assert_eq!(final_index.search("betaword", 10, 50).len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
