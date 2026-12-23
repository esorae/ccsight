//! Routing a key or a paste to the surface that owns the keyboard, and the
//! one-level-outward steps that close it.

use crate::handlers::pane::open_conversation_in_pane;
use crossterm::event::KeyCode;

use super::pane::preview_conversation_in_pane;
use super::search::{close_search, return_to_search, start_content_search};
use crate::AppState;
use crate::state::ConvListMode;
use crate::view_model::session::{get_conv_session_count, get_conv_session_file};

/// One key press, routed to whichever surface owns the keyboard. Returns
/// `true` when it confirms quit. Clicking a footer hint arrives here too, so a
/// hint does exactly what its key does.
pub(crate) fn dispatch_key(state: &mut AppState, key: crossterm::event::KeyEvent) -> bool {
    use crossterm::event::KeyModifiers;
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        if state.ctrl_c_pressed {
            return true;
        }
        state.ctrl_c_pressed = true;
        state.toast("Press again to quit".to_string());
        state.needs_draw = true;
        return false;
    }
    if key.code != KeyCode::Char('q') {
        state.ctrl_c_pressed = false;
    }

    if is_unbound_chord(state, key) {
        return false;
    }

    if state.show_help() {
        super::keyboard::handle_help_key(state, key);
    } else if state.show_project_detail() {
        super::keyboard::handle_project_detail_key(state, key);
    } else if state.show_filter_popup() {
        super::keyboard::handle_filter_popup_key(state, key);
    } else if state.show_title_edit() {
        super::keyboard::handle_title_edit_key(state, key);
    } else if state.show_project_popup() {
        super::keyboard::handle_project_popup_key(state, key);
    } else if state.show_summary() {
        super::keyboard::handle_summary_popup_key(state, key);
    } else if state.show_detail() {
        // Detail popup wins over conv-view dispatch so its
        // footer keys (r/R/s/S, ↑↓, i) reach the popup
        // handler. Conv handler's Esc/Space duplicates live
        // in handle_session_detail_key, so nothing is lost.
        super::keyboard::handle_session_detail_key(state, key);
    } else if state.show_conversation {
        super::keyboard::handle_conversation_key(
            state,
            key,
            preview_conversation_in_pane,
            open_conversation_in_pane,
            get_conv_session_file,
            get_conv_session_count,
        );
    } else if state.search_mode {
        super::keyboard::handle_search_mode_key(
            state,
            key,
            start_content_search,
            open_conversation_in_pane,
        );
    } else if state.show_dashboard_detail() {
        super::keyboard::handle_dashboard_detail_key(state, key);
    } else if state.show_insights_detail() {
        super::keyboard::handle_insights_detail_key(state, key);
    } else if state.show_day_activity() {
        super::keyboard::handle_day_activity_key(state, key);
    } else if state.show_daily_breakdown() {
        super::keyboard::handle_daily_breakdown_key(state, key);
    } else if super::keyboard::handle_default_key(state, key, preview_conversation_in_pane) {
        return true;
    }
    false
}

/// A letter held with Ctrl or Super that no surface binds. The handlers match
/// on the letter alone, so it would type it or run its bare binding: ^S in a
/// session's detail would start a paid summary. Ctrl+Alt is AltGr, which types.
fn is_unbound_chord(state: &AppState, key: crossterm::event::KeyEvent) -> bool {
    use crossterm::event::KeyModifiers;
    let ctrl =
        key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT);
    let chord = ctrl || key.modifiers.contains(KeyModifiers::SUPER);
    let title_regen = ctrl && state.show_title_edit() && key.code == KeyCode::Char('r');
    chord && matches!(key.code, KeyCode::Char(_)) && !title_regen
}

/// Closes whichever popup overlay is currently showing. Adding a new
/// `ActivePopup` variant requires the same guard in three mouse handlers
/// (`handle_mouse_click` / `handle_double_click` / `handle_mouse_scroll`)
/// — review side-by-side; mechanical lint is too noisy because some
/// popups legitimately skip double-click or scroll.
pub(crate) fn dismiss_overlay(state: &mut AppState) {
    if state.show_help() {
        state.active_popup = crate::ActivePopup::None;
        return;
    }
    if state.show_project_detail() {
        // Drilled into from the Projects-list DashboardDetail popup; closing
        // returns there, not to the bare dashboard (two-level drill-back).
        state.active_popup = crate::ActivePopup::DashboardDetail;
        return;
    }
    if state.show_filter_popup() {
        if state.filter_input_mode() {
            state.set_filter_input_mode(false);
            if let Some(input) = state.filter_input_mut() {
                input.clear();
            }
            state.set_filter_input_error(false);
        } else {
            state.active_popup = crate::ActivePopup::None;
        }
        return;
    }
    if state.show_title_edit() {
        if let crate::ActivePopup::TitleEdit { return_to, .. } = &state.active_popup {
            state.active_popup = return_to.clone().restore();
        }
        return;
    }
    if state.show_project_popup() {
        state.active_popup = crate::ActivePopup::None;
        return;
    }
    if state.show_summary() {
        state.clear_summary();
        return;
    }
    if state.search_mode {
        close_search(state);
        return;
    }
    if state.show_detail() {
        state.close_detail();
        return;
    }
    if state.show_dashboard_detail() {
        state.active_popup = crate::ActivePopup::None;
        return;
    }
    if state.show_insights_detail() || state.show_day_activity() || state.show_daily_breakdown() {
        state.active_popup = crate::ActivePopup::None;
        return;
    }
    if state.show_conversation {
        // Same one-level-outward steps as the Esc key: an in-pane search bar
        // first, then a search preview back to its results, then focus, then
        // the view. Dismissing never removes a single pane — that is `X`.
        let bar_pane = state.active_pane_index.unwrap_or(0);
        if let Some(pane) = state.panes.get_mut(bar_pane)
            && pane.search_mode
        {
            pane.search_mode = false;
            return;
        }
        if state.search_preview_mode {
            return_to_search(state);
            return;
        }
        if state.active_pane_index.take().is_some() {
            return;
        }
        close_conversation_view(state);
    }
}

/// Close the whole conversation view. A search preview ends with it, so a
/// later `/` does not return to a stale saved position.
pub(crate) fn close_conversation_view(state: &mut AppState) {
    state.show_conversation = false;
    // Only the Day list shares its row index with the Daily tab reopened next.
    if state.conv_list_mode != ConvListMode::Day {
        state.selected_session = 0;
    }
    state.panes.clear();
    state.active_pane_index = None;
    state.conv_list_mode = ConvListMode::Day;
    state.search_preview_mode = false;
    state.search_saved_state = None;
    if let Some(back) = state.conv_back.take() {
        state.reopen(back);
    }
}

/// Route a paste to whichever field has focus, applying its char policy —
/// one decision shared with the typing path, so a new field can't accept
/// paste that typing would reject. A "selected" restored query is replaced
/// by the paste, exactly like the first typed char.
pub(crate) fn paste_into_active_input(
    state: &mut AppState,
    text: &str,
) -> Option<crate::InputKind> {
    let kind = state.active_text_input().map(|(_, kind)| kind)?;
    match kind {
        crate::InputKind::Search if state.search_select_all => {
            state.search_select_all = false;
            state.search_input.set(String::new());
        }
        crate::InputKind::PaneSearch => {
            if let Some(pane) = state.active_pane_mut()
                && pane.search_select_all
            {
                pane.search_select_all = false;
                pane.search_input.set(String::new());
            }
        }
        _ => {}
    }
    let (input, kind) = state.active_text_input()?;
    for c in text.chars() {
        if let Some(c) = kind.sanitize_input_char(c) {
            input.insert_char(c);
        }
    }
    Some(kind)
}

/// Refresh derived state after text lands in an input field, once per paste
/// (the typing path runs these per keystroke). Outside `AppState` because it
/// starts a content search, which `state` sits below.
pub(crate) fn apply_text_input_side_effects(state: &mut AppState, kind: crate::InputKind) {
    match kind {
        crate::InputKind::Title => {}
        crate::InputKind::Search => {
            crate::handlers::search::rerun_search(state, start_content_search);
        }
        crate::InputKind::Filter => state.set_filter_input_error(false),
        crate::InputKind::Project => super::keyboard::on_project_query_edit(state),
        crate::InputKind::PaneSearch => {
            if let Some(pane) = state.active_pane_mut() {
                pane.on_search_edit();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
    use crossterm::event::{KeyEvent, KeyModifiers};

    #[test]
    fn closing_the_conversation_from_another_list_keeps_the_daily_cursor_on_a_row() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
        let groups = (0..2)
            .map(|i| {
                let date = day + chrono::Duration::days(i);
                make_daily_group(date, vec![make_session("~/proj", None, None)])
            })
            .collect();
        let mut state = make_test_app_state(groups);
        let keys = [
            KeyCode::Char('3'),
            KeyCode::Enter,
            KeyCode::Enter,
            KeyCode::Char('h'),
            KeyCode::BackTab,
            KeyCode::Char('j'),
        ];
        for code in keys {
            dispatch_key(&mut state, KeyEvent::new(code, KeyModifiers::NONE));
        }
        assert!(state.show_conversation);
        assert!(state.conv_list_mode != ConvListMode::Day);
        assert_eq!(state.selected_session, 1);

        dispatch_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!state.show_conversation);
        assert_eq!(state.selected_session, 0);
    }
}
