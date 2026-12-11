//! What the Dashboard and its popups list, counted the same way by the
//! draw and by the keys, wheel and clicks that move through it.

use std::collections::HashMap;

use chrono::NaiveDate;
use ratatui::layout::Rect;

use crate::aggregator::{CostCalculator, ToolCategory, classify_tool};
use crate::{AppState, DashPanel};

/// Rows a panel's list holds: the bound its keys, wheel and detail popup
/// all scroll within.
pub(crate) fn panel_item_count(state: &AppState, panel: DashPanel, today: NaiveDate) -> usize {
    match panel {
        DashPanel::Projects => state.stats.project_stats.len(),
        DashPanel::Models => state.aggregated_model_tokens.len(),
        DashPanel::Ecosystem => tool_usage_line_count(state),
        DashPanel::Languages => language_rows(state).len(),
        DashPanel::Activity if state.activity_view_weekly => weekly_activity(state).len(),
        // Day rows plus month dividers, so the oldest day stays reachable.
        DashPanel::Costs | DashPanel::Activity => active_days_body_line_count(state, today),
        DashPanel::Hourly => 24,
    }
}

/// One line of the focused panel's scroll, kept within its rows so keys and
/// wheel stop at the same last row.
pub(crate) fn step_dashboard_scroll(state: &mut AppState, up: bool) {
    let max_items = dashboard_max_items(state);
    let scroll = &mut state.dashboard_scroll[state.dashboard_panel];
    if up {
        *scroll = scroll.saturating_sub(1);
    } else if *scroll + 1 < max_items {
        *scroll += 1;
    }
}

/// The Models rows in display order: the panel and its popup list from this
/// one, so a cursor index means the same model in both.
pub(crate) fn model_rows(
    state: &AppState,
) -> Vec<(String, u64, (crate::aggregator::TokenStats, f64))> {
    let cost_of = |name: &str| {
        state
            .model_costs
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0.0, |(_, c)| *c)
    };
    let mut models: Vec<_> = state
        .aggregated_model_tokens
        .iter()
        .map(|(name, ts)| (name.clone(), ts.work_tokens(), (ts.clone(), cost_of(name))))
        .collect();
    state.sort_models(&mut models);
    models
}

/// `tool_usage` split by category, each ranked by count then name.
pub(crate) struct ToolSections<'a> {
    pub builtin: Vec<(&'a String, &'a usize)>,
    pub skill: Vec<(&'a String, &'a usize)>,
    pub agent: Vec<(&'a String, &'a usize)>,
    pub mcp: Vec<(&'a String, &'a usize)>,
    pub command: Vec<(&'a String, &'a usize)>,
}

impl<'a> ToolSections<'a> {
    pub(crate) fn sections_mut(&mut self) -> [&mut Vec<(&'a String, &'a usize)>; 5] {
        [
            &mut self.builtin,
            &mut self.skill,
            &mut self.agent,
            &mut self.mcp,
            &mut self.command,
        ]
    }
}

pub(crate) fn tool_sections(usage: &HashMap<String, usize>) -> ToolSections<'_> {
    let mut out = ToolSections {
        builtin: Vec::new(),
        skill: Vec::new(),
        agent: Vec::new(),
        mcp: Vec::new(),
        command: Vec::new(),
    };
    for t in usage {
        match classify_tool(t.0) {
            ToolCategory::BuiltIn => out.builtin.push(t),
            ToolCategory::Skill { .. } => out.skill.push(t),
            ToolCategory::Agent { .. } => out.agent.push(t),
            ToolCategory::Mcp { .. } => out.mcp.push(t),
            ToolCategory::Command { .. } => out.command.push(t),
        }
    }
    for v in out.sections_mut() {
        v.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    }
    out
}

/// Computes total line count of the Tools detail popup body (excluding headers).
/// Used for scroll bounds to match actual rendered lines in `draw_dashboard_detail_popup`'s Ecosystem panel.
pub(crate) fn tool_usage_line_count(state: &AppState) -> usize {
    use crate::aggregator::{ToolCategory, classify_tool};
    use std::collections::HashSet;
    let tools: Vec<(&String, &usize)> = state.stats.tool_usage.iter().collect();
    // Index order matches the tab order: 0=Tools, 1=Skills, 2=Commands, 3=Subagents.
    // Each tab counts the rendered ROW count (not raw tool key count) so the
    // scroll bar stops at the actual end of content. Configured-but-unused
    // entries from `configured_resources` add zero-call rows.
    let mut has_builtin = false;
    let mut builtin_calls = 0usize;
    let mut mcp_calls = 0usize;
    let mut mcp_servers: HashSet<String> = HashSet::new();
    let mut skill_keys: HashSet<String> = HashSet::new();
    let mut command_keys: HashSet<String> = HashSet::new();
    let mut agent_keys: HashSet<String> = HashSet::new();
    for t in &tools {
        match classify_tool(t.0) {
            ToolCategory::BuiltIn => {
                has_builtin = true;
                builtin_calls += t.1;
            }
            ToolCategory::Mcp { server } => {
                mcp_servers.insert(server);
                mcp_calls += t.1;
            }
            ToolCategory::Skill { .. } => {
                skill_keys.insert((*t.0).clone());
            }
            ToolCategory::Agent { .. } => {
                agent_keys.insert((*t.0).clone());
            }
            ToolCategory::Command { .. } => {
                command_keys.insert((*t.0).clone());
            }
        }
    }
    for status in &state.mcp_status {
        if status.configured {
            mcp_servers.insert(status.name.clone());
        }
    }
    for n in &state.configured_resources.skills {
        skill_keys.insert(format!("skill:{n}"));
    }
    for n in &state.configured_resources.commands {
        command_keys.insert(format!("command:{n}"));
    }
    for n in &state.configured_resources.agents {
        agent_keys.insert(format!("agent:{n}"));
    }
    let counts = [
        usize::from(has_builtin) + mcp_servers.len(),
        skill_keys.len(),
        command_keys.len(),
        agent_keys.len(),
    ];
    let mut active = state.tools_detail_section.min(counts.len() - 1);
    if counts[active] == 0 {
        active = counts.iter().position(|&c| c > 0).unwrap_or(0);
    }
    if counts[active] == 0 {
        return 0;
    }
    let row_h = eco_popup_row_lines(state);
    // Tools tab body has up to two extra header rows beyond the group rows:
    // the stale legend (when any MCP server is underutilized) and any
    // expanded server's tool sub-rows. Without counting these, j-scroll and
    // the scrollbar's `N/M` indicator stop short of the real end.
    let extra = if active == 0 {
        let stale_at = state.stale_reference();
        let any_stale = state
            .mcp_status
            .iter()
            .any(|s| s.is_underutilized(stale_at, 30));
        // Each expanded server contributes (tool_count) sub-rows. Built-in
        // counts as a server-like group with `mcp_tool_count("Built-in")`
        // tools (i.e. all built-in keys) when expanded.
        let expanded_rows: usize = state
            .mcp_expanded_servers
            .iter()
            .map(|name| mcp_tool_count(state, name))
            .sum();
        // The Built-in vs MCP ratio line renders only when both subgroups
        // have nonzero calls. Counted here so the scrollbar reaches every
        // body line.
        let has_ratio = tools_ratio_shown(state);
        // The "── MCP servers ──" divider renders once, at the Built-in → first
        // MCP-server transition. Without it the scrollbar total is one short and
        // the last server row clips below the fold at max scroll.
        let has_mcp_divider = has_builtin && !mcp_servers.is_empty();
        usize::from(any_stale)
            + usize::from(has_ratio)
            + usize::from(has_mcp_divider)
            + expanded_rows * row_h
    } else {
        0
    };
    // Tools tab pins 1 header line ("groups · calls") in the body slice, so
    // its scrollable item count is `1 + groups + extra`. The other tabs pin
    // their `N uniq · M calls` line as a fixed header (not part of the body
    // slice) — return just the row count so pagination matches what the
    // user actually scrolls through.
    if active == 0 {
        1 + counts[active] * row_h + extra
    } else {
        counts[active] * row_h
    }
}

/// The Languages rows, ranked: known languages, then each unknown extension
/// in place of a catch-all "Other" (rule: architecture.categorization). One
/// builder for the panel and the popup, so both share rows, rank and the
/// total a share is taken of. `bool` = an unknown extension.
pub(crate) fn language_rows(state: &AppState) -> Vec<(String, usize, bool)> {
    let mut entries: Vec<(String, usize, bool)> = state
        .stats
        .language_usage
        .iter()
        .filter(|(name, _)| !name.is_empty() && name.as_str() != "Other")
        .map(|(name, count)| (name.clone(), *count, false))
        .collect();
    // An unknown extension reads as itself, dot first, in the panel and its
    // detail alike, so it can't pass for a language name.
    for (ext, count) in &state.stats.extension_usage {
        if crate::language::for_extension(ext) == "Other" {
            entries.push((format!(".{ext}"), *count, true));
        }
    }
    state.sort_languages(&mut entries);
    entries
}

/// ISO-week aggregation over `state.daily_groups`. Output is newest-week-first
/// to match the surrounding popup conventions (Daily Activity also lists
/// today at the top). Cost is summed from `daily_costs` so it stays in sync
/// with the Costs panel.
pub(crate) fn weekly_activity(state: &AppState) -> Vec<WeeklyBucket> {
    use chrono::{Datelike, NaiveDate};

    use crate::aggregator::buckets::week_start;

    let cost_by_date: HashMap<NaiveDate, f64> = state.daily_costs.iter().copied().collect();

    let mut buckets: HashMap<NaiveDate, WeeklyBucket> = HashMap::new();
    for group in &state.daily_groups {
        let start = week_start(group.date);
        let iso = group.date.iso_week();
        let tokens: u64 = group.work_tokens();
        let cost = cost_by_date.get(&group.date).copied().unwrap_or(0.0);
        let entry = buckets.entry(start).or_insert_with(|| {
            let end = start + chrono::Duration::days(6);
            WeeklyBucket {
                start,
                label: format!("{}-W{:02}", iso.year(), iso.week()),
                start_label: start.format("%m-%d").to_string(),
                end_label: end.format("%m-%d").to_string(),
                tokens: 0,
                cost: 0.0,
                unpriced: false,
                active_days: 0,
            }
        });
        entry.tokens += tokens;
        entry.cost += cost;
        entry.unpriced |= group
            .sessions
            .iter()
            .any(|s| s.has_unpriced_model(CostCalculator::global()));
        entry.active_days += 1;
    }

    let mut out: Vec<WeeklyBucket> = buckets.into_values().collect();
    // Newest week first — match Daily Activity's reverse-chronological order.
    out.sort_by_key(|w| {
        let parts: Vec<&str> = w.label.split("-W").collect();
        let year: i32 = parts.first().and_then(|s| s.parse().ok()).unwrap_or(0);
        let week: u32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        std::cmp::Reverse((year, week))
    });
    out
}

/// Scrollable body line count for both the Costs and Daily-Activity popups:
/// one row per rendered day plus the month-divider row heading each month. The popup
/// scroll clamp, the `N-M/Total` footer, and the j/G key bounds MUST use this
/// (not the bare day count) — otherwise the divider rows push the oldest days
/// below the visible fold and the footer claims rows that never render.
pub(crate) fn active_days_body_line_count(state: &AppState, today: chrono::NaiveDate) -> usize {
    let dates = detail_dates(state, today);
    dates.len() + month_divider_count(&dates)
}

/// How far back the heatmap scrolls: until its newest column holds the
/// oldest day.
pub(crate) fn heatmap_max_weeks_back(state: &AppState, today: NaiveDate) -> usize {
    state
        .daily_groups
        .iter()
        .map(|g| g.date)
        .min()
        .map_or(0, |oldest| weeks_back_to(today, oldest))
}

/// Sunday-to-Saturday weeks from today's back to `date`'s: the heatmap's
/// columns, and so the unit of `activity_weeks_back`.
pub(crate) fn weeks_back_to(today: NaiveDate, date: NaiveDate) -> usize {
    use chrono::Datelike;
    let week_end = |d: NaiveDate| {
        d + chrono::Duration::days(6 - i64::from(d.weekday().num_days_from_sunday()))
    };
    usize::try_from((week_end(today) - week_end(date)).num_days() / 7).unwrap_or(0)
}

/// Text columns and rows inside a Dashboard detail popup: a border and a
/// column of padding each side across, the border above and below.
pub(crate) fn detail_content_size(popup: Rect) -> (usize, usize) {
    (
        usize::from(popup.width.saturating_sub(4)),
        usize::from(popup.height.saturating_sub(2)),
    )
}

/// Rows the Ecosystem popup pins above its scrolled body: Total, the tab
/// bar, a separator and the per-tab summary.
pub(crate) const ECOSYSTEM_HEADER_ROWS: usize = 4;

/// Rows of the Ecosystem popup's scrolled body below its pinned header.
pub(crate) fn ecosystem_body_rows(visible_height: usize) -> usize {
    visible_height.saturating_sub(ECOSYSTEM_HEADER_ROWS)
}

/// Lines each Ecosystem detail row takes in the open popup, one when none is
/// drawn. The renderer, the row count and the MCP cursor all ask, so they
/// agree on where a row starts.
pub(crate) fn eco_popup_row_lines(state: &AppState) -> usize {
    state
        .layout
        .active_popup_area
        .map_or(1, |a| eco_row_lines(detail_content_size(a).0))
}

pub(crate) fn eco_row_lines(content_width: usize) -> usize {
    if content_width < ECO_ONE_LINE_MIN_W {
        2
    } else {
        1
    }
}

/// Content width below which an Ecosystem detail row takes two lines: name,
/// bar and calls first, the rest beneath, so a narrow popup keeps the name.
pub(crate) const ECO_ONE_LINE_MIN_W: usize = 74;

/// Synthetic group name for built-in tools when they are rendered alongside MCP
/// servers in the Tools detail popup (active==0). Treated as a single
/// expandable group with the same row layout as an MCP server.
pub(crate) const BUILTIN_GROUP_NAME: &str = "Built-in";

/// Group names in Tools detail (Built-in + logged MCP servers + stale-never).
/// Order MUST match `detail_panel_ecosystem` in src/ui/dashboard.rs — both
/// pin Built-in first, then sort by `dashboard_ecosystem_sort` (last_used
/// desc or call desc), name as tiebreak. Divergence selects the wrong row.
pub(crate) fn collect_mcp_servers(state: &AppState) -> Vec<String> {
    use std::collections::HashMap;
    // (calls, last_used) per server. last_used comes from mcp_status, matching
    // the renderer (servers absent from mcp_status have no recency signal).
    let mut per_server: HashMap<String, (usize, Option<chrono::DateTime<chrono::Utc>>)> =
        HashMap::new();
    let mut builtin_total: usize = 0;
    for (key, count) in &state.stats.tool_usage {
        match classify_tool(key) {
            ToolCategory::Mcp { server } => {
                per_server.entry(server).or_insert((0, None)).0 += count;
            }
            ToolCategory::BuiltIn => {
                builtin_total += count;
            }
            _ => {}
        }
    }
    // Attach `last_used` from mcp_status to BOTH used and configured-but-unused
    // servers. The renderer in `detail_panel_ecosystem` does the same — gating
    // this update on `status.configured` desynced the recency sort for servers
    // that were used historically but are no longer in the active config
    // (cursor would land on a different row than the visual highlight).
    for status in &state.mcp_status {
        if status.configured {
            // Stale-never servers absent from tool_usage still need a row.
            per_server.entry(status.name.clone()).or_insert((0, None));
        }
        if let Some(entry) = per_server.get_mut(&status.name) {
            entry.1 = status.last_used;
        }
    }
    let by_recency = state.dashboard_ecosystem_sort == crate::state::RankSort::Recency;
    let mut rows: Vec<(String, usize, Option<chrono::DateTime<chrono::Utc>>)> = per_server
        .into_iter()
        .map(|(n, (c, lu))| (n, c, lu))
        .collect();
    rows.sort_by(|a, b| {
        if by_recency {
            b.2.cmp(&a.2)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.0.cmp(&b.0))
        } else {
            b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0))
        }
    });
    let mut names: Vec<String> = rows.into_iter().map(|(n, ..)| n).collect();
    // Built-in is pinned first (synthetic aggregate; the renderer does the
    // same via `is_builtin` so the "MCP servers" divider sits after it).
    if builtin_total > 0 {
        names.insert(0, BUILTIN_GROUP_NAME.to_string());
    }
    names
}

/// Number of distinct tools attributed to the given group in `tool_usage`.
/// For the synthetic Built-in group, counts every BuiltIn-classified tool.
pub(crate) fn mcp_tool_count(state: &AppState, server: &str) -> usize {
    if server == BUILTIN_GROUP_NAME {
        return state
            .stats
            .tool_usage
            .keys()
            .filter(|k| matches!(classify_tool(k), ToolCategory::BuiltIn))
            .count();
    }
    state
        .stats
        .tool_usage
        .keys()
        .filter(|k| matches!(classify_tool(k), ToolCategory::Mcp { server: ref s } if s == server))
        .count()
}

/// Whether the Tools tab shows its "Built-in N · MCP M" ratio line: only when
/// both sides have calls. The renderer, the row count and the cursor all ask.
pub(crate) fn tools_ratio_shown(state: &AppState) -> bool {
    let (mut builtin, mut mcp) = (0usize, 0usize);
    for (key, count) in &state.stats.tool_usage {
        match classify_tool(key) {
            ToolCategory::BuiltIn => builtin += count,
            ToolCategory::Mcp { .. } => mcp += count,
            _ => {}
        }
    }
    builtin > 0 && mcp > 0
}

pub(crate) struct WeeklyBucket {
    pub start: chrono::NaiveDate,
    pub label: String,
    pub start_label: String,
    pub end_label: String,
    pub tokens: u64,
    pub cost: f64,
    pub unpriced: bool,
    pub active_days: usize,
}

/// Dates the Costs / Daily-Activity detail bodies render, newest-first. Default
/// is the active-day set (`daily_costs`, already newest-first). With
/// `show_empty_days`, every calendar day from the oldest active date through
/// `today` fills in so idle gaps show (absent days render zero). Scroll-count
/// helpers and both body builders walk THIS, staying in sync by construction.
pub(crate) fn detail_dates(state: &AppState, today: chrono::NaiveDate) -> Vec<chrono::NaiveDate> {
    let active: Vec<chrono::NaiveDate> = state.daily_costs.iter().map(|(d, _)| *d).collect();
    if !state.show_empty_days {
        return active;
    }
    let Some(oldest) = active.iter().min().copied() else {
        return active;
    };
    // Newest active date may post-date `today` only under clock skew; clamp the
    // upper bound so the fill always reaches the present.
    let end = active.iter().max().copied().unwrap_or(today).max(today);
    let mut dates = Vec::new();
    let mut d = end;
    while d >= oldest {
        dates.push(d);
        d -= chrono::Duration::days(1);
    }
    dates
}

/// Month divider count over a newest-first date sequence: one per month run.
/// Walk transitions rather than counting distinct months, so a month that
/// recurs under another ordering still counts each run.
pub(crate) fn month_divider_count(dates: &[chrono::NaiveDate]) -> usize {
    use chrono::Datelike;
    let mut prev: Option<(i32, u32)> = None;
    let mut n = 0;
    for date in dates {
        let key = (date.year(), date.month());
        if opens_month(prev, key) {
            n += 1;
        }
        prev = Some(key);
    }
    n
}

/// Whether a day row opens a month run, so its divider goes above it: the
/// divider heads the days it sums. Both body builders and the line count
/// ask this one question, so they cannot disagree on where dividers go.
pub(crate) fn opens_month(prev: Option<(i32, u32)>, key: (i32, u32)) -> bool {
    prev != Some(key)
}

pub(crate) fn dashboard_max_items(state: &AppState) -> usize {
    crate::view_model::dashboard::panel_item_count(
        state,
        state.dashboard_panel,
        chrono::Local::now().date_naive(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derived::McpServerStatus;
    use chrono::{Duration, Utc};

    fn make_state() -> AppState {
        crate::test_helpers::helpers::make_test_app_state(Vec::new())
    }

    #[test]
    fn collect_orders_recency_for_used_but_unconfigured_server() {
        // Used-but-unconfigured servers must inherit last_used so the
        // cursor list and the renderer agree on order — otherwise the
        // visual highlight and Enter target diverge.
        let mut state = make_state();
        state.dashboard_ecosystem_sort = crate::state::RankSort::Recency;
        state
            .stats
            .tool_usage
            .insert("mcp__server1__action".to_string(), 1);
        state
            .stats
            .tool_usage
            .insert("mcp__server2__action".to_string(), 1);
        let now = Utc::now();
        state.mcp_status = vec![
            McpServerStatus {
                name: "server1".to_string(),
                configured: true,
                last_used: Some(now - Duration::hours(48)),
                total_calls: 1,
            },
            McpServerStatus {
                name: "server2".to_string(),
                configured: false,
                last_used: Some(now - Duration::minutes(5)),
                total_calls: 1,
            },
        ];
        let order = collect_mcp_servers(&state);
        let recent_idx = order
            .iter()
            .position(|n| n == "server2")
            .expect("server2 present");
        let older_idx = order
            .iter()
            .position(|n| n == "server1")
            .expect("server1 present");
        assert!(
            recent_idx < older_idx,
            "more-recent unconfigured server must sort above an older configured one — \
             got order {order:?}"
        );
    }
}
