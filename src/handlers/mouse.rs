//! Mouse-event handlers. Same conventions as
//! `keyboard.rs`: `&mut AppState` only, no return value, callers route by
//! `MouseEventKind`.

use crate::state::SCROLL_LINES;
use crate::{AppState, PeriodFilter, Tab};

/// `column`/`row` are inside the area iff both axes contain them. Used by
/// every popup/list/pane click test.
pub(crate) fn in_area(column: u16, row: u16, area: &ratatui::layout::Rect) -> bool {
    column >= area.x && column < area.x + area.width && row >= area.y && row < area.y + area.height
}

/// Handles a left-click — dispatches to the topmost popup, then to tab/panel
/// areas, finally to the conversation list. Click outside any handled region
/// dismisses the topmost overlay (per [`crate::handlers::dispatch::dismiss_overlay`]).
pub(crate) fn handle_mouse_click(state: &mut AppState, column: u16, row: u16) {
    // Popups are topmost - check them first
    if state.show_filter_popup() {
        // Date-input mode is modal: a click can't move the selection, and
        // letting it fall through would close the popup underneath while
        // leaving filter_input_mode orphaned. dismiss_overlay exits input
        // mode first (the popup stays open), matching Esc.
        if state.filter_input_mode() {
            crate::handlers::dispatch::dismiss_overlay(state);
            return;
        }
        if let Some(area) = state.layout.filter_popup_area
            && in_area(column, row, &area)
        {
            let relative_row = (row - area.y).saturating_sub(1) as usize;
            let total_items = PeriodFilter::ALL_VARIANTS.len() + 1;
            if relative_row < total_items {
                state.set_filter_popup_selected(relative_row);
            }
            return;
        }
        crate::handlers::dispatch::dismiss_overlay(state);
        return;
    }

    if state.show_project_popup() {
        if let Some(area) = state.layout.project_popup_area
            && in_area(column, row, &area)
        {
            // Only the list rows pick a project; the detail lines below do not.
            if let Some(list) = state.layout.project_popup_list_area
                && in_area(column, row, &list)
            {
                let clicked_idx = state.project_popup_scroll() + (row - list.y) as usize;
                if clicked_idx < state.project_popup_view().len() + 1 {
                    state.set_project_popup_selected(clicked_idx);
                }
            }
            return;
        }
        crate::handlers::dispatch::dismiss_overlay(state);
        return;
    }

    if search_on_top(state) {
        if let Some(clicked_idx) = search_result_row(state, column, row) {
            state.search_selected = clicked_idx;
        } else if !state
            .layout
            .search_popup_area
            .is_some_and(|a| in_area(column, row, &a))
        {
            crate::handlers::dispatch::dismiss_overlay(state);
        }
        return;
    }

    // Projects detail popup: clicking a project row moves the
    // cursor. Guarded by `!show_project_detail` so a click that falls through
    // an open per-project popup doesn't reset the cursor underneath.
    if state.show_dashboard_detail()
        && state.dashboard_panel == crate::DashPanel::Projects
        && !state.show_project_detail()
    {
        for (idx, area) in state.layout.project_detail_row_areas.clone() {
            if in_area(column, row, &area) {
                state.dashboard_scroll[crate::DashPanel::Projects] = idx;
                return;
            }
        }
    }

    // Ecosystem detail popup: tab click switches section.
    if state.show_dashboard_detail() && state.dashboard_panel == crate::DashPanel::Ecosystem {
        for (idx, area) in state.layout.tools_detail_tab_areas.clone() {
            if in_area(column, row, &area) {
                crate::handlers::keyboard::set_ecosystem_section(state, idx);
                return;
            }
        }
        // Tools tab: clicking a server row toggles expansion and moves cursor.
        if state.tools_detail_section == 0 {
            for (idx, area) in state.layout.mcp_server_row_areas.clone() {
                if in_area(column, row, &area) {
                    state.mcp_selected_server = idx;
                    state.mcp_selected_tool = None;
                    crate::handlers::keyboard::toggle_mcp_server(state, idx);
                    return;
                }
            }
        }
    }

    if let Some(idx) = cursor_row_at(state, column, row) {
        set_popup_cursor(state, idx);
        return;
    }

    // Detail-style popups (help/summary/detail/dashboard_detail/insights_detail):
    // click inside does nothing (preserves text selection), click outside dismisses.
    if crate::has_blocking_popup(state) {
        let popup_area = if state.show_summary() {
            state.layout.summary_popup_area
        } else {
            state.layout.active_popup_area
        };
        if popup_area.is_some_and(|a| in_area(column, row, &a)) {
            return;
        }
        crate::handlers::dispatch::dismiss_overlay(state);
        return;
    }

    // Check if click is on filter/project trigger buttons in tab bar
    if !state.show_conversation {
        if let Some(area) = state.layout.filter_popup_area_trigger
            && in_area(column, row, &area)
        {
            crate::handlers::keyboard::open_filter_popup(state);
            return;
        }
        if let Some(area) = state.layout.project_popup_area_trigger
            && in_area(column, row, &area)
        {
            crate::handlers::keyboard::open_project_popup(state);
            return;
        }
        if let Some(area) = state.layout.pin_view_trigger
            && in_area(column, row, &area)
            && !state.pins.entries().is_empty()
        {
            crate::handlers::keyboard::open_pinned_view(
                state,
                crate::handlers::pane::preview_conversation_in_pane,
            );
            return;
        }
    }

    // Check if click is on a tab (only when not showing conversation)
    if !state.show_conversation {
        let clicked_tab = state.layout.tab_areas.iter().find_map(|(tab, area)| {
            if in_area(column, row, area) {
                Some(*tab)
            } else {
                None
            }
        });
        if let Some(tab) = clicked_tab {
            state.switch_tab(tab);
            return;
        }
    }

    // A stacked tab's panel strip: a name, or an `▲` / `▼` end, focuses its
    // panel, and the stack scrolls that panel on screen.
    if let Some((target, _)) = state
        .layout
        .stack_strip
        .iter()
        .find(|(_, area)| in_area(column, row, area))
        .copied()
    {
        match target {
            crate::StripTarget::Dashboard(panel) => state.dashboard_panel = panel,
            crate::StripTarget::Daily(panel) => state.daily_panel = panel,
            crate::StripTarget::Insights(panel) => state.insights_panel = panel,
            crate::StripTarget::Conversation(pane) => state.active_pane_index = pane,
        }
        return;
    }

    // Check if click is on session list title (mode toggle) in conversation view
    if state.show_conversation
        && let Some((area, _, _)) = state.layout.session_list_area
        && column >= area.x
        && column < area.x + area.width
        && area.y > 0
        && row == area.y - 1
    {
        state.active_pane_index = None;
        crate::handlers::keyboard::cycle_conv_list_mode(
            state,
            crate::handlers::pane::preview_conversation_in_pane,
        );
        return;
    }

    // Check if click is on session list (in conversation view)
    if state.show_conversation
        && let Some(clicked_idx) = session_list_row(state, column, row)
    {
        if clicked_idx < session_list_len(state) {
            state.selected_session = clicked_idx;
        }
        state.active_pane_index = None;
        return;
    }

    // Check if click is on a pane (in conversation view)
    if state.show_conversation {
        // [i] button: per-pane right-aligned indicator on the info-area
        // summary row. Coords must match draw_conversation_pane's info_rect
        // (top-right of pane, occupies 3 cells just inside the right border).
        for (idx, hit) in state.layout.pane_areas.iter().enumerate() {
            if hit.info_button.is_some_and(|b| in_area(column, row, &b)) {
                state.active_pane_index = Some(idx);
                state.active_popup = crate::ActivePopup::detail(None);
                return;
            }
        }

        for (idx, hit) in state.layout.pane_areas.iter().enumerate() {
            if in_area(column, row, &hit.area) {
                state.active_pane_index = Some(idx);
                if let Some(content) = hit.content
                    && in_area(column, row, &content)
                    && let Some(pane) = state.panes.get_mut(idx)
                    && !pane.message_lines.is_empty()
                {
                    let clicked_line = pane.scroll + (row - content.y) as usize;
                    if let Some(msg_idx) = pane
                        .message_lines
                        .iter()
                        .rposition(|&(start, _)| start <= clicked_line)
                    {
                        pane.selected_message = msg_idx;
                    }
                }
                return;
            }
        }
    }

    // Tools panel: click on a category row (▶ marker) opens the detail popup with
    // that section pre-selected. Checked BEFORE the generic panel-click handler so
    // the row click takes priority over panel selection.
    if state.tab == Tab::Dashboard && !state.show_conversation {
        let category_areas = state.layout.tools_panel_category_areas.clone();
        for (section_idx, area) in category_areas {
            if in_area(column, row, &area) {
                state.dashboard_panel = crate::DashPanel::Ecosystem;
                state.active_popup = crate::ActivePopup::DashboardDetail;
                crate::handlers::keyboard::set_ecosystem_section(state, section_idx);
                return;
            }
        }
    }

    // Check if click is on a dashboard panel
    if state.tab == Tab::Dashboard && !state.show_conversation {
        for (panel, area) in state.layout.dashboard_panel_areas.clone() {
            if in_area(column, row, &area) {
                state.dashboard_panel = panel;
                return;
            }
        }
    }

    // Check if click is on an insights panel
    if state.tab == Tab::Insights && !state.show_conversation {
        for (panel, area) in state.layout.insights_panel_areas.clone() {
            if in_area(column, row, &area) {
                state.insights_panel = panel;
                return;
            }
        }
    }

    // Check if click is on Daily header (left/right navigation)
    if state.tab == Tab::Daily
        && !state.show_conversation
        && let Some(area) = state.layout.daily_header_area
        && in_area(column, row, &area)
    {
        let mid = area.x + area.width / 2;
        if column < mid {
            // Left half: go to older day
            if state.selected_day < state.daily_groups.len().saturating_sub(1) {
                state.selected_day += 1;
                state.selected_session = 0;
            }
        } else {
            // Right half: go to newer day
            if state.selected_day > 0 {
                state.selected_day -= 1;
                state.selected_session = 0;
            }
        }
        return;
    }

    // Check if click is on a session in Daily view
    if !state.show_conversation
        && let Some(clicked_idx) = session_list_row(state, column, row)
    {
        if clicked_idx < session_list_len(state) {
            state.selected_session = clicked_idx;
            state.daily_panel = crate::state::DailyPanel::Sessions;
        }
        return;
    }

    // A click focuses a day panel; its popup opens on Enter or a double-click,
    // matching the session list.
    if state.tab == Tab::Daily && !state.show_conversation {
        let panels = [
            (
                state.layout.activity_panel_area,
                crate::state::DailyPanel::Activity,
            ),
            (
                state.layout.breakdown_panel_area,
                crate::state::DailyPanel::Breakdown,
            ),
        ];
        if let Some((_, panel)) = panels
            .into_iter()
            .find(|(area, _)| area.is_some_and(|a| in_area(column, row, &a)))
        {
            state.daily_panel = panel;
            return;
        }
    }

    // Live tab session click. Active now and Recently paused are two framed
    // panels, each body `line 0 = header, rows at 1 + r * row_height` (the
    // draw records the height: narrow rows wrap to one more line). The panel
    // clicked gives the global `live_selected` index; past view sets only
    // `live_list_area` (single frame, base 0).
    if state.tab == Tab::Live && !state.show_conversation {
        let active_count = state.live_active.len();
        // (frame_inner_rect, scroll, row_count, row_height, global_base)
        let frame = if let Some((area, scroll, count, row_h)) = state
            .layout
            .live_list_area
            .filter(|(a, ..)| in_area(column, row, a))
        {
            Some((area, scroll, count, row_h, 0usize))
        } else if let Some((area, scroll, row_h)) = state
            .layout
            .live_paused_list_area
            .filter(|(a, ..)| in_area(column, row, a))
        {
            Some((area, scroll, state.live_paused.len(), row_h, active_count))
        } else {
            None
        };
        if let Some((area, scroll, count, row_h, base)) = frame {
            let line_idx = scroll + (row - area.y) as usize;
            // Line 0 is the panel's info header; rows start at line 1. A click
            // on the header (or on a filler line when the panel is empty)
            // resolves to no session.
            if line_idx >= 1 {
                let r = (line_idx - 1) / row_h.max(1);
                if r < count {
                    state.live_selected = base + r;
                }
            }
            return;
        }
    }

    // Click on empty area dismisses topmost overlay
    crate::handlers::dispatch::dismiss_overlay(state);
}

/// The session row under the pointer in a popup with a session cursor.
fn cursor_row_at(state: &AppState, column: u16, row: u16) -> Option<usize> {
    let models = state.show_dashboard_detail() && state.dashboard_panel == crate::DashPanel::Models;
    if !(state.show_day_activity() || state.show_project_detail() || models) {
        return None;
    }
    state
        .layout
        .cursor_row_areas
        .iter()
        .find(|(_, area)| in_area(column, row, area))
        .map(|(idx, _)| *idx)
}

fn set_popup_cursor(state: &mut AppState, idx: usize) {
    if state.show_day_activity() {
        state.set_day_activity_cursor(idx);
    } else if state.show_project_detail() {
        state.set_project_detail_cursor(idx);
    } else {
        state.dashboard_scroll[crate::DashPanel::Models] = idx;
    }
}

/// Handles a left-button double-click — popups, the Daily / Live session
/// lists (open the detail), and the day panels.
pub(crate) fn handle_double_click(state: &mut AppState, column: u16, row: u16) {
    if state.show_summary() {
        if let Some(popup_area) = state.layout.summary_popup_area
            && !in_area(column, row, &popup_area)
        {
            state.clear_summary();
        }
        return;
    }

    if state.show_filter_popup() {
        // Same modal rule as single-click: never let a double-click fall
        // through to the UI underneath while date input is active.
        if state.filter_input_mode() {
            crate::handlers::dispatch::dismiss_overlay(state);
            return;
        }
        crate::handlers::keyboard::choose_filter_row(state);
        return;
    }

    if state.show_title_edit() {
        // Modal text input: the first click already closed it when it landed
        // outside, so here it is inside, where the typed title must survive.
        return;
    }

    if state.show_project_popup() {
        if state
            .layout
            .project_popup_list_area
            .is_some_and(|list| in_area(column, row, &list))
        {
            crate::handlers::keyboard::choose_project_row(state);
        }
        return;
    }

    if search_on_top(state) {
        if search_result_row(state, column, row).is_some() {
            crate::handlers::keyboard::open_search_hit(
                state,
                crate::handlers::pane::open_conversation_in_pane,
            );
        }
        return;
    }

    // Double-click on a project row → per-project popup (mirrors Enter).
    if state.show_dashboard_detail()
        && state.dashboard_panel == crate::DashPanel::Projects
        && !state.show_project_detail()
    {
        for (idx, area) in state.layout.project_detail_row_areas.clone() {
            if in_area(column, row, &area) {
                state.dashboard_scroll[crate::DashPanel::Projects] = idx;
                crate::handlers::keyboard::open_project_detail(state, idx);
                return;
            }
        }
    }

    if let Some(idx) = cursor_row_at(state, column, row) {
        set_popup_cursor(state, idx);
        if state.show_day_activity() {
            crate::handlers::keyboard::open_day_activity_session(state);
        } else if state.show_project_detail() {
            crate::handlers::keyboard::open_project_session_detail(state);
        }
        return;
    }

    if crate::has_blocking_popup(state) {
        return;
    }

    if state.show_conversation
        && let Some(clicked_idx) = session_list_row(state, column, row)
    {
        if clicked_idx < session_list_len(state) {
            state.selected_session = clicked_idx;
            crate::handlers::pane::open_conversation_in_pane(state);
        }
        return;
    }

    if !state.show_conversation
        && let Some(clicked_idx) = session_list_row(state, column, row)
    {
        if clicked_idx < session_list_len(state) {
            state.selected_session = clicked_idx;
            state.active_popup = crate::ActivePopup::detail(None);
        }
        return;
    }

    if !state.show_conversation
        && state.tab == Tab::Daily
        && let Some(area) = state.layout.activity_panel_area
        && in_area(column, row, &area)
    {
        state.daily_panel = crate::state::DailyPanel::Activity;
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        return;
    }

    if !state.show_conversation
        && state.tab == Tab::Daily
        && let Some(area) = state.layout.breakdown_panel_area
        && in_area(column, row, &area)
    {
        state.daily_panel = crate::state::DailyPanel::Breakdown;
        state.active_popup = crate::ActivePopup::DailyBreakdown { scroll: 0 };
        return;
    }

    // The double-click's first click already moved `live_selected` to the row.
    if !state.show_conversation && state.tab == Tab::Live {
        let in_list = state
            .layout
            .live_list_area
            .is_some_and(|(a, ..)| in_area(column, row, &a))
            || state
                .layout
                .live_paused_list_area
                .is_some_and(|(a, ..)| in_area(column, row, &a));
        if in_list {
            crate::handlers::pane::open_live_session_detail(state);
        }
        return;
    }

    if !state.show_conversation && state.tab == Tab::Dashboard {
        for (panel, area) in state.layout.dashboard_panel_areas.clone() {
            if in_area(column, row, &area) {
                state.dashboard_panel = panel;
                crate::handlers::keyboard::open_dashboard_detail(state);
                return;
            }
        }
    }

    if !state.show_conversation && state.tab == Tab::Insights {
        for (panel, area) in state.layout.insights_panel_areas.clone() {
            if in_area(column, row, &area) {
                state.insights_panel = panel;
                state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
                return;
            }
        }
    }
}

/// Handles a wheel scroll event — popup-aware, panel-aware. `up = true` means
/// the user scrolled the wheel toward themselves (content moves down visually).
pub(crate) fn handle_mouse_scroll(state: &mut AppState, column: u16, row: u16, up: bool) {
    // Text-entry modals capture everything: a wheel tick while typing a
    // title or a custom date must not move state behind the input.
    if state.show_title_edit() {
        return;
    }
    if state.show_filter_popup() {
        if state.filter_input_mode() {
            return;
        }
        let max = PeriodFilter::ALL_VARIANTS.len();
        if up {
            state.set_filter_popup_selected(state.filter_popup_selected().saturating_sub(1));
        } else if state.filter_popup_selected() < max {
            state.set_filter_popup_selected(state.filter_popup_selected() + 1);
        }
        return;
    }

    if state.show_project_popup() {
        // Row 0 is "All", so the last project sits at `len()`.
        let max = state.project_popup_view().len();
        if up {
            state.set_project_popup_selected(state.project_popup_selected().saturating_sub(1));
        } else if state.project_popup_selected() < max {
            state.set_project_popup_selected(state.project_popup_selected() + 1);
        }
        return;
    }

    if state.show_project_detail() {
        // The view follows the session cursor, so the wheel steps the cursor.
        let action = if up {
            crate::handlers::keyboard::ScrollAction::Up(1)
        } else {
            crate::handlers::keyboard::ScrollAction::Down(1)
        };
        crate::handlers::keyboard::move_project_detail_cursor(state, action);
        return;
    }

    if state.show_summary() {
        if up {
            state.set_summary_scroll(state.summary_scroll().saturating_sub(SCROLL_LINES));
        } else {
            state.set_summary_scroll(state.summary_scroll().saturating_add(SCROLL_LINES));
        }
        return;
    }

    if search_on_top(state) {
        let max = state.search_results.len().saturating_sub(1);
        if up {
            state.search_selected = state.search_selected.saturating_sub(1);
        } else if state.search_selected < max {
            state.search_selected += 1;
        }
        return;
    }

    if state.show_help() {
        if up {
            state.set_help_scroll(state.help_scroll().saturating_sub(1));
        } else {
            state.set_help_scroll(state.help_scroll().saturating_add(1));
        }
        return;
    }

    if state.show_detail() {
        if up {
            state.set_session_detail_scroll(state.session_detail_scroll().saturating_sub(1));
        } else {
            state.set_session_detail_scroll(state.session_detail_scroll().saturating_add(1));
        }
        return;
    }

    if state.show_daily_breakdown() {
        let scroll = state.daily_breakdown_scroll();
        state.set_daily_breakdown_scroll(if up {
            scroll.saturating_sub(SCROLL_LINES)
        } else {
            scroll.saturating_add(SCROLL_LINES)
        });
        return;
    }

    if state.show_day_activity() {
        use crate::handlers::keyboard::ScrollAction;
        let step = if up {
            ScrollAction::Up(1)
        } else {
            ScrollAction::Down(1)
        };
        crate::handlers::keyboard::move_day_activity_cursor(state, step);
        return;
    }

    if state.show_insights_detail() {
        if up {
            state.set_insights_detail_scroll(
                state.insights_detail_scroll().saturating_sub(SCROLL_LINES),
            );
        } else {
            state.set_insights_detail_scroll(
                state.insights_detail_scroll().saturating_add(SCROLL_LINES),
            );
        }
        return;
    }

    if state.show_dashboard_detail() {
        crate::view_model::dashboard::step_dashboard_scroll(state, up);
        return;
    }

    if state.show_conversation {
        if let Some((area, _, _)) = state.layout.session_list_area
            && in_area(column, row, &area)
        {
            let max = crate::view_model::session::get_conv_session_count(state).saturating_sub(1);
            if up {
                state.selected_session = state.selected_session.saturating_sub(1);
            } else if state.selected_session < max {
                state.selected_session += 1;
            }
            return;
        }

        for (idx, hit) in state.layout.pane_areas.iter().enumerate() {
            if in_area(column, row, &hit.area) {
                if let Some(pane) = state.panes.get_mut(idx) {
                    if up {
                        pane.scroll = pane.scroll.saturating_sub(SCROLL_LINES);
                    } else {
                        // Clamp eagerly: a scroll burst would otherwise drive
                        // `selected_message` (computed before the next draw)
                        // onto the last message, not the visible row.
                        let max_scroll =
                            pane.rendered.as_ref().map_or(usize::MAX, |(lines, _, _)| {
                                let rows = hit.content.unwrap_or(hit.area).height;
                                lines.len().saturating_sub(usize::from(rows))
                            });
                        pane.scroll = pane.scroll.saturating_add(SCROLL_LINES).min(max_scroll);
                    }
                    if !pane.message_lines.is_empty() {
                        let msg_idx = if up {
                            pane.message_lines
                                .iter()
                                .rposition(|&(start, _)| start <= pane.scroll)
                                .unwrap_or(0)
                        } else {
                            pane.message_lines
                                .iter()
                                .position(|&(start, _)| start >= pane.scroll)
                                .unwrap_or(pane.message_lines.len() - 1)
                        };
                        pane.selected_message = msg_idx;
                    }
                }
                return;
            }
        }

        return;
    }

    if state.tab == Tab::Dashboard {
        for (panel, area) in state.layout.dashboard_panel_areas.clone() {
            if in_area(column, row, &area) {
                if panel == crate::DashPanel::Activity {
                    // Older weeks sit up the wheel, as on ↑; the loop clamps the far end.
                    state.activity_weeks_back = if up {
                        state.activity_weeks_back.saturating_add(1)
                    } else {
                        state.activity_weeks_back.saturating_sub(1)
                    };
                    state.activity_heatmap_moved = true;
                    return;
                }
                if up {
                    state.dashboard_scroll[panel] = state.dashboard_scroll[panel].saturating_sub(1);
                } else {
                    let today = chrono::Local::now().date_naive();
                    let max_items =
                        crate::view_model::dashboard::panel_item_count(state, panel, today);
                    if state.dashboard_scroll[panel] + 1 < max_items {
                        state.dashboard_scroll[panel] += 1;
                    }
                }
                return;
            }
        }
    }

    // The wheel is ↑↓ here too: on Monthly they step the month window.
    if state.tab == Tab::Insights && state.insights_panel == crate::InsightsPanel::Monthly {
        super::keyboard::step_months_back(state, !up);
        return;
    }

    if state.tab == Tab::Live {
        // Scroll = j/k. The draw pass moves `live_scroll` to keep the
        // selection in view, so only `live_selected` needs the nudge.
        crate::view_model::live::step_live_selection(state, up);
        return;
    }

    if state.tab == Tab::Daily {
        let max = state
            .daily_groups
            .get(state.selected_day)
            .map_or(0, |g| g.user_sessions().count().saturating_sub(1));
        if up {
            state.selected_session = state.selected_session.saturating_sub(1);
        } else if state.selected_session < max {
            state.selected_session += 1;
        }
    }
}

/// The search popup takes the pointer: it is drawn over the tab, and under
/// the conversation view and the blocking popups, as key dispatch orders them.
fn search_on_top(state: &AppState) -> bool {
    state.search_mode && !state.show_conversation && !crate::has_blocking_popup(state)
}

/// The search result under the pointer. The results block has no top border:
/// the first result starts at the area's own first row.
fn search_result_row(state: &AppState, column: u16, row: u16) -> Option<usize> {
    let (area, scroll_start, item_height) = state.layout.search_results_area?;
    if !in_area(column, row, &area) {
        return None;
    }
    let idx = scroll_start + (row - area.y) as usize / item_height;
    (idx < state.search_results.len()).then_some(idx)
}

/// The session list's row under the pointer, `None` off the list: the
/// conversation view's list over any tab, else the Daily tab's. The Daily tab records its bordered outer chunk, so its first row sits one line
/// below `area.y`; skipping that line keeps a session's second line on it.
fn session_list_row(state: &AppState, column: u16, row: u16) -> Option<usize> {
    if state.tab != Tab::Daily && !state.show_conversation {
        return None;
    }
    let (area, scroll, item_height) = state.layout.session_list_area?;
    if !in_area(column, row, &area) {
        return None;
    }
    let border = u16::from(!state.show_conversation);
    Some(scroll + (row - area.y).saturating_sub(border) as usize / item_height)
}

fn session_list_len(state: &AppState) -> usize {
    if state.show_conversation {
        crate::view_model::session::get_conv_session_count(state)
    } else {
        state
            .daily_groups
            .get(state.selected_day)
            .map_or(0, |g| g.user_sessions().count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Clicking a tab drops a summary still generating for the tab it leaves,
    // as the tab keys do.
    #[test]
    fn clicking_a_tab_drops_a_summary_in_progress() {
        let mut state = make_test_app_state(Vec::new());
        state.layout.tab_areas = vec![(Tab::Daily, Rect::new(10, 0, 8, 1))];
        state.generating_summary = true;
        state.summary_content = "partial".to_string();
        handle_mouse_click(&mut state, 12, 0);
        assert!(state.tab == Tab::Daily);
        assert!(!state.generating_summary);
        assert!(state.summary_content.is_empty());
    }

    // On Monthly the wheel steps the month window as ↑↓ do; on another
    // Insights panel it leaves the window alone.
    #[test]
    fn the_wheel_steps_the_monthly_window() {
        let mut state = make_test_app_state(Vec::new());
        state.tab = Tab::Insights;
        state.layout.insights_months_max = 5;
        state.insights_panel = crate::InsightsPanel::Weekly;
        handle_mouse_scroll(&mut state, 0, 0, false);
        assert_eq!(state.insights_months_back, 0);
        state.insights_panel = crate::InsightsPanel::Monthly;
        handle_mouse_scroll(&mut state, 0, 0, false);
        handle_mouse_scroll(&mut state, 0, 0, false);
        assert_eq!(state.insights_months_back, 2, "down steps older");
        handle_mouse_scroll(&mut state, 0, 0, true);
        assert_eq!(state.insights_months_back, 1, "up steps newer");
    }

    #[test]
    fn the_wheel_reaches_the_last_project_past_the_all_row() {
        let day = chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(); // lint-ok: date-literal
        let sessions = ["a", "b", "c"]
            .iter()
            .map(|p| make_session(p, None, None))
            .collect();
        let mut state = make_test_app_state(vec![make_daily_group(day, sessions)]);
        state.active_popup = crate::ActivePopup::ProjectPopup {
            selected: 0,
            scroll: 0,
            query: crate::state::TextInput::default(),
        };
        for _ in 0..10 {
            handle_mouse_scroll(&mut state, 0, 0, false);
        }
        assert_eq!(
            state.project_popup_selected(),
            3,
            "row 0 is All, so the last is row 3"
        );
    }
    use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
    use ratatui::layout::Rect;

    fn daily_state_for_click() -> AppState {
        // The mouse-click math is independent of the date; pick a fixed
        // reference so the fixture does not couple to the wall clock.
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
        let group = make_daily_group(date, vec![make_session("proj", None, None)]);
        let mut state = make_test_app_state(vec![group]);
        state.tab = Tab::Daily;
        state.show_conversation = false;
        // session_list_area: full-width 140 col panel, height 10, starting at row 13.
        // item_height = 2 (line1 + line2 per session).
        state.layout.session_list_area = Some((
            Rect {
                x: 0,
                y: 13,
                width: 140,
                height: 10,
            },
            0,
            2,
        ));
        state
    }

    #[test]
    fn a_trigger_click_opens_its_popup_on_the_active_value() {
        let mut state = daily_state_for_click();
        let trigger = Rect {
            x: 0,
            y: 0,
            width: 10,
            height: 1,
        };
        state.period_filter = PeriodFilter::ALL_VARIANTS[1];
        state.layout.filter_popup_area_trigger = Some(trigger);
        handle_mouse_click(&mut state, 1, 0);
        assert_eq!(state.filter_popup_selected(), 1);

        state.active_popup = crate::ActivePopup::None;
        state.layout.filter_popup_area_trigger = None;
        state.project_filter = Some("proj".to_string());
        state.layout.project_popup_area_trigger = Some(trigger);
        handle_mouse_click(&mut state, 1, 0);
        assert!(
            matches!(
                state.active_popup,
                crate::ActivePopup::ProjectPopup { selected: 1, .. }
            ),
            "{:?}",
            state.active_popup
        );
    }

    // A click selects; the detail opens on Enter or a double-click, so the
    // row's right edge is no hidden button.
    #[test]
    fn a_session_click_only_selects() {
        for column in [10, 137] {
            let mut state = daily_state_for_click();
            state.daily_panel = crate::state::DailyPanel::Breakdown;
            handle_mouse_click(&mut state, column, 14);
            assert!(!state.show_detail(), "column {column}");
            assert_eq!(state.selected_session, 0);
            assert_eq!(state.daily_panel, crate::state::DailyPanel::Sessions);
        }
    }

    #[test]
    fn a_day_panel_click_focuses_it_without_opening() {
        let area = Rect {
            x: 0,
            y: 2,
            width: 70,
            height: 8,
        };
        let mut state = daily_state_for_click();
        state.layout.activity_panel_area = Some(area);
        state.layout.breakdown_panel_area = Some(Rect { x: 70, ..area });
        handle_mouse_click(&mut state, 5, 4);
        assert_eq!(state.daily_panel, crate::state::DailyPanel::Activity);
        handle_mouse_click(&mut state, 80, 4);
        assert_eq!(state.daily_panel, crate::state::DailyPanel::Breakdown);
        assert!(!state.show_day_activity());
        assert!(!state.show_daily_breakdown());
    }

    #[test]
    fn click_on_line2_of_info_column_does_not_open() {
        let mut state = daily_state_for_click();
        // Row 15 = line2 of session 0 (relative_y=2, line_in_session=1).
        // Even at the info-button column, line2 must not trigger the popup.
        handle_mouse_click(&mut state, 137, 15);
        assert!(
            !state.show_detail(),
            "line2 click in info column must not open detail"
        );
    }

    fn conv_state_for_click() -> AppState {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
        let session = make_session("proj", None, None);
        let group = make_daily_group(date, vec![session.clone()]);
        let mut state = make_test_app_state(vec![group]);
        state.tab = Tab::Daily;
        state.show_conversation = true;
        // One pane on the right half, as the draw records it: the `[i]`
        // button at row 6, cols [136, 139); the lines from row 9.
        let mut pane = crate::state::ConversationPane::default();
        pane.file_path = Some(session.file_path.clone());
        state.panes.push(pane);
        state.layout.pane_areas = vec![crate::state::PaneHit {
            area: Rect::new(70, 5, 70, 30),
            content: Some(Rect::new(71, 9, 68, 25)),
            info_button: Some(Rect::new(136, 6, 3, 1)),
        }];
        state
    }

    #[test]
    fn conv_info_button_click_opens_detail() {
        let mut state = conv_state_for_click();
        // row=6 (area.y+1), col=137 → inside [136, 139)
        handle_mouse_click(&mut state, 137, 6);
        assert!(
            state.show_detail(),
            "[i] in conv pane should open session detail"
        );
        assert_eq!(state.active_pane_index, Some(0));
    }

    #[test]
    fn conv_pane_body_click_does_not_open_detail() {
        let mut state = conv_state_for_click();
        // Click inside pane body (not on the info button row/column).
        handle_mouse_click(&mut state, 100, 10);
        assert!(
            !state.show_detail(),
            "body click in conv pane should not open session detail"
        );
        assert_eq!(state.active_pane_index, Some(0));
    }

    #[test]
    fn conv_info_button_click_ignored_without_session() {
        let mut state = conv_state_for_click();
        // A pane with no session draws no header, so no button.
        state.panes[0].file_path = None;
        state.layout.pane_areas[0].info_button = None;
        handle_mouse_click(&mut state, 137, 6);
        assert!(
            !state.show_detail(),
            "without a session, [i] click must not open detail"
        );
    }

    // The list block has a top border, so list line N draws at area.y+1+N.
    // A click on a session's line2 must select THAT session, not the next.
    #[test]
    fn daily_click_on_line2_selects_same_session() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
        let group = make_daily_group(
            date,
            vec![
                make_session("p0", None, None),
                make_session("p1", None, None),
            ],
        );
        let mut state = make_test_app_state(vec![group]);
        state.tab = Tab::Daily;
        state.show_conversation = false;
        state.layout.session_list_area = Some((
            Rect {
                x: 0,
                y: 13,
                width: 140,
                height: 10,
            },
            0,
            2,
        ));
        // border y=13; session0 line1=14 line2=15; session1 line1=16 line2=17.
        handle_mouse_click(&mut state, 10, 15);
        assert_eq!(
            state.selected_session, 0,
            "line2 of session 0 must select session 0"
        );
        handle_mouse_click(&mut state, 10, 16);
        assert_eq!(
            state.selected_session, 1,
            "line1 of session 1 must select session 1"
        );
    }

    fn mk_search_result() -> crate::search::SearchResult {
        crate::search::SearchResult {
            day_idx: 0,
            session_idx: 0,
            snippet: None,
            match_type: crate::search::SearchMatchType::Content,
            session_path: None,
            message_date: None,
        }
    }

    #[test]
    fn a_search_result_double_click_previews_it_like_enter() {
        let mut state = daily_state_for_click();
        state.tab = Tab::Insights;
        state.search_mode = true;
        state.search_input.set("proj".to_string());
        state.search_results = vec![mk_search_result()];
        state.layout.search_results_area = Some((Rect::new(0, 5, 40, 10), 0, 2));
        handle_double_click(&mut state, 5, 4);
        assert!(!state.search_preview_mode, "the input box opens nothing");
        handle_double_click(&mut state, 5, 5);
        assert!(state.search_preview_mode, "hit not previewed");
        assert!(state.show_conversation);
        assert!(
            state.search_saved_state.is_some(),
            "Esc has nowhere to return"
        );
    }

    // The results block has NO top border, so result N's first line draws at
    // area.y + N*item_height. A click must select the clicked result, not the
    // previous one.
    #[test]
    fn search_result_click_selects_clicked_row() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
        let group = make_daily_group(date, vec![make_session("p", None, None)]);
        let mut state = make_test_app_state(vec![group]);
        state.search_mode = true;
        state.search_results = vec![mk_search_result(), mk_search_result(), mk_search_result()];
        let area = Rect::new(0, 6, 100, 20);
        state.layout.search_results_area = Some((area, 0, 2));
        // No top border: result0 line1=6; result1 line1=8; result2 line1=10.
        handle_mouse_click(&mut state, 10, 8);
        assert_eq!(state.search_selected, 1, "click on result 1 must select 1");
        handle_mouse_click(&mut state, 10, 6);
        assert_eq!(state.search_selected, 0, "click on result 0 must select 0");
        handle_mouse_click(&mut state, 10, 11);
        assert_eq!(
            state.search_selected, 2,
            "click on result 2 line2 must select 2"
        );
    }

    // A narrow results area stacks each result on three rows.
    #[test]
    fn narrow_search_result_click_selects_by_three_row_items() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
        let group = make_daily_group(date, vec![make_session("p", None, None)]);
        let mut state = make_test_app_state(vec![group]);
        state.search_mode = true;
        state.search_results = vec![mk_search_result(), mk_search_result(), mk_search_result()];
        let area = Rect::new(0, 6, 40, 20);
        state.layout.search_results_area = Some((area, 0, 3));
        handle_mouse_click(&mut state, 10, 9);
        assert_eq!(state.search_selected, 1);
        handle_mouse_click(&mut state, 10, 14);
        assert_eq!(state.search_selected, 2);
    }

    fn paused_live(id: &str) -> crate::infrastructure::live_sessions::LiveSession {
        use std::path::PathBuf;
        crate::infrastructure::live_sessions::LiveSession {
            session_id: id.to_string(),
            jsonl_path: Some(PathBuf::from(format!("/tmp/{id}.jsonl"))),
            cwd: PathBuf::from("/tmp"),
            name: None,
            status: None,
            waiting_for: None,
            pid: 0,
            started_at: None,
            updated_at: None,
            jsonl_mtime: None,
            is_live: false,
            was_recently_live: false,
        }
    }

    // Active now and Recently paused are two separate frames. The paused
    // frame's inner body is `line 0 = info header, rows at 1 + r*3`, and a
    // paused row's global index is `active_count + r`. The info header must
    // not be clickable.
    #[test]
    fn live_paused_frame_click_selects_correct_global_index() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
        let group = make_daily_group(date, vec![make_session("p", None, None)]);
        let mut state = make_test_app_state(vec![group]);
        state.tab = Tab::Live;
        state.live_active = vec![paused_live("act")]; // active_count == 1
        state.live_paused = vec![paused_live("a"), paused_live("b")];
        // Active frame (inner): line 0 = status, row 0 at body lines 1-3.
        state.layout.live_list_area = Some((
            Rect {
                x: 1,
                y: 1,
                width: 138,
                height: 5,
            },
            0,
            1,
            3,
        ));
        // Paused frame (inner) below: body line 0 = info, rows at 1 + r*3.
        state.layout.live_paused_list_area = Some((
            Rect {
                x: 1,
                y: 7,
                width: 138,
                height: 20,
            },
            0,
            3,
        ));
        // Active row 0 body line 1 → screen row 2 → global index 0.
        handle_mouse_click(&mut state, 10, 2);
        assert_eq!(state.live_selected, 0, "active row 0 → global index 0");
        // Paused row 0 occupies body lines 1-3 → screen rows 8-10.
        handle_mouse_click(&mut state, 10, 8);
        assert_eq!(
            state.live_selected, 1,
            "paused row 0 → global index active_count + 0 = 1"
        );
        // Paused row 1 occupies body lines 4-6 → screen rows 11-13.
        handle_mouse_click(&mut state, 10, 11);
        assert_eq!(state.live_selected, 2, "paused row 1 → global index 2");
        // Paused info header (body line 0 → screen row 7) selects nothing.
        state.live_selected = 99;
        handle_mouse_click(&mut state, 10, 7);
        assert_eq!(
            state.live_selected, 99,
            "paused info header click must not select a session"
        );

        // Wrapped narrow rows are four lines: the recorded height moves the
        // boundary, so body line 4 is still paused row 0 and line 5 row 1.
        if let Some(paused) = &mut state.layout.live_paused_list_area {
            paused.2 = 4;
        }
        handle_mouse_click(&mut state, 10, 11);
        assert_eq!(state.live_selected, 1, "wrapped row 0 spans lines 1-4");
        handle_mouse_click(&mut state, 10, 12);
        assert_eq!(state.live_selected, 2, "wrapped row 1 starts at line 5");
    }

    // Conversation lines render below the 3-line session info header, so a
    // body click must map to the message at (scroll + row - (area.y+1+3)),
    // and clicks on the header rows must not move the selection.
    #[test]
    fn conv_body_click_maps_past_info_header() {
        let mut state = conv_state_for_click();
        // Distinct message per line so an off-by-3 would pick the wrong one.
        state.panes[0].message_lines = vec![(0, 0), (1, 1), (2, 2), (3, 3), (4, 4)];
        // pane y=5, border+info header = 4 rows, so content starts at y=9.
        handle_mouse_click(&mut state, 100, 9);
        assert_eq!(
            state.panes[0].selected_message, 0,
            "first content row selects message 0"
        );
        handle_mouse_click(&mut state, 100, 11);
        assert_eq!(
            state.panes[0].selected_message, 2,
            "third content row selects message 2"
        );
        // A click on the info-header row (y=7) must not move the selection.
        state.panes[0].selected_message = 2;
        handle_mouse_click(&mut state, 100, 7);
        assert_eq!(
            state.panes[0].selected_message, 2,
            "info-header click must not change message selection"
        );
    }

    #[test]
    fn scroll_with_popup_open_never_falls_through_to_the_tab() {
        // Every scrollable popup guard must consume the wheel event; the
        // underlying tab state observing a change means a fall-through.
        let popups: Vec<crate::ActivePopup> = vec![
            crate::ActivePopup::Help { scroll: 0 },
            crate::ActivePopup::InsightsDetail { scroll: 0 },
            crate::ActivePopup::Summary { scroll: 0 },
            crate::ActivePopup::ProjectDetail {
                path: "proj".to_string(),
                scroll: 0,
                cursor: 0,
            },
            crate::ActivePopup::FilterPopup {
                selected: 0,
                input_mode: false,
                input: crate::TextInput::default(),
                input_error: false,
            },
            crate::ActivePopup::ProjectPopup {
                selected: 0,
                scroll: 0,
                query: crate::state::TextInput::default(),
            },
        ];
        for popup in popups {
            let mut state = make_test_app_state(Vec::new());
            let day_before = state.selected_day;
            let dash_before = state.dashboard_scroll;
            state.active_popup = popup.clone();
            handle_mouse_scroll(&mut state, 5, 5, false);
            assert_eq!(state.selected_day, day_before, "fall-through: {popup:?}");
            assert_eq!(
                state.dashboard_scroll, dash_before,
                "fall-through: {popup:?}"
            );
        }
    }

    // The wheel on the heatmap steps it by week, older up the wheel.
    #[test]
    fn the_wheel_on_the_heatmap_steps_weeks() {
        let mut state = make_test_app_state(Vec::new());
        state.tab = Tab::Dashboard;
        state.layout.dashboard_panel_areas = vec![(
            crate::DashPanel::Activity,
            ratatui::layout::Rect::new(0, 0, 20, 10),
        )];
        handle_mouse_scroll(&mut state, 5, 5, true);
        handle_mouse_scroll(&mut state, 5, 5, true);
        handle_mouse_scroll(&mut state, 5, 5, false);
        assert_eq!(state.activity_weeks_back, 1);
        assert!(state.activity_heatmap_moved);
        assert_eq!(
            state.dashboard_scroll[crate::DashPanel::Activity],
            0,
            "detail rows untouched"
        );
    }

    #[test]
    fn scroll_down_advances_the_open_popup_scroll() {
        let mut state = make_test_app_state(Vec::new());
        state.active_popup = crate::ActivePopup::Help { scroll: 0 };
        handle_mouse_scroll(&mut state, 5, 5, false);
        assert_eq!(state.help_scroll(), 1);

        state.active_popup = crate::ActivePopup::FilterPopup {
            selected: 0,
            input_mode: false,
            input: crate::TextInput::default(),
            input_error: false,
        };
        handle_mouse_scroll(&mut state, 5, 5, false);
        assert_eq!(state.filter_popup_selected(), 1);
        handle_mouse_scroll(&mut state, 5, 5, true);
        handle_mouse_scroll(&mut state, 5, 5, true);
        assert_eq!(
            state.filter_popup_selected(),
            0,
            "scroll up saturates at the first row"
        );
    }

    #[test]
    fn click_during_filter_input_mode_exits_input_but_keeps_the_popup() {
        // Date-input mode is modal: a click anywhere behaves like Esc (back
        // to the preset list), never selecting rows or closing the popup.
        let mut state = make_test_app_state(Vec::new());
        let mut input = crate::TextInput::default();
        input.set("2026".to_string());
        state.active_popup = crate::ActivePopup::FilterPopup {
            selected: 0,
            input_mode: true,
            input,
            input_error: true,
        };
        handle_mouse_click(&mut state, 5, 5);
        assert!(state.show_filter_popup(), "popup must stay open");
        assert!(!state.filter_input_mode(), "input mode must exit");
        assert!(!state.filter_input_error(), "error must clear");
        assert_eq!(
            state.filter_input().map(|i| i.text.as_str()),
            Some(""),
            "typed date must clear on exit"
        );
    }
}
