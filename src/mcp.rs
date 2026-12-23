use std::collections::HashMap;

use chrono::{Local, NaiveDate};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig,
    SubscriptionFilter,
};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};

use crate::PeriodFilter;
use crate::aggregator::{CostCalculator, DailyGroup, DailyGrouper};
use crate::conversation::{ConversationBlock, ConversationMessage, load_conversation};
use crate::infrastructure::FileDiscovery;

#[derive(Debug, Clone)]
pub struct CcsightServer {
    limit: usize,
    fixed_groups: Option<Vec<DailyGroup>>,
    /// Reload-on-change memoization: every tool call recomputes a cheap
    /// on-disk signature (per-file mtime + size, same discovery as the
    /// loader) and reuses the parsed data only while it matches. The server
    /// lives as long as the MCP client session, so a once-only or TTL cache
    /// would serve stale totals for hours. `Arc`: rmcp clones the server.
    cached: std::sync::Arc<std::sync::Mutex<Option<(u64, std::sync::Arc<LoadedData>)>>>,
}

#[derive(Debug)]
struct LoadedData {
    daily_groups: Vec<DailyGroup>,
}

fn load_fresh_data(limit: usize) -> LoadedData {
    let files = FileDiscovery::find_jsonl_files_with_limit(limit).unwrap_or_default();
    let mut cache = crate::infrastructure::Cache::load().ok();
    let daily_groups = DailyGrouper::group_by_date_with_shared_cache(&files, &mut cache);
    build_loaded_data(daily_groups)
}

fn build_loaded_data(daily_groups: Vec<DailyGroup>) -> LoadedData {
    LoadedData { daily_groups }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
enum Period {
    Today,
    Week,
    Month,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
enum GroupBy {
    Day,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
enum SessionSort {
    Date,
    Cost,
    Tokens,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
enum StatusTier {
    Waiting,
    Busy,
    Today,
    Older,
    Paused,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatsParams {
    #[schemars(
        description = "Period filter: \"today\", \"week\" (the last 7 days), \"month\" (the last 30 days), \"all\" (default). Ignored when date_from or date_to is set."
    )]
    period: Option<Period>,
    #[schemars(
        description = "Start date for range filter (YYYY-MM-DD). Takes priority over period."
    )]
    date_from: Option<String>,
    #[schemars(
        description = "End date for range filter (YYYY-MM-DD). Defaults to today if omitted."
    )]
    date_to: Option<String>,
    #[schemars(
        description = "Group results by: \"day\" (returns daily breakdown). Omit for totals only. The per-project list is returned only with compact=false."
    )]
    group_by: Option<GroupBy>,
    #[schemars(
        description = "Defaults to true: the per-entity lists (mcp_servers, projects, languages) are dropped and the totals, model breakdown, hourly pattern and top tools kept — those three lists are the bulk of the response. Set false to include them."
    )]
    compact: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchParams {
    #[schemars(
        description = "Search query over every conversation message (subagents' messages count toward their parent session) and session metadata (project name, summary, branch, date). A message matches on its own. Terms are OR'd; `+term` requires one, `-term` excludes one, `\"a phrase\"` matches it exactly. Matching is a case-insensitive substring, at least two characters long."
    )]
    query: String,
    #[schemars(description = "Filter by project name (partial match)")]
    project: Option<String>,
    #[schemars(description = "Start date for range filter (YYYY-MM-DD)")]
    date_from: Option<String>,
    #[schemars(description = "End date for range filter (YYYY-MM-DD). Omit for no upper limit.")]
    date_to: Option<String>,
    #[schemars(
        description = "Maximum number of results (default: 20). Also bounds the messages examined, so `matched_total` counts sessions found within that bound: raise `limit` for a fuller count."
    )]
    limit: Option<usize>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct LiveSessionsParams {
    #[schemars(
        description = "Filter by project name / cwd substring (case-sensitive). Omit for all projects."
    )]
    project: Option<String>,
    #[schemars(
        description = "Filter by status tier: \"waiting\" (blocked until the user answers: a permission prompt, a question, a dialog), \"busy\" (process actively responding), \"today\" (alive, touched today in local calendar), \"older\" (alive but not touched today), \"paused\" (process gone, JSONL within 24h or in snapshot). Omit for all."
    )]
    status: Option<StatusTier>,
    #[schemars(
        description = "When true, return only sessions needing human intervention (state != \"active\"): awaiting_input / stalled / error / exited. Default false (all)."
    )]
    actionable_only: Option<bool>,
    #[schemars(
        description = "When true, drop heavy fields (ai_title, last_user_message, tokens, cost, model, processes) and return a minimal row {session_id, project, cwd, status, state, age_secs, reason, rss_bytes, cpu_percent} — keeps the caller's context small. Default false."
    )]
    compact: Option<bool>,
    #[schemars(
        description = "Idle seconds (since last JSONL write) before a finished/owed-output session counts as awaiting_input / stalled. Default 600 (10 min). A \"waiting\" session is awaiting_input at once."
    )]
    idle_secs: Option<u64>,
}

/// A title is one line of a picker; a pasted document is a mistake.
const MAX_TITLE_CHARS: usize = 200;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetTitleParams {
    #[schemars(description = "The session's new title.")]
    title: String,
    #[schemars(
        description = "Session ID, or a prefix of it that names one session. Omit to title the session calling this tool."
    )]
    session_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SessionsParams {
    #[schemars(
        description = "Session ID (first 8 chars) to get detail. When set, returns conversation, tool usage, and files touched."
    )]
    session_id: Option<String>,
    #[schemars(
        description = "Filter by keyword (matches project, summary, branch, date metadata only). For full-text content search, use 'search' tool."
    )]
    query: Option<String>,
    #[schemars(description = "Filter by project name (partial match)")]
    project: Option<String>,
    #[schemars(
        description = "Filter by exact date (YYYY-MM-DD). For ranges, use date_from/date_to instead."
    )]
    date: Option<String>,
    #[schemars(description = "Start date for range filter (YYYY-MM-DD)")]
    date_from: Option<String>,
    #[schemars(description = "End date for range filter (YYYY-MM-DD). Defaults to today.")]
    date_to: Option<String>,
    #[schemars(
        description = "Sort order: \"date\" (default), \"cost\", \"tokens\". \"cost\" ranks by an API-equivalent estimate (tokens × list price), NOT actual subscription spend."
    )]
    sort: Option<SessionSort>,
    #[schemars(description = "Maximum number of results (default: 20)")]
    limit: Option<usize>,
    #[schemars(
        description = "Max conversation entries in session_detail. Defaults to a bounded head+tail window with an omission marker naming the offset to resume from; raise it to widen, or set 0 to omit the conversation entirely."
    )]
    conversation_limit: Option<usize>,
    #[schemars(
        description = "Skip first N conversation entries (for pagination). Use with conversation_limit. With conversation_query, resumes the matches at this entry: pass the conversation_next_offset a cut-off reply returned."
    )]
    conversation_offset: Option<usize>,
    #[schemars(
        description = "Search within conversation. Returns only matching messages with 1 message of context before/after. Each message includes its offset. More useful than conversation_offset for finding specific content."
    )]
    conversation_query: Option<String>,
    #[schemars(
        description = "Return each conversation message's whole text instead of a short preview (with conversation_query: instead of a window around the match). Pair with conversation_offset + conversation_limit=1 to read one long message in full."
    )]
    full_text: Option<bool>,
    #[schemars(description = "Filter to pinned sessions only")]
    pinned: Option<bool>,
}

fn period_to_filter(period: Option<Period>) -> PeriodFilter {
    match period {
        Some(Period::Today) => PeriodFilter::Today,
        Some(Period::Week) => PeriodFilter::Last7d,
        Some(Period::Month) => PeriodFilter::Last30d,
        None | Some(Period::All) => PeriodFilter::All,
    }
}

/// A call that could not do what it was asked: flagged as an error, so a
/// client never takes the message for a result.
fn failure(message: impl Into<String>) -> CallToolResult {
    let message: String = message.into();
    CallToolResult::error(vec![ContentBlock::text(
        serde_json::json!({ "error": message }).to_string(),
    )])
}

/// An unreadable date is an error: dropping it would answer for every date
/// while the caller believes the range applied.
fn parse_date_param(name: &str, value: Option<&str>) -> Result<Option<NaiveDate>, rmcp::ErrorData> {
    value
        .map(|v| {
            v.parse::<NaiveDate>().map_err(|_| {
                rmcp::ErrorData::invalid_params(
                    format!("{name} must be YYYY-MM-DD, got {v:?}"),
                    None,
                )
            })
        })
        .transpose()
}

/// Both ends of a range. One that ends before it starts matches nothing,
/// which would read as "no activity".
fn parse_date_range(
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(Option<NaiveDate>, Option<NaiveDate>), rmcp::ErrorData> {
    let from = parse_date_param("date_from", from)?;
    let to = parse_date_param("date_to", to)?;
    if let (Some(f), Some(t)) = (from, to)
        && f > t
    {
        return Err(rmcp::ErrorData::invalid_params(
            format!("date_from {f} is after date_to {t}"),
            None,
        ));
    }
    Ok((from, to))
}

fn process_json(p: &crate::infrastructure::processes::ProcSample) -> serde_json::Value {
    serde_json::json!({
        "pid": p.pid,
        "name": p.name,
        "script": p.script,
        "rss_bytes": p.rss_bytes,
        "cpu_percent": p.cpu_percent,
    })
}

/// Shape one `live_sessions` row. `state` and `reason` are always
/// present; `reason` is omitted when empty (an `active` session). `total` is the
/// session's lifetime (cost, work_tokens); `meta` is its newest-day metadata
/// (model / titles). Compact mode drops both so the caller's context stays small.
#[allow(clippy::too_many_arguments)]
fn build_live_row(
    s: &crate::infrastructure::live_sessions::LiveSession,
    tier: StatusTier,
    age_secs: Option<i64>,
    state: crate::session_state::SessionState,
    reason: &str,
    compact: bool,
    total: Option<(f64, u64, bool)>,
    meta: Option<&crate::aggregator::SessionInfo>,
    usage: Option<&crate::infrastructure::processes::ProcessGroup>,
) -> serde_json::Value {
    let project = s
        .cwd
        .file_name()
        .and_then(|n| n.to_str())
        .map_or_else(|| s.cwd.display().to_string(), str::to_string);
    let mut row = if compact {
        serde_json::json!({
            "session_id": s.session_id,
            "cwd": s.cwd.display().to_string(),
            "project": project,
            "status": tier,
            "state": state.as_str(),
            "age_secs": age_secs,
        })
    } else {
        let (cost, tokens, _) = total.unwrap_or((0.0, 0, false));
        let model_normalized = meta
            .and_then(|i| i.model.as_ref())
            .map(|m| crate::aggregator::normalize_model_name(m));
        serde_json::json!({
            "session_id": s.session_id,
            "cwd": s.cwd.display().to_string(),
            "project": project,
            "status": tier,
            "state": state.as_str(),
            "age_secs": age_secs,
            "pid": s.pid,
            "was_recently_live": s.was_recently_live,
            "tokens": tokens,
            "cost": cost,
            "model": model_normalized,
            "ai_title": meta.and_then(|i| i.ai_title.clone()),
            "last_user_message": meta.and_then(|i| i.last_user_message.clone()),
        })
    };
    if !reason.is_empty() {
        row["reason"] = serde_json::json!(reason);
    }
    if let Some(group) = usage {
        row["rss_bytes"] = serde_json::json!(group.rss_bytes());
        row["cpu_percent"] = serde_json::json!(group.cpu_percent());
        if !compact {
            row["processes"] =
                serde_json::json!(group.processes.iter().map(process_json).collect::<Vec<_>>());
        }
    }
    // A contributing day used a model without pricing, so `cost` is a lower
    // bound. The TUI marks this with `$N*`; emit a flag so MCP callers aren't
    // misled by an understated total. Omitted (not false) when fully priced,
    // and absent in compact mode where `cost` itself is dropped.
    if !compact && total.is_some_and(|(_, _, unpriced)| unpriced) {
        row["cost_is_lower_bound"] = serde_json::json!(true);
    }
    row
}

fn filter_groups_by_date_range(
    groups: &[DailyGroup],
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
) -> Vec<&DailyGroup> {
    groups
        .iter()
        .filter(|g| {
            if let Some(s) = start
                && g.date < s
            {
                return false;
            }
            if let Some(e) = end
                && g.date > e
            {
                return false;
            }
            true
        })
        .collect()
}

#[tool_router]
impl CcsightServer {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            fixed_groups: None,
            cached: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    #[cfg(test)]
    fn from_groups(daily_groups: Vec<DailyGroup>) -> Self {
        Self {
            limit: 0,
            fixed_groups: Some(daily_groups),
            cached: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// The state of every discovered session JSONL: any on-disk change
    /// invalidates the memoized load on the next call.
    fn disk_signature(&self) -> u64 {
        if self.fixed_groups.is_some() {
            return 0;
        }
        let files = FileDiscovery::find_jsonl_files_with_limit(self.limit).unwrap_or_default();
        crate::infrastructure::files_signature(&files)
    }

    fn load(&self) -> std::sync::Arc<LoadedData> {
        let sig = self.disk_signature();
        let mut guard = self
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((cached_sig, data)) = guard.as_ref()
            && *cached_sig == sig
        {
            return data.clone();
        }
        let data = std::sync::Arc::new(match &self.fixed_groups {
            Some(groups) => build_loaded_data(groups.clone()),
            None => load_fresh_data(self.limit),
        });
        if self.fixed_groups.is_none() {
            spawn_message_export(&data);
        }
        *guard = Some((sig, data.clone()));
        data
    }

    #[tool(
        description = "Get aggregated usage statistics: cost, tokens (input/output/cache), model breakdown, projects, hourly patterns, tool usage, languages. Use group_by=day for daily breakdown. All dates/times are in local timezone. Cost (all `*_cost`/`cost_usd` fields) is an API-equivalent estimate (tokens × published list price), NOT actual subscription/plan spend — a Pro/Max subscriber's real outlay differs.",
        annotations(read_only_hint = true)
    )]
    fn stats(
        &self,
        Parameters(params): Parameters<StatsParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let (date_from, date_to) =
            parse_date_range(params.date_from.as_deref(), params.date_to.as_deref())?;
        let filter = period_to_filter(params.period);
        let (start, end) = if date_from.is_some() || date_to.is_some() {
            (date_from, date_to)
        } else {
            filter.date_range()
        };
        let data = self.load();
        let filtered = filter_groups_by_date_range(&data.daily_groups, start, end);

        let calculator = CostCalculator::global();
        let mut total_cost = 0.0;
        let mut total_input = 0u64;
        let mut total_output = 0u64;
        // Counts, tokens, hours, tools and languages come from the TUI's own
        // fold, so both surfaces apply one subagent rule: counts exclude them,
        // everything else includes them.
        let owned: Vec<crate::aggregator::DailyGroup> =
            filtered.iter().map(|g| (*g).clone()).collect();
        let stats = crate::aggregator::Stats::from_groups(&owned);
        let mut model_agg: HashMap<String, (f64, u64)> = HashMap::new();
        let mut project_cost: HashMap<String, f64> = HashMap::new();
        let by_day = params.group_by == Some(GroupBy::Day);
        let mut daily_agg: HashMap<NaiveDate, (f64, usize, u64)> = HashMap::new();
        let mut total_cache_creation = 0u64;
        let mut total_cache_read = 0u64;

        // Track models encountered in the filtered window that lack a pricing entry,
        // so the stats response can surface the silent-$0 risk to the caller.
        let mut models_without_pricing: std::collections::HashSet<String> =
            std::collections::HashSet::new();

        for group in &filtered {
            for session in &group.sessions {
                let mut session_cost = 0.0;
                for (model, tokens) in &session.day_tokens_by_model {
                    let cost = calculator.calculate_cost(tokens, Some(model));
                    if cost.is_none() {
                        models_without_pricing
                            .insert(crate::aggregator::normalize_model_name(model));
                    }
                    let cost = cost.unwrap_or(0.0);
                    session_cost += cost;
                    total_cost += cost;
                    total_cache_creation += tokens.cache_creation_tokens;
                    total_cache_read += tokens.cache_read_tokens;
                    let entry = model_agg
                        .entry(crate::aggregator::normalize_model_name(model))
                        .or_default();
                    entry.0 += cost;
                    entry.1 += tokens.work_tokens();
                }

                total_input += session.day_input_tokens;
                total_output += session.day_output_tokens;

                if by_day {
                    let day = daily_agg.entry(group.date).or_default();
                    day.0 += session_cost;
                    day.1 += usize::from(!session.is_subagent);
                    day.2 += session.work_tokens();
                }
                *project_cost
                    .entry(session.project_name.clone())
                    .or_default() += session_cost;
            }
        }

        let mut model_breakdown: Vec<serde_json::Value> = model_agg
            .into_iter()
            .map(|(model, (cost, tokens))| {
                serde_json::json!({
                    "model": model,
                    "cost_usd": round_cents(cost),
                    "tokens": tokens,
                })
            })
            .collect();
        model_breakdown.sort_by(|a, b| {
            b["cost_usd"]
                .as_f64()
                .unwrap_or(0.0)
                .partial_cmp(&a["cost_usd"].as_f64().unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut projects: Vec<serde_json::Value> = stats
            .project_stats
            .iter()
            .map(|(project, p)| {
                serde_json::json!({
                    "project": project,
                    "sessions": p.sessions,
                    "work_tokens": p.work_tokens,
                    "cost_usd": round_cents(project_cost.get(project).copied().unwrap_or(0.0)),
                })
            })
            .collect();
        projects.sort_by(|a, b| {
            b["cost_usd"]
                .as_f64()
                .unwrap_or(0.0)
                .total_cmp(&a["cost_usd"].as_f64().unwrap_or(0.0))
                .then_with(|| a["project"].as_str().cmp(&b["project"].as_str()))
        });

        let mut hourly_pattern: HashMap<String, u64> = HashMap::new();
        for (hour, tokens) in &stats.hourly_work_activity {
            hourly_pattern.insert(hour.to_string(), *tokens);
        }

        let today = Local::now().date_naive();
        let period_label = if params.date_from.is_some() || params.date_to.is_some() {
            serde_json::json!("custom")
        } else {
            serde_json::json!(params.period.unwrap_or(Period::All))
        };
        let date_range = match (start, end) {
            (Some(s), Some(e)) => serde_json::json!({"start": s.to_string(), "end": e.to_string()}),
            (Some(s), None) => {
                serde_json::json!({"start": s.to_string(), "end": today.to_string()})
            }
            (None, Some(e)) => serde_json::json!({"start": null, "end": e.to_string()}),
            (None, None) => serde_json::json!(null),
        };

        let cache_hit_rate = stats
            .total_tokens
            .cache_hit_pct()
            .map(|p| (p * 10.0).round() / 10.0);

        let total_tool_calls: usize = stats.tool_usage.values().sum();
        let mut top_tools: Vec<serde_json::Value> = stats
            .tool_usage
            .iter()
            .map(|(tool, count)| serde_json::json!({"tool": tool, "count": count}))
            .collect();
        top_tools.sort_by(|a, b| {
            b["count"]
                .as_u64()
                .unwrap_or(0)
                .cmp(&a["count"].as_u64().unwrap_or(0))
                .then_with(|| a["tool"].as_str().cmp(&b["tool"].as_str()))
        });
        top_tools.truncate(10);

        let mut languages: Vec<serde_json::Value> = stats
            .language_usage
            .iter()
            .map(|(lang, count)| serde_json::json!({"language": lang, "count": count}))
            .collect();
        languages.sort_by(|a, b| {
            b["count"]
                .as_u64()
                .unwrap_or(0)
                .cmp(&a["count"].as_u64().unwrap_or(0))
                .then_with(|| a["language"].as_str().cmp(&b["language"].as_str()))
        });

        // Surface models that lack a pricing entry. Without this hint, consumers of the
        // stats tool would see a `total_cost_usd` that silently excludes any spend on
        // unknown models (e.g., a newly released model before `pricing.rs` is updated).
        let pricing_gap_json = if models_without_pricing.is_empty() {
            serde_json::Value::Null
        } else {
            let mut names: Vec<&String> = models_without_pricing.iter().collect();
            names.sort();
            serde_json::json!({
                "count": names.len(),
                "models": names,
                "note": "total_cost_usd excludes spend on these models because pricing is not yet defined",
            })
        };

        // Per-MCP-server adoption snapshot: configured, last_used, total_calls,
        // status (active / stale-idle / stale-never / inactive). Mirrors what
        // the Tools popup shows. Useful for users asking "which servers are
        // I paying mental tax on but never invoking" via the MCP API.
        let mcp_status_json = {
            let stale_at = crate::derived::stale_reference(end);
            let mut entries: Vec<serde_json::Value> = crate::derived::compute_mcp_status(&owned)
                .into_iter()
                .map(|s| {
                    // `is_underutilized(stale_at, 30)` is the canonical "stale"
                    // predicate; reusing it here keeps the MCP API field
                    // in lockstep with the TUI legend / popup ⚠ marker.
                    let status = if !s.configured {
                        "inactive"
                    } else if s.last_used.is_none() {
                        "stale-never"
                    } else if s.is_underutilized(stale_at, 30) {
                        "stale-idle"
                    } else {
                        "active"
                    };
                    serde_json::json!({
                        "name": s.name,
                        "configured": s.configured,
                        "last_used": s.last_used.map(|t| t.to_rfc3339()),
                        "total_calls": s.total_calls,
                        "status": status,
                    })
                })
                .collect();
            entries.sort_by(|a, b| {
                a["status"]
                    .as_str()
                    .cmp(&b["status"].as_str())
                    .then_with(|| {
                        b["total_calls"]
                            .as_u64()
                            .unwrap_or(0)
                            .cmp(&a["total_calls"].as_u64().unwrap_or(0))
                    })
                    .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
            });
            entries
        };

        let mut result = serde_json::json!({
            "period": period_label,
            "date_range": date_range,
            "total_cost_usd": round_cents(total_cost),
            "pricing_gap": pricing_gap_json,
            "mcp_servers": mcp_status_json,
            "total_sessions": stats.total_sessions_count,
            "tokens": tokens_json(total_input, total_output, total_cache_creation, total_cache_read),
            "cache_hit_rate_pct": cache_hit_rate,
            "model_breakdown": model_breakdown,
            "projects": projects,
            "hourly_pattern": hourly_pattern,
            "tool_calls": total_tool_calls,
            "top_tools": top_tools,
            "languages": languages,
        });
        result["tokens"]["total_work"] = serde_json::json!(total_input + total_output);

        // The three per-entity lists dominate the payload, and a caller asking
        // for totals pays for them in context it cannot use.
        if params.compact.unwrap_or(true)
            && let Some(map) = result.as_object_mut()
        {
            for key in ["mcp_servers", "projects", "languages"] {
                map.remove(key);
            }
        }

        if by_day {
            let mut daily: Vec<serde_json::Value> = daily_agg
                .into_iter()
                .map(|(date, (cost, sessions, tokens))| {
                    serde_json::json!({
                        "date": date.to_string(),
                        "cost_usd": round_cents(cost),
                        "sessions": sessions,
                        "work_tokens": tokens,
                    })
                })
                .collect();
            daily.sort_by(|a, b| a["date"].as_str().cmp(&b["date"].as_str()));
            result["daily"] = serde_json::json!(daily);
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string(&result).unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "Full-text search over session conversations plus metadata (project, summary, branch, date). One row per session with a snippet and session_id; to read the matching messages, pass that id to `sessions` with the same term as conversation_query. `content_index` says whether message text was searched. Figures are per day as in `sessions`, with `session_total` for a multi-day session. All dates/times local.",
        annotations(read_only_hint = true)
    )]
    fn search(
        &self,
        Parameters(params): Parameters<SearchParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let data = self.load();
        // The index allocates for what it is asked to fetch.
        let limit = params
            .limit
            .unwrap_or(20)
            .min(crate::search::FILTERED_INDEX_FETCH);
        let query = &params.query;

        // Floored, not just scaled: the index returns one hit per matching
        // message, and a session that mentions the term throughout collapses
        // dozens of hits into one result — so a small `limit` would starve on
        // its own over-fetch while other sessions never get looked at.
        let fetch_limit =
            if params.date_from.is_some() || params.date_to.is_some() || params.project.is_some() {
                // Those filters run after the index answers, so a narrow one
                // would otherwise starve on the unfiltered fetch.
                crate::search::FILTERED_INDEX_FETCH
            } else {
                (limit * 5).max(MIN_INDEX_FETCH)
            };
        // MCP server has no UI live-session state; the `filter:live` /
        // `filter:busy` / `filter:paused` predicates resolve to "nothing
        // matches" via empty path sets. Period and property filters still
        // work since they don't need any live context.
        let empty_paths = std::collections::HashSet::new();
        let ctx = crate::search::SearchFiltersContext {
            today: chrono::Local::now().date_naive(),
            live_paths: &empty_paths,
            busy_paths: &empty_paths,
            paused_paths: &empty_paths,
        };
        let mut meta_results = crate::search::perform_search(&data.daily_groups, query, &ctx);

        let (date_from, date_to) =
            parse_date_range(params.date_from.as_deref(), params.date_to.as_deref())?;
        let in_range =
            |d: NaiveDate| date_from.is_none_or(|f| d >= f) && date_to.is_none_or(|t| d <= t);
        let day_in_range = |day_idx: usize| {
            data.daily_groups
                .get(day_idx)
                .is_some_and(|g| in_range(g.date))
        };

        // `filter:` / `project:` tokens would match literally in the content
        // index, so only the free text goes to it (perform_search above already
        // applied the filters). The index is only read here; building or
        // catching it up happens off the request, since either can take longer
        // than a caller's tool timeout.
        let (_, free_text) = crate::search::parse_search_query(query);
        // The on-disk index describes the on-disk corpus. A server handed
        // fixed groups must neither read it (its hits belong to other
        // sessions) nor refresh it (that rewrites it to the fixed set).
        let use_index = !free_text.is_empty() && self.fixed_groups.is_none();
        let index = use_index
            .then(|| crate::derived::SearchIndex::open_for_read(&data.daily_groups))
            .flatten();
        // A missing index is built at once; an out-of-date one waits out the
        // cool-down, since a session being worked in is written continuously
        // and every call would otherwise re-parse it in full.
        let refreshing = use_index
            && match index {
                Some((_, 0)) => false,
                Some(_) => catch_up_cooled_down() && spawn_index_refresh(&data),
                None => spawn_index_refresh(&data),
            };
        if let Some((index, _)) = &index {
            // Index hits carry the positions captured when they were indexed,
            // which drift as sessions and days are added; the stored path is
            // the stable key.
            let position_of = positions_by_path(&data.daily_groups);
            // Resolve a result to its session file_path. Used to dedupe a
            // multi-day session, which lives in one DailyGroup per active day
            // with the same path — otherwise it returns once per day and
            // starves other matches up to `limit`.
            let path_of = |r: &crate::search::SearchResult| -> Option<std::path::PathBuf> {
                data.daily_groups.get(r.day_idx).and_then(|g| {
                    g.sessions
                        .iter()
                        .filter(|s| !s.is_subagent)
                        .nth(r.session_idx)
                        .map(|s| s.file_path.clone())
                })
            };
            let mut hits = Vec::new();
            for mut result in index.search_between(&free_text, fetch_limit, 200, date_from, date_to)
            {
                if let Some(stored) = result.session_path.as_deref() {
                    // The day the matched message was written. None — gone
                    // since indexing, or never active in range.
                    let is_message_day = |d: usize| {
                        result
                            .message_date
                            .is_some_and(|m| data.daily_groups.get(d).is_some_and(|g| g.date == m))
                    };
                    let Some((d, i)) =
                        position_of
                            .get(std::path::Path::new(stored))
                            .and_then(|days| {
                                crate::search::hit_position(days, day_in_range, is_message_day)
                            })
                    else {
                        continue;
                    };
                    result.day_idx = d;
                    result.session_idx = i;
                }
                hits.push(result);
            }
            // Only in-range metadata hits may claim a session: one outside
            // the range is dropped below and would take the session's content
            // hit with it. The merge then ranks as the TUI's list does.
            meta_results.retain(|r| day_in_range(r.day_idx));
            crate::search::merge_content_hits(&mut meta_results, hits, path_of);
        }

        let calculator = CostCalculator::global();
        let totals = crate::aggregator::cumulative_by_path(&data.daily_groups);
        let mut results_json: Vec<serde_json::Value> = Vec::new();
        // Counted past `limit` so the caller can tell a narrow page from an
        // exhausted one. The walk continues but the per-result JSON, which is
        // what costs anything here, stops at the limit.
        let mut matched_total = 0usize;

        for result in &meta_results {
            let Some(group) = data.daily_groups.get(result.day_idx) else {
                continue;
            };
            if let Some(from) = date_from
                && group.date < from
            {
                continue;
            }
            if let Some(to) = date_to
                && group.date > to
            {
                continue;
            }
            let Some(session) = group
                .sessions
                .iter()
                .filter(|s| !s.is_subagent)
                .nth(result.session_idx)
            else {
                continue;
            };
            if let Some(ref proj) = params.project
                && !session
                    .project_name
                    .to_lowercase()
                    .contains(&proj.to_lowercase())
            {
                continue;
            };

            matched_total += 1;
            if results_json.len() >= limit {
                continue;
            }

            let subagents = group.subagent_spend(&session.file_path);
            let cost: f64 = session.cost(calculator) + subagents.cost;

            let session_id: String = crate::infrastructure::session_id(&session.file_path)
                .chars()
                .take(8)
                .collect();

            let match_type = match result.match_type {
                crate::search::SearchMatchType::ProjectName => "project",
                crate::search::SearchMatchType::Title => "title",
                crate::search::SearchMatchType::Summary => "summary",
                crate::search::SearchMatchType::GitBranch => "branch",
                crate::search::SearchMatchType::SessionId => "session_id",
                crate::search::SearchMatchType::Date => "date",
                crate::search::SearchMatchType::Content => "content",
            };

            let total = totals.get(session.file_path.as_path());
            let titled = total.map_or(session, |(_, newest)| *newest);
            let mut row = serde_json::json!({
                "date": group.date.to_string(),
                "project": session.project_name,
                "summary": titled.display_title(),
                "snippet": result.snippet,
                "match_type": match_type,
                "tokens": session.work_tokens() + subagents.work_tokens,
                "cost_usd": round_cents(cost),
                "session_id": session_id,
                "git_branch": session.git_branch,
            });
            mark_lower_bound(&mut row, session, &subagents);
            if subagents.count > 0 {
                row["subagents"] = subagents_json(subagents.cost, subagents.work_tokens);
            }
            if let Some(t) = total.and_then(|t| session_total_json(t, &subagents)) {
                row["session_total"] = t;
            }
            results_json.push(row);
        }

        let mut output = serde_json::json!({
            "query": query,
            "total_results": results_json.len(),
            "matched_total": matched_total,
            "results": results_json,
        });
        // Without the index only session metadata is searched, so a thin
        // result set means "content not searched", not "nothing matched".
        // The caller cannot tell the two apart from the results alone.
        if !free_text.is_empty()
            && let Some(map) = output.as_object_mut()
        {
            let status = match &index {
                Some((_, 0)) => "ready".to_string(),
                Some((_, behind)) => format!(
                    "ready; {behind} recently-written session(s) missing their newest messages{}",
                    if refreshing {
                        " (catching up in the background)"
                    } else {
                        ""
                    }
                ),
                None if refreshing || index_refresh_running() => {
                    "building: metadata-only results for now; content search is included \
                     once the build finishes"
                        .to_string()
                }
                None => "unavailable: metadata-only results".to_string(),
            };
            map.insert("content_index".into(), status.into());
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string(&output).unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "Title a session: the name the ccsight TUI, these tools and Claude Code's resume picker show for it. Without session_id it titles the session calling this tool. Returns previous_title, so a wrong rename can be undone with a second call.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    fn set_title(
        &self,
        Parameters(params): Parameters<SetTitleParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let reply = |body: serde_json::Value| {
            Ok(CallToolResult::success(vec![ContentBlock::text(
                body.to_string(),
            )]))
        };
        let error = |msg: String| Ok(failure(msg));
        let title: String = params
            .title
            .chars()
            .filter_map(|c| crate::InputKind::Title.sanitize_input_char(c))
            .collect();
        let title = title.trim();
        if title.is_empty() {
            return error("title is empty".to_string());
        }
        if title.chars().count() > MAX_TITLE_CHARS {
            return error(format!("title is over {MAX_TITLE_CHARS} characters"));
        }
        let Some(wanted) = params
            .session_id
            .filter(|id| !id.trim().is_empty())
            .or_else(crate::infrastructure::live_sessions::calling_session_id)
        else {
            return error("cannot tell which session is calling; pass session_id".to_string());
        };
        let data = self.load();
        let mut matches: Vec<&crate::aggregator::SessionInfo> = data
            .daily_groups
            .iter()
            .flat_map(DailyGroup::user_sessions)
            .filter(|s| crate::infrastructure::session_id(&s.file_path).starts_with(&wanted))
            .collect();
        matches.sort_by(|a, b| a.file_path.cmp(&b.file_path));
        matches.dedup_by(|a, b| a.file_path == b.file_path);
        let session = match matches.as_slice() {
            [one] => *one,
            [] => return error(format!("no session {wanted}")),
            [first, rest @ ..]
                if rest.iter().all(|s| {
                    crate::infrastructure::session_id(&s.file_path)
                        == crate::infrastructure::session_id(&first.file_path)
                }) =>
            {
                return error(format!(
                    "{} transcripts share the id {wanted}; title the one you mean in the ccsight TUI",
                    matches.len()
                ));
            }
            many => {
                return error(format!(
                    "{wanted} matches {} sessions; pass more of the id",
                    many.len()
                ));
            }
        };
        // A Cowork session's title comes from its own metadata, so a row
        // written to the transcript would never show.
        if crate::infrastructure::cowork_source::is_cowork_audit_path(&session.file_path) {
            return error("a Cowork session is titled in Cowork".to_string());
        }
        let id = crate::infrastructure::session_id(&session.file_path);
        if let Err(e) = crate::update_jsonl_custom_title(&session.file_path, &id, title) {
            return error(e);
        }
        reply(serde_json::json!({
            "session_id": id,
            "title": title,
            "previous_title": session.display_title(),
        }))
    }

    #[tool(
        description = "Currently running and recently disconnected Claude Code sessions, one row each, with a `state` (active | awaiting_input | stalled | error | exited) and a `reason` for the non-active ones. tokens/cost cover the session's whole lifetime; cost is an API list-price estimate, not subscription spend. A running session's rss_bytes / cpu_percent (percent of one core) total its process and every child; `processes` lists them. `leftover_processes` lists processes ended sessions left running, keyed by session id. actionable_only=true keeps only the sessions that need attention; compact=true drops the heavy fields. All times local.",
        annotations(read_only_hint = true)
    )]
    fn live_sessions(
        &self,
        Parameters(params): Parameters<LiveSessionsParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        use crate::infrastructure::live_diagnostic::LiveDiagnostic;
        use crate::infrastructure::live_sessions::{
            LiveSession, LiveTier, discover_live, discover_recently_paused, mark_was_recently_live,
        };

        let active = discover_live();
        let active_ids: std::collections::HashSet<String> =
            active.iter().map(|s| s.session_id.clone()).collect();
        let mut paused = discover_recently_paused(
            &active_ids,
            std::time::Duration::from_secs(24 * 3600),
            std::time::SystemTime::now(),
        );
        // MCP is read-only with no boot-freeze of its own; it reads the
        // TUI's latest persisted snapshot live as the restorable source.
        let prior_alive = crate::infrastructure::live_snapshots::latest_snapshot_alive();
        mark_was_recently_live(&mut paused, &prior_alive);
        let paused_ids: std::collections::HashSet<String> =
            paused.iter().map(|s| s.session_id.clone()).collect();
        let recovered = LiveDiagnostic::recover_missing(&active_ids, &paused_ids, &prior_alive);
        paused.extend(recovered);
        mark_was_recently_live(&mut paused, &prior_alive);
        let usage = crate::infrastructure::processes::sample_usage(&active).unwrap_or_default();

        // Lifetime cumulative per session (cost/tokens summed across EVERY day
        // the file appears, metadata from the newest day) — the same build-once
        // map the TUI Live tab indexes, so both surfaces report identical totals.
        let data = self.load();
        let cum_map = crate::aggregator::cumulative_by_path(&data.daily_groups);

        let now = chrono::Utc::now();
        let classify_tier = |s: &LiveSession| -> StatusTier {
            if !s.is_live {
                return StatusTier::Paused;
            }
            let last = s
                .jsonl_mtime
                .or(s.updated_at)
                .or(s.started_at)
                .unwrap_or(now);
            match s.tier(last, now) {
                LiveTier::Waiting => StatusTier::Waiting,
                LiveTier::Busy => StatusTier::Busy,
                LiveTier::Today => StatusTier::Today,
                LiveTier::Older => StatusTier::Older,
            }
        };

        let want_status = params.status;
        let want_project = params.project.as_deref();

        let idle_threshold = params.idle_secs.unwrap_or(600);
        let actionable_only = params.actionable_only.unwrap_or(false);
        let compact = params.compact.unwrap_or(false);

        // Apply status/project filters, classify the session state (single source
        // shared with `--wait`), drop non-actionable rows when requested, then
        // shape the row (compact projection in `build_live_row`).
        let make_row = |s: &LiveSession, tier: StatusTier| -> Option<serde_json::Value> {
            if let Some(want) = want_status
                && want != tier
            {
                return None;
            }
            if let Some(proj) = want_project
                && !s.cwd.to_string_lossy().contains(proj)
            {
                return None;
            }
            let age_secs = s
                .updated_at
                .or(s.jsonl_mtime)
                .or(s.started_at)
                .map(|t| (now - t).num_seconds().max(0));
            // The session-state idle MUST come from jsonl_mtime (last conversation
            // entry), matching `--wait`'s probe, so both surfaces classify
            // awaiting_input / stalled identically. age_secs above stays
            // updated_at-based — it's the row's display "age", not the turn idle.
            let idle = s
                .jsonl_mtime
                .map_or(0, |m| (now - m).num_seconds().max(0) as u64);
            let (state, tail) = crate::session_state::live_state(
                s.is_live,
                s.turn(),
                idle,
                idle_threshold,
                s.jsonl_path.as_deref(),
            );
            if actionable_only && state == crate::session_state::SessionState::Active {
                return None;
            }
            let reason = crate::session_state::reason_for(state, s.turn(), tail, idle);
            let entry = s.jsonl_path.as_deref().and_then(|p| cum_map.get(p));
            let total = entry.map(|(c, _)| {
                let (cost, unpriced) = c.cost_with_subagents();
                (
                    cost,
                    c.input_tokens + c.output_tokens + c.subagents.work_tokens,
                    unpriced,
                )
            });
            let meta = entry.map(|(_, m)| *m);
            let group = usage.live.get(&s.session_id);
            Some(build_live_row(
                s, tier, age_secs, state, &reason, compact, total, meta, group,
            ))
        };

        let mut rows: Vec<serde_json::Value> = Vec::new();
        for s in &active {
            let tier = classify_tier(s);
            if let Some(r) = make_row(s, tier) {
                rows.push(r);
            }
        }
        for s in &paused {
            if let Some(r) = make_row(s, StatusTier::Paused) {
                rows.push(r);
            }
        }

        let leftovers: Vec<serde_json::Value> = usage
            .leftovers
            .iter()
            .map(|(key, group)| {
                serde_json::json!({
                    "session": key,
                    "rss_bytes": group.rss_bytes(),
                    "cpu_percent": group.cpu_percent(),
                    "processes": group.processes.iter().map(process_json).collect::<Vec<_>>(),
                })
            })
            .collect();
        let output = serde_json::json!({
            "active_count": active.len(),
            "paused_count": paused.len(),
            "sessions": rows,
            "leftover_processes": leftovers,
        });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string(&output).unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "List sessions or get one session's detail. Rows describe one day of a session (`date`, `cost_usd`, `tokens`); a session active on several days also carries `session_total`. `count` counts the rows returned; `unique_sessions` counts the distinct sessions over every matching row, the figure `stats` calls sessions. `cost_usd` includes the subagents a session launched (their share in `subagents`). With session_id: conversation, tool usage and files touched over the whole session; conversation_query matches whole message text and returns a window around each match. Without: lists sessions filtered by query (metadata only: project/summary/branch/date), project, date range, sort; use `search` for content. All dates/times local.",
        annotations(read_only_hint = true)
    )]
    fn sessions(
        &self,
        Parameters(params): Parameters<SessionsParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let data = self.load();

        if let Some(sid) = params.session_id.as_ref().filter(|s| !s.trim().is_empty()) {
            return Self::session_detail_inner_with_data(
                &data,
                sid,
                params.date.as_deref(),
                params.conversation_limit,
                params.conversation_offset,
                params.conversation_query.as_deref(),
                params.full_text.unwrap_or(false),
            );
        }

        let limit = params.limit.unwrap_or(20);
        let calculator = CostCalculator::global();
        let mut sessions_out: Vec<serde_json::Value> = Vec::new();

        let date_exact = parse_date_param("date", params.date.as_deref())?;
        let (date_from, date_to) =
            parse_date_range(params.date_from.as_deref(), params.date_to.as_deref())?;

        let date_matches = |group_date: NaiveDate| -> bool {
            if let Some(exact) = date_exact {
                return group_date == exact;
            }
            if let Some(from) = date_from
                && group_date < from
            {
                return false;
            }
            if let Some(to) = date_to
                && group_date > to
            {
                return false;
            }
            true
        };

        let pins = if params.pinned == Some(true) {
            Some(crate::pins::Pins::load().unwrap_or_else(|_| crate::pins::Pins::empty()))
        } else {
            None
        };

        let should_include =
            |group: &DailyGroup, session: &crate::aggregator::SessionInfo| -> bool {
                if !date_matches(group.date) {
                    return false;
                }
                if let Some(ref project) = params.project
                    && !session
                        .project_name
                        .to_lowercase()
                        .contains(&project.to_lowercase())
                {
                    return false;
                }
                if let Some(ref p) = pins
                    && !p.is_pinned(&session.file_path)
                {
                    return false;
                }
                true
            };

        let totals = crate::aggregator::cumulative_by_path(&data.daily_groups);
        // Sessions are told apart by path, as the `stats` fold does: a short
        // id can repeat across files.
        let mut matched_paths = std::collections::HashSet::new();
        for group in &data.daily_groups {
            let by_parent = group.subagent_spend_by_parent();
            for session in &group.sessions {
                if session.is_subagent {
                    continue;
                }
                if !should_include(group, session) {
                    continue;
                }
                let mut json = build_session_json(
                    group.date,
                    session,
                    calculator,
                    totals.get(session.file_path.as_path()),
                    by_parent
                        .get(session.file_path.as_path())
                        .copied()
                        .unwrap_or_default(),
                );
                // Judged on the first prompt, not the title: a generated
                // session keeps its tool prompt there even once titled.
                let auto = session.ccsight_generated().is_some()
                    || session
                        .summary
                        .as_deref()
                        .is_some_and(|s| AUTO_PREFIXES.iter().any(|p| s.starts_with(p)));
                if auto {
                    json["auto"] = serde_json::json!(true);
                }
                if let Some(ref query) = params.query {
                    let q = query.to_lowercase();
                    // Both the title shown and the first prompt: a titled
                    // session keeps its prompt's words searchable.
                    let first_prompt = session
                        .summary
                        .as_deref()
                        .or(session.first_user_message.as_deref());
                    let meta_match = session.project_name.to_lowercase().contains(&q)
                        || json["summary"]
                            .as_str()
                            .is_some_and(|s| s.to_lowercase().contains(&q))
                        || first_prompt.is_some_and(|s| s.to_lowercase().contains(&q))
                        || session
                            .git_branch
                            .as_deref()
                            .is_some_and(|b| b.to_lowercase().contains(&q))
                        || group.date.to_string().contains(&q);
                    if !meta_match {
                        continue;
                    }
                }
                matched_paths.insert(session.file_path.as_path());
                sessions_out.push(json);
            }
        }

        match params.sort {
            Some(SessionSort::Cost) => sessions_out.sort_by(|a, b| {
                b["cost_usd"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .partial_cmp(&a["cost_usd"].as_f64().unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            Some(SessionSort::Tokens) => sessions_out.sort_by(|a, b| {
                let ta = a["tokens"]["input"].as_u64().unwrap_or(0)
                    + a["tokens"]["output"].as_u64().unwrap_or(0);
                let tb = b["tokens"]["input"].as_u64().unwrap_or(0)
                    + b["tokens"]["output"].as_u64().unwrap_or(0);
                tb.cmp(&ta)
            }),
            _ => {}
        }

        let unique_sessions = matched_paths.len();
        sessions_out.truncate(limit);

        let result = serde_json::json!({
            "count": sessions_out.len(),
            "unique_sessions": unique_sessions,
            "sessions": sessions_out,
        });

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string(&result).unwrap_or_default(),
        )]))
    }
}

impl CcsightServer {
    fn session_detail_inner_with_data(
        data: &LoadedData,
        session_id: &str,
        date_str: Option<&str>,
        conv_limit: Option<usize>,
        conv_offset: Option<usize>,
        conv_query: Option<&str>,
        full_text: bool,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let date_filter = parse_date_param("date", date_str)?;

        let found = data
            .daily_groups
            .iter()
            .filter(|g| date_filter.is_none() || Some(g.date) == date_filter)
            .flat_map(|g| g.sessions.iter().map(move |s| (g.date, s)))
            .find(|(_, s)| crate::infrastructure::session_id(&s.file_path).starts_with(session_id));

        let Some((date, session)) = found else {
            return Ok(failure("Session not found"));
        };

        let calculator = CostCalculator::global();
        let totals = crate::aggregator::cumulative_by_path(&data.daily_groups);
        let session_json = build_session_json(
            date,
            session,
            calculator,
            totals.get(session.file_path.as_path()),
            crate::aggregator::day_subagent_spend(session, &data.daily_groups),
        );
        // Summed over every day: the conversation and `files_touched` below
        // cover the whole transcript, so a one-day tool count beside them
        // would describe a different span.
        let mut tool_usage: HashMap<&str, usize> = HashMap::new();
        for s in data
            .daily_groups
            .iter()
            .flat_map(|g| g.sessions.iter())
            .filter(|s| s.file_path == session.file_path)
        {
            for (tool, n) in &s.day_tool_usage {
                *tool_usage.entry(tool.as_str()).or_default() += n;
            }
        }

        let messages = load_conversation(&session.file_path).unwrap_or_default();
        let (files_touched, files_touched_total) = extract_files_touched(&messages);

        let entries = conversation_entries(&messages);
        let total = entries.len();
        let preview = |i: usize| entries[i].preview_json(full_text);

        let mut matches_total = None;
        let mut next_offset = None;
        let conversation = if let Some(q) = conv_query {
            let q_lower = q.to_lowercase();
            let match_indices: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.text.to_lowercase().contains(&q_lower))
                .map(|(i, _)| i)
                .collect();

            matches_total = Some(match_indices.len());
            let limit = conv_limit.unwrap_or(30);
            let mut include = std::collections::BTreeSet::new();
            for &idx in &match_indices {
                if idx > 0 {
                    include.insert(idx - 1);
                }
                include.insert(idx);
                if idx + 1 < total {
                    include.insert(idx + 1);
                }
            }

            let mut result_conv = Vec::new();
            let mut prev_idx: Option<usize> = None;
            for &idx in include.range(conv_offset.unwrap_or(0)..) {
                if result_conv.len() >= limit {
                    next_offset = Some(idx);
                    break;
                }
                if let Some(prev) = prev_idx
                    && idx > prev + 1
                {
                    result_conv.push(serde_json::json!({
                        "role": "...",
                        "text": format!("({} entries omitted)", idx - prev - 1),
                    }));
                }
                let is_match = match_indices.binary_search(&idx).is_ok();
                let mut entry = if is_match {
                    entries[idx].match_json(&q_lower, full_text)
                } else {
                    preview(idx)
                };
                entry["offset"] = serde_json::json!(idx);
                if is_match {
                    entry["match"] = serde_json::json!(true);
                }
                result_conv.push(entry);
                prev_idx = Some(idx);
            }
            result_conv
        } else {
            let max_conv = conv_limit.unwrap_or(DEFAULT_CONVERSATION_ENTRIES);
            if max_conv == 0 {
                vec![]
            } else if let Some(offset) = conv_offset {
                let start = offset.min(total);
                let end = start.saturating_add(max_conv).min(total);
                (start..end).map(preview).collect()
            } else if total <= max_conv {
                (0..total).map(preview).collect()
            } else {
                let head = max_conv * 2 / 3;
                let tail = max_conv - head;
                let mut v: Vec<serde_json::Value> = (0..head).map(preview).collect();
                v.push(serde_json::json!({
                    "role": "...",
                    "text": format!("({} entries omitted. Use conversation_offset to paginate, e.g. offset={} limit={})", total - head - tail, head, max_conv),
                }));
                v.extend((total - tail..total).map(preview));
                v
            }
        };

        let mut result = serde_json::json!({
            "session": session_json,
            "conversation": conversation,
            "conversation_total": total,
            "tool_usage": tool_usage,
            "files_touched": files_touched,
            "files_touched_total": files_touched_total,
        });
        if let Some(n) = matches_total {
            result["conversation_matches"] = n.into();
        }
        if let Some(idx) = next_offset {
            result["conversation_next_offset"] = idx.into();
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string(&result).unwrap_or_default(),
        )]))
    }
}

/// Every `(day_idx, session_idx)` a user session occupies — the positions
/// `search` results address — newest day first, since groups run newest-first.
fn positions_by_path(groups: &[DailyGroup]) -> HashMap<&std::path::Path, Vec<(usize, usize)>> {
    let mut out: HashMap<&std::path::Path, Vec<(usize, usize)>> = HashMap::new();
    for (day_idx, group) in groups.iter().enumerate() {
        for (session_idx, s) in group.user_sessions().enumerate() {
            out.entry(s.file_path.as_path())
                .or_default()
                .push((day_idx, session_idx));
        }
    }
    out
}

/// Set while a background index build or catch-up runs, so repeated `search`
/// calls start at most one.
static INDEX_REFRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Unix seconds at which the last background refresh finished; 0 = never.
static LAST_REFRESH_DONE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Seconds a finished refresh holds off the next catch-up. Each one re-parses
/// every session written since the last, whole — seconds of CPU and hundreds
/// of MB for one long transcript.
const CATCH_UP_COOL_DOWN_SECS: u64 = 60;

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn catch_up_cooled_down() -> bool {
    cooled_down(
        LAST_REFRESH_DONE.load(std::sync::atomic::Ordering::Acquire),
        unix_now(),
    )
}

fn cooled_down(last_done: u64, now: u64) -> bool {
    now.saturating_sub(last_done) >= CATCH_UP_COOL_DOWN_SECS
}

fn index_refresh_running() -> bool {
    INDEX_REFRESH.load(std::sync::atomic::Ordering::Acquire)
}

/// Bring the text-only mirror up to date after a reload, off the request: a
/// caller searching it with shell tools never goes through `search`.
fn spawn_message_export(data: &std::sync::Arc<LoadedData>) {
    let data = std::sync::Arc::clone(data);
    std::thread::spawn(move || {
        crate::derived::message_export::sync_default(&data.daily_groups);
    });
}

/// Build or catch up the content index off the request. Returns whether this
/// call started the work. A writer lock held by another ccsight process makes
/// the attempt fail harmlessly; the next `search` retries.
fn spawn_index_refresh(data: &std::sync::Arc<LoadedData>) -> bool {
    use std::sync::atomic::Ordering;
    struct Reset;
    impl Drop for Reset {
        // Runs on unwind too, so a panicking build cannot wedge the flag on
        // and block every later refresh.
        fn drop(&mut self) {
            LAST_REFRESH_DONE.store(unix_now(), Ordering::Release);
            INDEX_REFRESH.store(false, Ordering::Release);
        }
    }
    if INDEX_REFRESH.swap(true, Ordering::AcqRel) {
        return false;
    }
    let data = std::sync::Arc::clone(data);
    std::thread::spawn(move || {
        let _reset = Reset;
        let _ = crate::derived::SearchIndex::update_or_build(&data.daily_groups);
    });
    true
}

/// Index hits fetched before dedup, when `limit * 5` would be smaller. One hit
/// is one matching message, so a session that mentions the term throughout
/// collapses many hits into one result.
const MIN_INDEX_FETCH: usize = 200;

/// Conversation entries `sessions` returns for one session when the caller
/// names no limit. An unbounded default hands a whole transcript to a caller
/// that asked only "what happened here"; the omission marker in the middle
/// names `conversation_offset` for the rest.
const DEFAULT_CONVERSATION_ENTRIES: usize = 60;

use crate::text::round_cents;

fn clean_summary(text: &str) -> String {
    let text = text.trim();
    if text.starts_with("Implement the following plan:") || text.starts_with("/plan") {
        // A cached prompt has its newlines collapsed: the plan's `# ` heading
        // then sits inline instead of on a line of its own.
        // Only a ` # ` with space before it is a heading; `C# ` is not.
        if !text.contains('\n')
            && let Some((_, rest)) = text.split_once(" # ")
        {
            let title = rest.split(" #").next().unwrap_or(rest);
            return truncate(title.trim(), 120);
        }
        for line in text.lines().skip(1) {
            let line = line.trim();
            if let Some(title) = line.strip_prefix("# ") {
                return truncate(title.trim(), 120);
            }
            if !line.is_empty() && !line.starts_with('#') && line.len() > 5 {
                return truncate(line, 120);
            }
        }
    }
    truncate(text, 120)
}

fn truncate(text: &str, max: usize) -> String {
    let truncated: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        format!("{truncated}...")
    } else {
        truncated
    }
}

/// One conversation message with its whole text. Matching runs on this, and
/// only the JSON built from it is shortened: searching the shortened copy
/// misses every term past its cut, even where `search` located one.
struct ConvEntry {
    role: String,
    time: Option<String>,
    text: String,
}

/// Chars a preview keeps per message; user prompts and compaction recaps carry
/// the intent, so they get the larger share.
fn preview_len(role: &str) -> usize {
    if role == "assistant" { 200 } else { 300 }
}

/// Chars of a matched message returned around its first occurrence. A
/// message can run to tens of thousands of chars, so the whole of it is
/// returned only on request (`full_text`).
const MATCH_WINDOW_CHARS: usize = 2000;

fn conversation_entries(messages: &[ConversationMessage]) -> Vec<ConvEntry> {
    messages
        .iter()
        .filter(|m| matches!(m.role.as_str(), "user" | "assistant" | "recap"))
        .filter_map(|msg| {
            let text: String = msg
                .blocks
                .iter()
                .filter_map(|b| match b {
                    ConversationBlock::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            if text.is_empty() {
                return None;
            }
            // Dated: one transcript can span months, so a bare clock time
            // cannot say which day a message belongs to.
            let time = msg
                .timestamp_utc
                .map(|t| {
                    t.with_timezone(&Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .or_else(|| msg.timestamp.clone());
            Some(ConvEntry {
                role: msg.role.clone(),
                time,
                text,
            })
        })
        .collect()
}

impl ConvEntry {
    fn preview_json(&self, full_text: bool) -> serde_json::Value {
        let text = if full_text {
            self.text.clone()
        } else {
            truncate(&self.text, preview_len(&self.role))
        };
        serde_json::json!({ "role": self.role, "time": self.time, "text": text })
    }

    /// The matched message, cut to a window that is guaranteed to contain
    /// the first occurrence of `q_lower` rather than the message's head.
    fn match_json(&self, q_lower: &str, full_text: bool) -> serde_json::Value {
        let chars: Vec<char> = self.text.chars().collect();
        if full_text || chars.len() <= MATCH_WINDOW_CHARS {
            return self.preview_json(true);
        }
        let lower = self.text.to_lowercase();
        let hit = lower
            .find(q_lower)
            .map_or(0, |b| lower[..b].chars().count())
            .min(chars.len());
        let start = hit
            .saturating_sub(MATCH_WINDOW_CHARS / 2)
            .min(chars.len() - MATCH_WINDOW_CHARS);
        let end = start + MATCH_WINDOW_CHARS;
        let mut text: String = chars[start..end].iter().collect();
        if start > 0 {
            text.insert_str(0, "...");
        }
        if end < chars.len() {
            text.push_str("...");
        }
        serde_json::json!({
            "role": self.role,
            "time": self.time,
            "text": text,
            "text_truncated": true,
        })
    }
}

/// Files `files_touched` lists, most-touched first. A long session touches
/// hundreds, and the order is what lets a capped list still name the ones the
/// session was about.
const MAX_FILES_TOUCHED: usize = 40;

/// Scratch locations: a session's working files, not what it changed.
const SCRATCH_PREFIXES: &[&str] = &[
    "/tmp/",
    "/private/tmp/",
    "/private/var/folders/",
    "/var/folders/",
];

/// `(listed, total)`: the capped, most-touched-first list and how many
/// distinct non-scratch files there were in all.
fn extract_files_touched(messages: &[ConversationMessage]) -> (Vec<String>, usize) {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for msg in messages {
        for block in &msg.blocks {
            if let ConversationBlock::ToolUse {
                name,
                input_summary,
                ..
            } = block
                && matches!(name.as_str(), "Read" | "Edit" | "Write" | "MultiEdit")
                && !input_summary.is_empty()
                && !SCRATCH_PREFIXES
                    .iter()
                    .any(|p| input_summary.starts_with(p))
            {
                *counts.entry(input_summary.as_str()).or_default() += 1;
            }
        }
    }
    let total = counts.len();
    let mut ranked: Vec<(&str, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let listed = ranked
        .into_iter()
        .take(MAX_FILES_TOUCHED)
        .map(|(f, _)| f.to_string())
        .collect();
    (listed, total)
}

const AUTO_PREFIXES: &[&str] = &["You are a rule generator", "Generate a git commit message"];

/// Title for a session that has none: its first typed prompt, cleaned. Read
/// off the cached slice, so a load re-reads no transcript for it.
fn fallback_title(session: &crate::aggregator::SessionInfo) -> Option<String> {
    let first = session.first_user_message.as_deref()?.trim();
    if first.is_empty()
        || first.starts_with('<')
        || first.starts_with('[')
        || AUTO_PREFIXES.iter().any(|p| first.starts_with(p))
    {
        return None;
    }
    Some(clean_summary(first))
}

/// A `tokens` object: every kind and their total.
fn tokens_json(input: u64, output: u64, cache_creation: u64, cache_read: u64) -> serde_json::Value {
    let t = crate::aggregator::TokenStats {
        input_tokens: input,
        output_tokens: output,
        cache_creation_tokens: cache_creation,
        cache_read_tokens: cache_read,
        ..Default::default()
    };
    serde_json::json!({
        "input": input,
        "output": output,
        "cache_creation": cache_creation,
        "cache_read": cache_read,
        "total": t.all_tokens(),
    })
}

/// The share of a row that ran in subagents the session launched. The row's
/// `cost_usd` already includes it, as the TUI's rows do.
fn subagents_json(cost: f64, work_tokens: u64) -> serde_json::Value {
    serde_json::json!({ "cost_usd": round_cents(cost), "tokens": work_tokens })
}

/// Whole-session figures for a row that describes one day of the session.
/// `None` when the row's own figures are the session's: one active day, and no
/// subagent that spent on a day the session itself did not write.
fn session_total_json(
    total: &(
        crate::aggregator::SessionCumulative,
        &crate::aggregator::SessionInfo,
    ),
    row_subagents: &crate::aggregator::SubagentSpend,
) -> Option<serde_json::Value> {
    let (cum, newest) = total;
    if cum.days <= 1 && cum.subagents == *row_subagents {
        return None;
    }
    let (cost, unpriced) = cum.cost_with_subagents();
    let mut v = serde_json::json!({
        "cost_usd": round_cents(cost),
        "tokens": tokens_json(cum.input_tokens, cum.output_tokens, cum.cache_creation, cum.cache_read),
        "active_days": cum.days,
        "first_date": cum
            .earliest_start
            .map(|t| t.with_timezone(&Local).date_naive().to_string()),
        "last_date": newest
            .day_last_timestamp
            .with_timezone(&Local)
            .date_naive()
            .to_string(),
    });
    if cum.subagents.count > 0 {
        v["subagents"] = subagents_json(cum.subagents.cost, cum.subagents.work_tokens);
    }
    if unpriced {
        v["cost_is_lower_bound"] = serde_json::json!(true);
    }
    Some(v)
}

fn build_session_json(
    date: NaiveDate,
    session: &crate::aggregator::SessionInfo,
    calculator: &CostCalculator,
    total: Option<&(
        crate::aggregator::SessionCumulative,
        &crate::aggregator::SessionInfo,
    )>,
    subagents: crate::aggregator::SubagentSpend,
) -> serde_json::Value {
    let cost = session.cost(calculator) + subagents.cost;
    let day = session.day_token_total();
    let (cache_creation, cache_read) = (day.cache_creation_tokens, day.cache_read_tokens);

    let first_local = session.day_first_timestamp.with_timezone(&Local);
    let last_local = session.day_last_timestamp.with_timezone(&Local);
    let time_range = format!(
        "{}–{}",
        first_local.format("%H:%M"),
        last_local.format("%H:%M")
    );
    let duration_mins = session.day_duration_mins();

    let session_id = crate::infrastructure::session_id(&session.file_path)
        .chars()
        .take(8)
        .collect::<String>();

    let model_display = session
        .model
        .as_deref()
        .map(crate::aggregator::normalize_model_name)
        .unwrap_or_default();

    // The newest day's slice carries the current title: a rename or a late AI
    // title lands there, and the TUI and `search` read it from the same place.
    let titled = total.map_or(session, |(_, newest)| *newest);
    let summary = titled
        .display_title()
        .map(str::to_string)
        .or_else(|| fallback_title(titled));

    let mut row = serde_json::json!({
        "session_id": session_id,
        "date": date.to_string(),
        "time": time_range,
        "project": session.project_name,
        "model": model_display,
        "tokens": tokens_json(session.day_input_tokens, session.day_output_tokens, cache_creation, cache_read),
        "cost_usd": round_cents(cost),
        "summary": summary,
        "git_branch": session.git_branch,
        "duration_mins": duration_mins,
    });
    mark_lower_bound(&mut row, session, &subagents);
    if subagents.count > 0 {
        row["subagents"] = subagents_json(subagents.cost, subagents.work_tokens);
    }
    if let Some(t) = total.and_then(|t| session_total_json(t, &subagents)) {
        row["session_total"] = t;
    }
    row
}

/// Flags a row whose `cost_usd` leaves out a model with no known price.
fn mark_lower_bound(
    row: &mut serde_json::Value,
    session: &crate::aggregator::SessionInfo,
    subagents: &crate::aggregator::SubagentSpend,
) {
    if subagents.unpriced || session.has_unpriced_model(CostCalculator::global()) {
        row["cost_is_lower_bound"] = serde_json::json!(true);
    }
}

#[tool_handler]
impl ServerHandler for CcsightServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tool_list_changed().build())
            .with_server_info(Implementation::new("ccsight", env!("CARGO_PKG_VERSION")))
            .with_instructions("Claude Code usage analytics. Use 'stats' for aggregated metrics, 'sessions' to search sessions. Tool guide: 'search' to find past conversations by content (full-text, returns snippets with session_id) -> 'sessions' with session_id to get conversation detail. 'stats' for cost/token/model summaries. 'set_title' names a session (the calling one by default). Read tools accept date_from/date_to (YYYY-MM-DD) for date filtering. For regex, counts or questions these tools do not cover, ~/.ccsight/messages/ mirrors every transcript as text-only JSONL (Cowork under cowork/), one message per line (session_id, agent, project, ts in local time, role, model, tools, text; a `user` row is a typed prompt, agent is null in the user's own conversation), for rg / jq / duckdb.")
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(requested.clone())
    }
}

pub async fn run_mcp_server(limit: usize, took_over: bool) -> anyhow::Result<()> {
    let (input, output, writer) = crate::mcp_stdio::connect(limit, took_over)?;
    let service = CcsightServer::new(limit).serve((input, output)).await?;
    service.waiting().await?;
    tokio::task::spawn_blocking(|| writer.join()).await?.ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::test_helpers::helpers::{make_daily_group, make_session, make_session_with_tokens};
    use std::path::PathBuf;

    struct TempFile(PathBuf);
    use std::sync::atomic::{AtomicU64, Ordering};
    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    impl TempFile {
        fn new(prefix: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            Self(std::env::temp_dir().join(format!("{prefix}_{id}.jsonl")))
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
        fn write_jsonl(&self, entries: &[serde_json::Value]) {
            let mut f = std::fs::File::create(&self.0).unwrap();
            for e in entries {
                writeln!(f, "{}", serde_json::to_string(e).unwrap()).unwrap();
            }
        }
    }
    impl Drop for TempFile {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).ok();
        }
    }

    fn call_set_title(server: &CcsightServer, title: &str, id: &str) -> serde_json::Value {
        let params = SetTitleParams {
            title: title.to_string(),
            session_id: Some(id.to_string()),
        };
        extract_json(&server.set_title(Parameters(params)).unwrap())
    }

    // The title lands as the transcript's last row, under the full id, and
    // the reply carries the old one; a call that cannot name one session
    // writes nothing.
    #[test]
    fn set_title_writes_one_sessions_title_and_reports_the_old_one() {
        let named = TempFile::new("titled_alpha");
        let twin = TempFile::new("titled_alpine");
        let agent = TempFile::new("agent-sub");
        for f in [&named, &twin, &agent] {
            f.write_jsonl(&[serde_json::json!({"type": "user"})]);
        }
        let session = |f: &TempFile| {
            let mut s = make_session("proj", None, None);
            s.file_path = f.path().to_path_buf();
            s
        };
        let mut old = session(&named);
        old.custom_title = Some("old name".to_string());
        let mut sub = session(&agent);
        sub.is_subagent = true;
        let today = Local::now().date_naive();
        let server = CcsightServer::from_groups(vec![make_daily_group(
            today,
            vec![old, session(&twin), sub],
        )]);
        let id = crate::infrastructure::session_id(named.path());
        let lines = |f: &TempFile| std::fs::read_to_string(f.path()).unwrap().lines().count();

        let out = call_set_title(&server, " new\tname ", &id[..id.len() - 1]);
        assert_eq!(out["session_id"], id.as_str(), "{out}");
        assert_eq!(out["title"], "new name");
        assert_eq!(out["previous_title"], "old name");
        let written = std::fs::read_to_string(named.path()).unwrap();
        let last: serde_json::Value =
            serde_json::from_str(written.lines().last().unwrap()).unwrap();
        assert_eq!(last["type"], "custom-title");
        assert_eq!(last["customTitle"], "new name");
        assert_eq!(last["sessionId"], id.as_str());

        let before = (lines(&named), lines(&twin), lines(&agent));
        for (title, target) in [
            ("  ", id.as_str()),
            ("x", "titled_alp"),
            ("x", "missing"),
            (
                "x",
                crate::infrastructure::session_id(agent.path()).as_str(),
            ),
        ] {
            let out = call_set_title(&server, title, target);
            assert!(out["error"].is_string(), "{title:?} {target}: {out}");
        }
        assert_eq!((lines(&named), lines(&twin), lines(&agent)), before);
    }

    fn extract_conversation(messages: &[ConversationMessage]) -> Vec<serde_json::Value> {
        conversation_entries(messages)
            .iter()
            .map(|e| e.preview_json(false))
            .collect()
    }

    fn extract_json(result: &CallToolResult) -> serde_json::Value {
        let text = &result.content[0]
            .as_text()
            .expect("expected text content")
            .text;
        serde_json::from_str(text).unwrap()
    }

    fn call_stats(server: &CcsightServer, period: Option<Period>) -> serde_json::Value {
        let params = StatsParams {
            period,
            date_from: None,
            date_to: None,
            group_by: None,
            compact: Some(false),
        };
        extract_json(&server.stats(Parameters(params)).unwrap())
    }

    // `mcp_servers` + `projects` + `languages` are the bulk of the payload, and
    // a caller after totals pays for them in context it cannot use.
    #[test]
    fn stats_compact_drops_the_per_entity_lists_and_keeps_the_totals() {
        let server = CcsightServer::from_groups(make_test_groups());
        let call = |compact: Option<bool>| {
            extract_json(
                &server
                    .stats(Parameters(StatsParams {
                        period: None,
                        date_from: None,
                        date_to: None,
                        group_by: None,
                        compact,
                    }))
                    .unwrap(),
            )
        };
        let full = call(Some(false));
        let compact = call(None);
        assert_eq!(compact, call(Some(true)), "an unset compact is compact");

        for key in ["mcp_servers", "projects", "languages"] {
            assert!(full.get(key).is_some(), "{key} missing from the full form");
            assert!(compact.get(key).is_none(), "{key} survived compact");
        }
        for key in [
            "total_cost_usd",
            "total_sessions",
            "tokens",
            "model_breakdown",
            "hourly_pattern",
            "top_tools",
        ] {
            assert!(compact.get(key).is_some(), "compact dropped {key}");
        }
        assert_eq!(
            compact["total_cost_usd"], full["total_cost_usd"],
            "compact must not change the numbers"
        );
        assert!(
            compact.to_string().len() < full.to_string().len(),
            "compact has to be smaller"
        );
    }

    fn call_stats_range(
        server: &CcsightServer,
        start: &str,
        end: Option<&str>,
    ) -> serde_json::Value {
        let params = StatsParams {
            period: None,
            date_from: Some(start.to_string()),
            date_to: end.map(String::from),
            group_by: None,
            compact: Some(false),
        };
        extract_json(&server.stats(Parameters(params)).unwrap())
    }

    fn call_sessions(
        server: &CcsightServer,
        query: Option<&str>,
        project: Option<&str>,
        date: Option<&str>,
        limit: Option<usize>,
    ) -> serde_json::Value {
        let params = SessionsParams {
            session_id: None,
            query: query.map(String::from),
            project: project.map(String::from),
            date: date.map(String::from),
            date_from: None,
            date_to: None,
            sort: None,
            limit,
            conversation_limit: None,
            conversation_offset: None,
            conversation_query: None,
            full_text: None,
            pinned: None,
        };
        extract_json(&server.sessions(Parameters(params)).unwrap())
    }

    fn call_session_detail(
        server: &CcsightServer,
        session_id: &str,
        date: Option<&str>,
    ) -> serde_json::Value {
        let params = SessionsParams {
            session_id: Some(session_id.to_string()),
            query: None,
            project: None,
            date: date.map(String::from),
            date_from: None,
            date_to: None,
            sort: None,
            limit: None,
            conversation_limit: None,
            conversation_offset: None,
            conversation_query: None,
            full_text: None,
            pinned: None,
        };
        extract_json(&server.sessions(Parameters(params)).unwrap())
    }

    fn make_test_groups() -> Vec<DailyGroup> {
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let last_week = today - chrono::Duration::days(8);

        // Distinct file_path per session: total_sessions dedups by path, so the
        // default shared `/tmp/test.jsonl` would collapse every session to one.
        let with_path = |mut s: crate::aggregator::SessionInfo, path: &str| {
            s.file_path = std::path::PathBuf::from(path);
            s
        };
        vec![
            make_daily_group(
                today,
                vec![
                    with_path(
                        make_session_with_tokens(
                            "~/projects/app-a",
                            100_000,
                            50_000,
                            "claude-sonnet-4-20250514",
                        ),
                        "/tmp/app-a-today.jsonl",
                    ),
                    {
                        let mut s = with_path(
                            make_session_with_tokens(
                                "~/projects/other",
                                50_000,
                                25_000,
                                "claude-sonnet-4-20250514",
                            ),
                            "/tmp/other-today.jsonl",
                        );
                        s.summary = Some("Fix login bug".to_string());
                        s.git_branch = Some("fix/login".to_string());
                        s
                    },
                ],
            ),
            make_daily_group(
                yesterday,
                vec![with_path(
                    make_session_with_tokens(
                        "~/projects/app-a",
                        80_000,
                        40_000,
                        "claude-opus-4-5-20251101",
                    ),
                    "/tmp/app-a-yesterday.jsonl",
                )],
            ),
            make_daily_group(
                last_week,
                vec![with_path(
                    make_session_with_tokens(
                        "~/projects/old-project",
                        30_000,
                        10_000,
                        "claude-sonnet-4-20250514",
                    ),
                    "/tmp/old-project.jsonl",
                )],
            ),
        ]
    }

    #[test]
    fn test_period_to_filter_mappings() {
        let f = period_to_filter;
        assert_eq!(f(Some(Period::Today)), PeriodFilter::Today);
        assert_eq!(f(Some(Period::Week)), PeriodFilter::Last7d);
        assert_eq!(f(Some(Period::Month)), PeriodFilter::Last30d);
        assert_eq!(f(Some(Period::All)), PeriodFilter::All);
        assert_eq!(f(None), PeriodFilter::All);
    }

    #[test]
    fn test_filter_groups_by_date_range_no_filter() {
        let groups = make_test_groups();
        let filtered = filter_groups_by_date_range(&groups, None, None);
        assert_eq!(filtered.len(), 3);
    }

    #[test]
    fn test_filter_groups_by_date_range_start_only() {
        let groups = make_test_groups();
        let today = Local::now().date_naive();
        let filtered = filter_groups_by_date_range(&groups, Some(today), None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].date, today);
    }

    #[test]
    fn test_filter_groups_by_date_range_start_and_end() {
        let groups = make_test_groups();
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let filtered = filter_groups_by_date_range(&groups, Some(yesterday), Some(today));
        assert_eq!(filtered.len(), 2);
    }

    #[test]
    fn test_filter_groups_empty_result() {
        let groups = make_test_groups();
        let future = Local::now().date_naive() + chrono::Duration::days(30);
        let filtered = filter_groups_by_date_range(&groups, Some(future), None);
        assert!(filtered.is_empty());
    }

    fn live_session(id: &str) -> crate::infrastructure::live_sessions::LiveSession {
        crate::infrastructure::live_sessions::LiveSession {
            session_id: id.to_string(),
            jsonl_path: None,
            cwd: std::path::PathBuf::from("/Users/me/proj"),
            name: None,
            status: None,
            waiting_for: None,
            pid: 5,
            started_at: None,
            updated_at: None,
            jsonl_mtime: None,
            is_live: true,
            was_recently_live: false,
        }
    }

    #[test]
    fn build_live_row_compact_keeps_state_drops_heavy_fields() {
        let s = live_session("1f3a9c2e");
        let row = build_live_row(
            &s,
            StatusTier::Today,
            Some(120),
            crate::session_state::SessionState::AwaitingInput,
            "assistant turn finished; no input for 2m",
            true,
            None,
            None,
            None,
        );
        assert_eq!(row["state"], "awaiting_input");
        assert_eq!(row["age_secs"], 120);
        assert_eq!(row["project"], "proj");
        assert!(row.get("reason").is_some());
        for k in ["tokens", "cost", "model", "ai_title", "last_user_message"] {
            assert!(row.get(k).is_none(), "compact must drop {k}");
        }
    }

    #[test]
    fn build_live_row_full_has_state_and_heavy_fields_and_omits_empty_reason() {
        let s = live_session("x");
        let row = build_live_row(
            &s,
            StatusTier::Today,
            Some(0),
            crate::session_state::SessionState::Active,
            "",
            false,
            None,
            None,
            None,
        );
        assert_eq!(row["state"], "active");
        assert!(row.get("tokens").is_some());
        assert!(row.get("cost").is_some());
        assert!(row.get("last_user_message").is_some());
        // An active session has no reason → field omitted, not empty string.
        assert!(row.get("reason").is_none());
    }

    #[test]
    fn build_live_row_reports_cross_day_lifetime_total_not_a_single_day() {
        // The MCP-side wiring: index the shared cumulative_by_path map and
        // forward (cost, input+output) into the row. Pins that the row carries
        // the cross-day SUM and the newest day's model — guarding the exact seam
        // a per-day / single-day regression would silently revert.
        let newer = Local::now().date_naive();
        let older = newer - chrono::Duration::days(1);
        // Same default file_path on both days, so cumulative_by_path folds them.
        let groups = vec![
            make_daily_group(
                newer,
                vec![make_session_with_tokens("p", 3000, 800, "claude-opus-4-8")],
            ),
            make_daily_group(
                older,
                vec![make_session_with_tokens(
                    "p",
                    1000,
                    200,
                    "claude-sonnet-4-6",
                )],
            ),
        ];
        let map = crate::aggregator::cumulative_by_path(&groups);
        let path = std::path::Path::new("/tmp/test.jsonl");
        let (cum, meta) = map.get(path).expect("folded session");
        let total = Some((cum.cost, cum.input_tokens + cum.output_tokens, cum.unpriced));

        let s = live_session("x");
        let row = build_live_row(
            &s,
            StatusTier::Today,
            Some(0),
            crate::session_state::SessionState::Active,
            "",
            false,
            total,
            Some(meta),
            None,
        );
        // Lifetime total 3000+800+1000+200, NOT the newest day's 3800.
        assert_eq!(row["tokens"], 5000);
        assert_ne!(row["tokens"], 3800);
        assert!(row["cost"].as_f64().unwrap() > 0.0);
        // Representative model is the newest day's slice (Opus, not Sonnet).
        assert_eq!(row["model"], "Opus 4.8");
        // All models priced → no lower-bound flag (parity with the TUI's no-`*`).
        assert!(row.get("cost_is_lower_bound").is_none());
    }

    #[test]
    fn build_live_row_flags_cost_is_lower_bound_for_unpriced_model() {
        // An unpriced model makes `cost` an undercount; the row must signal it
        // (the MCP analogue of the TUI's `$N*`), and only in non-compact mode.
        let s = live_session("x");
        let unpriced_total = Some((0.0, 1234, true));
        let row = build_live_row(
            &s,
            StatusTier::Today,
            Some(0),
            crate::session_state::SessionState::Active,
            "",
            false,
            unpriced_total,
            None,
            None,
        );
        assert_eq!(row["cost_is_lower_bound"], true);

        // Compact mode drops cost entirely, so the flag must not appear there.
        let compact = build_live_row(
            &s,
            StatusTier::Today,
            Some(0),
            crate::session_state::SessionState::Active,
            "",
            true,
            unpriced_total,
            None,
            None,
        );
        assert!(compact.get("cost_is_lower_bound").is_none());
    }

    #[test]
    fn a_live_row_totals_its_processes_and_lists_them_unless_compact() {
        use crate::infrastructure::processes::{ProcSample, ProcessGroup};
        let sample = |pid, rss| ProcSample {
            pid,
            parent: Some(1),
            name: format!("p{pid}"),
            script: None,
            rss_bytes: rss,
            cpu_percent: Some(1.5),
            start_time: 0,
            claude_pid: None,
            session_id: None,
        };
        let group = ProcessGroup {
            processes: vec![sample(10, 300), sample(11, 200)],
        };
        let row = |compact| {
            build_live_row(
                &live_session("x"),
                StatusTier::Today,
                Some(0),
                crate::session_state::SessionState::Active,
                "",
                compact,
                None,
                None,
                Some(&group),
            )
        };
        let full = row(false);
        assert_eq!(full["rss_bytes"], 500);
        assert_eq!(full["cpu_percent"], 3.0);
        assert_eq!(full["processes"][1]["pid"], 11);
        let compact = row(true);
        assert_eq!(compact["rss_bytes"], 500);
        assert!(compact.get("processes").is_none());
    }

    #[test]
    fn a_session_row_carries_the_subagents_it_launched_as_the_tui_does() {
        use crate::aggregator::SubagentSpend;
        let session = make_session_with_tokens("~/p", 1_000_000, 0, "claude-opus-4-6");
        let calculator = CostCalculator::global();
        let own = session.cost(calculator);
        let spend = SubagentSpend {
            count: 2,
            work_tokens: 500,
            all_tokens: 500,
            cost: own,
            unpriced: false,
        };
        let date = NaiveDate::from_ymd_opt(2026, 3, 19).unwrap(); // lint-ok: date-literal
        let json = build_session_json(date, &session, calculator, None, spend);
        assert_eq!(json["cost_usd"], serde_json::json!(round_cents(2.0 * own)));
        assert_eq!(json["subagents"]["tokens"], 500);
        let bare = build_session_json(date, &session, calculator, None, SubagentSpend::default());
        assert!(
            bare.get("subagents").is_none(),
            "no block without subagents"
        );
    }

    #[test]
    fn test_build_session_json_fields() {
        let session = make_session_with_tokens(
            "~/projects/myapp",
            100_000,
            50_000,
            "claude-sonnet-4-20250514",
        );
        let date = NaiveDate::from_ymd_opt(2026, 3, 19).unwrap(); // lint-ok: date-literal
        let calculator = CostCalculator::global();

        let json = build_session_json(date, &session, calculator, None, Default::default());

        assert_eq!(json["date"], "2026-03-19"); // lint-ok: date-literal
        assert_eq!(json["project"], "~/projects/myapp");
        assert_eq!(json["model"], "Sonnet 4");
        assert_eq!(json["tokens"]["input"], 100_000);
        assert_eq!(json["tokens"]["output"], 50_000);
        assert!(json["cost_usd"].as_f64().unwrap() > 0.0);
        assert!(json["duration_mins"].is_number());
        assert!(json["time"].is_string());
    }

    #[test]
    fn test_build_session_json_with_summary_and_branch() {
        let mut session = make_session(
            "~/projects/app",
            Some("Added MCP support"),
            Some("feature/mcp"),
        );
        session.model = Some("claude-sonnet-4-20250514".to_string());
        let date = NaiveDate::from_ymd_opt(2026, 3, 19).unwrap(); // lint-ok: date-literal
        let json = build_session_json(
            date,
            &session,
            CostCalculator::global(),
            None,
            Default::default(),
        );

        assert_eq!(json["summary"], "Added MCP support");
        assert_eq!(json["git_branch"], "feature/mcp");
    }

    #[test]
    fn test_build_session_json_null_optional_fields() {
        let session =
            make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514");
        let date = NaiveDate::from_ymd_opt(2026, 3, 19).unwrap(); // lint-ok: date-literal
        let json = build_session_json(
            date,
            &session,
            CostCalculator::global(),
            None,
            Default::default(),
        );

        assert!(json["summary"].is_null());
        assert!(json["git_branch"].is_null());
    }

    #[test]
    fn test_build_session_json_session_id_truncated() {
        let mut session =
            make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514");
        session.file_path = std::path::PathBuf::from("/tmp/abcdefghijklmnop.jsonl");
        let date = NaiveDate::from_ymd_opt(2026, 3, 19).unwrap(); // lint-ok: date-literal
        let json = build_session_json(
            date,
            &session,
            CostCalculator::global(),
            None,
            Default::default(),
        );

        assert_eq!(json["session_id"].as_str().unwrap().len(), 8);
        assert_eq!(json["session_id"], "abcdefgh");
    }

    #[test]
    fn load_memoizes_on_matching_signature_and_reloads_on_change() {
        let server = CcsightServer::from_groups(Vec::new());
        // Same signature → the memoized Arc is reused, not rebuilt.
        let a = server.load();
        let b = server.load();
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        // A signature mismatch (as if the on-disk state changed) → rebuild.
        {
            let mut guard = server.cached.lock().unwrap();
            let (sig, _) = guard.as_mut().unwrap();
            *sig = sig.wrapping_add(1);
        }
        let c = server.load();
        assert!(!std::sync::Arc::ptr_eq(&a, &c));
    }

    #[test]
    fn test_stats_total_sessions_dedups_multiday_session() {
        // One session resumed across two days appears in both day groups; it is
        // one session, not two. total_sessions must dedup by file_path.
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let mut day1 =
            make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514");
        day1.file_path = std::path::PathBuf::from("/tmp/resumed.jsonl");
        let mut day2 =
            make_session_with_tokens("~/projects/app", 2000, 1000, "claude-sonnet-4-20250514");
        day2.file_path = std::path::PathBuf::from("/tmp/resumed.jsonl");
        let server = CcsightServer::from_groups(vec![
            make_daily_group(yesterday, vec![day1]),
            make_daily_group(today, vec![day2]),
        ]);
        let json = call_stats(&server, None);
        assert_eq!(
            json["total_sessions"], 1,
            "multi-day session counts once, not per active day"
        );
        // The per-project count must reconcile with the deduped total in the
        // same response, while tokens still sum both day slices.
        assert_eq!(json["projects"][0]["sessions"], 1);
        assert_eq!(json["projects"][0]["work_tokens"], 4500);
    }

    #[test]
    fn test_stats_all_period() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_stats(&server, None);

        assert_eq!(json["period"], "all");
        assert_eq!(json["total_sessions"], 4);
        assert!(json["total_cost_usd"].as_f64().unwrap() > 0.0);
        assert!(json["tokens"]["input"].as_u64().unwrap() > 0);
        assert!(json["tokens"]["output"].as_u64().unwrap() > 0);
        assert!(!json["model_breakdown"].as_array().unwrap().is_empty());
        assert!(!json["projects"].as_array().unwrap().is_empty());
        assert!(json["projects"][0]["cost_usd"].as_f64().is_some());
        assert!(json["cache_hit_rate_pct"].as_f64().is_some());
        assert!(json["tokens"]["cache_creation"].as_u64().is_some());
        assert!(json["tokens"]["cache_read"].as_u64().is_some());
    }

    #[test]
    fn test_stats_today_period() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_stats(&server, Some(Period::Today));

        assert_eq!(json["period"], "today");
        assert_eq!(json["total_sessions"], 2);
    }

    #[test]
    fn test_stats_week_period() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_stats(&server, Some(Period::Week));

        assert_eq!(json["period"], "week");
        assert_eq!(
            json["total_sessions"], 3,
            "should include today + yesterday but not last_week"
        );
    }

    // One subagent rule for the TUI and MCP: counts leave subagents out,
    // per-project tokens and tool / hour tallies take them in.
    #[test]
    fn stats_counts_exclude_subagents_and_tallies_include_them() {
        let today = Local::now().date_naive();
        let mut user =
            make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514");
        user.day_tool_usage.insert("Read".to_string(), 2);
        let mut sub =
            make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514");
        sub.file_path = std::path::PathBuf::from("/tmp/test/app/subagents/agent-1.jsonl");
        sub.is_subagent = true;
        sub.day_tool_usage.insert("Read".to_string(), 3);
        sub.day_hourly_work_tokens.insert(9, 700);
        let server = CcsightServer::from_groups(vec![make_daily_group(today, vec![user, sub])]);
        let json = call_stats(&server, None);

        assert_eq!(
            json["projects"][0]["sessions"], 1,
            "a subagent is not a session"
        );
        assert_eq!(
            json["top_tools"][0]["count"], 5,
            "subagent tool calls count"
        );
        assert_eq!(json["hourly_pattern"]["9"], 700, "subagent hours count");
    }

    #[test]
    fn test_stats_subagent_cost_included_sessions_excluded() {
        let today = Local::now().date_naive();
        let mut subagent =
            make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514");
        subagent.is_subagent = true;

        let groups = vec![make_daily_group(
            today,
            vec![
                make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514"),
                subagent,
            ],
        )];
        let server = CcsightServer::from_groups(groups);
        let json = call_stats(&server, None);

        assert_eq!(
            json["total_sessions"], 1,
            "session count excludes subagents"
        );
        assert_eq!(
            json["tokens"]["input"], 2000,
            "token counts include subagents"
        );
        assert!(
            json["total_cost_usd"].as_f64().unwrap() > 0.0,
            "cost includes subagents"
        );

        let single = call_stats(
            &CcsightServer::from_groups(vec![make_daily_group(
                today,
                vec![make_session_with_tokens(
                    "~/projects/app",
                    1000,
                    500,
                    "claude-sonnet-4-20250514",
                )],
            )]),
            None,
        );
        let cost_without = single["total_cost_usd"].as_f64().unwrap();
        let cost_with = json["total_cost_usd"].as_f64().unwrap();
        assert!(
            cost_with > cost_without,
            "cost with subagent should be higher"
        );
    }

    #[test]
    fn test_stats_projects_returns_all() {
        let today = Local::now().date_naive();
        let sessions: Vec<_> = (0..8)
            .map(|i| {
                make_session_with_tokens(
                    &format!("~/projects/project-{i}"),
                    1000,
                    500,
                    "claude-sonnet-4-20250514",
                )
            })
            .collect();
        let server = CcsightServer::from_groups(vec![make_daily_group(today, sessions)]);
        let json = call_stats(&server, None);

        assert_eq!(json["projects"].as_array().unwrap().len(), 8);
    }

    #[test]
    fn test_stats_empty_groups() {
        let server = CcsightServer::from_groups(vec![]);
        let json = call_stats(&server, None);

        assert_eq!(json["total_sessions"], 0);
        assert_eq!(json["total_cost_usd"], 0.0);
        assert_eq!(json["tokens"]["input"], 0);
        // No sessions → no pricing gap to report.
        assert!(json["pricing_gap"].is_null());
    }

    #[test]
    fn test_stats_pricing_gap_flagged_for_unknown_model() {
        // Regression: when a session uses a model not in `pricing.rs`, the stats tool
        // must surface `pricing_gap` so callers know `total_cost_usd` is undercounted.
        let today = Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![make_session_with_tokens(
                "~/projects/app",
                100_000,
                50_000,
                "claude-future-experimental-x",
            )],
        )];
        let server = CcsightServer::from_groups(groups);
        let json = call_stats(&server, None);

        assert!(
            !json["pricing_gap"].is_null(),
            "pricing_gap should be present when an unknown model is used. Got: {json}"
        );
        assert_eq!(json["pricing_gap"]["count"], 1);
        let models = json["pricing_gap"]["models"]
            .as_array()
            .expect("models is array");
        assert_eq!(models.len(), 1);
        // The model name is normalized — future families preserve their raw name.
        assert!(
            models[0]
                .as_str()
                .is_some_and(|s| s.contains("future-experimental-x")),
            "pricing_gap.models should include the raw/normalized unknown model name. Got: {json}"
        );
    }

    #[test]
    fn test_stats_no_pricing_gap_when_all_models_priced() {
        // Regression: when every model in the window has pricing, `pricing_gap` must be
        // null so downstream consumers don't warn unnecessarily.
        let today = Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![make_session_with_tokens(
                "~/projects/app",
                100_000,
                50_000,
                "claude-opus-4-5-20251101",
            )],
        )];
        let server = CcsightServer::from_groups(groups);
        let json = call_stats(&server, None);

        assert!(
            json["pricing_gap"].is_null(),
            "pricing_gap should be null when all models are priced. Got: {json}"
        );
    }

    #[test]
    fn test_stats_model_breakdown_sorted_by_cost() {
        let today = Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![
                make_session_with_tokens(
                    "~/projects/app",
                    100_000,
                    50_000,
                    "claude-opus-4-5-20251101",
                ),
                make_session_with_tokens(
                    "~/projects/app",
                    100_000,
                    50_000,
                    "claude-sonnet-4-20250514",
                ),
            ],
        )];
        let server = CcsightServer::from_groups(groups);
        let json = call_stats(&server, None);

        let breakdown = json["model_breakdown"].as_array().unwrap();
        assert!(breakdown.len() >= 2);
        let first_cost = breakdown[0]["cost_usd"].as_f64().unwrap();
        let second_cost = breakdown[1]["cost_usd"].as_f64().unwrap();
        assert!(first_cost >= second_cost);
    }

    #[test]
    fn test_stats_hourly_work_tokens() {
        let today = Local::now().date_naive();
        let mut session =
            make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514");
        session.day_hourly_work_tokens.insert(10, 5000);
        session.day_hourly_work_tokens.insert(14, 3000);

        let server = CcsightServer::from_groups(vec![make_daily_group(today, vec![session])]);
        let json = call_stats(&server, None);

        let hourly = json["hourly_pattern"].as_object().unwrap();
        assert_eq!(hourly["10"], 5000);
        assert_eq!(hourly["14"], 3000);
    }

    #[test]
    fn test_stats_date_range_for_all() {
        let server = CcsightServer::from_groups(vec![]);
        let json = call_stats(&server, Some(Period::All));
        assert!(json["date_range"].is_null());
    }

    #[test]
    fn test_stats_date_range_for_today() {
        let server = CcsightServer::from_groups(vec![]);
        let json = call_stats(&server, Some(Period::Today));
        let today = Local::now().date_naive().to_string();
        assert_eq!(json["date_range"]["start"], today);
        assert_eq!(json["date_range"]["end"], today);
    }

    #[test]
    fn test_stats_tokens_total_work_equals_input_plus_output() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_stats(&server, None);

        let input = json["tokens"]["input"].as_u64().unwrap();
        let output = json["tokens"]["output"].as_u64().unwrap();
        let total_work = json["tokens"]["total_work"].as_u64().unwrap();
        assert_eq!(total_work, input + output);
        // `total` is the Dashboard's total-tokens card: cache included.
        let cache = ["cache_creation", "cache_read"].map(|k| json["tokens"][k].as_u64().unwrap());
        assert_eq!(
            json["tokens"]["total"].as_u64().unwrap(),
            input + output + cache[0] + cache[1]
        );
        let view = crate::aggregator::Stats::from_groups(&make_test_groups());
        assert_eq!(json["tokens"]["total"], view.total_tokens.all_tokens());
    }

    // Every `tokens` object (stats, rows, session totals) counts cache in its total.
    #[test]
    fn a_tokens_total_counts_every_kind() {
        let json = tokens_json(1, 20, 300, 4000);
        assert_eq!(json["total"], 4321);
        assert_eq!(json["cache_creation"], 300);
    }

    #[test]
    fn test_sessions_no_filter() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_sessions(&server, None, None, None, None);

        assert_eq!(json["count"], 4);
        assert_eq!(json["sessions"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn test_sessions_project_filter() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_sessions(&server, None, Some("app-a"), None, None);

        assert_eq!(json["count"], 2);
        for s in json["sessions"].as_array().unwrap() {
            assert!(s["project"].as_str().unwrap().contains("app-a"));
        }
    }

    #[test]
    fn test_sessions_date_filter() {
        let today = Local::now().date_naive();
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_sessions(&server, None, None, Some(&today.to_string()), None);

        assert_eq!(json["count"], 2);
        for s in json["sessions"].as_array().unwrap() {
            assert_eq!(s["date"].as_str().unwrap(), today.to_string());
        }
    }

    #[test]
    fn test_sessions_query_filter() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_sessions(&server, Some("login"), None, None, None);

        assert_eq!(json["count"], 1);
        assert_eq!(json["sessions"][0]["summary"], "Fix login bug");
    }

    #[test]
    fn test_sessions_limit() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_sessions(&server, None, None, None, Some(2));
        assert_eq!(json["count"], 2);
    }

    #[test]
    fn test_sessions_excludes_subagents() {
        let today = Local::now().date_naive();
        let mut subagent =
            make_session_with_tokens("~/projects/app", 1000, 500, "claude-sonnet-4-20250514");
        subagent.is_subagent = true;

        let groups = vec![make_daily_group(
            today,
            vec![
                make_session_with_tokens("~/projects/app", 2000, 1000, "claude-sonnet-4-20250514"),
                subagent,
            ],
        )];
        let server = CcsightServer::from_groups(groups);
        let json = call_sessions(&server, None, None, None, None);
        assert_eq!(json["count"], 1);
    }

    #[test]
    fn test_sessions_empty_groups() {
        let server = CcsightServer::from_groups(vec![]);
        let json = call_sessions(&server, None, None, None, None);

        assert_eq!(json["count"], 0);
        assert!(json["sessions"].as_array().unwrap().is_empty());
    }

    #[test]
    fn test_sessions_no_match_query() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_sessions(&server, Some("nonexistent-xyz-123"), None, None, None);
        assert_eq!(json["count"], 0);
    }

    #[test]
    fn test_sessions_project_case_insensitive() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_sessions(&server, None, Some("APP-A"), None, None);
        assert_eq!(json["count"], 2);
    }

    #[test]
    fn test_sessions_query_excludes_subagents() {
        let today = Local::now().date_naive();
        let mut subagent = make_session("~/projects/app", Some("Fix login bug"), Some("main"));
        subagent.is_subagent = true;
        let normal = make_session("~/projects/app", Some("Fix login issue"), Some("main"));

        let groups = vec![make_daily_group(today, vec![normal, subagent])];
        let server = CcsightServer::from_groups(groups);
        let json = call_sessions(&server, Some("login"), None, None, None);

        assert_eq!(json["count"], 1, "query results should exclude subagents");
    }

    #[test]
    fn test_sessions_query_with_project_filter() {
        let today = Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![
                make_session("~/projects/app-a", Some("Fix login bug"), None),
                make_session("~/projects/app-b", Some("Fix login issue"), None),
            ],
        )];
        let server = CcsightServer::from_groups(groups);
        let json = call_sessions(&server, Some("login"), Some("app-a"), None, None);

        assert_eq!(json["count"], 1);
        assert_eq!(json["sessions"][0]["project"], "~/projects/app-a");
    }

    #[test]
    fn test_sessions_query_with_date_filter() {
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let groups = vec![
            make_daily_group(
                today,
                vec![make_session(
                    "~/projects/app",
                    Some("Fix login today"),
                    None,
                )],
            ),
            make_daily_group(
                yesterday,
                vec![make_session(
                    "~/projects/app",
                    Some("Fix login yesterday"),
                    None,
                )],
            ),
        ];
        let server = CcsightServer::from_groups(groups);
        let json = call_sessions(&server, Some("login"), None, Some(&today.to_string()), None);

        assert_eq!(json["count"], 1);
        assert_eq!(json["sessions"][0]["date"], today.to_string());
    }

    #[test]
    fn test_sessions_query_with_limit() {
        let today = Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![
                make_session("~/projects/app", Some("Fix bug one"), None),
                make_session("~/projects/app", Some("Fix bug two"), None),
                make_session("~/projects/app", Some("Fix bug three"), None),
            ],
        )];
        let server = CcsightServer::from_groups(groups);
        let json = call_sessions(&server, Some("bug"), None, None, Some(2));

        assert_eq!(json["count"], 2);
    }

    #[test]
    fn test_server_info() {
        let server = CcsightServer::from_groups(vec![]);
        let info = server.get_info();

        assert_eq!(info.server_info.name, "ccsight");
        assert!(info.instructions.is_some());
        assert!(info.instructions.unwrap().contains("stats"));
    }

    #[test]
    fn test_session_detail_not_found() {
        let server = CcsightServer::from_groups(make_test_groups());
        let params = serde_json::from_str(r#"{"session_id":"nonexist"}"#).unwrap();
        let out = server.sessions(Parameters(params)).unwrap();
        assert_eq!(out.is_error, Some(true));
        assert_eq!(extract_json(&out)["error"], "Session not found");
    }

    #[test]
    fn test_session_detail_found_by_id() {
        let today = Local::now().date_naive();
        let mut session =
            make_session_with_tokens("~/projects/app", 5000, 2000, "claude-sonnet-4-20250514");
        session.file_path = std::path::PathBuf::from("/tmp/abcd1234-rest-of-id.jsonl");
        session.summary = Some("Test summary".to_string());
        session.day_tool_usage.insert("Read".to_string(), 5);
        session.day_tool_usage.insert("Edit".to_string(), 3);

        let groups = vec![make_daily_group(today, vec![session])];
        let server = CcsightServer::from_groups(groups);
        let json = call_session_detail(&server, "abcd1234", None);

        assert!(json["error"].is_null(), "should find the session");
        assert_eq!(json["session"]["session_id"], "abcd1234");
        assert_eq!(json["session"]["project"], "~/projects/app");
        assert_eq!(json["tool_usage"]["Read"], 5);
        assert_eq!(json["tool_usage"]["Edit"], 3);
    }

    #[test]
    fn test_session_detail_with_date_filter() {
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let mut s1 =
            make_session_with_tokens("~/projects/a", 1000, 500, "claude-sonnet-4-20250514");
        s1.file_path = std::path::PathBuf::from("/tmp/sameid12-today.jsonl");
        let mut s2 =
            make_session_with_tokens("~/projects/b", 2000, 1000, "claude-sonnet-4-20250514");
        s2.file_path = std::path::PathBuf::from("/tmp/sameid12-yesterday.jsonl");

        let groups = vec![
            make_daily_group(today, vec![s1]),
            make_daily_group(yesterday, vec![s2]),
        ];
        let server = CcsightServer::from_groups(groups);

        let json = call_session_detail(&server, "sameid12", Some(&today.to_string()));
        assert_eq!(json["session"]["project"], "~/projects/a");

        let json2 = call_session_detail(&server, "sameid12", Some(&yesterday.to_string()));
        assert_eq!(json2["session"]["project"], "~/projects/b");
    }

    #[test]
    fn test_extract_conversation_basic() {
        let messages = vec![
            ConversationMessage {
                role: "user".to_string(),
                blocks: vec![ConversationBlock::Text(
                    "Please fix the login bug".to_string(),
                )],
                timestamp: Some("10:00:00".to_string()),
                model: None,
                tokens: None,
                timestamp_utc: None,
                billed: Vec::new(),
            },
            ConversationMessage {
                role: "assistant".to_string(),
                blocks: vec![ConversationBlock::Text("I'll fix that.".to_string())],
                timestamp: Some("10:00:05".to_string()),
                model: Some("claude-sonnet-4".to_string()),
                tokens: Some((1000, 500)),
                timestamp_utc: None,
                billed: Vec::new(),
            },
            ConversationMessage {
                role: "user".to_string(),
                blocks: vec![ConversationBlock::Text("Now add tests".to_string())],
                timestamp: Some("10:05:00".to_string()),
                model: None,
                tokens: None,
                timestamp_utc: None,
                billed: Vec::new(),
            },
        ];
        let conv = extract_conversation(&messages);
        assert_eq!(conv.len(), 3);
        assert_eq!(conv[0]["role"], "user");
        assert!(conv[0]["text"].as_str().unwrap().contains("login bug"));
        assert_eq!(conv[1]["role"], "assistant");
        assert!(conv[1]["text"].as_str().unwrap().contains("fix that"));
        assert_eq!(conv[2]["role"], "user");
        assert!(conv[2]["text"].as_str().unwrap().contains("add tests"));
    }

    #[test]
    fn test_extract_conversation_includes_assistant() {
        let messages = vec![ConversationMessage {
            role: "assistant".to_string(),
            blocks: vec![ConversationBlock::Text("response text".to_string())],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        }];
        let conv = extract_conversation(&messages);
        assert_eq!(conv.len(), 1);
        assert_eq!(conv[0]["role"], "assistant");
    }

    #[test]
    fn test_extract_conversation_skips_tool_only_assistant() {
        let messages = vec![ConversationMessage {
            role: "assistant".to_string(),
            blocks: vec![ConversationBlock::ToolUse {
                id: String::new(),
                input: Vec::new(),
                name: "Read".to_string(),
                input_summary: "/tmp/x".to_string(),
            }],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        }];
        let conv = extract_conversation(&messages);
        assert!(
            conv.is_empty(),
            "tool-only assistant messages should be skipped"
        );
    }

    #[test]
    fn test_extract_conversation_truncates_long_text() {
        let long_text = "a".repeat(500);
        let messages = vec![ConversationMessage {
            role: "user".to_string(),
            blocks: vec![ConversationBlock::Text(long_text)],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        }];
        let conv = extract_conversation(&messages);
        let text = conv[0]["text"].as_str().unwrap();
        assert!(text.len() <= 304);
        assert!(text.ends_with("..."));
    }

    #[test]
    fn test_extract_conversation_skips_empty() {
        let messages = vec![ConversationMessage {
            role: "user".to_string(),
            blocks: vec![ConversationBlock::ToolUse {
                id: String::new(),
                input: Vec::new(),
                name: "Read".to_string(),
                input_summary: "/tmp/x".to_string(),
            }],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        }];
        let conv = extract_conversation(&messages);
        assert!(conv.is_empty());
    }

    #[test]
    fn test_extract_files_touched() {
        let messages = vec![ConversationMessage {
            role: "assistant".to_string(),
            blocks: vec![
                ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Read".to_string(),
                    input_summary: "/src/main.rs".to_string(),
                },
                ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Edit".to_string(),
                    input_summary: "/src/lib.rs".to_string(),
                },
                ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Read".to_string(),
                    input_summary: "/src/main.rs".to_string(),
                },
                ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Bash".to_string(),
                    input_summary: "cargo test".to_string(),
                },
            ],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        }];
        let (files, total) = extract_files_touched(&messages);
        // Touch count orders the list, so a capped list keeps the files the
        // session worked on most.
        assert_eq!(files, vec!["/src/main.rs", "/src/lib.rs"]);
        assert_eq!(total, 2);
    }

    #[test]
    fn files_touched_drops_scratch_paths_and_caps_but_counts_every_file() {
        let mut blocks: Vec<ConversationBlock> = (0..MAX_FILES_TOUCHED + 5)
            .map(|i| ConversationBlock::ToolUse {
                id: String::new(),
                input: Vec::new(),
                name: "Edit".to_string(),
                input_summary: format!("/src/f{i:03}.rs"),
            })
            .collect();
        blocks.push(ConversationBlock::ToolUse {
            id: String::new(),
            input: Vec::new(),
            name: "Write".to_string(),
            input_summary: "/tmp/scratch.txt".to_string(),
        });
        let messages = vec![ConversationMessage {
            role: "assistant".to_string(),
            blocks,
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        }];
        let (files, total) = extract_files_touched(&messages);
        assert_eq!(files.len(), MAX_FILES_TOUCHED);
        assert_eq!(
            total,
            MAX_FILES_TOUCHED + 5,
            "the cap must not hide the count"
        );
        assert!(files.iter().all(|f| !f.starts_with("/tmp/")));
    }

    #[test]
    fn test_extract_files_touched_empty() {
        let messages = vec![ConversationMessage {
            role: "assistant".to_string(),
            blocks: vec![ConversationBlock::Text("hello".to_string())],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        }];
        let (files, total) = extract_files_touched(&messages);
        assert!(files.is_empty());
        assert_eq!(total, 0);
    }

    #[test]
    fn test_stats_custom_date_range_single_day() {
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let groups = vec![
            make_daily_group(
                today,
                vec![make_session_with_tokens(
                    "~/projects/a",
                    1000,
                    500,
                    "claude-sonnet-4-20250514",
                )],
            ),
            make_daily_group(
                yesterday,
                vec![make_session_with_tokens(
                    "~/projects/b",
                    2000,
                    1000,
                    "claude-sonnet-4-20250514",
                )],
            ),
        ];
        let server = CcsightServer::from_groups(groups);
        let json = call_stats_range(
            &server,
            &yesterday.to_string(),
            Some(&yesterday.to_string()),
        );

        assert_eq!(json["period"], "custom");
        assert_eq!(json["total_sessions"], 1);
        assert_eq!(json["tokens"]["input"], 2000);
    }

    #[test]
    fn test_stats_custom_date_range_overrides_period() {
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let mut sa =
            make_session_with_tokens("~/projects/a", 1000, 500, "claude-sonnet-4-20250514");
        sa.file_path = std::path::PathBuf::from("/tmp/a.jsonl");
        let mut sb =
            make_session_with_tokens("~/projects/b", 2000, 1000, "claude-sonnet-4-20250514");
        sb.file_path = std::path::PathBuf::from("/tmp/b.jsonl");
        let groups = vec![
            make_daily_group(today, vec![sa]),
            make_daily_group(yesterday, vec![sb]),
        ];
        let server = CcsightServer::from_groups(groups);

        let params = StatsParams {
            period: Some(Period::Today),
            date_from: Some(yesterday.to_string()),
            date_to: None,
            group_by: None,
            compact: None,
        };
        let json = extract_json(&server.stats(Parameters(params)).unwrap());

        assert_eq!(json["period"], "custom");
        assert_eq!(
            json["total_sessions"], 2,
            "date_from should override period"
        );
    }

    #[test]
    fn test_stats_custom_date_from_only() {
        let today = Local::now().date_naive();
        let old = today - chrono::Duration::days(30);
        let groups = vec![
            make_daily_group(
                today,
                vec![make_session_with_tokens(
                    "~/projects/a",
                    1000,
                    500,
                    "claude-sonnet-4-20250514",
                )],
            ),
            make_daily_group(
                old,
                vec![make_session_with_tokens(
                    "~/projects/b",
                    2000,
                    1000,
                    "claude-sonnet-4-20250514",
                )],
            ),
        ];
        let server = CcsightServer::from_groups(groups);
        let json = call_stats_range(&server, &today.to_string(), None);

        assert_eq!(json["total_sessions"], 1, "only today should be included");
    }

    #[test]
    fn a_session_without_a_title_falls_back_to_its_first_prompt() {
        let with = |first: &str| {
            let mut s = make_session_with_tokens("~/p", 1, 1, "claude-opus-4-6");
            s.first_user_message = Some(first.to_string());
            fallback_title(&s)
        };
        assert_eq!(
            with("Add MCP server support").as_deref(),
            Some("Add MCP server support")
        );
        assert_eq!(with("[Image: pasted]"), None, "not a prompt worth titling");
        assert_eq!(
            with("Generate a git commit message for"),
            None,
            "auto prompt"
        );
        let long = with(&"x".repeat(300)).unwrap();
        assert!(long.len() <= 124 && long.ends_with("..."));
        // A cached plan prompt is one line; its heading still becomes the title.
        assert_eq!(
            with("Implement the following plan: # Split main.rs ## Context details").as_deref(),
            Some("Split main.rs")
        );
        // `C# ` in the plan's lead-in is not its heading.
        assert_eq!(
            with("Implement the following plan: port the C# service # Real Title ## Context")
                .as_deref(),
            Some("Real Title")
        );
        assert_eq!(
            with("<command-name>/x</command-name> args"),
            None,
            "a tag-wrapped injection is not a prompt"
        );
        let mut none = make_session_with_tokens("~/p", 1, 1, "claude-opus-4-6");
        none.first_user_message = None;
        assert_eq!(fallback_title(&none), None);
    }

    #[test]
    fn test_sessions_date_from_to() {
        let today = Local::now().date_naive();
        let d1 = today - chrono::Duration::days(3);
        let d2 = today - chrono::Duration::days(2);
        let d3 = today - chrono::Duration::days(1);
        let groups = vec![
            make_daily_group(
                d1,
                vec![make_session_with_tokens(
                    "~/projects/a",
                    1000,
                    500,
                    "claude-sonnet-4-20250514",
                )],
            ),
            make_daily_group(
                d2,
                vec![make_session_with_tokens(
                    "~/projects/b",
                    2000,
                    1000,
                    "claude-sonnet-4-20250514",
                )],
            ),
            make_daily_group(
                d3,
                vec![make_session_with_tokens(
                    "~/projects/c",
                    3000,
                    1500,
                    "claude-sonnet-4-20250514",
                )],
            ),
            make_daily_group(
                today,
                vec![make_session_with_tokens(
                    "~/projects/d",
                    4000,
                    2000,
                    "claude-sonnet-4-20250514",
                )],
            ),
        ];
        let server = CcsightServer::from_groups(groups);
        let params = SessionsParams {
            session_id: None,
            query: None,
            project: None,
            date: None,
            date_from: Some(d2.to_string()),
            date_to: Some(d3.to_string()),
            sort: None,
            limit: None,
            conversation_limit: None,
            conversation_offset: None,
            conversation_query: None,
            full_text: None,
            pinned: None,
        };
        let json = extract_json(&server.sessions(Parameters(params)).unwrap());
        assert_eq!(json["count"], 2);
    }

    #[test]
    fn test_sessions_sort_by_cost() {
        let today = Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![
                make_session_with_tokens("~/projects/cheap", 1000, 500, "claude-sonnet-4-20250514"),
                make_session_with_tokens(
                    "~/projects/expensive",
                    100_000,
                    50_000,
                    "claude-opus-4-5-20251101",
                ),
            ],
        )];
        let server = CcsightServer::from_groups(groups);
        let params = SessionsParams {
            session_id: None,
            query: None,
            project: None,
            date: None,
            date_from: None,
            date_to: None,
            sort: Some(SessionSort::Cost),
            limit: None,
            conversation_limit: None,
            conversation_offset: None,
            conversation_query: None,
            full_text: None,
            pinned: None,
        };
        let json = extract_json(&server.sessions(Parameters(params)).unwrap());
        let sessions = json["sessions"].as_array().unwrap();
        assert!(
            sessions[0]["cost_usd"].as_f64().unwrap() > sessions[1]["cost_usd"].as_f64().unwrap()
        );
    }

    #[test]
    fn test_sessions_sort_by_tokens() {
        let today = Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![
                make_session_with_tokens("~/projects/small", 1000, 500, "claude-sonnet-4-20250514"),
                make_session_with_tokens(
                    "~/projects/large",
                    100_000,
                    50_000,
                    "claude-sonnet-4-20250514",
                ),
            ],
        )];
        let server = CcsightServer::from_groups(groups);
        let params = SessionsParams {
            session_id: None,
            query: None,
            project: None,
            date: None,
            date_from: None,
            date_to: None,
            sort: Some(SessionSort::Tokens),
            limit: None,
            conversation_limit: None,
            conversation_offset: None,
            conversation_query: None,
            full_text: None,
            pinned: None,
        };
        let json = extract_json(&server.sessions(Parameters(params)).unwrap());
        let sessions = json["sessions"].as_array().unwrap();
        let t0 = sessions[0]["tokens"]["input"].as_u64().unwrap()
            + sessions[0]["tokens"]["output"].as_u64().unwrap();
        let t1 = sessions[1]["tokens"]["input"].as_u64().unwrap()
            + sessions[1]["tokens"]["output"].as_u64().unwrap();
        assert!(t0 > t1);
    }

    #[test]
    fn test_session_detail_conversation_truncated() {
        let today = Local::now().date_naive();
        let mut session = make_session("~/projects/app", Some("Many messages"), None);

        let tmp = TempFile::new("ccsight_truncation.jsonl");
        let entries: Vec<serde_json::Value> = (0..30)
            .map(|i| {
                serde_json::json!({
                    "type": "user",
                    "timestamp": format!("2026-03-20T10:{i:02}:00Z"),
                    "message": {"role": "user", "content": format!("request {i}")}
                })
            })
            .collect();
        tmp.write_jsonl(&entries);
        session.file_path = tmp.path().to_path_buf();

        let groups = vec![make_daily_group(today, vec![session])];
        let server = CcsightServer::from_groups(groups);

        let params = SessionsParams {
            session_id: Some("ccsight_t".to_string()),
            query: None,
            project: None,
            date: None,
            date_from: None,
            date_to: None,
            sort: None,
            limit: None,
            conversation_limit: Some(15),
            conversation_offset: None,
            conversation_query: None,
            full_text: None,
            pinned: None,
        };
        let json = extract_json(&server.sessions(Parameters(params)).unwrap());

        assert_eq!(json["conversation_total"], 30);
        let conv = json["conversation"].as_array().unwrap();
        assert!(conv.len() <= 16, "should be head + omission marker + tail");
        assert_eq!(conv[0]["text"].as_str().unwrap(), "request 0");
        assert!(
            conv.iter().any(|c| c["role"] == "..."),
            "should have omission marker"
        );
        let last = conv.last().unwrap();
        assert_eq!(last["text"].as_str().unwrap(), "request 29");
    }

    #[test]
    fn search_reports_the_match_count_separately_from_the_returned_page() {
        let today = Local::now().date_naive();
        // Distinct branches keep the fixture file paths distinct; search
        // dedupes by path, so same-path sessions would collapse into one.
        let sessions: Vec<_> = (0..7)
            .map(|i| {
                make_session(
                    "~/projects/app",
                    Some(&format!("widget note {i}")),
                    Some(&format!("b{i}")),
                )
            })
            .collect();
        let server = CcsightServer::from_groups(vec![make_daily_group(today, sessions)]);

        let json = extract_json(
            &server
                .search(Parameters(SearchParams {
                    query: "widget".to_string(),
                    project: None,
                    date_from: None,
                    date_to: None,
                    limit: Some(2),
                }))
                .unwrap(),
        );

        // A caller cannot tell a narrow page from an exhausted search unless
        // the two counts are reported apart.
        assert_eq!(json["total_results"], 2);
        assert_eq!(json["matched_total"], 7);
        // A server over fixed groups must not touch the on-disk index: a
        // refresh from here would rewrite the developer's own index to
        // these seven fixture sessions.
        assert_eq!(json["content_index"], "unavailable: metadata-only results");
    }

    fn detail_params(id: &str, query: Option<&str>, full_text: bool) -> SessionsParams {
        SessionsParams {
            session_id: Some(id.to_string()),
            query: None,
            project: None,
            date: None,
            date_from: None,
            date_to: None,
            sort: None,
            limit: None,
            conversation_limit: None,
            conversation_offset: None,
            conversation_query: query.map(str::to_string),
            full_text: Some(full_text),
            pinned: None,
        }
    }

    /// A server over one session whose single long message hides `NEEDLE`
    /// far past any preview cut.
    fn needle_server(tmp: &TempFile) -> (CcsightServer, usize) {
        let long = format!("{}NEEDLE{}", "x".repeat(5000), "y".repeat(5000));
        tmp.write_jsonl(&[serde_json::json!({
            "type": "user",
            "timestamp": "2026-03-20T12:00:00Z",
            "message": {"role": "user", "content": long}
        })]);
        let mut session = make_session("~/projects/app", Some("Long"), None);
        session.file_path = tmp.path().to_path_buf();
        let today = Local::now().date_naive();
        let server = CcsightServer::from_groups(vec![make_daily_group(today, vec![session])]);
        (server, long.chars().count())
    }

    #[test]
    fn conversation_query_finds_a_term_past_the_preview_and_returns_it() {
        let tmp = TempFile::new("ccsight_needle.jsonl");
        let (server, full_len) = needle_server(&tmp);
        let json = extract_json(
            &server
                .sessions(Parameters(detail_params(
                    "ccsight_n",
                    Some("needle"),
                    false,
                )))
                .unwrap(),
        );
        let conv = json["conversation"].as_array().unwrap();
        let hit = conv.iter().find(|c| c["match"] == true).expect("no match");
        let text = hit["text"].as_str().unwrap();
        // The window is what the caller reads, so it must hold the term.
        assert!(text.contains("NEEDLE"), "window missed the term");
        assert!(text.chars().count() < full_len);
        assert_eq!(hit["text_truncated"], true);
    }

    /// A server over one session of `n` messages, each naming its number;
    /// every third says `apple`.
    fn paged_server(tmp: &TempFile, n: usize) -> CcsightServer {
        let rows: Vec<_> = (0..n)
            .map(|i| {
                let word = if i % 3 == 0 { "apple" } else { "pear" };
                let role = if i % 2 == 0 { "user" } else { "assistant" };
                serde_json::json!({"type": role, "timestamp": "2026-03-20T12:00:00Z",
                    "message": {"role": role, "content": format!("message {i} {word}")}})
            })
            .collect();
        tmp.write_jsonl(&rows);
        let mut session = make_session("~/projects/app", Some("Paged"), None);
        session.file_path = tmp.path().to_path_buf();
        let today = Local::now().date_naive();
        CcsightServer::from_groups(vec![make_daily_group(today, vec![session])])
    }

    fn detail(server: &CcsightServer, params: SessionsParams) -> serde_json::Value {
        extract_json(&server.sessions(Parameters(params)).unwrap())
    }

    // Offset 0 is a page like any other, not the head-and-tail overview.
    #[test]
    fn conversation_offset_zero_returns_the_first_page() {
        let tmp = TempFile::new("paged_zero");
        let server = paged_server(&tmp, 60);
        let mut params = detail_params("paged_zero", None, false);
        params.conversation_offset = Some(0);
        params.conversation_limit = Some(5);
        let conv = detail(&server, params)["conversation"].clone();
        let texts: Vec<&str> = conv
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect();
        assert_eq!(texts.len(), 5);
        assert!(texts[4].contains("message 4"), "{texts:?}");
        // A huge page past the start neither overflows nor runs out of range.
        let mut params = detail_params("paged_zero", None, false);
        params.conversation_offset = Some(58);
        params.conversation_limit = Some(usize::MAX);
        assert_eq!(
            detail(&server, params)["conversation"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    // Matches cut off at the limit say how many there are and where to resume;
    // following the offsets reaches every one, once.
    #[test]
    fn a_cut_off_conversation_query_can_be_resumed_to_the_end() {
        let tmp = TempFile::new("paged_query");
        let server = paged_server(&tmp, 90);
        let mut found = Vec::new();
        let mut offset = None;
        for _ in 0..30 {
            let mut params = detail_params("paged_query", Some("apple"), false);
            params.conversation_limit = Some(10);
            params.conversation_offset = offset;
            let json = detail(&server, params);
            assert_eq!(json["conversation_matches"], 30);
            let conv = json["conversation"].as_array().unwrap();
            found.extend(
                conv.iter()
                    .filter(|c| c["match"] == true)
                    .map(|c| c["offset"].as_u64().unwrap()),
            );
            offset = json["conversation_next_offset"]
                .as_u64()
                .map(|o| o as usize);
            if offset.is_none() {
                break;
            }
        }
        assert_eq!(found, (0..90).step_by(3).collect::<Vec<u64>>());
    }

    // A subagent still running after its session's last day spends on a day no
    // row shows; the session's own row then carries the whole total.
    #[test]
    fn spend_on_a_day_without_a_row_shows_in_the_session_total() {
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let mut parent = make_session_with_tokens("p", 1_000_000, 0, "claude-opus-5");
        parent.file_path = PathBuf::from("/x/parent.jsonl");
        let mut sub = make_session_with_tokens("p", 1_000_000, 0, "claude-opus-5");
        sub.file_path = PathBuf::from("/x/agent-1.jsonl");
        sub.is_subagent = true;
        sub.parent_path = Some(parent.file_path.clone());
        let list = |groups| {
            let mut params = detail_params("", None, false);
            params.full_text = None;
            detail(&CcsightServer::from_groups(groups), params)["sessions"].clone()
        };
        let late = list(vec![
            make_daily_group(today, vec![sub.clone()]),
            make_daily_group(yesterday, vec![parent.clone()]),
        ]);
        assert_eq!(late.as_array().unwrap().len(), 1, "an empty id lists");
        assert_eq!(late[0]["cost_usd"], 5.0);
        assert_eq!(late[0]["session_total"]["cost_usd"], 10.0);
        let same_day = list(vec![make_daily_group(today, vec![parent, sub])]);
        assert!(same_day[0].get("session_total").is_none());
    }

    #[test]
    fn a_row_with_an_unpriced_model_says_its_cost_is_a_floor() {
        let today = Local::now().date_naive();
        let row = |model: &str| {
            let s = make_session_with_tokens("widget", 1_000, 0, model);
            let server = CcsightServer::from_groups(vec![make_daily_group(today, vec![s])]);
            let mut params = detail_params("", None, false);
            params.session_id = None;
            let listed = detail(&server, params)["sessions"][0].clone();
            let search = SearchParams {
                query: "widget".to_string(),
                project: None,
                date_from: None,
                date_to: None,
                limit: Some(usize::MAX),
            };
            let found = extract_json(&server.search(Parameters(search)).unwrap());
            [listed, found["results"][0].clone()].map(|r| r["cost_is_lower_bound"] == true)
        };
        assert_eq!(row("claude-not-released-9"), [true, true]);
        assert_eq!(row("claude-opus-5"), [false, false]);
    }

    // Equal counts come back in one order, whatever order the maps gave them.
    #[test]
    fn tied_stats_lists_are_ordered_by_name() {
        let today = Local::now().date_naive();
        let mut s = make_session("p", None, None);
        s.day_tool_usage.clear();
        s.day_language_usage.clear();
        for name in ["Zed", "Bash", "Read", "Glob", "Edit"] {
            s.day_tool_usage.insert(name.to_string(), 3);
            s.day_language_usage.insert(name.to_string(), 3);
        }
        let server = CcsightServer::from_groups(vec![make_daily_group(today, vec![s])]);
        let params = StatsParams {
            period: None,
            date_from: None,
            date_to: None,
            group_by: None,
            compact: Some(false),
        };
        let json = extract_json(&server.stats(Parameters(params)).unwrap());
        for (list, key) in [("top_tools", "tool"), ("languages", "language")] {
            let names: Vec<&str> = json[list]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|t| t[key].as_str())
                .collect();
            assert_eq!(names, ["Bash", "Edit", "Glob", "Read", "Zed"], "{list}");
        }
    }

    // A client asks before a tool that writes; the readers say they do not.
    #[test]
    fn only_set_title_is_declared_to_write() {
        let tools = CcsightServer::tool_router().list_all();
        let writers: Vec<_> = tools
            .iter()
            .filter(|t| t.annotations.as_ref().and_then(|a| a.read_only_hint) != Some(true))
            .map(|t| t.name.as_ref())
            .collect();
        assert_eq!(writers, ["set_title"]);
    }

    #[test]
    fn full_text_returns_the_whole_message() {
        let tmp = TempFile::new("ccsight_fulltext.jsonl");
        let (server, full_len) = needle_server(&tmp);
        let json = extract_json(
            &server
                .sessions(Parameters(detail_params("ccsight_f", Some("needle"), true)))
                .unwrap(),
        );
        let hit = &json["conversation"].as_array().unwrap()[0];
        assert_eq!(hit["text"].as_str().unwrap().chars().count(), full_len);
        assert!(hit.get("text_truncated").is_none());
    }

    #[test]
    fn conversation_times_carry_the_date() {
        let tmp = TempFile::new("ccsight_dated.jsonl");
        let (server, _) = needle_server(&tmp);
        let json = extract_json(
            &server
                .sessions(Parameters(detail_params("ccsight_d", None, false)))
                .unwrap(),
        );
        let time = json["conversation"][0]["time"].as_str().unwrap();
        let expected = chrono::DateTime::parse_from_rfc3339("2026-03-20T12:00:00Z")
            .unwrap()
            .with_timezone(&Local)
            .date_naive()
            .to_string();
        assert!(time.starts_with(&expected), "undated time {time:?}");
    }

    #[test]
    fn index_hit_positions_list_every_day_newest_first_without_subagents() {
        let newer = Local::now().date_naive();
        let older = newer - chrono::Duration::days(1);
        let with_path = |p: &str, sub: bool| {
            let mut s = make_session("proj", None, None);
            s.file_path = PathBuf::from(p);
            s.is_subagent = sub;
            s
        };
        let groups = vec![
            make_daily_group(
                newer,
                vec![with_path("/s/sub", true), with_path("/s/multi", false)],
            ),
            make_daily_group(
                older,
                vec![with_path("/s/old", false), with_path("/s/multi", false)],
            ),
        ];
        let pos = positions_by_path(&groups);
        // Subagents are not counted, so the user session is index 0 on the
        // newer day; newest day first, so a range filter can pick the newest
        // day it covers.
        assert_eq!(pos[std::path::Path::new("/s/multi")], vec![(0, 0), (1, 1)]);
        assert_eq!(pos[std::path::Path::new("/s/old")], vec![(1, 0)]);
        assert!(!pos.contains_key(std::path::Path::new("/s/sub")));
    }

    #[test]
    fn an_index_hit_lands_on_the_newest_day_inside_the_range() {
        let days = [(0, 2), (3, 1), (7, 0)];
        assert_eq!(
            crate::search::newest_in_range(&days, |_| true),
            Some((0, 2))
        );
        // Day 0 is past `date_to`; the session was still active in range.
        assert_eq!(
            crate::search::newest_in_range(&days, |d| d >= 3),
            Some((3, 1))
        );
        assert_eq!(crate::search::newest_in_range(&days, |d| d > 7), None);
    }

    #[test]
    fn a_catch_up_waits_out_the_cool_down_after_the_last_one() {
        let done = 1_000_000;
        assert!(!cooled_down(done, done + CATCH_UP_COOL_DOWN_SECS - 1));
        assert!(cooled_down(done, done + CATCH_UP_COOL_DOWN_SECS));
        assert!(
            cooled_down(0, done),
            "a server that never refreshed may start"
        );
    }

    #[test]
    fn sessions_query_still_matches_the_first_prompt_of_a_titled_session() {
        let mut s = make_session("~/projects/app", Some("fix the flaky widget test"), None);
        s.ai_title = Some("Test stabilisation".to_string());
        let server =
            CcsightServer::from_groups(vec![make_daily_group(Local::now().date_naive(), vec![s])]);
        let json = call_sessions(&server, Some("widget"), None, None, None);
        assert_eq!(json["count"], 1, "the prompt's words must stay searchable");
        assert_eq!(json["sessions"][0]["summary"], "Test stabilisation");
    }

    #[test]
    fn a_multi_day_session_row_carries_the_whole_session_total() {
        let newer = Local::now().date_naive();
        let older = newer - chrono::Duration::days(3);
        let mk = |input| {
            let mut s = make_session_with_tokens("proj", input, 0, "claude-opus-5");
            s.file_path = PathBuf::from("/tmp/test/multi.jsonl");
            s
        };
        let groups = vec![
            make_daily_group(newer, vec![mk(1_000_000)]),
            make_daily_group(older, vec![mk(3_000_000)]),
        ];
        let totals = crate::aggregator::cumulative_by_path(&groups);
        let newest = &groups[0].sessions[0];
        let row = build_session_json(
            newer,
            newest,
            CostCalculator::global(),
            totals.get(newest.file_path.as_path()),
            Default::default(),
        );
        // The row's own figure is the one day; the total spans both.
        assert_eq!(row["cost_usd"], 5.0);
        assert_eq!(row["session_total"]["cost_usd"], 20.0);
        assert_eq!(row["session_total"]["active_days"], 2);
        assert_eq!(row["session_total"]["tokens"]["input"], 4_000_000);
        assert_eq!(row["session_total"]["tokens"]["total"], 4_000_000);
        let t = &row["tokens"];
        let parts: u64 = ["input", "output", "cache_creation", "cache_read"]
            .iter()
            .map(|k| t[k].as_u64().unwrap())
            .sum();
        assert_eq!(t["total"].as_u64().unwrap(), parts);

        let single = vec![make_daily_group(newer, vec![mk(1_000_000)])];
        let totals = crate::aggregator::cumulative_by_path(&single);
        let s = &single[0].sessions[0];
        let row = build_session_json(
            newer,
            s,
            CostCalculator::global(),
            totals.get(s.file_path.as_path()),
            Default::default(),
        );
        assert!(
            row.get("session_total").is_none(),
            "a one-day session repeats its own row"
        );
    }

    #[test]
    fn session_detail_bounds_the_conversation_without_an_explicit_limit() {
        let today = Local::now().date_naive();
        let mut session = make_session("~/projects/app", Some("Many messages"), None);

        let tmp = TempFile::new("ccsight_default_window.jsonl");
        let entries: Vec<serde_json::Value> = (0..DEFAULT_CONVERSATION_ENTRIES * 3)
            .map(|i| {
                serde_json::json!({
                    "type": "user",
                    "timestamp": format!("2026-03-20T{:02}:{:02}:00Z", 10 + i / 60, i % 60),
                    "message": {"role": "user", "content": format!("request {i}")}
                })
            })
            .collect();
        tmp.write_jsonl(&entries);
        session.file_path = tmp.path().to_path_buf();

        let groups = vec![make_daily_group(today, vec![session])];
        let server = CcsightServer::from_groups(groups);

        let params = SessionsParams {
            session_id: Some("ccsight_d".to_string()),
            query: None,
            project: None,
            date: None,
            date_from: None,
            date_to: None,
            sort: None,
            limit: None,
            conversation_limit: None,
            conversation_offset: None,
            conversation_query: None,
            full_text: None,
            pinned: None,
        };
        let json = extract_json(&server.sessions(Parameters(params)).unwrap());

        // A caller that names no limit still must not be handed the whole
        // transcript: the default window is what keeps one call affordable.
        assert_eq!(json["conversation_total"], DEFAULT_CONVERSATION_ENTRIES * 3);
        let conv = json["conversation"].as_array().unwrap();
        assert!(
            conv.len() <= DEFAULT_CONVERSATION_ENTRIES + 1,
            "default must bound the window, got {}",
            conv.len()
        );
        assert_eq!(conv[0]["text"].as_str().unwrap(), "request 0");
        assert!(
            conv.iter().any(|c| c["role"] == "..."),
            "should have omission marker"
        );
        let last = conv.last().unwrap();
        let total = DEFAULT_CONVERSATION_ENTRIES * 3;
        assert_eq!(
            last["text"].as_str().unwrap(),
            format!("request {}", total - 1)
        );
    }

    #[test]
    fn test_query_searches_the_first_prompt_of_an_untitled_session() {
        let today = Local::now().date_naive();
        let mut session = make_session("~/projects/app", None, None);
        session.summary = None;
        session.first_user_message = Some("Fix the pagination bug in user list".to_string());

        let groups = vec![make_daily_group(today, vec![session])];
        let server = CcsightServer::from_groups(groups);
        let json = call_sessions(&server, Some("pagination"), None, None, None);

        assert_eq!(json["count"], 1, "query should match the first prompt");
        assert_eq!(
            json["sessions"][0]["summary"], "Fix the pagination bug in user list",
            "the first prompt stands in for the missing title"
        );
    }

    #[test]
    fn test_clean_summary_extracts_plan_title() {
        let text = "Implement the following plan:\n\n# Fix user authentication flow\n\n## Context\nsome details";
        assert_eq!(clean_summary(text), "Fix user authentication flow");
    }

    #[test]
    fn test_clean_summary_plain_text() {
        assert_eq!(clean_summary("Fix the login bug"), "Fix the login bug");
    }

    #[test]
    fn test_clean_summary_truncates() {
        let long = "x".repeat(200);
        let result = clean_summary(&long);
        assert!(result.len() <= 124);
        assert!(result.ends_with("..."));
    }

    #[test]
    fn test_stats_group_by_day() {
        let today = Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let groups = vec![
            make_daily_group(
                today,
                vec![
                    make_session_with_tokens("~/projects/a", 1000, 500, "claude-sonnet-4-20250514"),
                    make_session_with_tokens(
                        "~/projects/b",
                        2000,
                        1000,
                        "claude-sonnet-4-20250514",
                    ),
                ],
            ),
            make_daily_group(
                yesterday,
                vec![make_session_with_tokens(
                    "~/projects/c",
                    3000,
                    1500,
                    "claude-sonnet-4-20250514",
                )],
            ),
        ];
        let server = CcsightServer::from_groups(groups);
        let params = StatsParams {
            period: None,
            date_from: None,
            date_to: None,
            group_by: Some(GroupBy::Day),
            compact: None,
        };
        let json = extract_json(&server.stats(Parameters(params)).unwrap());

        let daily = json["daily"].as_array().unwrap();
        assert_eq!(daily.len(), 2);
        assert_eq!(daily[0]["date"].as_str().unwrap(), yesterday.to_string());
        assert_eq!(daily[1]["date"].as_str().unwrap(), today.to_string());
        assert_eq!(daily[1]["sessions"], 2);
        assert!(daily[1]["cost_usd"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn test_stats_daily_and_projects_cost_include_subagents_and_reconcile() {
        // daily[].cost_usd and projects[].cost_usd must include subagent spend
        // so they sum to total_cost_usd (which always does) — matching --daily
        // and the TUI project_stats. Regression: the subagent skip used to sit
        // above these accumulators, undercounting both.
        let today = Local::now().date_naive();
        let mut sub =
            make_session_with_tokens("~/projects/a", 5000, 2000, "claude-sonnet-4-20250514");
        sub.is_subagent = true;
        let groups = vec![make_daily_group(
            today,
            vec![
                make_session_with_tokens("~/projects/a", 1000, 500, "claude-sonnet-4-20250514"),
                sub,
            ],
        )];
        let server = CcsightServer::from_groups(groups);
        let json = extract_json(
            &server
                .stats(Parameters(StatsParams {
                    period: None,
                    date_from: None,
                    date_to: None,
                    group_by: Some(GroupBy::Day),
                    compact: Some(false),
                }))
                .unwrap(),
        );
        let total = json["total_cost_usd"].as_f64().unwrap();
        let sum_daily: f64 = json["daily"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["cost_usd"].as_f64().unwrap())
            .sum();
        let sum_proj: f64 = json["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["cost_usd"].as_f64().unwrap())
            .sum();
        assert!(total > 0.0);
        assert!(
            (total - sum_daily).abs() < 0.01,
            "daily cost must reconcile with total (subagent-inclusive): total={total} sum_daily={sum_daily}"
        );
        assert!(
            (total - sum_proj).abs() < 0.01,
            "projects cost must reconcile with total (subagent-inclusive): total={total} sum_proj={sum_proj}"
        );
    }

    #[test]
    fn test_stats_without_group_by_has_no_daily() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_stats(&server, None);
        assert!(json.get("daily").is_none());
    }

    #[test]
    fn test_sessions_query_matches_metadata_only() {
        let today = Local::now().date_naive();
        let session = make_session(
            "~/projects/app",
            Some("Setup database connection pool"),
            None,
        );
        let groups = vec![make_daily_group(today, vec![session])];
        let server = CcsightServer::from_groups(groups);

        let json = call_sessions(&server, Some("connection pool"), None, None, None);
        assert_eq!(json["count"], 1, "should find session by summary metadata");

        let json2 = call_sessions(&server, Some("nonexistent_xyz"), None, None, None);
        assert_eq!(
            json2["count"], 0,
            "should not match content that is only in conversation"
        );
    }

    // A filter the server cannot read must fail loudly: answering with the
    // unfiltered totals under the caller's label reads as a filtered answer.
    #[test]
    fn an_unreadable_date_or_period_is_an_error_not_an_unfiltered_answer() {
        let server = CcsightServer::from_groups(make_test_groups());
        let stats = |v: serde_json::Value| {
            let params = serde_json::from_value::<StatsParams>(v).map_err(|e| e.to_string())?;
            let out = server.stats(Parameters(params));
            out.map_err(|e| e.message.to_string())
        };
        assert!(stats(serde_json::json!({"date_from": "2026/11/01"})).is_err());
        assert!(stats(serde_json::json!({"date_from": "2026-11-01", "date_to": "11/02"})).is_err()); // lint-ok: date-literal
        assert!(stats(serde_json::json!({"date_to": "nope"})).is_err());
        assert!(stats(serde_json::json!({"period": "yesterday"})).is_err());
        assert!(stats(serde_json::json!({"period": "week"})).is_ok());
        assert!(stats(serde_json::json!({"group_by": "project"})).is_err());
        assert!(stats(serde_json::json!({"date_form": "2026-11-01"})).is_err()); // lint-ok: date-literal
        let reversed = serde_json::json!({"date_from": "2026-11-02", "date_to": "2026-11-01"}); // lint-ok: date-literal
        assert!(stats(reversed).unwrap_err().contains("is after date_to"));
        assert!(serde_json::from_str::<SessionsParams>(r#"{"sort":"price"}"#).is_err());
        assert!(serde_json::from_str::<LiveSessionsParams>(r#"{"status":"live"}"#).is_err());
        assert!(serde_json::from_str::<LiveSessionsParams>(r#"{"status":"waiting"}"#).is_ok());

        let search = |v: serde_json::Value| {
            server.search(Parameters(
                serde_json::from_value::<SearchParams>(v).unwrap(),
            ))
        };
        assert!(search(serde_json::json!({"query": "x", "date_from": "yesterday"})).is_err());
        assert!(search(serde_json::json!({"query": "x", "date_to": "2026-13-01"})).is_err()); // lint-ok: date-literal

        let sessions = |v: serde_json::Value| {
            server.sessions(Parameters(
                serde_json::from_value::<SessionsParams>(v).unwrap(),
            ))
        };
        assert!(sessions(serde_json::json!({"date": "today"})).is_err());
        assert!(sessions(serde_json::json!({"date_from": "2026-1-1x"})).is_err());
        assert!(sessions(serde_json::json!({"session_id": "x", "date": "bad"})).is_err());
        assert!(sessions(serde_json::json!({"date": "2026-01-01"})).is_ok()); // lint-ok: date-literal
    }

    // `date_to` alone bounds the range from above instead of being dropped.
    #[test]
    fn stats_date_to_alone_caps_the_range() {
        let server = CcsightServer::from_groups(make_test_groups());
        let before_all = (Local::now().date_naive() - chrono::Duration::days(400)).to_string();
        let params = serde_json::json!({"date_to": before_all, "compact": false});
        let json = extract_json(
            &server
                .stats(Parameters(serde_json::from_value(params).unwrap()))
                .unwrap(),
        );
        assert_eq!(
            json["total_cost_usd"].as_f64().unwrap_or(-1.0),
            0.0,
            "{json}"
        );
    }

    // One decimal, as the TUI prints it: 2 reads over 3 input-side tokens.
    #[test]
    fn the_hit_rate_is_a_percentage_to_one_decimal() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let mut session = make_session_with_tokens("p", 1, 1, "claude-opus-4-6");
        if let Some(t) = session.day_tokens_by_model.get_mut("claude-opus-4-6") {
            t.cache_read_tokens = 2;
        }
        let today = Local::now().date_naive();
        let server = CcsightServer::from_groups(vec![make_daily_group(today, vec![session])]);
        assert_eq!(call_stats(&server, None)["cache_hit_rate_pct"], 66.7);
    }

    // With no input there is no hit rate: `null`, never a 0% the caller
    // would read as "nothing was served from cache".
    #[test]
    fn a_hit_rate_over_no_input_is_null() {
        let server = CcsightServer::from_groups(Vec::new());
        assert!(call_stats(&server, None)["cache_hit_rate_pct"].is_null());
    }

    // Rows are session-days, so `count` is not the session count `stats`
    // reports: `unique_sessions` is, over every matching row.
    #[test]
    fn sessions_reports_distinct_sessions_beside_its_rows() {
        let server = CcsightServer::from_groups(make_test_groups());
        let json = call_sessions(&server, None, None, None, Some(1));
        assert_eq!(json["count"], 1);
        let distinct = json["unique_sessions"].as_u64().expect("unique_sessions");
        assert!(distinct >= 1, "{json}");
        assert_eq!(
            json["unique_sessions"],
            call_stats(&server, None)["total_sessions"]
        );

        // Two files whose shown ids share their first eight characters.
        let today = Local::now().date_naive();
        let session = |path: &str| {
            let mut s = make_session_with_tokens("~/proj", 10, 10, "claude-sonnet-4-20250514");
            s.file_path = std::path::PathBuf::from(path);
            s
        };
        let server = CcsightServer::from_groups(vec![make_daily_group(
            today,
            vec![
                session("/tmp/same-pre-one.jsonl"),
                session("/tmp/same-pre-two.jsonl"),
            ],
        )]);
        let json = call_sessions(&server, None, None, None, None);
        assert_eq!(json["unique_sessions"], 2, "{json}");
        assert_eq!(
            json["unique_sessions"],
            call_stats(&server, None)["total_sessions"]
        );
    }
}
