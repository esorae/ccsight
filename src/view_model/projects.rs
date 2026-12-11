//! The Project detail popup's session rows, listed once for the draw and the
//! keys.

use crate::AppState;
use crate::aggregator::SessionInfo;

/// A project's session rows, newest day first (ties keep the data's order):
/// one per (session, day), user sessions only. The popup and its keys share
/// it, so the row a cursor names is the row that opens.
pub(crate) fn project_session_rows<'a>(
    state: &'a AppState,
    path: &str,
) -> Vec<(&'a crate::aggregator::DailyGroup, &'a SessionInfo)> {
    let mut rows: Vec<_> = state
        .daily_groups
        .iter()
        .flat_map(|g| g.user_sessions().map(move |s| (g, s)))
        .filter(|(_, s)| s.project_name == path)
        .collect();
    rows.sort_by_key(|(g, _)| std::cmp::Reverse(g.date));
    rows
}
