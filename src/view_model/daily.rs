//! The rows of the Daily tab's day popups, counted the same way by the draw
//! and by the keys that scroll them.

use crate::AppState;
use crate::view_model::resolved_title;

/// Work tokens per clock hour summed over `sessions`.
pub(crate) fn hours_of(sessions: &[&crate::aggregator::SessionInfo]) -> [u64; 24] {
    let mut hours = [0u64; 24];
    for s in sessions {
        for (h, t) in &s.day_hourly_work_tokens {
            if let Some(cell) = hours.get_mut(usize::from(*h)) {
                *cell += t;
            }
        }
    }
    hours
}

/// The Activity popup's session rows, in display order: each user session of
/// `group` with its subagents' hours folded in, earliest first. The popup and
/// its keys share it, so the cursor names the row on screen.
pub(crate) fn day_activity_rows(
    state: &AppState,
    group: &crate::aggregator::DailyGroup,
) -> Vec<(std::path::PathBuf, String, [u64; 24])> {
    let mut rows: Vec<_> = group
        .user_sessions()
        .map(|s| {
            let mut own: Vec<&crate::aggregator::SessionInfo> = vec![s];
            own.extend(group.sessions.iter().filter(|c| {
                c.is_subagent && c.parent_path.as_deref() == Some(s.file_path.as_path())
            }));
            // The title tells apart sessions of one project.
            let project = state.project_label(&s.project_name);
            let name = match resolved_title(&state.session_titles, s) {
                Some(title) => format!("{project} · {title}"),
                None => project,
            };
            (s.file_path.clone(), name, hours_of(&own))
        })
        .collect();
    // A session with no hour at all goes last, not before midnight's.
    rows.sort_by_key(|(_, name, hours)| {
        (
            hours.iter().position(|t| *t > 0).unwrap_or(hours.len()),
            name.clone(),
        )
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    // A session with no active hour lists after every timed one, not first.
    #[test]
    fn a_session_without_hours_lists_last_in_day_activity() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let mut timed = make_session("timed", None, None);
        timed.file_path = std::path::PathBuf::from("/t/timed.jsonl");
        timed.day_hourly_work_tokens.insert(0, 10);
        let mut idle = make_session("idle", None, None);
        idle.file_path = std::path::PathBuf::from("/t/idle.jsonl");
        let group = make_daily_group(chrono::Local::now().date_naive(), vec![idle, timed]);
        let state = make_test_app_state(vec![group.clone()]);
        let rows = day_activity_rows(&state, &group);
        let names: Vec<&String> = rows.iter().map(|r| &r.1).collect();
        assert!(names[0].contains("timed"), "{names:?}");
    }
}
