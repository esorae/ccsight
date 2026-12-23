//! Which session a key or a popup acts on: the Daily cursor's, the detail
//! popup's, or the conversation view's focused transcript.

use crate::AppState;
use crate::aggregator::DailyGroup;
use crate::state::ConvListMode;

/// Owned clone of the user-session currently highlighted in the Daily tab —
/// the value most "summary" / "regen" key bindings need. Returns `None` if
/// the selection points outside the visible (subagent-filtered) list.
pub(crate) fn current_selected_session(state: &AppState) -> Option<crate::aggregator::SessionInfo> {
    state
        .daily_groups
        .get(state.selected_day)
        .and_then(|g| g.user_sessions().nth(state.selected_session))
        .cloned()
}

/// The session the detail popup shows, which every detail key then acts on:
/// the one the popup was handed (a Live or project row); in the conversation
/// view, the focused pane's transcript (else the list cursor's); otherwise the
/// Daily cursor's. Unfiltered groups, so a pane's lookup still finds it.
pub(crate) fn detail_session(state: &AppState) -> Option<crate::aggregator::SessionInfo> {
    if let Some(s) = state.detail_popup().and_then(|d| d.session.as_deref()) {
        return Some(s.clone());
    }
    if !state.show_conversation {
        return current_selected_session(state);
    }
    let path = conv_focused_path(state)?;
    state
        .original_daily_groups
        .iter()
        .find_map(|g| g.sessions.iter().find(|s| s.file_path == path))
        .cloned()
}

/// [`detail_session`]'s transcript path, without cloning the session.
pub(crate) fn detail_session_path(state: &AppState) -> Option<std::path::PathBuf> {
    if let Some(s) = state.detail_popup().and_then(|d| d.session.as_deref()) {
        return Some(s.file_path.clone());
    }
    if state.show_conversation {
        return conv_focused_path(state);
    }
    current_selected_session(state).map(|s| s.file_path)
}

/// In the conversation view: the focused pane's transcript, else the list
/// cursor's under the list's current mode.
pub(crate) fn conv_focused_path(state: &AppState) -> Option<std::path::PathBuf> {
    state
        .active_pane_index
        .and_then(|i| state.panes.get(i))
        .and_then(|p| p.file_path.clone())
        .or_else(|| get_conv_session_file(state, state.selected_session))
}

/// Locate a session by its on-disk path, returning `(day, sess, raw_idx)` where
/// `sess` is the user-session (subagent-filtered) index and `raw_idx` is the
/// subagent-inclusive slot — the shape `start_jsonl_regen` needs to splice a
/// regenerated title back. Lets the Summary popup's resume-title write find
/// its target without relying on the current selection still pointing at it.
pub(crate) fn find_session_indices_by_path(
    state: &AppState,
    path: &std::path::Path,
) -> Option<(usize, usize, usize)> {
    for (day, group) in state.daily_groups.iter().enumerate() {
        let mut sess = 0;
        for (raw_idx, s) in group.sessions.iter().enumerate() {
            if s.is_subagent {
                continue;
            }
            if s.file_path == path {
                return Some((day, sess, raw_idx));
            }
            sess += 1;
        }
    }
    None
}

pub(crate) fn get_conv_session_file(state: &AppState, idx: usize) -> Option<std::path::PathBuf> {
    match state.conv_list_mode {
        ConvListMode::Day => state
            .daily_groups
            .get(state.selected_day)
            .and_then(|g| g.user_sessions().nth(idx))
            .map(|s| s.file_path.clone()),
        ConvListMode::Pinned => state.pins.entries().get(idx).map(|e| e.path.clone()),
        ConvListMode::All => state
            .original_daily_groups
            .iter()
            .flat_map(DailyGroup::user_sessions)
            .nth(idx)
            .map(|s| s.file_path.clone()),
        ConvListMode::Live => {
            crate::view_model::live::live_row(state, idx).and_then(|s| s.jsonl_path.clone())
        }
    }
}

/// The All list's rows in order. A session has one row per day it was active,
/// so its path alone does not name a row.
pub(crate) fn all_session_keys(state: &AppState) -> Vec<(chrono::NaiveDate, std::path::PathBuf)> {
    state
        .original_daily_groups
        .iter()
        .flat_map(|g| g.user_sessions().map(|s| (g.date, s.file_path.clone())))
        .collect()
}

/// The day whose slice `session` is: the same transcript has one per day.
pub(crate) fn slice_date(
    state: &AppState,
    session: &crate::aggregator::SessionInfo,
) -> Option<chrono::NaiveDate> {
    let is_it = |s: &crate::aggregator::SessionInfo| {
        s.file_path == session.file_path && s.day_first_timestamp == session.day_first_timestamp
    };
    state
        .original_daily_groups
        .iter()
        .find(|g| g.sessions.iter().any(is_it))
        .map(|g| g.date)
}

pub(crate) fn get_conv_session_count(state: &AppState) -> usize {
    match state.conv_list_mode {
        ConvListMode::Day => state
            .daily_groups
            .get(state.selected_day)
            .map_or(0, |g| g.user_sessions().count()),
        ConvListMode::Pinned => state.pins.entries().len(),
        ConvListMode::All => state
            .original_daily_groups
            .iter()
            .flat_map(DailyGroup::user_sessions)
            .count(),
        ConvListMode::Live => crate::view_model::live::live_visible_count(state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
    use chrono::NaiveDate;

    #[test]
    fn should_return_subagent_filtered_and_raw_indices() {
        // Day 0: [user A, subagent, user B]. user B is user-index 1 but raw slot 2.
        let mut sub = make_session("p", None, None);
        sub.is_subagent = true;
        sub.file_path = PathBuf::from("/tmp/sub.jsonl");
        let a = {
            let mut s = make_session("p", None, Some("a"));
            s.file_path = PathBuf::from("/tmp/a.jsonl");
            s
        };
        let b = {
            let mut s = make_session("p", None, Some("b"));
            s.file_path = PathBuf::from("/tmp/b.jsonl");
            s
        };
        let day0 = make_daily_group(
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(), // lint-ok: date-literal
            vec![a, sub, b],
        );
        let c = {
            let mut s = make_session("p", None, Some("c"));
            s.file_path = PathBuf::from("/tmp/c.jsonl");
            s
        };
        let day1 = make_daily_group(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(), vec![c]); // lint-ok: date-literal
        let state = make_test_app_state(vec![day0, day1]);

        assert_eq!(
            find_session_indices_by_path(&state, &PathBuf::from("/tmp/b.jsonl")),
            Some((0, 1, 2))
        );
        assert_eq!(
            find_session_indices_by_path(&state, &PathBuf::from("/tmp/c.jsonl")),
            Some((1, 0, 0))
        );
        // Subagent sessions are skipped entirely — never a valid title target.
        assert_eq!(
            find_session_indices_by_path(&state, &PathBuf::from("/tmp/sub.jsonl")),
            None
        );
        assert_eq!(
            find_session_indices_by_path(&state, &PathBuf::from("/tmp/missing.jsonl")),
            None
        );
    }
}
