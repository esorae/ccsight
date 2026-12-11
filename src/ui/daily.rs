//! The Daily tab: one day's stats, breakdown and sessions, and its Activity and Breakdown popups.

use super::{
    BLOCK_RAMP, BreakdownItem, CostCalculator, Placement, SPARK_CHARS, breakdown_bar_len,
    calc_scroll, centered, continued_color, cost_style_marked, dated_spans, detail_popup_area,
    draw_scrollbar, draw_tab_help_bar, format_cost_marked, hourly_bar_row, model_color, pin_marks,
    popup_block, popup_hints, record_cursor_rows, responsive, scroll_arrows, spans_width,
    tab_help_height, theme, tool_category_color, wrap_line,
};
use crate::AppState;
use crate::text::truncate_with_ellipsis;
use crate::view_model::daily::{day_activity_rows, hours_of};
use crate::view_model::{follow_row, resolved_title};
use chrono::Local;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};
use unicode_width::UnicodeWidthStr;

pub(super) const TODAY_SUFFIX: &str = " - Today";
pub(super) const NO_BILLABLE_SUFFIX: &str = " · no billable";

/// Height of the Activity / Breakdown row: the hour graph's bars and axis.
pub(super) const DAILY_STATS_H: u16 = 9;
/// The hour axis plus its token scale; three named columns of bars.
pub(super) const DAILY_ACTIVITY_MIN_W: u16 = 32;
pub(super) const DAILY_BREAKDOWN_MIN_W: u16 = 62;
/// Narrowest Breakdown column that still names its bar.
pub(super) const BREAKDOWN_COL_MIN_W: u16 = 20;
/// Lines per Breakdown section when its columns stack.
pub(super) const BREAKDOWN_SECTION_LINES: u16 = 3;

/// The Sessions title, dropping the new / continued counts when they would
/// run into the frame; each row's `»` still marks a continued session.
pub(super) fn sessions_title(
    width: u16,
    name: Span<'static>,
    counts: Vec<Span<'static>>,
) -> Line<'static> {
    let mut spans = vec![name];
    if spans_width(&spans) + spans_width(&counts) <= usize::from(width.saturating_sub(2)) {
        spans.extend(counts);
    }
    Line::from(spans)
}

/// Lines per Daily session row, and once its figures move to a line of their own.
pub(super) const DAILY_ROW_H: u16 = 2;
pub(super) const DAILY_ROW_H_WRAPPED: u16 = 3;

/// A Daily session row in parts, so the list can choose one layout for all.
pub(super) struct DailyRow {
    head: Vec<Span<'static>>,
    project: String,
    branch: Option<String>,
    figures: Vec<Span<'static>>,
    summary: Line<'static>,
    style: Style,
}

impl DailyRow {
    fn one_line_width(&self) -> usize {
        spans_width(&self.head)
            + UnicodeWidthStr::width(self.project.as_str())
            + self.branch.as_deref().map_or(0, UnicodeWidthStr::width)
            + spans_width(&self.figures)
    }

    /// Head over summary, or head, figures, summary when `wrapped`; a head
    /// still too wide gives way in the project name, never the branch.
    fn lines(self, wrapped: bool, width: usize) -> Vec<Line<'static>> {
        let branch_w = self.branch.as_deref().map_or(0, UnicodeWidthStr::width);
        let room = width.saturating_sub(spans_width(&self.head) + branch_w);
        let mut head = self.head;
        head.push(Span::styled(
            truncate_with_ellipsis(&self.project, room.max(1)),
            Style::default().fg(theme::WARM),
        ));
        if let Some(branch) = self.branch {
            head.push(Span::styled(branch, Style::default().fg(theme::BRANCH)));
        }
        if wrapped {
            let mut figures = vec![Span::raw("  ")];
            figures.extend(self.figures);
            vec![Line::from(head), Line::from(figures), self.summary]
        } else {
            head.extend(self.figures);
            vec![Line::from(head), self.summary]
        }
    }
}

/// Where the Daily tab's parts go; a part stacked off screen has zero height.
pub(super) struct DailyLayout {
    header: Rect,
    timeline: Rect,
    breakdown: Rect,
    sessions: Rect,
}

pub(super) fn daily_stats_row(r: Rect) -> Option<std::rc::Rc<[Rect]>> {
    responsive::side_by_side(
        r,
        &[Constraint::Percentage(35), Constraint::Percentage(65)],
        &[DAILY_ACTIVITY_MIN_W, DAILY_BREAKDOWN_MIN_W],
    )
}

pub(super) fn breakdown_columns(inner: Rect) -> Option<std::rc::Rc<[Rect]>> {
    responsive::side_by_side(
        inner,
        &[
            Constraint::Percentage(33),
            Constraint::Percentage(34),
            Constraint::Percentage(33),
        ],
        &[BREAKDOWN_COL_MIN_W; 3],
    )
}

/// The Breakdown panel's height once stacked: its columns side by side, or
/// each as a titled section of a few lines.
pub(super) fn breakdown_stacked_height(width: u16) -> u16 {
    let inner = Rect::new(0, 0, width.saturating_sub(2), 1);
    if breakdown_columns(inner).is_some() {
        DAILY_STATS_H
    } else {
        2 + 3 * (1 + BREAKDOWN_SECTION_LINES)
    }
}

/// The Daily parts one under another from `start`, kept so the focused one shows;
/// the session list takes the rows left over.
pub(super) fn stacked_daily_layout(
    frame: &mut Frame,
    body: Rect,
    focus: crate::state::DailyPanel,
    session_count: usize,
    start: &mut usize,
) -> (DailyLayout, Vec<(crate::StripTarget, Rect)>) {
    use crate::state::DailyPanel;
    let shown_sessions = session_count.clamp(1, 3) as u16;
    let panel = |name: &'static str, height: u16, panel: DailyPanel| responsive::Part {
        height,
        panels: vec![responsive::Named {
            full: name,
            short: name,
            target: crate::StripTarget::Daily(panel),
        }],
    };
    let parts = [
        responsive::Part {
            height: 3,
            panels: Vec::new(),
        },
        panel("Activity", DAILY_STATS_H, DailyPanel::Activity),
        panel(
            "Breakdown",
            breakdown_stacked_height(body.width),
            DailyPanel::Breakdown,
        ),
        panel(
            "Sessions",
            2 + shown_sessions * DAILY_ROW_H_WRAPPED,
            DailyPanel::Sessions,
        ),
    ];
    let (rects, hits) = responsive::stack_panels(
        frame,
        body,
        &parts,
        crate::StripTarget::Daily(focus),
        3,
        start,
    );
    let at = |i: usize| rects[i].unwrap_or_default();
    let layout = DailyLayout {
        header: at(0),
        timeline: at(1),
        breakdown: at(2),
        sessions: at(3),
    };
    (layout, hits)
}

pub(super) fn draw_daily(frame: &mut Frame, area: Rect, state: &mut AppState) {
    if state.daily_groups.is_empty() {
        let empty = Paragraph::new("No sessions")
            .style(Style::default().fg(theme::PLACEHOLDER))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(theme::BORDER))
                    .title(Span::styled(" Daily ", Style::default().fg(theme::PRIMARY))),
            );
        frame.render_widget(empty, area);
        return;
    }

    if state.selected_day >= state.daily_groups.len() {
        state.selected_day = state.daily_groups.len().saturating_sub(1);
    }
    let group = &state.daily_groups[state.selected_day];
    let today = Local::now().date_naive();
    let is_today = group.date == today;

    let all_sessions = &group.sessions;
    let sessions: Vec<_> = all_sessions.iter().filter(|s| !s.is_subagent).collect();

    let on_sessions = state.daily_panel == crate::state::DailyPanel::Sessions;
    let mut pairs = vec![
        ("?", "help"),
        ("q", "quit"),
        ("←→", "day"),
        ("↑↓", if on_sessions { "session" } else { "panel" }),
        (
            "Enter",
            match state.daily_panel {
                crate::state::DailyPanel::Breakdown => "breakdown",
                crate::state::DailyPanel::Activity => "activity",
                crate::state::DailyPanel::Sessions => "info",
            },
        ),
    ];
    // The session keys wait for the session list (they toast otherwise), so
    // the bar lists them only while it has focus.
    if on_sessions {
        pairs.extend([
            ("s", "summary"),
            ("S", "day-summary"),
            ("y", "copy-resume"),
            ("t", "title"),
        ]);
    } else {
        pairs.push(("S", "day-summary"));
    }
    pairs.extend([("/", "search")]);
    if on_sessions {
        pairs.push(("Space", "pin"));
    }
    pairs.push(("m", "pins"));
    if on_sessions {
        pairs.push(("C", "new-pane"));
    }
    pairs.push(("T", "today"));
    let help_h = tab_help_height(state, area.width, &pairs);
    let [body, help_chunk] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(help_h)]).areas(area);
    let stats_probe = Rect::new(body.x, body.y, body.width, DAILY_STATS_H);
    let daily = if daily_stats_row(stats_probe).is_some() {
        let [header, stats, sessions] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(DAILY_STATS_H),
            Constraint::Min(0),
        ])
        .areas(body);
        let row = daily_stats_row(stats).expect("the probe row fits");
        DailyLayout {
            header,
            timeline: row[0],
            breakdown: row[1],
            sessions,
        }
    } else {
        let (daily, hits) = stacked_daily_layout(
            frame,
            body,
            state.daily_panel,
            sessions.len(),
            &mut state.stack_start.daily,
        );
        state.layout.stack_strip = hits;
        daily
    };
    let sessions_chunk = daily.sessions;

    let mut date_label = Vec::new();
    if is_today {
        date_label.push(Span::raw("🟢 "));
    }
    date_label.extend(dated_spans(group.date, "%Y-%m-%d", Style::default()));
    if is_today {
        date_label.push(Span::raw(TODAY_SUFFIX));
    }
    // The cost surfaces count only billable days, so their day total is lower
    // than this view's. Naming the reason on the day itself explains the gap
    // where the user meets it, without a permanent caption on every other day.
    if group.billable_tokens() == 0 {
        date_label.push(Span::raw(NO_BILLABLE_SUFFIX));
    }

    let left_arrow = if state.selected_day < state.daily_groups.len().saturating_sub(1) {
        "◀ "
    } else {
        "  "
    };
    let right_arrow = if state.selected_day > 0 { " ▶" } else { "  " };

    let counter = |gap: &str| {
        Span::raw(format!(
            "{right_arrow}{gap}({}/{})",
            state.selected_day + 1,
            state.daily_groups.len()
        ))
    };
    let mut nav_spans: Vec<Span> = std::iter::once(Span::raw(left_arrow))
        .chain(date_label)
        .chain([counter("  ")])
        .collect();
    // Cramped, the extras give way before the date or the day count: the
    // word "Today" (the green dot says it), the counter's gap, then the
    // no-billable note.
    let room = usize::from(daily.header.width.saturating_sub(2));
    if spans_width(&nav_spans) > room {
        nav_spans.retain(|sp| sp.content != TODAY_SUFFIX);
    }
    if spans_width(&nav_spans) > room
        && let Some(last) = nav_spans.last_mut()
    {
        *last = counter(" ");
    }
    if spans_width(&nav_spans) > room {
        nav_spans.retain(|sp| sp.content != NO_BILLABLE_SUFFIX);
    }
    let nav_text = Line::from(nav_spans);

    let nav = Paragraph::new(nav_text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme::BORDER)),
        )
        .centered();

    state.layout.daily_header_area = (daily.header.height > 0).then_some(daily.header);
    frame.render_widget(nav, daily.header);

    let continued_count = sessions.iter().filter(|s| s.is_continued).count();
    let new_count = sessions.len() - continued_count;

    let mut hourly_tokens: std::collections::HashMap<u8, u64> = std::collections::HashMap::new();
    let mut project_tokens: std::collections::HashMap<String, u64> =
        std::collections::HashMap::new();
    let mut model_tokens: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    let mut tool_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

    for s in all_sessions {
        for (hour, tokens) in &s.day_hourly_work_tokens {
            *hourly_tokens.entry(*hour).or_insert(0) += tokens;
        }
        let mut session_total: u64 = 0;
        for (model, ts) in &s.day_tokens_by_model {
            let model_total = ts.work_tokens();
            *model_tokens
                .entry(crate::aggregator::normalize_model_name(model))
                .or_insert(0) += model_total;
            session_total += model_total;
        }
        for (tool, count) in &s.day_tool_usage {
            *tool_counts.entry(tool.clone()).or_insert(0) += count;
        }
        let proj = state.project_label(&s.project_name);
        *project_tokens.entry(proj).or_insert(0) += session_total;
    }

    let max_hourly_raw = hourly_tokens.values().max().copied().unwrap_or(0);
    let max_hourly = max_hourly_raw.max(1);
    let active_hours: usize = hourly_tokens.values().filter(|&&t| t > 0).count();
    let peak_hour = hourly_tokens
        .iter()
        .max_by_key(|(_, t)| *t)
        .map(|(h, t)| (*h, *t));

    let total_day_tokens: u64 = all_sessions
        .iter()
        .map(|s| {
            s.day_tokens_by_model
                .values()
                .map(crate::tokens::TokenStats::work_tokens)
                .sum::<u64>()
        })
        .sum();
    let visible_session_tokens: u64 = sessions
        .iter()
        .map(|s| {
            s.day_tokens_by_model
                .values()
                .map(crate::tokens::TokenStats::work_tokens)
                .sum::<u64>()
        })
        .sum();
    // The gap between Activity (all sessions) and the Sessions list (filtered)
    // is subagent work — either separate agent-* JSONLs OR spawn-embedded
    // activity attributed to the parent session's model totals but not shown
    // as its own row. Surfacing it keeps the headline number from disagreeing
    // with the rows below.
    let subagent_day_tokens: u64 = total_day_tokens.saturating_sub(visible_session_tokens);

    let calculator = CostCalculator::global();
    let total_day_cost: f64 = all_sessions.iter().map(|s| s.cost(calculator)).sum();
    let day_unpriced = all_sessions
        .iter()
        .any(|s| s.has_unpriced_model(calculator));

    // Both panels are always laid out; one stacked off screen is a zero-height
    // rect, so ↑ can still move onto it while no click lands there.
    let (timeline_area, breakdown_area) = (Some(daily.timeline), Some(daily.breakdown));
    state.layout.activity_panel_area = timeline_area;

    if let Some(timeline_rect) = timeline_area {
        let inner_height = timeline_rect.height.saturating_sub(4) as usize;

        let mut timeline_lines: Vec<Line> = Vec::new();

        let has_data = max_hourly_raw > 0;
        let y_label_width = if has_data { 6 } else { 0 };
        for row in (0..inner_height).rev() {
            let y_label = if !has_data {
                String::new()
            } else if row == inner_height - 1 {
                format!("{:>5} ", crate::format_number(max_hourly))
            } else {
                " ".repeat(y_label_width)
            };
            let row_chars = hourly_bar_row(&hourly_tokens, max_hourly, row, inner_height);
            timeline_lines.push(
                Line::from(vec![
                    Span::styled(y_label, Style::default().fg(theme::META)),
                    Span::styled(row_chars, Style::default().fg(theme::PRIMARY)),
                ])
                .alignment(ratatui::layout::Alignment::Center),
            );
        }

        // Same width as a bar row, scale column included, so centring puts
        // each hour mark under its bar.
        timeline_lines.push(
            Line::from(Span::styled(
                format!("{}0     6    12    18   24", " ".repeat(y_label_width)),
                Style::default().fg(theme::TIME),
            ))
            .alignment(ratatui::layout::Alignment::Center),
        );

        let inner_width = timeline_rect.width.saturating_sub(2) as usize;
        if inner_width >= 28 {
            let peak_info = if let Some((hour, _)) = peak_hour {
                format!(" peak:{}-{}h", hour, hour + 1)
            } else {
                String::new()
            };
            // Parens read as a breakdown of the preceding total. A `+N sub`
            // prefix reads as additive and misleads users into summing the
            // two numbers.
            let sub_suffix = if subagent_day_tokens > 0 {
                format!(" ({} sub)", crate::format_number(subagent_day_tokens))
            } else {
                String::new()
            };
            // Least essential first out when the line overflows: the peak
            // hour, the subagent share, the usual-weekday share, then active
            // hours. Tokens and cost always stay, so no figure is cut mid-way.
            let vs_usual = {
                use chrono::Timelike;
                crate::aggregator::day_vs_usual(
                    &state.daily_groups,
                    group.date,
                    today,
                    chrono::Local::now().hour() as u8,
                )
            };
            let usual_spans: Vec<Span<'static>> = vs_usual
                .as_ref()
                .and_then(|v| v.pct().map(|pct| (pct, v.through.is_some())))
                .map(|(pct, so_far)| {
                    vec![
                        Span::styled(" · ", Style::default().fg(theme::SEPARATOR)),
                        Span::styled(format!("{pct}%"), Style::default().fg(theme::TOKENS)),
                        Span::styled(
                            format!(
                                " of usual {}{}",
                                group.date.format("%a"),
                                if so_far { " by now" } else { "" }
                            ),
                            Style::default().fg(theme::LABEL),
                        ),
                    ]
                })
                .unwrap_or_default();
            let compose =
                |active: bool, peak: bool, sub: bool, usual: bool| -> Vec<Span<'static>> {
                    let mut spans = Vec::new();
                    if active {
                        spans.push(Span::styled(
                            format!("active:{active_hours}h"),
                            Style::default().fg(theme::TIME),
                        ));
                    }
                    if peak {
                        spans.push(Span::styled(
                            peak_info.clone(),
                            Style::default().fg(theme::WARM),
                        ));
                    }
                    if active || peak {
                        spans.push(Span::styled(" ", Style::default().fg(theme::LABEL)));
                    }
                    spans.push(Span::styled(
                        crate::format_number(total_day_tokens),
                        Style::default().fg(theme::PRIMARY),
                    ));
                    if sub {
                        spans.push(Span::styled(
                            sub_suffix.clone(),
                            Style::default().fg(theme::META),
                        ));
                    }
                    spans.push(Span::styled(" ", Style::default().fg(theme::LABEL)));
                    spans.push(Span::styled(
                        format_cost_marked(total_day_cost, day_unpriced, 0),
                        cost_style_marked(total_day_cost, day_unpriced),
                    ));
                    if usual {
                        spans.extend(usual_spans.iter().cloned());
                    }
                    spans
                };
            let spans = [
                (true, true, true, true),
                (true, false, true, true),
                (true, false, false, true),
                (true, false, false, false),
            ]
            .into_iter()
            .map(|(a, p, s, u)| compose(a, p, s, u))
            .find(|spans| spans_width(spans) <= inner_width)
            .unwrap_or_else(|| compose(false, false, false, false));
            timeline_lines.push(Line::from(spans).alignment(ratatui::layout::Alignment::Center));
        } else {
            timeline_lines.push(
                Line::from(vec![
                    Span::styled(
                        format!("{active_hours}h "),
                        Style::default().fg(theme::SUCCESS),
                    ),
                    Span::styled(
                        format_cost_marked(total_day_cost, day_unpriced, 0),
                        cost_style_marked(total_day_cost, day_unpriced),
                    ),
                ])
                .alignment(ratatui::layout::Alignment::Center),
            );
        }

        let focused = state.daily_panel == crate::state::DailyPanel::Activity;
        let timeline = Paragraph::new(timeline_lines).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(if focused {
                    theme::PRIMARY
                } else {
                    theme::BORDER
                }))
                .title(Span::styled(
                    " Activity ",
                    Style::default().fg(theme::PRIMARY),
                )),
        );
        frame.render_widget(timeline, timeline_rect);
    }

    let mut sorted_projects: Vec<_> = project_tokens.iter().collect();
    sorted_projects.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let total_project_tokens: u64 = project_tokens.values().sum();
    let mut sorted_models: Vec<_> = model_tokens.iter().collect();
    sorted_models.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));

    let total_model_tokens: u64 = model_tokens.values().sum();

    let mut sorted_tools: Vec<_> = tool_counts.iter().collect();
    sorted_tools.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let total_tool_count: usize = tool_counts.values().sum();

    let mut all_items: Vec<BreakdownItem> = vec![];
    for (proj, tokens) in &sorted_projects {
        let pct = if total_project_tokens > 0 {
            **tokens as f64 / total_project_tokens as f64 * 100.0
        } else {
            0.0
        };
        all_items.push(BreakdownItem::Project((*proj).clone(), **tokens, pct));
    }
    for (model, tokens) in &sorted_models {
        let pct = if total_model_tokens > 0 {
            **tokens as f64 / total_model_tokens as f64 * 100.0
        } else {
            0.0
        };
        all_items.push(BreakdownItem::Model((*model).clone(), **tokens, pct));
    }
    let tools_start_idx = sorted_projects.len() + sorted_models.len();
    for (tool, count) in &sorted_tools {
        let pct = if total_tool_count > 0 {
            **count as f64 / total_tool_count as f64 * 100.0
        } else {
            0.0
        };
        all_items.push(BreakdownItem::Tool((*tool).clone(), **count, pct));
    }

    let total_items = all_items.len();

    /// One breakdown column. `color_of` picks each row's bar color from the
    /// row's key, so the Tools column can color `agent:Explore` as a Subagent;
    /// `label_of` turns the key into the name shown.
    fn render_column_items(
        items: &[(String, String, f64)],
        color_of: impl Fn(&str) -> Color,
        label_of: impl Fn(&str) -> String,
        max_lines: usize,
        col_width: usize,
    ) -> Vec<Line<'static>> {
        items
            .iter()
            .take(max_lines)
            .map(|(name, info, pct)| {
                let bar_len = breakdown_bar_len(*pct);
                let bar = "█".repeat(bar_len);
                let max_name = col_width.saturating_sub(bar_len + info.len() + 3);
                let short = truncate_with_ellipsis(&label_of(name), max_name);
                Line::from(vec![
                    Span::styled(format!(" {bar}"), Style::default().fg(color_of(name))),
                    Span::styled(
                        format!(" {short} {info}"),
                        Style::default().fg(theme::TEXT_BRIGHT),
                    ),
                ])
            })
            .collect()
    }

    state.layout.breakdown_panel_area = breakdown_area;
    let breakdown_popup_data = if let Some(breakdown_rect) = breakdown_area {
        let focused = state.daily_panel == crate::state::DailyPanel::Breakdown;
        let outer_block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(if focused {
                theme::PRIMARY
            } else {
                theme::BORDER
            }))
            .title(Span::styled(
                format!(" Breakdown ({total_items}) "),
                Style::default().fg(theme::PRIMARY),
            ));
        let inner = outer_block.inner(breakdown_rect);
        frame.render_widget(outer_block, breakdown_rect);

        // Too narrow for three named columns, the columns become sections.
        let cols = breakdown_columns(inner)
            .unwrap_or_else(|| Layout::vertical([Constraint::Ratio(1, 3); 3]).split(inner));

        let proj_items: Vec<_> = sorted_projects
            .iter()
            .map(|(name, tokens)| {
                let short = state.project_label(name);
                let pct = if total_project_tokens > 0 {
                    **tokens as f64 / total_project_tokens as f64 * 100.0
                } else {
                    0.0
                };
                let label = crate::text::format_pct(**tokens, total_project_tokens);
                (short, label, pct)
            })
            .collect();
        let model_items: Vec<_> = sorted_models
            .iter()
            .map(|(name, tokens)| {
                let short = crate::aggregator::normalize_model_name(name);
                let pct = if total_model_tokens > 0 {
                    **tokens as f64 / total_model_tokens as f64 * 100.0
                } else {
                    0.0
                };
                let label = crate::text::format_pct(**tokens, total_model_tokens);
                (short, label, pct)
            })
            .collect();
        let tool_items: Vec<_> = sorted_tools
            .iter()
            .map(|(name, count)| {
                let pct = if total_tool_count > 0 {
                    **count as f64 / total_tool_count as f64 * 100.0
                } else {
                    0.0
                };
                ((*name).clone(), format!("{count}x"), pct)
            })
            .collect();

        let proj_lines = render_column_items(
            &proj_items,
            |_| theme::WARM,
            str::to_string,
            cols[0].height.saturating_sub(1) as usize,
            cols[0].width as usize,
        );
        let model_lines = render_column_items(
            &model_items,
            |_| theme::PRIMARY,
            str::to_string,
            cols[1].height.saturating_sub(1) as usize,
            cols[1].width as usize,
        );
        let tool_lines = render_column_items(
            &tool_items,
            tool_category_color,
            crate::aggregator::format_tool_short,
            cols[2].height.saturating_sub(1) as usize,
            cols[2].width as usize,
        );

        let proj_title = format!(" Projects({}) ", sorted_projects.len());
        let model_title = format!(" Models({}) ", sorted_models.len());
        let tool_title = format!(" Tools({}) ", sorted_tools.len());

        frame.render_widget(
            Paragraph::new(proj_lines).block(
                Block::default().title(Span::styled(proj_title, Style::default().fg(theme::WARM))),
            ),
            cols[0],
        );
        frame.render_widget(
            Paragraph::new(model_lines).block(Block::default().title(Span::styled(
                model_title,
                Style::default().fg(theme::PRIMARY),
            ))),
            cols[1],
        );
        frame.render_widget(
            Paragraph::new(tool_lines).block(Block::default().title(Span::styled(
                tool_title,
                Style::default().fg(theme::SUCCESS),
            ))),
            cols[2],
        );

        if state.show_daily_breakdown() {
            Some((all_items, sorted_projects.len(), tools_start_idx))
        } else {
            None
        }
    } else {
        None
    };

    let content_width = area.width.saturating_sub(4) as usize;
    let max_summary_len = content_width.saturating_sub(4).max(15);

    let session_calculator = CostCalculator::global();
    // The cursor row is only marked while the list holds focus; with a panel
    // above focused, a marked row would claim the keys that panel takes.
    let sessions_focused = state.daily_panel == crate::state::DailyPanel::Sessions;

    let subagents_by_parent = group.subagent_spend_by_parent();
    let rows: Vec<DailyRow> = sessions
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let start_time = s.day_first_timestamp.with_timezone(&Local).format("%H:%M");
            let end_time = s.day_last_timestamp.with_timezone(&Local).format("%H:%M");
            let time_str = format!("{start_time}–{end_time}");
            // Subagent transcripts are hidden from this list, so their spend
            // rides on the row of the session that launched them.
            let subagents = subagents_by_parent
                .get(s.file_path.as_path())
                .copied()
                .unwrap_or_default();
            let session_tokens: u64 = s
                .day_tokens_by_model
                .values()
                .map(crate::tokens::TokenStats::work_tokens)
                .sum::<u64>()
                + subagents.work_tokens;
            let tokens_str = crate::format_number(session_tokens);
            let session_cost: f64 = s.cost(session_calculator) + subagents.cost;
            let session_unpriced = s.has_unpriced_model(session_calculator) || subagents.unpriced;
            let cost_str = format_cost_marked(session_cost, session_unpriced, 0);

            let model_short = s
                .day_model()
                .map_or_else(|| "?".to_string(), crate::aggregator::normalize_model_name);
            let model_clr = s.day_model().map_or(theme::LABEL, model_color);

            let is_selected = sessions_focused && i == state.selected_session;
            let is_updating = state.updating_session == Some((state.selected_day, i));
            let now = chrono::Utc::now();
            let is_recent = (now - s.day_last_timestamp).num_minutes() < 5;
            let prefix = if is_updating {
                "🔄"
            } else if is_selected {
                "▶ "
            } else {
                "  "
            };

            let project_short = state.project_label(&s.project_name);

            let title_source = resolved_title(&state.session_titles, s);
            let summary_text = title_source.map(|sum| truncate_with_ellipsis(sum, max_summary_len));

            let time_style = if is_recent {
                Style::default().fg(theme::ACCENT)
            } else {
                Style::default().fg(theme::TIME)
            };

            let branch_short = s.git_branch.as_ref().map(|b| {
                let name = b.split('/').next_back().unwrap_or(b);
                crate::text::truncate_with_ellipsis(name, 12)
            });

            let mut head = vec![Span::raw(prefix)];
            let pinned = state.pins.is_pinned(&s.file_path);
            head.extend(pin_marks(
                pinned,
                s.is_continued,
                Style::default().fg(theme::WARNING),
                continued_color(s.is_continued),
            ));
            head.push(Span::styled(format!("{time_str} "), time_style));
            let branch = branch_short.map(|b| format!("#{b}"));
            let figures = vec![
                Span::styled(
                    format!("  {tokens_str}"),
                    Style::default().fg(theme::PRIMARY),
                ),
                Span::styled(
                    format!(" {cost_str}"),
                    cost_style_marked(session_cost, session_unpriced),
                ),
                Span::styled(format!(" [{model_short}]"), Style::default().fg(model_clr)),
            ];

            let line2_spans = if let Some(summary) = summary_text {
                vec![
                    Span::raw("  "),
                    Span::styled(summary, Style::default().fg(theme::TEXT_BRIGHT)),
                ]
            } else if let Some(ref title) = s.custom_title {
                vec![
                    Span::raw("  "),
                    // A user-set title reads a step below an AI summary, so
                    // rows still awaiting a summary stand out.
                    Span::styled(title.clone(), Style::default().fg(theme::LABEL)),
                ]
            } else {
                vec![
                    Span::raw("  "),
                    Span::styled("—", Style::default().fg(theme::FAINT)),
                ]
            };
            let line2 = Line::from(line2_spans);

            let has_summary = s.summary.is_some();
            let style = if is_updating {
                Style::default().bg(theme::WARNING).fg(theme::TEXT_DARK)
            } else if is_selected {
                Style::default().bg(theme::SELECTED_BG)
            } else if !has_summary {
                Style::default().fg(theme::LABEL)
            } else {
                Style::default()
            };
            DailyRow {
                head,
                project: project_short,
                branch,
                figures,
                summary: line2,
                style,
            }
        })
        .collect();

    // One row height for the whole list keeps the click math uniform: when
    // any row's figures would run past the frame, every row moves them down.
    let inner_w = usize::from(sessions_chunk.width.saturating_sub(2));
    let wrapped = rows.iter().any(|r| r.one_line_width() > inner_w);
    let items: Vec<ListItem> = rows
        .into_iter()
        .map(|r| {
            let style = r.style;
            ListItem::new(r.lines(wrapped, inner_w)).style(style)
        })
        .collect();

    let item_height = if wrapped {
        DAILY_ROW_H_WRAPPED
    } else {
        DAILY_ROW_H
    };
    let visible_items_count = (sessions_chunk.height.saturating_sub(2) / item_height) as usize;
    let scroll_offset = if state.selected_session >= visible_items_count {
        state.selected_session - visible_items_count + 1
    } else {
        0
    };

    let visible_items: Vec<ListItem> = items
        .into_iter()
        .skip(scroll_offset)
        .take(visible_items_count)
        .collect();

    let title_line = sessions_title(
        sessions_chunk.width,
        Span::styled(
            if sessions_focused {
                format!(
                    " Sessions ({}/{}) ",
                    state.selected_session + 1,
                    sessions.len()
                )
            } else {
                format!(" Sessions ({}) ", sessions.len())
            },
            Style::default().fg(theme::PRIMARY),
        ),
        vec![
            Span::styled(
                format!("· new: {new_count}"),
                Style::default()
                    .fg(theme::SUCCESS)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                format!("» continued: {continued_count}"),
                Style::default()
                    .fg(theme::PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
        ],
    );
    let list = List::new(visible_items).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(if sessions_focused {
                theme::PRIMARY
            } else {
                theme::BORDER
            }))
            .title(title_line),
    );

    frame.render_widget(list, sessions_chunk);

    draw_scrollbar(
        frame,
        sessions_chunk,
        scroll_offset,
        sessions.len(),
        visible_items_count,
    );

    state.layout.session_list_area = (sessions_chunk.height > 0).then_some((
        sessions_chunk,
        scroll_offset,
        item_height as usize,
    ));

    draw_tab_help_bar(frame, state, help_chunk, &pairs);

    if let Some((items, models_start, tools_start)) = breakdown_popup_data {
        // The whole frame, as every detail popup is centred in.
        let frame_area = frame.area();
        draw_breakdown_detail_popup(frame, frame_area, &items, models_start, tools_start, state);
    }
}

/// The selected Daily day's activity: the day's hours against its usual
/// weekday, then each session's hours on the same 24-hour axis, a session's
/// subagents folded into its row.
pub(super) fn draw_day_activity_popup(frame: &mut Frame, area: Rect, state: &mut AppState) {
    use chrono::Datelike;
    use ratatui::widgets::Clear;
    let Some(group) = state.daily_groups.get(state.selected_day).cloned() else {
        return;
    };
    // The popup widens past the shared detail size until the longest name
    // fits beside the 24 hour cells and the row total, up to the terminal.
    const HOURS_W: usize = 24 * 2;
    const TOTAL_W: usize = 8;
    let rows = day_activity_rows(state, &group);
    let longest = rows
        .iter()
        .map(|(_, name, _)| 2 + unicode_width::UnicodeWidthStr::width(name.as_str()))
        .max()
        .unwrap_or(0);
    let popup_area = match detail_popup_area(area, state.layout.popup_body) {
        Placement::Body(body) => body,
        Placement::Centered(shared) => {
            let wanted = u16::try_from(2 + 4 + longest + HOURS_W + TOTAL_W).unwrap_or(u16::MAX);
            let width = wanted.clamp(shared.width, area.width.saturating_sub(4).max(shared.width));
            centered(area, width, shared.height)
        }
    };
    state.layout.active_popup_area = Some(popup_area);
    frame.render_widget(Clear, popup_area);
    let inner = usize::from(popup_area.width.saturating_sub(2));
    // The day chart carries only its scale on the left, not the name column.
    const CHART_LABEL_W: usize = 6;
    const NAME_MIN_W: usize = 16;
    let chart_lead = 2 + CHART_LABEL_W + 2;
    // Narrow, an hour takes one column instead of two, and a session's name
    // and total sit on a line above its hours rather than beside them.
    let cell_w = if chart_lead + HOURS_W <= inner && 4 + NAME_MIN_W + HOURS_W + TOTAL_W <= inner {
        2
    } else {
        1
    };
    let hours_w = 24 * cell_w;
    let two_line = 4 + NAME_MIN_W + hours_w + TOTAL_W > inner;
    let row_h = if two_line { 2 } else { 1 };
    let name_w = if two_line {
        inner.saturating_sub(4 + TOTAL_W).max(1)
    } else {
        longest.clamp(
            NAME_MIN_W,
            inner.saturating_sub(4 + hours_w + TOTAL_W).max(NAME_MIN_W),
        )
    };
    let lead = if two_line { 4 } else { 2 + name_w + 2 };
    let cell = |two: &str| -> String { two.chars().take(cell_w).collect() };
    let axis_at = |lead: usize| {
        Line::from(vec![
            Span::raw(" ".repeat(lead)),
            Span::styled(
                if cell_w == 2 {
                    "0           6           12          18          24"
                } else {
                    "0     6     12    18    24"
                },
                Style::default().fg(theme::TIME),
            ),
        ])
    };
    let axis = axis_at(lead);
    let label = |text: String, color: Color| {
        Span::styled(
            format!("  {}  ", crate::text::fit_width(&text, name_w)),
            Style::default().fg(color),
        )
    };

    // The day against the average of its weekday before it, one scale.
    let all: Vec<&crate::aggregator::SessionInfo> = group.sessions.iter().collect();
    let day = hours_of(&all);
    let weekday = group.date.weekday();
    let usual = crate::aggregator::weekday_hour_avg(&state.daily_groups, group.date)
        [weekday.num_days_from_monday() as usize];
    let top = day.iter().chain(&usual).copied().max().unwrap_or(0).max(1);
    let mut header = vec![Span::styled(
        format!(
            " {} against a usual {} · {} vs {}",
            group.date.format("%Y-%m-%d"),
            group.date.format("%a"),
            crate::format_number(day.iter().sum()),
            crate::format_number(usual.iter().sum())
        ),
        Style::default().fg(theme::HEADER),
    )];
    let vs_usual = {
        use chrono::Timelike;
        let now = chrono::Local::now();
        crate::aggregator::day_vs_usual(
            &state.daily_groups,
            group.date,
            now.date_naive(),
            now.hour() as u8,
        )
    };
    if let Some(v) = vs_usual {
        if let Some(hour) = v.through {
            header.push(Span::styled(
                format!(
                    " · by {}:00 {} vs {}",
                    hour + 1,
                    crate::format_number(v.day),
                    crate::format_number(v.usual)
                ),
                Style::default().fg(theme::HEADER),
            ));
        }
        if let Some(pct) = v.pct() {
            header.push(Span::styled(
                format!(" ({pct}%)"),
                Style::default().fg(theme::TOKENS),
            ));
        }
    }
    let legend = Line::from(vec![
        Span::raw(" ".repeat(chart_lead)),
        Span::styled(
            "██",
            Style::default().fg(theme::primary_with_intensity(USUAL_TONE)),
        ),
        Span::styled(" within usual  ", Style::default().fg(theme::LABEL)),
        Span::styled("██", Style::default().fg(theme::TOKENS)),
        Span::styled(" above usual  ", Style::default().fg(theme::LABEL)),
        Span::styled(
            "░░",
            Style::default().fg(theme::primary_with_intensity(USUAL_TONE)),
        ),
        Span::styled(" short of usual", Style::default().fg(theme::LABEL)),
    ]);
    let mut lines = wrap_line(Line::from(header), inner, 1);
    lines.extend(wrap_line(legend, inner, chart_lead));
    // One scale for the day and its usual: each hour fills to the higher of
    // the two, so where they part shows without a line drawn over the bars.
    const CHART_ROWS: usize = 8;
    const USUAL_TONE: f64 = 0.35;
    let level = |t: u64| t as f64 / top as f64 * CHART_ROWS as f64;
    for row in (0..CHART_ROWS).rev() {
        let y_label = if row == CHART_ROWS - 1 {
            crate::format_number(top)
        } else {
            String::new()
        };
        let mut spans = vec![Span::styled(
            format!("  {y_label:>CHART_LABEL_W$}  "),
            Style::default().fg(theme::META),
        )];
        for (d, u) in day.iter().zip(&usual) {
            let (dl, ul) = (level(*d), level(*u));
            let r = row as f64;
            // Up to both heights: muted. The day past its usual: full. The
            // usual past the day: shaded, the hour's shortfall.
            let lo = dl.min(ul);
            let span = if lo >= r + 1.0 {
                Span::styled(
                    cell("██"),
                    Style::default().fg(theme::primary_with_intensity(USUAL_TONE)),
                )
            } else if dl >= r + 1.0 || (dl > ul && dl > r) {
                let fill = if dl >= r + 1.0 {
                    '█'
                } else {
                    let ramp = BLOCK_RAMP;
                    ramp[(((dl - r) * ramp.len() as f64) as usize).min(ramp.len() - 1)]
                };
                Span::styled(
                    cell(&format!("{fill}{fill}")),
                    Style::default().fg(theme::TOKENS),
                )
            } else if ul > r && *u > 0 {
                Span::styled(
                    cell("░░"),
                    Style::default().fg(theme::primary_with_intensity(USUAL_TONE)),
                )
            } else {
                Span::raw(cell("  "))
            };
            spans.push(span);
        }
        lines.push(Line::from(spans));
    }
    lines.push(axis_at(chart_lead));
    lines.push(Line::from(""));

    let cell_top = rows
        .iter()
        .flat_map(|(_, _, h)| h.iter())
        .copied()
        .max()
        .unwrap_or(0)
        .max(1);
    lines.push(Line::from(Span::styled(
        format!(" Sessions ({})", rows.len()),
        Style::default().fg(theme::HEADER),
    )));
    lines.push(axis);
    let cursor = state
        .day_activity_cursor()
        .min(rows.len().saturating_sub(1));
    state.set_day_activity_cursor(cursor);
    let first_row_line = lines.len();
    for (i, (_, name, hours)) in rows.iter().enumerate() {
        let selected = i == cursor;
        let mut name_span = label(
            format!("{}{name}", if selected { "▶ " } else { "" }),
            if selected {
                theme::TITLE
            } else {
                theme::PROJECT
            },
        );
        if selected {
            name_span.style = name_span.style.bg(theme::SELECTED_BG);
        }
        let total = Span::styled(
            format!("  {}", crate::format_number(hours.iter().sum())),
            Style::default().fg(theme::TOKENS),
        );
        let mut cells = Vec::new();
        for t in hours {
            if *t == 0 {
                cells.push(Span::styled(
                    cell(&format!("{} ", SPARK_CHARS[0])),
                    Style::default().fg(theme::SEPARATOR),
                ));
            } else {
                let ratio = *t as f64 / cell_top as f64;
                cells.push(Span::styled(
                    cell("██"),
                    Style::default().fg(theme::primary_with_intensity(theme::bar_intensity(ratio))),
                ));
            }
        }
        if two_line {
            lines.push(Line::from(vec![name_span, total]));
            lines.push(Line::from(
                std::iter::once(Span::raw(" ".repeat(lead)))
                    .chain(cells)
                    .collect::<Vec<_>>(),
            ));
        } else {
            lines.push(Line::from(
                std::iter::once(name_span)
                    .chain(cells)
                    .chain([total])
                    .collect::<Vec<_>>(),
            ));
        }
    }

    // The view moves only when the cursor row leaves it; scrolling down past
    // the first rows carries the chart above away.
    let visible = usize::from(popup_area.height.saturating_sub(2));
    let max_scroll = lines.len().saturating_sub(visible);
    let mut scroll = state.day_activity_scroll().min(max_scroll);
    if !rows.is_empty() {
        scroll = follow_row(
            scroll,
            first_row_line + cursor * row_h,
            row_h,
            visible,
            cursor == 0,
        );
    }
    state.set_day_activity_scroll(scroll);
    let row_lines: Vec<(usize, usize)> = (0..rows.len())
        .map(|i| (first_row_line + i * row_h, row_h))
        .collect();
    record_cursor_rows(state, popup_area, &row_lines, scroll);
    let popup = Paragraph::new(lines).scroll((scroll as u16, 0)).block(
        popup_block(&format!(" Activity · {} ", group.date.format("%Y-%m-%d"))).title_bottom(
            popup_hints(
                &mut state.layout,
                popup_area,
                &[
                    ("←→", "day"),
                    ("↑↓", "session"),
                    ("Enter", "info"),
                    ("Esc", "close"),
                ],
                Vec::new(),
            ),
        ),
    );
    frame.render_widget(popup, popup_area);
}

/// Inner width below which the Breakdown popup shortens its labels and bars.
pub(super) const BREAKDOWN_WIDE_W: usize = 60;

pub(super) fn draw_breakdown_detail_popup(
    frame: &mut Frame,
    area: Rect,
    items: &[BreakdownItem],
    models_start_idx: usize,
    tools_start_idx: usize,
    state: &mut AppState,
) {
    use ratatui::widgets::Clear;

    // The size every detail popup shares, so a long breakdown is not read
    // through a small window.
    let popup_area = detail_popup_area(area, state.layout.popup_body).rect();
    let popup_height = popup_area.height;
    state.layout.active_popup_area = Some(popup_area);

    frame.render_widget(Clear, popup_area);

    let (visible_height, _, scroll) =
        calc_scroll(popup_height, items.len(), state.daily_breakdown_scroll(), 3);
    state.set_daily_breakdown_scroll(scroll);

    // Narrow, the section labels and bars shrink, and a name gives way with
    // `…` so its count and share always show; one line per item keeps the
    // item-based scroll exact.
    let inner = usize::from(popup_area.width.saturating_sub(2));
    let narrow = inner < BREAKDOWN_WIDE_W;
    let (label_w, bar_w) = if narrow { (7, 5) } else { (10, 8) };
    let mut lines: Vec<Line> = vec![];
    for (i, item) in items.iter().enumerate().skip(scroll).take(visible_height) {
        let (label, bar_color, name, info, pct) = match item {
            BreakdownItem::Project(name, tokens, pct) => {
                let label =
                    if i == 0 || (i > 0 && !matches!(&items[i - 1], BreakdownItem::Project(..))) {
                        if narrow { "Proj" } else { "Projects" }
                    } else {
                        ""
                    };
                (
                    label,
                    theme::WARM,
                    name.clone(),
                    crate::format_number(*tokens),
                    *pct,
                )
            }
            BreakdownItem::Model(name, tokens, pct) => {
                let label = if i == models_start_idx { "Models" } else { "" };
                let short = crate::aggregator::normalize_model_name(name);
                (
                    label,
                    theme::PRIMARY,
                    short,
                    crate::format_number(*tokens),
                    *pct,
                )
            }
            BreakdownItem::Tool(name, count, pct) => {
                let label = if i == tools_start_idx { "Tools" } else { "" };
                (
                    label,
                    tool_category_color(name),
                    crate::aggregator::format_tool_short(name),
                    count.to_string(),
                    *pct,
                )
            }
        };

        let bar_len = (pct / 100.0 * bar_w as f64).round().min(bar_w as f64) as usize;
        let bar = crate::text::hbar(bar_len.max(1), bar_w);

        // pct already carries the share scaled to hundreds; reuse the
        // canonical formatter so the sub-one bucket renders consistently.
        let pct_str = crate::text::format_pct_f64(pct, 100.0);
        let figures = format!(" ({info}) {pct_str}");
        let name_room = inner.saturating_sub(1 + label_w + bar_w + 1 + figures.chars().count());
        let name = truncate_with_ellipsis(&name, name_room.max(1));
        let display_text = format!(" {name}{figures}");

        lines.push(Line::from(vec![
            Span::styled(
                format!(" {}", crate::text::fit_width(label, label_w)),
                Style::default().fg(theme::LABEL),
            ),
            Span::styled(bar, Style::default().fg(bar_color)),
            Span::styled(display_text, Style::default().fg(theme::TEXT_BRIGHT)),
        ]));
    }

    let total_items = items.len();
    let can_scroll_up = scroll > 0;
    let can_scroll_down = scroll + visible_height < total_items;
    let scroll_indicator = scroll_arrows(can_scroll_up, can_scroll_down, " ", " ");

    let popup = Paragraph::new(lines).block(
        popup_block(&format!(" Breakdown ({total_items}) ")).title_bottom({
            popup_hints(
                &mut state.layout,
                popup_area,
                &[("←→", "day"), ("↑↓", "scroll"), ("Enter/Esc", "close")],
                vec![Span::styled(
                    scroll_indicator,
                    Style::default().fg(theme::WARNING),
                )],
            )
        }),
    );

    frame.render_widget(popup, popup_area);
}
