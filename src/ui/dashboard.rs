use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Clear, Padding, Paragraph, Row, Table},
};

use crate::view_model::dashboard::{
    ECOSYSTEM_HEADER_ROWS, detail_content_size, detail_dates, eco_row_lines, ecosystem_body_rows,
    heatmap_max_weeks_back, language_rows, opens_month, panel_item_count, weekly_activity,
    weeks_back_to,
};
use std::collections::HashMap;

use chrono::NaiveDate;

use super::charts::{BLOCK_RAMP, SPARK_CHARS, hourly_bar_row};
use super::theme;
use super::{calc_scroll, cost_style_marked, cost_total_style, format_cost, short_month};
use crate::aggregator::CostCalculator;
use crate::{AppState, DashPanel, StripTarget};

/// Border + title styles for a dashboard panel, keyed off focus. Single source
/// for the seven panels' focused-color rule; the ◈/◇ marker stays per-panel
/// since its glyph form varies.
fn panel_styles(selected: bool) -> (Style, Style) {
    if selected {
        (
            Style::default().fg(theme::PRIMARY),
            Style::default().fg(theme::PRIMARY),
        )
    } else {
        (
            Style::default().fg(theme::BORDER),
            Style::default().fg(theme::LABEL),
        )
    }
}

fn resample_sparkline(
    data: &[(NaiveDate, u64)],
    width: usize,
    global_first: NaiveDate,
    global_last: NaiveDate,
) -> Vec<u64> {
    if width == 0 {
        return Vec::new();
    }
    let total_days = (global_last - global_first).num_days().max(1) as usize;
    let mut buckets = vec![0u64; width];
    for &(date, val) in data {
        let day_offset = (date - global_first).num_days().max(0) as usize;
        let bucket = (day_offset * width / total_days.max(1)).min(width.saturating_sub(1));
        buckets[bucket] += val;
    }
    buckets
}

fn render_sparkline(values: &[u64], global_max: u64, color: Color) -> Vec<Span<'static>> {
    let max_val = global_max.max(1);
    let spark: String = values
        .iter()
        .map(|&v| {
            if v == 0 {
                ' '
            } else {
                let top = BLOCK_RAMP.len() - 1;
                let idx = ((v as f64 / max_val as f64) * top as f64) as usize;
                BLOCK_RAMP[idx.min(top)]
            }
        })
        .collect();
    vec![
        Span::raw("       "),
        Span::styled(spark, Style::default().fg(color)),
    ]
}

/// Single-line `Top: A 20K · B 17K` form of the Ecosystem tool list, for
/// panels too short for one row per tool. A pair is appended only while the
/// whole line still fits: a half-drawn pair reads as a truncated number rather
/// than as "more". Composed apart from drawing so `max_width` is testable.
pub(super) fn eco_top_row(top_tools: &[(&str, usize)], max_width: usize) -> String {
    const NAME_WIDTH: usize = 10;
    let width = |t: &str| unicode_width::UnicodeWidthStr::width(t);
    let mut row = String::from(" Top:");
    for (i, (name, count)) in top_tools.iter().enumerate() {
        let short_name = crate::text::truncate_with_ellipsis(name, NAME_WIDTH);
        let piece = format!(
            "{} {short_name} {}",
            if i > 0 { " ·" } else { "" },
            crate::format_number(*count as u64)
        );
        if width(&row) + width(&piece) > max_width {
            break;
        }
        row.push_str(&piece);
    }
    row
}

/// Caption under the total-cost card. The pricing-gap variant carries a `*`
/// prefix and a digit count, so its width differs from the plain caption's by
/// an amount the data decides — each form is measured rather than sharing one
/// column threshold. The short form is the floor; below its width nothing fits.
pub(super) fn cost_caption_spans(gap_count: usize, long: bool) -> Vec<Span<'static>> {
    if gap_count == 0 {
        return vec![Span::styled(
            if long {
                "total cost (API est.)"
            } else {
                "cost (est.)"
            },
            Style::default().fg(theme::LABEL),
        )];
    }
    vec![
        Span::styled(
            "* ",
            Style::default()
                .fg(theme::WARNING)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if long {
                format!("{gap_count} models lack pricing")
            } else {
                format!("{gap_count} no-price")
            },
            Style::default().fg(theme::WARNING),
        ),
    ]
}

/// Narrowest widths at which each panel's columns still show whole: the
/// heatmap's thirteen weeks, the hour axis, the Costs figure columns, and a
/// ranked list with room for a name.
const HEATMAP_MIN_W: u16 = 32;
const HOURLY_MIN_W: u16 = 26;
const COSTS_MIN_W: u16 = 36;
const LIST_MIN_W: u16 = 28;
/// Stacked heights: the heatmap's week rows, and enough rows for a list to
/// read as a ranking.
const HEAT_H: u16 = 10;
const LIST_H: u16 = 14;

type RowSplit = fn(Rect) -> Option<std::rc::Rc<[Rect]>>;

fn heat_row(r: Rect) -> Option<std::rc::Rc<[Rect]>> {
    super::responsive::side_by_side(
        r,
        &[Constraint::Min(40), Constraint::Length(30)],
        &[HEATMAP_MIN_W, HOURLY_MIN_W],
    )
}

fn list_row(r: Rect) -> Option<std::rc::Rc<[Rect]>> {
    super::responsive::side_by_side(
        r,
        &[Constraint::Percentage(50), Constraint::Percentage(50)],
        &[COSTS_MIN_W, LIST_MIN_W],
    )
}

fn small_row(r: Rect) -> Option<std::rc::Rc<[Rect]>> {
    super::responsive::side_by_side(
        r,
        &[
            Constraint::Percentage(33),
            Constraint::Percentage(34),
            Constraint::Percentage(33),
        ],
        &[LIST_MIN_W; 3],
    )
}

/// The panel rows top to bottom, each with the height it takes when stacked.
const DASH_ROWS: [(RowSplit, &[DashPanel], u16); 3] = [
    (heat_row, &[DashPanel::Activity, DashPanel::Hourly], HEAT_H),
    (list_row, &[DashPanel::Costs, DashPanel::Projects], LIST_H),
    (
        small_row,
        &[
            DashPanel::Models,
            DashPanel::Ecosystem,
            DashPanel::Languages,
        ],
        LIST_H,
    ),
];

pub(super) fn draw_dashboard(frame: &mut Frame, area: Rect, state: &mut AppState) {
    // Footer: route through `help_bar` — keys/format live in one place.
    // Adding a global keybind still means listing it in each tab's bar,
    // but spacing/styling are centralised so sites can't drift.
    let mut pairs = vec![
        ("?", "help"),
        ("q", "quit"),
        ("←→", "panel"),
        ("↑↓", "scroll"),
        ("Enter", "detail"),
    ];
    // Only the ranked panels reorder; the focused one's title shows its order.
    if matches!(
        state.dashboard_panel,
        DashPanel::Projects | DashPanel::Models | DashPanel::Languages
    ) {
        pairs.push(("s", "sort"));
    }
    pairs.extend([("/", "search"), ("m", "pins")]);
    let help_h = super::tab_help_height(state, area.width, &pairs);
    let chunks = Layout::vertical([Constraint::Fill(1), Constraint::Length(help_h)]).split(area);
    let body = chunks[0];

    let panels = if DASH_ROWS.iter().all(|(split, _, _)| split(body).is_some()) {
        let rows = Layout::vertical([
            Constraint::Length(4),  // Stats cards (with border)
            Constraint::Length(10), // Heatmap + Hourly pattern (fixed to match week rows)
            Constraint::Fill(1),    // Bottom section (scales with terminal)
        ])
        .split(body);
        draw_stats_cards(frame, rows[0], state);
        let halves = Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).split(rows[2]);
        DASH_ROWS
            .iter()
            .zip([rows[1], halves[0], halves[1]])
            .flat_map(|((split, kinds, _), rect)| {
                let parts = split(rect).expect("the body-wide check held");
                kinds
                    .iter()
                    .copied()
                    .zip(parts.iter().copied())
                    .collect::<Vec<_>>()
            })
            .collect()
    } else {
        stacked_panels(frame, body, state)
    };

    for &(panel, rect) in &panels {
        draw_panel(frame, rect, state, panel);
    }
    // Store panel areas for click detection
    state.layout.dashboard_panel_areas = panels;

    super::draw_tab_help_bar(frame, state, chunks[1], &pairs);
}

/// One stacked slot: the Overview cards, a row that still fits side by side,
/// or a single panel of a row that did not.
enum Slot {
    Overview,
    Row(usize),
    Panel(DashPanel),
}

/// Lays the dashboard out one slot under another and draws the Overview if it
/// is on screen; returns the panels that are, with their areas.
fn stacked_panels(frame: &mut Frame, body: Rect, state: &mut AppState) -> Vec<(DashPanel, Rect)> {
    let mut slots = vec![(Slot::Overview, overview_height(body.width))];
    for (i, (split, kinds, h)) in DASH_ROWS.iter().enumerate() {
        if split(body).is_some() {
            slots.push((Slot::Row(i), *h));
        } else {
            slots.extend(kinds.iter().map(|&p| (Slot::Panel(p), *h)));
        }
    }
    fn kinds_of(slot: &Slot) -> &[DashPanel] {
        match slot {
            Slot::Overview => &[],
            Slot::Row(i) => DASH_ROWS[*i].1,
            Slot::Panel(p) => std::slice::from_ref(p),
        }
    }
    let parts: Vec<_> = slots
        .iter()
        .map(|(slot, height)| super::responsive::Part {
            height: *height,
            panels: kinds_of(slot)
                .iter()
                .map(|&p| super::responsive::Named {
                    full: panel_name(p, false),
                    short: panel_name(p, true),
                    target: StripTarget::Dashboard(p),
                })
                .collect(),
        })
        .collect();
    let last = slots.len() - 1;
    let (rects, hits) = super::responsive::stack_panels(
        frame,
        body,
        &parts,
        StripTarget::Dashboard(state.dashboard_panel),
        last,
        &mut state.stack_start.dashboard,
    );
    state.layout.stack_strip = hits;

    let mut panels = Vec::new();
    for ((slot, _), rect) in slots.into_iter().zip(rects) {
        let Some(rect) = rect else { continue };
        match slot {
            Slot::Overview => draw_stats_cards(frame, rect, state),
            Slot::Row(i) => {
                let (split, kinds, _) = DASH_ROWS[i];
                let parts = split(rect).expect("the body-wide check held");
                panels.extend(kinds.iter().copied().zip(parts.iter().copied()));
            }
            Slot::Panel(p) => panels.push((p, rect)),
        }
    }
    panels
}

/// A panel's name on the stacked strip, or its short form when the full
/// names do not fit the width.
fn panel_name(panel: DashPanel, short: bool) -> &'static str {
    match (panel, short) {
        (DashPanel::Activity, false) => "Activity",
        (DashPanel::Activity, true) => "Act",
        (DashPanel::Hourly, false) => "Hourly",
        (DashPanel::Hourly, true) => "Hour",
        (DashPanel::Costs, false) => "Costs",
        (DashPanel::Costs, true) => "Cost",
        (DashPanel::Projects, false) => "Projects",
        (DashPanel::Projects, true) => "Proj",
        (DashPanel::Models, false) => "Models",
        (DashPanel::Models, true) => "Model",
        (DashPanel::Ecosystem, false) => "Ecosystem",
        (DashPanel::Ecosystem, true) => "Eco",
        (DashPanel::Languages, false) => "Languages",
        (DashPanel::Languages, true) => "Lang",
    }
}

fn draw_panel(frame: &mut Frame, rect: Rect, state: &mut AppState, panel: DashPanel) {
    let selected = state.dashboard_panel == panel;
    let scroll = state.dashboard_scroll[panel];
    match panel {
        DashPanel::Costs => draw_recent_costs(frame, rect, state, selected, scroll),
        DashPanel::Projects => draw_top_projects(frame, rect, state, selected, scroll),
        DashPanel::Models => draw_model_tokens(frame, rect, state, selected, scroll),
        DashPanel::Ecosystem => draw_tool_usage(frame, rect, state, selected),
        DashPanel::Languages => draw_languages(frame, rect, state, selected, scroll),
        DashPanel::Activity => {
            draw_heatmap(frame, rect, state, selected, state.activity_weeks_back);
        }
        DashPanel::Hourly => draw_hourly_pattern(frame, rect, state, selected),
    }
}

/// Shown in place of the Overview cards when nothing was found. Two lines:
/// the panel's inner height is fixed at two, so a third is silently clipped.
/// Names the path so the reader can check it, and the command that fills it.
pub(super) fn empty_dashboard_lines() -> Vec<Line<'static>> {
    vec![
        Line::from(Span::styled(
            "No Claude Code sessions found",
            Style::default().fg(theme::WARNING).bold(),
        )),
        Line::from(Span::styled(
            "Looked in ~/.claude/projects/**/*.jsonl — run `claude` once, then reopen",
            Style::default().fg(theme::PLACEHOLDER),
        )),
    ]
}

const TOTAL_TOKENS_LABEL: &str = "total tokens";
const CARD_MARGIN: usize = 2;
/// The longest label a card must show whole.
const CARD_LABEL_W: usize = "active days".len();

/// Four cards too narrow for their labels go two by two.
fn cards_wrap(inner_width: u16) -> bool {
    usize::from(inner_width / 4) < CARD_LABEL_W + CARD_MARGIN
}

/// The Overview's height: two rows of cards when they wrap.
fn overview_height(width: u16) -> u16 {
    if cards_wrap(width.saturating_sub(2)) {
        6
    } else {
        4
    }
}

fn draw_stats_cards(frame: &mut Frame, area: Rect, state: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::BORDER))
        .title(Span::styled(
            " Overview ",
            Style::default().fg(theme::PRIMARY),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    // Every card is one value over one label, with a cell of air each side so
    // neighbours never touch. The total-tokens card gives way first.
    let card_count: u16 = if usize::from(inner.width / 5) >= TOTAL_TOKENS_LABEL.len() + CARD_MARGIN
    {
        5
    } else {
        4
    };
    let chunks: Vec<Rect> = if cards_wrap(inner.width) {
        Layout::vertical([Constraint::Length(2); 2])
            .split(inner)
            .iter()
            .flat_map(|row| {
                Layout::horizontal([Constraint::Ratio(1, 2); 2])
                    .split(*row)
                    .to_vec()
            })
            .collect()
    } else {
        Layout::horizontal(vec![
            Constraint::Ratio(1, u32::from(card_count));
            usize::from(card_count)
        ])
        .split(inner)
        .to_vec()
    };

    let session_count = state.stats.total_sessions_count;

    // Four zeroes read the same whether the tool is broken or the machine has
    // simply never run Claude Code. Only the empty case needs saying, so this
    // returns before the cards rather than adding a caption to every launch.
    // Judged on the unfiltered data: a filter that matches nothing is not a
    // missing install, and its zero cards already say "none in this range".
    let nothing_on_disk = state.original_stats.total_sessions_count == 0;
    if session_count == 0 && nothing_on_disk && !state.loading {
        frame.render_widget(Paragraph::new(empty_dashboard_lines()).centered(), inner);
        return;
    }

    let sessions_card = Paragraph::new(vec![
        Line::from(Span::styled(
            format!("{session_count}"),
            Style::default()
                .fg(theme::SUCCESS)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        Line::from(Span::styled("sessions", Style::default().fg(theme::LABEL)))
            .alignment(Alignment::Center),
    ])
    .block(Block::default().borders(Borders::NONE));

    let active_days = state.active_days();
    let days_card = Paragraph::new(vec![
        Line::from(Span::styled(
            format!("{active_days}"),
            Style::default()
                .fg(theme::WARM)
                .add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Center),
        Line::from(Span::styled(
            "active days",
            Style::default().fg(theme::LABEL),
        ))
        .alignment(Alignment::Center),
    ])
    .block(Block::default().borders(Borders::NONE));

    // Work (input + output) leads, since cache reads would bury it; the
    // cache-inclusive total sits beside it so totals elsewhere can be matched.
    let card_width = chunks[0].width as usize;
    let tokens = &state.stats.total_tokens;
    let value_card = |value: String, color, label: &'static str| {
        Paragraph::new(vec![
            Line::from(Span::styled(
                value,
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Center),
            Line::from(Span::styled(label, Style::default().fg(theme::LABEL)))
                .alignment(Alignment::Center),
        ])
        .block(Block::default().borders(Borders::NONE))
    };
    let tokens_card = value_card(
        crate::format_number(tokens.work_tokens()),
        theme::PRIMARY,
        "work tokens",
    );
    let total_tokens_card = value_card(
        crate::format_number(tokens.all_tokens()),
        theme::META,
        TOTAL_TOKENS_LABEL,
    );

    // If any model lacks pricing, flag the cost figure with `*` and a warning caption so
    // users are not misled by a silently under-counted total. Pricing entries live in
    // `pricing.rs`; unknown models are detected during stats aggregation and collected
    // in `state.models_without_pricing`.
    let pricing_gap_count = state.models_without_pricing.len();
    let cost_text = if pricing_gap_count == 0 {
        super::format_cost(state.total_cost, 2)
    } else {
        format!("{}*", super::format_cost(state.total_cost, 2))
    };
    let mut caption_spans = cost_caption_spans(pricing_gap_count, true);
    if super::spans_width(&caption_spans) + CARD_MARGIN > card_width {
        caption_spans = cost_caption_spans(pricing_gap_count, false);
    }
    let caption = Line::from(caption_spans).alignment(Alignment::Center);
    let cost_card = Paragraph::new(vec![
        Line::from(Span::styled(
            cost_text,
            cost_total_style(pricing_gap_count > 0),
        ))
        .alignment(Alignment::Center),
        caption,
    ])
    .block(Block::default().borders(Borders::NONE));

    frame.render_widget(sessions_card, chunks[0]);
    frame.render_widget(days_card, chunks[1]);
    frame.render_widget(tokens_card, chunks[2]);
    if card_count == 5 {
        frame.render_widget(total_tokens_card, chunks[3]);
    }
    frame.render_widget(cost_card, chunks[usize::from(card_count) - 1]);
}

fn draw_heatmap(frame: &mut Frame, area: Rect, state: &AppState, selected: bool, scroll: usize) {
    use chrono::{Datelike, Duration, Local};

    let today = Local::now().date_naive();
    let available_width = area.width.saturating_sub(2) as usize;
    let max_weeks_for_width = available_width.saturating_sub(4) / 2;
    let weeks = max_weeks_for_width.clamp(13, 52);

    let daily_work: std::collections::HashMap<chrono::NaiveDate, u64> = state
        .daily_groups
        .iter()
        .map(|group| {
            let tokens: u64 = group.work_tokens();
            (group.date, tokens)
        })
        .collect();

    let scroll = scroll.min(heatmap_max_weeks_back(state, today));

    let scroll_weeks = scroll as i64;
    let today_weekday = today.weekday().num_days_from_sunday() as i64;
    let last_saturday =
        today + Duration::days(6 - today_weekday) - Duration::days(scroll_weeks * 7);
    let adjusted_start = last_saturday - Duration::days((weeks * 7 - 1) as i64);
    let display_end = last_saturday;

    let max_tokens = daily_work.values().max().copied().unwrap_or(1);
    let get_color = |tokens: u64| -> Color {
        if tokens == 0 {
            theme::HEATMAP_EMPTY
        } else {
            let ratio = tokens as f64 / max_tokens as f64;
            if ratio < 0.15 {
                theme::HEATMAP_LOW
            } else if ratio < 0.35 {
                theme::HEATMAP_MID
            } else if ratio < 0.65 {
                theme::HEATMAP_HIGH
            } else {
                theme::PRIMARY
            }
        }
    };

    let month_name = |m: u32| -> &'static str {
        match m {
            1 => "Jan",
            2 => "Feb",
            3 => "Mar",
            4 => "Apr",
            5 => "May",
            6 => "Jun",
            7 => "Jul",
            8 => "Aug",
            9 => "Sep",
            10 => "Oct",
            11 => "Nov",
            12 => "Dec",
            _ => "",
        }
    };

    let mut lines: Vec<Line> = Vec::new();

    let content_width = 4 + weeks * 2;
    let padding = if available_width > content_width {
        (available_width - content_width) / 2
    } else {
        0
    };
    let pad_str = " ".repeat(padding);

    let mut month_row: Vec<Span> = vec![Span::raw(format!("{pad_str}    "))];
    let mut prev_month = 0u32;
    let mut prev_year = 0i32;
    let mut used_chars = 0usize;
    for week in 0..weeks {
        let expected_pos = week * 2;
        let week_start = adjusted_start + Duration::days((week * 7) as i64);
        let month = week_start.month();
        let year = week_start.year();
        if month != prev_month {
            let label = if year != prev_year || week == 0 {
                format!("{}/{}", year % 100, month_name(month))
            } else {
                month_name(month).to_string()
            };
            // Always insert at least 1 space between adjacent labels so a
            // month that starts the same column where the previous label
            // ended doesn't render as one run-on token. After the first
            // label, a 0-gap means visual collision.
            let raw_gap = expected_pos.saturating_sub(used_chars);
            let gap = if used_chars == 0 {
                raw_gap
            } else {
                raw_gap.max(1)
            };
            // A label running past the last week is cut at the frame; the
            // trailing label below right-aligns it instead.
            if used_chars + gap + label.len() > weeks * 2 {
                break;
            }
            if gap > 0 {
                month_row.push(Span::raw(" ".repeat(gap)));
                used_chars += gap;
            }
            month_row.push(Span::styled(
                label.clone(),
                Style::default().fg(theme::TIME),
            ));
            used_chars += label.len();
            prev_month = month;
            prev_year = year;
        }
    }
    // If the last visible cell falls in a month whose label was never pushed
    // (the trailing partial week starts in the previous month), right-align
    // a synthetic label so the user can still tell which month the rightmost
    // cells belong to.
    let trailing = display_end.min(today);
    if trailing.month() != prev_month {
        let label = if trailing.year() != prev_year {
            format!("{}/{}", trailing.year() % 100, month_name(trailing.month()))
        } else {
            month_name(trailing.month()).to_string()
        };
        let cells_width = weeks * 2;
        let target_end = cells_width;
        let label_start = target_end.saturating_sub(label.len());
        if label_start > used_chars {
            let gap = label_start - used_chars;
            month_row.push(Span::raw(" ".repeat(gap)));
            month_row.push(Span::styled(label, Style::default().fg(theme::TIME)));
        }
    }
    lines.push(Line::from(month_row));

    let day_labels = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    for (day_idx, day_label) in day_labels.iter().enumerate() {
        let label = match day_idx {
            1 | 3 | 5 => *day_label,
            _ => "",
        };
        let mut row_spans: Vec<Span> = vec![Span::styled(
            format!("{pad_str}{label:<4}"),
            Style::default().fg(theme::TIME),
        )];

        for week in 0..weeks {
            let date = adjusted_start + Duration::days((week * 7 + day_idx) as i64);
            if date <= display_end && date <= today {
                let tokens = daily_work.get(&date).copied().unwrap_or(0);
                let color = get_color(tokens);
                row_spans.push(Span::styled("■ ", Style::default().fg(color)));
            } else {
                row_spans.push(Span::raw("  "));
            }
        }
        lines.push(Line::from(row_spans));
    }

    let start_str = adjusted_start.format("%m-%d").to_string();
    let end_str = display_end.min(today).format("%m-%d").to_string();
    // The date range labels the heatmap's start→end axis, so it stays
    // bottom-left aligned with the cells; the intensity key reads cleaner
    // tucked to the bottom-right.
    let date_label = Line::from(Span::styled(
        format!(" {start_str} - {end_str} "),
        Style::default().fg(theme::TIME),
    ));
    let intensity_legend = Line::from(vec![
        Span::styled("Less ", Style::default().fg(theme::META)),
        Span::styled("■ ", Style::default().fg(theme::HEATMAP_EMPTY)),
        Span::styled("■ ", Style::default().fg(theme::HEATMAP_LOW)),
        Span::styled("■ ", Style::default().fg(theme::HEATMAP_MID)),
        Span::styled("■ ", Style::default().fg(theme::HEATMAP_HIGH)),
        Span::styled("■ ", Style::default().fg(theme::PRIMARY)),
        Span::styled(" More ", Style::default().fg(theme::META)),
    ])
    .alignment(Alignment::Right);

    let (border_style, title_style) = panel_styles(selected);

    let actual_end = display_end.min(today);
    // Year-qualified full dates so the span reads unambiguously: the bottom
    // legend's `%m-%d` axis labels look reversed when the window crosses a
    // year, so the title carries the authoritative range. Full `%Y` — a
    // 2-digit year reads as a month-day pair at a glance.
    let marker = if selected { '◈' } else { '◇' };
    let title = format!(
        " {marker} Activity {} - {}",
        adjusted_start.format("%Y-%m-%d"),
        actual_end.format("%Y-%m-%d"),
    );

    // The date (left) and intensity key (right) share the bottom border row;
    // on a too-narrow panel a right-aligned legend would overwrite the date,
    // so drop the legend below the width that fits both.
    let date_w = start_str.len() + end_str.len() + 5; // " MM-DD - MM-DD "
    const LEGEND_W: usize = 21; // "Less ■ ■ ■ ■ ■  More "
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(super::fit_title(
            Span::styled(title, title_style),
            area.width,
        ))
        .title_bottom(date_label);
    if available_width >= date_w + LEGEND_W {
        block = block.title_bottom(intensity_legend);
    }
    let heatmap = Paragraph::new(lines).block(block);

    frame.render_widget(heatmap, area);
}

/// Average work tokens per clock hour of a calendar day. Subagents count
/// and idle days divide, so the 24 hours sum to the view's tokens per day
/// like every other per-day figure.
pub(crate) fn hourly_average(
    state: &AppState,
    today: chrono::NaiveDate,
) -> std::collections::HashMap<u8, u64> {
    let mut hourly_total: std::collections::HashMap<u8, u64> = std::collections::HashMap::new();
    for session in state.daily_groups.iter().flat_map(|g| &g.sessions) {
        for (hour, tokens) in &session.day_hourly_work_tokens {
            *hourly_total.entry(*hour).or_insert(0) += tokens;
        }
    }
    let num_days = state.calendar_days(today) as u64;
    hourly_total
        .into_iter()
        .map(|(h, t)| (h, t / num_days))
        .collect()
}

fn draw_hourly_pattern(frame: &mut Frame, area: Rect, state: &AppState, selected: bool) {
    let hourly_avg = hourly_average(state, chrono::Local::now().date_naive());

    let max_tokens = hourly_avg.values().max().copied().unwrap_or(1);
    let total_avg: u64 = hourly_avg.values().sum();

    let inner_height = area.height.saturating_sub(3) as usize;

    let mut lines: Vec<Line> = Vec::new();

    // Bar graph (vertical style in rows)
    for row in (0..inner_height).rev() {
        let row_chars = hourly_bar_row(&hourly_avg, max_tokens, row, inner_height);
        lines.push(Line::from(Span::styled(
            row_chars,
            Style::default().fg(theme::PRIMARY),
        )));
    }

    // Hour labels — `24` marks the right edge (= midnight next day = end of
    // the final bar's hour window), giving a natural 0..24 axis.
    lines.push(Line::from(Span::styled(
        "0     6    12    18   24",
        Style::default().fg(theme::TIME),
    )));

    // Tie-break on the hour: HashMap iteration order is randomized, so a
    // bare max_by_key flips the label between equal-value hours per frame.
    let peak_entry = hourly_avg
        .iter()
        .max_by_key(|(h, t)| (*t, std::cmp::Reverse(*h)));
    let peak_title = if let Some((h, t)) = peak_entry {
        format!(" Peak: {}-{}h ({}) ", h, h + 1, crate::format_number(*t))
    } else {
        format!(" Peak: - ({}/day) ", crate::format_number(total_avg))
    };

    let (border_style, title_style) = panel_styles(selected);
    let prefix = if selected { "◈" } else { "◇" };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(Line::from(vec![Span::styled(
            format!(" {prefix} Hourly avg "),
            title_style,
        )]))
        .title_bottom(super::fit_title(
            Span::styled(peak_title, Style::default().fg(theme::LABEL)),
            area.width,
        ));

    let paragraph = Paragraph::new(lines).centered().block(block);
    frame.render_widget(paragraph, area);
}

/// A figure cell: right-aligned so a column's numbers end on one edge and
/// read by magnitude down the column.
fn figure_cell(text: String, style: Style) -> Cell<'static> {
    Cell::from(Line::styled(text, style).right_aligned())
}

/// The block of a compact table panel: one column of room inside each border,
/// so neither the rank nor the right-aligned last column meets the frame.
fn figure_panel_block(title: Span<'static>, border_style: Style, width: u16) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .padding(Padding::horizontal(1))
        .title(super::fit_title(title, width))
}

fn draw_top_projects(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    selected: bool,
    scroll: usize,
) {
    let mut projects: Vec<_> = state.stats.project_stats.iter().collect();
    // Sort goes through `state.sort_projects` (single source of truth) so
    // the panel draw, detail popup, keyboard Enter, and mouse double-click
    // all index into the same list. Alphabetical tiebreaker (lint #30) is
    // inside the helper.
    state.sort_projects(&mut projects);

    let total_tokens: u64 = projects.iter().map(|(_, s)| s.work_tokens).sum();
    let (visible_height, _, scroll) = calc_scroll(area.height, projects.len(), scroll, 2);

    // Name column = width minus the fixed columns (rank 4, tokens 6, pct 4),
    // 3 inter-column gaps, 2 borders and their padding. Ellipsis-truncate so a long project
    // name shrinks to `…` at narrow widths instead of a raw cut at the border
    // (matches the sibling Models panel).
    let name_w = (area.width as usize)
        .saturating_sub(4 + 6 + 4 + 3 + 2 + 2)
        .max(1);
    let rows: Vec<Row> = projects
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible_height)
        .map(|(i, (name, stats))| {
            let pct_str = crate::text::format_pct(stats.work_tokens, total_tokens);
            let dir_name = state.project_label(name);
            let tokens_str = crate::format_number(stats.work_tokens);

            Row::new(vec![
                Cell::from(format!("{}.", i + 1)).style(Style::default().fg(theme::LABEL)),
                // Default fg, as every compact panel's name column, so the
                // panels read as one set; role colors belong to the popups.
                Cell::from(super::truncate_with_ellipsis(&dir_name, name_w)),
                figure_cell(tokens_str, Style::default().fg(theme::TOKENS)),
                figure_cell(pct_str, Style::default().fg(theme::META)),
            ])
        })
        .collect();

    let (border_style, title_style) = panel_styles(selected);

    // When there are no projects (e.g. empty filter result), show `0/0`
    // instead of the misleading `1/1` that the previous `.max(1)` produced.
    let total = projects.len();
    let pos = if total == 0 { 0 } else { scroll + 1 };
    let sort_label = state.dashboard_projects_sort.label();
    let title = if selected {
        format!(" ◈ Projects {pos}/{total} · {sort_label} (s) ")
    } else {
        format!(" ◇ Projects {pos}/{total} · {sort_label}")
    };

    let table = Table::new(
        rows,
        [
            Constraint::Length(4),
            // The name gives way first: a figure cut short reads as a smaller one.
            Constraint::Min(1),
            Constraint::Length(6),
            Constraint::Length(4),
        ],
    )
    .block(figure_panel_block(
        Span::styled(title, title_style),
        border_style,
        area.width,
    ));

    frame.render_widget(table, area);
}

fn draw_model_tokens(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    selected: bool,
    scroll: usize,
) {
    let models = crate::view_model::dashboard::model_rows(state);

    let total_tokens: u64 = models.iter().map(|(_, t, _)| *t).sum();

    let (visible_height, _, scroll) = calc_scroll(area.height, models.len(), scroll, 2);

    // Name column gets whatever Min(8) leaves after the fixed columns
    // (rank 3, tokens 6, pct 4) + 3 inter-column gaps + 2 borders + padding.
    // pct is `NN%` — matches the Languages / Projects panels for visual
    // consistency across the Dashboard grid.
    let name_w = (area.width as usize)
        .saturating_sub(3 + 6 + 4 + 3 + 2 + 2)
        .max(1);
    let rows: Vec<Row> = models
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible_height)
        .map(|(i, (name, tokens, _))| {
            let rank = format!("{}.", i + 1);
            let pct = crate::text::format_pct(*tokens, total_tokens);
            Row::new(vec![
                Cell::from(rank).style(Style::default().fg(theme::LABEL)),
                // Default fg, matching the other compact panels' names.
                Cell::from(super::truncate_with_ellipsis(name, name_w)),
                figure_cell(
                    crate::format_number(*tokens),
                    Style::default().fg(theme::PRIMARY),
                ),
                figure_cell(pct, Style::default().fg(theme::META)),
            ])
        })
        .collect();

    let (border_style, title_style) = panel_styles(selected);

    let sort_label = state.dashboard_models_sort.label();
    let pos = if models.is_empty() { 0 } else { scroll + 1 };
    let total = models.len();
    let title = if selected {
        format!(" ◈ Models {pos}/{total} · {sort_label} (s) ")
    } else {
        format!(" ◇ Models {pos}/{total} · {sort_label}")
    };

    let table = Table::new(
        rows,
        [
            Constraint::Length(3),
            // The name gives way first: a figure cut short reads as a smaller one.
            Constraint::Min(1),
            Constraint::Length(6),
            Constraint::Length(4),
        ],
    )
    .block(figure_panel_block(
        Span::styled(title, title_style),
        border_style,
        area.width,
    ));

    frame.render_widget(table, area);
}

fn draw_tool_usage(frame: &mut Frame, area: Rect, state: &mut AppState, selected: bool) {
    // Ecosystem & Health — progressive disclosure by inner height:
    // Tier 1 always (per-category summary, kept split unlike popup's
    // merged Tools tab), Tier 2 ≥8 (top tools), Tier 3 ≥11 (alerts).
    use crate::aggregator::{ToolCategory, classify_tool, mcp_server_of};

    let tools: Vec<_> = state
        .stats
        .tool_usage
        .iter()
        .filter(|(name, _)| !name.is_empty())
        .collect();

    let (mut builtin, mut skill, mut agent, mut mcp): (
        Vec<usize>,
        Vec<usize>,
        Vec<usize>,
        Vec<usize>,
    ) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut mcp_keys: Vec<&String> = Vec::new();
    let mut all_tools: Vec<(&str, usize)> = Vec::new();
    let mut command: Vec<usize> = Vec::new();
    let mut skill_used_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut command_used_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut agent_used_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (name, count) in &tools {
        all_tools.push((name.as_str(), **count));
        match classify_tool(name) {
            ToolCategory::BuiltIn => builtin.push(**count),
            ToolCategory::Skill { .. } => {
                skill.push(**count);
                skill_used_keys.insert((*name).clone());
            }
            ToolCategory::Agent { .. } => {
                agent.push(**count);
                agent_used_keys.insert((*name).clone());
            }
            ToolCategory::Command { .. } => {
                command.push(**count);
                command_used_keys.insert((*name).clone());
            }
            ToolCategory::Mcp { .. } => {
                mcp.push(**count);
                mcp_keys.push(*name);
            }
        }
    }

    // MCP unique-count is server-level (matches detail popup semantics).
    // Includes both servers seen in logs AND configured-but-never-used servers
    // so the preview group count matches what the Tools popup body shows.
    let mut mcp_servers: std::collections::HashSet<String> = std::collections::HashSet::new();
    for key in &mcp_keys {
        if let Some(server) = mcp_server_of(key) {
            mcp_servers.insert(server);
        }
    }
    for status in &state.mcp_status {
        if status.configured {
            mcp_servers.insert(status.name.clone());
        }
    }

    let builtin_total: usize = builtin.iter().sum();
    let skill_total: usize = skill.iter().sum();
    let agent_total: usize = agent.iter().sum();
    let mcp_total: usize = mcp.iter().sum();
    let command_total: usize = command.iter().sum();
    let grand_total = builtin_total + skill_total + agent_total + mcp_total + command_total;

    // Inner area starts at (area.x + 1, area.y + 1) due to the bordered Block.
    let inner_x = area.x + 1;
    let inner_y = area.y + 1;
    let inner_width = area.width.saturating_sub(2);
    let inner_height = area.height.saturating_sub(2) as usize;

    // ── Tier 1: per-category summary ────────────────────────────────────
    // Order matches popup tabs. Built-in + MCP merge into "Tools" with
    // `tools_uniq` = 1 (Built-in collapsed group) + MCP server count,
    // so "groups" has one meaning across preview and popup.
    let tools_uniq = usize::from(!builtin.is_empty()) + mcp_servers.len();
    let tools_total_calls = builtin_total + mcp_total;
    // Skills / Commands / Subagents preview counts include configured-but-
    // unused entries so they match the popup body's row count exactly.
    // Counting only entries with calls would make the same word "uniq"
    // disagree between the preview and the popup, matching the regression
    // pattern that `tools_uniq` also avoids.
    let extra_skill = state
        .configured_resources
        .skills
        .iter()
        .filter(|n| !skill_used_keys.contains(&format!("skill:{n}")))
        .count();
    let extra_command = state
        .configured_resources
        .commands
        .iter()
        .filter(|n| !command_used_keys.contains(&format!("command:{n}")))
        .count();
    let extra_agent = state
        .configured_resources
        .agents
        .iter()
        .filter(|n| !agent_used_keys.contains(&format!("agent:{n}")))
        .count();
    let skills_uniq = skill.len() + extra_skill;
    let commands_uniq = command.len() + extra_command;
    let subagents_uniq = agent.len() + extra_agent;
    // Colors come from `theme::CAT_*` (single source of truth) — the same
    // Tools color flows from the preview row into the popup tab so the
    // transition feels visually contiguous instead of like switching
    // categories.
    let categories: [(usize, &str, usize, &str, usize, Color); 4] = [
        (
            0,
            "Tools",
            tools_uniq,
            "groups",
            tools_total_calls,
            theme::CAT_TOOLS,
        ),
        (
            1,
            "Skills",
            skills_uniq,
            "uniq",
            skill_total,
            theme::CAT_SKILLS,
        ),
        (
            2,
            "Commands",
            commands_uniq,
            "uniq",
            command_total,
            theme::CAT_COMMANDS,
        ),
        (
            3,
            "Subagents",
            subagents_uniq,
            "uniq",
            agent_total,
            theme::CAT_SUBAGENTS,
        ),
    ];

    // Stale MCP servers (≥30d) get inlined on the MCP row whenever there are any,
    // regardless of which tiers are visible. Tier 3 may also list them as a
    // standalone alert; the duplication is intentional — tying the warning to its
    // category line makes "which thing is stale" visually unambiguous.
    let stale_at = state.stale_reference();
    let stale_mcp_count: usize = state
        .mcp_status
        .iter()
        .filter(|s| s.is_underutilized(stale_at, 30))
        .count();

    // Health alerts are computed up-front so we know how many lines Tier 3 needs.
    let pricing_gap = state.models_without_pricing.len();
    let retention_warn = state.retention_warning.as_ref();
    let mut alerts: Vec<(String, Color)> = Vec::new();
    if pricing_gap > 0 {
        alerts.push((
            format!("! pricing gap: {pricing_gap} models (counted as $0)"),
            theme::WARNING,
        ));
    }
    if stale_mcp_count > 0 {
        alerts.push((
            format!("! {stale_mcp_count} stale MCP servers (unused ≥30d)"),
            theme::WARNING,
        ));
    }
    if let Some(warn) = retention_warn {
        let prefix = if warn.is_default {
            "default"
        } else {
            "configured"
        };
        alerts.push((
            format!("! retention {}d {prefix} — risk of loss", warn.days),
            theme::WARNING,
        ));
    }

    // Tier visibility based on inner_height. Order: Tier 1 first, then add 2/3 if
    // we still have room. Each tier reserves a separator line above it.
    let category_rows: Vec<(usize, &str, usize, &str, usize, Color)> = categories
        .into_iter()
        .filter(|(_, _, uniq, _, _, _)| *uniq > 0)
        .collect();
    let tier1_lines = category_rows.len();

    // How many lines would Tier 2 need at full size? 1 header + up to 3 tools.
    let mut top_tools: Vec<(&str, usize)> = all_tools.clone();
    top_tools.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    top_tools.truncate(3);
    let tier2_full = if top_tools.is_empty() {
        0
    } else {
        1 + top_tools.len()
    };
    let tier2_compressed = if top_tools.is_empty() { 0 } else { 1 };
    // Tier 3: alerts.len() rows; if no alerts, 1 row "all systems nominal".
    let tier3_full = alerts.len().max(1);

    let want_full = tier1_lines + 1 + tier2_full + 1 + tier3_full; // separators included
    let want_med = tier1_lines + 1 + tier2_full;
    let want_compressed = tier1_lines + 1 + tier2_compressed;

    let (show_tier2, show_tier3, compress_tier2) = if inner_height >= want_full {
        (true, true, false)
    } else if inner_height >= want_med {
        (true, false, false)
    } else if inner_height >= want_compressed {
        (true, false, true)
    } else {
        (false, false, false)
    };

    let mut lines: Vec<Line> = Vec::new();

    // Tier 1
    for (row_offset, (section_idx, label, uniq_count, uniq_unit, total, color)) in
        category_rows.iter().enumerate()
    {
        let prefix_label = format!(" {label:<10}");
        let total_str = crate::format_number(*total as u64);
        let middle_full = format!(" {uniq_count} {uniq_unit} · {total_str}");
        let arrow_pos = (inner_width as usize).saturating_sub(2);
        // Inline stale flag on the Tools row only if it leaves room for the
        // trailing `▶`. The Tier 3 health alert below carries the same info
        // for narrow panels.
        let mcp_stale_inline = *label == "Tools" && stale_mcp_count > 0;
        let stale_suffix = if mcp_stale_inline {
            format!("   {stale_mcp_count} stale")
        } else {
            String::new()
        };
        let prefix_len = prefix_label.chars().count();
        let middle_avail = arrow_pos.saturating_sub(prefix_len);
        // When the full "{N groups · {total}}" doesn't fit before the trailing
        // ▶, drop the group/uniq prefix and show just the total. Truncating
        // mid-number would mislead the reader: a clipped magnitude suffix
        // (e.g. losing the `K`/`M`) reads as a much smaller value than it is.
        let middle_base = if middle_full.chars().count() <= middle_avail {
            middle_full
        } else {
            format!(" {total_str}")
        };
        let middle = if mcp_stale_inline
            && middle_base.chars().count() + stale_suffix.chars().count() <= middle_avail
        {
            format!("{middle_base}{stale_suffix}")
        } else {
            middle_base
        };
        let used = prefix_label.chars().count() + middle.chars().count();
        let pad = arrow_pos.saturating_sub(used);
        // Arrow always uses the row's canonical category color so the
        // four rows look like one consistent "click to expand" affordance.
        // Stale signaling lives on the inline `N stale` suffix and the
        // Tier 3 alert; recoloring the arrow on stale > 0 would break the
        // visual rhythm with the other three rows for redundant info.
        let arrow_color = *color;
        lines.push(Line::from(vec![
            Span::styled(
                prefix_label,
                Style::default().fg(*color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(middle, Style::default().fg(theme::LABEL)),
            Span::raw(" ".repeat(pad)),
            Span::styled("▶", Style::default().fg(arrow_color)),
        ]));
        state.layout.tools_panel_category_areas.push((
            *section_idx,
            ratatui::layout::Rect::new(inner_x, inner_y + row_offset as u16, inner_width, 1),
        ));
    }

    let sep_width = inner_width.saturating_sub(2) as usize;
    let make_sep = || {
        Line::from(vec![Span::styled(
            format!(" {}", "─".repeat(sep_width)),
            Style::default().fg(theme::SEPARATOR),
        )])
    };

    // Tier 2
    if show_tier2 && !top_tools.is_empty() {
        lines.push(make_sep());
        if compress_tier2 {
            lines.push(Line::from(vec![Span::styled(
                eco_top_row(&top_tools, inner_width as usize),
                Style::default().fg(theme::LABEL),
            )]));
        } else {
            lines.push(Line::from(vec![Span::styled(
                " Top tools",
                Style::default().fg(theme::LABEL),
            )]));
            let name_w = (inner_width as usize).saturating_sub(15);
            for (name, count) in &top_tools {
                let pct = crate::text::format_pct(*count as u64, grand_total as u64);
                let display: String = (*name).chars().take(name_w).collect();
                let pad = name_w.saturating_sub(display.chars().count());
                lines.push(Line::from(vec![
                    Span::raw("   "),
                    Span::styled(
                        format!("{display}{}", " ".repeat(pad)),
                        Style::default().fg(theme::TEXT_BRIGHT),
                    ),
                    Span::styled(
                        format!(" {:>5}", crate::format_number(*count as u64)),
                        Style::default().fg(theme::VALUE),
                    ),
                    Span::styled(format!(" {pct:>3}"), Style::default().fg(theme::META)),
                ]));
            }
        }
    }

    // Tier 3
    if show_tier3 {
        lines.push(make_sep());
        if alerts.is_empty() {
            lines.push(Line::from(vec![Span::styled(
                " ✓ all systems nominal",
                Style::default().fg(theme::SUCCESS),
            )]));
        } else {
            for (msg, color) in &alerts {
                lines.push(Line::from(vec![Span::styled(
                    format!(" {msg}"),
                    Style::default().fg(*color),
                )]));
            }
        }
    }

    let (border_style, title_style) = panel_styles(selected);
    let marker = if selected { '◈' } else { '◇' };
    // Header shows only call count to avoid the dual-meaning trap of "uniq":
    // each Tier 1 row already prints its own per-category uniq with the
    // correct semantics (groups for Tools, uniq for Skills/Commands/Subagents
    // — each including configured-but-unused). A panel-level total mixed the
    // two granularities and contradicted the row sum.
    let title = format!(
        " {marker} Ecosystem  {} calls ",
        crate::format_number(grand_total as u64)
    );

    let paragraph = ratatui::widgets::Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(border_style)
            .title(super::fit_title(
                Span::styled(title, title_style),
                area.width,
            )),
    );

    frame.render_widget(paragraph, area);
}

fn draw_languages(frame: &mut Frame, area: Rect, state: &AppState, selected: bool, scroll: usize) {
    let entries = language_rows(state);
    let total_usage: usize = entries.iter().map(|(_, c, _)| *c).sum();
    let (visible_height, _, scroll) = calc_scroll(area.height, entries.len(), scroll, 2);

    // Same Min(8) name column as Models; trailing fixed columns are
    // rank 4, count 5, pct 4, plus 3 inter-column gaps, 2 borders, padding.
    let name_w = (area.width as usize)
        .saturating_sub(4 + 6 + 4 + 3 + 2 + 2)
        .max(1);
    let rows: Vec<Row> = entries
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible_height)
        .map(|(i, (name, count, is_unknown))| {
            let rank = format!("{}.", i + 1);
            let pct_str = crate::text::format_pct(*count as u64, total_usage as u64);
            // Unknown extensions render dimmer so they're visually
            // distinguishable from the named language categories.
            let name_style = if *is_unknown {
                Style::default().fg(theme::LABEL)
            } else {
                Style::default()
            };
            Row::new(vec![
                Cell::from(rank).style(Style::default().fg(theme::LABEL)),
                Cell::from(super::truncate_with_ellipsis(name, name_w)).style(name_style),
                // K/M formatting: a raw 6-digit count would be cut by the
                // fixed cell width and read as a smaller number.
                figure_cell(
                    crate::format_number(*count as u64),
                    Style::default().fg(theme::PRIMARY),
                ),
                figure_cell(pct_str, Style::default().fg(theme::META)),
            ])
        })
        .collect();

    let (border_style, title_style) = panel_styles(selected);

    let pos = if entries.is_empty() { 0 } else { scroll + 1 };
    let sort_label = state.dashboard_languages_sort.label();
    let total = entries.len();
    let title = if selected {
        format!(" ◈ Languages {pos}/{total} · {sort_label} (s) ")
    } else {
        format!(" ◇ Languages {pos}/{total} · {sort_label}")
    };

    let table = Table::new(
        rows,
        [
            Constraint::Length(4),
            // The name gives way first: a figure cut short reads as a smaller one.
            Constraint::Min(1),
            Constraint::Length(5),
            Constraint::Length(4),
        ],
    )
    .block(figure_panel_block(
        Span::styled(title, title_style),
        border_style,
        area.width,
    ));

    frame.render_widget(table, area);
}

fn draw_recent_costs(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    selected: bool,
    scroll: usize,
) {
    let (visible_height, _, scroll) = calc_scroll(area.height, state.daily_costs.len(), scroll, 2);

    // Drop the cost decimals when the panel is too narrow to fit
    // `$NNN.NN` — otherwise ratatui silently clips the trailing decimals
    // and leaves the user reading a wrong value. `${:.0}` keeps the
    // magnitude intact.
    let cost_precision = if area.width >= 70 { 2 } else { 0 };

    let rows: Vec<Row> = state
        .daily_costs
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible_height)
        .map(|(i, (date, cost))| {
            let cost_display = cost.max(0.0);
            let unpriced = super::any_unpriced(&state.daily_groups, |g, _| g.date == *date);
            let cost_str = super::format_cost_marked(cost_display, unpriced, cost_precision);
            let tokens: u64 = state
                .daily_groups
                .iter()
                .find(|g| &g.date == date)
                .map_or(0, crate::aggregator::DailyGroup::work_tokens);
            Row::new(vec![
                Cell::from(format!("{}.", i + 1)).style(Style::default().fg(theme::LABEL)),
                Cell::from(Line::from(Vec::from(super::dated_spans(
                    *date,
                    "%m-%d",
                    Style::default(),
                )))),
                figure_cell(
                    crate::format_number(tokens),
                    Style::default().fg(theme::TOKENS),
                ),
                figure_cell(cost_str, cost_style_marked(*cost, unpriced)),
            ])
        })
        .collect();

    let (border_style, title_style) = panel_styles(selected);

    // Empty filter result → show `0/0`, not `1/1`. See Projects panel rationale.
    let total = state.daily_costs.len();
    let pos = if total == 0 { 0 } else { scroll + 1 };
    let title = if selected {
        format!(" ◈ Costs {pos}/{total}")
    } else {
        format!(" ◇ Costs {pos}/{total}")
    };

    let table = Table::new(
        rows,
        [
            Constraint::Length(4),
            Constraint::Min(11),
            Constraint::Length(6),
            Constraint::Length(8),
        ],
    )
    .block(figure_panel_block(
        Span::styled(title, title_style),
        border_style,
        area.width,
    ));

    frame.render_widget(table, area);
}

/// Ecosystem section names on a tab bar too narrow for the full ones.
const NARROW_TAB_LABELS: [&str; 4] = ["Tools", "Skills", "Cmds", "Agents"];
/// Bar width of a two-line Ecosystem row.
const ECO_NARROW_BAR: usize = 6;
/// Where the second line of a two-line Ecosystem row starts.
const ECO_TAIL_INDENT: &str = "        ";

/// The Projects detail's column header above its rows.
const PROJECTS_HEADER_ROWS: usize = 1;
/// The Projects detail's figure columns, left to right.
const PROJECT_LABELS: [&str; 5] = ["work", "total", "ses", "cost", "days"];
/// A project's `YYYY-MM-DD..YYYY-MM-DD` active span.
const SPAN_W: usize = 22;
/// Name width a narrow Projects row keeps beside its bar.
const PROJECT_NAME_MIN_W: usize = 14;

/// Rank, `YYYY-MM-DD (Ddd)` and the space before a day row's bar.
const DAY_LEAD_W: usize = 7 + "YYYY-MM-DD (Ddd)".len() + 1;

/// Right-aligned column widths shared by a detail table's header and rows, so
/// a heading always sits over its figures.
const COST_COL: usize = 10;
const TOKEN_COL: usize = 8;
const SES_COL: usize = 6;
const DAYS_COL: usize = 6;

/// Appends a Top-list entry whole, or ends the line with `…` when it would
/// run past `width`: half an entry would show a name without its figure.
fn push_entry_if_fits(
    line: &mut Vec<Span<'static>>,
    entry: [Span<'static>; 4],
    width: usize,
) -> bool {
    if super::spans_width(line) + super::spans_width(&entry) <= width {
        line.extend(entry);
        return true;
    }
    line.push(Span::styled(" …", Style::default().fg(theme::LABEL)));
    false
}

/// Daily Costs header — MTD + forecast + MoM + top model contributors.
/// `today` is injected (not pulled from `Local::now()`) so the math is
/// testable; the production call site passes `Local::now().date_naive()`.
pub(crate) fn costs_header_lines(
    state: &AppState,
    today: chrono::NaiveDate,
    width: usize,
) -> Vec<Line<'static>> {
    use chrono::{Datelike, NaiveDate};

    // Month-to-date, forecast and last month need the view to hold them:
    // a filter that cuts them short would read as a quiet month.
    if !state.view_covers_month_to_date(today) {
        return Vec::new();
    }

    let month_start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
    let prev_month_end = month_start - chrono::Duration::days(1);
    let prev_month_start =
        NaiveDate::from_ymd_opt(prev_month_end.year(), prev_month_end.month(), 1)
            .unwrap_or(prev_month_end);

    let days_in_month = crate::aggregator::days_in_month(today);
    let day_of_month = today.day();

    let mut mtd_cost = 0.0f64;
    let mut prev_month_cost = 0.0f64;
    for (date, cost) in &state.daily_costs {
        if date.year() == today.year() && date.month() == today.month() {
            mtd_cost += cost;
        } else if date.year() == prev_month_start.year() && date.month() == prev_month_start.month()
        {
            prev_month_cost += cost;
        }
    }

    // Run-rate forecast: average over elapsed days × total days in month.
    let run_rate = if day_of_month > 0 {
        mtd_cost / day_of_month as f64
    } else {
        0.0
    };
    let forecast = run_rate * days_in_month as f64;
    let days_remaining = days_in_month.saturating_sub(day_of_month);

    // Surface the previous month's actual total verbatim so the reader can
    // compare it against `forecast` directly. A pre-computed percentage of
    // (forecast / prev - 1) reads like an actual month-over-month delta but
    // is forecast-projected, which misleads readers about completed activity.
    let delta_text = if prev_month_cost > 0.0 && state.view_covers(prev_month_start, today) {
        format!("→ prev {}", super::format_cost(prev_month_cost, 0))
    } else {
        String::from("→ prev —")
    };

    let gap = super::any_unpriced(&state.daily_groups, |g, _| {
        g.date.year() == today.year() && g.date.month() == today.month()
    });
    let mut summary = vec![
        Span::styled("  this mo: ", Style::default().fg(theme::LABEL)),
        Span::styled(
            super::format_cost_marked(mtd_cost, gap, 0),
            cost_total_style(gap),
        ),
    ];
    // On the month's last day the forecast is the running figure itself, so
    // it is left off — the same rule the Insights Monthly panel follows.
    if days_remaining > 0 {
        summary.extend([
            Span::styled(" · forecast: ", Style::default().fg(theme::LABEL)),
            Span::styled(
                super::format_cost_marked(forecast, gap, 0),
                cost_total_style(gap),
            ),
            Span::styled(
                format!(
                    " ({days_remaining}d left @ {}/day)",
                    super::format_cost(run_rate, 0)
                ),
                Style::default().fg(theme::META),
            ),
        ]);
    }
    summary.push(Span::styled(
        format!("  {delta_text}"),
        Style::default().fg(theme::META),
    ));

    // Top model composition for the current month.
    let calculator = crate::aggregator::CostCalculator::global();
    let mut model_cost_mtd: std::collections::HashMap<String, f64> =
        std::collections::HashMap::new();
    let mut model_unpriced_mtd: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    for group in &state.daily_groups {
        if group.date.year() != today.year() || group.date.month() != today.month() {
            continue;
        }
        // Subagents included, as in `this mo` above: shares of a total must
        // be taken over the same sessions the total sums.
        for session in &group.sessions {
            for (model, tokens) in &session.day_tokens_by_model {
                let c = calculator.calculate_cost(tokens, Some(model));
                let normalized = crate::aggregator::normalize_model_name(model);
                if c.is_none() {
                    model_unpriced_mtd.insert(normalized.clone());
                }
                *model_cost_mtd.entry(normalized).or_insert(0.0) += c.unwrap_or(0.0);
            }
        }
    }
    let mut model_costs: Vec<(String, f64)> = model_cost_mtd.into_iter().collect();
    model_costs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut model_line: Vec<Span> = vec![Span::styled(
        "  Top models  ",
        Style::default().fg(theme::LABEL),
    )];
    // An unpriced model adds no cost yet was used: only an empty list is idle.
    if !model_costs.is_empty() {
        for (i, (name, cost)) in model_costs.iter().take(3).enumerate() {
            let pct_str = crate::text::format_pct_f64(*cost, mtd_cost);
            let unpriced = model_unpriced_mtd.contains(name);
            let entry = [
                Span::styled(
                    if i > 0 { " · " } else { "" },
                    Style::default().fg(theme::LABEL),
                ),
                Span::styled(name.clone(), Style::default().fg(super::model_color(name))),
                Span::styled(
                    format!(" {}", super::format_cost_marked(*cost, unpriced, 0)),
                    cost_total_style(unpriced),
                ),
                Span::styled(format!(" {pct_str}"), Style::default().fg(theme::META)),
            ];
            if !push_entry_if_fits(&mut model_line, entry, width) {
                break;
            }
        }
    } else {
        model_line.push(Span::styled(
            "no spend this month yet",
            Style::default().fg(theme::PLACEHOLDER),
        ));
    }

    // Top project composition (symmetric to Top models). Lets users see "where
    // the money went" by codebase as well as by model. Projects without an
    // entry in `state.project_labels` fall back to the bare project_name.
    let mut project_cost_mtd: std::collections::HashMap<String, f64> =
        std::collections::HashMap::new();
    let mut project_unpriced_mtd: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    for group in &state.daily_groups {
        if group.date.year() != today.year() || group.date.month() != today.month() {
            continue;
        }
        for session in &group.sessions {
            let cost: f64 = session.cost(calculator);
            *project_cost_mtd
                .entry(session.project_name.clone())
                .or_insert(0.0) += cost;
            if session.has_unpriced_model(calculator) {
                project_unpriced_mtd.insert(session.project_name.clone());
            }
        }
    }
    let mut project_costs: Vec<(String, f64)> = project_cost_mtd.into_iter().collect();
    project_costs.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut project_line: Vec<Span> = vec![Span::styled(
        "  Top projects ",
        Style::default().fg(theme::LABEL),
    )];
    if !project_costs.is_empty() {
        for (i, (name, cost)) in project_costs.iter().take(3).enumerate() {
            let pct_str = crate::text::format_pct_f64(*cost, mtd_cost);
            let unpriced = project_unpriced_mtd.contains(name);
            let entry = [
                Span::styled(
                    if i > 0 { " · " } else { "" },
                    Style::default().fg(theme::LABEL),
                ),
                Span::styled(
                    state.project_label(name),
                    Style::default().fg(theme::PROJECT),
                ),
                Span::styled(
                    format!(" {}", super::format_cost_marked(*cost, unpriced, 0)),
                    cost_total_style(unpriced),
                ),
                Span::styled(format!(" {pct_str}"), Style::default().fg(theme::META)),
            ];
            if !push_entry_if_fits(&mut project_line, entry, width) {
                break;
            }
        }
    } else {
        project_line.push(Span::styled(
            "no spend this month yet",
            Style::default().fg(theme::PLACEHOLDER),
        ));
    }

    // No day-by-day trend here: the rows below already bar every day's cost.
    vec![
        Line::from(summary),
        Line::from(model_line),
        Line::from(project_line),
    ]
}

/// Daily/Weekly Activity header — streak / this-week / WoW / dow dist.
/// Anchors on the week of the view's last day; `today` is injected for test
/// purity (callers pass `Local::now().date_naive()`).
pub(crate) fn activity_header_lines(
    state: &AppState,
    today: chrono::NaiveDate,
) -> Vec<Line<'static>> {
    use chrono::{Datelike, NaiveDate};

    use crate::aggregator::buckets::week_start;

    let last_day = state.view_end(today);
    let this_week_start = week_start(last_day);
    let prev_week_start = this_week_start - chrono::Duration::days(7);
    let week_name = if last_day == today {
        "This week".to_string()
    } else {
        format!("Week of {}", this_week_start.format("%m-%d"))
    };

    // Streak: walk backwards from the view's last day, counting days that had
    // work tokens. A period bounds the view, not the streak that runs into it.
    let groups = if state.period_filter.date_range() == (None, None) {
        &state.daily_groups
    } else {
        &state.original_daily_groups
    };
    let in_project = |name: &String| state.project_filter.as_ref().is_none_or(|p| p == name);
    let active_dates: std::collections::HashSet<NaiveDate> = groups
        .iter()
        .filter(|g| {
            let mut sessions = g.sessions.iter();
            sessions.any(|s| s.work_tokens() > 0 && in_project(&s.project_name))
        })
        .map(|g| g.date)
        .collect();
    let mut streak = 0u64;
    let mut check = last_day;
    // Today is still open: until its first use, the streak stands at yesterday.
    if last_day == today && !active_dates.contains(&today) {
        check -= chrono::Duration::days(1);
    }
    while active_dates.contains(&check) {
        streak += 1;
        check -= chrono::Duration::days(1);
    }

    let mut this_tokens = 0u64;
    let mut this_sess = 0usize;
    let mut this_days = 0usize;
    let mut prev_tokens = 0u64;
    let mut dow_tokens = [0u64; 7];
    let mut this_project_tokens: HashMap<String, u64> = HashMap::new();
    let mut this_tool_count: HashMap<String, usize> = HashMap::new();
    for group in &state.daily_groups {
        let tokens: u64 = group.work_tokens();
        let sess = group.sessions.iter().filter(|s| !s.is_subagent).count();
        let ws = week_start(group.date);
        if ws == this_week_start {
            this_tokens += tokens;
            this_sess += sess;
            if tokens > 0 {
                this_days += 1;
            }
            for s in &group.sessions {
                *this_project_tokens
                    .entry(s.project_name.clone())
                    .or_insert(0) += s.work_tokens();
                for (tool, count) in &s.day_tool_usage {
                    *this_tool_count.entry(tool.clone()).or_insert(0) += count;
                }
            }
        } else if ws == prev_week_start {
            prev_tokens += tokens;
        }
        let dow = group.date.weekday().num_days_from_monday() as usize;
        if dow < 7 {
            dow_tokens[dow] += tokens;
        }
    }

    // Surface the previous week's actual total verbatim so the reader can
    // compare it against `this_tokens` directly. A pre-computed `↓N% WoW`
    // reads like an actual week-over-week delta but compares a partial
    // current week against a full prior week, which biases the number low.
    let (delta_text, delta_color) = if prev_tokens > 0 {
        (
            format!("→ prev {} tok", crate::format_number(prev_tokens)),
            theme::META,
        )
    } else {
        ("→ prev —".to_string(), theme::META)
    };

    let summary = vec![
        Span::styled("  Streak ", Style::default().fg(theme::LABEL)),
        Span::styled(
            format!("{streak}d"),
            Style::default()
                .fg(theme::PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" · {week_name} "),
            Style::default().fg(theme::LABEL),
        ),
        Span::styled(
            crate::format_number(this_tokens),
            Style::default().fg(theme::PRIMARY),
        ),
        Span::styled(
            format!(" tok · {this_sess} sess · {this_days}/7d  "),
            Style::default().fg(theme::LABEL),
        ),
        Span::styled(delta_text, Style::default().fg(delta_color)),
    ];

    let dow_max = dow_tokens.iter().copied().max().unwrap_or(1).max(1);
    let dow_names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let mut dow_line: Vec<Span> = vec![Span::styled(
        if state.period_filter.date_range() == (None, None) {
            "  Day-of-week (all-time)  "
        } else {
            "  Day-of-week (this view)  "
        },
        Style::default().fg(theme::LABEL),
    )];
    for (i, name) in dow_names.iter().enumerate() {
        let bar = if dow_tokens[i] == 0 {
            SPARK_CHARS[0]
        } else {
            let ratio = dow_tokens[i] as f64 / dow_max as f64;
            let idx = ((ratio * (SPARK_CHARS.len() - 1) as f64).round() as usize)
                .clamp(1, SPARK_CHARS.len() - 1);
            SPARK_CHARS[idx]
        };
        dow_line.push(Span::styled(
            format!("{name} "),
            Style::default().fg(theme::TIME),
        ));
        dow_line.push(Span::styled(
            format!("{bar}  "),
            Style::default().fg(theme::PRIMARY),
        ));
    }

    // Top contributors this week: highest project by tokens and highest
    // tool by call count. Skips the row entirely when the current week has
    // no activity so empty weeks don't claim header real estate.
    // Alphabetical tie-break: HashMap iteration order is randomized, so a
    // bare max_by_key shuffles equal-count names between reloads.
    let top_project = this_project_tokens
        .iter()
        .max_by_key(|(name, v)| (**v, std::cmp::Reverse(name.as_str())))
        .map(|(name, tokens)| (name.clone(), *tokens));
    let top_tool = this_tool_count
        .iter()
        .filter(|(name, _)| !name.is_empty())
        .max_by_key(|(name, v)| (**v, std::cmp::Reverse(name.as_str())))
        .map(|(name, count)| (name.clone(), *count));
    let mut top_line: Vec<Span> = vec![Span::styled(
        format!("  {week_name}  "),
        Style::default().fg(theme::LABEL),
    )];
    if let Some((name, tokens)) = top_project {
        let label = state.project_label(&name);
        top_line.push(Span::styled(label, Style::default().fg(theme::WARM)));
        top_line.push(Span::styled(
            format!(" {} tok", crate::format_number(tokens)),
            Style::default().fg(theme::PRIMARY),
        ));
    } else {
        top_line.push(Span::styled(
            "no activity yet",
            Style::default().fg(theme::PLACEHOLDER),
        ));
    }
    if let Some((name, count)) = top_tool {
        top_line.push(Span::styled(" · ", Style::default().fg(theme::LABEL)));
        let short = crate::aggregator::format_tool_short(&name);
        top_line.push(Span::styled(short, Style::default().fg(theme::SUCCESS)));
        top_line.push(Span::styled(
            format!(" {count}×"),
            Style::default().fg(theme::PRIMARY),
        ));
    }

    // No trend line: the rows below already bar every day or week.
    vec![
        Line::from(summary),
        Line::from(dow_line),
        Line::from(top_line),
    ]
}

/// A month-summary divider row for the popup body. Same layout for the Daily
/// Costs and Daily Activity detail popups: `── YY-MM  Nd  $cost  tokens  avg
/// $X/day ──...`, the trailing fill sized to the width; a label too wide for
/// one line breaks between its items instead of dropping a figure.
fn month_divider_row(
    year: i32,
    month: u32,
    days: usize,
    cost: f64,
    (work, total): (u64, u64),
    content_width: usize,
) -> Vec<Line<'static>> {
    let avg_per_day = if days > 0 { cost / days as f64 } else { 0.0 };
    // Route $ through format_cost (sig-figs) so the divider matches every
    // other compact cost surface (lint #39's intent). `/active day` names the
    // divisor: Insights divides the same-looking `$/day` by calendar days, so
    // an unqualified label here would read as the other figure.
    let items = [
        format!("{:02}-{:02}", year % 100, month),
        format!("{days}d"),
        format_cost(cost, 0),
        format!(
            "{} work · {} total",
            crate::format_number(work),
            crate::format_number(total)
        ),
        format!("avg {}/active day", format_cost(avg_per_day, 0)),
    ];
    let width = |l: &str| unicode_width::UnicodeWidthStr::width(l);
    let rule = |text: &'static str| Span::styled(text, Style::default().fg(theme::SEPARATOR));
    let label = |text: String| Span::styled(text, Style::default().fg(theme::TIME));
    let one_line = items.join("  ");
    let label_w = width(&one_line);
    if 2 + 3 + label_w + 2 <= content_width {
        let trail = "─".repeat(content_width.saturating_sub(2 + 3 + 1 + label_w + 1));
        return vec![Line::from(vec![
            Span::raw("  "),
            rule("── "),
            label(one_line),
            Span::styled(format!(" {trail}"), Style::default().fg(theme::SEPARATOR)),
        ])];
    }
    // Too wide for one line: whole items per line, so no figure is split.
    let room = content_width.saturating_sub(5);
    let mut rows: Vec<String> = Vec::new();
    for item in items {
        match rows.last_mut() {
            Some(row) if width(row) + 2 + width(&item) <= room => {
                row.push_str("  ");
                row.push_str(&item);
            }
            _ => rows.push(item),
        }
    }
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| {
            let lead = if i == 0 {
                rule("── ")
            } else {
                Span::raw("   ")
            };
            Line::from(vec![Span::raw("  "), lead, label(row)])
        })
        .collect()
}

/// How a detail table row lays out its right-aligned figure columns: beside
/// the lead and bar while the row fits with the bar no shorter than
/// `MIN_FIGURE_BAR`, else on lines of their own under a lead line, each gap
/// one space narrower before a column moves down a line.
struct FigureColumns {
    widths: Vec<usize>,
    /// Column ranges per figure line; empty while a row fits on one line.
    wraps: Vec<std::ops::Range<usize>>,
    bar: usize,
}

impl FigureColumns {
    fn new(lead: usize, bar: usize, widths: &[usize], room: usize) -> Self {
        let sum: usize = widths.iter().sum();
        let beside = room.saturating_sub(lead + sum);
        if beside >= bar.min(MIN_FIGURE_BAR) {
            return Self {
                widths: widths.to_vec(),
                wraps: Vec::new(),
                bar: bar.min(beside),
            };
        }
        let widths: Vec<usize> = if sum > room {
            widths.iter().map(|w| w.saturating_sub(1)).collect()
        } else {
            widths.to_vec()
        };
        let mut wraps = Vec::new();
        let (mut start, mut used) = (0, 0);
        for (i, w) in widths.iter().enumerate() {
            if i > start && used + w > room {
                wraps.push(start..i);
                (start, used) = (i, 0);
            }
            used += w;
        }
        wraps.push(start..widths.len());
        Self {
            widths,
            wraps,
            bar: bar.min(room.saturating_sub(lead)),
        }
    }

    /// The cells, each right-aligned in its column: appended to `lead` while a
    /// row fits, else `lead` alone, then one right-aligned line per wrap.
    fn lines(
        &self,
        mut lead: Vec<Span<'static>>,
        cells: Vec<(String, Style)>,
        room: usize,
    ) -> Vec<Line<'static>> {
        let cell = |i: usize, (text, style): &(String, Style)| {
            Span::styled(format!("{text:>w$}", w = self.widths[i]), *style)
        };
        if self.wraps.is_empty() {
            lead.extend(cells.iter().enumerate().map(|(i, c)| cell(i, c)));
            return vec![Line::from(lead)];
        }
        let mut out = vec![Line::from(lead)];
        for range in &self.wraps {
            let used: usize = self.widths[range.clone()].iter().sum();
            let mut spans = vec![Span::raw(" ".repeat(room.saturating_sub(used)))];
            spans.extend(range.clone().map(|i| cell(i, &cells[i])));
            out.push(Line::from(spans));
        }
        out
    }

    /// The column header: over the figures beside `lead` blank columns, or
    /// one line per wrap.
    fn heading(&self, lead: usize, labels: &[&str], room: usize) -> Vec<Line<'static>> {
        let style = Style::default().fg(theme::LABEL);
        let cells = labels.iter().map(|l| (l.to_string(), style)).collect();
        let mut lines = self.lines(vec![Span::raw(" ".repeat(lead))], cells, room);
        if !self.wraps.is_empty() {
            lines.remove(0);
        }
        lines
    }
}

/// The shortest bar a detail row keeps beside its figures.
const MIN_FIGURE_BAR: usize = 4;

/// The rows a scrolled detail body shows from `start`, which is pulled back so
/// the last page stays full, when rows span one line or more.
struct Page {
    start: usize,
    /// Whole rows that fit the body.
    shown: usize,
    more: bool,
}

fn page(rows: &[Vec<Line>], start: usize, body: usize) -> Page {
    let mut fill = 0usize;
    let mut last_start = rows.len();
    while last_start > 0 && fill + rows[last_start - 1].len() <= body {
        last_start -= 1;
        fill += rows[last_start].len();
    }
    let start = start.min(last_start);
    let mut fill = 0usize;
    let shown = rows[start..]
        .iter()
        .take_while(|r| {
            fill += r.len();
            fill <= body
        })
        .count();
    Page {
        start,
        shown,
        more: start + shown < rows.len(),
    }
}

/// What every detail-panel builder is drawn with; each takes the fields it
/// needs, so the dispatch passes one value instead of six.
#[derive(Clone, Copy)]
struct PanelCtx {
    today: NaiveDate,
    content_width: usize,
    visible_height: usize,
    scroll: usize,
    popup_area: Rect,
}

/// Width-aware ellipsis truncation shared by the detail-popup panel
/// builders below. Pure; counts display columns, not bytes.
fn detail_panel_costs(state: &mut AppState, ctx: PanelCtx) -> (String, Vec<Line<'static>>, Page) {
    let PanelCtx {
        today,
        content_width,
        visible_height,
        scroll,
        ..
    } = ctx;
    use chrono::Datelike;
    let title = " Daily Costs ".to_string();
    let mut lines = super::wrap_hanging(
        costs_header_lines(state, today, content_width),
        content_width,
    );
    let lead = DAY_LEAD_W;
    let cols = FigureColumns::new(lead, 12, &[COST_COL, TOKEN_COL, TOKEN_COL], content_width);
    let bar_width = cols.bar;
    lines.extend(cols.heading(lead + bar_width, &["cost", "work", "total"], content_width));
    let max_cost = state
        .daily_costs
        .iter()
        .map(|(_, c)| *c)
        .fold(0.0f64, f64::max);

    // Per-month aggregates so each divider can carry the month's
    // active-day count, total cost, total tokens and average cost
    // per active day. Tokens come from `daily_groups`; costs come
    // from `daily_costs` so the divider stays in sync with the
    // panel rows themselves.
    let mut monthly_cost: std::collections::HashMap<(i32, u32), (f64, usize)> =
        std::collections::HashMap::new();
    for (date, cost) in &state.daily_costs {
        let entry = monthly_cost
            .entry((date.year(), date.month()))
            .or_insert((0.0, 0));
        entry.0 += cost;
        entry.1 += 1;
    }
    // (work, total) per month and per day: the cost follows the total.
    let mut monthly_tok: std::collections::HashMap<(i32, u32), (u64, u64)> =
        std::collections::HashMap::new();
    let mut day_tok: std::collections::HashMap<NaiveDate, (u64, u64)> =
        std::collections::HashMap::new();
    for group in &state.daily_groups {
        let (work, total) = (group.work_tokens(), group.billable_tokens());
        for slot in [
            monthly_tok
                .entry((group.date.year(), group.date.month()))
                .or_default(),
            day_tok.entry(group.date).or_default(),
        ] {
            slot.0 += work;
            slot.1 += total;
        }
    }
    let cw = content_width;
    // Build the whole body (day rows + month dividers) and slice by LINE, not by
    // day — divider rows then count toward scroll/footer so the oldest day stays
    // reachable. `active_days_body_line_count` is the matching total.
    let cost_by_date: std::collections::HashMap<NaiveDate, f64> =
        state.daily_costs.iter().copied().collect();
    let dates = detail_dates(state, today);
    let mut body: Vec<Vec<Line>> = Vec::new();
    let mut prev_month: Option<(i32, u32)> = None;
    for (i, date) in dates.iter().enumerate() {
        // Filled idle days (absent from the active set) recede to FAINT so they
        // read as "no activity" backdrop, not as real zero-cost sessions.
        let is_empty = !cost_by_date.contains_key(date);
        let cost = cost_by_date.get(date).copied().unwrap_or(0.0);
        let key = (date.year(), date.month());
        if opens_month(prev_month, key) {
            let (c, d) = monthly_cost.get(&key).copied().unwrap_or((0.0, 0));
            let t = monthly_tok.get(&key).copied().unwrap_or_default();
            body.push(month_divider_row(key.0, key.1, d, c, t, cw));
        }
        prev_month = Some(key);

        let cost_display = cost.max(0.0);
        let ratio = if max_cost > 0.0 { cost / max_cost } else { 0.0 };
        let filled = (ratio * bar_width as f64).round() as usize;
        let bar = crate::text::hbar(filled, bar_width);
        let intensity = theme::bar_intensity(ratio);
        let bar_color = if is_empty {
            theme::FAINT
        } else {
            theme::primary_with_intensity(intensity)
        };

        let (work, total) = day_tok.get(date).copied().unwrap_or_default();

        let rank_color = if is_empty { theme::FAINT } else { theme::LABEL };
        let date_color = if is_empty { theme::FAINT } else { theme::TIME };
        let unpriced =
            !is_empty && super::any_unpriced(&state.daily_groups, |g, _| g.date == *date);
        let cost_span_style = if is_empty {
            Style::default().fg(theme::FAINT)
        } else {
            cost_style_marked(cost, unpriced)
        };

        let mut spans = vec![Span::styled(
            format!("  {:>3}. ", i + 1),
            Style::default().fg(rank_color),
        )];
        spans.extend(super::dated_spans(
            *date,
            "%Y-%m-%d",
            Style::default().fg(date_color),
        ));
        spans.extend([
            Span::raw(" "),
            Span::styled(bar, Style::default().fg(bar_color)),
        ]);
        let token_style = Style::default().fg(if is_empty {
            theme::FAINT
        } else {
            theme::TOKENS
        });
        let cells = vec![
            (
                super::format_cost_marked(cost_display, unpriced, 2),
                cost_span_style,
            ),
            (crate::format_number(work), token_style),
            (crate::format_number(total), token_style),
        ];
        body.push(cols.lines(spans, cells, cw));
    }
    let page = page(&body, scroll, visible_height.saturating_sub(lines.len()));
    state.dashboard_scroll[DashPanel::Costs] = page.start;
    lines.extend(body.into_iter().skip(page.start).flatten());
    (title, lines, page)
}

fn detail_panel_projects(state: &mut AppState, ctx: PanelCtx) -> (String, Vec<Line<'static>>) {
    let PanelCtx {
        content_width,
        visible_height,
        scroll,
        popup_area,
        ..
    } = ctx;
    let mut projects: Vec<_> = state.stats.project_stats.iter().collect();
    state.sort_projects(&mut projects);
    // `scroll` is the cursor (j/k moves it; Enter opens this row).
    // The actual viewport offset lives in `dashboard_viewport[DashPanel::Projects]`
    // and only adjusts when the cursor leaves the visible window.
    let cursor = scroll;
    let selected_path = projects.get(cursor).map_or("", |(name, _)| name.as_str());
    let sort_label = state.dashboard_projects_sort.label();
    // Named like the other detail popups; the cursor row's full path follows
    // because the rows show only the short project name.
    let title = format!(" Projects · {selected_path}  · {sort_label} (s) ");
    let mut lines: Vec<Line> = Vec::new();
    // Largest row, not the first: under the recent sort the first row can be
    // small, which would overfill every bar below it.
    let max_tokens = projects
        .iter()
        .map(|(_, s)| s.work_tokens)
        .max()
        .unwrap_or(1)
        .max(1);
    // The figures share a line with the bar and the date span while the
    // whole row fits; otherwise the bar joins the name and the span drops
    // below the figures.
    let cols = FigureColumns::new(
        7 + 2 + SPAN_W,
        12,
        &[TOKEN_COL, TOKEN_COL, SES_COL, COST_COL, DAYS_COL],
        content_width,
    );
    let wrapped = !cols.wraps.is_empty();
    let bar_width = if wrapped {
        12.min(content_width.saturating_sub(7 + PROJECT_NAME_MIN_W + 1))
    } else {
        cols.bar
    };
    let name_width = if wrapped {
        content_width.saturating_sub(7 + 1 + bar_width)
    } else {
        content_width.saturating_sub(8)
    };
    let spark_width = content_width.saturating_sub(10);

    let today = chrono::Local::now().date_naive();
    let global_first = state.daily_groups.last().map_or(today, |g| g.date);
    let global_last = state.daily_groups.first().map_or(today, |g| g.date);

    let mut project_daily_tokens: HashMap<String, Vec<(NaiveDate, u64)>> = HashMap::new();
    for group in state.daily_groups.iter().rev() {
        for session in &group.sessions {
            let work = session.work_tokens();
            let daily = project_daily_tokens
                .entry(session.project_name.clone())
                .or_default();
            if let Some(entry) = daily.last_mut().filter(|e| e.0 == group.date) {
                entry.1 += work;
            } else {
                daily.push((group.date, work));
            }
        }
    }
    let all_resampled: HashMap<String, Vec<u64>> = project_daily_tokens
        .iter()
        .map(|(name, daily)| {
            (
                name.clone(),
                resample_sparkline(daily, spark_width, global_first, global_last),
            )
        })
        .collect();
    let global_spark_max: u64 = all_resampled
        .values()
        .flat_map(|v| v.iter())
        .copied()
        .max()
        .unwrap_or(1);

    let calculator = CostCalculator::global();
    let mut project_cost: HashMap<String, f64> = HashMap::new();
    let mut project_last_date: HashMap<String, NaiveDate> = HashMap::new();
    let mut project_first_date: HashMap<String, NaiveDate> = HashMap::new();
    let mut project_active_days: HashMap<String, usize> = HashMap::new();
    for group in &state.daily_groups {
        for session in &group.sessions {
            for (model, tokens) in &session.day_tokens_by_model {
                let cost = calculator
                    .calculate_cost(tokens, Some(model))
                    .unwrap_or(0.0);
                *project_cost
                    .entry(session.project_name.clone())
                    .or_default() += cost;
            }
            let last = project_last_date
                .entry(session.project_name.clone())
                .or_insert(group.date);
            if group.date > *last {
                *last = group.date;
            }
            let first = project_first_date
                .entry(session.project_name.clone())
                .or_insert(group.date);
            if group.date < *first {
                *first = group.date;
            }
        }
    }
    for (name, daily) in &project_daily_tokens {
        project_active_days.insert(name.clone(), daily.len());
    }

    let heading = if wrapped {
        cols.heading(0, &PROJECT_LABELS, content_width)
    } else {
        let mut heading = cols.heading(7 + bar_width, &PROJECT_LABELS, content_width);
        if let Some(line) = heading.first_mut() {
            line.spans
                .push(Span::styled("  span", Style::default().fg(theme::LABEL)));
        }
        heading
    };
    let row_h = if wrapped { 3 + cols.wraps.len() } else { 3 };
    let items_visible = visible_height.saturating_sub(heading.len()) / row_h;
    // Edge-triggered viewport: scroll only when cursor leaves view.
    let prev_viewport = state.dashboard_viewport[DashPanel::Projects];
    let viewport = if cursor < prev_viewport {
        cursor
    } else if cursor >= prev_viewport + items_visible {
        cursor + 1 - items_visible
    } else {
        prev_viewport
    };
    state.dashboard_viewport[DashPanel::Projects] = viewport;

    // Body lines start at popup_area.y + 1 (top border). The title
    // line lives on the border itself, not inside content.
    let body_y0 = popup_area.y + 1;
    let inner_x = popup_area.x + 1;
    let row_width = popup_area.width.saturating_sub(2);
    lines.extend(heading);
    for (i, (name, stats)) in projects
        .iter()
        .enumerate()
        .skip(viewport)
        .take(items_visible)
    {
        let ratio = stats.work_tokens as f64 / max_tokens as f64;
        let filled = (ratio * bar_width as f64).round() as usize;
        let bar = crate::text::hbar(filled, bar_width);
        let intensity = theme::bar_intensity(ratio);
        let bar_color = theme::ramp_color(theme::RAMP_PURPLE, intensity);
        let display_name = super::truncate_with_ellipsis(&state.project_label(name), name_width);
        let cost = project_cost.get(name.as_str()).copied().unwrap_or(0.0);
        let unpriced = super::any_unpriced(&state.daily_groups, |_, s| &s.project_name == *name);
        let active_days = project_active_days.get(name.as_str()).copied().unwrap_or(0);
        let date_range = match (
            project_first_date.get(name.as_str()),
            project_last_date.get(name.as_str()),
        ) {
            (Some(f), Some(l)) if f == l => f.format("%Y-%m-%d").to_string(),
            (Some(f), Some(l)) => {
                format!("{}..{}", f.format("%Y-%m-%d"), l.format("%Y-%m-%d"))
            }
            _ => String::new(),
        };

        let is_selected = i == cursor;
        let marker = if is_selected { "▶ " } else { "  " };
        let name_style = if is_selected {
            Style::default()
                .fg(theme::TEXT_BRIGHT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::PROJECT)
        };
        let row_start = lines.len();
        let mut name_line = vec![
            Span::styled(marker, Style::default().fg(theme::PRIMARY)),
            Span::styled(format!("{:>3}. ", i + 1), Style::default().fg(theme::LABEL)),
        ];
        let cells = vec![
            (
                crate::format_number(stats.work_tokens),
                Style::default().fg(theme::TOKENS),
            ),
            (
                crate::format_number(stats.tokens),
                Style::default().fg(theme::TOKENS),
            ),
            (stats.sessions.to_string(), Style::default().fg(theme::META)),
            (
                super::format_cost_marked(cost, unpriced, 0),
                cost_total_style(unpriced),
            ),
            (format!("{active_days}d"), Style::default().fg(theme::META)),
        ];
        let span = Span::styled(format!("  {date_range}"), Style::default().fg(theme::TIME));
        let bar = Span::styled(bar, Style::default().fg(bar_color));
        if wrapped {
            name_line.extend([
                Span::styled(format!("{display_name:<name_width$} "), name_style),
                bar,
            ]);
            lines.push(Line::from(name_line));
            lines.extend(
                cols.lines(Vec::new(), cells, content_width)
                    .into_iter()
                    .skip(1),
            );
            lines.push(Line::from(vec![Span::raw("     "), span]));
        } else {
            name_line.push(Span::styled(display_name, name_style));
            lines.push(Line::from(name_line));
            let mut figures = cols.lines(vec![Span::raw("       "), bar], cells, content_width);
            if let Some(line) = figures.first_mut() {
                line.spans.push(span);
            }
            lines.extend(figures);
        }
        if let Some(values) = all_resampled.get(name.as_str())
            && values.iter().any(|&v| v > 0)
        {
            lines.push(Line::from(render_sparkline(
                values,
                global_spark_max,
                bar_color,
            )));
        }
        let row_end = lines.len();
        let row_height = (row_end - row_start) as u16;
        state.layout.project_detail_row_areas.push((
            i,
            Rect::new(inner_x, body_y0 + row_start as u16, row_width, row_height),
        ));
        // Full-row bg highlight on every line in the selected row,
        // mirroring the Live tab pattern: patch each span's bg, then
        // pad the line out to row_width so the bg reaches the right
        // border. `Paragraph` styles trailing area with the widget
        // style, not the line style, so explicit padding is needed.
        if is_selected {
            let bg = theme::SELECTED_BG;
            let sel_style = Style::default().bg(bg);
            for line in lines[row_start..row_end].iter_mut() {
                let width = super::spans_width(&line.spans);
                for span in &mut line.spans {
                    span.style = span.style.bg(bg);
                }
                let pad = (row_width as usize).saturating_sub(width);
                if pad > 0 {
                    line.spans.push(Span::styled(" ".repeat(pad), sel_style));
                }
                *line = std::mem::take(line).style(sel_style);
            }
        }
    }
    (title, lines)
}

/// Rows the model-by-month grid takes above the table, padded to this height
/// so the table starts on the same line however many models the grid shows.
const MODELS_HEADER_ROWS: usize = MODEL_GRID_MODELS + 2;

const MODEL_GRID_MODELS: usize = 10;

/// When each model carried the work: one row per model (every month's leader,
/// then the heaviest; latest used first), one column per month since the view's
/// first, each cell shaded by the model's share of that month's work tokens,
/// subagents included. A long history packs the columns and labels every
/// other month; only what still does not fit drops off the old end.
fn model_month_lines(
    state: &AppState,
    today: NaiveDate,
    content_width: usize,
) -> Vec<Line<'static>> {
    use chrono::Datelike;
    const NAME_W: usize = 12;
    // A margin each side, and a gap between the names and the first month.
    const MARGIN: usize = 2;
    const LEAD: usize = MARGIN + NAME_W + 2;
    let span = |from: NaiveDate| {
        ((today.year() - from.year()) * 12 + today.month() as i32 - from.month() as i32 + 1).max(1)
            as usize
    };
    let history = state
        .daily_groups
        .iter()
        .map(|g| g.date)
        .min()
        .map_or(1, span);
    // Columns widen to fill the room the history leaves, so a short history
    // is not crammed left; below a label's width, every other month is labelled.
    let room = content_width.saturating_sub(LEAD + MARGIN);
    let col_w = (room / history.max(1)).clamp(3, 8);
    let label_every = if col_w >= 6 { 1 } else { 2 };
    let months = history.min(room / col_w).max(3);
    let first_month = today
        .with_day(1)
        .and_then(|d| d.checked_sub_months(chrono::Months::new(months as u32 - 1)))
        .unwrap_or(today);
    let slot = |date: NaiveDate| {
        let back = (today.year() - date.year()) * 12 + today.month() as i32 - date.month() as i32;
        (0..months as i32)
            .contains(&back)
            .then(|| months - 1 - back as usize)
    };
    let mut per_model: HashMap<String, Vec<u64>> = HashMap::new();
    let mut month_total = vec![0u64; months];
    for group in &state.daily_groups {
        let Some(i) = slot(group.date) else { continue };
        for session in &group.sessions {
            for (model, ts) in &session.day_tokens_by_model {
                let work = ts.work_tokens();
                let name = crate::aggregator::normalize_model_name(model);
                per_model.entry(name).or_insert_with(|| vec![0; months])[i] += work;
                month_total[i] += work;
            }
        }
    }
    let mut rows: Vec<(String, Vec<u64>)> = per_model.into_iter().collect();
    rows.sort_by(|a, b| {
        b.1.iter()
            .sum::<u64>()
            .cmp(&a.1.iter().sum::<u64>())
            .then_with(|| a.0.cmp(&b.0))
    });
    // Each month's leader keeps a row, so an old generation still shows in
    // its own months; the heaviest of the rest fill what is left.
    let leaders: std::collections::HashSet<String> = (0..months)
        .filter_map(|i| {
            rows.iter()
                .filter(|(_, cells)| cells[i] > 0)
                .max_by(|a, b| a.1[i].cmp(&b.1[i]).then_with(|| b.0.cmp(&a.0)))
                .map(|(name, _)| name.clone())
        })
        .collect();
    let (mut rows, rest): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|(name, _)| leaders.contains(name));
    rows.truncate(MODEL_GRID_MODELS);
    let room_left = MODEL_GRID_MODELS.saturating_sub(rows.len());
    rows.extend(rest.into_iter().take(room_left));
    // Latest use first, then the later starter, so generations read as a
    // diagonal band from the top right.
    let last_used = |cells: &[u64]| cells.iter().rposition(|t| *t > 0);
    let first_used = |cells: &[u64]| cells.iter().position(|t| *t > 0);
    rows.sort_by(|a, b| {
        last_used(&b.1)
            .cmp(&last_used(&a.1))
            .then_with(|| first_used(&b.1).cmp(&first_used(&a.1)))
            .then_with(|| a.0.cmp(&b.0))
    });

    // Labels counted back from the current month, so it is always labelled.
    let mut axis = " ".repeat(months * col_w + 5);
    for k in (0..months).filter(|k| (months - 1 - k) % label_every == 0) {
        let month = first_month
            .checked_add_months(chrono::Months::new(k as u32))
            .unwrap_or(first_month);
        let label = short_month(&month.format("%Y-%m").to_string());
        axis.replace_range(k * col_w..k * col_w + label.len(), &label);
    }
    let mut lines = vec![Line::from(vec![
        Span::raw(" ".repeat(LEAD)),
        Span::styled(
            axis.trim_end().to_string(),
            Style::default().fg(theme::TIME),
        ),
    ])];
    for (model, cells) in &rows {
        let mut spans = vec![Span::styled(
            format!(
                "{}{:<NAME_W$}  ",
                " ".repeat(MARGIN),
                super::truncate_with_ellipsis(model, NAME_W)
            ),
            Style::default().fg(super::model_color(model)),
        )];
        for (tokens, total) in cells.iter().zip(&month_total) {
            let share = if *total > 0 {
                *tokens as f64 / *total as f64
            } else {
                0.0
            };
            let cell = match share {
                s if s <= 0.0 => "  ",
                s if s < 0.1 => "░░",
                s if s < 0.35 => "▒▒",
                s if s < 0.65 => "▓▓",
                _ => "██",
            };
            // Centred under the five-wide label that starts its column.
            let text = format!(" {cell}{}", " ".repeat(col_w.saturating_sub(3)));
            spans.push(Span::styled(
                text,
                Style::default().fg(super::model_color(model)),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines.resize(MODELS_HEADER_ROWS, Line::from(""));
    lines
}

fn detail_panel_models(state: &mut AppState, ctx: PanelCtx) -> (String, Vec<Line<'static>>, Page) {
    let PanelCtx {
        content_width,
        visible_height,
        ..
    } = ctx;
    let sort_label = state.dashboard_models_sort.label();
    let title = format!(" Model Tokens  · {sort_label} (s) ");
    let mut lines: Vec<Line> = Vec::new();

    let mut model_last_used: HashMap<String, NaiveDate> = HashMap::new();
    let mut model_first_used: HashMap<String, NaiveDate> = HashMap::new();
    let mut model_daily_tokens: HashMap<String, Vec<(NaiveDate, u64)>> = HashMap::new();
    for group in state.daily_groups.iter().rev() {
        for session in &group.sessions {
            for (model_name, ts) in &session.day_tokens_by_model {
                let normalized = crate::aggregator::normalize_model_name(model_name);
                let last = model_last_used
                    .entry(normalized.clone())
                    .or_insert(group.date);
                if group.date > *last {
                    *last = group.date;
                }
                let first = model_first_used
                    .entry(normalized.clone())
                    .or_insert(group.date);
                if group.date < *first {
                    *first = group.date;
                }
                let daily = model_daily_tokens.entry(normalized).or_default();
                let work = ts.work_tokens();
                if let Some(entry) = daily.last_mut().filter(|e| e.0 == group.date) {
                    entry.1 += work;
                } else {
                    daily.push((group.date, work));
                }
            }
        }
    }
    let today = chrono::Local::now().date_naive();
    let models = crate::view_model::dashboard::model_rows(state);

    let total_tokens: u64 = models.iter().map(|(_, t, _)| *t).sum();
    let total_cost: f64 = models.iter().map(|(_, _, (_, c))| *c).sum();
    let sessions = model_session_counts(state);
    type Entry = (String, u64, (crate::aggregator::TokenStats, f64));
    fn model_row<'a>(
        (model, work, (ts, cost)): &'a Entry,
        state: &AppState,
        sessions: &HashMap<String, usize>,
        last_used: &HashMap<String, NaiveDate>,
    ) -> ModelRow<'a> {
        ModelRow {
            name: model,
            work: *work,
            tokens: ts,
            cost: *cost,
            unknown: state.models_without_pricing.contains(model),
            sessions: sessions.get(model).copied().unwrap_or(0),
            last_used: last_used.get(model).copied(),
        }
    }
    let cols = model_columns(content_width);
    let cursor = state.dashboard_scroll[DashPanel::Models].min(models.len().saturating_sub(1));

    // The cursor row's figures, with the columns the table has no room for.
    let mut detail = Vec::new();
    if let Some(entry) = models.get(cursor) {
        let (model, _, (ts, _)) = entry;
        // Room for the `daily` label and the date range after the bars.
        let spark_width = content_width.saturating_sub(8 + 24 + 4);
        let first = state.daily_groups.last().map_or(today, |g| g.date);
        let last = state.daily_groups.first().map_or(today, |g| g.date);
        let spark = model_daily_tokens
            .get(model)
            .map(|daily| resample_sparkline(daily, spark_width, first, last))
            .unwrap_or_default();
        let range = match (model_first_used.get(model), model_last_used.get(model)) {
            (Some(f), Some(l)) => format!("  {}..{}", f.format("%Y-%m-%d"), l.format("%Y-%m-%d")),
            _ => String::new(),
        };
        let unknown = state.models_without_pricing.contains(model);
        detail = model_detail_lines(state, model, ts, unknown, &spark, range, content_width);
        let row = model_row(entry, state, &sessions, &model_last_used);
        let hidden: Vec<Span> = ModelCol::ALL
            .iter()
            .filter(|c| !cols.contains(c))
            .flat_map(|c| {
                [
                    Span::styled(
                        format!("  {} ", c.header()),
                        Style::default().fg(theme::LABEL),
                    ),
                    Span::styled(
                        model_cell(&row, *c, total_tokens, total_cost),
                        Style::default().fg(theme::VALUE),
                    ),
                ]
            })
            .collect();
        if !hidden.is_empty() {
            detail.insert(2, Line::from(hidden));
        }
        detail = detail
            .into_iter()
            .flat_map(|l| super::wrap_line(l, content_width, 2))
            .collect();
    }
    let layout = models_layout(visible_height, detail.len());
    if layout.grid {
        lines.extend(model_month_lines(state, today, content_width));
    }

    // The table scrolls under the grid; the view moves only when the cursor
    // leaves it, and the cursor row's figures sit right below the table.
    let rows = layout.rows;
    let offset = crate::view_model::follow_row(state.models_detail_offset, cursor, 1, rows, false);
    state.models_detail_offset = offset;

    lines.push(model_table_header(&cols));
    let first_row_line = lines.len();
    for (i, entry) in models.iter().enumerate().skip(offset).take(rows) {
        lines.push(model_table_line(
            &model_row(entry, state, &sessions, &model_last_used),
            &cols,
            total_tokens,
            total_cost,
            i == cursor,
        ));
    }
    let shown = lines.len() - first_row_line;
    let row_lines: Vec<(usize, usize)> = (0..shown).map(|i| (first_row_line + i, 1)).collect();
    super::record_cursor_rows(state, ctx.popup_area, &row_lines, 0);
    for area in &mut state.layout.cursor_row_areas {
        area.0 += offset;
    }
    lines.resize(first_row_line + rows.min(models.len()), Line::from(""));

    if layout.detail > 0 {
        if layout.detail < detail.len() {
            detail.remove(0);
        }
        detail.truncate(layout.detail);
        lines.extend(detail);
    }
    let page = Page {
        start: offset,
        shown,
        more: offset + rows < models.len(),
    };
    (title, lines, page)
}

/// Table rows the Models detail keeps before giving up the grid above it.
const MODEL_MIN_ROWS: usize = 5;

/// What the Models detail shows at a height: the table first, the cursor
/// row's figures next, the month grid only when both have room.
struct ModelsLayout {
    grid: bool,
    /// Detail lines kept: all, then without the spacer, then without the
    /// last; fewer than three drops the detail whole.
    detail: usize,
    rows: usize,
}

fn models_layout(visible_height: usize, detail_lines: usize) -> ModelsLayout {
    let header = 1;
    let grid = visible_height >= MODELS_HEADER_ROWS + header + MODEL_MIN_ROWS + detail_lines;
    let room = visible_height
        .saturating_sub(if grid { MODELS_HEADER_ROWS } else { 0 } + header + MODEL_MIN_ROWS);
    let detail = room.min(detail_lines);
    let detail = if detail >= 3 { detail } else { 0 };
    let rows = visible_height
        .saturating_sub(if grid { MODELS_HEADER_ROWS } else { 0 } + header + detail)
        .max(1);
    ModelsLayout { grid, detail, rows }
}

/// One model's figures for a row of the Models detail table.
struct ModelRow<'a> {
    name: &'a str,
    work: u64,
    tokens: &'a crate::aggregator::TokenStats,
    cost: f64,
    unknown: bool,
    sessions: usize,
    last_used: Option<NaiveDate>,
}

/// A column of the Models table: its header and width, right-aligned.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ModelCol {
    Tokens,
    TokenShare,
    Total,
    Cost,
    CostShare,
    CacheHit,
    Sessions,
    CostPerSession,
    LastUsed,
}

impl ModelCol {
    const ALL: [Self; 9] = [
        Self::Tokens,
        Self::TokenShare,
        Self::Total,
        Self::Cost,
        Self::CostShare,
        Self::CacheHit,
        Self::Sessions,
        Self::CostPerSession,
        Self::LastUsed,
    ];

    fn header(self) -> &'static str {
        match self {
            Self::Tokens => "work",
            Self::TokenShare => "work%",
            // Cache included: what a model's cost follows, beside it.
            Self::Total => "total",
            Self::Cost => "cost",
            Self::CostShare => "cost%",
            Self::CacheHit => "cache hit",
            Self::Sessions => "sessions",
            Self::CostPerSession => "$/ses",
            Self::LastUsed => "last used",
        }
    }

    fn width(self) -> usize {
        match self {
            Self::Tokens | Self::CostShare | Self::Total => 7,
            Self::TokenShare => 6,
            Self::Cost | Self::Sessions | Self::CostPerSession => 9,
            Self::CacheHit => 10,
            Self::LastUsed => 12,
        }
    }
}

/// Model-name column width in the Models table, after the cursor marker.
const MODEL_NAME_W: usize = 14;

/// The columns that fit `width`: the rightmost drop first.
fn model_columns(width: usize) -> Vec<ModelCol> {
    let mut cols = ModelCol::ALL.to_vec();
    while cols.len() > 2 && 3 + MODEL_NAME_W + cols.iter().map(|c| c.width()).sum::<usize>() > width
    {
        cols.pop();
    }
    cols
}

fn model_table_header(cols: &[ModelCol]) -> Line<'static> {
    let mut text = format!("   {:<MODEL_NAME_W$}", "Model");
    for c in cols {
        text.push_str(&format!("{:>w$}", c.header(), w = c.width()));
    }
    Line::from(Span::styled(text, Style::default().fg(theme::LABEL)))
}

/// One model's figure in column `c`.
fn model_cell(row: &ModelRow, c: ModelCol, total_tokens: u64, total_cost: f64) -> String {
    let ts = row.tokens;
    let hit = ts.cache_hit_pct();
    // A share with nothing under it reads as a dash, not as zero.
    let empty = match c {
        ModelCol::CacheHit => hit.is_none(),
        ModelCol::Sessions | ModelCol::CostPerSession => row.sessions == 0,
        _ => false,
    };
    match c {
        _ if empty => "—".to_string(),
        ModelCol::Tokens => crate::format_number(row.work),
        ModelCol::TokenShare => crate::text::format_pct(row.work, total_tokens),
        ModelCol::Total => crate::format_number(ts.all_tokens()),
        ModelCol::Cost => super::format_cost_marked(row.cost, row.unknown, 0),
        ModelCol::CostShare => crate::text::format_pct_f64(row.cost, total_cost),
        ModelCol::CacheHit => format!("{:.1}%", hit.unwrap_or(0.0)),
        ModelCol::Sessions => row.sessions.to_string(),
        ModelCol::CostPerSession => {
            super::format_cost_marked(row.cost / row.sessions as f64, row.unknown, 2)
        }
        ModelCol::LastUsed => row
            .last_used
            .map_or_else(String::new, |d| d.format("%Y-%m-%d").to_string()),
    }
}

fn model_table_line(
    row: &ModelRow,
    cols: &[ModelCol],
    total_tokens: u64,
    total_cost: f64,
    selected: bool,
) -> Line<'static> {
    let cell = |c: ModelCol| model_cell(row, c, total_tokens, total_cost);
    let bg = if selected {
        Style::default().bg(theme::SELECTED_BG)
    } else {
        Style::default()
    };
    let name = super::truncate_with_ellipsis(row.name, MODEL_NAME_W - 1);
    let mut spans = vec![
        Span::styled(if selected { " ▶ " } else { "   " }, bg.fg(theme::PRIMARY)),
        Span::styled(
            format!("{name:<MODEL_NAME_W$}"),
            bg.fg(super::model_color(row.name)),
        ),
    ];
    for c in cols {
        let color = match c {
            ModelCol::Tokens | ModelCol::Total => theme::TOKENS,
            ModelCol::Cost | ModelCol::CostPerSession if row.unknown => theme::WARNING,
            ModelCol::Cost | ModelCol::CostPerSession => theme::VALUE,
            ModelCol::LastUsed => theme::TIME,
            _ => theme::META,
        };
        spans.push(Span::styled(
            format!("{:>w$}", cell(*c), w = c.width()),
            bg.fg(color),
        ));
    }
    Line::from(spans)
}

/// The cursor model's figures: token kinds and base rates, its cost by the
/// rate each request got, and its daily work.
fn model_detail_lines(
    state: &AppState,
    model: &str,
    ts: &crate::aggregator::TokenStats,
    unknown: bool,
    spark: &[u64],
    range: String,
    width: usize,
) -> Vec<Line<'static>> {
    let calculator = CostCalculator::global();
    // Indented like the month dividers, so the rule keeps a margin each side.
    let head = format!("  ─ {model} ");
    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(head.clone(), Style::default().fg(theme::PRIMARY)),
            Span::styled(
                "─".repeat(width.saturating_sub(head.chars().count())),
                Style::default().fg(theme::BORDER),
            ),
        ]),
    ];
    let kind = |label: &str, n: u64| {
        [
            Span::styled(format!("  {label} "), Style::default().fg(theme::LABEL)),
            Span::styled(crate::format_number(n), Style::default().fg(theme::VALUE)),
        ]
    };
    let mut spans: Vec<Span> = Vec::new();
    spans.extend(kind("in", ts.input_tokens));
    spans.extend(kind("out", ts.output_tokens));
    spans.extend(kind("cache read", ts.cache_read_tokens));
    spans.extend(kind("cache write", ts.cache_creation_tokens));
    let base = calculator.get_pricing_by_display_name(model);
    if unknown {
        // A model with a rate is unpriced only by a speed without one.
        let why = if ts.non_standard_speed && base.is_some() {
            "unrated speed"
        } else {
            "no pricing"
        };
        spans.push(Span::styled(
            format!("    ⚠ {why}"),
            Style::default()
                .fg(theme::WARNING)
                .add_modifier(Modifier::BOLD),
        ));
    } else if let Some(p) = base {
        spans.push(Span::styled(
            format!(
                "    base ${} / ${}  read ${}",
                p.input_cost_per_mtok, p.output_cost_per_mtok, p.cache_read_cost_per_mtok
            ),
            Style::default().fg(theme::META),
        ));
    }
    lines.push(Line::from(spans));

    // Each rate the model billed at, its share summed slice by slice.
    let mut by_rate: Vec<(&'static str, f64, bool)> = Vec::new();
    for session in state.daily_groups.iter().flat_map(|g| &g.sessions) {
        for (key, t) in &session.day_tokens_by_model {
            if crate::aggregator::normalize_model_name(key) != model {
                continue;
            }
            let label = crate::aggregator::pricing_label(key);
            let cost = calculator.calculate_cost(t, Some(key));
            match by_rate.iter_mut().find(|r| r.0 == label) {
                Some(r) => {
                    r.1 += cost.unwrap_or(0.0);
                    r.2 |= cost.is_none();
                }
                None => by_rate.push((label, cost.unwrap_or(0.0), cost.is_none())),
            }
        }
    }
    by_rate.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut billed = vec![Span::styled(
        "  billed as ",
        Style::default().fg(theme::LABEL),
    )];
    for (i, (label, cost, unknown)) in by_rate.iter().enumerate() {
        if i > 0 {
            billed.push(Span::styled("  ·  ", Style::default().fg(theme::SEPARATOR)));
        }
        billed.push(Span::styled(
            format!("{label} "),
            Style::default().fg(theme::VALUE),
        ));
        billed.push(Span::styled(
            super::format_cost_marked(*cost, *unknown, 2),
            super::cost_total_style(*unknown),
        ));
    }
    lines.push(Line::from(billed));

    let max = spark.iter().copied().max().unwrap_or(1);
    let mut daily = vec![Span::styled("  daily ", Style::default().fg(theme::LABEL))];
    // The bars alone: the helper's lead-in indent is for a row of its own.
    daily.extend(
        render_sparkline(spark, max, theme::PRIMARY)
            .into_iter()
            .skip(1),
    );
    daily.push(Span::styled(range, Style::default().fg(theme::TIME)));
    lines.push(Line::from(daily));
    lines
}

/// User sessions that used each model, a subagent's use counted for the
/// session that launched it, each session once however many days it ran.
fn model_session_counts(state: &AppState) -> HashMap<String, usize> {
    let mut seen: HashMap<String, std::collections::HashSet<&std::path::Path>> = HashMap::new();
    for session in state.daily_groups.iter().flat_map(|g| &g.sessions) {
        let owner = if session.is_subagent {
            session.parent_path.as_deref()
        } else {
            Some(session.file_path.as_path())
        };
        let Some(owner) = owner else { continue };
        for (key, t) in &session.day_tokens_by_model {
            if t.all_tokens() > 0 {
                seen.entry(crate::aggregator::normalize_model_name(key))
                    .or_default()
                    .insert(owner);
            }
        }
    }
    seen.into_iter().map(|(m, s)| (m, s.len())).collect()
}

/// An Ecosystem row: `head` and `tail` on one line, or the tail on a second
/// line under the name.
fn eco_row(
    head: Vec<Span<'static>>,
    tail: Vec<Span<'static>>,
    two_line: bool,
) -> Vec<Line<'static>> {
    if two_line {
        let mut second = vec![Span::raw(ECO_TAIL_INDENT)];
        second.extend(tail);
        vec![Line::from(head), Line::from(second)]
    } else {
        vec![Line::from([head, tail].concat())]
    }
}

fn detail_panel_ecosystem(state: &mut AppState, ctx: PanelCtx) -> (String, Vec<Line<'static>>) {
    let PanelCtx {
        content_width,
        visible_height,
        scroll,
        popup_area,
        ..
    } = ctx;
    use crate::aggregator::{ToolCategory, classify_tool, format_tool_short};

    let title = format!(
        " Ecosystem · {} (s) ",
        state.dashboard_ecosystem_sort.magnitude_label("calls")
    );
    let mut lines: Vec<Line> = Vec::new();
    let mut sections = crate::view_model::dashboard::tool_sections(&state.stats.tool_usage);
    // `s` ranks by recency (`tool_last_used`, most recent first), then count.
    let by_recency = state.dashboard_ecosystem_sort == crate::state::RankSort::Recency;
    if by_recency {
        let last_used = &state.tool_last_used;
        for v in sections.sections_mut() {
            v.sort_by(|a, b| {
                last_used
                    .get(a.0)
                    .cmp(&last_used.get(b.0))
                    .reverse()
                    .then_with(|| b.1.cmp(a.1))
                    .then_with(|| a.0.cmp(b.0))
            });
        }
    }
    let crate::view_model::dashboard::ToolSections {
        builtin,
        skill,
        agent,
        mcp,
        command,
    } = sections;

    let builtin_total: usize = builtin.iter().map(|(_, c)| **c).sum();
    let skill_total: usize = skill.iter().map(|(_, c)| **c).sum();
    let agent_total: usize = agent.iter().map(|(_, c)| **c).sum();
    let mcp_total: usize = mcp.iter().map(|(_, c)| **c).sum();
    let command_total: usize = command.iter().map(|(_, c)| **c).sum();
    let tools_total = builtin_total + mcp_total;
    let grand_total = tools_total + skill_total + agent_total + command_total;
    // grand_total retained for the Total line; no cross-category % derived from it.

    lines.push(Line::from(vec![Span::styled(
        format!(
            "  Total: {} calls",
            crate::format_number(grand_total as u64)
        ),
        Style::default().fg(theme::TOKENS),
    )]));

    let two_line = eco_row_lines(content_width) == 2;
    let bar_width = if two_line { ECO_NARROW_BAR } else { 12 };
    // Trailing columns: bar + count + pct, then (on one line) ses and
    // ` · Nd ago` (~12).
    let name_width = if two_line {
        content_width.saturating_sub(7 + 1 + bar_width + 9)
    } else {
        content_width.saturating_sub(52)
    };

    struct Section<'a> {
        items: Vec<(&'a String, &'a usize)>,
        total: usize,
        color: Color,
        /// (R_base, G_base, B_base, R_amp, G_amp, B_amp): each channel = base + amp * intensity.
        bar_rgb_table: [f64; 6],
        format_name: fn(&str) -> String,
    }

    // Color base+amp tables per category (identical curve, only hues differ).
    const BUILTIN_RGB: [f64; 6] = [150.0, 180.0, 100.0, 68.0, 38.0, 55.0];
    const SKILL_RGB: [f64; 6] = [200.0, 160.0, 80.0, 40.0, 50.0, 40.0];
    const AGENT_RGB: [f64; 6] = [130.0, 170.0, 200.0, 55.0, 50.0, 40.0];
    const MCP_RGB: [f64; 6] = [100.0, 150.0, 180.0, 55.0, 68.0, 38.0];
    const COMMAND_RGB: [f64; 6] = [180.0, 130.0, 200.0, 55.0, 60.0, 50.0];

    fn rgb_from_table(table: &[f64; 6], ratio: f64) -> (u8, u8, u8) {
        let intensity = theme::bar_intensity(ratio);
        (
            (table[0] + table[3] * intensity) as u8,
            (table[1] + table[4] * intensity) as u8,
            (table[2] + table[5] * intensity) as u8,
        )
    }
    fn identity_name(s: &str) -> String {
        s.to_string()
    }
    fn short_name(s: &str) -> String {
        format_tool_short(s)
    }

    // Order: Tools → Skills → Commands → Subagents (user-invoked first,
    // dispatcher-tier last). MCP renders inside Tools, not as a Section.
    let sections = [
        Section {
            items: builtin,
            total: builtin_total,
            color: theme::CAT_TOOLS,
            bar_rgb_table: BUILTIN_RGB,
            format_name: identity_name,
        },
        Section {
            items: skill,
            total: skill_total,
            color: theme::CAT_SKILLS,
            bar_rgb_table: SKILL_RGB,
            format_name: short_name,
        },
        Section {
            items: command,
            total: command_total,
            color: theme::CAT_COMMANDS,
            bar_rgb_table: COMMAND_RGB,
            format_name: short_name,
        },
        Section {
            items: agent,
            total: agent_total,
            color: theme::CAT_SUBAGENTS,
            bar_rgb_table: AGENT_RGB,
            format_name: short_name,
        },
    ];
    // The Tools tab is "active for nav" if either built-in OR mcp has rows.
    let tools_tab_has_rows = !sections[0].items.is_empty() || !mcp.is_empty();

    let short_labels = ["Tools", "Skills", "Commands", "Subagents"];
    let short_totals = [tools_total, skill_total, command_total, agent_total];
    // Per-tab "has rows" — Tools tab (idx 0) is non-empty if either
    // built-in OR mcp has rows; other tabs follow `sections[i].items`.
    let tab_has_rows = |i: usize| -> bool {
        if i == 0 {
            tools_tab_has_rows
        } else {
            !sections[i].items.is_empty()
        }
    };
    let active = state.tools_detail_section.min(sections.len() - 1);
    let active = if !tab_has_rows(active) {
        (0..sections.len()).find(|&i| tab_has_rows(i)).unwrap_or(0)
    } else {
        active
    };

    // Build tab spans in main-tabs style:
    //   active: reversed color block (TEXT_DARK on PRIMARY, BOLD)
    //   inactive: `N:` prefix in FAINT + label in section color (LABEL for empty)
    //   click areas recorded per-tab (absolute coords within popup)
    let mut tab_spans: Vec<Span> = vec![Span::raw("  ")];
    // The tab bar renders as the next line, so its absolute y is the top
    // border (popup_area.y + 1) plus the number of lines already pushed.
    // Deriving it from `lines.len()` instead of a hard-coded offset keeps the
    // click Rect on the drawn row even if the header above gains/loses a
    // line — mirrors `server_row_y` below.
    let tab_bar_y = popup_area.y + 1 + lines.len() as u16;
    let mut cursor_x = popup_area.x + 1 + 2; // inner content x (+leading "  ")

    // Count only: a percentage would compare Built-in and Skills calls,
    // whose semantics differ (dispatcher vs primitive). A bar too wide for
    // the popup drops the counts, which the section summary repeats, and
    // takes the short names.
    let tab_label = |i: usize, compact: bool| {
        if compact {
            NARROW_TAB_LABELS[i].to_string()
        } else {
            format!(
                "{} {}",
                short_labels[i],
                crate::format_number(short_totals[i] as u64),
            )
        }
    };
    let bar_w = |compact: bool| -> usize {
        (0..sections.len())
            .map(|i| unicode_width::UnicodeWidthStr::width(tab_label(i, compact).as_str()) + 2)
            .sum::<usize>()
            + 2 * (sections.len() - 1)
    };
    let compact_tabs = bar_w(false) > content_width;
    for (i, sec) in sections.iter().enumerate() {
        let is_active = i == active;
        let empty = !tab_has_rows(i);
        let label_core = tab_label(i, compact_tabs);

        let tab_width: u16;
        if is_active {
            // ` label ` reversed block
            let text = format!(" {label_core} ");
            tab_width = unicode_width::UnicodeWidthStr::width(text.as_str()) as u16;
            tab_spans.push(Span::styled(
                text,
                Style::default()
                    .fg(theme::TEXT_DARK)
                    .bg(theme::PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ));
        } else if empty {
            // Subdued label, no shortcut prefix
            let text = label_core.clone();
            tab_width = unicode_width::UnicodeWidthStr::width(text.as_str()) as u16;
            tab_spans.push(Span::styled(text, Style::default().fg(theme::LABEL)));
        } else {
            // `N:` prefix (FAINT) + label (section color)
            let prefix = format!("{}:", i + 1);
            let prefix_w = unicode_width::UnicodeWidthStr::width(prefix.as_str()) as u16;
            let label_w = unicode_width::UnicodeWidthStr::width(label_core.as_str()) as u16;
            tab_width = prefix_w + label_w;
            tab_spans.push(Span::styled(prefix, Style::default().fg(theme::FAINT)));
            tab_spans.push(Span::styled(label_core, Style::default().fg(sec.color)));
        }

        // Record click area for non-empty sections (empty is not clickable)
        if !empty {
            state
                .layout
                .tools_detail_tab_areas
                .push((i, Rect::new(cursor_x, tab_bar_y, tab_width, 1)));
        }
        cursor_x += tab_width;

        // Gap between tabs (2 spaces)
        if i + 1 < sections.len() {
            tab_spans.push(Span::raw("  "));
            cursor_x += 2;
        }
    }
    lines.push(Line::from(tab_spans));
    // Separator line under tabs
    let sep_width = (popup_area.width as usize).saturating_sub(4);
    lines.push(Line::from(vec![Span::styled(
        format!("  {}", "─".repeat(sep_width)),
        Style::default().fg(theme::SEPARATOR),
    )]));

    // Active section body only.
    // Tab indices: 0=Tools (Built-in + MCP) → 1=Skills → 2=Commands → 3=Subagents.
    // The Tools tab renders two subsections back-to-back: Built-in
    // (flat list) followed by MCP servers (server-grouped, expandable).
    if !tab_has_rows(active) {
        lines.push(Line::from(vec![Span::styled(
            "  (no data in this section)",
            Style::default().fg(theme::PLACEHOLDER),
        )]));
    } else if active == 0 {
        // Tools tab: unified list of tool groups. "Built-in" is a
        // synthetic group containing all built-in tools and is rendered
        // with the same expandable layout as MCP servers (▸/▾ toggle).
        struct GroupAgg<'a> {
            calls: usize,
            last_used: Option<chrono::DateTime<chrono::Utc>>,
            /// `true` when the row is either Built-in (always installed)
            /// or an MCP server still present in `~/.claude.json`.
            /// `false` means logs reference an MCP server that has been
            /// removed from the current config.
            configured: bool,
            tools: Vec<(&'a String, usize)>, // (full_key, call_count)
            /// `true` for the synthetic Built-in row — the renderer
            /// suppresses the "stale" marker and inactive dim styling
            /// for this row, and tool-name expansion uses raw built-in
            /// names rather than `format_tool_short` (which would no-op
            /// but the intent is clearer when stated explicitly).
            is_builtin: bool,
        }
        impl<'a> Default for GroupAgg<'a> {
            fn default() -> Self {
                Self {
                    calls: 0,
                    last_used: None,
                    configured: true,
                    tools: Vec::new(),
                    is_builtin: false,
                }
            }
        }
        let mut servers: std::collections::HashMap<String, GroupAgg> =
            std::collections::HashMap::new();
        // Aggregate MCP tools per server.
        for (key, count) in &mcp {
            if let ToolCategory::Mcp { server } = classify_tool(key) {
                let entry = servers.entry(server).or_default();
                entry.calls += **count;
                entry.tools.push((*key, **count));
            }
        }
        for entry in servers.values_mut() {
            entry.configured = false;
        }
        for status in &state.mcp_status {
            if let Some(entry) = servers.get_mut(&status.name) {
                entry.last_used = status.last_used;
                entry.configured = status.configured;
            } else if status.configured {
                // Configured server with no log entries (stale-never)
                // is surfaced as a 0-call row so the visible list
                // matches the legend's "N stale" — counting only
                // servers present in `tool_usage` would hide
                // "configured but unused" servers from the same view.
                servers.insert(
                    status.name.clone(),
                    GroupAgg {
                        calls: 0,
                        last_used: status.last_used,
                        configured: true,
                        tools: Vec::new(),
                        is_builtin: false,
                    },
                );
            }
        }
        let mut rows: Vec<(String, GroupAgg)> = servers.into_iter().collect();

        // Synthetic "Built-in" row when there are any built-in tools.
        // It participates in the same cursor / sort / expansion logic
        // as an MCP server, reading its items off `sections[0]` (the
        // canonical home for built-in tools).
        let builtin_items = &sections[0].items;
        if !builtin_items.is_empty() {
            let mut bi = GroupAgg {
                calls: builtin_total,
                configured: true,
                is_builtin: true,
                ..Default::default()
            };
            bi.last_used = builtin_items
                .iter()
                .filter_map(|(k, _)| state.tool_last_used.get(*k).copied())
                .max();
            for (k, c) in builtin_items {
                bi.tools.push((*k, **c));
            }
            rows.push((
                crate::view_model::dashboard::BUILTIN_GROUP_NAME.to_string(),
                bi,
            ));
        }
        // Built-in always leads (synthetic aggregate; the "MCP servers"
        // divider below assumes the Built-in→MCP transition is the first one).
        // Within each group the `s` toggle picks recency (last_used desc,
        // call count as tiebreak) or call count.
        rows.sort_by(|a, b| {
            b.1.is_builtin
                .cmp(&a.1.is_builtin)
                .then_with(|| {
                    if by_recency {
                        b.1.last_used
                            .cmp(&a.1.last_used)
                            .then_with(|| b.1.calls.cmp(&a.1.calls))
                    } else {
                        b.1.calls.cmp(&a.1.calls)
                    }
                })
                .then_with(|| a.0.cmp(&b.0))
        });

        let stale_at = state.stale_reference();
        // Stale count uses the same source-of-truth as the Dashboard
        // Stale = `mcp_status` + `is_underutilized(30)` so we include
        // configured-never servers absent from logs (built-in excluded
        // by construction). Counting off `rows` would off-by-one vs preview.
        let stale_count = state
            .mcp_status
            .iter()
            .filter(|s| s.is_underutilized(stale_at, 30))
            .count();
        let total_calls = builtin_total + mcp_total;
        lines.push(Line::from(vec![Span::styled(
            format!(
                "  {} groups · {} calls",
                rows.len(),
                crate::format_number(total_calls as u64)
            ),
            Style::default().fg(theme::META),
        )]));
        if crate::view_model::dashboard::tools_ratio_shown(state) {
            // Route through format_pct so a genuinely-small non-zero share
            // gets the sub-one-percent indicator instead of rounding down to
            // an indistinguishable zero (lint #37's intent).
            let bi_pct = crate::text::format_pct(builtin_total as u64, total_calls as u64);
            let mcp_pct = crate::text::format_pct(mcp_total as u64, total_calls as u64);
            // One line however narrow: the MCP cursor counts it as one, so a
            // tight popup drops the parentheses instead of wrapping.
            let ratio = |parens: bool| {
                let share = |pct: &str| {
                    if parens {
                        format!("({pct})")
                    } else {
                        pct.to_string()
                    }
                };
                vec![
                    Span::raw("  "),
                    Span::styled(
                        format!(
                            "Built-in {} {}",
                            crate::format_number(builtin_total as u64),
                            share(&bi_pct),
                        ),
                        Style::default().fg(theme::CAT_BUILTIN),
                    ),
                    Span::styled(" · ", Style::default().fg(theme::LABEL)),
                    Span::styled(
                        format!(
                            "MCP {} {}",
                            crate::format_number(mcp_total as u64),
                            share(&mcp_pct),
                        ),
                        Style::default().fg(theme::CAT_MCP),
                    ),
                ]
            };
            let full = ratio(true);
            lines.push(Line::from(if super::spans_width(&full) > content_width {
                ratio(false)
            } else {
                full
            }));
        }
        if stale_count > 0 {
            lines.push(Line::from(vec![Span::styled(
                format!("  ⚠ {stale_count} stale (unused ≥30d)"),
                Style::default().fg(theme::LABEL),
            )]));
        }

        // Per-category bar scale — same reason as `pct_denom` below.
        // A single shared `max_calls` would make every MCP server's bar
        // render as a flat empty trough since Built-in dwarfs them.
        let builtin_max = rows
            .iter()
            .filter(|(_, a)| a.is_builtin)
            .map(|(_, a)| a.calls)
            .max()
            .unwrap_or(1)
            .max(1);
        let mcp_max = rows
            .iter()
            .filter(|(_, a)| !a.is_builtin)
            .map(|(_, a)| a.calls)
            .max()
            .unwrap_or(1)
            .max(1);
        let now = chrono::Utc::now();
        // Name width is narrower here because the row carries more trailing
        // columns than other tabs (expand arrow + rank + tools + ses + last).
        let group_name_width = if two_line {
            content_width.saturating_sub(7 + 1 + bar_width + 10)
        } else {
            content_width.saturating_sub(62)
        };
        let row_h = eco_row_lines(content_width);
        let inner_x = popup_area.x + 1;
        let base_y = popup_area.y + 1;
        let selected_idx = state.mcp_selected_server.min(rows.len().saturating_sub(1));
        // Pinned header rows kept above the scrollable body — same formula as
        // the post-loop body slice below (active == 0 here, so 4). Used to map
        // each server row's full index to its rendered, scrolled screen row
        // for hit-testing.
        let header_rows = if active == 0 { 4 } else { 5 };
        let visible_body = visible_height.saturating_sub(header_rows);

        for (i, (group, agg)) in rows.iter().enumerate() {
            // Separator between Built-in and the MCP block: the two
            // categories use different `%` denominators (Built-in vs
            // grand total, MCP rows vs `mcp_total`) so a divider with
            // a `(% within MCP)` hint keeps the column readable.
            if i > 0
                && rows[i - 1].1.is_builtin
                && !agg.is_builtin
                && let Some(line_width) = popup_area.width.checked_sub(4)
            {
                let label = " MCP servers (% within MCP) ";
                let label_len = label.chars().count();
                let dash_total = (line_width as usize).saturating_sub(label_len);
                let left = dash_total / 2;
                let right = dash_total - left;
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("─".repeat(left), Style::default().fg(theme::SEPARATOR)),
                    Span::styled(label, Style::default().fg(theme::CAT_MCP)),
                    Span::styled("─".repeat(right), Style::default().fg(theme::SEPARATOR)),
                ]));
            }
            let bar_max = if agg.is_builtin { builtin_max } else { mcp_max };
            let ratio = agg.calls as f64 / bar_max as f64;
            // MCP servers compare against `mcp_total` (per-category) so
            // ranking detail isn't squashed by Built-in dominance. The
            // Built-in row shows its share of the grand total instead,
            // matching the `Built-in N (X%)` summary line above.
            let pct_denom = if agg.is_builtin {
                builtin_total + mcp_total
            } else {
                mcp_total
            };
            let pct_str = crate::text::format_pct(agg.calls as u64, pct_denom as u64);
            let filled = (ratio * bar_width as f64).round() as usize;
            let bar = crate::text::hbar(filled, bar_width);
            // Built-in row gets the Built-in palette so it stays visually
            // distinct from MCP servers in the same list. Both colors
            // come from `theme::CAT_*` aliases so the canonical
            // category palette is enforced from one place.
            let row_color = if agg.is_builtin {
                theme::CAT_BUILTIN
            } else {
                theme::CAT_MCP
            };
            let row_rgb_table = if agg.is_builtin { BUILTIN_RGB } else { MCP_RGB };
            let (r, g, b) = rgb_from_table(&row_rgb_table, ratio);
            let bar_color = Color::Rgb(r, g, b); // lint-ok: raw-rgb — rgb_from_table output
            let display_name = super::truncate_with_ellipsis(group, group_name_width);
            let sessions = if agg.is_builtin {
                state.stats.sessions_using_builtin
            } else {
                state
                    .stats
                    .mcp_server_sessions
                    .get(group)
                    .copied()
                    .unwrap_or(0)
            };
            let days_since = agg.last_used.map(|ts| (now - ts).num_days());
            let last_used_str = match days_since {
                Some(0) => "today".to_string(),
                Some(1) => "1d ago".to_string(),
                Some(d) => format!("{d}d ago"),
                None => "never".to_string(),
            };
            let is_inactive = !agg.is_builtin && !agg.configured;
            // The header's "N stale" predicate, judged at the view's end, so a
            // past period's rows agree with its count; "Nd ago" stays from today.
            let is_stale = !agg.is_builtin
                && state
                    .mcp_status
                    .iter()
                    .any(|m| m.name == *group && m.is_underutilized(stale_at, 30));
            let expanded = state.mcp_expanded_servers.contains(group);
            let is_selected = i == selected_idx;
            // The fold caret the conversation view uses, so `▶` keeps meaning
            // the cursor row alone.
            let arrow = if expanded { "▾" } else { "▸" };
            // The body is sliced to `lines[header_rows..].skip(scroll)` after
            // this loop, so a row at full vec index `lines.len()` renders
            // `scroll` rows above its unscrolled position. Record the click
            // Rect at the rendered row, and only for rows inside the viewport
            // (rows scrolled out of view get no clickable area).
            let body_pos = lines.len().saturating_sub(header_rows);
            if body_pos >= scroll && body_pos < scroll + visible_body {
                let server_row_y = base_y + header_rows as u16 + (body_pos - scroll) as u16;
                let h = row_h.min(scroll + visible_body - body_pos) as u16;
                state.layout.mcp_server_row_areas.push((
                    i,
                    Rect::new(inner_x, server_row_y, popup_area.width.saturating_sub(2), h),
                ));
            }
            let name_style = if is_selected {
                Style::default()
                    .fg(theme::TEXT_DARK)
                    .bg(theme::PRIMARY)
                    .add_modifier(Modifier::BOLD)
            } else if is_inactive {
                Style::default().fg(theme::SUBDUED)
            } else {
                Style::default().fg(row_color)
            };
            let tool_count = agg.tools.len();
            let tools_label = if tool_count == 1 { "tool" } else { "tools" };
            let head = vec![
                Span::styled(
                    format!(" {arrow} "),
                    Style::default().fg(if expanded { row_color } else { theme::LABEL }),
                ),
                Span::styled(format!("{:>2}. ", i + 1), Style::default().fg(theme::LABEL)),
                Span::styled(format!("{display_name:<group_name_width$}"), name_style),
                Span::raw(" "),
                Span::styled(bar, Style::default().fg(bar_color)),
                Span::styled(
                    format!(" {:>5}", crate::format_number(agg.calls as u64)),
                    Style::default().fg(theme::VALUE),
                ),
                Span::styled(format!(" {pct_str:>3}"), Style::default().fg(theme::META)),
            ];
            let tools = if two_line {
                format!("{tool_count} {tools_label}")
            } else {
                format!(" · {tool_count:>2} {tools_label:<5}")
            };
            let tail = vec![
                Span::styled(tools, Style::default().fg(theme::META)),
                Span::styled(
                    format!(" · {sessions:>3} ses"),
                    Style::default().fg(theme::META),
                ),
                Span::styled(
                    format!(" · {last_used_str}"),
                    Style::default().fg(if is_stale {
                        theme::WARNING
                    } else {
                        theme::TIME
                    }),
                ),
                Span::styled(
                    if is_stale { " ⚠" } else { "" },
                    Style::default().fg(theme::WARNING),
                ),
            ];
            lines.extend(eco_row(head, tail, two_line));

            if expanded && !agg.tools.is_empty() {
                let mut tools_sorted = agg.tools.clone();
                tools_sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
                let tool_max = tools_sorted.first().map_or(1, |(_, c)| *c).max(1);
                let tool_bar_width = 6usize;
                let selected_tool_idx = if is_selected {
                    state.mcp_selected_tool
                } else {
                    None
                };
                for (ti, (full_key, tcalls)) in tools_sorted.iter().enumerate() {
                    // Built-in tool keys are already short (e.g. "Bash");
                    // MCP keys get the `mcp__server__action` prefix stripped.
                    let display = if agg.is_builtin {
                        (*full_key).clone()
                    } else {
                        crate::aggregator::format_tool_short(full_key)
                    };
                    let short = display
                        .rsplit_once(':')
                        .map_or_else(|| display.clone(), |(_, t)| t.to_string());
                    let t_ratio = *tcalls as f64 / tool_max as f64;
                    let t_pct = crate::text::format_pct(*tcalls as u64, agg.calls as u64);
                    let filled_t = (t_ratio * tool_bar_width as f64).round() as usize;
                    let t_bar = crate::text::hbar(filled_t, tool_bar_width);
                    let t_ses = state
                        .stats
                        .tool_sessions
                        .get(*full_key)
                        .copied()
                        .unwrap_or(0);
                    let tool_name_width = if two_line {
                        content_width.saturating_sub(11 + 10)
                    } else {
                        content_width.saturating_sub(40)
                    };
                    let t_name = super::truncate_with_ellipsis(&short, tool_name_width);
                    let tool_selected = selected_tool_idx == Some(ti);
                    let t_name_style = if tool_selected {
                        Style::default()
                            .fg(theme::TEXT_DARK)
                            .bg(theme::PRIMARY)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(row_color)
                    };
                    let lead = [
                        Span::raw("       "),
                        Span::styled(
                            format!("{:>2}. ", ti + 1),
                            Style::default().fg(theme::LABEL),
                        ),
                        Span::styled(format!("{t_name:<tool_name_width$}"), t_name_style),
                    ];
                    let figures = [
                        Span::styled(
                            format!(" {:>5}", crate::format_number(*tcalls as u64)),
                            Style::default().fg(theme::VALUE),
                        ),
                        Span::styled(format!(" {t_pct:>3}"), Style::default().fg(theme::META)),
                    ];
                    let t_bar = Span::styled(t_bar, Style::default().fg(bar_color));
                    if two_line {
                        // The tool's bar moves below, so the name keeps room.
                        lines.push(Line::from([lead.to_vec(), figures.to_vec()].concat()));
                        lines.push(Line::from(vec![
                            Span::raw("           "),
                            t_bar,
                            Span::styled(
                                format!(" · {t_ses} ses"),
                                Style::default().fg(theme::META),
                            ),
                        ]));
                    } else {
                        let mut spans = lead.to_vec();
                        spans.extend([Span::raw(" "), t_bar]);
                        spans.extend(figures);
                        spans.push(Span::styled(
                            format!(" · {t_ses:>3} ses"),
                            Style::default().fg(theme::META),
                        ));
                        lines.push(Line::from(spans));
                    }
                }
            }
        }
    } else {
        let sec = &sections[active];
        // Merge used entries with configured-but-unused (0-call /
        // `never` rows), mirroring the Tools tab's stale-never MCP
        // surfacing so installed-untried entries stay visible.
        let (storage_prefix, configured_set): (&str, &std::collections::HashSet<String>) =
            match active {
                1 => ("skill:", &state.configured_resources.skills),
                2 => ("command:", &state.configured_resources.commands),
                3 => ("agent:", &state.configured_resources.agents),
                _ => ("", &state.configured_resources.skills),
            };
        let used_keys: std::collections::HashSet<String> =
            sec.items.iter().map(|(k, _)| (*k).clone()).collect();
        let mut unused_keys: Vec<String> = configured_set
            .iter()
            .filter_map(|name| {
                let key = format!("{storage_prefix}{name}");
                if used_keys.contains(&key) {
                    None
                } else {
                    Some(key)
                }
            })
            .collect();
        unused_keys.sort();

        let display_uniq = sec.items.len() + unused_keys.len();
        lines.push(Line::from(vec![Span::styled(
            format!(
                "  {} uniq · {} calls",
                display_uniq,
                crate::format_number(sec.total as u64)
            ),
            Style::default().fg(theme::META),
        )]));
        // True max — `items` may be sorted by recency (not call count), so
        // `first()` is NOT necessarily the largest. Using it as the bar
        // denominator would let a later higher-count row produce ratio > 1,
        // overflow `filled` past `bar_width`, and panic in the repeat below.
        let max_usage = sec.items.iter().map(|(_, c)| **c).max().unwrap_or(1).max(1);
        let now = chrono::Utc::now();
        let mut row_idx = 0usize;
        for (name, count) in sec.items.iter() {
            let ratio = **count as f64 / max_usage as f64;
            let pct = crate::text::format_pct(**count as u64, sec.total as u64);
            let filled = ((ratio * bar_width as f64).round() as usize).min(bar_width);
            let bar = crate::text::hbar(filled, bar_width);
            let (r, g, b) = rgb_from_table(&sec.bar_rgb_table, ratio);
            let bar_color = Color::Rgb(r, g, b); // lint-ok: raw-rgb — rgb_from_table output
            let display_raw = (sec.format_name)(name);
            let display_name = super::truncate_with_ellipsis(&display_raw, name_width);
            let ses = state.stats.tool_sessions.get(*name).copied().unwrap_or(0);
            let last_used_str = match state
                .tool_last_used
                .get(*name)
                .map(|ts| (now - *ts).num_days())
            {
                Some(0) => "today".to_string(),
                Some(1) => "1d ago".to_string(),
                Some(d) => format!("{d}d ago"),
                None => "never".to_string(),
            };
            let head = vec![
                Span::styled(
                    format!("  {:>3}. ", row_idx + 1),
                    Style::default().fg(theme::LABEL),
                ),
                Span::styled(
                    format!("{display_name:<name_width$}"),
                    Style::default().fg(sec.color),
                ),
                Span::raw(" "),
                Span::styled(bar, Style::default().fg(bar_color)),
                Span::styled(format!(" {count:>4}"), Style::default().fg(theme::VALUE)),
                Span::styled(format!(" {pct:>3}"), Style::default().fg(theme::META)),
            ];
            let ses = if two_line {
                format!("{ses} ses")
            } else {
                format!(" · {ses:>3} ses")
            };
            let tail = vec![
                Span::styled(ses, Style::default().fg(theme::META)),
                Span::styled(
                    format!(" · {last_used_str}"),
                    Style::default().fg(theme::TIME),
                ),
            ];
            lines.extend(eco_row(head, tail, two_line));
            row_idx += 1;
        }
        // Configured-but-unused rows.
        let bar_empty = crate::text::hbar(0, bar_width);
        for key in &unused_keys {
            let display_raw = (sec.format_name)(key);
            let display_name = super::truncate_with_ellipsis(&display_raw, name_width);
            let head = vec![
                Span::styled(
                    format!("  {:>3}. ", row_idx + 1),
                    Style::default().fg(theme::LABEL),
                ),
                Span::styled(
                    format!("{display_name:<name_width$}"),
                    Style::default().fg(theme::SUBDUED),
                ),
                Span::raw(" "),
                Span::styled(bar_empty.clone(), Style::default().fg(theme::SEPARATOR)),
                Span::styled("    0", Style::default().fg(theme::SUBDUED)),
                Span::styled("  0%", Style::default().fg(theme::SUBDUED)),
            ];
            let ses = if two_line { "0 ses" } else { "   ·   0 ses" };
            let tail = vec![
                Span::styled(ses, Style::default().fg(theme::SUBDUED)),
                Span::styled(" · never", Style::default().fg(theme::SUBDUED)),
            ];
            lines.extend(eco_row(head, tail, two_line));
            row_idx += 1;
        }
    }

    // Pinned headers (= lines NOT scrolled): Total + tab bar + separator
    // + per-tab summary = 4 lines for every tab. The MCP/Tools tab puts
    // the summary inside the body so `dashboard_max_items` adds 1 there;
    // the non-MCP tabs pin it as a fixed header. Either way, the body
    // starts at line index 4.
    let headers = ECOSYSTEM_HEADER_ROWS;
    let total_len = lines.len();
    if total_len > headers {
        let body_start = headers;
        let body_end = total_len;
        let body: Vec<Line> = lines[body_start..body_end]
            .iter()
            .skip(scroll)
            .take(ecosystem_body_rows(visible_height))
            .cloned()
            .collect();
        let mut new_lines = lines[..headers].to_vec();
        new_lines.extend(body);
        lines = new_lines;
    }

    (title, lines)
}

/// Name width a Languages row keeps on a narrow popup.
const LANGUAGE_NAME_MIN_W: usize = 10;

fn detail_panel_languages(state: &mut AppState, ctx: PanelCtx) -> (String, Vec<Line<'static>>) {
    let PanelCtx {
        content_width,
        visible_height,
        scroll,
        ..
    } = ctx;
    let sort_label = state.dashboard_languages_sort.label();
    let title = format!(" Languages  · {sort_label} (s) ");
    let caption = Line::from(Span::styled(
        "  File types touched by tool calls (Read, Edit, Write, etc.)",
        Style::default().fg(theme::LABEL),
    ));
    let mut lines = super::wrap_line(caption, content_width, 2);
    lines.push(Line::from(""));

    let mut ext_by_lang: std::collections::HashMap<&str, Vec<(&String, &usize)>> =
        std::collections::HashMap::new();
    let mut other_exts: Vec<(&String, &usize)> = Vec::new();
    for (ext, count) in &state.stats.extension_usage {
        let lang = crate::language::for_extension(ext);
        if lang == "Other" {
            other_exts.push((ext, count));
        } else {
            ext_by_lang.entry(lang).or_default().push((ext, count));
        }
    }
    for exts in ext_by_lang.values_mut() {
        exts.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    }
    other_exts.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));

    // The per-language extension breakdown below still comes from `ext_by_lang`.
    let entries = language_rows(state);
    let total_usage: usize = entries.iter().map(|(_, c, _)| *c).sum();
    // Bar scaling uses the global max count, independent of row order so the
    // bars look identical whether sorted by recency or tokens.
    let max_count = entries.iter().map(|(_, c, _)| *c).max().unwrap_or(1).max(1);
    // A name keeps room to read before the bar gives up its width.
    let name_width = content_width.saturating_sub(40).max(LANGUAGE_NAME_MIN_W);
    let bar_width = 15usize.min(content_width.saturating_sub(7 + name_width + 1 + 12));

    // Every item's lines first: an item spans one line or several (its
    // extension breakdown wraps), so the last page is found by line count.
    let header_rows = lines.len();
    let mut items: Vec<Vec<Line>> = Vec::with_capacity(entries.len());
    for (rank, (name, count, is_unknown)) in entries.iter().enumerate() {
        let mut lines: Vec<Line> = Vec::new();
        let count = *count;
        let is_known = !*is_unknown;
        let display_name = name.clone();
        let ratio = count as f64 / max_count as f64;
        let filled = (ratio * bar_width as f64).round() as usize;
        let intensity = if is_known {
            theme::bar_intensity(ratio)
        } else {
            (ratio * 0.4 + 0.2).min(0.8)
        };
        let bar_color = theme::ramp_color(theme::RAMP_DEEP_TEAL, intensity);
        let bar = crate::text::hbar(filled, bar_width);
        let pct_str = crate::text::format_pct(count as u64, total_usage as u64);
        let name_label = super::truncate_with_ellipsis(&display_name, name_width);
        let name_color = if is_known { theme::VALUE } else { theme::LABEL };

        lines.push(Line::from(vec![
            Span::styled(
                format!("  {:>3}. ", rank + 1),
                Style::default().fg(theme::LABEL),
            ),
            Span::styled(
                format!("{name_label:<name_width$}"),
                Style::default().fg(name_color),
            ),
            Span::raw(" "),
            Span::styled(bar, Style::default().fg(bar_color)),
            Span::styled(
                format!(" {:>6}", crate::format_number(count as u64)),
                Style::default().fg(theme::TEXT_BRIGHT),
            ),
            Span::styled(format!(" {pct_str:>4}"), Style::default().fg(theme::META)),
        ]));

        if is_known && let Some(exts) = ext_by_lang.get(name.as_str()) {
            // Surface the residual: `language_usage[lang]`
            // counts hits without a file extension too (see
            // `extract_language_from_tool_input`); without
            // this tail the breakdown wouldn't add up to
            // the row header.
            let ext_sum: usize = exts.iter().map(|(_, c)| **c).sum();
            let no_ext = count.saturating_sub(ext_sum);
            let indent = "        ";
            let max_line_width = content_width.saturating_sub(2);
            let mut current_line = String::from(indent);
            let mut wrote_any = false;
            let push_part = |part: String,
                             current_line: &mut String,
                             wrote_any: &mut bool,
                             lines: &mut Vec<Line>| {
                // Display width, not byte length: a multi-byte extension name
                // measures wider than it renders and wraps the line early.
                let w = |t: &str| unicode_width::UnicodeWidthStr::width(t);
                let at_start = w(current_line) == w(indent);
                let needed = w(current_line) + if at_start { 0 } else { 2 } + w(&part);
                if needed > max_line_width && !at_start {
                    lines.push(Line::from(Span::styled(
                        current_line.clone(),
                        Style::default().fg(theme::LABEL),
                    )));
                    *current_line = format!("{indent}{part}");
                } else {
                    if *wrote_any {
                        current_line.push_str("  ");
                    }
                    current_line.push_str(&part);
                }
                *wrote_any = true;
            };
            for (ext, c) in exts.iter() {
                push_part(
                    format!(".{ext}({c})"),
                    &mut current_line,
                    &mut wrote_any,
                    &mut lines,
                );
            }
            if no_ext > 0 {
                push_part(
                    format!("(no-ext: {no_ext})"),
                    &mut current_line,
                    &mut wrote_any,
                    &mut lines,
                );
            }
            if current_line.len() > indent.len() {
                lines.push(Line::from(Span::styled(
                    current_line,
                    Style::default().fg(theme::LABEL),
                )));
            }
        }
        items.push(lines);
    }
    // The last full page starts at the first item whose tail fits the body.
    let body = visible_height.saturating_sub(header_rows);
    let mut fill = 0usize;
    let mut last_start = items.len();
    while last_start > 0 && fill + items[last_start - 1].len() <= body {
        last_start -= 1;
        fill += items[last_start].len();
    }
    let scroll = scroll.min(last_start);
    state.dashboard_scroll[DashPanel::Languages] = scroll;
    lines.extend(items.into_iter().skip(scroll).flatten());

    if entries.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No language data available",
            Style::default().fg(theme::PLACEHOLDER),
        )));
    }
    (title, lines)
}

fn detail_panel_activity_weekly(
    state: &mut AppState,
    ctx: PanelCtx,
) -> (String, Vec<Line<'static>>, Page) {
    let PanelCtx {
        today,
        content_width,
        visible_height,
        scroll,
        ..
    } = ctx;
    let title = " Weekly Activity ".to_string();
    let mut lines = super::wrap_hanging(activity_header_lines(state, today), content_width);
    let weekly = weekly_activity(state);
    let max_tokens = weekly.iter().map(|w| w.tokens).max().unwrap_or(1);
    let lead = 7 + "YYYY-Www (MM-DD–MM-DD)".chars().count() + 1;
    let cols = FigureColumns::new(lead, 15, &[TOKEN_COL, COST_COL, DAYS_COL], content_width);
    let bar_width = cols.bar;
    lines.extend(cols.heading(lead + bar_width, &["work", "cost", "days"], content_width));
    let mut body: Vec<Vec<Line>> = Vec::with_capacity(weekly.len());
    for (i, w) in weekly.iter().enumerate() {
        let ratio = w.tokens as f64 / max_tokens as f64;
        let filled = (ratio * bar_width as f64).round() as usize;
        let intensity = theme::bar_intensity(ratio);
        let bar_color = theme::ramp_color(theme::RAMP_TEAL, intensity);
        let bar = crate::text::hbar(filled, bar_width);
        let lead = vec![
            Span::styled(
                format!("  {:>3}. ", i + 1),
                Style::default().fg(theme::LABEL),
            ),
            Span::styled(
                format!("{} ({}–{})", w.label, w.start_label, w.end_label),
                Style::default().fg(theme::TIME),
            ),
            Span::raw(" "),
            Span::styled(bar, Style::default().fg(bar_color)),
        ];
        let cells = vec![
            (
                crate::format_number(w.tokens),
                Style::default().fg(theme::PRIMARY),
            ),
            (
                super::format_cost_marked(w.cost, w.unpriced, 0),
                cost_total_style(w.unpriced),
            ),
            (
                format!("{}d", w.active_days),
                Style::default().fg(theme::META),
            ),
        ];
        body.push(cols.lines(lead, cells, content_width));
    }
    let row_dates: Vec<Option<NaiveDate>> = weekly.iter().map(|w| Some(w.start)).collect();
    let height = visible_height.saturating_sub(lines.len());
    let page = activity_page(state, &body, &row_dates, (today, scroll, height));
    lines.extend(body.into_iter().skip(page.start).flatten());
    (title, lines, page)
}

fn detail_panel_activity_daily(
    state: &mut AppState,
    ctx: PanelCtx,
) -> (String, Vec<Line<'static>>, Page) {
    let PanelCtx {
        today,
        content_width,
        visible_height,
        scroll,
        ..
    } = ctx;
    use chrono::Datelike;
    let title = " Daily Activity ".to_string();
    let mut lines = super::wrap_hanging(activity_header_lines(state, today), content_width);
    // Skip zero-billable-token days so the row count matches the
    // Overview headline (`active_days`) and the Costs panel ratio.
    // The same `daily_costs` set defines "active" everywhere.
    let active_dates: std::collections::HashSet<chrono::NaiveDate> =
        state.daily_costs.iter().map(|(d, _)| *d).collect();
    // Per-day breakdown: work total + the four billable buckets so
    // users can spot what dominated a day at a glance (output-heavy
    // refactor vs cache-read-heavy resume, etc.).
    let daily: Vec<(chrono::NaiveDate, u64, u64, u64, u64, u64)> = state
        .daily_groups
        .iter()
        .filter(|group| active_dates.contains(&group.date))
        .map(|group| {
            let mut work = 0u64;
            let mut input = 0u64;
            let mut output = 0u64;
            let mut cw = 0u64;
            let mut cr = 0u64;
            for s in &group.sessions {
                work += s.work_tokens();
                input += s.day_input_tokens;
                output += s.day_output_tokens;
                for ts in s.day_tokens_by_model.values() {
                    cw += ts.cache_creation_tokens;
                    cr += ts.cache_read_tokens;
                }
            }
            (group.date, work, input, output, cw, cr)
        })
        .collect();
    let max_tokens = daily.iter().map(|(_, w, ..)| *w).max().unwrap_or(1);
    let cols = FigureColumns::new(DAY_LEAD_W, 15, &[TOKEN_COL; 5], content_width);
    let bar_width = cols.bar;
    lines.extend(cols.heading(
        DAY_LEAD_W + bar_width,
        &["work", "in", "out", "cw", "cr"],
        content_width,
    ));

    // Per-month totals (active days, work tokens, cost) so each divider
    // row can summarise the month it heads. Costs come from `state.daily_costs` and stay
    // in sync with the Costs panel by construction.
    let mut monthly_tok: std::collections::HashMap<(i32, u32), ((u64, u64), usize)> =
        std::collections::HashMap::new();
    for (date, work, input, output, cw, cr) in &daily {
        let entry = monthly_tok.entry((date.year(), date.month())).or_default();
        entry.0.0 += *work;
        entry.0.1 += input + output + cw + cr;
        entry.1 += 1;
    }
    let mut monthly_cost: std::collections::HashMap<(i32, u32), f64> =
        std::collections::HashMap::new();
    for (date, cost) in &state.daily_costs {
        *monthly_cost
            .entry((date.year(), date.month()))
            .or_insert(0.0) += cost;
    }
    // Build the whole body (day rows + month dividers) and slice by LINE so the
    // divider rows count toward scroll/footer and the oldest day stays reachable
    // (matches `active_days_body_line_count`, shared with the Costs panel).
    let by_date: std::collections::HashMap<NaiveDate, (u64, u64, u64, u64, u64)> = daily
        .iter()
        .map(|(d, w, i, o, cw, cr)| (*d, (*w, *i, *o, *cw, *cr)))
        .collect();
    let dates = detail_dates(state, today);
    let mut body: Vec<Vec<Line>> = Vec::new();
    let mut row_dates: Vec<Option<NaiveDate>> = Vec::new();
    let mut prev_month: Option<(i32, u32)> = None;
    for (i, date) in dates.iter().enumerate() {
        let (work, input, output, cw, cr) = by_date.get(date).copied().unwrap_or((0, 0, 0, 0, 0));
        let key = (date.year(), date.month());
        if opens_month(prev_month, key) {
            let (t, d) = monthly_tok.get(&key).copied().unwrap_or_default();
            let c = monthly_cost.get(&key).copied().unwrap_or(0.0);
            body.push(month_divider_row(key.0, key.1, d, c, t, content_width));
            row_dates.push(None);
        }
        prev_month = Some(key);

        // Filled idle days (absent from the active set) recede to FAINT so they
        // read as "no activity" backdrop, not as real zero-token sessions.
        let is_empty = !by_date.contains_key(date);
        let ratio = work as f64 / max_tokens as f64;
        let filled = (ratio * bar_width as f64).round() as usize;
        let intensity = theme::bar_intensity(ratio);
        let bar_color = if is_empty {
            theme::FAINT
        } else {
            theme::ramp_color(theme::RAMP_TEAL, intensity)
        };
        let bar = crate::text::hbar(filled, bar_width);

        let (rank_color, date_color, work_color) = if is_empty {
            (theme::FAINT, theme::FAINT, theme::FAINT)
        } else {
            (theme::LABEL, theme::TIME, theme::PRIMARY)
        };
        let mut row = vec![Span::styled(
            format!("  {:>3}. ", i + 1),
            Style::default().fg(rank_color),
        )];
        row.extend(super::dated_spans(
            *date,
            "%Y-%m-%d",
            Style::default().fg(date_color),
        ));
        row.extend([
            Span::raw(" "),
            Span::styled(bar, Style::default().fg(bar_color)),
        ]);
        let mut cells = vec![(crate::format_number(work), Style::default().fg(work_color))];
        cells.extend(
            [input, output, cw, cr]
                .map(|n| (crate::format_number(n), Style::default().fg(rank_color))),
        );
        body.push(cols.lines(row, cells, content_width));
        row_dates.push(Some(*date));
    }
    let height = visible_height.saturating_sub(lines.len());
    let page = activity_page(state, &body, &row_dates, (today, scroll, height));
    lines.extend(body.into_iter().skip(page.start).flatten());
    (title, lines, page)
}

/// The Activity detail's page, kept on the heatmap's week: after the heatmap
/// scrolls the page jumps to that week's newest row; otherwise the heatmap
/// takes the week of the page's top row.
fn activity_page(
    state: &mut AppState,
    body: &[Vec<Line>],
    row_dates: &[Option<NaiveDate>],
    (today, scroll, height): (NaiveDate, usize, usize),
) -> Page {
    let weeks_of = |from: usize| {
        row_dates[from.min(row_dates.len())..]
            .iter()
            .flatten()
            .next()
            .map(|d| weeks_back_to(today, *d))
    };
    let want = state.activity_weeks_back;
    let mut scroll = scroll;
    let moved = std::mem::take(&mut state.activity_heatmap_moved);
    if moved && weeks_of(scroll).is_some_and(|w| w != want) {
        scroll = row_dates
            .iter()
            .position(|d| d.is_some_and(|d| weeks_back_to(today, d) >= want))
            .unwrap_or_else(|| row_dates.len().saturating_sub(1));
    }
    let page = page(body, scroll, height);
    state.dashboard_scroll[DashPanel::Activity] = page.start;
    if let Some(w) = weeks_of(page.start) {
        state.activity_weeks_back = w;
    }
    page
}

fn detail_panel_hourly(state: &mut AppState, ctx: PanelCtx) -> (String, Vec<Line<'static>>) {
    let PanelCtx {
        today,
        content_width,
        visible_height,
        scroll,
        ..
    } = ctx;
    let title = " Hourly Average ".to_string();
    // No leading blank line — 24 hours need every row we can get to
    // fit on lower-height terminals.
    let mut lines: Vec<Line> = Vec::new();
    let hourly_avg = hourly_average(state, today);

    let max_tokens = hourly_avg.values().max().copied().unwrap_or(1);
    let total_avg: u64 = hourly_avg.values().sum();
    // The hour range and the figures keep their width; the bar takes the rest.
    let bar_width = 15usize.min(content_width.saturating_sub(14 + 10 + 5));

    for hour in (0..24u8).skip(scroll).take(visible_height) {
        let tokens = hourly_avg.get(&hour).copied().unwrap_or(0);
        let ratio = tokens as f64 / max_tokens as f64;
        let filled = (ratio * bar_width as f64).round() as usize;
        let intensity = theme::bar_intensity(ratio);
        let bar_color = theme::primary_with_intensity(intensity);
        let bar = crate::text::hbar(filled, bar_width);
        let pct = crate::text::format_pct(tokens, total_avg);

        lines.push(Line::from(vec![
            Span::styled(
                format!("  {:>2}:00-{:>2}:00 ", hour, hour + 1),
                Style::default().fg(theme::TIME),
            ),
            Span::styled(bar, Style::default().fg(bar_color)),
            Span::styled(
                format!(" {:>9}", crate::format_number(tokens)),
                Style::default().fg(theme::PRIMARY),
            ),
            Span::styled(format!(" {pct:>4}"), Style::default().fg(theme::META)),
        ]));
    }
    (title, lines)
}
pub(super) fn draw_dashboard_detail_popup(frame: &mut Frame, area: Rect, state: &mut AppState) {
    // Single time-reading site for this popup. Header builders (`activity_header_lines`,
    // `costs_header_lines`) stay time-pure and take `today` as a parameter so they
    // can be tested deterministically at any calendar boundary.
    let today = chrono::Local::now().date_naive();
    // Shared size with the Session / Insights detail popups (see
    // `super::detail_popup_area`) so the three present identically.
    let popup_area = super::detail_popup_area(area, state.layout.popup_body).rect();
    let (content_width, visible_height) = detail_content_size(popup_area);

    state.layout.active_popup_area = Some(popup_area);
    frame.render_widget(Clear, popup_area);

    let scroll = state.dashboard_scroll[state.dashboard_panel];

    let panel_now = state.dashboard_panel;
    let total_items = panel_item_count(state, panel_now, today);
    let items_per_screen = match state.dashboard_panel {
        // Costs, Activity and Models page their own rows; a row cursor
        // (Models) may rest on the last row.
        DashPanel::Costs | DashPanel::Activity | DashPanel::Models => 1,
        DashPanel::Projects => visible_height.saturating_sub(PROJECTS_HEADER_ROWS) / 3,
        DashPanel::Languages => visible_height / 2, // Languages: main row + extensions line
        DashPanel::Ecosystem => ecosystem_body_rows(visible_height),
        DashPanel::Hourly => visible_height,
    };

    // A cursor list (Projects, Models) may rest on its last row; a scrolled
    // view can't park past its last full page (the compact panels' rule).
    let cursor_list = matches!(panel_now, DashPanel::Projects | DashPanel::Models);
    let max_scroll = if cursor_list {
        total_items.saturating_sub(1)
    } else {
        total_items.saturating_sub(items_per_screen)
    };
    let scroll = scroll.min(max_scroll);
    state.dashboard_scroll[state.dashboard_panel] = scroll;

    let can_scroll_up = scroll > 0;
    let can_scroll_down = scroll + items_per_screen < total_items;

    // Copy the discriminant so the `match` doesn't hold a borrow of
    // `state.dashboard_panel` across the arms (each builder takes `&mut state`),
    // and so the post-match `title_bottom` can read state fields freely.
    let panel = state.dashboard_panel;
    let ctx = PanelCtx {
        today,
        content_width,
        visible_height,
        scroll,
        popup_area,
    };
    // A panel whose rows can take more than a line pages them itself.
    let unpaged = |(title, content)| (title, content, None);
    let paged = |(title, content, page)| (title, content, Some(page));
    let (title, content, page) = match panel {
        DashPanel::Costs => paged(detail_panel_costs(state, ctx)),
        DashPanel::Projects => unpaged(detail_panel_projects(state, ctx)),
        DashPanel::Models => paged(detail_panel_models(state, ctx)),
        DashPanel::Ecosystem => unpaged(detail_panel_ecosystem(state, ctx)),
        DashPanel::Languages => unpaged(detail_panel_languages(state, ctx)),
        DashPanel::Activity if state.activity_view_weekly => {
            paged(detail_panel_activity_weekly(state, ctx))
        }
        DashPanel::Activity => paged(detail_panel_activity_daily(state, ctx)),
        DashPanel::Hourly => unpaged(detail_panel_hourly(state, ctx)),
    };

    // A panel that measures its own last page (Languages) may have pulled
    // the scroll back while building its lines.
    let scroll = state.dashboard_scroll[panel];
    let (can_scroll_up, can_scroll_down) = match &page {
        Some(p) => (p.start > 0, p.more),
        None if panel == DashPanel::Languages => (scroll > 0, content.len() > visible_height),
        None => (can_scroll_up, can_scroll_down),
    };
    let scroll_indicator = super::scroll_arrows(can_scroll_up, can_scroll_down, " ", " ");

    let position_info = if cursor_list && total_items > 0 {
        format!(" {}/{} ", scroll + 1, total_items)
    } else if let Some(p) = page.filter(|_| total_items > 0) {
        let last = if p.more {
            p.start + p.shown
        } else {
            total_items
        };
        format!(" {}-{last}/{total_items} ", p.start + 1)
    } else if total_items > 0 {
        // Count items, not lines. With nothing below, the page runs to the end
        // however many lines its rows took.
        let last = if can_scroll_down {
            (scroll + items_per_screen).min(total_items)
        } else {
            total_items
        };
        format!(" {}-{last}/{total_items} ", scroll + 1)
    } else {
        String::new()
    };

    let gaps = if state.show_empty_days {
        "hide gaps"
    } else {
        "all days"
    };
    let pairs: Vec<(&str, &str)> = match state.dashboard_panel {
        DashPanel::Ecosystem if state.tools_detail_section == 0 => vec![
            ("←→", "section"),
            ("↑↓", "nav"),
            ("Enter", "expand"),
            ("o/c", "all"),
            ("s", "sort"),
            ("q", "close"),
        ],
        DashPanel::Ecosystem => vec![
            ("←→", "section"),
            ("↑↓", "scroll"),
            ("s", "sort"),
            ("q", "close"),
        ],
        DashPanel::Activity if state.activity_view_weekly => {
            vec![
                ("←→", "panel"),
                ("↑↓", "scroll"),
                ("w", "daily"),
                ("q", "close"),
            ]
        }
        DashPanel::Activity => vec![
            ("←→", "panel"),
            ("↑↓", "scroll"),
            ("w", "weekly"),
            ("z", gaps),
            ("q", "close"),
        ],
        DashPanel::Costs => vec![
            ("←→", "panel"),
            ("↑↓", "scroll"),
            ("z", gaps),
            ("q", "close"),
        ],
        DashPanel::Projects => vec![
            ("←→", "panel"),
            ("↑↓", "select"),
            ("Enter", "open-project"),
            ("s", "sort"),
            ("q", "close"),
        ],
        DashPanel::Models => vec![
            ("←→", "panel"),
            ("↑↓", "model"),
            ("s", "sort"),
            ("q", "close"),
        ],
        DashPanel::Languages => vec![
            ("←→", "panel"),
            ("↑↓", "scroll"),
            ("s", "sort"),
            ("q", "close"),
        ],
        DashPanel::Hourly => vec![("←→", "panel"), ("↑↓", "scroll"), ("q", "close")],
    };
    let footer = super::popup_hints(
        &mut state.layout,
        popup_area,
        &pairs,
        vec![
            Span::styled(scroll_indicator, Style::default().fg(theme::WARNING)),
            Span::styled(position_info, Style::default().fg(theme::META)),
        ],
    );
    let popup = Paragraph::new(content).block(super::popup_block(&title).title_bottom(footer));

    frame.render_widget(popup, popup_area);
}

#[cfg(test)]
mod tests {
    // A month's leader keeps its row even when heavier models fill the rest,
    // so an old generation still shows in the months it carried.
    #[test]
    fn every_months_leader_keeps_a_row_in_the_model_grid() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let today = chrono::NaiveDate::from_ymd_opt(2026, 5, 15).unwrap(); // lint-ok: date-literal
        let old = chrono::NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(); // lint-ok: date-literal
        let heavy: Vec<_> = [
            "opus-4-5",
            "opus-4-6",
            "opus-4-7",
            "opus-4-8",
            "opus-5",
            "opus-5-5",
            "sonnet-4-5",
            "sonnet-4-6",
            "sonnet-5",
            "sonnet-5-5",
            "haiku-4-5",
        ]
        .iter()
        .map(|m| make_session_with_tokens("p", 1_000, 0, &format!("claude-{m}")))
        .collect();
        let mut state = crate::test_helpers::helpers::make_test_app_state(vec![
            make_daily_group(today, heavy),
            make_daily_group(
                old,
                vec![make_session_with_tokens("p", 5, 0, "claude-opus-4-1")],
            ),
        ]);
        state.daily_groups = state.original_daily_groups.clone();
        let text: String = super::model_month_lines(&state, today, 100)
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect();
        assert!(text.contains("Opus 4.1"), "{text}");
    }

    // A missing price marks the cost alone: a name in the warning amber would
    // read as a Fable row.
    #[test]
    fn an_unpriced_model_keeps_its_family_color_in_the_table() {
        let tokens = crate::aggregator::TokenStats::default();
        for name in ["Opus 9", "Fable 9", "other-model"] {
            let row = super::ModelRow {
                name,
                work: 1,
                tokens: &tokens,
                cost: 0.0,
                unknown: true,
                sessions: 1,
                last_used: None,
            };
            let line = super::model_table_line(&row, &[super::ModelCol::Cost], 1, 1.0, false);
            assert_eq!(line.spans[1].style.fg, Some(crate::ui::model_color(name)));
            assert!(line.spans[2].content.contains("$?"), "{name}");
            assert_eq!(line.spans[2].style.fg, Some(crate::ui::theme::WARNING));
        }
    }

    // A history longer than the wide columns hold packs them, still reaching
    // back to the first month and labelling the current one.
    #[test]
    fn a_long_history_packs_the_model_grid_to_its_first_month() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let today = chrono::NaiveDate::from_ymd_opt(2026, 5, 15).unwrap(); // lint-ok: date-literal
        let first = chrono::NaiveDate::from_ymd_opt(2025, 2, 1).unwrap(); // lint-ok: date-literal
        let mut state = crate::test_helpers::helpers::make_test_app_state(vec![
            make_daily_group(
                today,
                vec![make_session_with_tokens("p", 1, 1, "claude-opus-5")],
            ),
            make_daily_group(
                first,
                vec![make_session_with_tokens("p", 1, 1, "claude-opus-4-1")],
            ),
        ]);
        state.daily_groups = state.original_daily_groups.clone();
        let lines = super::model_month_lines(&state, today, 100);
        let text = |l: &Line| {
            l.spans
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        assert!(text(&lines[0]).contains("26-05"), "{}", text(&lines[0]));
        let old_row = lines
            .iter()
            .map(text)
            .find(|t| t.contains("Opus 4.1"))
            .unwrap();
        // 16 months back to February 2025, widened to fill the room: the
        // name block, then five columns a month, inside the right margin.
        assert_eq!(old_row.chars().count(), 16 + 16 * 5, "{old_row}");
        assert!(old_row.chars().count() <= 100 - 2);
        assert!(old_row.trim_end().ends_with('█') || old_row.contains("██"));
    }

    // The grid is a fixed height, newest model on top, and shades a cell by
    // the model's share of that month's work.
    #[test]
    fn the_model_grid_puts_the_newest_model_on_top() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let today = chrono::NaiveDate::from_ymd_opt(2026, 5, 15).unwrap(); // lint-ok: date-literal
        let earlier = chrono::NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(); // lint-ok: date-literal
        let old = make_session_with_tokens("p", 900, 100, "claude-opus-4-6");
        let new = make_session_with_tokens("p", 900, 100, "claude-opus-5");
        let mut state = crate::test_helpers::helpers::make_test_app_state(vec![
            make_daily_group(today, vec![new]),
            make_daily_group(earlier, vec![old]),
        ]);
        state.daily_groups = state.original_daily_groups.clone();
        let lines = super::model_month_lines(&state, today, 100);
        assert_eq!(lines.len(), super::MODELS_HEADER_ROWS);
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert!(
            text[1].contains("Opus 5") && text[1].contains("██"),
            "{text:#?}"
        );
        assert!(
            text[2].contains("Opus 4.6") && text[2].contains("██"),
            "{text:#?}"
        );
    }

    // Last month's total shows only when there was spend to compare against.
    #[test]
    fn the_costs_header_names_last_month_only_with_spend() {
        let today = chrono::NaiveDate::from_ymd_opt(2025, 2, 10).unwrap(); // lint-ok: date-literal
        let prev = chrono::NaiveDate::from_ymd_opt(2025, 1, 20).unwrap(); // lint-ok: date-literal
        let text = |prev_cost: f64| -> String {
            let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
            state.daily_costs = vec![(today, 1.0), (prev, prev_cost)];
            super::costs_header_lines(&state, today, usize::MAX)
                .iter()
                .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
                .collect()
        };
        assert!(text(0.0).contains("→ prev —"), "{}", text(0.0));
        assert!(text(12.0).contains("→ prev $12"), "{}", text(12.0));
    }

    // A Top entry goes in whole or not at all: a name cut short of its
    // figure reads as a different entry. A dropped one leaves `…`.
    #[test]
    fn top_entries_fit_whole_and_mark_what_is_left_out() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let today = chrono::NaiveDate::from_ymd_opt(2025, 2, 10).unwrap(); // lint-ok: date-literal
        let sessions = ["alpha-project", "beta-project", "gamma-project"]
            .iter()
            .map(|p| make_session_with_tokens(p, 1_000_000, 100_000, "claude-opus-4-6"))
            .collect();
        let mut state = crate::test_helpers::helpers::make_test_app_state(vec![make_daily_group(
            today, sessions,
        )]);
        state.daily_costs = vec![(today, 30.0)];
        let width = 50;
        let lines = super::costs_header_lines(&state, today, width);
        let projects: String = lines[2].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(projects.ends_with(" …"), "{projects}");
        assert!(projects.chars().count() <= width + 2, "{projects}");
        for name in ["alpha-project", "beta-project", "gamma-project"] {
            if let Some(at) = projects.find(name) {
                assert!(projects[at + name.len()..].starts_with(" $"), "{projects}");
            }
        }
    }

    // A share reads as a footnote to its amount, not as a second amount.
    #[test]
    fn top_entry_shares_recede_behind_their_amounts() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let today = chrono::NaiveDate::from_ymd_opt(2025, 2, 10).unwrap(); // lint-ok: date-literal
        let session =
            make_session_with_tokens("alpha-project", 1_000_000, 100_000, "claude-opus-4-6");
        let mut state = crate::test_helpers::helpers::make_test_app_state(vec![make_daily_group(
            today,
            vec![session],
        )]);
        state.daily_costs = vec![(today, 30.0)];
        let lines = super::costs_header_lines(&state, today, usize::MAX);
        for line in &lines[1..3] {
            let amount = line
                .spans
                .iter()
                .find(|s| s.content.starts_with(" $"))
                .expect("amount");
            let share = line
                .spans
                .iter()
                .find(|s| s.content.ends_with('%'))
                .expect("share");
            assert!(
                amount
                    .style
                    .add_modifier
                    .contains(ratatui::style::Modifier::BOLD)
            );
            assert_eq!(share.style.fg, Some(super::theme::META));
            assert!(
                !share
                    .style
                    .add_modifier
                    .contains(ratatui::style::Modifier::BOLD)
            );
        }
    }

    // The forecast is left off on the month's last day, where it would only
    // repeat the running figure.
    #[test]
    fn the_costs_header_drops_the_forecast_on_the_last_day() {
        let state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        let text = |y, m, d| -> String {
            let today = chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap(); // lint-ok: date-literal
            super::costs_header_lines(&state, today, usize::MAX)
                .iter()
                .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
                .collect()
        };
        assert!(text(2025, 1, 15).contains("forecast"));
        assert!(!text(2025, 1, 31).contains("forecast"));
    }

    // The hour profile is a per-calendar-day figure: idle days divide and
    // subagent hours count.
    #[test]
    fn the_hourly_average_is_per_calendar_day_and_counts_subagents() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::NaiveDate::from_ymd_opt(2025, 1, 10).unwrap(); // lint-ok: date-literal
        let first = today - chrono::Duration::days(9);
        let mut user = make_session("proj", None, None);
        user.day_hourly_work_tokens.insert(9, 1000);
        let mut sub = make_session("proj", None, Some("sub"));
        sub.is_subagent = true;
        sub.day_hourly_work_tokens.insert(9, 500);
        let state = make_test_app_state(vec![
            make_daily_group(today, vec![user]),
            make_daily_group(first, vec![sub]),
        ]);
        assert_eq!(state.calendar_days(today), 10);
        assert_eq!(super::hourly_average(&state, today).get(&9), Some(&150));
    }

    // A session counts once per model however many days it ran, and a
    // subagent's use counts for the session that launched it.
    #[test]
    fn model_sessions_fold_subagents_into_their_parent_and_days_into_one() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let parent = make_session_with_tokens("p", 10, 0, "claude-opus-4-6");
        let mut sub = make_session_with_tokens("p", 10, 0, "claude-haiku-4-5");
        sub.is_subagent = true;
        sub.file_path = std::path::PathBuf::from("/tmp/p/sub.jsonl");
        sub.parent_path = Some(parent.file_path.clone());
        let groups = vec![
            make_daily_group(today, vec![parent.clone(), sub]),
            make_daily_group(today - chrono::Duration::days(1), vec![parent]),
        ];
        let counts = super::model_session_counts(&make_test_app_state(groups));
        assert_eq!(counts.get("Opus 4.6"), Some(&1), "two days, one session");
        assert_eq!(counts.get("Haiku 4.5"), Some(&1), "the subagent's parent");
    }

    // Figures sit beside the bar while it keeps its minimum; past that they
    // drop to their own lines, one space of each gap given up before a
    // column moves down.
    #[test]
    fn figure_columns_shrink_the_bar_then_wrap_then_squeeze() {
        use super::FigureColumns;
        let fits = FigureColumns::new(10, 12, &[8, 8], 60);
        assert!(fits.wraps.is_empty() && fits.bar == 12);
        let shrunk = FigureColumns::new(10, 12, &[8, 8], 30);
        assert!(shrunk.wraps.is_empty() && shrunk.bar == 4);
        let wrapped = FigureColumns::new(24, 15, &[8; 5], 36);
        assert_eq!(wrapped.wraps, vec![0..5], "squeezed onto one line");
        assert_eq!(wrapped.widths, [7; 5]);
        let two = FigureColumns::new(24, 15, &[8; 5], 30);
        assert_eq!(two.wraps, [0..4, 4..5]);
        let lines = two.lines(
            Vec::new(),
            vec![("x".into(), ratatui::style::Style::default()); 5],
            30,
        );
        assert_eq!(lines.len(), 3, "the lead line, then two figure lines");
        for line in &lines[1..] {
            assert_eq!(crate::ui::spans_width(&line.spans), 30, "right-aligned");
        }
    }

    // Rows of more than one line page whole: the start stops where the last
    // page is full, and only rows that fit count as shown.
    #[test]
    fn a_page_of_multi_line_rows_ends_full() {
        let rows: Vec<Vec<Line<'static>>> = [1, 2, 2, 1, 2]
            .iter()
            .map(|n| vec![Line::from("x"); *n])
            .collect();
        let p = super::page(&rows, 0, 4);
        assert_eq!((p.start, p.shown, p.more), (0, 2, true));
        let p = super::page(&rows, 9, 4);
        assert_eq!((p.start, p.shown, p.more), (3, 2, false), "pulled back");
        let p = super::page(&rows, 1, 3);
        assert_eq!((p.start, p.shown), (1, 1));
    }

    // A shorter popup gives up the grid first, then the detail's spacer and
    // trend, then the detail; the table always keeps a row and every line fits.
    #[test]
    fn the_models_layout_sheds_the_grid_before_the_table() {
        let detail = 5;
        let full = super::models_layout(40, detail);
        assert!(full.grid && full.detail == detail);
        for h in 1..40 {
            let l = super::models_layout(h, detail);
            let used = if l.grid { super::MODELS_HEADER_ROWS } else { 0 } + 1 + l.detail + l.rows;
            assert!(l.rows >= 1, "{h}");
            assert!(used <= h.max(2), "{h}: {used} lines for {h}");
            assert!(l.detail == 0 || l.detail >= 3, "{h}: a stub detail");
            if l.grid {
                assert!(l.rows >= super::MODEL_MIN_ROWS, "{h}: grid kept over rows");
            }
        }
        let short = super::models_layout(12, detail);
        assert!(
            !short.grid && short.rows >= super::MODEL_MIN_ROWS,
            "{}",
            short.rows
        );
    }

    // An unknown extension reads `.ext` in the panel as in its detail, and the
    // recent sort still finds when it was last used.
    #[test]
    fn an_unknown_extension_reads_with_its_dot_and_sorts_by_last_use() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let mut recent = make_session("p", None, None);
        recent.day_extension_usage.insert("zzq".to_string(), 1);
        let mut older = make_session("p", None, None);
        older.file_path = std::path::PathBuf::from("/t/older.jsonl");
        older.day_language_usage.insert("Rust".to_string(), 50);
        let mut state = make_test_app_state(vec![
            make_daily_group(today, vec![recent]),
            make_daily_group(today - chrono::Duration::days(5), vec![older]),
        ]);
        state.stats.extension_usage.insert("zzq".to_string(), 1);
        state.stats.language_usage.insert("Rust".to_string(), 50);
        state.dashboard_languages_sort = crate::RankSort::Recency;
        let rows = super::language_rows(&state);
        assert_eq!(rows[0].0, ".zzq", "{rows:?}");
        assert_eq!(rows[1].0, "Rust");
    }

    // A narrow popup drops the rightmost columns, keeping name and tokens.
    #[test]
    fn the_model_table_drops_columns_from_the_right_when_narrow() {
        use super::ModelCol;
        assert_eq!(super::model_columns(200), ModelCol::ALL.to_vec());
        let narrow = super::model_columns(60);
        assert!(narrow.len() < ModelCol::ALL.len());
        assert_eq!(narrow[..2], [ModelCol::Tokens, ModelCol::TokenShare]);
        assert!(!narrow.contains(&ModelCol::LastUsed));
        let used = 3 + super::MODEL_NAME_W + narrow.iter().map(|c| c.width()).sum::<usize>();
        assert!(used <= 60, "{used}");
    }

    use super::month_divider_row;
    use super::{cost_caption_spans, eco_top_row};
    use ratatui::text::Line;

    fn w(t: &str) -> usize {
        unicode_width::UnicodeWidthStr::width(t)
    }

    // Composition is a pure function of (data, max_width), so every width the
    // TUI can be resized to is reachable from a unit test. Rendering cannot
    // check this: ratatui clips at draw time, so an over-wide line and a
    // correctly-fitted one leave the same buffer.

    #[test]
    fn eco_top_row_never_exceeds_max_width() {
        // Names span single-width, double-width, and over-long, since the row
        // shortens by display width rather than by character count.
        let names = ["Read", "Bash", "ツール名", "a-very-long-tool-name", "絵🎯"];
        for max_width in 0..=240usize {
            for n in 0..=names.len() {
                for count in [0u64, 7, 999, 12_345, 9_876_543] {
                    let tools: Vec<(&str, usize)> =
                        names[..n].iter().map(|s| (*s, count as usize)).collect();
                    let row = eco_top_row(&tools, max_width);
                    assert!(
                        w(&row) <= max_width.max(w(" Top:")),
                        "max_width={max_width} n={n} count={count} → width {} : {row:?}",
                        w(&row)
                    );
                }
            }
        }
    }

    // The row budgets each name in columns. Truncating by character count
    // instead lets a double-width name take twice its share and squeeze the
    // counts out of a line that still measures as fitting.
    #[test]
    fn eco_top_row_bounds_each_name_by_display_width() {
        const NAME_WIDTH: usize = 10;
        let bound = w(" Top:") + 1 + NAME_WIDTH + 1 + 1;
        for name in [
            "ツール名前が長い場合です",
            "aaaaaaaaaaaaaaaaaaaaaa",
            "🎯🎯🎯🎯🎯🎯🎯🎯",
        ] {
            let row = eco_top_row(&[(name, 1)], 200);
            assert!(w(&row) <= bound, "{name}: {row:?} → width {}", w(&row));
        }
    }

    #[test]
    fn eco_top_row_adds_entries_as_width_grows() {
        let tools = [("Read", 100usize), ("Bash", 90), ("Edit", 80)];
        let mut prev = 0usize;
        for max_width in 0..=80usize {
            let n = eco_top_row(&tools, max_width).matches('·').count();
            assert!(n >= prev, "entry count dropped at max_width={max_width}");
            prev = n;
        }
        assert!(eco_top_row(&tools, 80).contains("Edit"));
    }

    // The gap variant's width depends on its digit count, so the two captions
    // cannot share one column threshold.
    #[test]
    fn cost_caption_picks_a_form_that_fits() {
        for gap_count in [0usize, 1, 9, 10, 99, 100, 12_345] {
            for card_width in 0..=60usize {
                let long = cost_caption_spans(gap_count, true);
                let chosen = if super::super::spans_width(&long) > card_width {
                    cost_caption_spans(gap_count, false)
                } else {
                    long
                };
                let short_w = super::super::spans_width(&cost_caption_spans(gap_count, false));
                let chosen_w = super::super::spans_width(&chosen);
                assert!(
                    chosen_w <= card_width || chosen_w == short_w,
                    "gap={gap_count} card_width={card_width} → {chosen_w}"
                );
            }
        }
    }

    #[test]
    fn cost_caption_short_form_is_never_wider_than_long() {
        for gap_count in [0usize, 1, 99, 100, 12_345] {
            assert!(
                super::super::spans_width(&cost_caption_spans(gap_count, false))
                    <= super::super::spans_width(&cost_caption_spans(gap_count, true)),
                "gap={gap_count}"
            );
        }
    }

    fn line_text(line: &Line<'static>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn divider_formats_year_month_days_cost_tokens_avg() {
        let lines = month_divider_row(2026, 5, 3, 706.0, (2_240_000, 90_000_000), 80);
        assert_eq!(lines.len(), 1);
        let text = line_text(&lines[0]);
        assert!(text.contains("26-05"), "expected YY-MM, got: {text}");
        assert!(text.contains("3d"), "expected 3d, got: {text}");
        assert!(text.contains("$706"));
        assert!(text.contains("2.24M work · 90.0M total"), "got: {text}");
        // 706 / 3 = 235.33 → ${:.0} → 235
        assert!(text.contains("avg $235/active day"), "got: {text}");
    }

    // A label too wide for the popup breaks between its items: every figure
    // stays whole on one line, and no line is clipped.
    #[test]
    fn a_wide_divider_wraps_without_dropping_a_figure() {
        let lines = month_divider_row(2026, 5, 31, 38_000.0, (247_000_000, 66_000_000_000), 36);
        assert!(lines.len() > 1);
        for line in &lines {
            let w = unicode_width::UnicodeWidthStr::width(line_text(line).as_str());
            assert!(w <= 36, "clipped: {w} > 36");
        }
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        for figure in [
            "26-05",
            "31d",
            "247M work",
            "66.0B total",
            "avg $1226/active day",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(figure)),
                "{figure} not whole on a line: {texts:?}"
            );
        }
    }

    #[test]
    fn divider_handles_zero_days_without_div_by_zero() {
        let lines = month_divider_row(2026, 5, 0, 0.0, (0, 0), 80);
        let text = line_text(&lines[0]);
        assert!(text.contains("0d"));
        assert!(text.contains("avg $0/active day"));
    }

    #[test]
    fn divider_clamps_negative_cost_to_zero() {
        let lines = month_divider_row(2026, 5, 1, -50.0, (1000, 1000), 80);
        let text = line_text(&lines[0]);
        assert!(
            text.contains("$0"),
            "negative cost should clamp to 0, got: {text}"
        );
    }

    #[test]
    fn detail_dates_lists_active_only_by_default_and_fills_gaps_when_toggled() {
        use crate::test_helpers::helpers::make_test_app_state;
        use chrono::NaiveDate;

        let d = |day| NaiveDate::from_ymd_opt(2026, 1, day).unwrap(); // lint-ok: date-literal
        let mut state = make_test_app_state(vec![]);
        // Newest-first active set with a 2-day interior gap (Jan 10, Jan 7).
        state.daily_costs = vec![(d(10), 5.0), (d(7), 3.0)];

        state.show_empty_days = false;
        assert_eq!(super::detail_dates(&state, d(10)), vec![d(10), d(7)]);

        // Dense fill spans oldest active → today, newest-first, gaps included.
        state.show_empty_days = true;
        assert_eq!(
            super::detail_dates(&state, d(10)),
            vec![d(10), d(9), d(8), d(7)]
        );
        // Today past the newest active date → trailing idle days reach the present.
        assert_eq!(
            super::detail_dates(&state, d(12)),
            vec![d(12), d(11), d(10), d(9), d(8), d(7)]
        );
    }

    // The bound counts heatmap columns, the unit the detail hands back: a
    // Saturday ten days before a Tuesday is two columns back, not one.
    #[test]
    fn the_heatmap_reaches_back_to_the_column_of_the_oldest_day() {
        use crate::test_helpers::helpers::{make_daily_group, make_test_app_state};
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 8).unwrap(); // lint-ok: date-literal
        let oldest = today - chrono::Duration::days(10);
        let state = make_test_app_state(vec![make_daily_group(oldest, Vec::new())]);
        assert_eq!(super::heatmap_max_weeks_back(&state, today), 2);
        assert_eq!(super::weeks_back_to(today, oldest), 2);
        let empty = make_test_app_state(Vec::new());
        assert_eq!(super::heatmap_max_weeks_back(&empty, today), 0);
    }

    #[test]
    fn weekly_activity_buckets_by_iso_week_newest_first() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        use chrono::NaiveDate;

        // Fixed Monday + 4 days spanning two ISO weeks. Aggregation is a
        // pure function of `state.daily_groups`, so the reference date is
        // immaterial — pick one for determinism.
        let prev_mon = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(); // lint-ok: date-literal
        let prev_w_a = prev_mon;
        let prev_w_b = prev_mon + chrono::Duration::days(1);
        let this_mon = prev_mon + chrono::Duration::days(7);
        let this_w_a = this_mon;
        let this_w_b = this_mon + chrono::Duration::days(2);

        let mk = |date, tokens: u64| {
            make_daily_group(
                date,
                vec![make_session_with_tokens("p", tokens, 0, "claude-opus")],
            )
        };
        let mut state = make_test_app_state(vec![
            mk(prev_w_a, 100),
            mk(prev_w_b, 200),
            mk(this_w_a, 1000),
            mk(this_w_b, 500),
        ]);
        state.daily_costs = vec![
            (prev_w_a, 1.0),
            (prev_w_b, 2.0),
            (this_w_a, 10.0),
            (this_w_b, 5.0),
        ];

        let weeks = super::weekly_activity(&state);
        assert_eq!(weeks.len(), 2, "two ISO weeks expected");
        assert_eq!(weeks[0].tokens, 1500, "newer week first");
        assert!((weeks[0].cost - 15.0).abs() < 1e-9);
        assert_eq!(weeks[0].active_days, 2);
        assert_eq!(weeks[1].tokens, 300);
        assert!((weeks[1].cost - 3.0).abs() < 1e-9);
        assert_eq!(weeks[1].active_days, 2);
        assert_ne!(weeks[0].label, weeks[1].label);
    }
}
