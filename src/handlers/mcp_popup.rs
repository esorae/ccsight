//! MCP detail-popup helpers — server enumeration, cursor row math, scroll
//! clamping. Used by the keyboard handler (cursor nav) and the popup renderer
//! (rendered server-list order).

use crate::AppState;
use crate::view_model::dashboard::mcp_tool_count;
use crate::view_model::dashboard::{BUILTIN_GROUP_NAME, eco_popup_row_lines, tools_ratio_shown};

/// Row span (1 header row + optional expanded tool rows) of a given server in the MCP
/// tab rendering. Used to keep the cursor visible while navigating with j/k.
fn row_span_of_server(state: &AppState, server: &str) -> usize {
    let rows = if state.mcp_expanded_servers.contains(server) {
        1 + mcp_tool_count(state, server)
    } else {
        1
    };
    rows * eco_popup_row_lines(state)
}

/// Logical row offset (0-origin) of the current MCP cursor within the tab body, counting
/// every server header + each expanded tool row above it.
fn mcp_cursor_row(state: &AppState, servers: &[String]) -> usize {
    let mut row = 0usize;
    for (i, server) in servers.iter().enumerate() {
        if i == state.mcp_selected_server {
            if let Some(t) = state.mcp_selected_tool {
                row += (1 + t) * eco_popup_row_lines(state);
            }
            return row;
        }
        row += row_span_of_server(state, server);
        // The renderer's "── MCP servers ──" divider follows the Built-in group.
        if server == BUILTIN_GROUP_NAME && i + 1 < servers.len() {
            row += 1;
        }
    }
    row
}

/// Pre-group header row count in Tools tab body — must mirror
/// `draw_dashboard_detail_popup`'s active==0 branch (summary, optional
/// ratio line, optional stale legend). Coord-unity: `dashboard_scroll[crate::DashPanel::Ecosystem]` and
/// `mcp_cursor_row(...) + mcp_pre_server_offset(...)` MUST share "row 0";
/// drift causes off-by-N invisibility of the cursor.
fn mcp_pre_server_offset(state: &AppState) -> usize {
    // Delegate the "stale" definition to `McpServerStatus::is_underutilized`
    // — the canonical source-of-truth — so this offset, the legend, the
    // per-row ⚠ marker, and the Tier 3 alert all share one threshold.
    // Reimplementing the check inline (e.g. `> 30`) drifts off-by-one
    // against the legend (`>= 30`) and produces mismatched displays.
    let stale_at = state.stale_reference();
    let any_stale = state
        .mcp_status
        .iter()
        .any(|s| s.is_underutilized(stale_at, 30));
    1 + usize::from(tools_ratio_shown(state)) + usize::from(any_stale)
}

/// Clamp `dashboard_scroll[crate::DashPanel::Ecosystem]` so the MCP cursor stays in the visible
/// body slice (popup inner − 4 pinned header rows). Scroll and cursor
/// share row-0 = summary; servers begin at `pre_server_offset`.
pub(crate) fn adjust_mcp_scroll(state: &mut AppState, servers: &[String]) {
    // The summary (and optional legend) lives in body[0..] and scrolls with the rest.
    let visible_body = state.layout.active_popup_area.map_or(20, |a| {
        use crate::view_model::dashboard::{detail_content_size, ecosystem_body_rows};
        ecosystem_body_rows(detail_content_size(a).1).max(1)
    });
    // mcp_cursor_row returns server-relative (server 0 = row 0); add the pre-server
    // offset (summary + optional legend) so body_cursor matches the rendered slice.
    let body_cursor = mcp_cursor_row(state, servers) + mcp_pre_server_offset(state);
    let row_h = eco_popup_row_lines(state);
    let scroll = &mut state.dashboard_scroll[crate::DashPanel::Ecosystem];
    *scroll = crate::view_model::follow_row(*scroll, body_cursor, row_h, visible_body, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    // The MCP cursor stays inside the visible body: moving past either edge
    // scrolls just far enough, moving within it leaves the scroll alone.
    // In a narrow popup each server takes two lines; the scroll keeps both of
    // the cursor's lines in view, and the cursor row counts them all.
    #[test]
    fn a_two_line_mcp_row_stays_whole_in_view() {
        let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        for i in 0..30 {
            state
                .stats
                .tool_usage
                .insert(format!("mcp__server{i:02}__do"), 1);
        }
        state.layout.active_popup_area = Some(ratatui::layout::Rect::new(0, 0, 40, 12));
        let servers = crate::view_model::dashboard::collect_mcp_servers(&state);
        let visible = 12 - 2 - 4;
        state.mcp_selected_server = 20;
        let top = mcp_cursor_row(&state, &servers);
        assert_eq!(top, 40, "two lines per server above it");
        adjust_mcp_scroll(&mut state, &servers);
        let body = top + mcp_pre_server_offset(&state);
        assert_eq!(
            state.dashboard_scroll[crate::DashPanel::Ecosystem],
            body + 2 - visible
        );
    }

    #[test]
    fn the_mcp_scroll_keeps_the_cursor_in_the_visible_body() {
        let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        for i in 0..30 {
            state
                .stats
                .tool_usage
                .insert(format!("mcp__server{i:02}__do"), 1);
        }
        // Inner height 12 = 10 body rows; 4 of them are pinned headers.
        state.layout.active_popup_area = Some(ratatui::layout::Rect::new(0, 0, 80, 12));
        let servers = crate::view_model::dashboard::collect_mcp_servers(&state);
        let visible = 12 - 2 - 4;
        let body =
            |state: &AppState| mcp_cursor_row(state, &servers) + mcp_pre_server_offset(state);
        let scroll = |state: &AppState| state.dashboard_scroll[crate::DashPanel::Ecosystem];

        state.mcp_selected_server = 20;
        adjust_mcp_scroll(&mut state, &servers);
        assert_eq!(scroll(&state), body(&state) + 1 - visible, "bottom edge");
        let held = scroll(&state);
        state.mcp_selected_server = 19;
        adjust_mcp_scroll(&mut state, &servers);
        assert_eq!(scroll(&state), held, "inside the view: no scroll");
        state.mcp_selected_server = 0;
        adjust_mcp_scroll(&mut state, &servers);
        assert_eq!(scroll(&state), body(&state), "top edge");
    }
}
