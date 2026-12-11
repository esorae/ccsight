//! Which Live row the cursor is on and the order rows are listed in, shared
//! by the Live tab, the conversation view's Live list and their keys.

use crate::AppState;
use crate::infrastructure::live_sessions::LiveSession;
use crate::state::LivePaneMode;

/// Total visible row count in the Live tab. Today view = active + paused;
/// past-day view = the loaded daily snapshot's rows.
pub(crate) fn live_visible_count(state: &AppState) -> usize {
    if state.live_view_snapshot_offset == 0 {
        state.live_active.len() + state.live_paused.len()
    } else {
        state.live_past_sessions.len()
    }
}

/// `[lo, hi)` range of `live_selected` values reachable in the current view.
/// Full-screen pane modes confine the cursor to the visible list. The flat
/// index is `0..active` for active rows, `active..active+paused` for paused, so
/// the cursor-follow scroll (`live_selected < active_count`) keeps working
/// unchanged. Past view is a single list independent of the pane mode.
pub(crate) fn live_selectable_range(state: &AppState) -> (usize, usize) {
    if state.live_view_snapshot_offset > 0 {
        return (0, state.live_past_sessions.len());
    }
    let active = state.live_active.len();
    let paused = state.live_paused.len();
    match state.live_pane_mode {
        LivePaneMode::Split => (0, active + paused),
        LivePaneMode::ActiveOnly => (0, active),
        LivePaneMode::PausedOnly => (active, active + paused),
    }
}

/// One row up / down, kept inside `live_selectable_range` so a single-pane
/// mode never lands the cursor on a row it hides.
pub(crate) fn step_live_selection(state: &mut AppState, up: bool) {
    let (lo, hi) = live_selectable_range(state);
    if up {
        state.live_selected = state.live_selected.saturating_sub(1).max(lo);
    } else if state.live_selected + 1 < hi {
        state.live_selected += 1;
    }
}

/// Resolve the currently-selected Live session. Today view = active first,
/// then paused; past-day view = single list from the loaded daily snapshot.
pub(crate) fn live_selected_session(state: &AppState) -> Option<&LiveSession> {
    live_row(state, state.live_selected)
}

/// Row `idx` of the Live view on screen — the past snapshot's rows when one is
/// shown. The Live tab and the conversation view's Live list share this index.
pub(crate) fn live_row(state: &AppState, idx: usize) -> Option<&LiveSession> {
    if state.live_view_snapshot_offset > 0 {
        return state.live_past_sessions.get(idx);
    }
    if idx < state.live_active.len() {
        state.live_active.get(idx)
    } else {
        state.live_paused.get(idx - state.live_active.len())
    }
}

/// Re-order `live_active` by the tier its glyph shows (busy, today, older),
/// then by that same last activity: discovery orders by the transcript's
/// mtime, which a subagent or an attachment touches without a turn.
pub(crate) fn sort_active_by_recency(state: &mut AppState) {
    let now = chrono::Utc::now();
    let mut active = std::mem::take(&mut state.live_active);
    // One transcript lookup per row, not per comparison.
    active.sort_by_cached_key(|s| {
        let last = live_session_last_activity(state, s, now);
        let tier: u8 = if s.status.as_deref() == Some("busy") {
            0
        } else if crate::infrastructure::live_sessions::is_today(last, now) {
            1
        } else {
            2
        };
        (tier, std::cmp::Reverse(last), s.session_id.clone())
    });
    state.live_active = active;
}

/// Re-order `live_paused` by real recency. The discovery sort key
/// (`jsonl_mtime`) clusters when paused JSONLs are bulk-touched, so it doesn't
/// track last use; this sorts by the same `live_session_last_activity` the age
/// column shows. Restorable (`⟳`) rows stay pinned on top, then last-activity
/// desc, then session_id (render-stable, lint #30).
pub(crate) fn sort_paused_by_recency(state: &mut AppState) {
    let now = chrono::Utc::now();
    let mut paused = std::mem::take(&mut state.live_paused);
    paused.sort_by(|a, b| {
        u8::from(!a.was_recently_live)
            .cmp(&u8::from(!b.was_recently_live))
            .then_with(|| {
                live_session_last_activity(state, b, now)
                    .cmp(&live_session_last_activity(state, a, now))
            })
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    state.live_paused = paused;
}

/// Resolve a live session's "last activity" timestamp. Prefers the JSONL's
/// last conversation entry (via daily_groups lookup) over filesystem mtime
/// or the pid file's heartbeat, both of which can run ahead when claude
/// rewrites metadata (`ai-title`) or the user resumes without sending a
/// message.
pub(crate) fn live_session_last_activity(
    state: &AppState,
    s: &LiveSession,
    now: chrono::DateTime<chrono::Utc>,
) -> chrono::DateTime<chrono::Utc> {
    let meta_last = s.jsonl_path.as_ref().and_then(|target| {
        state
            .original_daily_groups
            .iter()
            .find_map(|g| g.sessions.iter().find(|sess| &sess.file_path == target))
            .map(|sess| sess.day_last_timestamp)
    });
    meta_last
        .or(s.updated_at)
        .or(s.jsonl_mtime)
        .or(s.started_at)
        .unwrap_or(now)
}

/// Names an ended session's leftover group: project and title from its
/// transcript when the data has it, else the key itself (`pid <n>` or an id
/// prefix), so a group is never blank.
pub(crate) fn leftover_label(state: &AppState, key: &str) -> String {
    let session = state
        .original_daily_groups
        .iter()
        .rev()
        .flat_map(|g| &g.sessions)
        .find(|s| s.file_path.file_stem().is_some_and(|stem| stem == key));
    match session {
        Some(s) => {
            let project = state.project_label(&s.project_name);
            match super::resolved_title(&state.session_titles, s) {
                Some(title) => format!("{project} · {title}"),
                None => project,
            }
        }
        None if key.starts_with("pid ") => key.to_string(),
        None => key.chars().take(8).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::helpers::{live_session_fixture, make_test_app_state};

    /// The active list orders by the activity its glyph and age show, not by
    /// the transcript's mtime, which a subagent touches without a turn.
    #[test]
    fn active_live_rows_order_by_their_shown_activity() {
        let mut state = make_test_app_state(Vec::new());
        let now = chrono::Utc::now();
        let row = |id: &str, last_secs: i64, mtime_secs: i64| {
            let mut s = live_session_fixture(id, "/tmp", None, 0);
            s.jsonl_path = None;
            s.updated_at = Some(now - chrono::Duration::seconds(last_secs));
            s.jsonl_mtime = Some(now - chrono::Duration::seconds(mtime_secs));
            s
        };
        state.live_active = vec![row("touched", 600, 1), row("worked", 60, 900)];
        sort_active_by_recency(&mut state);
        let ids: Vec<&str> = state
            .live_active
            .iter()
            .map(|s| s.session_id.as_str())
            .collect();
        assert_eq!(ids, ["worked", "touched"]);
    }

    #[test]
    fn paused_sorted_by_last_activity_with_restorable_pinned() {
        use crate::aggregator::DailyGroup;
        use chrono::{Duration, Utc};
        // Three paused sessions with distinct last-activity (day_last_timestamp
        // in groups). All jsonl_mtime are None so only last-activity (and the
        // restorable pin) can order them. The OLDEST is restorable → it must
        // pin to the top despite being least recent; the rest go newest-first.
        let now = Utc::now();
        let mk_session = |id: &str, last: chrono::DateTime<Utc>| {
            let mut s = crate::test_helpers::helpers::make_session("~/proj", None, Some("main"));
            s.file_path = std::path::PathBuf::from(format!("/tmp/{id}.jsonl"));
            s.day_last_timestamp = last;
            s
        };
        let groups = vec![DailyGroup {
            date: now.date_naive(),
            sessions: vec![
                mk_session("p-old", now - Duration::days(3)),
                mk_session("p-new", now - Duration::hours(1)),
                mk_session("p-mid", now - Duration::days(1)),
            ],
        }];
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups.clone());
        state.original_daily_groups = groups;

        let mut old = live_session_fixture("p-old", "/Users/me/r", None, 0);
        old.was_recently_live = true;
        let mid = live_session_fixture("p-mid", "/Users/me/r", None, 0);
        let new = live_session_fixture("p-new", "/Users/me/r", None, 0);
        // Inject deliberately out of order to prove the sort reorders them.
        state.live_paused = vec![mid, old, new];

        sort_paused_by_recency(&mut state);
        let order: Vec<&str> = state
            .live_paused
            .iter()
            .map(|s| s.session_id.as_str())
            .collect();
        assert_eq!(
            order,
            vec!["p-old", "p-new", "p-mid"],
            "restorable pinned first, then last-activity desc"
        );
    }
}
