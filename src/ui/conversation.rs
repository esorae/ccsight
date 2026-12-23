//! The conversation view: the session list beside it and each pane's messages.

use super::{
    SessionInfo, apply_bg_ranges, bottom_border, compact_expand_key, cost_style_marked,
    draw_scrollbar, first_match_from_day, format_cost, format_cost_marked, live_glyph, model_color,
    pin_marks, record_hint_areas, render_text_with_highlighting,
    render_tool_result_with_highlighting, resolve_match_line, responsive, scroll_arrows, short_age,
    shorten_project, spans_width, theme, truncate_spans,
};
use crate::conversation::is_tool_only_message;
use crate::state::MAX_PANES;
use crate::text::truncate_with_ellipsis;
use crate::view_model::live::live_session_last_activity;
use crate::view_model::resolved_title;
use crate::{AppState, ConversationBlock, ConversationMessage, ConversationPane};
use chrono::Local;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

/// Rows the stacked session list takes: five sessions, two rows each.
pub(super) const CONV_LIST_STACK_H: u16 = 2 + 5 * 2;
/// The least rows a stacked pane gets before the stack scrolls instead.
pub(super) const CONV_PANE_STACK_MIN_H: u16 = 12;

/// The session list over the panes, one under another, kept so the focused
/// one shows; a strip names them when one is off screen. Returns the list's
/// and each pane's rect, `None` when off screen.
pub(super) fn stacked_conversation_layout(
    frame: &mut Frame,
    state: &mut AppState,
    area: Rect,
    with_list: bool,
) -> (Option<Rect>, Vec<Option<Rect>>) {
    let panes = state.panes.len();
    let list_h = if with_list { CONV_LIST_STACK_H } else { 0 };
    let pane_h =
        (area.height.saturating_sub(list_h) / panes.max(1) as u16).max(CONV_PANE_STACK_MIN_H);
    // Sized by `MAX_PANES`, so a new pane limit fails to build until named.
    const NAMES: [&str; MAX_PANES] = ["Pane 1", "Pane 2", "Pane 3", "Pane 4"];
    const SHORT: [&str; MAX_PANES] = ["1", "2", "3", "4"];
    // Stack entries: the list when shown, then every pane.
    let targets: Vec<Option<usize>> = with_list
        .then_some(None)
        .into_iter()
        .chain((0..panes).map(Some))
        .collect();
    let parts: Vec<_> = targets
        .iter()
        .map(|&t| responsive::Part {
            height: if t.is_some() { pane_h } else { list_h },
            panels: vec![responsive::Named {
                full: t.map_or("List", |p| NAMES[p.min(MAX_PANES - 1)]),
                short: t.map_or("L", |p| SHORT[p.min(MAX_PANES - 1)]),
                target: crate::StripTarget::Conversation(t),
            }],
        })
        .collect();
    let (rects, hits) = responsive::stack_panels(
        frame,
        area,
        &parts,
        crate::StripTarget::Conversation(state.active_pane_index),
        parts.len().saturating_sub(1),
        &mut state.stack_start.conversation,
    );
    state.layout.stack_strip = hits;
    let rect_of = |t: Option<usize>| targets.iter().position(|x| *x == t).and_then(|i| rects[i]);
    (
        rect_of(None),
        (0..panes).map(|p| rect_of(Some(p))).collect(),
    )
}

pub(super) fn draw_split_session_list(
    frame: &mut Frame,
    area: Rect,
    state: &mut AppState,
    is_active: bool,
) {
    use ratatui::widgets::{List, ListItem};

    let inner = area.inner(ratatui::layout::Margin::new(1, 1));
    let item_height: usize = 2;

    let border_color = if is_active {
        theme::PRIMARY
    } else {
        theme::BORDER
    };

    struct SessionDisplay {
        file_path: std::path::PathBuf,
        time_or_date: String,
        project_short: String,
        summary: Option<String>,
        is_recent: bool,
        is_pinned: bool,
        is_continued: bool,
    }

    let now = chrono::Utc::now();
    let proj_max_len = area.width.saturating_sub(11) as usize;
    let summary_max_len = area.width.saturating_sub(6) as usize;

    let project_labels = &state.project_labels;
    let label_for = |name: &str| -> String {
        project_labels
            .get(name)
            .cloned()
            .unwrap_or_else(|| shorten_project(name).to_string())
    };
    let (sessions_display, title) = match state.conv_list_mode {
        crate::ConvListMode::Pinned => {
            let pinned: Vec<SessionDisplay> = state
                .pins
                .entries()
                .iter()
                .map(|entry| {
                    state
                        .original_daily_groups
                        .iter()
                        .find_map(|g| {
                            g.sessions
                                .iter()
                                .find(|s| s.file_path == entry.path)
                                .map(|s| SessionDisplay {
                                    file_path: s.file_path.clone(),
                                    time_or_date: g.date.format("%Y-%m-%d").to_string(),
                                    project_short: label_for(&s.project_name),
                                    summary: resolved_title(&state.session_titles, s)
                                        .map(ToString::to_string),
                                    is_recent: false,
                                    is_pinned: true,
                                    is_continued: s.is_continued,
                                })
                        })
                        .unwrap_or_else(|| SessionDisplay {
                            file_path: entry.path.clone(),
                            time_or_date: "????-??-??".to_string(),
                            project_short: "(deleted)".to_string(),
                            summary: None,
                            is_recent: false,
                            is_pinned: true,
                            is_continued: false,
                        })
                })
                .collect();
            let count = pinned.len();
            (pinned, format!(" * Pinned ({count}) "))
        }
        crate::ConvListMode::All => {
            let pins_ref = &state.pins;
            let session_titles = &state.session_titles;
            let all: Vec<SessionDisplay> = state
                .original_daily_groups
                .iter()
                .flat_map(|g| {
                    g.sessions
                        .iter()
                        .filter(|s| !s.is_subagent)
                        .map(move |s| SessionDisplay {
                            file_path: s.file_path.clone(),
                            time_or_date: g.date.format("%Y-%m-%d").to_string(),
                            project_short: label_for(&s.project_name),
                            summary: resolved_title(session_titles, s).map(ToString::to_string),
                            is_recent: false,
                            is_pinned: pins_ref.is_pinned(&s.file_path),
                            is_continued: s.is_continued,
                        })
                })
                .collect();
            let count = all.len();
            (all, format!(" All ({count}) "))
        }
        crate::ConvListMode::Live => {
            // Live list: active sessions first (newest activity), then paused.
            let collect_one = |s: &crate::infrastructure::live_sessions::LiveSession,
                               is_active: bool|
             -> SessionDisplay {
                let cwd_str = s.cwd.to_string_lossy().to_string();
                let summary = s
                    .jsonl_path
                    .as_ref()
                    .and_then(|p| {
                        state.original_daily_groups.iter().find_map(|g| {
                            g.sessions
                                .iter()
                                .find(|sess| sess.file_path == *p)
                                .and_then(|sess| {
                                    resolved_title(&state.session_titles, sess).map(String::from)
                                })
                        })
                    })
                    .or_else(|| s.name.clone());
                let now = chrono::Utc::now();
                let last = live_session_last_activity(state, s, now);
                // The Live tab's glyph, so both lists tell the same story.
                let glyph = live_glyph(s, is_active, last, now).0.trim_end();
                let pinned = s
                    .jsonl_path
                    .as_ref()
                    .is_some_and(|p| state.pins.is_pinned(p));
                // Multi-day flag for the leading `»` / `·` glyph. Same lookup
                // pattern as `render_live_row` so the narrow conv-pane list
                // and the full Live tab agree on the session-span indicator.
                let is_continued = s
                    .jsonl_path
                    .as_ref()
                    .and_then(|target| {
                        state.original_daily_groups.iter().find_map(|g| {
                            g.sessions
                                .iter()
                                .find(|sess| &sess.file_path == target)
                                .map(|sess| sess.is_continued)
                        })
                    })
                    .unwrap_or(false);
                let time_label = format!("{glyph} {}", short_age(state, s, now));
                SessionDisplay {
                    file_path: s.jsonl_path.clone().unwrap_or_default(),
                    time_or_date: time_label,
                    project_short: label_for(&cwd_str),
                    summary,
                    is_recent: is_active && s.is_busy(),
                    is_pinned: pinned,
                    is_continued,
                }
            };
            let active_count = state.live_active.len();
            let paused_count = state.live_paused.len();
            if state.live_view_snapshot_offset > 0 {
                // Rows mirror the Live tab's snapshot: `live_row` indexes it.
                let rows: Vec<SessionDisplay> = state
                    .live_past_sessions
                    .iter()
                    .map(|s| collect_one(s, false))
                    .collect();
                let title = format!(" Live snapshot ({}) ", rows.len());
                (rows, title)
            } else {
                let mut rows: Vec<SessionDisplay> = state
                    .live_active
                    .iter()
                    .map(|s| collect_one(s, true))
                    .collect();
                rows.extend(state.live_paused.iter().map(|s| collect_one(s, false)));
                // Show active + paused split explicitly so the conv-pane count
                // doesn't read as a single number that disagrees with the Live tab
                // header (which counts active only).
                let title = if paused_count > 0 {
                    format!(" Live ({active_count} + {paused_count}) ")
                } else {
                    format!(" Live ({active_count}) ")
                };
                (rows, title)
            }
        }
        crate::ConvListMode::Day => {
            if state.daily_groups.is_empty() {
                let empty = Paragraph::new("No sessions")
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .border_style(Style::default().fg(border_color))
                            .title(Span::styled(
                                " Sessions ",
                                Style::default().fg(theme::PRIMARY),
                            )),
                    )
                    .style(Style::default().fg(theme::LABEL));
                frame.render_widget(empty, area);
                return;
            }
            let group = &state.daily_groups[state.selected_day];
            let sessions: Vec<SessionDisplay> = group
                .sessions
                .iter()
                .filter(|s| !s.is_subagent)
                .map(|s| {
                    let is_recent = (now - s.day_last_timestamp).num_minutes() < 5;
                    SessionDisplay {
                        file_path: s.file_path.clone(),
                        time_or_date: s
                            .day_last_timestamp
                            .with_timezone(&Local)
                            .format("%H:%M")
                            .to_string(),
                        project_short: label_for(&s.project_name),
                        summary: resolved_title(&state.session_titles, s).map(ToString::to_string),
                        is_recent,
                        is_pinned: state.pins.is_pinned(&s.file_path),
                        is_continued: s.is_continued,
                    }
                })
                .collect();
            let date_str = group.date.format("%m-%d").to_string();
            let count = sessions.len();
            (sessions, format!(" {date_str} ({count}) "))
        }
    };

    let items: Vec<ListItem> = sessions_display
        .iter()
        .enumerate()
        .map(|(i, sd)| {
            let is_selected = i == state.selected_session;
            let pane_idx = state
                .panes
                .iter()
                .position(|p| p.file_path.as_deref() == Some(sd.file_path.as_path()));

            let prefix = match (is_selected, pane_idx) {
                (true, Some(idx)) => format!("▶{}", idx + 1),
                (true, None) => "▶ ".to_string(),
                (false, Some(idx)) => format!(" {}", idx + 1),
                (false, None) => "  ".to_string(),
            };

            let proj_display = truncate_with_ellipsis(&sd.project_short, proj_max_len);

            let style = if sd.is_pinned {
                Style::default()
                    .fg(theme::WARNING)
                    .add_modifier(Modifier::BOLD)
            } else if is_selected {
                Style::default()
                    .fg(theme::TEXT_BRIGHT)
                    .add_modifier(Modifier::BOLD)
            } else if pane_idx.is_some() {
                Style::default().fg(theme::WARM)
            } else {
                Style::default().fg(theme::LABEL)
            };

            let time_style = if sd.is_recent {
                Style::default().fg(theme::TIME_RECENT)
            } else {
                Style::default().fg(theme::TIME)
            };

            let state_color = if sd.is_continued {
                theme::PRIMARY
            } else {
                theme::SUCCESS
            };

            let mut line1_spans = vec![Span::styled(prefix, style)];
            line1_spans.extend(pin_marks(
                sd.is_pinned,
                sd.is_continued,
                Style::default()
                    .fg(theme::WARNING)
                    .add_modifier(Modifier::BOLD),
                state_color,
            ));
            line1_spans.push(Span::styled(format!("{} ", sd.time_or_date), time_style));
            line1_spans.push(Span::styled(proj_display, style));
            let line1 = Line::from(line1_spans);

            let (summary_text, summary_color) = sd
                .summary
                .as_deref()
                .map_or(("—", theme::FAINT), |t| (t, theme::TITLE));
            let summary_display = truncate_with_ellipsis(summary_text, summary_max_len);
            let line2 = Line::from(vec![
                Span::raw("   "),
                Span::styled(summary_display, Style::default().fg(summary_color)),
            ]);

            let item = ListItem::new(vec![line1, line2]);
            if is_selected {
                item.style(Style::default().bg(theme::SELECTED_BG))
            } else {
                item
            }
        })
        .collect();

    let help_line = if is_active {
        let mode_label = match state.conv_list_mode {
            crate::ConvListMode::Day => "*",
            crate::ConvListMode::Pinned => "All",
            crate::ConvListMode::All => "Day",
            // Live mode is one-way (entered from Live tab, exited via Esc),
            // so no S-Tab cycle out of it — label is informational only.
            crate::ConvListMode::Live => "Esc",
        };
        if area.width >= 36 {
            let mut spans = vec![
                Span::styled(" ↑↓", Style::default().fg(theme::PRIMARY)),
                Span::styled(":sel ", Style::default().fg(theme::LABEL)),
                Span::styled("Sp", Style::default().fg(theme::PRIMARY)),
                Span::styled(":pin ", Style::default().fg(theme::LABEL)),
                Span::styled("S-Tab", Style::default().fg(theme::PRIMARY)),
                Span::styled(format!(":{mode_label}"), Style::default().fg(theme::LABEL)),
            ];
            if state.conv_list_mode == crate::ConvListMode::Day {
                spans.extend_from_slice(&[
                    Span::styled(" H/L", Style::default().fg(theme::PRIMARY)),
                    Span::styled(":day", Style::default().fg(theme::LABEL)),
                ]);
            }
            Line::from(spans)
        } else {
            Line::from(vec![
                Span::styled(" Sp", Style::default().fg(theme::PRIMARY)),
                Span::styled(":pin ", Style::default().fg(theme::LABEL)),
                Span::styled("S-Tab", Style::default().fg(theme::PRIMARY)),
                Span::styled(format!(":{mode_label}"), Style::default().fg(theme::LABEL)),
            ])
        }
    } else {
        Line::default()
    };
    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .title(Span::styled(title, Style::default().fg(theme::PRIMARY)))
            .title_bottom(help_line.clone()),
    );
    record_hint_areas(&mut state.layout, bottom_border(area), &help_line);

    let mut list_state =
        ratatui::widgets::ListState::default().with_selected(Some(state.selected_session));
    frame.render_stateful_widget(list, area, &mut list_state);
    state.layout.session_list_area = Some((inner, list_state.offset(), item_height));
}

/// Reposition the viewport so selected message `[start, end)` is visible, but
/// only while it's fully off screen — any partial visibility leaves `scroll`
/// put (decoupled cursor/viewport). Off screen, a message taller than the
/// viewport aligns the edge being read toward (top from above, bottom from
/// below); one that fits snaps to its near edge. Caller clamps to `max_scroll`.
pub(super) fn reposition_scroll_for_selection(
    scroll: usize,
    visible_height: usize,
    selected_start: usize,
    selected_end: usize,
) -> usize {
    let in_view = selected_start < scroll + visible_height && selected_end > scroll;
    if in_view {
        return scroll;
    }
    let taller_than_view = selected_end.saturating_sub(selected_start) > visible_height;
    if selected_end <= scroll {
        if taller_than_view {
            selected_end.saturating_sub(visible_height)
        } else {
            selected_start
        }
    } else if selected_start >= scroll + visible_height {
        if taller_than_view {
            selected_start
        } else {
            selected_end.saturating_sub(visible_height)
        }
    } else {
        scroll
    }
}

pub(super) fn scope_day_label(day_first: chrono::DateTime<chrono::Utc>) -> String {
    let day = day_first.with_timezone(&chrono::Local).date_naive();
    if day == chrono::Local::now().date_naive() {
        "today".to_string()
    } else {
        day.format("%m-%d").to_string()
    }
}

/// A loading pane's body: spinner + label, then a bar with the share of the
/// transcript read and its size. Once every byte is read the label turns to
/// "Preparing", since parsing the last batch and building messages remain.
pub(super) fn pane_loading_lines(
    read: u64,
    total: u64,
    tick: usize,
    width: u16,
) -> Vec<Line<'static>> {
    const SPINNER: [char; 6] = ['·', '✢', '✳', '✶', '✻', '✽'];
    let done = total > 0 && read >= total;
    let label = if done {
        "Preparing conversation"
    } else {
        "Loading conversation"
    };
    let mut lines = vec![Line::from(vec![
        Span::styled(
            format!("{} ", SPINNER[(tick / 8) % SPINNER.len()]),
            Style::default().fg(theme::PRIMARY),
        ),
        Span::styled(label, Style::default().fg(theme::TITLE)),
    ])];
    if total == 0 {
        return lines;
    }
    let pct = (read.min(total) as f64 / total as f64 * 100.0) as u64;
    let bar_w = usize::from(width.saturating_sub(8)).min(40);
    let filled = bar_w * pct as usize / 100;
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("━".repeat(filled), Style::default().fg(theme::PRIMARY)),
        Span::styled(
            "─".repeat(bar_w.saturating_sub(filled)),
            Style::default().fg(theme::SEPARATOR),
        ),
        Span::styled(format!(" {pct:>3}%"), Style::default().fg(theme::VALUE)),
    ]));
    lines.push(Line::from(Span::styled(
        format!(
            "{} / {}",
            crate::text::format_bytes(read.min(total)),
            crate::text::format_bytes(total)
        ),
        Style::default().fg(theme::LABEL),
    )));
    lines
}

/// Width of a pane header's `[i]` button.
pub(super) const INFO_BUTTON_W: u16 = 3;

/// The pane's session: the listed day first, else any day, since a pane can
/// show a session the current list does not hold.
fn pane_session<'a>(
    pane: &ConversationPane,
    sessions: &'a [SessionInfo],
    all_groups: &'a [crate::aggregator::DailyGroup],
) -> Option<&'a SessionInfo> {
    let fp = pane.file_path.as_ref()?;
    sessions.iter().find(|s| &s.file_path == fp).or_else(|| {
        all_groups
            .iter()
            .flat_map(|g| g.sessions.iter())
            .find(|s| &s.file_path == fp)
    })
}

fn status_span(is_err: bool) -> Span<'static> {
    if is_err {
        Span::styled(" ✗", Style::default().fg(theme::ERROR))
    } else {
        Span::styled(" ✓", Style::default().fg(theme::SUCCESS))
    }
}

pub(super) fn draw_conversation_pane(
    frame: &mut Frame,
    area: Rect,
    pane: &mut ConversationPane,
    is_active: bool,
    selecting: bool,
    sessions: &[SessionInfo],
    all_groups: &[crate::aggregator::DailyGroup],
    pins_ref: &crate::pins::Pins,
    project_labels: &std::collections::HashMap<String, String>,
    session_titles: &std::collections::HashMap<std::path::PathBuf, String>,
    animation_frame: usize,
    // The Live tab's glyph when a `claude` process holds this session.
    live_mark: Option<(&'static str, Color)>,
) -> (Option<Rect>, Option<Rect>) {
    use ratatui::widgets::Clear;

    frame.render_widget(Clear, area);

    let has_session = pane.file_path.is_some();
    let info_height: u16 = if has_session { 3 } else { 0 };
    let info_area = if has_session {
        Some(Rect {
            x: area.x + 1,
            y: area.y + 1,
            width: area.width.saturating_sub(2),
            height: info_height,
        })
    } else {
        None
    };
    let inner = Rect {
        x: area.x + 1,
        y: area.y + 1 + info_height,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2 + info_height),
    };

    let border_color = if is_active {
        theme::PRIMARY
    } else {
        theme::BORDER
    };

    let draw_block = |frame: &mut Frame, scroll_info: &str, pane: &ConversationPane| {
        let msg_count = pane.message_lines.len();
        let msg_indicator = if msg_count > 0 {
            // Rows carry no time, so the cursor row's time sits here.
            let at = pane
                .message_lines
                .get(pane.selected_message)
                .and_then(|&(_, m)| pane.messages.get(m))
                .and_then(|m| m.timestamp_utc)
                .map(|t| format!(" · {}", t.with_timezone(&Local).format("%H:%M")))
                .unwrap_or_default();
            format!(" msg {}/{}{at} ", pane.selected_message + 1, msg_count)
        } else {
            String::new()
        };
        let session = pane_session(pane, sessions, all_groups);
        let live_span = live_mark.map(|(glyph, color)| {
            Span::styled(
                format!(" {} live", glyph.trim_end()),
                Style::default().fg(color),
            )
        });
        let title = if let Some(s) = session {
            let available = (area.width.saturating_sub(2) as usize)
                .saturating_sub(live_span.as_ref().map_or(0, Span::width));
            let pin = if pins_ref.is_pinned(&s.file_path) {
                "*"
            } else {
                ""
            };
            let proj_owned = project_labels
                .get(&s.project_name)
                .cloned()
                .unwrap_or_else(|| shorten_project(&s.project_name).to_string());
            let proj = proj_owned.as_str();
            let branch = s
                .git_branch
                .as_ref()
                .map(|b| {
                    let name = b.split('/').next_back().unwrap_or(b);
                    format!("#{}", truncate_with_ellipsis(name, 10))
                })
                .unwrap_or_default();
            let model = s
                .day_model()
                .map(|m| format!(" [{}]", crate::aggregator::normalize_model_name(m)))
                .unwrap_or_default();
            let start = s.day_first_timestamp.with_timezone(&chrono::Local);
            let end = s.day_last_timestamp.with_timezone(&chrono::Local);
            let time = format!(" {}–{}", start.format("%H:%M"), end.format("%H:%M"));

            let full = format!(" {pin}{proj}{branch}{time}{model} ");
            let mid = format!(" {pin}{proj}{branch}{model} ");
            let short = format!(" {pin}{proj}{branch} ");
            let minimal = format!(" {pin}{proj} ");

            if unicode_width::UnicodeWidthStr::width(full.as_str()) <= available {
                full
            } else if unicode_width::UnicodeWidthStr::width(mid.as_str()) <= available {
                mid
            } else if unicode_width::UnicodeWidthStr::width(short.as_str()) <= available {
                short
            } else {
                minimal
            }
        } else {
            String::new()
        };
        let bottom_text = if scroll_info.is_empty() {
            msg_indicator.trim().to_string()
        } else if msg_indicator.is_empty() {
            scroll_info.to_string()
        } else {
            format!("{} · {}", msg_indicator.trim(), scroll_info.trim())
        };
        let title_line: Line = live_span
            .into_iter()
            .chain(std::iter::once(Span::styled(
                title,
                Style::default().fg(theme::PRIMARY),
            )))
            .collect::<Vec<_>>()
            .into();
        let block = Block::default()
            .borders(Borders::ALL)
            .title(title_line)
            .title_bottom(Line::from(Span::styled(
                bottom_text,
                Style::default().fg(theme::LABEL),
            )))
            .border_style(Style::default().fg(if pane.search_mode {
                theme::WARM
            } else {
                border_color
            }));
        frame.render_widget(block, area);
    };

    if pane.messages.is_empty() {
        if pane.loading {
            // Centered on the whole pane body: the info rows are still empty.
            let body = Rect {
                x: area.x + 1,
                y: area.y + 1,
                width: area.width.saturating_sub(2),
                height: area.height.saturating_sub(2),
            };
            let read = pane.load_read.load(std::sync::atomic::Ordering::Relaxed);
            let lines = pane_loading_lines(read, pane.load_total, animation_frame, body.width);
            let top = body.height.saturating_sub(lines.len() as u16) / 2;
            let rect = Rect {
                y: body.y + top,
                height: body.height.saturating_sub(top),
                ..body
            };
            frame.render_widget(
                Paragraph::new(lines).alignment(ratatui::layout::Alignment::Center),
                rect,
            );
            draw_block(frame, "", pane);
        } else if pane.file_path.is_none() {
            let hint = Paragraph::new("Select a session (Enter)")
                .style(Style::default().fg(theme::PLACEHOLDER))
                .alignment(ratatui::layout::Alignment::Center);
            let centered_area = Rect {
                x: inner.x,
                y: inner.y + inner.height / 2,
                width: inner.width,
                height: 1,
            };
            frame.render_widget(hint, centered_area);
            draw_block(frame, "", pane);
        } else {
            let empty =
                Paragraph::new("No messages found").style(Style::default().fg(theme::PLACEHOLDER));
            frame.render_widget(empty, inner);
            draw_block(frame, "", pane);
        }
        return (None, None);
    }

    if pane.last_width != Some(inner.width) {
        pane.rendered = None;
        pane.last_width = Some(inner.width);
    }

    // Matches live on the LOGICAL messages (not rendered lines), so they
    // can be recomputed before layout — required for peek below, which
    // must mutate `expanded` before the render signature is taken.
    if pane.search_mode {
        pane.update_search_matches();
    }
    if pane.pending_search_scroll
        && !pane.messages.is_empty()
        && let Some(day) = pane.search_seed_day.take()
        && let Some(i) = first_match_from_day(&pane.messages, &pane.search_matches, day)
    {
        pane.search_current = i;
    }
    // Peek: auto-expand the row holding the current match (for tool runs
    // that's the group head, not the matched message itself); collapse the
    // previous peek unless the user expanded it themselves.
    if pane.pending_search_scroll
        && let Some(&(m, _)) = pane.search_matches.get(pane.search_current)
    {
        let key = compact_expand_key(&pane.messages, m);
        if pane.peek_expanded != Some(key)
            && let Some(prev) = pane.peek_expanded.take()
        {
            pane.expanded.remove(&prev);
        }
        if pane.compact && !pane.expanded.contains(&key) {
            pane.expanded.insert(key);
            pane.peek_expanded = Some(key);
        }
    }

    let focused_msg_idx = pane
        .message_lines
        .get(pane.selected_message)
        .map(|&(_, idx)| idx);

    // Re-render when any input to the line layout changes: compact mode, the
    // expanded set, and — only in full mode — the focused message (which draws a
    // highlight baked into the lines). Compact mode highlights the cursor at draw
    // time from `message_lines`, so focus changes there need no relayout. Width
    // changes already null `rendered`.
    let render_sig = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        pane.compact.hash(&mut h);
        if !pane.compact {
            focused_msg_idx.hash(&mut h);
        }
        let mut exp: Vec<usize> = pane.expanded.iter().copied().collect();
        exp.sort_unstable();
        exp.hash(&mut h);
        h.finish()
    };
    let needs_rerender = pane.rendered.is_none() || pane.rendered_sig != render_sig;

    if needs_rerender {
        let rendered = if pane.compact {
            render_compact_lines(&pane.messages, inner.width, &pane.expanded)
        } else {
            render_conversation_lines(&pane.messages, inner.width, focused_msg_idx)
        };
        pane.message_lines = rendered.1.clone();
        pane.rendered = Some((rendered.0, rendered.1, rendered.2));
        pane.rendered_sig = render_sig;

        if let Some(ref saved_ts) = pane.focused_timestamp.take()
            && let Some(msg_idx) = pane
                .messages
                .iter()
                .position(|m| m.timestamp.as_ref() == Some(saved_ts))
            && let Some(line_idx) = pane
                .message_lines
                .iter()
                .position(|&(_, idx)| idx == msg_idx)
        {
            pane.selected_message = line_idx;
        }
    }

    let Some(cached) = pane.rendered.as_ref() else {
        return (None, None);
    };

    let search_bar_height = if pane.search_mode { 1 } else { 0 };
    let content_height = inner.height.saturating_sub(search_bar_height);
    let content_area = Rect {
        height: content_height,
        ..inner
    };
    let search_area = Rect {
        y: inner.y + content_height,
        height: search_bar_height,
        ..inner
    };

    let visible_height = content_area.height as usize;
    pane.last_visible_height = Some(visible_height);
    let total_lines = cached.0.len();
    let max_scroll = total_lines.saturating_sub(visible_height);
    let msg_count = pane.message_lines.len();

    if msg_count > 0 && (pane.selected_message == usize::MAX || pane.selected_message >= msg_count)
    {
        pane.selected_message = msg_count - 1;
    }

    // Deferred match jump: center the line holding the current occurrence
    // (only the draw fn knows line layout + viewport height). Waits until
    // matches exist so an async-loading pane keeps the flag armed. Runs
    // BEFORE the selection range is derived so `reposition` sees the match
    // row, not a stale cursor that would drag the viewport back.
    if pane.pending_search_scroll
        && let Some(&(m, k)) = pane.search_matches.get(pane.search_current)
    {
        pane.pending_search_scroll = false;
        if let Some(row) = pane.message_lines.iter().rposition(|&(_, idx)| idx <= m) {
            pane.selected_message = row;
        }
        let query_lower_jump = pane.search_input.text.to_lowercase();
        if let Some((line, _)) = resolve_match_line(
            &cached.0,
            &pane.message_lines,
            total_lines,
            m,
            k,
            &query_lower_jump,
        ) {
            pane.scroll = line.saturating_sub(visible_height / 2).min(max_scroll);
        }
    }

    let selected_msg_idx = pane.selected_message;
    let selected_start = pane
        .message_lines
        .get(selected_msg_idx)
        .map_or(0, |&(line, _)| line);
    let selected_end = pane
        .message_lines
        .get(selected_msg_idx + 1)
        .map_or(total_lines, |&(line, _)| line);

    if std::mem::take(&mut pane.follow_tail) {
        pane.scroll = max_scroll;
    } else if pane.scroll == usize::MAX {
        if let Some(&(last_pos, _)) = cached.1.last() {
            pane.scroll = last_pos.min(max_scroll);
        } else {
            pane.scroll = max_scroll;
        }
    } else if pane.scroll > max_scroll {
        pane.scroll = max_scroll;
    }

    if !selecting {
        pane.scroll = reposition_scroll_for_selection(
            pane.scroll,
            visible_height,
            selected_start,
            selected_end,
        );
    }

    pane.scroll = pane.scroll.min(max_scroll);
    let scroll = pane.scroll;

    // Highlights derive from matches, so they die with the search (Esc
    // clears matches) instead of lingering while the bar is closed.
    let query_lower = if pane.search_matches.is_empty() {
        String::new()
    } else {
        pane.search_input.text.to_lowercase()
    };
    // Rendered position of the current occurrence: (line, occ-in-line).
    let current_hl: Option<(usize, usize)> = if query_lower.is_empty() {
        None
    } else {
        pane.search_matches
            .get(pane.search_current)
            .and_then(|&(m, k)| {
                resolve_match_line(
                    &cached.0,
                    &pane.message_lines,
                    total_lines,
                    m,
                    k,
                    &query_lower,
                )
            })
            .and_then(|(line, occ)| occ.map(|o| (line, o)))
    };

    let visible_lines: Vec<Line> = cached
        .0
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible_height)
        .map(|(line_idx, line)| {
            let is_selected = line_idx >= selected_start && line_idx < selected_end;

            let mut spans: Vec<Span> = Vec::with_capacity(line.spans.len() + 1);
            if is_selected && line_idx == selected_start {
                spans.push(Span::styled("▶ ", Style::default().fg(theme::PRIMARY)));
            } else {
                spans.push(Span::styled("  ", Style::default()));
            }
            let ranges = if query_lower.is_empty() {
                Vec::new()
            } else {
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                crate::text::query_char_ranges(&text, &query_lower)
            };
            if ranges.is_empty() {
                spans.extend(line.spans.iter().cloned());
            } else {
                let strong = current_hl.and_then(|(l, o)| (l == line_idx).then_some(o));
                spans.extend(apply_bg_ranges(&line.spans, &ranges, strong));
            }
            Line::from(spans)
        })
        .collect();
    let paragraph = Paragraph::new(visible_lines);
    frame.render_widget(paragraph, content_area);

    if search_bar_height > 0 {
        let counter = if pane.search_input.text.is_empty() {
            String::new()
        } else if pane.search_matches.is_empty() {
            "  0/0".to_string()
        } else {
            format!(
                "  {}/{}",
                pane.search_current + 1,
                pane.search_matches.len()
            )
        };
        // Reverse-video query = "selected" (VS Code find widget): the next
        // typed char replaces the restored text wholesale.
        let query_style = if pane.search_select_all {
            Style::default().fg(theme::TEXT_BRIGHT).bg(theme::WARM)
        } else {
            Style::default().fg(theme::WARM)
        };
        let mut spans = pane.search_input.render_spans(
            "/",
            query_style,
            Style::default().fg(theme::TEXT_BRIGHT).bg(theme::PRIMARY),
        );
        spans.push(Span::styled(counter, Style::default().fg(theme::PRIMARY)));
        spans.push(Span::styled(
            "  Enter: next  ⇧Enter: prev  Esc: close",
            Style::default().fg(theme::LABEL),
        ));
        frame.render_widget(Paragraph::new(Line::from(spans)), search_area);
    }

    let mut info_button = None;
    let can_scroll_up = scroll > 0;
    let can_scroll_down = scroll < max_scroll;
    let scroll_indicator = scroll_arrows(can_scroll_up, can_scroll_down, "", " ");
    // Named, because the bar beside it is also `n/m`: a message index next to
    // a line offset reads as two of the same thing.
    let scroll_info = format!(
        " {}line {}/{} ",
        scroll_indicator,
        scroll + 1,
        max_scroll.max(1) + 1
    );
    draw_block(frame, &scroll_info, pane);

    let scrollbar_area = Rect {
        y: area.y + info_height,
        height: area.height.saturating_sub(info_height),
        ..area
    };
    draw_scrollbar(frame, scrollbar_area, scroll, total_lines, visible_height);

    if let Some(info_rect) = info_area
        && let Some(session) = pane_session(pane, sessions, all_groups)
    {
        let calculator = crate::aggregator::CostCalculator::global();
        // Use day_first, not session_first — for continued sessions the
        // session_first can predate the displayed day by weeks, which would
        // turn a single-day range like 00:00–09:47 into a multi-hundred-hour
        // duration that misrepresents activity for the day.
        let duration_mins = session.day_duration_mins();
        let dur = crate::text::format_duration_mins(duration_mins);
        let subagents = crate::aggregator::day_subagent_spend(session, all_groups);
        let work_tokens = session.work_tokens() + subagents.work_tokens;
        let cost: f64 = session.cost(calculator) + subagents.cost;
        let unpriced = session.has_unpriced_model(calculator) || subagents.unpriced;

        let summary = resolved_title(session_titles, session).unwrap_or("—");
        // Reserve 4 cells at the right edge for the [i] button (3) +
        // 1 spacer; keep summary inside the remaining width.
        let info_btn_width = usize::from(INFO_BUTTON_W);
        let summary_max = info_rect
            .width
            .saturating_sub(2 + info_btn_width as u16 + 1) as usize;
        let summary_display = truncate_with_ellipsis(summary, summary_max);

        let summary_w = unicode_width::UnicodeWidthStr::width(summary_display.as_str()) + 1;
        let pad = (info_rect.width as usize).saturating_sub(summary_w + info_btn_width);
        let line1 = Line::from(vec![
            Span::styled(
                format!(" {summary_display}"),
                Style::default().fg(theme::TEXT_BRIGHT),
            ),
            Span::raw(" ".repeat(pad)),
            Span::styled("[i]", Style::default().fg(theme::PRIMARY)),
        ]);

        let id = crate::infrastructure::session_id(&session.file_path);
        let short_id: String = if id.is_empty() { "-".to_string() } else { id }
            .chars()
            .take(8)
            .collect();

        // Duration, tokens and cost are this day's slice; naming the day (and
        // the lifetime total when the session spans several) keeps a
        // continued session from reading as if it cost only today's share.
        let day_label = scope_day_label(session.day_first_timestamp);
        let cumulative =
            crate::aggregator::compute_session_cumulative(&session.file_path, all_groups);
        let (all_days_cost, all_days_unpriced) = cumulative.cost_with_subagents();
        let all_days = (cumulative.days > 1).then(|| {
            format!(
                "  Σ{}d {}",
                cumulative.days,
                format_cost_marked(all_days_cost, all_days_unpriced, 0)
            )
        });
        let mut line2_spans: Vec<Span> = vec![
            Span::styled(format!(" {day_label}"), Style::default().fg(theme::ACCENT)),
            Span::styled(format!(" {dur}"), Style::default().fg(theme::TIME)),
            Span::styled(
                format!("  {}", crate::format_number(work_tokens)),
                Style::default().fg(theme::TOKENS),
            ),
            Span::styled(
                format!("  {}", format_cost_marked(cost, unpriced, 0)),
                cost_style_marked(cost, unpriced),
            ),
        ];
        if let Some(all_days) = &all_days {
            // A lower-bound total reads as a warning, as every marked cost does.
            let color = if all_days_unpriced {
                theme::WARNING
            } else {
                theme::META
            };
            line2_spans.push(Span::styled(all_days.clone(), Style::default().fg(color)));
        }
        line2_spans.push(Span::styled(
            format!("  {short_id}"),
            Style::default().fg(theme::SESSION_ID),
        ));
        if !session.day_tool_usage.is_empty() {
            let mut tools: Vec<_> = session.day_tool_usage.iter().collect();
            // Tiebreaker: alphabetical by name (HashMap iteration order
            // is randomized, so tied counts would shuffle per frame).
            tools.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            // Width budget must measure the SAME string the row renders —
            // the unpriced mark is one column wider than the plain form, and
            // an underestimate lets the tool list overrun the pane.
            let prefix_width = day_label.chars().count()
                + 1
                + all_days.as_deref().map_or(0, |s| s.chars().count())
                + dur.len()
                + crate::format_number(work_tokens).len()
                + format_cost_marked(cost, unpriced, 0).len()
                + short_id.len()
                + 10;
            let max_width = info_rect.width.saturating_sub(2) as usize;
            let mut used = prefix_width;
            line2_spans.push(Span::raw("  "));
            for (name, count) in tools.iter().take(6) {
                let part = format!("{name}({count}) ");
                if used + part.len() > max_width {
                    break;
                }
                used += part.len();
                line2_spans.push(Span::styled(part, Style::default().fg(theme::LABEL)));
            }
        }
        let line2 = Line::from(line2_spans);

        let sep_color = if is_active {
            theme::PRIMARY
        } else {
            theme::BORDER
        };
        let separator = Line::from(Span::styled(
            "─".repeat(info_rect.width as usize),
            Style::default().fg(sep_color),
        ));

        let info_paragraph = Paragraph::new(vec![line1, line2, separator]);
        frame.render_widget(info_paragraph, info_rect);
        info_button = Some(Rect {
            x: info_rect.right().saturating_sub(INFO_BUTTON_W),
            width: INFO_BUTTON_W.min(info_rect.width),
            height: 1,
            ..info_rect
        });
    }

    (Some(content_area), info_button)
}

/// Drops whole messages off the front until at most `max` lines remain,
/// always keeping the last message. One drain, so a long conversation does
/// not shift the buffer once per dropped message.
pub(super) fn trim_front_messages(
    lines: &mut Vec<Line<'static>>,
    wrap_flags: &mut Vec<bool>,
    positions: &mut Vec<(usize, usize)>,
    max: usize,
) {
    let total = lines.len();
    let last = positions.len().saturating_sub(1);
    let keep = positions[..last]
        .iter()
        .position(|&(line, _)| total - line <= max)
        .unwrap_or(last);
    let Some(&(cut, _)) = positions.get(keep) else {
        return;
    };
    if keep == 0 {
        return;
    }
    lines.drain(..cut);
    wrap_flags.drain(..cut);
    positions.drain(..keep);
    for pos in positions.iter_mut() {
        pos.0 -= cut;
    }
}

pub(super) fn render_conversation_lines(
    messages: &[ConversationMessage],
    width: u16,
    focused_msg_idx: Option<usize>,
) -> (Vec<Line<'static>>, Vec<(usize, usize)>, Vec<bool>) {
    use crate::text::wrap_text_with_continuation;

    const MAX_TOTAL_LINES: usize = 10000;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut wrap_flags: Vec<bool> = Vec::new();
    let mut message_positions: Vec<(usize, usize)> = Vec::new();
    let content_width = width.saturating_sub(3) as usize;
    let line_max_width = width.saturating_sub(3) as usize;
    let mut i = 0;

    macro_rules! push_line {
        ($line:expr) => {{
            lines.push($line);
            wrap_flags.push(false);
        }};
    }

    while i < messages.len() {
        // Anchor the rendered window to the end of the conversation: drop the
        // earliest messages, not the latest exchange. Trimming only at twice the
        // cap keeps memory bounded while each trim stays amortized O(1) per line.
        if lines.len() > 2 * MAX_TOTAL_LINES {
            trim_front_messages(
                &mut lines,
                &mut wrap_flags,
                &mut message_positions,
                MAX_TOTAL_LINES,
            );
        }
        let msg = &messages[i];

        if is_tool_only_message(msg) {
            let group_start = i;
            let mut tool_uses: Vec<(&str, &str)> = Vec::new();
            let mut tool_results: Vec<(&str, bool)> = Vec::new();

            while i < messages.len() && is_tool_only_message(&messages[i]) {
                for block in &messages[i].blocks {
                    match block {
                        ConversationBlock::ToolUse {
                            name,
                            input_summary,
                            ..
                        } => {
                            tool_uses.push((name.as_str(), input_summary.as_str()));
                        }
                        ConversationBlock::ToolResult {
                            content, is_error, ..
                        } => {
                            tool_results.push((content.as_str(), *is_error));
                        }
                        _ => {}
                    }
                }
                i += 1;
            }

            message_positions.push((lines.len(), group_start));

            let is_focused = focused_msg_idx == Some(group_start);
            if is_focused {
                push_line!(Line::from(vec![
                    Span::styled("🔧 ", Style::default()),
                    Span::styled(
                        format!("[Tools: {} calls] ", tool_uses.len()),
                        Style::default().fg(theme::PRIMARY).bold(),
                    ),
                    Span::styled("▼", Style::default().fg(theme::META)),
                ]));
                push_line!(Line::from(""));

                for (idx, (name, summary)) in tool_uses.iter().enumerate() {
                    let result_status = tool_results
                        .get(idx)
                        .map_or_else(|| Span::raw(""), |(_, is_err)| status_span(*is_err));

                    let display = if summary.is_empty() {
                        format!("  {} {}", name, "")
                    } else {
                        format!("  {name} {}", truncate_with_ellipsis(summary, 50))
                    };
                    push_line!(Line::from(truncate_spans(
                        vec![
                            Span::styled(display, Style::default().fg(theme::PRIMARY)),
                            result_status,
                        ],
                        line_max_width
                    )));
                }
                push_line!(Line::from(""));
            } else {
                let mut tool_order: Vec<(&str, usize)> = Vec::new();
                for (name, _) in &tool_uses {
                    if let Some(entry) = tool_order.iter_mut().find(|(n, _)| n == name) {
                        entry.1 += 1;
                    } else {
                        tool_order.push((name, 1));
                    }
                }
                let summary: Vec<String> = tool_order
                    .iter()
                    .map(|(name, count)| {
                        if *count > 1 {
                            format!("{name}×{count}")
                        } else {
                            name.to_string()
                        }
                    })
                    .collect();

                let has_error = tool_results.iter().any(|(_, is_err)| *is_err);
                let status_icon = if has_error { "⚠" } else { "✓" };
                let status_color = if has_error {
                    theme::WARNING
                } else {
                    theme::SUCCESS
                };

                push_line!(Line::from(truncate_spans(
                    vec![
                        Span::styled("🔧 ", Style::default()),
                        Span::styled(
                            format!("[{}] ", summary.join(", ")),
                            Style::default().fg(theme::PRIMARY),
                        ),
                        Span::styled(status_icon, Style::default().fg(status_color)),
                        Span::styled(" ▶", Style::default().fg(theme::META)),
                    ],
                    line_max_width
                )));
            }

            push_line!(Line::from(Span::styled(
                "─".repeat(line_max_width),
                Style::default().fg(theme::SEPARATOR),
            )));
            continue;
        }

        message_positions.push((lines.len(), i));
        let (role_style, role_icon) = match msg.role.as_str() {
            "user" => (Style::default().fg(theme::SUCCESS).bold(), "👤"),
            "recap" => (Style::default().fg(theme::WARM).bold(), "📝"),
            "meta" => (Style::default().fg(theme::META).bold(), "⚙"),
            _ => (Style::default().fg(theme::LABEL).bold(), "🤖"),
        };

        let mut header_spans = vec![
            Span::raw(role_icon.to_string()),
            Span::raw(" "),
            Span::styled(msg.role.to_uppercase(), role_style),
        ];

        if let Some(ref ts) = msg.timestamp {
            header_spans.push(Span::styled(
                format!("  {ts}"),
                Style::default().fg(theme::TIME),
            ));
        }

        if let Some(ref model) = msg.model {
            header_spans.push(Span::styled(
                format!("  [{}]", crate::aggregator::normalize_model_name(model)),
                Style::default().fg(model_color(model)),
            ));
        }

        // Per-turn response latency = gap from the entry that prompted it: a
        // typed prompt, an injected note or a compaction recap. Goes BEFORE tokens so the eye picks up "how long did
        // this turn take" before parsing through cache numbers. Only
        // meaningful for assistant turns; user turns include the human's
        // thinking time which doesn't belong on the row.
        if msg.role == "assistant"
            && let Some(this_ts) = msg.timestamp_utc
        {
            let prev_user_ts = messages
                .iter()
                .take(i)
                .rev()
                .find(|m| matches!(m.role.as_str(), "user" | "meta" | "recap"))
                .and_then(|m| m.timestamp_utc);
            if let Some(prev_ts) = prev_user_ts {
                let gap = (this_ts - prev_ts).num_seconds();
                if gap > 0 {
                    let label = if gap < 60 {
                        format!("{gap}s")
                    } else if gap < 3600 {
                        format!("{}m{:02}s", gap / 60, gap % 60)
                    } else {
                        format!("{}h{}m", gap / 3600, (gap % 3600) / 60)
                    };
                    header_spans.push(Span::styled(
                        format!("  Δ{label}"),
                        Style::default().fg(theme::TIME),
                    ));
                }
            }
        }

        // Per-turn cost over every billed attempt. Skipped when any attempt
        // is unpriced or the sum is zero. Position:
        // `seconds → $ → tokens` so cost sits next to its latency.
        if let Some(cost) = msg
            .billed
            .iter()
            .map(|(key, usage)| {
                crate::aggregator::CostCalculator::global().calculate_cost(usage, Some(key))
            })
            .sum::<Option<f64>>()
            && cost > 0.0
        {
            // `calculate_cost` returned a figure, so the model is priced.
            header_spans.push(Span::styled(
                format!("  {}", format_cost(cost, 2)),
                cost_style_marked(cost, false),
            ));
        }

        if let Some((input, output)) = msg.tokens
            && (input > 0 || output > 0)
        {
            // Compact (in:1 out:822) reads as "you sent 1 token" which is a
            // misleading impression of Claude Code's prompt-cache-heavy
            // traffic. When there's pane width to spare, append the cache
            // creation / read split so the reader can attribute the cost.
            let mut text = format!(
                "  in:{} out:{}",
                crate::format_number(input),
                crate::format_number(output)
            );
            if line_max_width >= 90
                && let Some(usage) =
                    msg.billed
                        .iter()
                        .map(|(_, t)| t)
                        .cloned()
                        .reduce(|mut a, b| {
                            a.merge(&b);
                            a
                        })
            {
                if usage.cache_creation_tokens > 0 {
                    text.push_str(&format!(
                        " cw:{}",
                        crate::format_number(usage.cache_creation_tokens)
                    ));
                }
                if usage.cache_read_tokens > 0 {
                    text.push_str(&format!(
                        " cr:{}",
                        crate::format_number(usage.cache_read_tokens)
                    ));
                }
            }
            header_spans.push(Span::styled(text, Style::default().fg(theme::PRIMARY)));
        }

        push_line!(Line::from(truncate_spans(header_spans, line_max_width)));
        push_line!(Line::from(""));

        let mut line_count: usize = 0;
        let max_lines: usize = 100;
        let cut_marker = || {
            Line::from(Span::styled(
                format!("  … message continues past {max_lines} lines"),
                Style::default().fg(theme::PLACEHOLDER),
            ))
        };

        'blocks: for block in &msg.blocks {
            if line_count >= max_lines {
                push_line!(cut_marker());
                break;
            }

            match block {
                ConversationBlock::Text(text) => {
                    // One line past the cap tells a cut text from one that fits.
                    let (hl_lines, hl_flags) = render_text_with_highlighting(
                        text,
                        content_width,
                        (max_lines + 1).saturating_sub(line_count),
                    );
                    for (hl_line, flag) in hl_lines.into_iter().zip(hl_flags) {
                        if line_count >= max_lines {
                            push_line!(cut_marker());
                            break 'blocks;
                        }
                        lines.push(hl_line);
                        wrap_flags.push(flag);
                        line_count += 1;
                    }
                }
                ConversationBlock::Thinking(thinking) => {
                    let char_count = thinking.chars().count();
                    let header = format!("💭 Thinking ({char_count} chars)");
                    push_line!(Line::from(Span::styled(
                        header,
                        Style::default()
                            .fg(theme::THINKING)
                            .add_modifier(Modifier::ITALIC),
                    )));
                    line_count += 1;

                    let max_thinking_lines = 8;
                    let truncated: String = thinking.chars().take(500).collect();
                    let display = if char_count > 500 {
                        format!("{truncated}...")
                    } else {
                        truncated
                    };

                    let (wrapped, wflags) = wrap_text_with_continuation(&display, content_width);
                    for (wrapped_line, flag) in
                        wrapped.into_iter().zip(wflags).take(max_thinking_lines)
                    {
                        if line_count >= max_lines {
                            break;
                        }
                        lines.push(Line::from(Span::styled(
                            format!("  {wrapped_line}"),
                            Style::default().fg(theme::LABEL),
                        )));
                        wrap_flags.push(flag);
                        line_count += 1;
                    }
                }
                ConversationBlock::ToolUse {
                    name,
                    input_summary,
                    ..
                } => {
                    let tool_line = if input_summary.is_empty() {
                        format!("  [Tool] {name}")
                    } else {
                        format!("  [Tool] {name}: {input_summary}")
                    };
                    let (wrapped, wflags) =
                        wrap_text_with_continuation(&tool_line, content_width + 2);
                    for (wrapped_line, flag) in wrapped.into_iter().zip(wflags).take(2) {
                        lines.push(Line::from(Span::styled(
                            wrapped_line,
                            Style::default().fg(theme::PRIMARY),
                        )));
                        wrap_flags.push(flag);
                        line_count += 1;
                    }
                }
                ConversationBlock::ToolResult {
                    content, is_error, ..
                } => {
                    let result_style = if *is_error {
                        Style::default().fg(theme::ERROR)
                    } else {
                        Style::default().fg(theme::SUCCESS)
                    };
                    let prefix = if *is_error { "  [Error]" } else { "  [Result]" };
                    push_line!(Line::from(Span::styled(prefix.to_string(), result_style)));
                    line_count += 1;

                    let (result_lines, result_flags) =
                        render_tool_result_with_highlighting(content, content_width);
                    for (rl, flag) in result_lines.into_iter().zip(result_flags) {
                        if line_count >= max_lines {
                            break;
                        }
                        lines.push(rl);
                        wrap_flags.push(flag);
                        line_count += 1;
                    }
                }
            }
        }

        push_line!(Line::from(Span::styled(
            "─".repeat(width.saturating_sub(2) as usize),
            Style::default().fg(theme::SEPARATOR),
        )));
        i += 1;
    }

    trim_front_messages(
        &mut lines,
        &mut wrap_flags,
        &mut message_positions,
        MAX_TOTAL_LINES,
    );

    // If messages above the window were dropped, prepend a placeholder so
    // the user can see how many preceding messages are not shown.
    if let Some(&(_, first_kept_msg)) = message_positions.first()
        && first_kept_msg > 0
    {
        lines.insert(
            0,
            Line::from(Span::styled(
                format!("... ({first_kept_msg} earlier messages)"),
                Style::default().fg(theme::PLACEHOLDER),
            )),
        );
        wrap_flags.insert(0, false);
        for pos in &mut message_positions {
            pos.0 += 1;
        }
    }

    (lines, message_positions, wrap_flags)
}

/// One-line gist of a message for the compact view: first non-empty text,
/// else the tool calls, else thinking / tool-result markers. Whitespace is
/// collapsed so the result is always a single line.
pub(super) fn compact_message_summary(msg: &ConversationMessage) -> String {
    for b in &msg.blocks {
        if let ConversationBlock::Text(t) = b {
            let one = t.split_whitespace().collect::<Vec<_>>().join(" ");
            if !one.is_empty() {
                return one;
            }
        }
    }
    let tools: Vec<String> = msg
        .blocks
        .iter()
        .filter_map(|b| match b {
            ConversationBlock::ToolUse {
                name,
                input_summary,
                ..
            } if input_summary.is_empty() => Some(name.clone()),
            ConversationBlock::ToolUse {
                name,
                input_summary,
                ..
            } => Some(format!("{name} {input_summary}")),
            _ => None,
        })
        .collect();
    if !tools.is_empty() {
        return format!("⚙ {}", tools.join(" · "));
    }
    if matches!(msg.blocks.first(), Some(ConversationBlock::Thinking(_))) {
        return "💭 thinking".to_string();
    }
    for b in &msg.blocks {
        if let ConversationBlock::ToolResult { content, .. } = b {
            let one = content.split_whitespace().collect::<Vec<_>>().join(" ");
            return format!("↳ {one}");
        }
    }
    String::new()
}

/// Each tool call's name and when it was made, by call id: a result names
/// its call and how long it ran, though the two sit in different messages.
pub(super) type ToolCalls<'a> =
    std::collections::HashMap<&'a str, (&'a str, Option<chrono::DateTime<chrono::Utc>>)>;

pub(super) fn tool_calls_by_id(messages: &[ConversationMessage]) -> ToolCalls<'_> {
    messages
        .iter()
        .flat_map(|m| m.blocks.iter().map(move |b| (m, b)))
        .filter_map(|(m, b)| match b {
            ConversationBlock::ToolUse { id, name, .. } if !id.is_empty() => {
                Some((id.as_str(), (name.as_str(), m.timestamp_utc)))
            }
            _ => None,
        })
        .collect()
}

/// `0.4s`, `12.3s`, `2m05s`: how long a tool call took to answer.
pub(super) fn format_elapsed(d: chrono::Duration) -> String {
    let ms = d.num_milliseconds().max(0);
    if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format!("{}m{:02}s", ms / 60_000, ms / 1000 % 60)
    }
}

/// Lines of `text` without its leading / trailing blank lines, and with each
/// run of blank lines folded to one: the expanded view spends no rows on gaps.
pub(super) fn tidy_lines(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for line in text.lines() {
        let blank = line.trim().is_empty();
        if blank && out.last().is_none_or(|l| l.trim().is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out
}

/// `source` wrapped to `width` with its leading indentation kept on every
/// piece: code in a tool's output reads by its indentation, which the shared
/// wrapper drops. A tab counts as four columns; at most half the width goes
/// to indentation, so a deeply nested line still has room.
pub(super) fn wrap_keeping_indent(source: &str, width: usize) -> Vec<String> {
    let body = source.trim_start();
    let lead: String = source[..source.len() - body.len()].replace('\t', "    ");
    let lead: String = lead.chars().take(width / 2).collect();
    let room = width.saturating_sub(lead.len()).max(8);
    crate::text::wrap_text_with_continuation(body, room)
        .0
        .into_iter()
        .map(|piece| format!("{lead}{piece}"))
        .collect()
}

/// Columns an expanded tool call's fields and output start at: under the
/// tool's name in its `  ⚙ Name` header.
pub(super) const TOOL_BODY_INDENT: &str = "    ";

/// One block of an expanded tool run, with its message's time.
pub(super) type ToolStep<'a> = (&'a ConversationBlock, Option<chrono::DateTime<chrono::Utc>>);

/// An expanded tool run, call by call: a call's header carries its result's
/// status and run time, then the input fields its title does not already
/// show, then the output. A result whose call sits outside `steps` (in an
/// preceding message) keeps a header of its own.
pub(super) fn push_tool_steps(
    steps: &[ToolStep<'_>],
    calls: &ToolCalls<'_>,
    text_w: usize,
    lines: &mut Vec<Line<'static>>,
    flags: &mut Vec<bool>,
) {
    let mut shown = vec![false; steps.len()];
    for (k, &(block, at)) in steps.iter().enumerate() {
        if shown[k] {
            continue;
        }
        match block {
            ConversationBlock::ToolUse {
                id,
                name,
                input_summary,
                input,
            } => {
                let answer = steps.iter().enumerate().skip(k + 1).find(|(_, (b, _))| {
                    matches!(b, ConversationBlock::ToolResult { tool_use_id, .. }
                        if !id.is_empty() && tool_use_id == id)
                });
                let description = input
                    .iter()
                    .find(|(key, _)| key == "description")
                    .map(|(_, v)| v.as_str());
                let title = description.unwrap_or(input_summary);
                let mut head = vec![Span::styled(
                    format!("  ⚙ {name}"),
                    Style::default().fg(theme::PRIMARY),
                )];
                if let Some((r, &(ConversationBlock::ToolResult { is_error, .. }, end))) = answer {
                    shown[r] = true;
                    head.extend(result_status_spans(*is_error, at, end));
                }
                let used = spans_width(&head) + 2;
                head.push(Span::styled(
                    format!(
                        "  {}",
                        truncate_with_ellipsis(title, text_w.saturating_sub(used).max(8))
                    ),
                    Style::default().fg(theme::VALUE),
                ));
                lines.push(Line::from(head));
                flags.push(false);
                for (key, value) in input {
                    if value == title || (description.is_some() && key == "description") {
                        continue;
                    }
                    push_tool_field(key, value, text_w, lines, flags);
                }
                if let Some((
                    _,
                    &(
                        ConversationBlock::ToolResult {
                            content, is_error, ..
                        },
                        _,
                    ),
                )) = answer
                {
                    push_tool_output(content, *is_error, text_w, lines, flags);
                }
            }
            ConversationBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                let call = calls.get(tool_use_id.as_str());
                let mut head = vec![
                    Span::styled("  ↳ ", Style::default().fg(theme::META)),
                    Span::styled(
                        call.map_or("result", |c| c.0).to_string(),
                        Style::default().fg(theme::LABEL),
                    ),
                ];
                head.extend(result_status_spans(*is_error, call.and_then(|c| c.1), at));
                lines.push(Line::from(head));
                flags.push(false);
                push_tool_output(content, *is_error, text_w, lines, flags);
            }
            _ => {}
        }
    }
}

/// ` ✓ 1.8s`: a result's status, and its run time when both ends are known.
pub(super) fn result_status_spans(
    is_error: bool,
    start: Option<chrono::DateTime<chrono::Utc>>,
    end: Option<chrono::DateTime<chrono::Utc>>,
) -> Vec<Span<'static>> {
    let (icon, color) = if is_error {
        ("✗", theme::ERROR)
    } else {
        ("✓", theme::SUCCESS)
    };
    let mut spans = vec![Span::styled(format!(" {icon}"), Style::default().fg(color))];
    if let (Some(start), Some(end)) = (start, end) {
        spans.push(Span::styled(
            format!(" {}", format_elapsed(end - start)),
            Style::default().fg(theme::TIME),
        ));
    }
    spans
}

/// `key: value`, the value wrapped back to the body indent rather than
/// under itself, so a long command keeps the full width.
pub(super) fn push_tool_field(
    key: &str,
    value: &str,
    text_w: usize,
    lines: &mut Vec<Line<'static>>,
    flags: &mut Vec<bool>,
) {
    let lead = format!("{TOOL_BODY_INDENT}{key}: ");
    let lead_w = unicode_width::UnicodeWidthStr::width(lead.as_str());
    let value_style = Style::default().fg(theme::VALUE);
    for (n, source) in tidy_lines(value).into_iter().enumerate() {
        // The first line shares its row with the key; the rest start at the indent.
        let width = if n == 0 {
            text_w.saturating_sub(lead_w)
        } else {
            text_w.saturating_sub(TOOL_BODY_INDENT.len())
        };
        for (k, piece) in wrap_keeping_indent(source, width.max(8))
            .into_iter()
            .enumerate()
        {
            let lead_span = if n == 0 && k == 0 {
                Span::styled(lead.clone(), Style::default().fg(theme::LABEL))
            } else {
                Span::raw(TOOL_BODY_INDENT)
            };
            lines.push(Line::from(vec![
                lead_span,
                Span::styled(piece, value_style),
            ]));
            flags.push(k > 0);
        }
    }
}

/// A result's output under a rule, blank runs folded; `(no output)` if none.
pub(super) fn push_tool_output(
    content: &str,
    is_error: bool,
    text_w: usize,
    lines: &mut Vec<Line<'static>>,
    flags: &mut Vec<bool>,
) {
    let bar = "  │ ";
    let bar_w = unicode_width::UnicodeWidthStr::width(bar);
    let text_style = Style::default().fg(if is_error { theme::ERROR } else { theme::VALUE });
    let rows = tidy_lines(content);
    if rows.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(bar, Style::default().fg(theme::SEPARATOR)),
            Span::styled("(no output)", Style::default().fg(theme::PLACEHOLDER)),
        ]));
        flags.push(false);
        return;
    }
    for source in rows {
        let width = text_w.saturating_sub(bar_w).max(8);
        for (k, piece) in wrap_keeping_indent(source, width).into_iter().enumerate() {
            lines.push(Line::from(vec![
                Span::styled(bar, Style::default().fg(theme::SEPARATOR)),
                Span::styled(piece, text_style),
            ]));
            flags.push(k > 0);
        }
    }
}

/// Where the compact view puts a `── HH:MM ──` row: before the first row,
/// when the day turns and after a long pause. Rows carry no time; the pane's
/// bottom border shows the cursor row's.
#[derive(Default)]
pub(super) struct TimeDividers {
    prev: Option<chrono::DateTime<chrono::Local>>,
    mark: Option<chrono::DateTime<chrono::Local>>,
}

/// A pause at least this long between two rows earns a divider.
pub(super) const DIVIDER_PAUSE_MIN: i64 = 60;

impl TimeDividers {
    /// The divider to put before a row stamped `at`, if any. It goes above
    /// the row's own first line, so it closes the previous row's range.
    pub(super) fn before(
        &mut self,
        at: Option<chrono::DateTime<chrono::Utc>>,
        width: usize,
    ) -> Option<Line<'static>> {
        let t = at?.with_timezone(&chrono::Local);
        let paused = self
            .prev
            .is_none_or(|p| (t - p).num_minutes() >= DIVIDER_PAUSE_MIN);
        self.prev = Some(t);
        let label = match self.mark {
            Some(m) if m.date_naive() == t.date_naive() && !paused => return None,
            Some(m) if m.date_naive() == t.date_naive() => t.format("%H:%M"),
            _ => t.format("%m-%d %H:%M"),
        }
        .to_string();
        self.mark = Some(t);
        let head = format!("── {label} ");
        let fill = width.saturating_sub(unicode_width::UnicodeWidthStr::width(head.as_str()));
        Some(Line::from(vec![
            Span::styled("── ", Style::default().fg(theme::SEPARATOR)),
            Span::styled(format!("{label} "), Style::default().fg(theme::TIME)),
            Span::styled("─".repeat(fill), Style::default().fg(theme::SEPARATOR)),
        ]))
    }
}

/// Compact conversation render: one summary line per message, the messages in
/// `expanded` shown in full inline (accordion). Same return shape as
/// `render_conversation_lines` so the pane's scroll / selection / search
/// machinery is mode-agnostic. `focused` marks the cursor row.
pub(super) fn render_compact_lines(
    messages: &[ConversationMessage],
    width: u16,
    expanded: &std::collections::HashSet<usize>,
) -> (Vec<Line<'static>>, Vec<(usize, usize)>, Vec<bool>) {
    use crate::text::wrap_text_with_continuation;
    // The pane draws each line behind a 2-column cursor gutter and beside its
    // scrollbar, as `render_conversation_lines` budgets: a wider line is cut
    // off at the edge, `…` and all.
    let inner = width.saturating_sub(3) as usize;
    // Minimal hang-indent for an expanded message's body: enough to set it off
    // from the header row without burning width aligning under the content
    // column (the full alignment wastes ~10 cols, cramping long markdown/code).
    const BODY_INDENT: &str = "  ";
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut positions: Vec<(usize, usize)> = Vec::new();
    let mut wrap_flags: Vec<bool> = Vec::new();
    let calls = tool_calls_by_id(messages);

    // Header prefix (caret + role) shared by both branches.
    let header_prefix = |is_open: bool, msg: &ConversationMessage| {
        let (role_label, role_style) = if msg.role == "user" {
            ("You", Style::default().fg(theme::SUCCESS).bold())
        } else if msg.role == "recap" {
            // Written by Claude Code when it compacted the context: a summary
            // of everything above, not something the user said.
            ("Recap", Style::default().fg(theme::WARM).bold())
        } else if msg.role == "assistant" {
            ("AI ", Style::default().fg(theme::LABEL).bold())
        } else {
            ("·  ", Style::default().fg(theme::META))
        };
        let (caret, caret_style) = if is_open {
            ("▾", Style::default().fg(theme::PRIMARY))
        } else {
            ("▸", Style::default().fg(theme::META))
        };
        let lead = format!("{caret} {role_label} ");
        let prefix_w = unicode_width::UnicodeWidthStr::width(lead.as_str());
        let spans = vec![
            Span::styled(format!("{caret} "), caret_style),
            Span::styled(format!("{role_label} "), role_style),
        ];
        (spans, prefix_w)
    };

    // Rows carry no time of their own; a divider marks where the clock moved.
    let mut clock = TimeDividers::default();
    let mut i = 0;
    while i < messages.len() {
        let text_w = inner.saturating_sub(BODY_INDENT.len()).max(8);
        if let Some(divider) = clock.before(messages[i].timestamp_utc, inner) {
            lines.push(divider);
            wrap_flags.push(false);
        }

        // ---- Tool run: group consecutive tool-only messages into one row ----
        // A long stretch of `⚙ Read · ⚙ Edit · ⚙ Bash …` collapses to a single
        // `⚙ Read×2 · Edit · Bash ✓` line; expanding shows each call's detail.
        if is_tool_only_message(&messages[i]) {
            let group_start = i;
            let mut uses: Vec<(String, String)> = Vec::new();
            let mut any_err = false;
            let mut n_results = 0usize;
            while i < messages.len() && is_tool_only_message(&messages[i]) {
                for b in &messages[i].blocks {
                    match b {
                        ConversationBlock::ToolUse {
                            name,
                            input_summary,
                            ..
                        } => uses.push((name.clone(), input_summary.clone())),
                        ConversationBlock::ToolResult { is_error, .. } => {
                            any_err |= *is_error;
                            n_results += 1;
                        }
                        _ => {}
                    }
                }
                i += 1;
            }
            positions.push((lines.len(), group_start));
            let is_open = expanded.contains(&group_start);
            let (mut row, prefix_w) = header_prefix(is_open, &messages[group_start]);
            let has_status = n_results > 0;

            let label = if uses.len() <= 1 {
                // Single call: show the tool + its argument inline.
                uses.first().map_or_else(
                    || "⚙ (tool)".to_string(),
                    |(n, a)| {
                        if a.is_empty() {
                            format!("⚙ {n}")
                        } else {
                            format!("⚙ {n} {a}")
                        }
                    },
                )
            } else {
                // Multiple calls: name×count counts, e.g. "Read×2 · Edit · Bash".
                let mut order: Vec<(String, usize)> = Vec::new();
                for (name, _) in &uses {
                    if let Some(e) = order.iter_mut().find(|(n, _)| n == name) {
                        e.1 += 1;
                    } else {
                        order.push((name.clone(), 1));
                    }
                }
                let counts = order
                    .iter()
                    .map(|(n, c)| {
                        if *c > 1 {
                            format!("{n}×{c}")
                        } else {
                            n.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" · ");
                format!("⚙ {} tools · {counts}", uses.len())
            };
            let budget = inner
                .saturating_sub(prefix_w + if has_status { 2 } else { 0 })
                .max(8);
            row.push(Span::styled(
                truncate_with_ellipsis(&label, budget),
                Style::default().fg(theme::PRIMARY),
            ));
            if has_status {
                row.push(status_span(any_err));
            }
            lines.push(Line::from(row));
            wrap_flags.push(false);

            if is_open {
                // Uses and results come from separate messages (a result can
                // even lead the group), so they keep message order and pair
                // up through `calls` by id rather than by position.
                let steps: Vec<ToolStep<'_>> = messages[group_start..i]
                    .iter()
                    .flat_map(|m| m.blocks.iter().map(move |b| (b, m.timestamp_utc)))
                    .collect();
                push_tool_steps(&steps, &calls, text_w, &mut lines, &mut wrap_flags);
            }
            continue;
        }

        // ---- Text / mixed message ----
        let msg = &messages[i];
        positions.push((lines.len(), i));
        let is_open = expanded.contains(&i);
        let (mut row, prefix_w) = header_prefix(is_open, msg);
        let summary = compact_message_summary(msg);
        let budget = inner.saturating_sub(prefix_w).max(8);
        row.push(Span::styled(
            truncate_with_ellipsis(&summary, budget),
            Style::default().fg(theme::SNIPPET),
        ));
        lines.push(Line::from(row));
        wrap_flags.push(false);

        if !is_open {
            i += 1;
            continue;
        }

        // Text renders in place; each stretch of tool blocks between texts
        // renders as one run, so a call there still pairs with its result.
        let mut steps: Vec<ToolStep<'_>> = Vec::new();
        for block in &msg.blocks {
            match block {
                ConversationBlock::Text(t) | ConversationBlock::Thinking(t) => {
                    push_tool_steps(&steps, &calls, text_w, &mut lines, &mut wrap_flags);
                    steps.clear();
                    if t.trim().is_empty() {
                        continue;
                    }
                    let dim = matches!(block, ConversationBlock::Thinking(_));
                    let (wrapped, _) = wrap_text_with_continuation(t, text_w);
                    for (wi, wl) in wrapped.iter().enumerate() {
                        let style = if dim {
                            Style::default().fg(theme::THINKING)
                        } else {
                            Style::default()
                        };
                        lines.push(Line::from(Span::styled(
                            format!("{BODY_INDENT}{wl}"),
                            style,
                        )));
                        wrap_flags.push(wi > 0);
                    }
                }
                ConversationBlock::ToolUse { .. } | ConversationBlock::ToolResult { .. } => {
                    steps.push((block, msg.timestamp_utc));
                }
            }
        }
        push_tool_steps(&steps, &calls, text_w, &mut lines, &mut wrap_flags);
        i += 1;
    }
    (lines, positions, wrap_flags)
}
