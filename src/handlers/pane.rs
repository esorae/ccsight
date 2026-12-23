//! Conversation-pane helpers: open/preview a conversation in a pane, plus
//! text-selection extraction shared by the mouse Up handler and the Session
//! Detail popup.

use crate::AppState;
use crate::state::ConversationPane;
use crate::view_model::session::get_conv_session_file;

pub(crate) fn preview_conversation_in_pane(state: &mut AppState) {
    let saved = state.active_pane_index;
    open_conversation_in_pane(state);
    state.active_pane_index = saved;
}

pub(crate) fn open_conversation_in_pane(state: &mut AppState) {
    if let Some(file_path) = get_conv_session_file(state, state.selected_session) {
        open_path_in_pane(state, &file_path);
    }
}

/// Loads `file_path` into the empty pane, else the active one: it replaces
/// a pane, so a full set of panes does not block it. `false` while another
/// pane is still loading.
pub(crate) fn open_path_in_pane(state: &mut AppState, file_path: &std::path::Path) -> bool {
    if state.panes.iter().any(|p| p.loading) {
        return false;
    }

    let target_idx = state
        .panes
        .iter()
        .position(|p| p.file_path.is_none())
        .unwrap_or_else(|| state.active_pane_index.unwrap_or(0));

    let new_pane = ConversationPane::load_from(file_path);
    if target_idx < state.panes.len() {
        state.panes[target_idx] = new_pane;
    } else {
        state.panes.push(new_pane);
    }

    state.active_pane_index = Some(target_idx);
    state.show_conversation = true;
    true
}

/// Persist pins, surfacing a save failure as a toast: the user curated them,
/// so losing one must not be silent. Saving also takes in pins another ccsight
/// changed, so the Pinned list's cursor is put back on the row it was on.
pub(crate) fn persist_pins(state: &mut AppState) {
    let paths = |state: &AppState| -> Vec<std::path::PathBuf> {
        let entries = state.pins.entries();
        entries.iter().map(|e| e.path.clone()).collect()
    };
    let before = paths(state);
    if let Err(e) = state.pins.save() {
        state.toast(format!("Pin save failed: {e}"));
    }
    if state.conv_list_mode == crate::ConvListMode::Pinned {
        state.selected_session =
            crate::state::follow_selection(&before, state.selected_session, &paths(state));
    }
}

/// Toggle a session's pinned state, persist, and request a redraw.
pub(crate) fn toggle_pin(state: &mut AppState, path: &std::path::Path) {
    state.pins.toggle(path);
    persist_pins(state);
    state.needs_draw = true;
}

/// Resolve a Live session's JSONL path to its indexed `SessionInfo`. Looks in
/// `original_daily_groups` because Live sessions can sit outside the active
/// filter. `None` means the aggregator hasn't picked the file up yet.
pub(crate) fn find_indexed_session_by_path(
    state: &AppState,
    jsonl: &std::path::Path,
) -> Option<crate::aggregator::SessionInfo> {
    state.original_daily_groups.iter().find_map(|g| {
        g.sessions
            .iter()
            .find(|s| s.file_path == jsonl && !s.is_subagent)
            .cloned()
    })
}

/// Open the Session Detail popup for the selected Live session. Live sessions
/// can sit outside the active filter, so it looks up in `original_daily_groups`
/// and hands it to the popup. Returns false (and toasts) when
/// the session isn't indexed yet. Shared by the detail's keyboard and mouse
/// entry points so both behave identically.
pub(crate) fn open_live_session_detail(state: &mut AppState) -> bool {
    let Some(jsonl) =
        crate::view_model::live::live_selected_session(state).and_then(|s| s.jsonl_path.clone())
    else {
        return false;
    };
    if let Some(session) = find_indexed_session_by_path(state, &jsonl) {
        state.active_popup = crate::ActivePopup::Detail(crate::state::DetailPopup {
            session: Some(Box::new(session)),
            ..Default::default()
        });
        true
    } else {
        state.toast("Session not yet indexed; ccsight reloads every 30s");
        false
    }
}

/// Extract text from the rendered terminal buffer for a rectangular mouse
/// selection. When `conv_area` is `Some`, the selection is clamped to that
/// rect (Conversation pane / popup); when `wrap_flags` is also `Some`, the
/// extraction joins wrapped-continuation rows back into single logical lines.
pub(crate) fn extract_selected_text_from_buffer(
    sel: &(u16, u16, u16, u16),
    buffer: &ratatui::buffer::Buffer,
    conv_area: Option<ratatui::layout::Rect>,
    wrap_flags: Option<&[bool]>,
    conv_scroll: usize,
    body_indent: usize,
) -> String {
    let (sc, sr, ec, er) = *sel;
    let buf_area = buffer.area;

    let (start_col, start_row, end_col, end_row) = if (sr, sc) <= (er, ec) {
        (sc, sr, ec, er)
    } else {
        (ec, er, sc, sr)
    };

    let clamp = conv_area.filter(|ca| {
        start_row >= ca.y
            && start_row < ca.y + ca.height
            && start_col >= ca.x
            && start_col < ca.x + ca.width
    });

    let mut lines: Vec<String> = Vec::new();
    let mut line_rows: Vec<u16> = Vec::new();
    for row in start_row..=end_row {
        if row < buf_area.y || row >= buf_area.y + buf_area.height {
            continue;
        }
        if let Some(ca) = clamp
            && (row < ca.y || row >= ca.y + ca.height)
        {
            continue;
        }
        let col_start = if row == start_row {
            start_col
        } else {
            clamp.map_or(buf_area.x, |ca| ca.x)
        };
        let col_end = if row == end_row {
            end_col
        } else {
            clamp.map_or(buf_area.x + buf_area.width - 1, |ca| ca.x + ca.width - 1)
        };

        let mut line = String::new();
        let mut col = col_start;
        let mut skip_next = false;
        while col <= col_end && col < buf_area.x + buf_area.width {
            if skip_next {
                skip_next = false;
                col += 1;
                continue;
            }
            let cell = &buffer[(col, row)];
            let sym = cell.symbol();
            line.push_str(sym);
            if sym
                .chars()
                .next()
                .is_some_and(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) > 1)
            {
                skip_next = true;
            }
            col += 1;
        }
        lines.push(line.trim_end().to_string());
        line_rows.push(row);
    }

    while lines.last().is_some_and(std::string::String::is_empty) {
        lines.pop();
        line_rows.pop();
    }

    // If we have wrap_flags, we are copying from the conversation view — apply the
    // conversation-specific cleanup (strip `▶ ` marker, merge wrapped-continuation rows).
    // For any other clamped selection (e.g., the Session Detail popup), preserve the
    // literal rendered layout so multi-line commands like the resume snippet keep their
    // `\<newline>` continuation intact.
    if let (Some(ca), Some(flags)) = (clamp, wrap_flags)
        && !lines.is_empty()
    {
        let continuation_flags: Vec<bool> = line_rows
            .iter()
            .map(|&row| {
                let flag_idx = conv_scroll + (row - ca.y) as usize;
                flags.get(flag_idx).copied().unwrap_or(false)
            })
            .collect();
        return join_conversation_lines(&lines, &continuation_flags, body_indent);
    }

    lines.join("\n")
}

pub(crate) fn join_conversation_lines(
    lines: &[String],
    wrap_continuation: &[bool],
    body_indent: usize,
) -> String {
    if lines.is_empty() {
        return String::new();
    }

    let strip_prefix = |s: &str| -> String {
        // Drop the draw-layer selection marker first, then up to `body_indent`
        // of the compact body hang-indent — but only the indent itself, so the
        // content's own leading whitespace (e.g. code indentation) survives.
        let s = s
            .strip_prefix("▶ ")
            .or_else(|| s.strip_prefix("  "))
            .unwrap_or(s);
        let trim = s
            .chars()
            .take(body_indent)
            .take_while(|c| *c == ' ')
            .count();
        s[trim..].to_string()
    };

    let mut result = String::new();
    let mut i = 0;

    while i < lines.len() {
        let stripped = strip_prefix(&lines[i]);
        result.push_str(&stripped);

        if i + 1 < lines.len() {
            let next_is_continuation = wrap_continuation.get(i + 1).copied().unwrap_or(false);
            if next_is_continuation {
                let next_stripped = strip_prefix(&lines[i + 1]);
                if !next_stripped.is_empty() {
                    result.push(' ');
                } else {
                    result.push('\n');
                }
            } else {
                result.push('\n');
            }
        }

        i += 1;
    }

    result
}
