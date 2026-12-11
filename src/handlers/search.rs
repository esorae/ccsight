//! The search popup's query runs: metadata hits at once, content hits off the
//! UI thread, and leaving the popup back to where `/` was pressed.

use std::path::PathBuf;
use std::sync::mpsc;

use chrono::NaiveDate;

use crate::state::ConvListMode;
use crate::{AppState, search};

/// Snapshot the path sets a search-filter run needs from live/paused
/// session lists. Called per keystroke (cheap — these lists hold ~tens of
/// entries) so `filter:live` always reflects the latest poll.
pub(crate) fn build_search_filter_ctx(state: &AppState) -> SearchFilterCtxOwned {
    let today = chrono::Local::now().date_naive();
    let mut live = std::collections::HashSet::new();
    let mut busy = std::collections::HashSet::new();
    let mut paused = std::collections::HashSet::new();
    for s in &state.live_active {
        if let Some(p) = &s.jsonl_path {
            live.insert(p.clone());
            if s.status.as_deref() == Some("busy") {
                busy.insert(p.clone());
            }
        }
    }
    for s in &state.live_paused {
        if let Some(p) = &s.jsonl_path {
            paused.insert(p.clone());
        }
    }
    SearchFilterCtxOwned {
        today,
        live,
        busy,
        paused,
    }
}

pub(crate) struct SearchFilterCtxOwned {
    today: chrono::NaiveDate,
    live: std::collections::HashSet<PathBuf>,
    busy: std::collections::HashSet<PathBuf>,
    paused: std::collections::HashSet<PathBuf>,
}

impl SearchFilterCtxOwned {
    pub(crate) fn as_ref(&self) -> search::SearchFiltersContext<'_> {
        search::SearchFiltersContext {
            today: self.today,
            live_paths: &self.live,
            busy_paths: &self.busy,
            paused_paths: &self.paused,
        }
    }
}

pub(crate) fn supersede_content_scan() -> u64 {
    CONTENT_SCAN_GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1
}

/// Re-run the open query: metadata hits now, content hits via
/// `start_content` (a parameter so key-handler tests can stub it).
pub(crate) fn rerun_search(state: &mut AppState, start_content: fn(&mut AppState)) {
    let ctx_owned = build_search_filter_ctx(state);
    state.search_results = search::perform_search(
        &state.daily_groups,
        &state.search_input.text,
        &ctx_owned.as_ref(),
    );
    state.search_selected = 0;
    state.search_reselect = None;
    start_content(state);
}

pub(crate) fn start_content_search(state: &mut AppState) {
    state.search_task = None;
    state.searching = false;
    let generation = supersede_content_scan();

    // The tantivy index only knows about message content — filter tokens
    // (`filter:live`, `project:X` etc.) would be matched as literal text
    // and yield zero hits. Strip them out before issuing the search; the
    // filter step is applied to the returned results downstream.
    let (_, free_text) = crate::search::parse_search_query(&state.search_input.text);
    if free_text.len() < 2 {
        return;
    }

    let query = free_text;
    // Stash the FULL raw input as the task key so the receive path can
    // detect stale results by comparing against the current input
    // (which the user may have edited further while the worker ran).
    let task_key = state.search_input.text.clone();

    if let Some(ref index) = state.search_index {
        // Off-UI-thread to keep typing responsive. Receiver path remaps
        // session_path → current daily_groups (`poll_search_task`).
        let index = std::sync::Arc::clone(index);
        let (from, to) = message_date_bounds(state);
        let (tx, rx) = mpsc::channel();
        state.searching = true;
        state.search_task = Some((rx, task_key.clone()));
        std::thread::spawn(move || {
            // The TUI's project / pin / `project:` / `filter:live` filters all
            // run on the results, so fetch past what one screen shows.
            let results =
                index.search_between(&query, crate::search::FILTERED_INDEX_FETCH, 50, from, to);
            let _ = tx.send(results);
        });
        return;
    }

    let groups_data: Vec<(usize, Vec<(usize, PathBuf)>)> = state
        .daily_groups
        .iter()
        .enumerate()
        .map(|(day_idx, group)| {
            let sessions: Vec<_> = group
                .sessions
                .iter()
                .filter(|s| !s.is_subagent)
                .enumerate()
                .map(|(session_idx, s)| (session_idx, s.file_path.clone()))
                .collect();
            (day_idx, sessions)
        })
        .collect();

    let (tx, rx) = mpsc::channel();
    state.searching = true;
    // The full input, as on the index path: the receiver compares against it,
    // so a filter-stripped key would drop every result of a filtered query.
    state.search_task = Some((rx, task_key));

    std::thread::spawn(move || {
        let mut results = Vec::new();
        let mut searched = 0;
        let max_files = 100;

        for (day_idx, sessions) in &groups_data {
            for (session_idx, file_path) in sessions {
                // A keystroke starts a newer scan; this one's result would be
                // discarded, and each scan reads whole transcripts.
                if searched >= max_files
                    || CONTENT_SCAN_GENERATION.load(std::sync::atomic::Ordering::Acquire)
                        != generation
                {
                    break;
                }
                if let Some(snippet) = search::search_session_content(file_path, &query) {
                    results.push(search::SearchResult {
                        day_idx: *day_idx,
                        session_idx: *session_idx,
                        snippet: Some(snippet),
                        match_type: search::SearchMatchType::Content,
                        // Indices computed against current daily_groups,
                        // remap-on-filter not needed.
                        session_path: None,
                        message_date: None,
                    });
                }
                searched += 1;
            }
            if searched >= max_files {
                break;
            }
        }

        let _ = tx.send(results);
    });
}

/// Leave the search popup, back to where `/` was pressed. The query text
/// stays so the next `/` restores it; the result list is rebuilt on open.
pub(crate) fn close_search(state: &mut AppState) {
    state.search_mode = false;
    state.search_select_all = false;
    state.search_results.clear();
    state.search_selected = 0;
    state.search_task = None;
    state.searching = false;
    supersede_content_scan();
    state.search_history.reset_cursor();
    if let Some((tab, day, session, show_conv)) = state.search_saved_state.take() {
        state.tab = tab;
        state.selected_day = day;
        state.selected_session = session;
        state.show_conversation = show_conv;
    }
    state.search_preview_mode = false;
}

/// From a search hit's preview back to the result list. Panes are emptied,
/// not removed, so the next preview reuses their slots.
pub(crate) fn return_to_search(state: &mut AppState) {
    state.show_conversation = false;
    if state.conv_list_mode == ConvListMode::Live {
        state.selected_session = 0;
    }
    for pane in &mut state.panes {
        pane.clear();
    }
    state.active_pane_index = None;
    if let Some((tab, day, session, _)) = &state.search_saved_state {
        state.tab = *tab;
        state.selected_day = *day;
        state.selected_session = *session;
    }
    state.search_mode = true;
    state.search_preview_mode = false;
    // A list emptied while previewing comes back with its query, not blank.
    if state.search_results.is_empty() && !state.search_input.text.is_empty() {
        rerun_search(state, start_content_search);
    }
}

/// Bumped whenever a search starts or ends, so a file scan left behind by a
/// newer keystroke, the index path, or Esc stops at its next file instead of
/// reading every transcript to completion.
static CONTENT_SCAN_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Days a content match's message must fall in: the view's period filter
/// narrowed by the query's own `filter:` period.
fn message_date_bounds(state: &AppState) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let (filters, _) = crate::search::parse_search_query(&state.search_input.text);
    let today = chrono::Local::now().date_naive();
    crate::search::intersect_bounds(
        state.period_filter.date_range(),
        crate::search::period_bounds(filters.period, today),
    )
}
