//! The Live tab: today's active and paused sessions, and past days' snapshots.

use super::{
    SessionCumulative, continued_color, cost_style_marked, draw_scrollbar, draw_tab_help_bar,
    format_cost, format_cost_marked, live_glyph, model_color, pin_marks, relative_age, spans_width,
    tab_help_height, theme,
};
use crate::infrastructure::live_sessions::{LiveTier, LiveTurn};
use crate::text::truncate_with_ellipsis;
use crate::view_model::follow_row;
use crate::view_model::live::live_session_last_activity;
use crate::view_model::resolved_title;
use crate::{AppState, LivePaneMode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders};

/// The Live tab's footer. Vocab matches Daily's session-list footer
/// (:session for ↑↓, :info for Enter) so the same keys read the same way.
pub(super) const LIVE_HELP: &[(&str, &str)] = &[
    ("?", "help"),
    ("q", "quit"),
    ("↑↓", "session"),
    ("Enter", "info"),
    ("s", "summary"),
    ("Space", "pin"),
    ("y", "copy-resume"),
    ("t", "title"),
    ("←→", "snapshot"),
    ("v", "layout"),
    ("/", "search"),
    ("m", "pins"),
];

/// The past (snapshot) view's footer: `T` back to now instead of `v` layout.
pub(super) const LIVE_PAST_HELP: &[(&str, &str)] = &[
    ("?", "help"),
    ("q", "quit"),
    ("↑↓", "session"),
    ("Enter", "info"),
    ("s", "summary"),
    ("Space", "pin"),
    ("y", "copy-resume"),
    ("t", "title"),
    ("←→", "snapshot"),
    ("T", "now"),
    ("/", "search"),
    ("m", "pins"),
];

/// Render the Live tab — active sessions on top, recently-paused below.
/// `live_view_snapshot_offset > 0` delegates to `draw_live_past` (single
/// "Alive at <date>" list from frozen snapshot).
pub(super) fn draw_live(frame: &mut Frame, area: Rect, state: &mut AppState) {
    use chrono::Utc;

    if state.live_view_snapshot_offset > 0 {
        draw_live_past(frame, area, state);
        return;
    }

    let help_h = tab_help_height(state, area.width, LIVE_HELP);
    let chunks = ratatui::layout::Layout::vertical([
        ratatui::layout::Constraint::Min(0),
        ratatui::layout::Constraint::Length(help_h),
    ])
    .split(area);

    let active_visible: Vec<&crate::infrastructure::live_sessions::LiveSession> =
        state.live_active.iter().collect();
    let paused_visible: Vec<&crate::infrastructure::live_sessions::LiveSession> =
        state.live_paused.iter().collect();
    let active_count = active_visible.len();
    let paused_count = paused_visible.len();

    let now = Utc::now();
    // Assemble the per-row map from the memoized cumulative cache (rebuilt only
    // on data load) — no per-frame re-fold / pricing lookups.
    let meta_map = crate::aggregator::meta_by_path(&state.original_daily_groups);
    // Summary on line 2 sits behind a 5-col indent (rank + marker) plus a
    // small right margin for border legibility.
    let inner_width = chunks[0].width.saturating_sub(2) as usize;
    let max_summary_chars = inner_width.saturating_sub(7).max(20);
    // Rows for one section from global index `base`; with `wrapped` unset,
    // also whether every row's head through its cost fits one line.
    let section_rows = |list: &[&crate::infrastructure::live_sessions::LiveSession],
                        active: bool,
                        base: usize,
                        wrapped: bool| {
        let mut fit = true;
        let mut lines = Vec::new();
        for (display_rank, s) in list.iter().enumerate() {
            let (row, fits) = render_live_row(
                s,
                now,
                state,
                active,
                base + display_rank == state.live_selected,
                max_summary_chars,
                inner_width,
                display_rank,
                &meta_map,
                None,
                wrapped,
            );
            fit &= fits;
            lines.extend(row);
        }
        (lines, fit)
    };
    let (mut active_rows, active_fit) = section_rows(&active_visible, true, 0, false);
    let (mut paused_rows, paused_fit) = section_rows(&paused_visible, false, active_count, false);
    // One row height for both frames keeps the scroll and click math uniform.
    let wrapped = !(active_fit && paused_fit);
    if wrapped {
        active_rows = section_rows(&active_visible, true, 0, true).0;
        paused_rows = section_rows(&paused_visible, false, active_count, true).0;
    }
    let row_height = if wrapped { LIVE_ROW_H + 1 } else { LIVE_ROW_H };

    // Active now and Recently paused render as two separate framed panels.
    // Both bodies share the `line 0 = info header, rows at 1 + r*3` shape so
    // the scroll and mouse hit-test math is identical. `live_selected` flows
    // continuously across the boundary: active panel while `< active_count`,
    // paused panel otherwise — j/k crosses frames without a jump.

    // ---- Active panel body ----
    let mut waiting_n = 0usize;
    let mut busy_n = 0usize;
    let mut today_n = 0usize;
    let mut older_n = 0usize;
    for s in &active_visible {
        match s.tier(live_session_last_activity(state, s, now), now) {
            LiveTier::Waiting => waiting_n += 1,
            LiveTier::Busy => busy_n += 1,
            LiveTier::Today => today_n += 1,
            LiveTier::Older => older_n += 1,
        }
    }
    let mut active_lines: Vec<Line> = Vec::new();
    if active_count == 0 {
        let placeholder = if state.live_sessions_task.is_some() {
            "  Loading…".to_string()
        } else {
            "  No active sessions".to_string()
        };
        active_lines.push(Line::from(Span::styled(
            placeholder,
            Style::default().fg(theme::PLACEHOLDER),
        )));
    } else {
        let mut counts = vec![Span::raw("  ")];
        if waiting_n > 0 {
            counts.push(Span::styled(
                format!("🟡 {waiting_n} waiting for you"),
                Style::default().fg(theme::WARNING),
            ));
            counts.push(Span::styled(" · ", Style::default().fg(theme::META)));
        }
        counts.push(Span::styled(
            format!("🟢 {busy_n} busy · ◉ {today_n} today · ○ {older_n} older"),
            Style::default().fg(theme::META),
        ));
        active_lines.push(Line::from(counts));
        active_lines.extend(active_rows);
    }

    // ---- Paused panel body ----
    // `⟳` count comes from snapshot matches (sessions alive in a past
    // snapshot but not alive now). Split yesterday vs older so the user can
    // tell at a glance whether the pause is a fresh continuation point or
    // older context.
    let today = now.with_timezone(&chrono::Local).date_naive();
    let yesterday = today - chrono::Duration::days(1);
    let mut restorable_yesterday = 0usize;
    let mut restorable_older = 0usize;
    for s in &paused_visible {
        if !s.was_recently_live {
            continue;
        }
        let last = s.jsonl_mtime.or(s.updated_at);
        let bucket_date = last.map(|t| t.with_timezone(&chrono::Local).date_naive());
        match bucket_date {
            Some(d) if d >= yesterday => restorable_yesterday += 1,
            _ => restorable_older += 1,
        }
    }
    let restorable_count = restorable_yesterday + restorable_older;
    let mut paused_lines: Vec<Line> = Vec::new();
    if paused_count == 0 {
        paused_lines.push(Line::from(Span::styled(
            "  No paused sessions",
            Style::default().fg(theme::PLACEHOLDER),
        )));
    } else {
        let mut info_spans = Vec::new();
        if restorable_count > 0 {
            info_spans.push(Span::styled(
                format!(
                    "  ⟳ {restorable_count} restorable (yesterday:{restorable_yesterday} \
                     older:{restorable_older})  "
                ),
                Style::default().fg(theme::ACCENT),
            ));
        }
        // Indented like the Active-now summary line; the restorable note
        // before it carries its own.
        info_spans.push(Span::styled(
            if info_spans.is_empty() {
                "  last 24h + prior-run snapshot"
            } else {
                "last 24h + prior-run snapshot"
            },
            Style::default().fg(theme::LABEL),
        ));
        paused_lines.push(Line::from(info_spans));
        paused_lines.extend(paused_rows);
    }

    // ---- Split the body into two stacked frames (pane-mode aware) ----
    // Full-screen modes give one list the whole body, the other a zero-height
    // rect. Split: active is content-sized capped at 3/5 so paused stays on
    // screen (with no paused, active claims the rest); leftovers take a capped
    // strip below, hidden in full-screen modes.
    let leftovers = &state.live_processes.leftovers;
    let (full, leftover_area) =
        if leftovers.is_empty() || state.live_pane_mode != LivePaneMode::Split {
            (chunks[0], None)
        } else {
            let cap = (chunks[0].height / 4).max(3);
            let h = (leftovers.len() as u16 + 2).min(cap);
            let parts = ratatui::layout::Layout::vertical([
                ratatui::layout::Constraint::Min(0),
                ratatui::layout::Constraint::Length(h),
            ])
            .split(chunks[0]);
            (parts[0], Some(parts[1]))
        };
    let hidden = ratatui::layout::Rect {
        x: full.x,
        y: full.y,
        width: full.width,
        height: 0,
    };
    let (active_area, paused_area) = match state.live_pane_mode {
        LivePaneMode::ActiveOnly => (full, hidden),
        LivePaneMode::PausedOnly => (hidden, full),
        LivePaneMode::Split => {
            let frames = if paused_count == 0 {
                let paused_h = (paused_lines.len() as u16 + 2).min(full.height);
                ratatui::layout::Layout::vertical([
                    ratatui::layout::Constraint::Min(0),
                    ratatui::layout::Constraint::Length(paused_h),
                ])
                .split(full)
            } else {
                let active_needed = (active_lines.len() + 2).max(3) as u16;
                let cap = ((full.height as usize * 3 / 5).max(4) as u16).max(3);
                let active_h = active_needed.min(cap).min(full.height);
                ratatui::layout::Layout::vertical([
                    ratatui::layout::Constraint::Length(active_h),
                    ratatui::layout::Constraint::Min(0),
                ])
                .split(full)
            };
            (frames[0], frames[1])
        }
    };

    // `inner_h` is the true viewport — used for the scroll clamp + scrollbar
    // so the last row stays reachable. `snap_h` floors it to one full row for
    // the cursor-follow comparison only, which would otherwise misbehave on a
    // frame too short to hold a 3-line row. Flooring the clamp to `inner_h`
    // instead would understate max-scroll and strand the bottom row.
    let active_inner_h = (active_area.height as usize).saturating_sub(2);
    let active_view_h = active_inner_h.max(1);
    let active_snap_h = active_inner_h.max(row_height);

    // ---- Active frame scroll (cursor-following only while selection here) ----
    if state.live_selected < active_count {
        let first = 1 + state.live_selected * row_height;
        state.live_scroll = follow_row(
            state.live_scroll,
            first,
            row_height,
            active_snap_h,
            state.live_selected == 0,
        );
    }
    let active_total = active_lines.len();
    state.live_scroll = state
        .live_scroll
        .min(active_total.saturating_sub(active_view_h));

    // ---- Paused frame scroll ----
    let paused_inner_h = (paused_area.height as usize).saturating_sub(2);
    let paused_view_h = paused_inner_h.max(1);
    let paused_snap_h = paused_inner_h.max(row_height);
    if state.live_selected >= active_count {
        let pidx = state.live_selected - active_count;
        let first = 1 + pidx * row_height;
        state.live_paused_scroll = follow_row(
            state.live_paused_scroll,
            first,
            row_height,
            paused_snap_h,
            pidx == 0,
        );
    }
    let paused_total = paused_lines.len();
    state.live_paused_scroll = state
        .live_paused_scroll
        .min(paused_total.saturating_sub(paused_view_h));

    // ---- Render active frame ----
    // Advertise `←/→` time-travel in the active title so it's discoverable
    // without reading the footer. Shown only when a snapshot exists; the
    // flag is refreshed per-poll (not re-scanned each render frame).
    let has_history = state.live_has_snapshot_history;
    let active_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::BORDER));
    let active_block = if has_history {
        active_block.title(Line::from(vec![
            Span::styled(
                format!(" Active now ({active_count}) "),
                Style::default().fg(theme::PRIMARY),
            ),
            Span::styled(" ← earlier snapshots ", Style::default().fg(theme::LABEL)),
        ]))
    } else {
        active_block.title(Span::styled(
            format!(" Active now ({active_count}) "),
            Style::default().fg(theme::PRIMARY),
        ))
    };
    frame.render_widget(
        ratatui::widgets::Paragraph::new(active_lines)
            .scroll((state.live_scroll as u16, 0))
            .block(active_block),
        active_area,
    );
    draw_scrollbar(
        frame,
        active_area,
        state.live_scroll,
        active_total,
        active_view_h,
    );

    // ---- Render paused frame ----
    let paused_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::BORDER))
        .title(Span::styled(
            format!(" Recently paused ({paused_count}) "),
            Style::default().fg(theme::PRIMARY),
        ));
    frame.render_widget(
        ratatui::widgets::Paragraph::new(paused_lines)
            .scroll((state.live_paused_scroll as u16, 0))
            .block(paused_block),
        paused_area,
    );
    draw_scrollbar(
        frame,
        paused_area,
        state.live_paused_scroll,
        paused_total,
        paused_view_h,
    );

    // Stash each frame's inner rect + scroll so mouse clicks resolve to a
    // session index. Active = rows 0..active_count; paused = global index
    // active_count + row.
    let active_inner = active_area.inner(ratatui::layout::Margin::new(1, 1));
    let paused_inner = paused_area.inner(ratatui::layout::Margin::new(1, 1));
    // Only the visible pane(s) accept mouse hits — a hidden (zero-height) frame
    // must not resolve clicks to a row it isn't showing.
    state.layout.live_list_area = (active_area.height > 0).then_some((
        active_inner,
        state.live_scroll,
        active_count,
        row_height,
    ));
    state.layout.live_paused_list_area =
        (paused_area.height > 0).then_some((paused_inner, state.live_paused_scroll, row_height));

    if let Some(area) = leftover_area {
        draw_leftovers(frame, area, state);
    }

    draw_tab_help_bar(frame, state, chunks[1], LIVE_HELP);
}

fn draw_leftovers(frame: &mut Frame, area: Rect, state: &AppState) {
    let groups = &state.live_processes.leftovers;
    let total: usize = groups.iter().map(|(_, g)| g.processes.len()).sum();
    let width = area.width.saturating_sub(2) as usize;
    let rows = area.height.saturating_sub(2) as usize;
    let shown = if groups.len() > rows {
        rows.saturating_sub(1)
    } else {
        groups.len()
    };
    let mut lines: Vec<Line> = groups[..shown]
        .iter()
        .map(|(key, group)| leftover_line(state, key, group, width))
        .collect();
    if shown < groups.len() {
        lines.push(Line::from(Span::styled(
            format!("  +{} more sessions", groups.len() - shown),
            Style::default().fg(theme::LABEL),
        )));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::BORDER))
        .title(Span::styled(
            format!(" Left running after exit ({total}) "),
            Style::default().fg(theme::PRIMARY),
        ));
    frame.render_widget(ratatui::widgets::Paragraph::new(lines).block(block), area);
}

fn leftover_line<'a>(
    state: &AppState,
    key: &str,
    group: &crate::infrastructure::processes::ProcessGroup,
    width: usize,
) -> Line<'a> {
    let label = crate::view_model::live::leftover_label(state, key);
    let usage = super::usage_label(group.rss_bytes(), group.cpu_percent());
    let head_room = width.saturating_sub(usage.chars().count() + 6);
    let mut spans = vec![
        Span::styled(
            format!(
                "  {}",
                truncate_with_ellipsis(&label, head_room.clamp(1, 40))
            ),
            Style::default().fg(theme::WARM),
        ),
        Span::styled(format!("  {usage}"), Style::default().fg(theme::VALUE)),
    ];
    for (i, p) in group.processes.iter().enumerate() {
        let item = format!(
            "  {} {} {}",
            p.label(),
            p.pid,
            super::usage_label(p.rss_bytes, p.cpu_percent)
        );
        let rest = group.processes.len() - i - 1;
        let more = if rest > 0 {
            format!("  +{rest}")
        } else {
            String::new()
        };
        if spans_width(&spans) + item.chars().count() + more.chars().count() > width {
            spans.push(Span::styled(
                format!("  +{}", rest + 1),
                Style::default().fg(theme::LABEL),
            ));
            break;
        }
        spans.push(Span::styled(item, Style::default().fg(theme::LABEL)));
    }
    Line::from(spans)
}

/// Past view: a single section listing the frozen alive set from one
/// snapshot file under `~/.ccsight/live_snapshots/`. Rendering convention
/// mirrors `draw_live` (3-line rows, same column layout) so the user feels
/// the same screen, just time-shifted. No Recently paused section — a
/// snapshot only captures "alive at that poll", not the paused tail.
pub(super) fn draw_live_past(frame: &mut Frame, area: Rect, state: &mut AppState) {
    use chrono::Utc;

    let help_h = tab_help_height(state, area.width, LIVE_PAST_HELP);
    let chunks = ratatui::layout::Layout::vertical([
        ratatui::layout::Constraint::Min(0),
        ratatui::layout::Constraint::Length(help_h),
    ])
    .split(area);

    let inner_width = chunks[0].width.saturating_sub(2) as usize;
    let max_summary_chars = inner_width.saturating_sub(7).max(20);
    let now = Utc::now();
    let offset = state.live_view_snapshot_offset;
    let total = state.live_past_snapshot_total.max(offset);
    let meta_map = crate::aggregator::meta_by_path(&state.original_daily_groups);
    let past_visible: Vec<&crate::infrastructure::live_sessions::LiveSession> =
        state.live_past_sessions.iter().collect();
    // Diff vs the current alive set (live_active is preserved across time-travel)
    // so each frozen row shows whether it's still live now and the header
    // summarizes the delta. Matched by session_id.
    let now_active: std::collections::HashSet<&str> = state
        .live_active
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    let past_ids: std::collections::HashSet<&str> =
        past_visible.iter().map(|s| s.session_id.as_str()).collect();
    let still_live_n = past_visible
        .iter()
        .filter(|s| now_active.contains(s.session_id.as_str()))
        .count();
    let ended_n = past_visible.len() - still_live_n;
    let new_since_n = now_active
        .iter()
        .filter(|id| !past_ids.contains(*id))
        .count();
    // Header derives its date / wall-clock label from the snapshot's
    // captured_at, not from offset×24h: snapshots within the same day
    // share a date but different times, and only the file knows which.
    let (snap_local_dt, snap_date) = state.live_past_snapshot_meta.map_or_else(
        || {
            // Fallback when meta is missing: derive the date from offset
            // and pin time at midnight so the header still renders. The
            // empty sessions vec triggers the "No snapshot" placeholder
            // below, so the 00:00 fallback is never the headline.
            let d = chrono::Local::now().date_naive() - chrono::Duration::days(offset as i64);
            (
                d.and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_local_timezone(chrono::Local)
                    .unwrap(),
                d,
            )
        },
        |(t, d)| (t.with_timezone(&chrono::Local), d),
    );
    let mut lines: Vec<Line> = Vec::new();
    // Position `(offset/total)` lives in the block title next to the
    // `← older / → newer` nav hints; here show only the alive count to
    // avoid rendering the same N/M twice in one view.
    let title = format!(
        "  Alive at {} {} ({})  ",
        snap_date.format("%Y-%m-%d (%a)"),
        snap_local_dt.format("%H:%M"),
        past_visible.len()
    );
    let age = now - snap_local_dt.with_timezone(&Utc);
    let age_label = if age.num_minutes() < 60 {
        format!("{}m ago", age.num_minutes().max(0))
    } else if age.num_hours() < 24 {
        format!("{}h ago", age.num_hours())
    } else {
        format!("{}d ago", age.num_days())
    };
    let mut header_spans = vec![
        Span::styled(
            title,
            Style::default()
                .fg(theme::PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{age_label} · ages as of then · "),
            Style::default().fg(theme::TIME),
        ),
    ];
    if past_visible.is_empty() {
        header_spans.push(Span::styled(
            "frozen snapshot",
            Style::default().fg(theme::LABEL),
        ));
    } else {
        // Diff vs the current alive set: ● still-live, · ended, + new since.
        header_spans.push(Span::styled("vs now: ", Style::default().fg(theme::LABEL)));
        header_spans.push(Span::styled(
            format!("● {still_live_n} live"),
            Style::default().fg(theme::SUCCESS),
        ));
        // Two spaces, not ` · `: the ended count opens with its own `·` glyph.
        header_spans.push(Span::raw("  "));
        header_spans.push(Span::styled(
            format!("· {ended_n} ended"),
            Style::default().fg(theme::SUBDUED),
        ));
        header_spans.push(Span::styled(" · ", Style::default().fg(theme::LABEL)));
        header_spans.push(Span::styled(
            format!("{new_since_n} new"),
            Style::default().fg(theme::ACCENT),
        ));
    }
    lines.push(Line::from(header_spans));
    if past_visible.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No snapshot for this date (ccsight didn't run, or all sessions outside retention)",
            Style::default().fg(theme::PLACEHOLDER),
        )));
    }
    let past_rows = |wrapped: bool| {
        let mut fit = true;
        let mut rows = Vec::new();
        for (display_rank, s) in past_visible.iter().enumerate() {
            let (row, fits) = render_live_row(
                s,
                now,
                state,
                true,
                display_rank == state.live_selected,
                max_summary_chars,
                inner_width,
                display_rank,
                &meta_map,
                Some(now_active.contains(s.session_id.as_str())),
                wrapped,
            );
            fit &= fits;
            rows.extend(row);
        }
        (rows, fit)
    };
    let (mut rows, fit) = past_rows(false);
    if !fit {
        rows = past_rows(true).0;
    }
    lines.extend(rows);

    // Auto-scroll: single section, header on line 0.
    let row_height = if fit { LIVE_ROW_H } else { LIVE_ROW_H + 1 };
    let selected_first_line = 1 + state.live_selected * row_height;
    let visible_h = (chunks[0].height as usize)
        .saturating_sub(2)
        .max(row_height);
    state.live_scroll = follow_row(
        state.live_scroll,
        selected_first_line,
        row_height,
        visible_h,
        state.live_selected == 0,
    );

    let total_lines = lines.len();
    // Clamp to content like `draw_live`: stepping to a snapshot with fewer
    // (or zero) sessions leaves `live_selected` stale, so the cursor-follow
    // above can overshoot and render blank rows without this floor.
    state.live_scroll = state.live_scroll.min(total_lines.saturating_sub(visible_h));
    let title_str = format!(
        " Live · {} {} ({offset}/{total}) ",
        snap_date.format("%Y-%m-%d"),
        snap_local_dt.format("%H:%M")
    );
    // Direction hints: `→ newer` always (can step back toward the live view);
    // `← older` only when an older snapshot exists past this one. `t` jumps
    // back to the live `now` view, not "today" — today snapshots also exist.
    let mut title_spans = vec![Span::styled(title_str, Style::default().fg(theme::ACCENT))];
    if offset < total {
        title_spans.push(Span::styled(" ← older ", Style::default().fg(theme::LABEL)));
    }
    title_spans.push(Span::styled(
        "→ newer · T now ",
        Style::default().fg(theme::LABEL),
    ));
    let body = ratatui::widgets::Paragraph::new(lines)
        .scroll((state.live_scroll as u16, 0))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme::BORDER))
                .title(Line::from(title_spans)),
        );
    frame.render_widget(body, chunks[0]);
    draw_scrollbar(frame, chunks[0], state.live_scroll, total_lines, visible_h);

    let inner_rect = ratatui::layout::Rect {
        x: chunks[0].x + 1,
        y: chunks[0].y + 1,
        width: chunks[0].width.saturating_sub(2),
        height: chunks[0].height.saturating_sub(2),
    };
    // Past view = single section, so active_count == past_visible.len()
    // (every row participates in the same group). No paused frame here.
    state.layout.live_list_area = Some((
        inner_rect,
        state.live_scroll,
        past_visible.len(),
        row_height,
    ));
    state.layout.live_paused_list_area = None;

    draw_tab_help_bar(frame, state, chunks[1], LIVE_PAST_HELP);
}

/// What resuming the row would find in the prompt cache: `●` warm with
/// minutes left, `↻` cold with the API-rate cost of rewriting it.
pub(super) fn live_cache_span(
    cache: Option<&(
        Option<std::time::SystemTime>,
        crate::session_state::CacheTail,
    )>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<Span<'static>> {
    use crate::session_state::{CacheState, cache_state};
    let (text, color) = match cache_state(&cache?.1, now) {
        CacheState::Unknown => ("?".to_string(), theme::FAINT),
        CacheState::Warm { secs_left } => (format!("●{}m", (secs_left + 59) / 60), theme::SUCCESS),
        // The compact cost form the row's own cost uses, so the two agree.
        CacheState::Cold {
            rebuild_usd: Some(usd),
        } => (
            format!("↻{}", format_cost(usd, 0)),
            if usd >= 1.0 {
                theme::WARNING
            } else {
                theme::META
            },
        ),
        CacheState::Cold { rebuild_usd: None } => ("↻$?".to_string(), theme::META),
    };
    Some(Span::styled(format!(" {text}"), Style::default().fg(color)))
}

/// Compact "start → last" range string for a Live row. Today-only ranges
/// drop the date prefix to stay narrow; cross-day ranges keep both dates so
/// the boundary isn't hidden behind a time-only display.
pub(super) fn format_session_range(
    start: chrono::DateTime<chrono::Utc>,
    last: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    let start_local = start.with_timezone(&chrono::Local);
    let last_local = last.with_timezone(&chrono::Local);
    let today = now.with_timezone(&chrono::Local).date_naive();
    let s_date = start_local.date_naive();
    let l_date = last_local.date_naive();
    if s_date == l_date {
        if s_date == today {
            format!(
                "[{}–{}]",
                start_local.format("%H:%M"),
                last_local.format("%H:%M")
            )
        } else {
            format!(
                "[{} {}–{}]",
                s_date.format("%m-%d"),
                start_local.format("%H:%M"),
                last_local.format("%H:%M")
            )
        }
    } else {
        format!(
            "[{} {}–{} {}]",
            s_date.format("%m-%d"),
            start_local.format("%H:%M"),
            l_date.format("%m-%d"),
            last_local.format("%H:%M")
        )
    }
}

/// Build a Live row: status / age / project (with branch) / tokens / model /
/// short id, then the indented title and the last prompt. `wrapped` moves
/// the figures from tokens on to a line of their own (four lines). Also
/// returns, for an unwrapped row, whether it fits one line with its model
/// and cache mark.
pub(super) fn render_live_row<'a>(
    s: &crate::infrastructure::live_sessions::LiveSession,
    now: chrono::DateTime<chrono::Utc>,
    state: &AppState,
    is_active_section: bool,
    is_selected: bool,
    max_summary_chars: usize,
    row_inner_width: usize,
    row_idx: usize,
    // Representative newest-day meta per path — the caller built it once (refs
    // only, no clone); the lifetime cumulative comes from the memoized
    // `state.live_cumulative` cache. Together this row does two O(1) lookups
    // instead of the map re-walking / cloning every session per draw.
    meta_map: &std::collections::HashMap<&std::path::Path, &crate::aggregator::SessionInfo>,
    // Past view only: `Some(true)` = this frozen session is still in the current
    // alive set, `Some(false)` = it ended since the snapshot. `None` = today view
    // (no diff). Drives the leading glyph and dims ended rows.
    past_diff: Option<bool>,
    wrapped: bool,
) -> (Vec<Line<'a>>, bool) {
    let path = s.jsonl_path.as_deref();
    let session_meta = path.and_then(|p| meta_map.get(p)).copied();
    let cumulative = path.and_then(|p| state.live_cumulative.get(p));
    let last = live_session_last_activity(state, s, now);
    // A frozen row's age is measured back from its snapshot: against the wall
    // clock every row of an old snapshot reads as the same stale span.
    let snapshot_at = past_diff.and_then(|_| state.live_past_snapshot_meta.map(|(t, _)| t));
    let age_ref = snapshot_at.unwrap_or(now);
    let secs = (age_ref - last).num_seconds().max(0);

    // Active section: one glyph per `LiveTier`.
    // Paused section: `⟳` flags rows that were alive when ccsight last saw
    // them (snapshot match), helping post-restart users find the windows
    // they had open before the reboot.
    let (glyph, glyph_color) = if let Some(still_live) = past_diff {
        // Past view: the glyph encodes the diff vs the current alive set, not
        // staleness — `●` still live now, `·` ended since this snapshot.
        if still_live {
            ("● ", theme::SUCCESS)
        } else {
            ("· ", theme::SUBDUED)
        }
    } else {
        live_glyph(s, is_active_section, last, now)
    };
    // Polling cadence is coarser than 1s; collapse sub-minute to fixed. The
    // age is "time since the last conversation entry" — the transcript's
    // newest, so a session that kept going past its snapshot has no
    // as-of-then age to show.
    let age = if snapshot_at.is_some_and(|t| last > t) {
        "continued".to_string()
    } else {
        relative_age(secs)
    };

    let cwd_str = s.cwd.to_string_lossy().to_string();
    let project_label = state.project_label(&cwd_str);

    let title_from_meta =
        session_meta.and_then(|m| resolved_title(&state.session_titles, m).map(String::from));
    // first_user_message is the universal fallback — virtually every
    // session has at least one user prompt, so line 2 reads as "this is
    // what was asked" instead of an opaque "—".
    let first_msg = session_meta.and_then(|m| m.first_user_message.clone());
    // A live session whose JSONL hasn't been written yet (just-spawned,
    // pre-first-turn) has no meta at all. Say so explicitly instead of
    // rendering a bare "—" that reads as a broken/ghost row.
    let no_activity_yet = session_meta.is_none() && s.jsonl_mtime.is_none();
    let title = title_from_meta
        .or_else(|| {
            // Reject `name` values that are just a prefix of the session_id
            // (Claude Code's default placeholder for fresh sessions) — these
            // look like garbage hex strings, not titles.
            s.name.clone().filter(|n| {
                !n.is_empty() && n != &s.session_id && !s.session_id.starts_with(n.as_str())
            })
        })
        .or(first_msg)
        .unwrap_or_else(|| {
            if no_activity_yet {
                "(no activity yet)".to_string()
            } else {
                "—".to_string()
            }
        });

    let branch_short = session_meta.and_then(|m| {
        m.git_branch.as_ref().map(|b| {
            let name = b.split('/').next_back().unwrap_or(b);
            crate::text::truncate_with_ellipsis(name, 12)
        })
    });

    // Live rows are session-centric: cost/tokens are the lifetime total over
    // unfiltered groups, subagents included as on the Daily row. The column
    // renders even at 0 so the model column aligns.
    let tokens_total: u64 = cumulative.map_or(0, |c| {
        c.input_tokens + c.output_tokens + c.subagents.work_tokens
    });
    let tokens_str = crate::format_number(tokens_total);

    let (session_cost, session_unpriced) =
        cumulative.map_or((0.0, false), SessionCumulative::cost_with_subagents);
    let cost_str = format_cost_marked(session_cost, session_unpriced, 0);

    let model_field = session_meta.and_then(|m| m.model.as_ref());
    let model_short = model_field.map(|m| crate::aggregator::normalize_model_name(m));
    let model_clr = model_field.map_or(theme::LABEL, |m| model_color(m));

    // Pin + continued/new glyph pair, identical to Daily's pattern.
    let is_pinned = s
        .jsonl_path
        .as_ref()
        .is_some_and(|p| state.pins.is_pinned(p));
    let is_continued = session_meta.is_some_and(|m| m.is_continued);

    let marker = if is_selected { "▶ " } else { "  " };
    let marker_style = if is_selected {
        Style::default()
            .fg(theme::PRIMARY)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };

    // Leading rank column — 1-based within each section so paused rows
    // restart from 1 instead of continuing the active count. The selection
    // cursor (`state.live_selected`) still uses a flat global index for
    // j/k navigation; this column is for visual reference only.
    let rank_str = format!("{:>2} ", row_idx + 1);
    let rank_style = if is_selected {
        Style::default()
            .fg(theme::PRIMARY)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme::FAINT)
    };
    let mut line1_spans = vec![
        Span::styled(rank_str, rank_style),
        Span::styled(marker, marker_style),
    ];
    line1_spans.extend(pin_marks(
        is_pinned,
        is_continued,
        Style::default().fg(theme::WARNING),
        continued_color(is_continued),
    ));
    line1_spans.push(Span::styled(glyph, Style::default().fg(glyph_color)));
    line1_spans.push(Span::styled(
        format!(" {age:>9}  "),
        Style::default().fg(theme::TIME),
    ));
    if let (true, None, LiveTurn::Waiting(on)) = (is_active_section, past_diff, s.turn()) {
        line1_spans.push(Span::styled(
            format!("{on}  "),
            Style::default().fg(theme::WARNING).bold(),
        ));
    }
    // "Started → last" range. Prefer the JSONL's first entry; for a
    // just-spawned session with no JSONL yet, fall back to pid.json's
    // `started_at` so the row still shows when the session began rather
    // than omitting the column entirely. Paused snapshot rows have
    // neither — they skip the range.
    let range_start = session_meta
        .map(|m| m.session_first_timestamp)
        .or(s.started_at);
    // A frozen row's range ends where the snapshot saw it, not at the
    // transcript's newest entry. Placed below, once the row's width is known.
    let range_span = range_start.map(|start| {
        let range_end = snapshot_at.map_or(last, |t| last.min(t));
        let range = format_session_range(start, range_end, age_ref);
        Span::styled(format!("{range}  "), Style::default().fg(theme::TIME))
    });
    let range_at = line1_spans.len();
    line1_spans.push(Span::styled(
        project_label.clone(),
        Style::default().fg(theme::WARM),
    ));
    if let Some(b) = branch_short {
        line1_spans.push(Span::styled(
            format!("#{b}"),
            Style::default().fg(theme::BRANCH),
        ));
    }
    // `Σ`: a Live row totals every day of the session, unlike a Daily row.
    let figures_at = line1_spans.len();
    line1_spans.push(Span::styled(
        format!("  Σ{tokens_str}"),
        Style::default().fg(theme::PRIMARY),
    ));
    line1_spans.push(Span::styled(
        format!(" {cost_str}"),
        cost_style_marked(session_cost, session_unpriced),
    ));
    // Wrapped, the figures start their own line under the title's indent;
    // the head keeps the range if it fits and gives way in the project name.
    let mut figures = if wrapped {
        let mut f = line1_spans.split_off(figures_at);
        f[0].content = format!("     Σ{tokens_str}").into();
        f
    } else {
        Vec::new()
    };
    let model_span =
        model_short.map(|ms| Span::styled(format!(" [{ms}]"), Style::default().fg(model_clr)));
    // A frozen snapshot row says nothing about the cache now: today's view only.
    let cache_span = past_diff
        .is_none()
        .then(|| live_cache_span(state.live_cache.get(&s.session_id), now))
        .flatten();
    // On a tight row the range gives way first (the age already says when),
    // then the model, then the cache mark.
    let tail_w = [&model_span, &cache_span]
        .iter()
        .map(|s| s.as_ref().map_or(0, Span::width))
        .sum::<usize>();
    // Only the range (the age says when) and the id (cut with `…`) may give
    // way on one line; a row that would lose its model or cache mark wraps.
    let fits = spans_width(&line1_spans) + tail_w <= row_inner_width;
    let range_tail_w = if wrapped { 0 } else { tail_w };
    if let Some(range) = range_span
        && spans_width(&line1_spans) + range.width() + range_tail_w <= row_inner_width
    {
        line1_spans.insert(range_at, range);
    }
    let head_w = spans_width(&line1_spans);
    if wrapped && head_w > row_inner_width {
        let project = &mut line1_spans[range_at];
        let room = row_inner_width.saturating_sub(head_w - project.width());
        project.content = truncate_with_ellipsis(&project_label, room.max(1)).into();
    }
    let tail = if wrapped {
        &mut figures
    } else {
        &mut line1_spans
    };
    for span in [model_span, cache_span].into_iter().flatten() {
        if spans_width(tail) + span.width() <= row_inner_width {
            tail.push(span);
        }
    }
    // CPU and memory of the session's processes yield before the id does.
    let usage = (past_diff.is_none() && is_active_section)
        .then(|| state.live_processes.live.get(&s.session_id))
        .flatten();
    if let Some(group) = usage {
        let label = super::usage_label(group.rss_bytes(), group.cpu_percent());
        let span = Span::styled(format!("  {label}"), Style::default().fg(theme::LABEL));
        if spans_width(tail) + span.width() <= row_inner_width {
            tail.push(span);
        }
    }
    // The session_id column takes whatever width is left after its two-space
    // lead plus a spare column; when even a single-char id won't fit, drop
    // the id span entirely.
    let prefix_width: usize = spans_width(tail);
    let id_budget = row_inner_width.saturating_sub(prefix_width + 3);
    if id_budget > 0 {
        let display = if s.session_id.chars().count() <= id_budget {
            s.session_id.clone()
        } else {
            crate::text::truncate_with_ellipsis(&s.session_id, id_budget)
        };
        tail.push(Span::styled(
            format!("  {display}"),
            Style::default().fg(theme::SESSION_ID),
        ));
    }

    let line1 = Line::from(line1_spans);
    let figures_line = wrapped.then(|| Line::from(figures));

    // Daily uses a 2-space indent on line 2 so the summary "hangs" to the
    // left of the metadata column; match that.
    let truncated = truncate_with_ellipsis(&title, max_summary_chars);
    let summary_style = if title == "—" {
        Style::default().fg(theme::FAINT)
    } else {
        Style::default().fg(theme::TEXT_BRIGHT)
    };
    // 5-space indent on line 2 = rank(3) + marker(2) so the summary
    // visually hangs under line 1's first metadata column.
    let line2 = Line::from(vec![
        Span::raw("     "),
        Span::styled(truncated, summary_style),
    ]);

    // Line 3: last user message snippet, prefixed with `❯` to read as a
    // quoted user prompt. Hidden behind a "—" when the session has nothing
    // captured yet so the row height stays uniform (auto-scroll math
    // depends on a fixed `row_height`).
    let last_msg = session_meta
        .and_then(|m| m.last_user_message.clone())
        .filter(|m| !m.is_empty());
    let (msg_text, msg_style) = if let Some(m) = last_msg {
        // Its `❯ ` prefix is two columns wider than the title's indent, so
        // it ends on the title's right edge, short of the border.
        (
            truncate_with_ellipsis(&m, max_summary_chars.saturating_sub(2)),
            Style::default().fg(theme::SNIPPET),
        )
    } else {
        ("—".to_string(), Style::default().fg(theme::FAINT))
    };
    let line3 = Line::from(vec![
        Span::styled("     ❯ ", Style::default().fg(theme::LABEL)),
        Span::styled(msg_text, msg_style),
    ]);

    let mut lines: Vec<Line<'a>> = std::iter::once(line1)
        .chain(figures_line)
        .chain([line2, line3])
        .collect();
    // Selection bg (SELECTED_BG, matches Daily). Three layers: per-span patch
    // (BOLD transitions leave holes), padding span (trailing cells use
    // widget style not Line::style), Line::style as fallback.
    if is_selected {
        let bg = theme::SELECTED_BG;
        let sel_style = Style::default().bg(bg);
        for line in &mut lines {
            let width = spans_width(&line.spans);
            for span in &mut line.spans {
                span.style = span.style.bg(bg);
            }
            let pad = row_inner_width.saturating_sub(width);
            if pad > 0 {
                line.spans.push(Span::styled(" ".repeat(pad), sel_style));
            }
            line.style = sel_style;
        }
    }

    // Ended-since rows are background context — dim them, except when selected
    // (the selection highlight must stay legible).
    if past_diff == Some(false) && !is_selected {
        for line in &mut lines {
            for span in &mut line.spans {
                span.style = span.style.fg(theme::SUBDUED);
            }
        }
    }

    (lines, fits)
}

/// Lines per Live row: head, title, last prompt; one more once wrapped.
pub(super) const LIVE_ROW_H: usize = 3;
