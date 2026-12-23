//! Tab-independent popups: summary, filter, title edit, projects, help and search.

use crate::view_model::follow_row;
use crate::view_model::projects::project_session_rows;
use crate::view_model::resolved_title;
use unicode_width::UnicodeWidthStr;

use super::{
    Placement, churn_line, cost_style_marked, cost_total_style, detail_popup_area, dialog_area,
    draw_scrollbar, format_cost_marked, hanging_indent, highlight_terms, model_color, popup_block,
    popup_frame, popup_hints, record_cursor_rows, relative_age, render_spark_line,
    search_item_height, spans_width, theme, wrap_line,
};
use crate::text::truncate_with_ellipsis;
use crate::{AppState, SummaryType, search};
use chrono::Local;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};

pub(super) fn draw_summary(frame: &mut Frame, area: Rect, state: &mut AppState) {
    use ratatui::widgets::{Clear, Wrap};

    frame.render_widget(Clear, area);

    let target_info = match &state.summary_type {
        Some(SummaryType::Session(session)) => {
            let time = session
                .day_first_timestamp
                .with_timezone(&Local)
                .format("%H:%M");
            format!("{} @ {}", session.project_name, time)
        }
        Some(SummaryType::Day(day)) => day.date.format("%Y-%m-%d").to_string(),
        None => String::new(),
    };

    // `t` (resume title) only applies to a session summary; a day summary has no
    // single .jsonl to title, so it's omitted from the day-summary footer.
    let is_session = matches!(state.summary_type, Some(SummaryType::Session(_)));
    let mut actions = vec![("q", "close"), ("↑↓", "scroll"), ("r", "regenerate")];
    if is_session {
        actions.push(("t", "write-title"));
    }
    let title = if state.generating_summary {
        format!(" Generating: {target_info} ")
    } else if target_info.is_empty() {
        " Summary ".to_string()
    } else {
        format!(" {target_info} ")
    };

    // Keys on the bottom border, where every other popup puts them; the title
    // carried them here and the bottom border sat empty.
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            title,
            Style::default().fg(theme::PRIMARY).bold(),
        ))
        .border_style(Style::default().fg(theme::PRIMARY));
    if !state.generating_summary {
        block = block.title_bottom(popup_hints(&mut state.layout, area, &actions, Vec::new()));
    }

    let inner = block.inner(area);
    state.layout.summary_popup_area = Some(area);
    frame.render_widget(block, area);

    if state.generating_summary {
        let f = state.animation_frame;
        let slow = f / 2;

        let star_chars = ['·', '✢', '✳', '✶', '✻', '✽'];

        let messages = [
            "Analyzing conversation",
            "Summarizing insights",
            "Distilling patterns",
            "Synthesizing context",
            "Processing thoughts",
        ];
        let msg_idx = (slow / 30) % messages.len();
        let msg = messages[msg_idx];

        let make_starfield = |width: usize, offset: usize| -> Vec<Span> {
            (0..width)
                .map(|i| {
                    let seed = (i * 17 + offset) % 97;
                    let twinkle = (slow + seed) % 48;
                    let (ch, intensity) = if seed.is_multiple_of(7) {
                        let char_idx = (twinkle / 8) % star_chars.len();
                        match twinkle {
                            0..=8 => (star_chars[char_idx], 1.0),
                            9..=20 => (star_chars[(char_idx + 1) % star_chars.len()], 0.7),
                            21..=32 => ('·', 0.4),
                            _ => (' ', 0.0),
                        }
                    } else {
                        (' ', 0.0)
                    };
                    let color = theme::primary_with_intensity(intensity);
                    Span::styled(ch.to_string(), Style::default().fg(color))
                })
                .collect()
        };

        let spinner_idx = (slow / 4) % star_chars.len();
        let spinner: Vec<Span> = (0..6)
            .map(|i| {
                let frame_idx = (spinner_idx + 6 - i) % star_chars.len();
                let intensity = 1.0 - (i as f32 * 0.15);
                let color = theme::primary_with_intensity(intensity as f64);
                Span::styled(
                    format!(" {}", star_chars[frame_idx]),
                    Style::default().fg(color),
                )
            })
            .collect();

        let wave_msg: Vec<Span> = msg
            .chars()
            .enumerate()
            .map(|(i, c)| {
                let wave = ((slow as f32 * 0.12 + i as f32 * 0.25).sin() * 0.25 + 0.75) as f64;
                let color = theme::primary_with_intensity(wave);
                Span::styled(c.to_string(), Style::default().fg(color))
            })
            .collect();

        let dots_phase = (slow / 6) % 4;
        let dots_spans: Vec<Span> = (0..3)
            .map(|i| {
                let visible = i < dots_phase;
                let intensity = if visible { 0.6 } else { 0.15 };
                let color = theme::primary_with_intensity(intensity);
                Span::styled(".", Style::default().fg(color))
            })
            .collect();

        let width = inner.width as usize;
        let center_y = inner.height / 2;

        let lines: Vec<Line> = vec![
            Line::from(make_starfield(width, 0)),
            Line::from(make_starfield(width, 33)),
            Line::from(vec![]),
            Line::from(spinner).alignment(ratatui::layout::Alignment::Center),
            Line::from(vec![]),
            {
                let mut msg_line = wave_msg;
                msg_line.extend(dots_spans);
                Line::from(msg_line).alignment(ratatui::layout::Alignment::Center)
            },
            Line::from(vec![]),
            Line::from(make_starfield(width, 66)),
            Line::from(make_starfield(width, 99)),
        ];

        let total_lines = lines.len() as u16;
        let start_y = center_y.saturating_sub(total_lines / 2);

        let text_area = Rect {
            x: inner.x,
            y: inner.y.saturating_add(start_y),
            width: inner.width,
            height: inner.height.saturating_sub(start_y),
        };

        let loading = Paragraph::new(lines);
        frame.render_widget(loading, text_area);
        return;
    }

    let padded_inner = Rect {
        x: inner.x + 1,
        y: inner.y,
        width: inner.width.saturating_sub(1),
        height: inner.height,
    };

    // Clamp first in its own borrow scope so the content is never cloned
    // per frame just to satisfy the later `set_summary_scroll` call.
    let lines = summary_lines(&state.summary_content);
    let max_scroll = {
        let paragraph = Paragraph::new(lines.clone()).wrap(Wrap { trim: false });
        paragraph
            .line_count(padded_inner.width)
            .saturating_sub(padded_inner.height as usize)
    };
    state.set_summary_scroll(state.summary_scroll().min(max_scroll));

    let paragraph = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((state.summary_scroll() as u16, 0));
    frame.render_widget(paragraph, padded_inner);
}

/// The AI summary prompt asks for markdown, so the popup has to render it —
/// `## Goal` and `**none**` shown as source put the markup in front of the
/// reader. Handles the three shapes that prompt produces: `##` headings,
/// `**bold**` runs, and `-` bullets.
pub(super) fn summary_lines(text: &str) -> Vec<Line<'static>> {
    text.lines().map(summary_line).collect()
}

pub(super) fn summary_line(raw: &str) -> Line<'static> {
    let trimmed = raw.trim_start();
    let indent = &raw[..raw.len() - trimmed.len()];

    if let Some(rest) = trimmed
        .strip_prefix("## ")
        .or_else(|| trimmed.strip_prefix("# "))
    {
        return Line::from(Span::styled(
            format!("{indent}{}", rest.trim()),
            Style::default().fg(theme::PRIMARY).bold(),
        ));
    }
    // `-` and `*` both appear; a bullet glyph reads as a list without the
    // marker competing with the `**bold**` runs on the same line.
    let (prefix, body) = match trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        Some(rest) => (format!("{indent}• "), rest),
        None => (indent.to_string(), trimmed),
    };

    let mut spans = vec![Span::styled(prefix, Style::default().fg(theme::LABEL))];
    spans.extend(bold_runs(body));
    Line::from(spans)
}

/// Splits on `**` pairs. An unmatched `**` stays literal rather than turning
/// the rest of the line bold — a truncated generation must not restyle it all.
pub(super) fn bold_runs(body: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find("**") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("**") else { break };
        if open > 0 {
            spans.push(Span::raw(rest[..open].to_string()));
        }
        spans.push(Span::styled(
            after[..close].to_string(),
            Style::default().fg(theme::TEXT_BRIGHT).bold(),
        ));
        rest = &after[close + 2..];
    }
    if !rest.is_empty() {
        spans.push(Span::raw(rest.to_string()));
    }
    spans
}

pub(super) fn draw_filter_popup(frame: &mut Frame, area: Rect, state: &mut crate::AppState) {
    use ratatui::widgets::Clear;

    let total_items = crate::PeriodFilter::ALL_VARIANTS.len() + 1;
    // Input-mode adds: blank + input row, plus an error row when invalid.
    let extra_lines: u16 = if state.filter_input_mode() {
        if state.filter_input_error() { 3 } else { 2 }
    } else {
        0
    };
    // Widened to fit the format hint:
    // `YYYY · YYYY-MM · YYYY-MM-DD · YYYY-MM-DD..YYYY-MM-DD` (~58 chars).
    let popup_area = dialog_area(area, 60, total_items as u16 + 4 + extra_lines);

    state.layout.filter_popup_area = Some(popup_area);
    frame.render_widget(Clear, popup_area);

    let mut lines: Vec<Line> = Vec::new();
    for (i, variant) in crate::PeriodFilter::ALL_VARIANTS.iter().enumerate() {
        let is_selected = i == state.filter_popup_selected() && !state.filter_input_mode();
        let is_current = *variant == state.period_filter;

        let marker = if is_current { "●" } else { " " };
        let range_label = variant.date_range_label();
        let text = if range_label.is_empty() {
            format!(" {} {}", marker, variant.label())
        } else {
            format!(" {} {} {}", marker, variant.label(), range_label)
        };

        let style = if is_selected {
            Style::default()
                .fg(theme::TEXT_BRIGHT)
                .bg(theme::SELECTED_BG)
                .add_modifier(Modifier::BOLD)
        } else if is_current {
            Style::default().fg(theme::PRIMARY)
        } else {
            Style::default().fg(theme::VALUE)
        };

        lines.push(Line::from(Span::styled(text, style)));
    }

    let custom_idx = crate::PeriodFilter::ALL_VARIANTS.len();
    let is_custom_selected =
        state.filter_popup_selected() == custom_idx && !state.filter_input_mode();
    let is_custom_current = matches!(state.period_filter, crate::PeriodFilter::Custom(_, _));
    let custom_marker = if is_custom_current { "●" } else { " " };
    let custom_label = if is_custom_current {
        format!(
            " {} Custom {}",
            custom_marker,
            state.period_filter.date_range_label()
        )
    } else {
        format!(" {custom_marker} Custom...")
    };
    let custom_style = if is_custom_selected {
        Style::default()
            .fg(theme::TEXT_BRIGHT)
            .bg(theme::SELECTED_BG)
            .add_modifier(Modifier::BOLD)
    } else if is_custom_current {
        Style::default().fg(theme::PRIMARY)
    } else {
        Style::default().fg(theme::VALUE)
    };
    lines.push(Line::from(Span::styled(custom_label, custom_style)));

    if let Some(filter_input) = state.filter_input().filter(|_| state.filter_input_mode()) {
        lines.push(Line::from(""));
        let input_color = if state.filter_input_error() {
            theme::ERROR
        } else {
            theme::TEXT_BRIGHT
        };
        let mut spans = vec![Span::styled("   ", Style::default().fg(theme::LABEL))];
        spans.extend(filter_input.render_spans(
            "> ",
            Style::default().fg(input_color),
            Style::default().fg(theme::TEXT_BRIGHT).bg(theme::PRIMARY),
        ));
        lines.push(Line::from(spans));
        if state.filter_input_error() {
            let why = crate::PeriodFilter::check_custom(
                &filter_input.text,
                chrono::Local::now().date_naive(),
            )
            .err()
            .unwrap_or("Invalid period");
            lines.push(Line::from(Span::styled(
                format!("   ⚠ {why}"),
                Style::default().fg(theme::ERROR),
            )));
        }
    }

    let footer = if state.filter_input_mode() {
        popup_hints(
            &mut state.layout,
            popup_area,
            &[("Enter", "apply"), ("Esc", "cancel")],
            vec![Span::styled(
                "· YYYY · YYYY-MM · YYYY-MM-DD · YYYY-MM-DD..YYYY-MM-DD ",
                Style::default().fg(theme::LABEL),
            )],
        )
    } else {
        popup_hints(
            &mut state.layout,
            popup_area,
            &[
                ("↑↓", "nav"),
                ("Enter", "apply"),
                ("0-9", "type-a-date"),
                ("Esc", "close"),
            ],
            Vec::new(),
        )
    };

    let popup = Paragraph::new(lines).block(popup_block(" Filter Period ").title_bottom(footer));

    frame.render_widget(popup, popup_area);
}

pub(super) fn draw_title_edit_popup(frame: &mut Frame, area: Rect, state: &mut crate::AppState) {
    use ratatui::widgets::Clear;

    let popup_area = dialog_area(area, 72, 5);
    // Without this, `handle_mouse_click` sees no popup area and treats a
    // click INSIDE the editor as outside → dismisses and drops the edit.
    state.layout.active_popup_area = Some(popup_area);
    frame.render_widget(Clear, popup_area);

    let Some(title_input) = state.title_input() else {
        return;
    };
    let mut input_spans = vec![Span::raw("  ")];
    input_spans.extend(title_input.render_spans(
        "> ",
        Style::default().fg(theme::TEXT_BRIGHT),
        Style::default().fg(theme::TEXT_BRIGHT).bg(theme::PRIMARY),
    ));
    let lines = vec![Line::from(input_spans)];

    let popup = Paragraph::new(lines).block(popup_block(" Edit session title ").title_bottom(
        popup_hints(
            &mut state.layout,
            popup_area,
            &[("Enter", "save"), ("^R", "AI-generate"), ("Esc", "cancel")],
            Vec::new(),
        ),
    ));
    frame.render_widget(popup, popup_area);
}

pub(super) fn draw_project_popup(frame: &mut Frame, area: Rect, state: &mut crate::AppState) {
    use ratatui::widgets::Clear;

    let view = state.project_popup_view();
    let total = view.len() + 1;
    // The list, then a rule and two lines about the row under the cursor.
    const DETAIL_ROWS: u16 = 3;
    let popup_height = total.min(20) as u16 + DETAIL_ROWS + 2;
    let popup_area = popup_frame(area, state.layout.popup_body, 100, popup_height).rect();
    let (popup_width, popup_height) = (popup_area.width, popup_area.height);
    state.layout.project_popup_area = Some(popup_area);
    frame.render_widget(Clear, popup_area);

    let inner_width = popup_width.saturating_sub(2) as usize;
    let list_rows = popup_height.saturating_sub(2 + DETAIL_ROWS) as usize;
    let sel = state.project_popup_selected().min(total - 1);
    let mut scroll = state.project_popup_scroll();
    if sel < scroll {
        scroll = sel;
    } else if list_rows > 0 && sel >= scroll + list_rows {
        scroll = sel + 1 - list_rows;
    }
    state.set_project_popup_scroll(scroll);
    state.layout.project_popup_list_area = Some(Rect::new(
        popup_area.x + 1,
        popup_area.y + 1,
        inner_width as u16,
        list_rows as u16,
    ));

    let rows = state.project_rows.as_deref().unwrap_or_default();
    let today = chrono::Local::now().date_naive();
    let now = chrono::Utc::now();
    let cols = ProjectColumns::fit(inner_width);
    let mut lines: Vec<Line> = Vec::new();
    for i in scroll..(scroll + list_rows).min(total) {
        let row = i.checked_sub(1).map(|v| &rows[view[v]]);
        let is_current = match row {
            None => state.project_filter.is_none(),
            Some(r) => state.project_filter.as_deref() == Some(r.name.as_str()),
        };
        let style = if i == sel {
            Style::default()
                .fg(theme::TEXT_BRIGHT)
                .bg(theme::SELECTED_BG)
                .add_modifier(Modifier::BOLD)
        } else if is_current {
            Style::default().fg(theme::PRIMARY)
        } else {
            Style::default().fg(theme::PROJECT)
        };
        let marker = if is_current { "●" } else { " " };
        let line = match row {
            // "All" clears the filter whatever the query, so it totals every row.
            None => cols.row(
                &format!(" {marker} All"),
                None,
                rows.iter().map(|r| r.sessions).sum(),
                rows.iter().map(|r| r.cost).sum(),
                rows.iter().any(|r| r.unpriced),
                rows.iter().map(|r| r.work_tokens).sum(),
                None,
            ),
            Some(r) => cols.row(
                &format!(" {marker} {}", state.project_label(&r.name)),
                Some(&render_spark_line(today, ProjectColumns::SPARK, |d| {
                    r.daily_work_tokens.get(&d).copied().unwrap_or(0) as f64
                })),
                r.sessions,
                r.cost,
                r.unpriced,
                r.work_tokens,
                Some(relative_age((now - r.last).num_seconds())),
            ),
        };
        lines.push(Line::from(Span::styled(line, style)));
    }
    if view.is_empty() {
        lines.push(Line::from(Span::styled(
            "   No project matches",
            Style::default().fg(theme::PLACEHOLDER),
        )));
    }
    while lines.len() < list_rows {
        lines.push(Line::from(""));
    }
    lines.push(Line::from(Span::styled(
        "─".repeat(inner_width),
        Style::default().fg(theme::BORDER),
    )));
    let detail = sel
        .checked_sub(1)
        .and_then(|i| view.get(i))
        .map(|&v| &rows[v]);
    lines.extend(project_detail_lines(detail, inner_width));

    let query = state.project_popup_query();
    let title = if query.is_empty() {
        format!(
            " Filter Project · {} · type to find ",
            state.project_popup_sort.label()
        )
    } else {
        format!(
            " Filter Project · {} · find: {query}▏ ",
            state.project_popup_sort.label()
        )
    };
    let footer = popup_hints(
        &mut state.layout,
        popup_area,
        &[
            ("↑↓", "nav"),
            ("Enter", "apply"),
            ("Tab", "sort"),
            ("Esc", "close"),
        ],
        Vec::new(),
    );
    let title = truncate_with_ellipsis(&title, usize::from(popup_area.width.saturating_sub(2)));
    let popup = Paragraph::new(lines).block(popup_block(&title).title_bottom(footer));
    frame.render_widget(popup, popup_area);
}

/// The picker's columns after the name, each kept only while the name still
/// has room: activity goes first, then sessions, then cost.
pub(super) struct ProjectColumns {
    pub(super) spark: bool,
    pub(super) sessions: bool,
    pub(super) cost: bool,
    pub(super) width: usize,
}

impl ProjectColumns {
    const SPARK: usize = 14;
    const NAME_MIN: usize = 18;
    /// `tokens` and the age, the columns every width keeps.
    const BASE: usize = 7 + 10;

    pub(super) fn fit(width: usize) -> Self {
        let room = |extra: usize| width >= Self::NAME_MIN + Self::BASE + extra;
        let cost = room(9);
        let sessions = cost && room(9 + 8);
        let spark = sessions && room(9 + 8 + Self::SPARK + 2);
        Self {
            spark,
            sessions,
            cost,
            width,
        }
    }

    pub(super) fn row(
        &self,
        name: &str,
        spark: Option<&str>,
        sessions: usize,
        cost: f64,
        unpriced: bool,
        tokens: u64,
        age: Option<String>,
    ) -> String {
        let mut tail = String::new();
        if self.spark {
            tail.push_str(&format!("  {:<w$}", spark.unwrap_or(""), w = Self::SPARK));
        }
        if self.sessions {
            tail.push_str(&format!("{:>8}", format!("{sessions} ses")));
        }
        if self.cost {
            tail.push_str(&format!("{:>9}", format_cost_marked(cost, unpriced, 0)));
        }
        tail.push_str(&format!("{:>7}", crate::format_number(tokens)));
        tail.push_str(&format!("{:>10}", age.unwrap_or_default()));
        let name_w = self
            .width
            .saturating_sub(unicode_width::UnicodeWidthStr::width(tail.as_str()));
        format!("{}{tail}", crate::text::fit_width(name, name_w))
    }
}

/// Two lines on the row under the cursor: where and when, then what it ran on.
pub(super) fn project_detail_lines(
    row: Option<&crate::state::ProjectRow>,
    width: usize,
) -> Vec<Line<'static>> {
    let label = Style::default().fg(theme::LABEL);
    let Some(r) = row else {
        return vec![
            Line::from(Span::styled(" Every project, unfiltered", label)),
            Line::from(""),
        ];
    };
    let path = crate::text::truncate_with_ellipsis(&r.name, width.saturating_sub(40));
    let last = r.last.with_timezone(&chrono::Local).date_naive();
    let first_line = format!(
        " {path} · {} → {} · {}",
        r.first.format("%Y-%m-%d"),
        last.format("%Y-%m-%d"),
        crate::text::count_noun(r.sessions, "session")
    );
    let model = r
        .top_model
        .as_ref()
        .map(|(m, share)| format!("mostly {m} ({:.0}%)", share * 100.0));
    let mut second = vec![model.unwrap_or_default()];
    if r.branches > 0 {
        second.push(format!(
            "{} branch{}",
            r.branches,
            if r.branches == 1 { "" } else { "es" }
        ));
    }
    second.push(format!(
        "{} work tokens",
        crate::format_number(r.work_tokens)
    ));
    vec![
        Line::from(Span::styled(first_line, Style::default().fg(theme::VALUE))),
        Line::from(Span::styled(format!(" {}", second.join(" · ")), label)),
    ]
}

/// `items` two columns in, three spaces apart, packed onto as few lines no
/// wider than `width` as fit; an item never splits across lines.
pub(super) fn pack_items(items: Vec<Vec<Span<'static>>>, width: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut used = 0;
    for item in items {
        let w = spans_width(&item);
        match lines.last_mut() {
            Some(line) if used + 3 + w <= width => {
                line.push(Span::raw("   "));
                used += 3 + w;
                line.extend(item);
            }
            _ => {
                used = 2 + w;
                let mut line = vec![Span::raw("  ")];
                line.extend(item);
                lines.push(line);
            }
        }
    }
    lines.into_iter().map(Line::from).collect()
}

/// Per-project drilldown popup. Aggregates data for the single project
/// identified by `state.project_detail_path`: total tokens / cost / sessions,
/// 30-day trend sparklines, model + tool composition, and the most recent
/// sessions. Opened from the Projects detail popup via Enter.
pub(super) fn draw_project_detail_popup(frame: &mut Frame, area: Rect, state: &mut AppState) {
    use ratatui::widgets::Clear;

    let today = chrono::Local::now().date_naive();
    let path = state.project_detail_path().to_string();
    if path.is_empty() {
        state.active_popup = crate::ActivePopup::None;
        return;
    }

    // The size every detail popup shares, so drilling in from the Projects
    // list does not shrink the view.
    let popup_area = detail_popup_area(area, state.layout.popup_body).rect();
    let (popup_width, popup_height) = (popup_area.width, popup_area.height);
    state.layout.active_popup_area = Some(popup_area);
    frame.render_widget(Clear, popup_area);

    // Aggregate everything in one pass over the daily groups so we don't walk
    // `state.daily_groups` three times.
    let calculator = crate::aggregator::CostCalculator::global();
    let mut total_tokens: u64 = 0;
    let mut total_cost: f64 = 0.0;
    let mut total_turns: u64 = 0;
    let mut project_churn = crate::domain::LineChurn::default();
    // Dedup by file_path: one logical session can span multiple days, and
    // `daily_groups` carries one entry per (session, day). The Projects panel
    // counts unique files, so this view must too — otherwise the same number
    // disagrees across surfaces.
    let mut unique_sessions: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();
    let mut session_day_count: usize = 0;
    let mut first_seen: Option<chrono::NaiveDate> = None;
    let mut last_seen: Option<chrono::NaiveDate> = None;
    let mut model_cost: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    let mut tool_count: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut daily_tokens: std::collections::HashMap<chrono::NaiveDate, u64> =
        std::collections::HashMap::new();
    let mut daily_cost: std::collections::HashMap<chrono::NaiveDate, f64> =
        std::collections::HashMap::new();
    let mut active_days_set: std::collections::HashSet<chrono::NaiveDate> =
        std::collections::HashSet::new();
    let mut project_unpriced = false;
    let mut unpriced_models: std::collections::HashSet<String> = std::collections::HashSet::new();
    for group in &state.daily_groups {
        for session in &group.sessions {
            if session.project_name != path {
                continue;
            }
            // The subagent rule: what a session spends or does counts its
            // subagents; session counts, turns and the rows stay the user's.
            let sess_tokens = session.work_tokens();
            let sess_cost: f64 = session.cost(calculator);
            let sess_unpriced = session.has_unpriced_model(calculator);
            total_tokens += sess_tokens;
            total_cost += sess_cost;
            project_unpriced |= sess_unpriced;
            for (model, tokens) in &session.day_tokens_by_model {
                let c = calculator.calculate_cost(tokens, Some(model));
                let normalized = crate::aggregator::normalize_model_name(model);
                if c.is_none() {
                    unpriced_models.insert(normalized.clone());
                }
                *model_cost.entry(normalized).or_insert(0.0) += c.unwrap_or(0.0);
            }
            *daily_tokens.entry(group.date).or_insert(0) += sess_tokens;
            *daily_cost.entry(group.date).or_insert(0.0) += sess_cost;
            active_days_set.insert(group.date);
            project_churn.add(session.line_churn);
            for (tool, count) in &session.day_tool_usage {
                *tool_count.entry(tool.clone()).or_insert(0) += count;
            }
            first_seen = Some(first_seen.map_or(group.date, |d| d.min(group.date)));
            last_seen = Some(last_seen.map_or(group.date, |d| d.max(group.date)));
            if session.is_subagent {
                continue;
            }
            unique_sessions.insert(session.file_path.clone());
            session_day_count += 1;
            total_turns += session.day_prompts;
        }
    }

    let label = state.project_label(&path);
    let label_dim = Style::default().fg(theme::LABEL);
    let primary_bold = Style::default().fg(theme::PRIMARY).bold();

    // No leading blank: the title is rendered on the top border line, so a
    // `Line::from("")` here would push every section down one row from the
    // convention used by Dashboard / Insights / Tools detail popups.
    let mut content: Vec<Line> = Vec::new();

    // Every total here folds the view, so the title names a view that is not
    // the project's whole history.
    let active_days = active_days_set.len();
    let span = match (first_seen, last_seen) {
        (Some(f), Some(l)) if f == l => f.format("%Y-%m-%d").to_string(),
        (Some(f), Some(l)) => format!("{}..{}", f.format("%Y-%m-%d"), l.format("%Y-%m-%d")),
        _ => "—".to_string(),
    };
    let scope = match state.period_filter {
        crate::PeriodFilter::All => " Lifetime totals".to_string(),
        f => format!(" Totals · {} {}", f.label(), f.date_range_label()),
    };
    content.push(Line::from(Span::styled(
        scope.trim_end().to_string(),
        Style::default().fg(theme::PRIMARY).bold(),
    )));
    // Sessions = unique files (matches Projects panel "N ses"). The dim
    // suffix exposes "session-days" so users who notice both numbers in the
    // sparkline / Recent rows know which one they're looking at. Suppressed
    // when no session spans multiple days — the parenthetical would just
    // restate the headline.
    let unique_session_count = unique_sessions.len();
    let session_day_suffix = if session_day_count > unique_session_count {
        format!(" ({session_day_count} session-days)")
    } else {
        String::new()
    };
    // Active days moved to the Range line so the top row stays under the
    // popup's inner width (88 cols) even when `(N session-days)` is shown.
    let wrap_w = usize::from(popup_width).saturating_sub(3);
    content.extend(pack_items(
        vec![
            vec![
                Span::styled("Cost  ", label_dim),
                Span::styled(
                    format_cost_marked(total_cost, project_unpriced, 2),
                    cost_total_style(project_unpriced),
                ),
            ],
            vec![
                Span::styled("Tokens ", label_dim),
                Span::styled(crate::format_number(total_tokens), primary_bold),
            ],
            vec![
                Span::styled("Sessions ", label_dim),
                Span::styled(format!("{unique_session_count}"), primary_bold),
                Span::styled(session_day_suffix, label_dim),
            ],
            vec![
                Span::styled("Prompts ", label_dim),
                Span::styled(crate::format_number(total_turns), primary_bold),
            ],
        ],
        wrap_w,
    ));
    content.extend(pack_items(
        vec![
            vec![
                Span::styled("Range ", label_dim),
                Span::styled(span, Style::default().fg(theme::VALUE)),
            ],
            vec![
                Span::styled("Active ", label_dim),
                Span::styled(format!("{active_days}d"), primary_bold),
            ],
        ],
        wrap_w,
    ));
    content.push(churn_line("  Edits ", project_churn, label_dim));
    content.push(Line::from(""));

    // 30-day sparklines: daily token volume and daily cost. Adapts to popup
    // width so the leftmost column stays under the label even on narrow terms.
    let spark_days = (popup_width as usize).saturating_sub(18).clamp(7, 30);
    let tokens_spark = render_spark_line(today, spark_days, |d| {
        daily_tokens.get(&d).copied().unwrap_or(0) as f64
    });
    let cost_spark = render_spark_line(today, spark_days, |d| {
        daily_cost.get(&d).copied().unwrap_or(0.0)
    });
    content.push(Line::from(Span::styled(
        format!(" Trailing {spark_days} days (one cell per day)"),
        Style::default().fg(theme::PRIMARY).bold(),
    )));
    content.push(Line::from(vec![
        Span::styled("  Tokens   ", label_dim),
        Span::styled(tokens_spark, Style::default().fg(theme::PRIMARY)),
    ]));
    content.push(Line::from(vec![
        Span::styled("  $/day    ", label_dim),
        Span::styled(cost_spark, Style::default().fg(theme::PRIMARY)),
    ]));
    content.push(Line::from(""));

    // Top models by cost share (cumulative across all days). Unpriced models
    // must keep the section alive (their share is unknown, not zero) — hiding
    // it would erase the only clue that the project's cost is a lower bound.
    if total_cost > 0.0 || !unpriced_models.is_empty() {
        let mut models: Vec<(String, f64)> = model_cost.into_iter().collect();
        models.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        content.push(Line::from(Span::styled(
            " Models — by cost share",
            Style::default().fg(theme::PRIMARY).bold(),
        )));
        for (name, cost) in models.iter().take(5) {
            let unknown = unpriced_models.contains(name);
            let pct_str = if unknown {
                "—".to_string()
            } else {
                crate::text::format_pct_f64(*cost, total_cost)
            };
            let clr = model_color(name);
            let bar_w = usize::from(popup_width).saturating_sub(34).clamp(3, 18);
            let filled = if total_cost > 0.0 {
                ((cost / total_cost) * bar_w as f64).round() as usize
            } else {
                0
            };
            let bar = crate::text::hbar(filled, bar_w);
            content.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(bar, Style::default().fg(clr)),
                Span::styled(format!("  {name:<14}"), Style::default().fg(clr)),
                Span::styled(
                    format!("{} ", format_cost_marked(*cost, unknown, 0)),
                    cost_total_style(unknown),
                ),
                Span::styled(pct_str, label_dim),
            ]));
        }
        content.push(Line::from(""));
    }

    // Top tools (inline).
    if !tool_count.is_empty() {
        let mut tools: Vec<(String, usize)> = tool_count
            .into_iter()
            .filter(|(name, c)| !name.is_empty() && *c > 0)
            .collect();
        // Tiebreaker: alphabetical by tool name. Without this, tools with
        // equal call counts shuffle between frames because they come from
        // a HashMap whose iteration order is randomized per instance.
        tools.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let inner_w = popup_width.saturating_sub(4) as usize;
        let mut current = String::from("  ");
        let mut tool_lines: Vec<Line> = Vec::new();
        for (name, count) in tools.iter().take(12) {
            let calls = format!("({count})");
            // A name too long for a row of its own gives way to its count.
            let short = truncate_with_ellipsis(
                &crate::aggregator::format_tool_short(name),
                inner_w.saturating_sub(4 + calls.len()),
            );
            let chunk = format!("{short}{calls}  ");
            if current.width() + chunk.width() > inner_w && current.trim() != "" {
                tool_lines.push(Line::from(Span::styled(
                    std::mem::take(&mut current),
                    label_dim,
                )));
                current = format!("  {chunk}");
            } else {
                current.push_str(&chunk);
            }
        }
        if !current.trim().is_empty() {
            tool_lines.push(Line::from(Span::styled(current, label_dim)));
        }
        if !tool_lines.is_empty() {
            content.push(Line::from(Span::styled(
                " Tools — by call count",
                Style::default().fg(theme::PRIMARY).bold(),
            )));
            content.extend(tool_lines);
            content.push(Line::from(""));
        }
    }

    // Recent sessions. Column header matches the row layout below so a
    // reader doesn't have to decode each row's positional meaning.
    const RECENT_HEADER: &str = "      date       branch   duration   tokens     cost      model";
    // Narrower than the one-line table, a row splits after its date and
    // branch, and the header splits the same way.
    let split_rows = RECENT_HEADER.len() > wrap_w;
    content.push(Line::from(Span::styled(
        " Recent session-days — newest first",
        Style::default().fg(theme::PRIMARY).bold(),
    )));
    let header_style = Style::default().fg(theme::LABEL);
    if split_rows {
        content.push(Line::from(Span::styled("      date  branch", header_style)));
        content.push(Line::from(Span::styled(
            "      duration  tokens  cost  model",
            header_style,
        )));
    } else {
        content.push(Line::from(Span::styled(RECENT_HEADER, header_style)));
    }
    let rows = project_session_rows(state, &path);
    let cursor = state
        .project_detail_cursor()
        .min(rows.len().saturating_sub(1));
    let mut cursor_line = content.len();
    let mut row_starts = Vec::with_capacity(rows.len());
    let mut spend_by_day = std::collections::HashMap::new();
    for (i, (group, session)) in rows.iter().enumerate() {
        row_starts.push(content.len());
        // The row folds in its subagents so it matches the Daily row.
        let subagents = spend_by_day
            .entry(group.date)
            .or_insert_with(|| group.subagent_spend_by_parent())
            .get(session.file_path.as_path())
            .copied()
            .unwrap_or_default();
        let tokens = session.work_tokens() + subagents.work_tokens;
        let cost = session.cost(calculator) + subagents.cost;
        let unpriced = session.has_unpriced_model(calculator) || subagents.unpriced;
        let model_short = session
            .day_model()
            .map_or_else(|| "?".to_string(), crate::aggregator::normalize_model_name);
        let dur_str = crate::text::format_duration_mins(session.day_duration_mins().max(1));
        let selected = i == cursor;
        if selected {
            cursor_line = content.len();
        }
        let (marker, bg) = if selected {
            ("▶ ", Style::default().bg(theme::SELECTED_BG))
        } else {
            ("  ", Style::default())
        };
        let figures = |dur: String, tokens: String| {
            vec![
                Span::styled(dur, label_dim),
                Span::styled(tokens, Style::default().fg(theme::PRIMARY)),
                Span::styled(
                    format!("  {}", format_cost_marked(cost, unpriced, 2)),
                    cost_style_marked(cost, unpriced),
                ),
                Span::styled(
                    format!("  [{model_short}]"),
                    Style::default().fg(model_color(&model_short)),
                ),
            ]
        };
        let tail = if split_rows {
            let mut tail = vec![Span::raw("      ")];
            tail.extend(figures(
                dur_str,
                format!("  {}", crate::format_number(tokens)),
            ));
            tail
        } else {
            figures(
                format!("  {dur_str:>6}  "),
                format!("{:>9}", crate::format_number(tokens)),
            )
        };
        let mut row = vec![
            Span::styled(format!("{marker}{:>2}. ", i + 1), label_dim),
            Span::styled(
                group.date.format("%Y-%m-%d").to_string(),
                Style::default().fg(theme::TIME),
            ),
        ];
        // A long branch gives way to the figures sharing its line.
        let shares_line = if split_rows { 0 } else { spans_width(&tail) };
        let branch_w = wrap_w.saturating_sub(spans_width(&row) + shares_line);
        if let Some(b) = &session.git_branch {
            let name = b.split('/').next_back().unwrap_or(b);
            row.push(Span::styled(
                truncate_with_ellipsis(&format!(" #{name}"), branch_w),
                Style::default().fg(theme::BRANCH),
            ));
        }
        if split_rows {
            content.push(Line::from(row).style(bg));
            content.extend(wrap_line(Line::from(tail).style(bg), wrap_w, 6));
        } else {
            row.extend(tail);
            content.push(Line::from(row).style(bg));
        }
        // What the session was about, as Daily and Activity name it; the id
        // stands in only when it has no title of any kind.
        let title = resolved_title(&state.session_titles, session).map_or_else(
            || {
                session
                    .file_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("?")
                    .to_string()
            },
            str::to_string,
        );
        content.push(
            Line::from(Span::styled(
                format!(
                    "      {}",
                    truncate_with_ellipsis(&title, usize::from(popup_width).saturating_sub(10))
                ),
                Style::default().fg(if selected {
                    theme::TITLE
                } else {
                    theme::SNIPPET
                }),
            ))
            .style(bg),
        );
    }

    let visible_height = popup_height.saturating_sub(2) as usize;
    let max_scroll = content.len().saturating_sub(visible_height);
    let row_end = |i: usize| row_starts.get(i + 1).copied().unwrap_or(content.len());
    let cursor_h = row_end(cursor).saturating_sub(cursor_line).max(1);
    let scroll = follow_row(
        state.project_detail_scroll(),
        cursor_line,
        cursor_h,
        visible_height,
        cursor == 0,
    )
    .min(max_scroll);
    state.set_project_detail_scroll(scroll);
    state.set_project_detail_cursor(cursor);
    let row_lines: Vec<(usize, usize)> = row_starts
        .iter()
        .enumerate()
        .map(|(i, &start)| (start, row_end(i) - start))
        .collect();
    record_cursor_rows(state, popup_area, &row_lines, scroll);

    // Footer aligned with the other detail popups (CLAUDE.md "Footer /
    // title_bottom Format"): `key: action` with colon+space, `▲▼` for the
    // can-scroll indicator (not `↑↓` — those are reserved for keybind
    // hints), and a position chip `[N/M project-label]` mirroring the
    // Insights detail's `[N/M panel]`.
    let can_scroll_up = scroll > 0;
    let can_scroll_down = scroll + visible_height < content.len();
    let scroll_indicator = if can_scroll_up && can_scroll_down {
        " ▲▼ "
    } else if can_scroll_up {
        " ▲ "
    } else if can_scroll_down {
        " ▼ "
    } else {
        ""
    };
    let project_total = state.stats.project_stats.len();
    let project_pos = state.dashboard_scroll[crate::DashPanel::Projects] + 1;
    let position_chip = if project_total > 0 {
        format!(" [{project_pos}/{project_total} {label}] ")
    } else {
        String::new()
    };

    // The label is the short name; the path tells same-named projects apart.
    let title = if label == path {
        format!(" Project · {label} ")
    } else {
        format!(" Project · {label} · {path} ")
    };
    let footer = popup_hints(
        &mut state.layout,
        popup_area,
        &[("↑↓", "session"), ("Enter", "info"), ("q/Esc", "back")],
        vec![
            Span::styled(scroll_indicator, Style::default().fg(theme::WARNING)),
            Span::styled(position_chip, Style::default().fg(theme::PRIMARY)),
        ],
    );
    let block = popup_block(&title).title_bottom(footer);
    let paragraph = ratatui::widgets::Paragraph::new(content)
        .scroll((scroll as u16, 0))
        .block(block);
    frame.render_widget(paragraph, popup_area);
}

pub(super) fn draw_help_popup(frame: &mut Frame, area: Rect, state: &mut AppState) {
    use ratatui::widgets::Clear;

    let popup_area = popup_frame(area, state.layout.popup_body, 76, 44).rect();
    let popup_width = popup_area.width;

    state.layout.active_popup_area = Some(popup_area);
    frame.render_widget(Clear, popup_area);

    let mut content = vec![
        Line::from(Span::styled(
            "  Global",
            Style::default().fg(theme::HEADER).bold(),
        )),
        Line::from("  Tab / 1-4     Switch tabs (Dashboard/Live/Daily/Insights)"),
        Line::from("  /             Search sessions (inline filters supported)"),
        Line::from("                ↑↓ navigate results · ↑ recalls history while empty"),
        Line::from("                filter:live|paused|busy|today|week|month"),
        Line::from("                filter:date:Y-M-D"),
        Line::from("                project:NAME · branch:NAME · model:NAME"),
        Line::from("  f             Open period filter"),
        Line::from("                MCP stale is judged at a past period's last day"),
        Line::from("  p             Open project filter"),
        Line::from("  m             Open pinned-sessions view (header shows `*N` count)"),
        Line::from("                J / K in the pin list reorders the focused entry"),
        Line::from("  ?             Show this help"),
        Line::from("  q             Quit (press twice to confirm)"),
        Line::from("  Popups        u/d page · g/G top/end in every scrolling popup"),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Dashboard ", Style::default().fg(theme::HEADER).bold()),
            Span::styled("(Tab 1)", Style::default().fg(theme::LABEL)),
        ]),
        Line::from("  ←/→ h/l       Switch panels"),
        Line::from("  ↑/↓ j/k       Scroll panel content"),
        Line::from("  Enter         Expand panel detail"),
        Line::from("  Projects detail: j/k move cursor, click row to select,"),
        Line::from("                   Enter / double-click → per-project popup"),
        Line::from("                   s toggles sort (recent ↔ tokens)"),
        Line::from("  Models/Languages: s toggles sort (recent ↔ tokens)"),
        Line::from(""),
        Line::from(vec![Span::styled(
            "  Ecosystem detail popup",
            Style::default().fg(theme::HEADER).bold(),
        )]),
        Line::from("  ←/→ h/l Tab   Switch section (Tools/Skills/Commands/Subagents)"),
        Line::from("  1-4           Jump to section"),
        Line::from("  ↑/↓ j/k       Scroll within section"),
        Line::from("  PgUp/PgDn u/d Page scroll (10 lines)"),
        Line::from("  Home/End g/G  Jump to top / bottom"),
        Line::from("  Enter/Space   (Tools) Expand/collapse MCP server"),
        Line::from("  o / c         (Tools) Open all / close all MCP servers"),
        Line::from("  s             Toggle sort (recent ↔ calls), all sections"),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Live ", Style::default().fg(theme::HEADER).bold()),
            Span::styled("(Tab 2)", Style::default().fg(theme::LABEL)),
        ]),
        Line::from("  ↑/↓ j/k       Select session (waiting → busy → today → older → paused)"),
        Line::from("  Enter         Session details (pid / status)"),
        Line::from("                in details: Enter opens the conversation"),
        Line::from("  Space         Pin / unpin (same as Daily)"),
        Line::from("  y             Copy `cd ... && claude -r UUID` to clipboard"),
        Line::from("  s             Session summary (AI)"),
        Line::from("  ←/→ h/l       Time-travel: step back/forward through frozen snapshots"),
        Line::from("  t             Edit session title"),
        Line::from("  T             Jump back to the live now view"),
        Line::from("  v             Cycle pane layout (split / active / paused)"),
        Line::from("  /             Search, pre-filtered to filter:live"),
        Line::from("  Glyphs        🟡 waiting for you · 🟢 busy · ◉ today · ○ older"),
        Line::from("                ⏸ paused · ⟳ alive in prior run"),
        Line::from("                past snapshot: ● still live now · · ended since"),
        Line::from("  Cache         ●Nm warm N more min · ↻$ rewrite cost, API rates"),
        Line::from("  Σ             Tokens and cost over every day of the session"),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Daily ", Style::default().fg(theme::HEADER).bold()),
            Span::styled("(Tab 3)", Style::default().fg(theme::LABEL)),
        ]),
        Line::from("  ←/→ h/l       Navigate days"),
        Line::from("  ↑/↓ j/k       Select session (or scroll breakdown)"),
        Line::from("  ↑ past top    Focus breakdown, then activity · Enter opens it"),
        Line::from("  t             Edit session title"),
        Line::from("  T             Jump to today"),
        Line::from("  Enter         Session details (also double-click)"),
        Line::from("                in details: Enter opens the conversation"),
        Line::from("  ⇧Enter / C    Open conversation in a new pane"),
        Line::from("  Space         Pin / unpin session"),
        Line::from("  y             Copy `cd ... && claude -r UUID` to clipboard"),
        Line::from("  s / S         Session / Day summary (AI)"),
        Line::from("                in popup: r regenerate · t write resume title"),
        Line::from("  Glyphs        · started this day · » continued from an earlier day"),
        Line::from("                * pinned  (same marks on Live and the conversation list)"),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Insights ", Style::default().fg(theme::HEADER).bold()),
            Span::styled("(Tab 4)", Style::default().fg(theme::LABEL)),
        ]),
        Line::from("  ←/→ h/l       Switch panel"),
        Line::from("  ↓/↑ j/k       Monthly: older / newer months (popup too)"),
        Line::from("  Enter / i     Open detail popup (d/u scroll, ←/→ switch)"),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Conversation ", Style::default().fg(theme::HEADER).bold()),
            Span::styled("(from Daily / Live)", Style::default().fg(theme::LABEL)),
        ]),
        Line::from("  ↑/↓ j/k       Select message"),
        Line::from("  Enter         Expand / collapse message (compact view)"),
        Line::from("  c             Toggle compact ↔ full transcript"),
        Line::from("  d/u           Scroll page (20 lines)"),
        Line::from("  i             Session details"),
        Line::from("  s             Session summary (AI)"),
        Line::from("  y             Copy message (pane) · resume command (list)"),
        Line::from("  Space / t     (list) Pin / unpin · edit title"),
        Line::from("  /             Search in conversation (reopen restores the last query)"),
        Line::from("  Enter/\u{21e7}Enter  Next / previous match \u{b7} Esc ends the search"),
        Line::from("  n/N           Jump to next / previous message"),
        Line::from("  g/G           Top / Bottom"),
        Line::from("  C             Open another session in a new pane"),
        Line::from("  0-4           Focus list (0) or pane 1-4 · Tab/h/l cycle focus"),
        Line::from("  ⇧Tab          Cycle list mode (Day / Pinned / All)"),
        Line::from("  H/L           Previous / next day (Day list mode)"),
        Line::from("  X             Close the focused pane · C opens one"),
        Line::from("  Q             Close all panes and leave · q/Esc step out one level"),
        Line::from(""),
        Line::from(Span::styled(
            "  CLI Options ",
            Style::default().fg(theme::HEADER).bold(),
        )),
    ];
    let inner_w = popup_width.saturating_sub(4) as usize;
    let flag_col = 16;
    // Wrapped onto the description column rather than cut: a flag's help text
    // is the whole content of its row, and these are the only rows in the
    // popup long enough to reach the edge.
    let desc_w = inner_w.saturating_sub(flag_col + 3).max(16);
    for (flag, help) in crate::cli::cli_help_lines() {
        let (wrapped, _) = crate::text::wrap_text_with_continuation(&help, desc_w);
        let parts = if wrapped.is_empty() {
            vec![String::new()]
        } else {
            wrapped
        };
        for (i, part) in parts.iter().enumerate() {
            let head = if i == 0 { flag.as_str() } else { "" };
            content.push(Line::from(format!("  {head:<flag_col$} {part}")));
        }
    }
    content.extend_from_slice(&[
        Line::from(""),
        Line::from(Span::styled(
            "  Note ",
            Style::default().fg(theme::HEADER).bold(),
        )),
        Line::from("  Tokens = input + output (\"work\"); a \"total\" adds the cache"),
        Line::from("  Costs  = estimated from API pricing"),
        Line::from("  Cache TTL: 5m (1.25× base) vs 1h (2× base);"),
        Line::from("             higher 5m share = cheaper writes"),
        Line::from("  Cache  = ~/.ccsight/cache-v*.json"),
        Line::from("  Pins   = ~/.ccsight/pins.json"),
    ]);
    // A row already under the description column keeps that column.
    let content: Vec<Line> = content
        .into_iter()
        .flat_map(|l| {
            let lead = l
                .spans
                .first()
                .map_or(0, |s| s.content.chars().take_while(|c| *c == ' ').count());
            let indent = if lead >= flag_col {
                lead
            } else {
                hanging_indent(&l)
            };
            wrap_line(l, inner_w + 1, indent)
        })
        .collect();

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::PRIMARY))
        .title(Span::styled(
            " Help ",
            Style::default().fg(theme::PRIMARY).bold(),
        ))
        .title_bottom(popup_hints(
            &mut state.layout,
            popup_area,
            &[("↑↓", "scroll"), ("?/q/Esc", "close")],
            Vec::new(),
        ));
    let inner = block.inner(popup_area);
    let total_lines = content.len() as u16;
    let max_scroll = total_lines.saturating_sub(inner.height);
    state.set_help_scroll(state.help_scroll().min(max_scroll));

    let popup = Paragraph::new(content)
        .block(block)
        .scroll((state.help_scroll(), 0));

    frame.render_widget(popup, popup_area);

    draw_scrollbar(
        frame,
        popup_area,
        state.help_scroll() as usize,
        total_lines as usize,
        inner.height as usize,
    );
}

/// Below this width the search popup fills the body instead of a share of it.
pub(super) const SEARCH_FULL_BELOW: u16 = 80;

pub(super) fn draw_search_popup(frame: &mut Frame, area: Rect, state: &mut crate::AppState) {
    use ratatui::widgets::Clear;

    // A narrow screen gives the results its whole width; a wide one hangs
    // the box a row into the body, so the panels' top edge shows above it.
    let body = state.layout.popup_body;
    let popup_area = if area.width < SEARCH_FULL_BELOW {
        Placement::Body(body)
    } else {
        let width = (f32::from(area.width) * 0.8) as u16;
        Placement::Centered(Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: body.y + 1,
            width,
            height: 24.min(body.height.saturating_sub(1)),
        })
    }
    .rect();

    frame.render_widget(Clear, popup_area);

    let inner = Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).split(popup_area);
    let item_height = search_item_height(inner[1].width);
    state.layout.search_results_area = Some((inner[1], 0, item_height));
    state.layout.search_popup_area = Some(popup_area);

    // Pre-parse the input so the title can echo back the recognised
    // filters as bracketed chips. Treats the title as feedback: the
    // user can tell at a glance whether their `filter:` syntax was
    // recognised (chip appears) or got mis-typed (chip absent).
    let (parsed_filters, free_text) = crate::search::parse_search_query(&state.search_input.text);
    let chip_style = Style::default()
        .bg(theme::PRIMARY)
        .fg(theme::TEXT_DARK)
        .add_modifier(Modifier::BOLD);
    let mut title_spans: Vec<Span<'static>> = Vec::new();
    let title: String = if state.searching {
        " Search [Searching...] ".to_string()
    } else if state.search_index.is_none() && state.index_build_task.is_some() {
        " Search [Indexing...] ".to_string()
    } else if state.search_input.text.is_empty() {
        " Search (Enter: open, Esc: close) ".to_string()
    } else {
        // Results are deduped to one row per session inside the search
        // pipeline, so the headline is a straight session count.
        let hits = state.search_results.len();
        let headline = format!(" Search · {} ", crate::text::count_noun(hits, "session"));
        title_spans.push(Span::styled(
            headline.clone(),
            Style::default().fg(theme::PRIMARY).bold(),
        ));
        let mut push_chip = |label: String| {
            title_spans.push(Span::styled(format!(" {label} "), chip_style));
            title_spans.push(Span::raw(" "));
        };
        if let Some(s) = parsed_filters.state {
            push_chip(
                match s {
                    crate::search::SessionStateFilter::Live => "live",
                    crate::search::SessionStateFilter::Paused => "paused",
                    crate::search::SessionStateFilter::Busy => "busy",
                }
                .to_string(),
            );
        }
        if let Some(p) = parsed_filters.period {
            let label = match p {
                crate::search::PeriodFilter::Today => "today".to_string(),
                crate::search::PeriodFilter::Week => "week".to_string(),
                crate::search::PeriodFilter::Month => "month".to_string(),
                crate::search::PeriodFilter::On(d) => d.format("%Y-%m-%d").to_string(),
            };
            push_chip(label);
        }
        if let Some(p) = &parsed_filters.project {
            push_chip(format!("project:{p}"));
        }
        if let Some(m) = &parsed_filters.model {
            push_chip(format!("model:{m}"));
        }
        if let Some(b) = &parsed_filters.branch {
            push_chip(format!("branch:{b}"));
        }
        // The view's own filters narrow the search too; name them, in the
        // chips' quieter form, so a short result list explains itself.
        let mut view = Vec::new();
        if state.period_filter != crate::PeriodFilter::All {
            view.push(format!("f:{}", state.period_filter.label()));
        }
        if let Some(p) = &state.project_filter {
            view.push(format!("p:{}", state.project_label(p)));
        }
        if !view.is_empty() {
            title_spans.push(Span::styled(
                format!("in {} ", view.join(" ")),
                Style::default().fg(theme::LABEL),
            ));
        }
        // An unrecognised `filter:` value falls back to a text search, which
        // finds nothing; say so, with the values that work.
        if let Some(bad) = free_text
            .split_whitespace()
            .find(|t| t.starts_with("filter:"))
        {
            title_spans.push(Span::styled(
                format!("⚠ {bad}? try today·week·month·date:YYYY-MM-DD·live·paused·busy "),
                Style::default().fg(theme::WARNING),
            ));
        }
        headline
    };

    // Always-visible filter syntax hint on the input's bottom border —
    // discoverable even after the empty-state help disappears.
    let title_line = if title_spans.is_empty() {
        ratatui::text::Line::from(Span::styled(title, Style::default().fg(theme::PRIMARY)))
    } else {
        ratatui::text::Line::from(title_spans)
    };
    let input_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::PRIMARY))
        .title(title_line);

    // Reverse-video query = "selected" (VS Code find widget): the next typed
    // char replaces the restored text wholesale. Mirrors the pane search bar.
    let query_style = if state.search_select_all {
        Style::default().fg(theme::TEXT_BRIGHT).bg(theme::WARM)
    } else {
        Style::default().fg(theme::TEXT_BRIGHT)
    };
    let input_line = Line::from(state.search_input.render_spans(
        "/",
        query_style,
        Style::default().fg(theme::TEXT_BRIGHT).bg(theme::PRIMARY),
    ));
    let input = Paragraph::new(input_line).block(input_block);
    frame.render_widget(input, inner[0]);

    // Standing key hint: j/k are literal input here (unlike every list
    // view), and ↑ is context-dependent — without this line both read as
    // broken keys.
    let results_block = Block::default()
        .borders(Borders::LEFT | Borders::RIGHT | Borders::BOTTOM)
        .border_style(Style::default().fg(theme::PRIMARY))
        .title_bottom({
            popup_hints(
                &mut state.layout,
                inner[1],
                &[
                    ("↑↓", "results"),
                    ("↑(empty)", "history"),
                    ("Enter", "open"),
                    ("Esc", "close"),
                ],
                Vec::new(),
            )
        });

    if state.search_results.is_empty() {
        let no_results = if state.search_input.text.is_empty() {
            "Type to search projects, summaries, branches, dates, content...\n\
             Filters: filter:live|paused|busy|today|week|month  filter:date:Y-M-D\n\
                      project:NAME · branch:NAME · model:NAME"
        } else if state.searching {
            "Searching content..."
        } else if state.loading {
            // Nothing is searchable before the first load lands.
            "Loading sessions — results appear once they are read"
        } else if state.search_index.is_none() && state.index_build_task.is_some() {
            // The title says `[Indexing...]` on the same condition; "No
            // results" here would claim an answer the index has not given.
            "Indexing — content matches appear once the index is ready"
        } else {
            "No results found"
        };
        let text = Paragraph::new(no_results)
            .style(Style::default().fg(theme::PLACEHOLDER))
            .block(results_block);
        frame.render_widget(text, inner[1]);
    } else {
        let visible_items = inner[1].height.saturating_sub(2) as usize / item_height;
        let visible = visible_items.max(1);
        let last_start = state.search_results.len().saturating_sub(visible);
        let mut start = state.search_scroll.min(last_start);
        if state.search_selected < start {
            start = state.search_selected;
        } else if state.search_selected >= start + visible {
            start = state.search_selected + 1 - visible;
        }
        state.search_scroll = start;
        state.layout.search_results_area = Some((inner[1], start, item_height));

        let inner_w = inner[1].width.saturating_sub(2) as usize;
        let items: Vec<ListItem> = state
            .search_results
            .iter()
            .enumerate()
            .skip(start)
            .take(visible_items)
            .map(|(i, result)| {
                let group = &state.daily_groups[result.day_idx];
                let session = group
                    .user_sessions()
                    .nth(result.session_idx)
                    .unwrap_or_else(|| &group.sessions[0]);
                let date_str = group.date.format("%Y-%m-%d").to_string();
                let project = state.project_label(&session.project_name);
                let branch = session
                    .git_branch
                    .as_ref()
                    .map(|b| format!("#{}", b.split('/').next_back().unwrap_or(b)))
                    .unwrap_or_default();

                // Untitled sessions promote their opening user message so
                // line 1 never renders as a blank left column.
                let summary = resolved_title(&state.session_titles, session)
                    .or(session.first_user_message.as_deref())
                    .unwrap_or("");
                // Line-2 snippet is suppressed when it would just echo the
                // title on line 1: a [sum] hit that matched at offset 0 gets
                // no leading ellipsis from extract_snippet, so the snippet
                // equals the title's prefix character-for-character.
                let snippet_text = match result.snippet.as_deref() {
                    Some(s) => {
                        let echoes_title =
                            matches!(result.match_type, search::SearchMatchType::Summary)
                                && !s.starts_with('…')
                                && !s.starts_with("...");
                        if echoes_title { "" } else { s }
                    }
                    None => "",
                };

                let selected = i == state.search_selected;
                let sel_style = Style::default()
                    .bg(theme::SELECTED_BG)
                    .fg(theme::TEXT_BRIGHT);
                let pinned = state.pins.is_pinned(&session.file_path);
                let model_short = session
                    .model
                    .as_deref()
                    .map_or_else(|| "?".to_string(), crate::aggregator::normalize_model_name);

                // Content-forward layout: the title leads line 1 (bright,
                // left) so titles scan down a shared edge, with
                // `project#branch · date` right-aligned and dim; line 2 is the
                // matched snippet, query bolded. Tokens / cost live in the
                // Session Detail popup (`i`), off the scan list.
                use unicode_width::UnicodeWidthStr;
                // `▶` = selection (as in Daily/Live lists); `▸` stays
                // reserved for collapse carets so one glyph keeps one job.
                let marker = if selected {
                    "▶ "
                } else if pinned {
                    "* "
                } else {
                    "  "
                };
                let right = if branch.is_empty() {
                    format!("{project} · {date_str}")
                } else {
                    format!("{project}{branch} · {date_str}")
                };
                let stacked = item_height == 3;
                let title_avail = if stacked {
                    inner_w.saturating_sub(2)
                } else {
                    inner_w.saturating_sub(2 + right.width() + 2)
                };
                let title = truncate_with_ellipsis(summary, title_avail);
                let gap = title_avail.saturating_sub(title.width()) + 2;
                let right_style = if selected {
                    sel_style
                } else {
                    Style::default().fg(theme::LABEL)
                };
                let meta = stacked.then(|| {
                    let right = truncate_with_ellipsis(&right, inner_w.saturating_sub(4));
                    Line::from(vec![
                        Span::styled("    ".to_string(), right_style),
                        Span::styled(right, right_style),
                    ])
                });

                let marker_style = if selected {
                    sel_style
                } else if pinned {
                    Style::default().fg(theme::WARNING)
                } else {
                    Style::default().fg(theme::SEPARATOR)
                };
                // Query occurrences bold everywhere they appear — title,
                // snippet, or preview — because quick-path rows (project /
                // branch / summary matches) carry no snippet at all.
                let title_base = if selected {
                    sel_style
                } else {
                    Style::default().fg(theme::TEXT_BRIGHT)
                };
                let hit_style = |base: Style| base.add_modifier(Modifier::BOLD);
                let mut line1_spans = vec![Span::styled(marker.to_string(), marker_style)];
                line1_spans.extend(highlight_terms(
                    &title,
                    &free_text,
                    title_base,
                    hit_style(title_base),
                ));
                if !stacked {
                    line1_spans.push(Span::styled(
                        " ".repeat(gap),
                        if selected {
                            sel_style
                        } else {
                            Style::default()
                        },
                    ));
                    line1_spans.push(Span::styled(right, right_style));
                }
                let line1 = Line::from(line1_spans);

                // Line 2 is the row's context, dim and indented: the matched
                // snippet (query bolded) for a content hit, else the session's
                // opening user message as a preview of what it was about, else
                // the model as a last resort so the row keeps its height.
                let base2 = if selected {
                    sel_style
                } else {
                    Style::default().fg(theme::SNIPPET)
                };
                let line2 = if !snippet_text.is_empty() {
                    let snip = truncate_with_ellipsis(snippet_text, inner_w.saturating_sub(4));
                    let hit = if selected {
                        hit_style(sel_style)
                    } else {
                        hit_style(Style::default().fg(theme::ACCENT))
                    };
                    let mut spans = vec![Span::styled("    ".to_string(), base2)];
                    spans.extend(highlight_terms(&snip, &free_text, base2, hit));
                    Line::from(spans)
                } else {
                    let preview = session
                        .first_user_message
                        .as_deref()
                        .filter(|m| *m != summary)
                        .unwrap_or(&model_short);
                    let preview = truncate_with_ellipsis(preview, inner_w.saturating_sub(4));
                    let pv_base = if selected {
                        sel_style
                    } else {
                        Style::default().fg(theme::SNIPPET)
                    };
                    let mut spans = vec![Span::styled("    ".to_string(), pv_base)];
                    spans.extend(highlight_terms(
                        &preview,
                        &free_text,
                        pv_base,
                        hit_style(pv_base),
                    ));
                    Line::from(spans)
                };
                ListItem::new(match meta {
                    Some(meta) => vec![line1, meta, line2],
                    None => vec![line1, line2],
                })
            })
            .collect();

        let list = List::new(items).block(results_block);
        frame.render_widget(list, inner[1]);
    }
}
