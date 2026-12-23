mod charts;
mod chrome;
mod conversation;
mod daily;
pub(crate) mod dashboard;
mod highlight;
mod insights;
mod live;
mod pane_search;
mod popups;
mod responsive;
mod session_detail;
use crate::infrastructure::live_sessions::LiveTier;
pub use crate::text::{TextSegment, parse_text_with_code_blocks};
pub(crate) use crate::text::{format_cost, shorten_project};
use crate::view_model::live::live_session_last_activity;
use charts::*;
use chrome::{draw_header, draw_retention_warning, draw_tabs, tab_bar_height};
use conversation::{draw_conversation_pane, draw_split_session_list, stacked_conversation_layout};
use daily::{draw_daily, draw_day_activity_popup};
pub(crate) use highlight::*;
use live::draw_live;
use pane_search::*;
use popups::{
    draw_filter_popup, draw_help_popup, draw_project_detail_popup, draw_project_popup,
    draw_search_popup, draw_summary, draw_title_edit_popup,
};
use session_detail::draw_detail_popup;

use std::sync::OnceLock;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;

use crate::aggregator::{CostCalculator, SessionInfo};
use crate::{AppState, Tab};

pub mod theme {
    use ratatui::style::Color;

    // Base: Terracotta orange
    pub const PRIMARY: Color = Color::Rgb(218, 119, 86);
    // Sage green (warm)
    pub const SUCCESS: Color = Color::Rgb(130, 166, 110);
    // Amber gold
    pub const WARNING: Color = Color::Rgb(210, 160, 70);
    // Terracotta red — moderate band; DANGER deepens just enough to read
    // as a distinct tier without going so dark it's hard to scan.
    pub const ERROR: Color = Color::Rgb(220, 110, 90);
    pub const DANGER: Color = Color::Rgb(180, 65, 70);
    // Bright pink-magenta — reserved for cost tiers above DANGER so
    // heavy-usage days stay visually distinct from merely-bad ones. A
    // darker variant gets lost against dark themes; this lighter mix
    // lifts above the surrounding rows.
    pub const CRITICAL: Color = Color::Rgb(220, 120, 175);
    // Teal accent (complement)
    pub const ACCENT: Color = Color::Rgb(86, 165, 180);

    // Neutral tones
    pub const WARM: Color = Color::Rgb(175, 145, 125);
    /// Barely above the background: fills, empty-state filler, decoration,
    /// and shortcut / rank digits kept quiet on purpose. Never for text that
    /// is meant to be read.
    pub const FAINT: Color = Color::Rgb(55, 50, 48);
    pub const BORDER: Color = Color::Rgb(90, 85, 80);
    pub const SEPARATOR: Color = Color::Rgb(60, 55, 50);
    pub const TEXT_BRIGHT: Color = Color::Rgb(240, 235, 230);
    pub const TEXT_DARK: Color = Color::Rgb(30, 28, 26);

    // Text grays stay private: two grays a few points apart read as one, so
    // picking by shade forks the same role across screens. Callers pick the
    // role below; a new role gets a name here, not a new gray.
    const GRAY_META: Color = Color::Rgb(125, 120, 115);
    const GRAY_LABEL: Color = Color::Rgb(140, 130, 120);
    const GRAY_VALUE: Color = Color::Rgb(168, 154, 140);

    /// Clock times, dates, durations and "N ago".
    pub const TIME: Color = GRAY_META;
    /// The `Mon` of a dated row (`dated_spans`): one step off the date gray,
    /// enough to find each week without pulling the eye.
    pub const WEEK_START: Color = GRAY_VALUE;
    /// A time inside the last few minutes.
    pub const TIME_RECENT: Color = ACCENT;
    pub const TOKENS: Color = PRIMARY;
    /// A grand total, month-to-date or forecast (`cost_total_style`).
    pub const COST_TOTAL: Color = WARM;
    pub const PROJECT: Color = WARM;
    pub const SESSION_ID: Color = GRAY_META;
    pub const TITLE: Color = TEXT_BRIGHT;
    /// Quoted message text: last prompt, previews, snippets.
    pub const SNIPPET: Color = GRAY_LABEL;
    /// Counts, percentages and other figures beside the main number.
    pub const META: Color = GRAY_META;
    /// Field names, captions, footer action words, inline hints.
    pub const LABEL: Color = GRAY_LABEL;
    /// A field's value; brighter than its `LABEL`.
    pub const VALUE: Color = GRAY_VALUE;
    /// Section headings inside a popup (caller adds bold).
    pub const HEADER: Color = PRIMARY;
    /// Empty, loading and truncated-content notices.
    pub const PLACEHOLDER: Color = GRAY_LABEL;
    /// A row kept for completeness that must not compete with its neighbours.
    pub const SUBDUED: Color = GRAY_META;
    pub const SELECTED_BG: Color = FAINT;

    // Model colors
    pub const MODEL_OPUS: Color = Color::Rgb(170, 120, 200);
    pub const MODEL_SONNET: Color = Color::Rgb(100, 160, 210);
    pub const MODEL_HAIKU: Color = Color::Rgb(130, 190, 160);
    /// Fable and Mythos, the top tier. Too close to `WARNING` to tell apart in
    /// text, so a missing price marks the cost and never recolors the name.
    pub const MODEL_FABLE: Color = Color::Rgb(240, 205, 110);

    // Special elements
    pub const BRANCH: Color = Color::Rgb(120, 140, 170);
    pub const LINK: Color = Color::Rgb(100, 140, 180);
    pub const THINKING: Color = Color::Rgb(140, 125, 165);
    pub const SEARCH_MATCH: Color = Color::Rgb(60, 55, 35);
    pub const SEARCH_CURRENT: Color = Color::Rgb(130, 110, 70);
    pub const SELECTION: Color = Color::Rgb(60, 60, 120);

    // Heatmap (terracotta gradient)
    pub const HEATMAP_EMPTY: Color = Color::Rgb(35, 32, 30);
    pub const HEATMAP_LOW: Color = Color::Rgb(80, 55, 45);
    pub const HEATMAP_MID: Color = Color::Rgb(140, 85, 65);
    pub const HEATMAP_HIGH: Color = Color::Rgb(200, 110, 80);

    // Ecosystem category palette — single source of truth across all
    // surfaces (Dashboard preview, popup tabs/body, Insights, Daily).
    // Use these aliases, not the raw SUCCESS/WARNING/... names.
    // Tools = BUILTIN (the umbrella's dominant content); MCP keeps its
    // distinct ACCENT hue for sub-row differentiation.
    pub const CAT_TOOLS: Color = SUCCESS;
    pub const CAT_BUILTIN: Color = SUCCESS;
    pub const CAT_MCP: Color = ACCENT;
    pub const CAT_SKILLS: Color = WARNING;
    pub const CAT_COMMANDS: Color = GRAY_VALUE;
    pub const CAT_SUBAGENTS: Color = LINK;

    // PRIMARY color base values for dynamic intensity
    pub const PRIMARY_R: f64 = 218.0;
    pub const PRIMARY_G: f64 = 119.0;
    pub const PRIMARY_B: f64 = 86.0;

    pub fn primary_with_intensity(intensity: f64) -> Color {
        Color::Rgb(
            // lint-ok: raw-rgb — palette constructor
            (PRIMARY_R * intensity) as u8,
            (PRIMARY_G * intensity) as u8,
            (PRIMARY_B * intensity) as u8,
        )
    }

    /// `(base, per-channel range)` for the intensity ramps behind category
    /// bar charts: `ramp_color` = base + range × intensity per channel.
    /// Defined here so a panel's bar hue can't fork from its popup twin.
    pub type Ramp = ((f64, f64, f64), (f64, f64, f64));
    pub const RAMP_PURPLE: Ramp = ((140.0, 100.0, 180.0), (78.0, 68.0, 75.0));
    pub const RAMP_BLUE: Ramp = ((100.0, 140.0, 200.0), (118.0, 78.0, 55.0));
    pub const RAMP_DEEP_TEAL: Ramp = ((40.0, 80.0, 90.0), (46.0, 85.0, 90.0));
    pub const RAMP_TEAL: Ramp = ((80.0, 160.0, 180.0), (100.0, 58.0, 75.0));
    pub const RAMP_OLIVE: Ramp = ((150.0, 180.0, 100.0), (68.0, 38.0, 55.0));

    pub fn ramp_color(ramp: Ramp, intensity: f64) -> Color {
        let ((br, bg, bb), (rr, rg, rb)) = ramp;
        Color::Rgb(
            // lint-ok: raw-rgb — the one constructor the ramps flow through
            (br + rr * intensity) as u8,
            (bg + rg * intensity) as u8,
            (bb + rb * intensity) as u8,
        )
    }

    /// A bar's fill ratio (0.0-1.0) to `primary_with_intensity` input: floors
    /// at 0.3 so a bar with little relative weight still reads as colored
    /// rather than near-black, and caps at 1.0 for `ratio` > 1 (a value
    /// exceeding its own max, e.g. a live total ticking past a cached peak).
    pub fn bar_intensity(ratio: f64) -> f64 {
        (ratio * 0.7 + 0.3).min(1.0) // lint #46: the one sanctioned site
    }
}

/// Canonical color for any tool key, dispatched on category. Use this in
/// every Ecosystem rendering site (popup body, Top tools, Daily breakdown,
/// preview Tier 2) so colors stay in lockstep across views.
pub fn tool_category_color(name: &str) -> ratatui::style::Color {
    use crate::aggregator::{ToolCategory, classify_tool};
    match classify_tool(name) {
        ToolCategory::BuiltIn => theme::CAT_BUILTIN,
        ToolCategory::Mcp { .. } => theme::CAT_MCP,
        ToolCategory::Skill { .. } => theme::CAT_SKILLS,
        ToolCategory::Command { .. } => theme::CAT_COMMANDS,
        ToolCategory::Agent { .. } => theme::CAT_SUBAGENTS,
    }
}

#[derive(Clone)]
pub enum BreakdownItem {
    Project(String, u64, f64),
    Model(String, u64, f64),
    Tool(String, usize, f64),
}

/// Truncate so the result fits within `max_width` columns, appending `…`
/// when truncation occurred. Returns the original string when it already
/// fits. `max_width` < 1 produces an empty string.
pub use crate::text::truncate_with_ellipsis;

/// Split `text` into spans, styling case-insensitive occurrences of any
/// query term with `hit` and the rest with `base`, so a search snippet
/// shows at a glance WHY it matched. Lowercasing can change byte lengths
/// outside ASCII, so matches are found in a per-char lowercase buffer and
/// mapped back to original offsets — snippets routinely carry `—` / CJK.
fn highlight_terms(text: &str, query: &str, base: Style, hit: Style) -> Vec<Span<'static>> {
    let terms: Vec<String> = query
        .split_whitespace()
        .filter(|t| t.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect();
    if terms.is_empty() {
        return vec![Span::styled(text.to_string(), base)];
    }

    // Lowercase buffer + byte map: `starts[i]` = original byte offset of the
    // char that produced lower byte `i`, `ends[i]` = that char's end offset.
    let mut lower = String::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut ends: Vec<usize> = Vec::new();
    for (pos, ch) in text.char_indices() {
        let end = pos + ch.len_utf8();
        for lc in ch.to_lowercase() {
            let from = lower.len();
            lower.push(lc);
            for _ in from..lower.len() {
                starts.push(pos);
                ends.push(end);
            }
        }
    }

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur = 0usize; // original-text byte offset
    let mut lcur = 0usize; // lower-buffer byte offset
    while lcur < lower.len() {
        let next = terms
            .iter()
            .filter_map(|t| {
                lower[lcur..]
                    .find(t.as_str())
                    .map(|off| (lcur + off, t.len()))
            })
            .min_by_key(|&(s, _)| s);
        match next {
            Some((ls, llen)) => {
                let (os, oe) = (starts[ls], ends[ls + llen - 1]);
                if os > cur {
                    spans.push(Span::styled(text[cur..os].to_string(), base));
                }
                spans.push(Span::styled(text[os..oe].to_string(), hit));
                cur = oe;
                // Advance the lower cursor past every lower byte produced by
                // the matched chars (a char's lowercase can span several).
                lcur = starts.partition_point(|&s| s < oe);
            }
            None => break,
        }
    }
    if cur < text.len() {
        spans.push(Span::styled(text[cur..].to_string(), base));
    }
    spans
}

pub(crate) use crate::aggregator::{
    aggregate_monthly_costs, aggregate_monthly_tokens, aggregate_weekday_avg,
};

/// Whether any session matching `pick` used a model without a price — the
/// figure summed over them is then a lower bound and must carry the mark.
pub(crate) fn any_unpriced(
    groups: &[crate::aggregator::DailyGroup],
    pick: impl Fn(&crate::aggregator::DailyGroup, &SessionInfo) -> bool,
) -> bool {
    let calculator = crate::aggregator::CostCalculator::global();
    groups
        .iter()
        .flat_map(|g| g.sessions.iter().map(move |s| (g, s)))
        .any(|(g, s)| pick(g, s) && s.has_unpriced_model(calculator))
}

/// [`any_unpriced`] over one `"YYYY-MM"` month.
pub(crate) fn month_unpriced(groups: &[crate::aggregator::DailyGroup], key: &str) -> bool {
    use chrono::Datelike;
    let Some((y, m)) = key
        .split_once('-')
        .and_then(|(y, m)| Some((y.parse::<i32>().ok()?, m.parse::<u32>().ok()?)))
    else {
        return false;
    };
    any_unpriced(groups, |g, _| g.date.year() == y && g.date.month() == m)
}

/// Cost colors live in one module so the per-day tier scale can't be called
/// bare: an unpriced figure has to be marked, and a multi-day sum has to use
/// the total color instead of tiers it always tops.
mod cost_color {
    use super::{Modifier, Style, theme};

    /// Five tiers tuned for one day's or one session's spend.
    fn tier(cost: f64) -> Style {
        let c = cost.max(0.0);
        let color = if c > 300.0 {
            theme::CRITICAL
        } else if c > 100.0 {
            theme::DANGER
        } else if c > 60.0 {
            theme::ERROR
        } else if c > 20.0 {
            theme::WARNING
        } else {
            theme::SUCCESS
        };
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }

    /// Style companion to [`super::format_cost_marked`]: unknown-pricing
    /// figures render in the warning color instead of the tier scale, which
    /// would paint a fake zero as cheap green.
    pub(crate) fn cost_style_marked(cost: f64, unpriced: bool) -> Style {
        if unpriced {
            Style::default().fg(theme::WARNING)
        } else {
            tier(cost)
        }
    }

    /// A grand total, month-to-date or forecast figure.
    pub(crate) fn cost_total_style(unpriced: bool) -> Style {
        let color = if unpriced {
            theme::WARNING
        } else {
            theme::COST_TOTAL
        };
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }

    #[cfg(test)]
    pub(super) fn cost_style(cost: f64) -> Style {
        tier(cost)
    }
}
#[cfg(test)]
use cost_color::cost_style;
pub(crate) use cost_color::{cost_style_marked, cost_total_style};

/// Cost display that surfaces unknown pricing instead of a silent $0: "$?"
/// when the whole figure is unknown, `format_cost` + "*" when only part of
/// the session's models are priced (the figure is a lower bound). Pair with
/// [`cost_style_marked`] so the mark also reads as a warning.
pub(crate) fn format_cost_marked(cost: f64, unpriced: bool, precision: usize) -> String {
    if !unpriced {
        return format_cost(cost, precision);
    }
    if cost == 0.0 {
        "$?".to_string()
    } else {
        format!("{}*", format_cost(cost, precision))
    }
}

/// Bottom bar for a tab, one line or two. A blocking popup owns every key,
/// so its bar shows only `Esc`. Hints that do not fit `width` carry on to a
/// second line, and only past that drop from the right, so a narrow terminal
/// never cuts one mid-word; the first two always stay.
pub(crate) fn tab_help_lines(
    state: &AppState,
    width: u16,
    pairs: &[(&str, &str)],
) -> Vec<Line<'static>> {
    // Search mode lives outside `ActivePopup`, so the blocking check below
    // cannot see it — yet every printable key goes into the query, which makes
    // a tab's own bar the most misleading thing on screen.
    if state.search_mode {
        return vec![help_bar(&[
            ("Enter", "open"),
            ("↑↓", "results"),
            ("Esc", "close"),
        ])];
    }
    if crate::has_blocking_popup(state) {
        return vec![help_bar(&[("Esc", "close")])];
    }
    let fitting = |pairs: &[(&str, &str)], least: usize| {
        let mut keep = pairs.len();
        while keep > least && help_bar(&pairs[..keep]).width() > usize::from(width) {
            keep -= 1;
        }
        keep
    };
    let first = fitting(pairs, 2.min(pairs.len()));
    let mut lines = vec![help_bar(&pairs[..first])];
    let rest = &pairs[first..];
    if !rest.is_empty() {
        lines.push(help_bar(&rest[..fitting(rest, 1)]));
    }
    lines
}

/// Rows a tab's bottom bar takes at `width`.
pub(crate) fn tab_help_height(state: &AppState, width: u16, pairs: &[(&str, &str)]) -> u16 {
    tab_help_lines(state, width, pairs).len() as u16
}

/// Draw a tab's bottom bar into `rect` and make each hint on it clickable.
pub(crate) fn draw_tab_help_bar(
    frame: &mut Frame,
    state: &mut AppState,
    rect: Rect,
    pairs: &[(&str, &str)],
) {
    for (i, line) in tab_help_lines(state, rect.width, pairs)
        .into_iter()
        .enumerate()
    {
        let row = Rect::new(rect.x, rect.y + i as u16, rect.width, 1);
        if row.y >= rect.bottom() {
            break;
        }
        record_hint_areas(&mut state.layout, row, &line);
        frame.render_widget(Paragraph::new(line), row);
    }
}

/// Bottom help bar from `(key, action)` pairs, in the documented format:
/// `key:action`, single-space separator, leading space on the first key, no
/// trailing space after the last action (the canonical footer format).
/// Every tab's bar routes through here so a new keybind can't pick up a
/// per-tab styling or spacing variant.
pub(crate) fn help_bar(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::with_capacity(pairs.len() * 2);
    for (i, (key, action)) in pairs.iter().enumerate() {
        let key_txt = if i == 0 {
            format!(" {key}")
        } else {
            (*key).to_string()
        };
        let action_txt = if i + 1 == pairs.len() {
            format!(":{action}")
        } else {
            format!(":{action} ")
        };
        spans.push(Span::styled(key_txt, Style::default().fg(theme::PRIMARY)));
        spans.push(Span::styled(action_txt, Style::default().fg(theme::LABEL)));
    }
    Line::from(spans)
}

/// Popup bottom-border hints: `key: action`, two spaces apart, padded by a
/// space at each end. Built as alternating key / action spans, the shape
/// [`record_hint_areas`] measures, so every hint is clickable.
pub(crate) fn popup_footer(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::with_capacity(pairs.len() * 2);
    for (i, (key, action)) in pairs.iter().enumerate() {
        let lead = if i == 0 { " " } else { "  " };
        let tail = if i + 1 == pairs.len() { " " } else { "" };
        spans.push(Span::styled(
            format!("{lead}{key}"),
            Style::default().fg(theme::PRIMARY),
        ));
        spans.push(Span::styled(
            format!(": {action}{tail}"),
            Style::default().fg(theme::LABEL),
        ));
    }
    Line::from(spans)
}

/// [`popup_footer`] of as many leading `pairs` as fit a border `width` wide
/// beside `tail` (a scroll indicator, a position chip). A hint drops whole,
/// never cut: the tab bar keeps `Esc:close` on screen while a popup is up.
pub(crate) fn fit_footer(
    pairs: &[(&str, &str)],
    tail: Vec<Span<'static>>,
    width: u16,
) -> Line<'static> {
    let room = usize::from(width.saturating_sub(2));
    let tail_w = spans_width(&tail);
    let mut keep = pairs.len();
    while keep > 1 && popup_footer(&pairs[..keep]).width() + tail_w > room {
        keep -= 1;
    }
    let mut line = popup_footer(&pairs[..keep]);
    line.spans.extend(tail);
    fit_title(line, width)
}

/// [`fit_footer`] for the bottom border of `popup`, its hints made
/// clickable; `tail` holds no hints.
pub(crate) fn popup_hints(
    layout: &mut crate::LayoutAreas,
    popup: Rect,
    pairs: &[(&str, &str)],
    tail: Vec<Span<'static>>,
) -> Line<'static> {
    let tail_len = tail.len();
    let line = fit_footer(pairs, tail, popup.width);
    let hints = line.spans.len().saturating_sub(tail_len) & !1;
    record_hint_areas(
        layout,
        bottom_border(popup),
        &Line::from(line.spans[..hints].to_vec()),
    );
    line
}

/// Rows one search result takes in a results area `width` wide: a narrow one
/// gives `project#branch · date` its own row, so the title keeps the width.
fn search_item_height(width: u16) -> usize {
    if width < SEARCH_STACK_BELOW { 3 } else { 2 }
}

/// Below this width a title beside its `project#branch · date` gets too few
/// columns to read.
const SEARCH_STACK_BELOW: u16 = 64;

/// The row a block's `title_bottom` is drawn on, inside the corners.
pub(crate) fn bottom_border(r: Rect) -> Rect {
    Rect::new(
        r.x + 1,
        r.y + r.height.saturating_sub(1),
        r.width.saturating_sub(2),
        1,
    )
}

/// The keys a hint label stands for. A paired label (`←→`, `H/L`, `o/c`)
/// yields both, its left half pressing the first; a range (`1-4`) or an
/// unknown label yields none and stays unclickable.
pub(crate) fn hint_keys(label: &str) -> Vec<crossterm::event::KeyEvent> {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let one = |s: &str| -> Option<KeyEvent> {
        let code = match s {
            "Enter" => KeyCode::Enter,
            "Esc" => KeyCode::Esc,
            "Space" | "Sp" => KeyCode::Char(' '),
            "Tab" => KeyCode::Tab,
            "⇧Tab" | "S-Tab" => KeyCode::BackTab,
            "⇧Enter" => return Some(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
            "←" => KeyCode::Left,
            "→" => KeyCode::Right,
            "↑" => KeyCode::Up,
            "↓" => KeyCode::Down,
            "PgUp" => KeyCode::PageUp,
            "PgDn" => KeyCode::PageDown,
            _ if s.starts_with('^') && s.chars().count() == 2 => {
                let c = s.chars().nth(1)?.to_ascii_lowercase();
                return Some(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
            }
            _ if s.chars().count() == 1 => KeyCode::Char(s.chars().next()?),
            _ => return None,
        };
        Some(KeyEvent::from(code))
    };
    let parts: Vec<&str> = match label {
        "/" => vec!["/"],
        "←→" => vec!["←", "→"],
        "↑↓" => vec!["↑", "↓"],
        _ => label.split('/').collect(),
    };
    let keys: Vec<KeyEvent> = parts.iter().filter_map(|p| one(p)).collect();
    if keys.len() == parts.len() {
        keys
    } else {
        Vec::new()
    }
}

/// Record a click area per hint of `line`, drawn left-aligned at `rect`.
/// `line` alternates key and action spans (`help_bar` / `popup_footer`); a
/// hint the rect clips is left out, as it is not fully on screen.
pub(crate) fn record_hint_areas(layout: &mut crate::LayoutAreas, rect: Rect, line: &Line) {
    let mut x = rect.x;
    for pair in line.spans.chunks(2) {
        let [key, action] = pair else { break };
        let w = (key.width() + action.width()) as u16;
        if x + w > rect.x + rect.width {
            break;
        }
        let keys = hint_keys(key.content.trim());
        let part = w / (keys.len().max(1) as u16);
        for (i, k) in keys.iter().enumerate() {
            let start = x + part * i as u16;
            let width = if i + 1 == keys.len() {
                x + w - start
            } else {
                part
            };
            layout
                .hint_areas
                .push((Rect::new(start, rect.y, width, 1), *k));
        }
        x += w;
    }
}

/// `line` cut to the border of a block `block_width` wide, ending in `…`:
/// the renderer clips a longer title at the corner without a mark.
pub(crate) fn fit_title<'a>(line: impl Into<Line<'a>>, block_width: u16) -> Line<'a> {
    let line = line.into();
    let room = usize::from(block_width.saturating_sub(2));
    if spans_width(&line.spans) <= room {
        return line;
    }
    let mut out = Vec::new();
    let mut used = 0;
    for span in line.spans {
        let w = span.width();
        if used + w < room {
            used += w;
            out.push(span);
            continue;
        }
        let cut = crate::text::truncate_with_ellipsis(&span.content, room - used);
        out.push(Span::styled(cut, span.style));
        break;
    }
    Line::from(out)
}

/// The key of the hint under `(col, row)`, if any.
pub(crate) fn hint_at(
    layout: &crate::LayoutAreas,
    col: u16,
    row: u16,
) -> Option<crossterm::event::KeyEvent> {
    layout
        .hint_areas
        .iter()
        .find(|(r, _)| r.contains(ratatui::layout::Position::new(col, row)))
        .map(|(_, k)| *k)
}

/// Standard overlay-popup frame: themed border + bold themed title
/// (single construction site for the popup frame). Callers pass the title
/// with its canonical ` title ` spacing. Popups with non-standard title
/// styling build their own Block; every other overlay popup routes
/// through here so border/title styling can't drift per-site.
pub(super) fn popup_block(title: &str) -> Block<'static> {
    let accent = Style::default().fg(theme::PRIMARY);
    let frame = Block::default().borders(Borders::ALL).border_style(accent);
    frame.title(Span::styled(title.to_owned(), accent.bold()))
}

/// Labelled, since bare figures beside a row's cost and cache mark read as
/// neither. CPU is a share of one core (`—` until measured).
pub(crate) fn usage_label(rss_bytes: u64, cpu_percent: Option<f32>) -> String {
    let cpu = cpu_percent.map_or_else(
        || "—".to_string(),
        |c| crate::text::format_pct_f64(f64::from(c), 100.0),
    );
    format!("mem {} cpu {cpu}", crate::text::format_bytes(rss_bytes))
}

/// `<date> (<weekday>)` for a list of days, the date in `style` and the
/// weekday too, except `Mon` in `WEEK_START` (idle Mondays included), so
/// every week's first day shows whether or not work ran on it.
pub(crate) fn dated_spans(
    date: chrono::NaiveDate,
    date_format: &str,
    style: Style,
) -> [Span<'static>; 3] {
    use chrono::Datelike;
    let weekday = if date.weekday() == chrono::Weekday::Mon {
        style.fg(theme::WEEK_START)
    } else {
        style
    };
    [
        Span::styled(format!("{} (", date.format(date_format)), style),
        Span::styled(date.format("%a").to_string(), weekday),
        Span::styled(")", style),
    ]
}

pub(crate) fn calc_scroll(
    area_height: u16,
    item_count: usize,
    scroll: usize,
    header: u16,
) -> (usize, usize, usize) {
    let visible = area_height.saturating_sub(header) as usize;
    // At least one row deep: with none visible, scroll stays a row index.
    let max_scroll = item_count.saturating_sub(visible.max(1));
    (visible, max_scroll, scroll.min(max_scroll))
}

pub fn model_color(model: &str) -> Color {
    // Call sites pass either the raw id (`claude-opus-5`) or the normalized
    // display name (`Opus 5`) — whichever the surrounding map is keyed by. A
    // case-sensitive match greys out every row on the display-name side.
    let m = model.to_ascii_lowercase();
    if m.contains("opus") {
        theme::MODEL_OPUS
    } else if m.contains("sonnet") {
        theme::MODEL_SONNET
    } else if m.contains("haiku") {
        theme::MODEL_HAIKU
    } else if m.contains("fable") || m.contains("mythos") {
        theme::MODEL_FABLE
    } else {
        theme::LABEL
    }
}

fn draw_scrollbar(frame: &mut Frame, area: Rect, scroll: usize, total: usize, visible: usize) {
    if total <= visible || area.height < 3 {
        return;
    }

    let track_height = area.height.saturating_sub(2) as usize;
    if track_height == 0 {
        return;
    }

    let thumb_size = ((visible as f64 / total as f64) * track_height as f64)
        .ceil()
        .max(1.0) as usize;
    let thumb_size = thumb_size.min(track_height);

    let max_scroll = total.saturating_sub(visible);
    let thumb_pos = if max_scroll > 0 {
        ((scroll as f64 / max_scroll as f64) * (track_height - thumb_size) as f64).round() as usize
    } else {
        0
    };

    let scrollbar_x = area.x + area.width.saturating_sub(1);
    for i in 0..track_height {
        let y = area.y + 1 + i as u16;
        let ch = if i >= thumb_pos && i < thumb_pos + thumb_size {
            "█"
        } else {
            "░"
        };
        let span = Span::styled(ch, Style::default().fg(theme::LABEL));
        frame.render_widget(Paragraph::new(span), Rect::new(scrollbar_x, y, 1, 1));
    }
}

/// Turn counts split by who produced them. Claude Code files every tool
/// result under the user role, so a bare user-message count reads as hundreds
/// of turns for a session of a few dozen prompts.
fn turns_text(prompts: u64, assistant: u64, user_role: u64) -> String {
    format!(
        "you:{prompts}  AI:{assistant}  tool/system:{}",
        user_role.saturating_sub(prompts)
    )
}

/// Display width of a composed span run. Callers that decide layout from the
/// text they just built must measure the built spans, never a second copy of
/// the same literals: two copies drift apart silently.
pub(crate) fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|sp| unicode_width::UnicodeWidthStr::width(sp.content.as_ref()))
        .sum()
}

/// Cold-start file progress for the splash. Occupies a line that is otherwise
/// blank, so showing it costs no height: a taller splash would need the
/// centring block resized with it. Empty until the walk publishes a total.
fn progress_spans(done: usize, total: usize) -> Vec<Span<'static>> {
    if total == 0 {
        return Vec::new();
    }
    vec![Span::styled(
        format!("{done} / {total} files"),
        Style::default().fg(theme::META),
    )]
}

fn truncate_spans(spans: Vec<Span<'static>>, max_width: usize) -> Vec<Span<'static>> {
    use unicode_width::UnicodeWidthChar;
    let mut remaining = max_width;
    let mut result = Vec::new();
    for span in spans {
        if remaining == 0 {
            break;
        }
        let mut width = 0;
        let mut truncated = String::new();
        for ch in span.content.chars() {
            let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
            if width + ch_width > remaining {
                break;
            }
            truncated.push(ch);
            width += ch_width;
        }
        remaining -= width;
        if !truncated.is_empty() {
            result.push(Span::styled(truncated, span.style));
        }
    }
    result
}

/// Columns the loading logo walks across, split between its two sides.
const LOGO_WALK_SPAN: usize = 8;
/// Animation cycle by which every logo character has locked in.
const LOGO_FORMED: usize = 12;
/// Cycles the formed logo walks: whole round trips, so it stops at home.
const LOGO_WALK: std::ops::Range<usize> = 14..112;

/// Where the loading logo stands in its animation `cycle`: the left padding
/// (of [`LOGO_WALK_SPAN`]) and, while it walks, the leg row for this step.
/// It walks sideways once it has fully formed — out, back across, home to the
/// centre — so the glitch-out that follows starts from where it formed.
fn logo_walk(cycle: usize) -> (usize, Option<&'static str>) {
    const LEGS: [&str; 2] = ["  ▘▘ ▝▝  ", "  ▝▝ ▘▘  "];
    let home = LOGO_WALK_SPAN / 2;
    if !LOGO_WALK.contains(&cycle) {
        return (home, None);
    }
    let step = (cycle - LOGO_WALK.start) / 2;
    let reach = home as isize;
    let phase = (step % (4 * home)) as isize;
    let offset = if phase <= reach {
        phase
    } else if phase <= 3 * reach {
        2 * reach - phase
    } else {
        phase - 4 * reach
    };
    ((reach + offset) as usize, Some(LEGS[step % 2]))
}

pub fn draw(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    state.layout.active_popup_area = None;
    state.layout.tools_detail_tab_areas.clear();
    state.layout.tools_panel_category_areas.clear();
    state.layout.mcp_server_row_areas.clear();
    state.layout.project_detail_row_areas.clear();
    state.layout.cursor_row_areas.clear();
    state.layout.hint_areas.clear();
    state.layout.stack_strip.clear();

    let show_warning =
        state.retention_warning.is_some() && !state.retention_warning_dismissed && !state.loading;
    let warning_height = if show_warning { 4 } else { 0 };

    let tabs_height = if state.loading || state.show_conversation {
        1
    } else {
        tab_bar_height(state, area.width)
    };
    let chunks = Layout::vertical([
        Constraint::Length(1),              // Header
        Constraint::Length(warning_height), // Warning banner
        Constraint::Length(tabs_height),    // Tabs [+ chips row]
        Constraint::Min(0),                 // Content
    ])
    .split(area);

    state.layout.popup_body = Rect {
        height: chunks[3].height.saturating_sub(1),
        ..chunks[3]
    };

    // Only the header renders during the initial load; the splash owns the
    // rest. The tab bar is suppressed because Daily / Insights are empty
    // until the parse finishes (a "0 sessions" view reads as real data),
    // and there's nothing to switch to yet.
    draw_header(frame, chunks[0], state);

    if show_warning {
        draw_retention_warning(frame, chunks[1], state);
    }

    if state.loading {
        let f = state.animation_frame;

        // Timing - balanced speed
        let slow = f / 2;

        // Elegant color palette
        let primary = theme::PRIMARY;
        let warm = theme::WARM;
        let dim = theme::LABEL;
        let faint = theme::FAINT;

        // Logo with creative animation. Lines are padded to a common width so
        // `Paragraph::centered()` lines them up at the same column even though
        // the cloud silhouette is asymmetric.
        let logo_lines = [" ▐▛███▜▌ ", "▝▜█████▛▘", "  ▘▘ ▝▝  "];

        // Random fragment characters for the chaos phase
        let fragment_chars = ['░', '▒', '▓', '█', '▄', '▀', '▌', '▐', '▖', '▗', '▘', '▝'];

        // Build logo from random fragments assembling into final form
        // Animation cycle: blank, fragments, lock-in by `LOGO_FORMED`, then the
        // walk (`LOGO_WALK`) and a pause, then the glitch-out from `fade_start`.
        // A cached start finishes in seconds, so the logo forms early.
        let cycle_total = 150;
        let cycle = slow % cycle_total;
        let fade_start = 120;

        let build_logo_line = |line: &str, line_idx: usize| -> Vec<Span> {
            let chars: Vec<char> = line.chars().collect();

            chars
                .iter()
                .enumerate()
                .map(|(i, &c)| {
                    if c == ' ' {
                        return Span::styled(" ", Style::default());
                    }

                    // Pseudo-random seed for this character position
                    let seed = (i * 17 + line_idx * 31 + 7) % 100;
                    // Each character locks in at its own frame before `LOGO_FORMED`.
                    let lock_frame = 4 + seed * (LOGO_FORMED - 4) / 100;

                    // Glitch-out phase (frames 120-150): characters randomly break
                    if cycle >= fade_start {
                        let glitch_progress = (cycle - fade_start) as f32 / 30.0;
                        // Each character breaks at a different time based on seed
                        let break_time = (seed as f32 / 100.0) * 0.8;

                        if glitch_progress < break_time {
                            // Not broken yet - show normally
                            let color = theme::primary_with_intensity(1.0);
                            return Span::styled(c.to_string(), Style::default().fg(color));
                        }

                        // Post-break: progressively corrupt
                        let broken_duration = glitch_progress - break_time;
                        let glitch_state = (slow + i * 29 + line_idx * 41) % 100;

                        if broken_duration > 0.5 {
                            // Fully broken - gone most of the time
                            if glitch_state < 10 {
                                let idx = (slow + i * 11) % fragment_chars.len();
                                let ch = fragment_chars[idx];
                                Span::styled(
                                    ch.to_string(),
                                    Style::default().fg(theme::primary_with_intensity(0.3)),
                                )
                            } else {
                                Span::styled(" ", Style::default())
                            }
                        } else {
                            // Flickering broken state - random fragments + gaps
                            let flicker = glitch_state < 40;
                            if flicker {
                                let idx = (slow + i * 19 + line_idx * 7) % fragment_chars.len();
                                let ch = fragment_chars[idx];
                                let brightness = 0.4 + (glitch_state as f32 / 100.0) * 0.4;
                                Span::styled(
                                    ch.to_string(),
                                    Style::default()
                                        .fg(theme::primary_with_intensity(brightness as f64)),
                                )
                            } else if glitch_state < 70 {
                                Span::styled(" ", Style::default())
                            } else {
                                // Occasional glimpse of original char, dim
                                Span::styled(
                                    c.to_string(),
                                    Style::default().fg(theme::primary_with_intensity(0.5)),
                                )
                            }
                        }
                    } else if cycle >= lock_frame {
                        // Character is locked in - show final form with shimmer
                        let settle_time = cycle - lock_frame;
                        let shimmer = if settle_time < 10 {
                            // Brief bright flash when locking in
                            1.2 - (settle_time as f32 * 0.02)
                        } else {
                            (slow as f32 * 0.15 + i as f32 * 0.5).sin() * 0.15 + 0.85
                        };

                        let color = theme::primary_with_intensity((shimmer as f64).min(1.17));
                        Span::styled(c.to_string(), Style::default().fg(color))
                    } else if cycle >= 2 {
                        // Chaos phase - show random fragments that shift around
                        let chaos_seed = (slow + i * 13 + line_idx * 23) % fragment_chars.len();
                        let fragment = fragment_chars[chaos_seed];

                        // Fragments get brighter as we approach lock-in
                        let proximity = (cycle as f32 / lock_frame as f32).min(1.0);
                        let brightness = 0.3 + proximity * 0.5;

                        // Occasionally flicker to the correct character
                        let flicker = (slow + i * 7).is_multiple_of(12) && proximity > 0.7;
                        let display_char = if flicker { c } else { fragment };

                        let color = theme::primary_with_intensity(brightness as f64);
                        Span::styled(display_char.to_string(), Style::default().fg(color))
                    } else {
                        // Initial blank phase
                        Span::styled(" ", Style::default())
                    }
                })
                .collect()
        };

        let (left, legs) = logo_walk(cycle);
        let pad = |line: &str| {
            format!(
                "{}{line}{}",
                " ".repeat(left),
                " ".repeat(LOGO_WALK_SPAN.saturating_sub(left))
            )
        };
        let logo1_spans = build_logo_line(&pad(logo_lines[0]), 0);
        let logo2_spans = build_logo_line(&pad(logo_lines[1]), 1);
        let logo3_spans = build_logo_line(&pad(legs.unwrap_or(logo_lines[2])), 2);

        // Claude Code style star field with spinner characters
        let star_chars = ['·', '✢', '✳', '✶', '✻', '✽'];
        let make_starfield = |offset: usize| -> Vec<Span> {
            (0..32)
                .map(|i| {
                    let seed = (i * 13 + offset) % 97;
                    let twinkle = (slow + seed) % 48;
                    let (ch, color) = if seed.is_multiple_of(8) {
                        let char_idx = (twinkle / 8) % star_chars.len();
                        match twinkle {
                            0..=7 => (star_chars[char_idx], primary),
                            8..=23 => (star_chars[(char_idx + 1) % star_chars.len()], warm),
                            24..=35 => ('·', dim),
                            _ => (' ', faint),
                        }
                    } else {
                        (' ', faint)
                    };
                    Span::styled(ch.to_string(), Style::default().fg(color))
                })
                .collect()
        };

        // Title with Claude Code style icon and gentle wave
        let icon_frames = ['✻', '✶', '✳', '✢'];
        let icon_idx = (slow / 6) % icon_frames.len();
        let icon = icon_frames[icon_idx];

        let title = "C C S I G H T";
        let mut title_spans: Vec<Span> = vec![Span::styled(
            format!("{icon} "),
            Style::default().fg(primary).add_modifier(Modifier::BOLD),
        )];
        title_spans.extend(title.chars().enumerate().map(|(i, c)| {
            let wave = ((slow as f32 * 0.1 + i as f32 * 0.3).sin() * 15.0 + 15.0) as u8;
            let color = Color::Rgb(150 + wave, 110 + wave / 2, 90 + wave / 3); // lint-ok: raw-rgb — splash wave
            Span::styled(
                c.to_string(),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )
        }));

        // Claude Code style spinner
        let spinner_frames = ['·', '✢', '✳', '✶', '✻', '✽'];
        let spinner_idx = (slow / 4) % spinner_frames.len();

        // Animated spinner with trail effect
        let bar: Vec<Span> = (0..6)
            .map(|i| {
                let frame_idx = (spinner_idx + 6 - i) % spinner_frames.len();
                let intensity = 1.0 - (i as f32 * 0.15);
                let color = theme::primary_with_intensity(intensity as f64);
                Span::styled(
                    format!(" {} ", spinner_frames[frame_idx]),
                    Style::default().fg(color),
                )
            })
            .collect();

        // Status message - creative rotating messages
        let messages = [
            "Deliberating",
            "Reticulating",
            "Vibing",
            "Mulling",
            "Puzzling",
            "Wibbling",
            "Elucidating",
            "Sussing",
            "Concocting",
            "Envisioning",
            "Actualizing",
            "Processing",
            "Channelling",
            "Wrangling",
            "Stewing",
            "Smooshing",
            "Moseying",
            "Germinating",
            "Brewing",
            "Schlepping",
            "Shimmying",
            "Effecting",
        ];
        let msg_idx = (slow / 25) % messages.len();
        let msg = messages[msg_idx];

        // Gentle cursor blink
        let cursor = if (slow / 8).is_multiple_of(2) {
            "▎"
        } else {
            " "
        };

        // Decorative line
        let deco_line: String = (0..28)
            .map(|i| {
                let pos = (slow + i * 2) % 56;
                if pos == i || pos == 56 - i {
                    '─'
                } else {
                    ' '
                }
            })
            .collect();

        // No leading-space prefixes: `Paragraph::centered()` aligns each line
        // to the same horizontal centre. Mixing prefix widths (4 / 6 / 8)
        // shifted the visible content of each line by different amounts, so
        // logo / title / decoration / bar / message ended up on slightly
        // different vertical lines.
        let loading_text = vec![
            Line::from(""),
            Line::from(make_starfield(0)),
            Line::from(""),
            Line::from(""),
            Line::from(logo1_spans),
            Line::from(logo2_spans),
            Line::from(logo3_spans),
            Line::from(""),
            Line::from(title_spans),
            Line::from(""),
            Line::from(Span::styled(deco_line, Style::default().fg(faint))),
            Line::from(""),
            Line::from(bar),
            Line::from(""),
            Line::from(vec![
                Span::styled(format!("{msg}..."), Style::default().fg(dim)),
                Span::styled(cursor, Style::default().fg(primary)),
            ]),
            Line::from({
                let (done, total) = crate::aggregator::load_progress();
                progress_spans(done, total)
            }),
            Line::from(make_starfield(17)),
            Line::from(""),
            Line::from(Span::styled("press q to quit", Style::default().fg(dim))),
        ];
        let loading = Paragraph::new(loading_text)
            .block(Block::default().borders(Borders::NONE))
            .centered();
        let content_height = 18;
        let split_result = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(content_height),
            Constraint::Min(0),
        ])
        .flex(ratatui::layout::Flex::Center)
        .split(chunks[3]);
        let centered_area = split_result.get(1).copied().unwrap_or(chunks[3]);
        frame.render_widget(loading, centered_area);
    } else if let Some(err) = state.error.clone() {
        draw_tabs(frame, chunks[2], state);
        let error = Paragraph::new(format!("Error: {err}"))
            .style(Style::default().fg(theme::ERROR))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(theme::BORDER))
                    .title(Span::styled(" Error ", Style::default().fg(theme::ERROR))),
            );
        frame.render_widget(error, chunks[3]);
    } else if !state.show_conversation {
        // The conversation view owns the whole screen and clears only its
        // panes, so a tab drawn beneath would show through its list.
        draw_tabs(frame, chunks[2], state);
        match state.tab {
            Tab::Dashboard => dashboard::draw_dashboard(frame, chunks[3], state),
            Tab::Daily => draw_daily(frame, chunks[3], state),
            Tab::Insights => insights::draw_insights(frame, chunks[3], state),
            Tab::Live => draw_live(frame, chunks[3], state),
        }
    }

    if state.show_detail() && !state.show_conversation {
        draw_detail_popup(frame, area, state);
    }

    if state.show_dashboard_detail() {
        dashboard::draw_dashboard_detail_popup(frame, area, state);
    }

    if state.show_insights_detail() {
        insights::draw_insights_detail_popup(frame, area, state);
    }

    if state.show_day_activity() {
        draw_day_activity_popup(frame, area, state);
    }

    if state.show_conversation {
        // The tab bar is not redrawn in conv view, so any tab-bar triggers
        // captured the last time draw_tabs ran are stale. They sit on the
        // exact row range that the conv view overwrites, and would otherwise
        // match clicks on widgets placed there (e.g. the per-pane [i] button).
        state.layout.filter_popup_area_trigger = None;
        state.layout.project_popup_area_trigger = None;
        state.layout.pin_view_trigger = None;

        // Footer adapts to the focused pane's mode: in compact mode Enter expands
        // an accordion row and `c` switches to full; in full mode Enter is a no-op
        // (dropped) and `c` switches back to compact; with no pane focused (list
        // view) Enter opens the selection and `c` has nothing to toggle (dropped).
        let active_compact = state
            .active_pane_index
            .and_then(|i| state.panes.get(i))
            .map(|p| p.compact);
        let mut pairs: Vec<(&str, &str)> = vec![("Esc", "back"), ("↑↓", "msg")];
        match active_compact {
            Some(true) => pairs.extend([("Enter", "expand"), ("c", "full")]),
            Some(false) => pairs.push(("c", "compact")),
            None => pairs.push(("Enter", "open")),
        }
        // `/` searches the focused pane; the list has no search of its own.
        if active_compact.is_some() {
            pairs.push(("/", "search"));
        }
        pairs.extend([("i", "info"), ("s", "summary")]);
        if active_compact.is_some() {
            // `X` is the sole hint for dropping a pane: Esc keeps panes.
            pairs.extend([("y", "copy"), ("X", "close-pane")]);
        } else {
            // On the list `y` / `t` act on the cursor's session, as on Daily.
            pairs.extend([("y", "copy-resume"), ("t", "title")]);
        }
        // Day stepping only moves the Day list; Live / Pinned lists ignore it.
        if state.conv_list_mode == crate::ConvListMode::Day {
            pairs.push(("H/L", "day"));
        }
        pairs.extend([
            ("C", "new-pane"),
            ("m", "pins"),
            ("Q", "close-all"),
            ("?", "help"),
        ]);
        // Least-essential hints sit rightmost: they go to the second line,
        // then drop, first on a narrow bar.
        let help_h = tab_help_height(state, area.width, &pairs);
        let conv_layout =
            Layout::vertical([Constraint::Min(0), Constraint::Length(help_h)]).split(area);
        let conv_area = conv_layout[0];
        let help_area = conv_layout[1];

        if !state.panes.is_empty() {
            let pane_count = state.panes.len();

            // Dynamic session list width based on available space
            let session_list_width = if conv_area.width >= 100 {
                36
            } else if conv_area.width >= 80 {
                30
            } else if conv_area.width >= 68 {
                26
            } else {
                0
            };

            let show_session_list = !state.session_list_hidden;
            // `None` = off screen in the stacked layout.
            let (list_rect, pane_rects): (Option<Rect>, Vec<Option<Rect>>) =
                if session_list_width == 0 {
                    stacked_conversation_layout(frame, state, conv_area, show_session_list)
                } else {
                    let mut constraints = Vec::new();
                    if show_session_list {
                        constraints.push(Constraint::Length(session_list_width));
                    }
                    let pane_percentage = 100 / pane_count as u16;
                    for _ in 0..pane_count {
                        constraints.push(Constraint::Percentage(pane_percentage));
                    }
                    let layout = Layout::horizontal(constraints).split(conv_area);
                    let offset = usize::from(show_session_list);
                    (
                        show_session_list.then(|| layout[0]),
                        (0..pane_count).map(|i| Some(layout[i + offset])).collect(),
                    )
                };

            if let Some(rect) = list_rect {
                draw_split_session_list(frame, rect, state, state.active_pane_index.is_none());
            } else {
                state.layout.session_list_area = None;
            }

            state.layout.pane_areas = pane_rects
                .iter()
                .map(|r| crate::state::PaneHit {
                    area: r.unwrap_or_default(),
                    ..Default::default()
                })
                .collect();

            let sessions: &[SessionInfo] = state
                .daily_groups
                .get(state.selected_day)
                .map_or(&[], |g| g.sessions.as_slice());
            let selecting = state.selecting;
            let active_pane_index = state.active_pane_index;
            let now = chrono::Utc::now();
            let live_marks: Vec<_> = state
                .panes
                .iter()
                .map(
                    |p| match p.file_path.as_deref().map(|fp| state.process_state(fp)) {
                        Some(crate::state::ProcessState::Running(s, _)) => Some(live_glyph(
                            s,
                            true,
                            live_session_last_activity(state, s, now),
                            now,
                        )),
                        _ => None,
                    },
                )
                .collect();
            for i in 0..state.panes.len() {
                let is_active = active_pane_index == Some(i);
                let Some(pane_area) = pane_rects[i] else {
                    continue;
                };
                let drawn = draw_conversation_pane(
                    frame,
                    pane_area,
                    &mut state.panes[i],
                    is_active,
                    selecting,
                    sessions,
                    &state.original_daily_groups,
                    &state.pins,
                    &state.project_labels,
                    &state.session_titles,
                    state.animation_frame,
                    live_marks[i],
                );
                let hit = &mut state.layout.pane_areas[i];
                (hit.content, hit.info_button) = drawn;
                if is_active {
                    state.layout.conversation_content_area = drawn.0;
                }
            }
        } else {
            state.layout.pane_areas.clear();
        }

        draw_tab_help_bar(frame, state, help_area, &pairs);

        if state.show_detail() {
            draw_detail_popup(frame, area, state);
        }
    }

    if state.show_filter_popup() {
        draw_filter_popup(frame, area, state);
    }

    if state.show_title_edit() {
        draw_title_edit_popup(frame, area, state);
    }

    if state.show_project_popup() {
        draw_project_popup(frame, area, state);
    }

    if state.show_summary() {
        draw_summary(frame, chunks[3], state);
    }

    if state.show_help() {
        draw_help_popup(frame, area, state);
    }

    if state.show_project_detail() {
        draw_project_detail_popup(frame, area, state);
    }

    if state.search_mode {
        draw_search_popup(frame, area, state);
    }

    if let Some((sc, sr, ec, er)) = state.text_selection {
        let (start_col, start_row, end_col, end_row) = if (sr, sc) <= (er, ec) {
            (sc, sr, ec, er)
        } else {
            (ec, er, sc, sr)
        };

        let clamp_area = if state.show_conversation {
            state.layout.conversation_content_area.filter(|ca| {
                start_row >= ca.y
                    && start_row < ca.y + ca.height
                    && start_col >= ca.x
                    && start_col < ca.x + ca.width
            })
        } else {
            None
        };

        let buf = frame.buffer_mut();
        let buf_area = buf.area;
        for row in start_row..=end_row {
            if row < buf_area.y || row >= buf_area.y + buf_area.height {
                continue;
            }
            if let Some(ca) = clamp_area
                && (row < ca.y || row >= ca.y + ca.height)
            {
                continue;
            }
            let col_start = if row == start_row {
                start_col
            } else {
                clamp_area.map_or(buf_area.x, |ca| ca.x)
            };
            let col_end = if row == end_row {
                end_col
            } else {
                clamp_area.map_or(buf_area.x + buf_area.width - 1, |ca| ca.x + ca.width - 1)
            };
            for col in col_start..=col_end.min(buf_area.x + buf_area.width - 1) {
                let cell = &mut buf[(col, row)];
                cell.set_bg(theme::SELECTION);
            }
        }
    }

    // Global toast — draws over whatever tab / popup is active so messages
    // like "Press q again to quit", "Pin saved", clipboard errors, snapshot
    // failures, etc. are visible regardless of which view the user is on.
    // Scoping it to a single tab would hide most warnings from users who
    // stay in the other views.
    if let Some(ref msg) = state.toast_message {
        // Callers lead with what matters, so an over-wide message keeps its
        // head and ends in `…` instead of losing its tail to the screen edge.
        let msg = crate::text::truncate_with_ellipsis(msg, area.width.saturating_sub(4) as usize);
        // `+ 2` is the one space padded on each side below. A wider rect paints
        // the badge background over whatever is beside it — usually a panel
        // border, which then reads as part of the message.
        let toast_width = unicode_width::UnicodeWidthStr::width(msg.as_str()) as u16 + 2;
        let toast_width = toast_width.min(area.width);
        let toast_x = area.x + area.width.saturating_sub(toast_width).saturating_sub(2);
        // Render one row above the very bottom (which holds the footer
        // hints). y=0 area = first row (header), so toast_y = area.height-2.
        let toast_y = area.y + area.height.saturating_sub(2);
        let toast_area = Rect {
            x: toast_x,
            y: toast_y,
            width: toast_width,
            height: 1,
        };
        let bg = if state.toast_warning {
            theme::WARNING
        } else {
            theme::SUCCESS
        };
        let toast =
            Paragraph::new(format!(" {msg} ")).style(Style::default().fg(theme::TEXT_DARK).bg(bg));
        frame.render_widget(toast, toast_area);
    }
}

/// Bar length for the compact Breakdown columns. A non-zero share always gets
/// at least one block: rounding a small share down to zero leaves a blank
/// where every other row has a bar, which reads as a broken column rather than
/// as "small". Shared so the two column renderers agree.
fn breakdown_bar_len(pct: f64) -> usize {
    const MAX_BLOCKS: f64 = 3.0;
    let n = (pct / 100.0 * MAX_BLOCKS).round() as usize;
    if pct > 0.0 { n.max(1) } else { 0 }
}

/// Shared geometry for the major detail popups (Session / Dashboard / Insights)
/// so they present at one consistent size instead of three ad-hoc rectangles.
/// Centered in `area`, clamped to fit smaller terminals; the row count fits the
/// stats plus a recent-conversation preview without immediate scrolling.
pub(super) fn detail_popup_area(area: Rect, body: Rect) -> Placement {
    // Width clears the Insights `Sessions` row, whose rate figures plus the
    // subagent suffix are the longest line any of the three popups compose.
    // `insights_detail_metrics_fit_the_popup_width` pins it.
    popup_frame(area, body, 104, 36)
}

/// `line` cut into lines no wider than `width`, each break after the last
/// item gap that fits past the indent, else the last space (or mid-word when
/// none does), every line after the first starting `indent` columns in. A
/// fitting line is untouched.
pub(crate) fn wrap_line<'a>(line: Line<'a>, width: usize, indent: usize) -> Vec<Line<'a>> {
    use unicode_width::UnicodeWidthChar;
    if spans_width(&line.spans) <= width || width == 0 {
        return vec![line];
    }
    // An indent that leaves too little room would wrap a word per line.
    let indent = if indent + 8 > width { 0 } else { indent };
    let cells: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|sp| sp.content.chars().map(move |c| (c, sp.style)))
        .collect();
    let line_style = line.style;
    let to_line = |cells: &[(char, Style)]| -> Line<'a> {
        let mut spans: Vec<Span<'a>> = Vec::new();
        for &(c, style) in cells {
            match spans.last_mut() {
                Some(last) if last.style == style => last.content.to_mut().push(c),
                _ => spans.push(Span::styled(c.to_string(), style)),
            }
        }
        Line::from(spans).style(line_style)
    };
    let cw = |c: char| c.width().unwrap_or(0);
    let mut out = Vec::new();
    let mut current: Vec<(char, Style)> = Vec::new();
    let mut lead = 0;
    for cell in cells {
        let used: usize = current.iter().map(|(c, _)| cw(*c)).sum();
        if used + cw(cell.0) > width && current.len() > lead {
            // On the first line a break waits for the value column, so a
            // label is never left alone with its value pushed down.
            let floor = if out.is_empty() { indent } else { lead };
            // A gap of two spaces, a `·` or a `|` parts whole items; a lone space
            // may sit between a label and its value. An item gap leaving most
            // of the line empty gives way to the last space.
            let tail = current.get(floor..).unwrap_or_default();
            let item_gap = (1..tail.len())
                .rev()
                .find(|&i| tail[i].0 == ' ' && matches!(tail[i - 1].0, ' ' | '·' | '|'))
                .filter(|&i| 2 * (floor + i) >= width);
            let split = item_gap
                .or_else(|| tail.iter().rposition(|(c, _)| *c == ' '))
                .map_or(current.len(), |i| floor + i + 1);
            let rest = current.split_off(split);
            out.push(to_line(&current));
            current = vec![(' ', Style::default()); indent];
            current.extend(rest.into_iter().skip_while(|(c, _)| *c == ' '));
            lead = indent;
        }
        current.push(cell);
    }
    out.push(to_line(&current));
    out
}

/// Where a wrapped line continues: under the value of a `  Label    value`
/// row (the first text after a two-space gap near the left), else two
/// columns past the line's own indent.
pub(crate) fn hanging_indent(line: &Line) -> usize {
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    let chars: Vec<char> = text.chars().collect();
    let lead = chars.iter().take_while(|c| **c == ' ').count();
    (lead + 1..chars.len().min(lead + LABEL_COL_MAX))
        .find(|&i| {
            chars[i] != ' ' && chars[i - 1] == ' ' && chars.get(i.wrapping_sub(2)) == Some(&' ')
        })
        .unwrap_or(lead + 2)
}

/// Each line wrapped to `width`, continuing under its own value column, so a
/// narrow popup keeps every figure instead of cutting the row.
pub(crate) fn wrap_hanging<'a>(lines: Vec<Line<'a>>, width: usize) -> Vec<Line<'a>> {
    lines
        .into_iter()
        .flat_map(|l| {
            let indent = hanging_indent(&l);
            wrap_line(l, width, indent)
        })
        .collect()
}

/// The widest label a `  Label    value` row puts before its value.
const LABEL_COL_MAX: usize = 16;

/// Where a popup sits: centred with a margin, or over the whole body (see
/// `LayoutAreas::popup_body`) on a screen with no edges to spare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Placement {
    Centered(Rect),
    Body(Rect),
}

impl Placement {
    pub(super) fn rect(self) -> Rect {
        match self {
            Self::Centered(r) | Self::Body(r) => r,
        }
    }
}

/// Where a popup wanting `width` x `height` goes: centred with a margin, or
/// the whole `body` when the width does not fit with that margin.
pub(super) fn popup_frame(area: Rect, body: Rect, width: u16, height: u16) -> Placement {
    if width + 4 > area.width {
        Placement::Body(body)
    } else {
        Placement::Centered(centered(
            area,
            width,
            height.min(area.height.saturating_sub(4)),
        ))
    }
}

/// A small dialog (a list or one input line) centred with its own height,
/// narrowed to keep a margin: filling the body would leave it mostly empty.
fn dialog_area(area: Rect, width: u16, height: u16) -> Rect {
    centered(
        area,
        width.min(area.width.saturating_sub(4)),
        height.min(area.height.saturating_sub(4)),
    )
}

/// The filled part of a `width`-cell bar, `filled` capped at `width`.
/// Pairs with [`bar_empty`] so the track keeps one color everywhere.
pub(crate) fn bar_fill(filled: usize, width: usize, color: Color) -> Span<'static> {
    Span::styled("█".repeat(filled.min(width)), Style::default().fg(color))
}

/// The unfilled track after [`bar_fill`].
pub(crate) fn bar_empty(filled: usize, width: usize) -> Span<'static> {
    Span::styled(
        "░".repeat(width.saturating_sub(filled)),
        Style::default().fg(theme::SEPARATOR),
    )
}

/// `▲` / `▼` for content above / below the viewport, wrapped in `pre` and
/// `post`; empty when everything fits, so the title shows no stray padding.
pub(crate) fn scroll_arrows(up: bool, down: bool, pre: &str, post: &str) -> String {
    let arrows = match (up, down) {
        (true, true) => "▲▼",
        (true, false) => "▲",
        (false, true) => "▼",
        (false, false) => return String::new(),
    };
    format!("{pre}{arrows}{post}")
}

/// The two leading columns of a session row: `*` when pinned (a blank
/// otherwise), then `»` for a session spanning more than one day or `·`.
fn pin_marks(
    pinned: bool,
    continued: bool,
    pin_style: Style,
    mark_color: Color,
) -> [Span<'static>; 2] {
    [
        Span::styled(if pinned { "*" } else { " " }, pin_style),
        Span::styled(
            if continued { "»" } else { "·" },
            Style::default().fg(mark_color),
        ),
    ]
}

fn continued_color(continued: bool) -> Color {
    if continued {
        theme::PRIMARY
    } else {
        theme::SUCCESS
    }
}

/// A today-view Live row's state glyph, two columns wide: its `LiveTier` for
/// active rows; `⟳` (alive at the last snapshot) / `⏸` for paused.
fn live_glyph(
    s: &crate::infrastructure::live_sessions::LiveSession,
    is_active: bool,
    last: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> (&'static str, Color) {
    if !is_active {
        if s.was_recently_live {
            ("⟳ ", theme::ACCENT)
        } else {
            ("⏸ ", theme::LABEL)
        }
    } else {
        match s.tier(last, now) {
            LiveTier::Waiting => ("🟡", theme::WARNING),
            LiveTier::Busy => ("🟢", theme::SUCCESS),
            LiveTier::Today => ("◉ ", theme::WARNING),
            LiveTier::Older => ("○ ", theme::LABEL),
        }
    }
}

/// A `width` x `height` rect centred in `area`.
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

// The canonical per-session lifetime aggregate lives in the aggregator (single
// source of truth shared with MCP); the TUI just indexes it.
use crate::aggregator::{SessionCumulative, compute_session_cumulative};

/// Records where each `(first line, height)` cursor row of a bordered,
/// scrolled popup lands on screen, clipped to the visible lines.
fn record_cursor_rows(state: &mut AppState, popup: Rect, rows: &[(usize, usize)], scroll: usize) {
    let visible = usize::from(popup.height.saturating_sub(2));
    for (i, &(start, height)) in rows.iter().enumerate() {
        let top = start.max(scroll);
        let bottom = (start + height).min(scroll + visible);
        if top >= bottom {
            continue;
        }
        let y = popup.y + 1 + u16::try_from(top - scroll).unwrap_or(u16::MAX);
        let h = u16::try_from(bottom - top).unwrap_or(u16::MAX);
        let area = Rect::new(popup.x + 1, y, popup.width.saturating_sub(2), h);
        state.layout.cursor_row_areas.push((i, area));
    }
}

/// `YYYY-MM` → `YY-MM`: the year stays, so a year boundary is unambiguous.
fn short_month(month: &str) -> String {
    month.split_once('-').map_or_else(
        || "??".to_string(),
        |(y, m)| format!("{}-{m}", y.get(2..).unwrap_or(y)),
    )
}

/// `just now`, `12m ago`, `3h ago`, `5d ago`: the Live list's age vocabulary.
fn relative_age(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        "just now".to_string()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

/// `+N / -M lines`, added and removed coloured like a diff. One home so the
/// Session / Insights / Project popups cannot drift in format.
fn churn_line(
    label: &'static str,
    churn: crate::domain::LineChurn,
    label_style: Style,
) -> Line<'static> {
    Line::from(vec![
        Span::styled(label, label_style),
        Span::styled(
            format!("+{}", crate::format_number(u64::from(churn.added))),
            Style::default().fg(theme::SUCCESS),
        ),
        Span::styled(" / ", label_style),
        Span::styled(
            format!("-{}", crate::format_number(u64::from(churn.removed))),
            Style::default().fg(theme::WARNING),
        ),
        Span::styled(" lines", label_style),
    ])
}

/// Compact age string for live-session list rows (4-6 chars wide). Used in
/// both the Live tab and the conv-view session list so the same session
/// reads the same length in both surfaces.
fn short_age(
    state: &AppState,
    s: &crate::infrastructure::live_sessions::LiveSession,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    let last = live_session_last_activity(state, s, now);
    let secs = (now - last).num_seconds().max(0);
    // Match `render_live_row`: sub-minute resolution would lie about
    // freshness because the underlying poll only fires every few seconds.
    if secs < 60 {
        "now".to_string()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::helpers::live_session_fixture;
    use crate::{ConversationBlock, ConversationMessage};
    // The tests reach into every view; the views themselves stay apart.
    use super::{conversation::*, popups::*};
    use chrono::Local;
    use unicode_width::UnicodeWidthStr;

    mod span_width {
        use super::super::{Span, spans_width, truncate_spans};
        use proptest::prelude::*;
        use ratatui::style::Style;

        fn spans(parts: &[&str]) -> Vec<Span<'static>> {
            parts
                .iter()
                .map(|p| Span::styled(p.to_string(), Style::default()))
                .collect()
        }

        // `truncate_spans` is the shared last line of defence for composed rows,
        // so the bound it promises has to hold for any mix of single-width,
        // double-width, and zero-width content.
        proptest! {
            #[test]
            fn truncate_spans_never_exceeds_max_width(
                parts in proptest::collection::vec(
                    proptest::string::string_regex("[a-z ]{0,6}|[ぁ-ん一-龥]{0,4}|[🎯✓]{0,3}").unwrap(),
                    0..6,
                ),
                max_width in 0usize..40,
            ) {
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                let out = truncate_spans(spans(&refs), max_width);
                prop_assert!(
                    spans_width(&out) <= max_width,
                    "{:?} at {} → {}", parts, max_width, spans_width(&out)
                );
            }

            #[test]
            fn truncate_spans_is_identity_when_everything_fits(
                parts in proptest::collection::vec(
                    proptest::string::string_regex("[a-z]{1,6}").unwrap(),
                    1..5,
                ),
            ) {
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                let full = spans(&refs);
                let want = spans_width(&full);
                prop_assert_eq!(spans_width(&truncate_spans(full, want)), want);
            }
        }

        // A double-width char cannot be half-drawn, so it is dropped whole
        // rather than counted as one column.
        #[test]
        fn truncate_spans_drops_a_wide_char_that_would_straddle_the_edge() {
            let out = truncate_spans(spans(&["あ"]), 1);
            assert_eq!(spans_width(&out), 0);
            assert_eq!(spans_width(&truncate_spans(spans(&["あ"]), 2)), 2);
        }
    }

    #[test]
    fn an_over_wide_toast_keeps_its_head_and_ends_in_an_ellipsis() {
        let mut state = create_test_state();
        state.toast(format!("⚠ Head stays {}", "x".repeat(200)));
        let text = render_to_text(&mut state, 60, 20);
        let row = text
            .lines()
            .find(|l| l.contains("⚠ Head stays"))
            .unwrap_or_else(|| panic!("toast missing:\n{text}"));
        assert!(row.contains("x…"), "{row:?}");
    }

    #[test]
    fn a_hint_label_presses_the_keys_it_names() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = KeyEvent::from;
        for (label, want) in [
            ("s", vec![k(KeyCode::Char('s'))]),
            ("/", vec![k(KeyCode::Char('/'))]),
            ("Enter", vec![k(KeyCode::Enter)]),
            ("Space", vec![k(KeyCode::Char(' '))]),
            ("Sp", vec![k(KeyCode::Char(' '))]),
            ("S-Tab", vec![k(KeyCode::BackTab)]),
            ("←→", vec![k(KeyCode::Left), k(KeyCode::Right)]),
            ("↑↓", vec![k(KeyCode::Up), k(KeyCode::Down)]),
            ("H/L", vec![k(KeyCode::Char('H')), k(KeyCode::Char('L'))]),
            ("i/Esc", vec![k(KeyCode::Char('i')), k(KeyCode::Esc)]),
            (
                "^R",
                vec![KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)],
            ),
            // A range or prose is not one key: it stays unclickable.
            ("1-4", vec![]),
            ("0-9", vec![]),
            ("↑(empty)", vec![]),
        ] {
            assert_eq!(hint_keys(label), want, "{label}");
        }
    }

    #[test]
    fn hint_areas_cover_each_whole_hint_and_split_a_paired_one() {
        use crossterm::event::{KeyCode, KeyEvent};
        let mut layout = crate::LayoutAreas::default();
        // " ?:help ←→:day m:pins" — `m:pins` overflows the 15-wide rect.
        let line = help_bar(&[("?", "help"), ("←→", "day"), ("m", "pins")]);
        record_hint_areas(&mut layout, Rect::new(10, 3, 15, 1), &line);
        let got: Vec<(u16, u16, KeyEvent)> = layout
            .hint_areas
            .iter()
            .map(|(r, k)| (r.x, r.width, *k))
            .collect();
        assert_eq!(
            got,
            vec![
                (10, 8, KeyEvent::from(KeyCode::Char('?'))),
                (18, 3, KeyEvent::from(KeyCode::Left)),
                (21, 4, KeyEvent::from(KeyCode::Right)),
            ]
        );
        assert_eq!(
            hint_at(&layout, 12, 3),
            Some(KeyEvent::from(KeyCode::Char('?')))
        );
        assert_eq!(hint_at(&layout, 12, 4), None);
    }

    /// Clicking a drawn hint presses its key: the column comes from the
    /// rendered text, so the recorded area and the pixels must agree.
    fn click_hint(state: &mut crate::AppState, text: &str, hint: &str) -> bool {
        let Some((row, line)) = text.lines().enumerate().find(|(_, l)| l.contains(hint)) else {
            panic!("hint {hint:?} not drawn:\n{text}");
        };
        let byte = line.find(hint).unwrap();
        let col = unicode_width::UnicodeWidthStr::width(&line[..byte]) as u16;
        let Some(key) = hint_at(&state.layout, col, row as u16) else {
            return false;
        };
        crate::handlers::dispatch::dispatch_key(state, key);
        true
    }

    #[test]
    fn clicking_a_popup_hint_does_what_its_key_does() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Projects;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        let before = state.dashboard_projects_sort;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            click_hint(&mut state, &text, "s: sort"),
            "sort hint not clickable"
        );
        assert_ne!(state.dashboard_projects_sort, before);

        let mut state = create_test_state();
        state.tab = crate::Tab::Daily;
        state.selected_day = state.daily_groups.len() - 1;
        state.selected_session = 0;
        state.active_popup = crate::ActivePopup::detail(None);
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            click_hint(&mut state, &text, "t: title"),
            "title hint not clickable"
        );
        assert!(
            state.show_title_edit(),
            "the title editor opens as `t` does"
        );
    }

    #[test]
    fn clicking_a_tab_footer_hint_does_what_its_key_does() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 140, 45);
        assert!(click_hint(&mut state, &text, "?:help"));
        assert!(state.show_help());
    }

    #[test]
    fn a_narrow_tab_footer_wraps_whole_hints_then_drops_from_the_right() {
        let state = create_test_state();
        let pairs = [
            ("?", "help"),
            ("q", "quit"),
            ("←→", "day"),
            ("Space", "pin"),
        ];
        let text = |w| -> Vec<String> {
            tab_help_lines(&state, w, &pairs)
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        assert_eq!(text(u16::MAX), [" ?:help q:quit ←→:day Space:pin"]);
        assert_eq!(text(24), [" ?:help q:quit ←→:day", " Space:pin"]);
        assert_eq!(text(15), [" ?:help q:quit", " ←→:day"]);
        // The first two stay even when they alone overflow.
        assert_eq!(text(3), [" ?:help q:quit", " ←→:day"]);
    }

    #[test]
    fn every_tab_footer_fits_a_narrow_terminal() {
        for (name, tab) in [
            ("Dashboard", crate::Tab::Dashboard),
            ("Live", crate::Tab::Live),
            ("Daily", crate::Tab::Daily),
            ("Insights", crate::Tab::Insights),
        ] {
            let mut state = create_test_state();
            state.tab = tab;
            let text = render_to_text(&mut state, 60, 20);
            let lines: Vec<&str> = text.lines().collect();
            let start = lines
                .iter()
                .rposition(|l| l.starts_with(" ?:help"))
                .unwrap_or_else(|| panic!("{name}: no footer\n{text}"));
            assert!(lines.len() - start <= 2, "{name}: {:?}", &lines[start..]);
            // Each line ends on a whole `key:action`, never a cut word.
            for footer in &lines[start..] {
                let last = footer.trim_end().rsplit(' ').next().unwrap_or_default();
                assert!(
                    last.contains(':') && !last.ends_with(':'),
                    "{name} footer cut mid-hint: {footer:?}"
                );
            }
        }
    }

    // A footer too long for one line takes two, so a phone width still shows
    // every hint; the body gives up the row.
    #[test]
    fn a_narrow_footer_takes_a_second_line_instead_of_dropping_hints() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 40, 90);
        let lines: Vec<&str> = text.lines().collect();
        let footer = &lines[lines.len() - 2..];
        assert!(footer[0].starts_with(" ?:help"), "{footer:?}");
        assert!(footer[1].contains("m:pins"), "{footer:?}");
    }

    // A cramped header drops its least telling segments first: the cache
    // count goes before the session count.
    #[test]
    fn a_narrow_header_keeps_the_session_count_over_the_cache_count() {
        let mut state = create_test_state();
        state.cache_stats = Some(crate::aggregator::stats::CacheStats {
            cached_files: 9000,
            parsed_files: 1,
        });
        let header = |state: &mut AppState, w| {
            render_to_text(state, w, 45)
                .lines()
                .next()
                .unwrap()
                .to_string()
        };
        let wide = header(&mut state, 140);
        assert!(
            wide.contains("sessions") && wide.contains("cache"),
            "{wide}"
        );
        let narrow = header(&mut state, 40);
        assert!(
            narrow.contains("sessions") && !narrow.contains("cache"),
            "{narrow}"
        );
    }

    // With a filter on and no room beside the tabs, the chip gets a row of its
    // own under them rather than vanishing; a click there still opens it.
    #[test]
    fn an_active_filter_keeps_its_chip_on_a_narrow_tab_bar() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.period_filter = crate::PeriodFilter::ALL_VARIANTS[1];
        let wide = render_to_text(&mut state, 140, 45);
        assert!(wide.lines().nth(1).unwrap().contains("f:"), "{wide}");

        let text = render_to_text(&mut state, 40, 90);
        let chips = text.lines().nth(2).unwrap();
        assert!(chips.contains("f:"), "{text}");
        let trigger = state.layout.filter_popup_area_trigger.expect("chip");
        assert_eq!(trigger.y, 2);
        crate::handlers::mouse::handle_mouse_click(&mut state, trigger.x, trigger.y);
        assert!(state.show_filter_popup());

        state.active_popup = crate::ActivePopup::None;
        state.period_filter = crate::PeriodFilter::All;
        let idle = render_to_text(&mut state, 40, 90);
        assert!(idle.lines().nth(2).unwrap().starts_with('┌'), "{idle}");
    }

    #[test]
    fn search_mode_replaces_the_tab_bar_with_the_search_keys() {
        let mut state = create_test_state();
        let pairs = [("q", "quit"), ("←→", "panel")];
        let normal: String = tab_help_lines(&state, u16::MAX, &pairs)[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(normal.contains("q:quit"));

        state.search_mode = true;
        let searching: String = tab_help_lines(&state, u16::MAX, &pairs)[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        // Every printable key goes into the query, so none of the tab's own
        // keys may be advertised.
        assert!(!searching.contains("q:quit"), "got {searching:?}");
        assert!(searching.contains("Esc:close"), "got {searching:?}");
    }

    // While the index is still being built an empty result list is not an
    // answer; the body must say so, as the title's `[Indexing...]` does.
    #[test]
    fn search_body_says_indexing_rather_than_no_results_while_the_index_builds() {
        let mut state = create_test_state();
        state.search_mode = true;
        state.search_input.set("needle".to_string());
        state.search_results.clear();
        state.searching = false;
        state.search_index = None;
        let (_tx, rx) = std::sync::mpsc::channel();
        state.index_build_task = Some(rx);
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("Indexing"), "{text}");
        assert!(
            !text.contains("No results found"),
            "claimed an answer mid-build"
        );

        state.index_build_task = None;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("No results found"),
            "a finished empty search says so"
        );

        state.loading = true;
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("Loading sessions"), "{text}");
    }

    // `this mo` sums subagents; the model shares under it must be taken over
    // the same sessions, or a model used mostly through subagents reads small.
    #[test]
    fn daily_costs_top_models_include_subagent_spend() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let user = make_session_with_tokens("proj", 1_000, 1_000, "claude-opus-5");
        let mut sub = make_session_with_tokens("proj", 4_000_000, 4_000_000, "claude-sonnet-4-6");
        sub.is_subagent = true;
        sub.file_path = std::path::PathBuf::from("/tmp/test/sub.jsonl");
        let mut state = make_test_app_state(vec![make_daily_group(today, vec![user, sub])]);
        state.loading = false;
        state.daily_costs = vec![(today, 100.0)];
        state.dashboard_panel = crate::DashPanel::Costs;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        let text = render_to_text(&mut state, 140, 45);
        let line = text
            .lines()
            .find(|l| l.contains("Top models"))
            .expect("the Top models line renders");
        let sonnet = line.find("Sonnet").expect("subagent-only model missing");
        let opus = line.find("Opus").unwrap_or(usize::MAX);
        assert!(
            sonnet < opus,
            "the larger, subagent-only model must lead: {line}"
        );
    }

    #[test]
    fn an_unpriced_model_marks_only_the_months_it_was_used_in() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let old = today - chrono::Duration::days(70);
        let mut state = make_test_app_state(vec![
            make_daily_group(
                today,
                vec![make_session_with_tokens(
                    "proj",
                    1_000_000,
                    0,
                    "claude-opus-4-6",
                )],
            ),
            make_daily_group(
                old,
                vec![make_session_with_tokens(
                    "proj",
                    1_000,
                    0,
                    "claude-future-x",
                )],
            ),
        ]);
        state.loading = false;
        state.daily_costs = vec![(today, 5.0), (old, 0.0)];
        state
            .models_without_pricing
            .insert("claude-future-x".to_string());
        state.dashboard_panel = crate::DashPanel::Costs;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        let text = render_to_text(&mut state, 140, 45);
        let line = text
            .lines()
            .find(|l| l.contains("this mo:"))
            .expect("the month summary renders");
        assert!(!line.contains('*'), "this month is fully priced: {line}");
    }

    #[test]
    fn month_unpriced_looks_only_at_the_named_month() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let day = |m: u32| chrono::NaiveDate::from_ymd_opt(2026, m, 10).unwrap(); // lint-ok: date-literal
        let groups = vec![
            make_daily_group(
                day(2),
                vec![make_session_with_tokens("p", 1, 0, "claude-opus-4-6")],
            ),
            make_daily_group(
                day(1),
                vec![make_session_with_tokens("p", 1, 0, "claude-future-x")],
            ),
        ];
        assert!(month_unpriced(&groups, "2026-01"));
        assert!(!month_unpriced(&groups, "2026-02"));
        assert!(!month_unpriced(&groups, "not-a-month"));
    }

    #[test]
    fn splash_progress_line_is_empty_before_the_walk_publishes_a_total() {
        assert!(progress_spans(0, 0).is_empty());
        assert!(progress_spans(12, 0).is_empty());
    }

    #[test]
    fn splash_progress_line_reports_walked_over_total() {
        let spans = progress_spans(1234, 6135);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "1234 / 6135 files");
    }

    #[test]
    fn bar_intensity_floors_at_thirty_percent_and_caps_at_one() {
        assert_eq!(
            theme::bar_intensity(0.0),
            0.3,
            "zero ratio floors, not black"
        );
        assert_eq!(theme::bar_intensity(1.0), 1.0);
        assert_eq!(theme::bar_intensity(2.0), 1.0, "ratio past 1.0 still caps");
        assert!((theme::bar_intensity(0.5) - 0.65).abs() < 1e-9);
    }

    #[test]
    fn test_calc_scroll_basic() {
        let (visible, max_scroll, scroll) = calc_scroll(10, 20, 0, 2);
        assert_eq!(visible, 8);
        assert_eq!(max_scroll, 12);
        assert_eq!(scroll, 0);
    }

    #[test]
    fn test_calc_scroll_with_scroll_offset() {
        let (visible, max_scroll, scroll) = calc_scroll(10, 20, 5, 2);
        assert_eq!(visible, 8);
        assert_eq!(max_scroll, 12);
        assert_eq!(scroll, 5);
    }

    #[test]
    fn test_calc_scroll_clamps_to_max() {
        let (visible, max_scroll, scroll) = calc_scroll(10, 20, 100, 2);
        assert_eq!(visible, 8);
        assert_eq!(max_scroll, 12);
        assert_eq!(scroll, 12);
    }

    #[test]
    fn test_calc_scroll_items_fit_in_view() {
        let (visible, max_scroll, scroll) = calc_scroll(10, 5, 0, 2);
        assert_eq!(visible, 8);
        assert_eq!(max_scroll, 0);
        assert_eq!(scroll, 0);
    }

    #[test]
    fn test_calc_scroll_different_header() {
        let (visible, max_scroll, scroll) = calc_scroll(10, 20, 0, 4);
        assert_eq!(visible, 6);
        assert_eq!(max_scroll, 14);
        assert_eq!(scroll, 0);
    }

    #[test]
    fn test_calc_scroll_zero_height() {
        let (visible, max_scroll, scroll) = calc_scroll(0, 10, 0, 2);
        assert_eq!(visible, 0);
        // Still a row index: a `pos/total` title never reads past its total.
        assert_eq!(max_scroll, 9);
        assert_eq!(scroll, 0);
        assert_eq!(calc_scroll(0, 10, 50, 2).2, 9);
        assert_eq!(calc_scroll(0, 0, 5, 2), (0, 0, 0));
    }

    #[test]
    fn format_session_range_today_drops_date() {
        use chrono::{Local, TimeZone};
        let now_local = Local
            .with_ymd_and_hms(2026, 5, 21, 18, 0, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let start = Local
            .with_ymd_and_hms(2026, 5, 21, 12, 30, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let last = Local
            .with_ymd_and_hms(2026, 5, 21, 15, 45, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let s = super::live::format_session_range(start, last, now_local);
        assert_eq!(s, "[12:30–15:45]");
    }

    #[test]
    fn format_session_range_past_same_day_keeps_one_date() {
        use chrono::{Local, TimeZone};
        let now_local = Local
            .with_ymd_and_hms(2026, 5, 21, 18, 0, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let start = Local
            .with_ymd_and_hms(2026, 5, 19, 9, 0, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let last = Local
            .with_ymd_and_hms(2026, 5, 19, 11, 30, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let s = super::live::format_session_range(start, last, now_local);
        assert_eq!(s, "[05-19 09:00–11:30]");
    }

    #[test]
    fn live_session_last_activity_prefers_meta_last_over_pid_heartbeat() {
        use chrono::TimeZone;
        use std::path::PathBuf;
        // pid file's `updated_at` is recent (process re-activated) while
        // JSONL's last conversation entry predates it by days. The age
        // column must reflect the conversation, not the heartbeat.
        let jsonl = PathBuf::from("/tmp/test-83297480.jsonl");
        let conv_last = chrono::Utc
            .with_ymd_and_hms(2026, 5, 19, 10, 50, 0)
            .unwrap();
        let heartbeat = chrono::Utc.with_ymd_and_hms(2026, 5, 21, 8, 32, 0).unwrap();

        let mut state = create_test_state();
        state.original_daily_groups.clear();
        let mut sess = crate::test_helpers::helpers::make_session("tmp", None, Some("main"));
        sess.file_path = jsonl.clone();
        sess.day_last_timestamp = conv_last;
        state
            .original_daily_groups
            .push(crate::aggregator::DailyGroup {
                date: chrono::NaiveDate::from_ymd_opt(2026, 5, 19).unwrap(), // lint-ok: date-literal
                sessions: vec![sess],
            });

        let live = crate::infrastructure::live_sessions::LiveSession {
            session_id: "83297480".to_string(),
            jsonl_path: Some(jsonl),
            cwd: PathBuf::from("/tmp"),
            name: None,
            status: None,
            waiting_for: None,
            pid: 0,
            started_at: None,
            updated_at: Some(heartbeat),
            jsonl_mtime: Some(heartbeat),
            is_live: true,
            was_recently_live: false,
        };

        let now = chrono::Utc.with_ymd_and_hms(2026, 5, 22, 0, 0, 0).unwrap();
        let resolved = crate::view_model::live::live_session_last_activity(&state, &live, now);
        assert_eq!(
            resolved, conv_last,
            "meta.day_last_timestamp must beat updated_at / jsonl_mtime"
        );
    }

    #[test]
    fn format_session_range_cross_day_shows_both_dates() {
        use chrono::{Local, TimeZone};
        let now_local = Local
            .with_ymd_and_hms(2026, 5, 21, 18, 0, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let start = Local
            .with_ymd_and_hms(2026, 5, 20, 20, 0, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let last = Local
            .with_ymd_and_hms(2026, 5, 21, 10, 0, 0)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let s = super::live::format_session_range(start, last, now_local);
        assert_eq!(s, "[05-20 20:00–05-21 10:00]");
    }

    #[test]
    fn test_shorten_model_name_opus() {
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-opus-4-5-20251101"),
            "Opus 4.5"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-opus-4-1-20250805"),
            "Opus 4.1"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-opus-4-20250514"),
            "Opus 4"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-3-opus-20240229"),
            "Opus 3"
        );
    }

    #[test]
    fn test_shorten_model_name_sonnet() {
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-sonnet-4-5-20250929"),
            "Sonnet 4.5"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-sonnet-4-20250514"),
            "Sonnet 4"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-3-5-sonnet-20241022"),
            "Sonnet 3.5"
        );
    }

    #[test]
    fn test_shorten_model_name_haiku() {
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-haiku-4-5-20251001"),
            "Haiku 4.5"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-3-5-haiku-20241022"),
            "Haiku 3.5"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-3-haiku-20240307"),
            "Haiku 3"
        );
    }

    #[test]
    fn test_shorten_model_name_fallback_keeps_raw() {
        // Unknown family models keep their raw name so the UI can list
        // them individually with a "no pricing" badge.
        assert_eq!(
            crate::aggregator::normalize_model_name("unknown"),
            "unknown"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("some-future-model"),
            "some-future-model"
        );
        // Empty input still falls back to literal "unknown".
        assert_eq!(crate::aggregator::normalize_model_name(""), "unknown");
    }

    #[test]
    fn test_shorten_model_name_new_versions() {
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-opus-4-6-20260101"),
            "Opus 4.6"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-sonnet-5-20260101"),
            "Sonnet 5"
        );
        assert_eq!(
            crate::aggregator::normalize_model_name("claude-haiku-5-1-20260101"),
            "Haiku 5.1"
        );
    }

    // The logo walks only while fully formed, one column per step inside its
    // span, alternating legs, and is back at the centre when it stops.
    #[test]
    fn the_loading_logo_walks_out_and_back_home() {
        let home = LOGO_WALK_SPAN / 2;
        assert_eq!(logo_walk(0), (home, None));
        assert_eq!(logo_walk(LOGO_WALK.end), (home, None));
        let walk: Vec<(usize, Option<&str>)> = LOGO_WALK.map(logo_walk).collect();
        assert!(
            walk.iter()
                .all(|(x, legs)| *x <= LOGO_WALK_SPAN && legs.is_some())
        );
        assert_eq!(walk.first().map(|w| w.0), Some(home));
        assert_eq!(walk.last().map(|w| w.0), Some(home));
        assert!(walk.iter().any(|w| w.0 == 0) && walk.iter().any(|w| w.0 == LOGO_WALK_SPAN));
        assert!(walk.windows(2).all(|p| p[0].0.abs_diff(p[1].0) <= 1));
        let start = LOGO_WALK.start;
        assert_ne!(
            logo_walk(start).1,
            logo_walk(start + 2).1,
            "legs alternate per step"
        );
        assert!(LOGO_FORMED < start, "walks only once formed");
    }

    fn conv_msg(role: &str, blocks: Vec<ConversationBlock>) -> ConversationMessage {
        ConversationMessage {
            role: role.to_string(),
            blocks,
            timestamp: Some("10:00".to_string()),
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        }
    }

    #[test]
    fn a_long_conversation_keeps_the_newest_messages_up_to_the_line_cap() {
        let messages: Vec<ConversationMessage> = (0..6000)
            .map(|i| {
                conv_msg(
                    "user",
                    vec![ConversationBlock::Text(format!("message number {i}"))],
                )
            })
            .collect();
        let (lines, positions, flags) = render_conversation_lines(&messages, 80, None);
        assert_eq!(lines.len(), flags.len());
        assert_eq!(positions.last().map(|p| p.1), Some(5999));
        let first_kept = positions[0].1;
        let placeholder: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(placeholder, format!("... ({first_kept} earlier messages)"));
        // The placeholder is the one line beyond the cap; one more message would
        // push the kept window past it.
        let per_message = positions[1].0 - positions[0].0;
        assert!(lines.len() - 1 <= 10000);
        assert!(lines.len() - 1 + per_message > 10000);
        for pair in positions.windows(2) {
            assert_eq!(pair[1].1, pair[0].1 + 1);
        }
    }

    // `H/L` steps the Day list only; advertising it over a Live or Pinned list
    // names a key that does nothing there.
    #[test]
    fn the_conversation_footer_offers_day_stepping_only_over_the_day_list() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.conv_list_mode = crate::ConvListMode::Day;
        let footer = |state: &mut AppState| {
            render_to_text(state, 140, 45)
                .lines()
                .last()
                .unwrap_or_default()
                .to_string()
        };
        assert!(footer(&mut state).contains("H/L:day"));
        state.conv_list_mode = crate::ConvListMode::Live;
        assert!(
            !footer(&mut state).contains("H/L:day"),
            "dead key advertised"
        );
    }

    // The conversation view covers every tab, so none shows through its list.
    #[test]
    fn the_conversation_view_reads_the_same_over_every_tab() {
        let render_over = |tab: Tab| {
            let mut state = create_test_state();
            state.tab = tab;
            state.show_conversation = true;
            state.panes = vec![crate::ConversationPane::default()];
            render_to_text(&mut state, 140, 45)
        };
        let over_daily = render_over(Tab::Daily);
        for tab in [Tab::Dashboard, Tab::Insights, Tab::Live] {
            assert!(
                render_over(tab) == over_daily,
                "{} shows through",
                tab as usize
            );
        }
    }

    #[test]
    fn a_loading_pane_shows_centered_progress_then_preparing() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        let pane = crate::ConversationPane {
            file_path: Some(std::path::PathBuf::from("/tmp/loading.jsonl")),
            loading: true,
            load_total: 1000,
            ..Default::default()
        };
        pane.load_read
            .store(420, std::sync::atomic::Ordering::Relaxed);
        state.panes = vec![pane];
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("Loading conversation"), "{text}");
        assert!(text.contains(" 42%"), "{text}");
        assert!(text.contains("420 B / 1.0 KB"), "{text}");
        let row = text
            .lines()
            .position(|l| l.contains("Loading conversation"))
            .unwrap();
        assert!(
            row > 10,
            "vertically centered, not pinned to the top: row {row}"
        );

        state.panes[0]
            .load_read
            .store(1000, std::sync::atomic::Ordering::Relaxed);
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("Preparing conversation"), "{text}");
        assert!(text.contains("100%"), "{text}");
    }

    #[test]
    fn the_pane_header_names_its_day_and_adds_the_all_days_total_when_continued() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let mut newest = make_session("proj", Some("continued"), Some("main"));
        newest.day_first_timestamp = chrono::Utc::now();
        newest.day_last_timestamp = newest.day_first_timestamp;
        let mut older = newest.clone();
        older.day_first_timestamp -= chrono::Duration::days(1);
        let single = make_session("proj", Some("single"), Some("topic"));
        let groups = vec![
            make_daily_group(today, vec![newest.clone(), single.clone()]),
            make_daily_group(today - chrono::Duration::days(1), vec![older]),
        ];
        let header = |path: &std::path::Path| {
            let mut state = make_test_app_state(groups.clone());
            state.show_conversation = true;
            state.active_pane_index = Some(0);
            state.panes = vec![crate::ConversationPane {
                file_path: Some(path.to_path_buf()),
                messages: std::sync::Arc::new(vec![conv_msg(
                    "user",
                    vec![ConversationBlock::Text("hello".into())],
                )]),
                ..Default::default()
            }];
            render_to_text(&mut state, 140, 45)
        };
        let text = header(&newest.file_path);
        assert!(text.contains(" today "), "day scope missing: {text}");
        assert!(text.contains("Σ2d"), "all-days total missing: {text}");
        assert!(
            !header(&single.file_path).contains('Σ'),
            "single-day session"
        );
    }

    #[test]
    fn a_seeded_search_starts_on_the_day_the_hit_was_written() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        let now = chrono::Utc::now();
        let at = |days_back: i64, text: &str| {
            let mut m = conv_msg("user", vec![ConversationBlock::Text(text.into())]);
            m.timestamp_utc = Some(now - chrono::Duration::days(days_back));
            m
        };
        let mut pane = crate::ConversationPane {
            messages: std::sync::Arc::new(vec![
                at(5, "old target"),
                at(5, "old target again"),
                at(0, "fresh target"),
            ]),
            ..Default::default()
        };
        pane.search_mode = true;
        pane.search_input.set("target".to_string());
        pane.pending_search_scroll = true;
        pane.search_seed_day = Some(now.with_timezone(&chrono::Local).date_naive());
        state.panes = vec![pane];
        let _ = render_to_text(&mut state, 120, 35);
        let pane = &state.panes[0];
        assert_eq!(pane.search_matches[pane.search_current].0, 2);
        assert_eq!(pane.search_seed_day, None, "the seed applies once");
    }

    #[test]
    fn reply_latency_counts_from_an_injected_note_not_the_last_typed_prompt() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        let t0 = chrono::Utc::now() - chrono::Duration::days(1);
        let at = |role: &str, secs: i64, text: &str| {
            let mut m = conv_msg(role, vec![ConversationBlock::Text(text.into())]);
            m.timestamp_utc = Some(t0 + chrono::Duration::seconds(secs));
            m
        };
        let resumed = 23 * 3600;
        let mut pane = crate::ConversationPane {
            messages: std::sync::Arc::new(vec![
                at("user", 0, "typed"),
                at("meta", resumed, "Continue from where you left off."),
                at("assistant", resumed + 5, "reply"),
            ]),
            ..Default::default()
        };
        pane.compact = false;
        state.panes = vec![pane];
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("Δ5s"), "{text}");
        assert!(!text.contains("Δ23h"), "{text}");
    }

    #[test]
    fn seeded_async_load_peeks_and_centers_match() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        // Simulate the popup-seed path: pane exists but messages arrive later.
        let mut pane = crate::ConversationPane::default();
        pane.search_mode = true;
        pane.search_input.set("target".to_string());
        pane.pending_search_scroll = true;
        pane.scroll = usize::MAX;
        state.panes = vec![pane];
        // Draw once BEFORE messages arrive (loading frame).
        let _ = render_to_text(&mut state, 120, 35);
        // Messages land (async load completion) — mirror poll_pane_loads'
        // first-load branch exactly. A long tail after the match ensures a
        // stale end-of-transcript cursor can't drag the viewport back.
        let mut msgs = vec![
            conv_msg("user", vec![ConversationBlock::Text("intro".into())]),
            conv_msg(
                "assistant",
                vec![ConversationBlock::Text("has target inside".into())],
            ),
        ];
        for i in 0..60 {
            msgs.push(conv_msg(
                "user",
                vec![ConversationBlock::Text(format!("tail {i}"))],
            ));
        }
        state.panes[0].messages = std::sync::Arc::new(msgs);
        state.panes[0].rendered = None;
        state.panes[0].search_matches.clear();
        state.panes[0].search_current = 0;
        state.panes[0].search_saved_scroll = None;
        state.panes[0].scroll = usize::MAX;
        state.panes[0].selected_message = usize::MAX;
        let _ = render_to_text(&mut state, 120, 35);
        let pane = &state.panes[0];
        assert_eq!(
            pane.peek_expanded,
            Some(1),
            "peek after async load; matches={:?} pending={}",
            pane.search_matches,
            pane.pending_search_scroll
        );
        assert_eq!(
            pane.message_lines
                .get(pane.selected_message)
                .map(|&(_, m)| m),
            Some(1),
            "cursor lands on the matched message"
        );
        assert!(
            pane.scroll < 30,
            "viewport centered on the match near the top, not the tail: scroll={}",
            pane.scroll
        );
    }

    // The whole surface × size matrix must render without panicking:
    // small areas are where unsaturated layout arithmetic hides (lints
    // #5/#22 catch the grep-able shapes; this covers everything else).
    // Sizes: the two documented test sizes, the narrow reference, and a
    // pathological minimum.
    #[test]
    fn every_tab_and_popup_renders_at_every_size() {
        let sizes: [(u16, u16); 4] = [(140, 45), (120, 35), (60, 20), (40, 10)];
        let tabs = [
            crate::Tab::Dashboard,
            crate::Tab::Live,
            crate::Tab::Daily,
            crate::Tab::Insights,
        ];
        let popups: Vec<crate::ActivePopup> = vec![
            crate::ActivePopup::None,
            crate::ActivePopup::Help { scroll: 0 },
            crate::ActivePopup::detail(None),
            crate::ActivePopup::Summary { scroll: 0 },
            crate::ActivePopup::InsightsDetail { scroll: 0 },
            crate::ActivePopup::DashboardDetail,
            crate::ActivePopup::ProjectDetail {
                path: "~/proj".to_string(),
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
            crate::ActivePopup::TitleEdit {
                input: crate::TextInput::default(),
                path: std::path::PathBuf::from("/tmp/x.jsonl"),
                return_to: crate::TitleEditReturn::Root,
            },
        ];
        for &(w, h) in &sizes {
            for tab in tabs {
                for popup in &popups {
                    let mut state = create_test_state();
                    state.tab = tab;
                    state.active_popup = popup.clone();
                    let _ = render_to_text(&mut state, w, h);
                }
            }
        }
    }

    #[test]
    fn title_edit_popup_registers_its_click_area() {
        // `handle_mouse_click` treats a missing `active_popup_area` as
        // "clicked outside" and dismisses — an unregistered editor would
        // die on ANY click, dropping the typed text.
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::TitleEdit {
            input: crate::TextInput::default(),
            path: std::path::PathBuf::from("/tmp/x.jsonl"),
            return_to: crate::TitleEditReturn::Root,
        };
        let _ = render_to_text(&mut state, 120, 35);
        assert!(
            state.layout.active_popup_area.is_some(),
            "title editor must register its popup area for click hit-testing"
        );
    }

    #[test]
    fn pane_search_peek_opens_tool_group_head_for_inner_match() {
        // Tool-only messages fold into one compact row keyed by the run's
        // FIRST message; a match inside a later member must expand the head
        // or the row never opens.
        let mut state = create_test_state();
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        let msgs = vec![
            conv_msg("user", vec![ConversationBlock::Text("intro".into())]),
            conv_msg(
                "assistant",
                vec![ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Read".into(),
                    input_summary: "src/lib.rs".into(),
                }],
            ),
            conv_msg(
                "user",
                vec![ConversationBlock::ToolResult {
                    tool_use_id: String::new(),
                    content: "command not found: expected binary".into(),
                    is_error: true,
                }],
            ),
            conv_msg("assistant", vec![ConversationBlock::Text("done".into())]),
        ];
        let mut pane = crate::ConversationPane {
            messages: std::sync::Arc::new(msgs),
            ..Default::default()
        };
        pane.search_mode = true;
        pane.search_input.set("expected binary".to_string());
        pane.pending_search_scroll = true;
        state.panes = vec![pane];
        let _ = render_to_text(&mut state, 120, 35);
        let pane = &state.panes[0];
        assert_eq!(
            pane.search_matches.as_slice(),
            &[(2, 0)],
            "match sits on the second member of the tool run"
        );
        assert_eq!(
            pane.peek_expanded,
            Some(1),
            "peek keys the tool-run head, not the matched member"
        );
        assert!(pane.expanded.contains(&1));
        // The result CONTENT renders in the expanded group (`↳ …`), so the
        // matched text is visible and the current-match highlight has a
        // rendered occurrence to land on.
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("command not found: expected binary"),
            "tool-result content must render when the group is peeked: {text}"
        );
    }

    #[test]
    fn pane_search_peek_expands_only_current_match_message() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        let msgs = vec![
            conv_msg("user", vec![ConversationBlock::Text("intro line".into())]),
            conv_msg(
                "assistant",
                vec![ConversationBlock::Text(format!(
                    "{} target here",
                    "filler ".repeat(30)
                ))],
            ),
            conv_msg(
                "user",
                vec![ConversationBlock::Text("closing target".into())],
            ),
        ];
        let mut pane = crate::ConversationPane {
            messages: std::sync::Arc::new(msgs),
            ..Default::default()
        };
        pane.search_mode = true;
        pane.search_input.set("target".to_string());
        pane.pending_search_scroll = true;
        state.panes = vec![pane];

        let _ = render_to_text(&mut state, 120, 35);
        {
            let pane = &state.panes[0];
            assert_eq!(pane.peek_expanded, Some(1), "current match auto-expands");
            assert!(pane.expanded.contains(&1));
            assert_eq!(
                pane.message_lines
                    .get(pane.selected_message)
                    .map(|&(_, m)| m),
                Some(1),
                "cursor lands on the matched message"
            );
        }

        // Next match (message 2): the peek migrates, message 1 folds back.
        state.panes[0].search_current = 1;
        state.panes[0].pending_search_scroll = true;
        let _ = render_to_text(&mut state, 120, 35);
        let pane = &state.panes[0];
        assert_eq!(pane.peek_expanded, Some(2));
        assert!(!pane.expanded.contains(&1), "auto-peek folds back on move");
        assert!(pane.expanded.contains(&2));
    }

    #[test]
    fn pane_search_bar_carries_counter_and_key_hints() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        let msgs = vec![
            conv_msg("user", vec![ConversationBlock::Text("beta one".into())]),
            conv_msg(
                "assistant",
                vec![ConversationBlock::Text("beta two beta".into())],
            ),
        ];
        let mut pane = crate::ConversationPane {
            messages: std::sync::Arc::new(msgs),
            ..Default::default()
        };
        pane.search_mode = true;
        pane.search_input.set("beta".to_string());
        state.panes = vec![pane];
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("1/3"),
            "occurrence counter in the bar: {text}"
        );
        assert!(text.contains("Esc: close"), "key hints in the bar: {text}");
    }

    /// A compact row fits the pane after its cursor gutter and scrollbar, so a
    /// long CJK summary ends on its `…` instead of being cut at the edge.
    #[test]
    fn a_compact_row_leaves_room_for_the_gutter_and_scrollbar() {
        let long = "日本語の長いメッセージがペインの幅を超えて続く場合の表示確認用".repeat(4);
        let messages = vec![conv_msg("assistant", vec![ConversationBlock::Text(long)])];
        for width in [40u16, 81] {
            let (lines, _, _) =
                render_compact_lines(&messages, width, &std::collections::HashSet::new());
            let row = &lines[0];
            assert!(
                row.width() + 3 <= width as usize,
                "width {width}: {}",
                row.width()
            );
            let text: String = row.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(text.ends_with('…'), "{text}");
        }
    }

    // Stamped rows carry no time; a divider above them does, and it closes
    // the previous row's range so the cursor never lands on it.
    #[test]
    fn compact_rows_leave_the_time_to_a_divider() {
        let t0 = chrono::Utc::now();
        let mut messages = vec![
            conv_msg("user", vec![ConversationBlock::Text("first".into())]),
            conv_msg("assistant", vec![ConversationBlock::Text("second".into())]),
            conv_msg(
                "user",
                vec![ConversationBlock::Text("after a pause".into())],
            ),
        ];
        for (m, mins) in messages.iter_mut().zip([0, 1, 90]) {
            m.timestamp_utc = Some(t0 + chrono::Duration::minutes(mins));
        }
        let (lines, positions, _) =
            render_compact_lines(&messages, 60, &std::collections::HashSet::new());
        let text = |i: usize| {
            lines[i]
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        let row = |p: usize| text(positions[p].0);
        assert!(text(0).starts_with("── "), "{}", text(0));
        assert_eq!(row(0), "▸ You first");
        assert_eq!(positions[1].0 + 1, positions[2].0 - 1, "divider between");
        assert!(text(positions[2].0 - 1).starts_with("── "));
        assert_eq!(row(2), "▸ You after a pause");
    }

    // The pane's bottom border carries the cursor row's time.
    #[test]
    fn the_pane_border_shows_the_cursor_rows_time() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        let t0 = chrono::Utc::now();
        let mut msgs = vec![
            conv_msg("user", vec![ConversationBlock::Text("one".into())]),
            conv_msg("assistant", vec![ConversationBlock::Text("two".into())]),
        ];
        for (m, mins) in msgs.iter_mut().zip([0, 5]) {
            m.timestamp_utc = Some(t0 + chrono::Duration::minutes(mins));
        }
        state.panes = vec![crate::ConversationPane {
            messages: std::sync::Arc::new(msgs),
            selected_message: 1,
            ..Default::default()
        }];
        let text = render_to_text(&mut state, 140, 45);
        let at = (t0 + chrono::Duration::minutes(5))
            .with_timezone(&Local)
            .format("%H:%M");
        assert!(text.contains(&format!("msg 2/2 · {at}")), "{text}");
    }

    // The `[i]` a pane draws is where a click opens the detail, side by side
    // or stacked: the draw records the button and the click reads it back.
    #[test]
    fn a_click_on_the_drawn_info_button_opens_the_detail() {
        for (w, h) in [(140u16, 45u16), (40, 90)] {
            let mut state = create_test_state();
            state.show_conversation = true;
            state.active_pane_index = Some(0);
            let path = state
                .daily_groups
                .iter()
                .flat_map(|g| &g.sessions)
                .next()
                .expect("a session")
                .file_path
                .clone();
            let msgs = vec![conv_msg(
                "user",
                vec![ConversationBlock::Text("one".into())],
            )];
            state.panes = vec![crate::ConversationPane {
                messages: std::sync::Arc::new(msgs),
                file_path: Some(path),
                ..Default::default()
            }];
            let buffer = render_buffer(&mut state, w, h);
            let at = (0..h)
                .flat_map(|y| (0..w.saturating_sub(2)).map(move |x| (x, y)))
                .find(|&(x, y)| {
                    (x..x + 3)
                        .map(|c| buffer[(c, y)].symbol())
                        .collect::<String>()
                        == "[i]"
                })
                .unwrap_or_else(|| panic!("{w}x{h}: no [i] drawn"));
            crate::handlers::mouse::handle_mouse_click(&mut state, at.0 + 1, at.1);
            assert!(state.show_detail(), "{w}x{h}: the click missed the button");
        }
    }

    #[test]
    fn compact_lines_one_per_message_until_expanded() {
        let long = "The 5m and 1h cache write split was being dropped in the \
                    per-model fold so calculate_cost reported zero cache-write cost"
            .to_string();
        let messages = vec![
            conv_msg("user", vec![ConversationBlock::Text("fix the bug".into())]),
            conv_msg("assistant", vec![ConversationBlock::Text(long.clone())]),
            conv_msg(
                "assistant",
                vec![ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Edit".into(),
                    input_summary: "aggregator/stats.rs".into(),
                }],
            ),
        ];
        let expanded = std::collections::HashSet::new();

        // Collapsed: exactly one line per message (3) + nothing else.
        let (lines, positions, _) = render_compact_lines(&messages, 80, &expanded);
        assert_eq!(positions.len(), 3, "one position per message");
        assert_eq!(lines.len(), 3, "collapsed compact = one line each");
        let row0: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            row0.starts_with('▸'),
            "collapsed caret leads the row: {row0:?}"
        );
        assert!(row0.contains("You") && row0.contains("fix the bug"));
        // The long assistant message is truncated to one line (ends with …).
        let row1: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            row1.contains('…'),
            "long message collapsed + truncated: {row1:?}"
        );
        let row2: String = lines[2].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(row2.contains("⚙ Edit"), "tool message summary: {row2:?}");

        // Expand message 1 → its full text wraps over several extra lines.
        let mut expanded = std::collections::HashSet::new();
        expanded.insert(1);
        let (lines2, _, _) = render_compact_lines(&messages, 80, &expanded);
        assert!(
            lines2.len() > 3,
            "expanded message must add body lines: {} lines",
            lines2.len()
        );
        let joined: String = lines2
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            joined.contains("calculate_cost reported zero"),
            "expanded body must show the full text"
        );
    }

    #[test]
    fn reposition_scroll_aligns_by_message_height_and_read_direction() {
        use super::conversation::reposition_scroll_for_selection as r;
        let vh = 10;
        // Already partly on screen → never moves (decoupled cursor/viewport).
        assert_eq!(r(5, vh, 3, 8), 5, "fully in view stays put");
        assert_eq!(
            r(10, vh, 5, 30),
            10,
            "tall msg straddling the fold stays put"
        );
        // Entirely below the fold.
        assert_eq!(
            r(0, vh, 20, 60),
            20,
            "tall below → top-align (read from start)"
        );
        assert_eq!(
            r(0, vh, 20, 25),
            15,
            "short below → bottom-align just into view"
        );
        // Entirely above the fold.
        assert_eq!(
            r(50, vh, 0, 40),
            30,
            "tall above → bottom-align (resume upward)"
        );
        assert_eq!(r(50, vh, 40, 45), 40, "short above → top-align");
    }

    #[test]
    fn compact_folds_tool_result_into_use_row() {
        // A tool-use message followed by its result message must render as ONE
        // row (⚙ + status icon), not two — the result line is folded away.
        let messages = vec![
            conv_msg(
                "assistant",
                vec![ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Edit".into(),
                    input_summary: "src/state.rs".into(),
                }],
            ),
            conv_msg(
                "user",
                vec![ConversationBlock::ToolResult {
                    tool_use_id: String::new(),
                    content: "The file has been updated successfully.".into(),
                    is_error: false,
                }],
            ),
        ];
        let expanded = std::collections::HashSet::new();
        let (lines, positions, _) = render_compact_lines(&messages, 80, &expanded);
        assert_eq!(positions.len(), 1, "result message folded out of the list");
        assert_eq!(lines.len(), 1, "use + result collapse to one row");
        let row: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(row.contains("⚙ Edit") && row.contains('✓'), "row: {row:?}");
        assert!(
            !row.contains("updated successfully"),
            "result content must not appear on the collapsed row: {row:?}"
        );
    }

    #[test]
    fn compact_groups_consecutive_tool_calls() {
        // A run of tool calls collapses to one counted row; expanding shows
        // each call. An error anywhere flips the group status to ✗.
        let tool = |name: &str, arg: &str| {
            conv_msg(
                "assistant",
                vec![ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: name.into(),
                    input_summary: arg.into(),
                }],
            )
        };
        let result = |err: bool| {
            conv_msg(
                "user",
                vec![ConversationBlock::ToolResult {
                    tool_use_id: String::new(),
                    content: "out".into(),
                    is_error: err,
                }],
            )
        };
        let messages = vec![
            tool("Read", "a.rs"),
            result(false),
            tool("Read", "b.rs"),
            result(false),
            tool("Edit", "a.rs"),
            result(true),
        ];
        let expanded = std::collections::HashSet::new();
        let (lines, positions, _) = render_compact_lines(&messages, 100, &expanded);
        assert_eq!(positions.len(), 1, "the whole run is one row");
        assert_eq!(lines.len(), 1);
        let row: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            row.contains("3 tools") && row.contains("Read×2"),
            "row: {row:?}"
        );
        assert!(
            row.contains("Edit") && row.contains('✗'),
            "any error → ✗: {row:?}"
        );

        // Expand → one detail line per call (3) + header + blank.
        let mut expanded = std::collections::HashSet::new();
        expanded.insert(0);
        let (lines2, _, _) = render_compact_lines(&messages, 100, &expanded);
        let detail = lines2
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .filter(|l| l.contains("⚙") && l.contains(".rs") && !l.contains("tools"))
            .count();
        assert_eq!(detail, 3, "expanded group shows each call");
    }

    // An expanded run shows each call in full: every input field, then its
    // result named after the call with how long it took, then every line.
    #[test]
    fn an_expanded_tool_run_shows_each_call_in_full() {
        let at =
            |secs: i64| Some(chrono::DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap());
        let mut call = conv_msg(
            "assistant",
            vec![ConversationBlock::ToolUse {
                id: "c1".into(),
                name: "Bash".into(),
                input_summary: "make test".into(),
                input: vec![
                    ("command".into(), "make test".into()),
                    ("description".into(), "Run the tests".into()),
                ],
            }],
        );
        call.timestamp_utc = at(0);
        let mut answer = conv_msg(
            "user",
            vec![ConversationBlock::ToolResult {
                tool_use_id: "c1".into(),
                content: format!(
                    "\n\n{}\n\n\n\nlast\n\n",
                    (1..=40)
                        .map(|n| format!("out {n}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
                is_error: false,
            }],
        );
        answer.timestamp_utc = at(12);
        let messages = vec![call, answer];
        let expanded: std::collections::HashSet<usize> = [0].into_iter().collect();
        let (lines, _, _) = render_compact_lines(&messages, 100, &expanded);
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let has = |needle: &str| text.iter().any(|l| l.contains(needle));
        // The call's header carries its result and its description; the
        // description is not repeated below, the command is.
        assert!(has("⚙ Bash ✓ 12.0s  Run the tests"), "{text:#?}");
        assert!(has("command: make test"), "{text:#?}");
        assert!(!has("description:") && !has("↳"), "{text:#?}");
        assert!(
            has("│ out 1") && has("│ out 40") && has("│ last"),
            "{text:#?}"
        );
        // Blank lines: none at the ends, a run folds to one.
        let out: Vec<&String> = text.iter().filter(|l| l.contains('│')).collect();
        assert!(out.first().is_some_and(|l| l.contains("out 1")), "{out:#?}");
        assert!(out.last().is_some_and(|l| l.contains("last")), "{out:#?}");
        let blank_rows = out.iter().filter(|l| l.trim_end().ends_with('│')).count();
        assert_eq!(blank_rows, 1, "{out:#?}");
        assert!(
            !text.last().is_some_and(|l| l.trim().is_empty()),
            "no trailing blank row"
        );
    }

    // A result whose call sits in a preceding (mixed) message still names the
    // call it answers; it has no call header in its own run to join.
    #[test]
    fn a_result_apart_from_its_call_names_the_call() {
        let call = conv_msg(
            "assistant",
            vec![
                ConversationBlock::Text("Running it.".into()),
                ConversationBlock::ToolUse {
                    id: "c9".into(),
                    name: "Grep".into(),
                    input_summary: "needle".into(),
                    input: vec![("pattern".into(), "needle".into())],
                },
            ],
        );
        let answer = conv_msg(
            "user",
            vec![ConversationBlock::ToolResult {
                tool_use_id: "c9".into(),
                content: "hit".into(),
                is_error: true,
            }],
        );
        let messages = vec![call, answer];
        let expanded: std::collections::HashSet<usize> = [1].into_iter().collect();
        let (lines, _, _) = render_compact_lines(&messages, 100, &expanded);
        let text: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(text.iter().any(|l| l.contains("↳ Grep ✗")), "{text:#?}");
        assert!(text.iter().any(|l| l.contains("│ hit")), "{text:#?}");
    }

    // Code in a tool's output reads by its indentation: every wrapped piece
    // keeps the line's leading whitespace, a tab as four columns.
    #[test]
    fn tool_output_keeps_its_indentation() {
        assert_eq!(
            wrap_keeping_indent("    let x = 1;", 40),
            vec!["    let x = 1;"]
        );
        assert_eq!(wrap_keeping_indent("\tfoo", 40), vec!["    foo"]);
        let wrapped = wrap_keeping_indent("  aaaa bbbb cccc dddd", 12);
        assert!(
            wrapped.len() > 1 && wrapped.iter().all(|p| p.starts_with("  ")),
            "{wrapped:?}"
        );
        let mut lines = Vec::new();
        let mut flags = Vec::new();
        push_tool_output(
            "fn main() {\n    body();\n}",
            false,
            80,
            &mut lines,
            &mut flags,
        );
        let rows: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(rows[1], "  │     body();", "{rows:#?}");
    }

    // theme function tests
    #[test]
    fn test_model_color_opus() {
        assert_eq!(model_color("claude-opus-4-5"), theme::MODEL_OPUS);
        assert_eq!(model_color("opus"), theme::MODEL_OPUS);
    }

    #[test]
    fn text_roles_keep_their_brightness_order() {
        let luma = |c: Color| match c {
            Color::Rgb(r, g, b) => u32::from(r) + u32::from(g) + u32::from(b), // lint-ok: raw-rgb — a pattern, not a color
            _ => panic!("theme colors are RGB"),
        };
        // Unread filler < secondary figures < labels < values < titles: a value
        // that renders darker than its own label reads as the less important.
        let ladder = [
            theme::FAINT,
            theme::META,
            theme::LABEL,
            theme::VALUE,
            theme::TITLE,
        ];
        for pair in ladder.windows(2) {
            assert!(
                luma(pair[0]) < luma(pair[1]),
                "{:?} !< {:?}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(theme::TIME, theme::META);
        assert_eq!(theme::SESSION_ID, theme::META);
        assert_eq!(theme::PLACEHOLDER, theme::LABEL);
    }

    #[test]
    fn model_color_accepts_normalized_display_names() {
        // The project-detail popup keys its model map by `normalize_model_name`,
        // so the colour lookup sees "Opus 5", not the raw id.
        for raw in ["claude-opus-5", "claude-sonnet-4-6", "claude-haiku-4-5"] {
            let display = crate::aggregator::normalize_model_name(raw);
            assert_eq!(
                model_color(&display),
                model_color(raw),
                "{display} must colour like {raw}"
            );
            assert_ne!(
                model_color(&display),
                theme::LABEL,
                "{display} fell through to the unpriced/unknown colour"
            );
        }
    }

    #[test]
    fn test_model_color_sonnet() {
        assert_eq!(model_color("claude-sonnet-4"), theme::MODEL_SONNET);
        assert_eq!(model_color("sonnet"), theme::MODEL_SONNET);
        for m in [
            "claude-fable-5-1",
            "Fable 5",
            "claude-mythos-5-1",
            "Mythos 5",
        ] {
            assert_eq!(model_color(m), theme::MODEL_FABLE, "{m}");
        }
    }

    #[test]
    fn test_model_color_haiku() {
        assert_eq!(model_color("claude-haiku-4"), theme::MODEL_HAIKU);
        assert_eq!(model_color("haiku"), theme::MODEL_HAIKU);
    }

    #[test]
    fn test_model_color_unknown() {
        assert_eq!(model_color("unknown-model"), theme::LABEL);
    }

    #[test]
    fn test_cost_style_critical() {
        assert_eq!(cost_style(500.0).fg, Some(theme::CRITICAL));
    }

    #[test]
    fn test_cost_style_danger() {
        assert_eq!(cost_style(200.0).fg, Some(theme::DANGER));
    }

    #[test]
    fn test_cost_style_error() {
        assert_eq!(cost_style(80.0).fg, Some(theme::ERROR));
    }

    #[test]
    fn test_cost_style_warning() {
        assert_eq!(cost_style(30.0).fg, Some(theme::WARNING));
    }

    #[test]
    fn test_cost_style_success() {
        assert_eq!(cost_style(10.0).fg, Some(theme::SUCCESS));
    }

    // The badge and the Daily tab's own `Sessions (n/N)` header describe the
    // same day, so a subagent-inclusive badge reads as a different day's
    // figure. Rendered, not computed from the fixture: the point is what the
    // tab bar prints.
    #[test]
    fn daily_tab_badge_counts_the_same_sessions_the_daily_header_does() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let today = chrono::Local::now().date_naive();
        let user = make_session_with_tokens("proj", 1, 1, "claude-opus-5");
        let mut subs = vec![user];
        for i in 0..4 {
            let mut sub = make_session_with_tokens("proj", 1, 1, "claude-opus-5");
            sub.is_subagent = true;
            sub.file_path = std::path::PathBuf::from(format!("/s/sub{i}.jsonl"));
            subs.push(sub);
        }
        let mut state =
            crate::test_helpers::helpers::make_test_app_state(vec![make_daily_group(today, subs)]);

        let text = render_to_text(&mut state, 140, 45);
        let bar = text.lines().nth(1).unwrap_or_default().to_string();
        assert!(
            bar.contains("Daily (1)"),
            "badge should show the 1 user session, not the 5 rows: {bar:?}"
        );
    }

    // The chip occupies the `f:Filter` slot, so it has to carry the key.
    #[test]
    fn the_filter_chip_keeps_the_key_while_a_filter_is_active() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        for filter in [
            crate::PeriodFilter::All,
            crate::PeriodFilter::Today,
            crate::PeriodFilter::Custom(today, Some(today)),
        ] {
            state.period_filter = filter;
            let text = render_to_text(&mut state, 140, 45);
            let bar = text.lines().nth(1).unwrap_or_default().to_string();
            assert!(
                bar.contains("f:"),
                "no way back to the filter popup with {filter:?}: {bar:?}"
            );
        }
    }

    // The AI summary prompt asks for markdown, so the popup renders it. Showing
    // the source put `##` and `**` in front of the reader.
    #[test]
    fn summary_lines_render_the_markdown_the_prompt_asks_for() {
        let text = "## Goal\nship it\n- first item\n* second item\n**none** recorded\nplain";
        let lines = super::popups::summary_lines(text);
        let flat: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();

        assert_eq!(flat[0], "Goal", "the `##` marker is consumed");
        assert_eq!(flat[1], "ship it");
        assert_eq!(flat[2], "• first item", "`-` becomes a bullet");
        assert_eq!(flat[3], "• second item", "`*` becomes a bullet too");
        assert_eq!(flat[4], "none recorded", "the `**` markers are consumed");
        assert_eq!(flat[5], "plain");

        // The heading and the bold run have to actually be bold, or consuming
        // the markers would just delete the emphasis.
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.style.add_modifier.contains(Modifier::BOLD)),
            "heading is not bold"
        );
        assert!(
            lines[4]
                .spans
                .iter()
                .any(|s| s.style.add_modifier.contains(Modifier::BOLD)),
            "bold run is not bold"
        );
    }

    // A generation cut mid-emphasis must not restyle the rest of the line.
    #[test]
    fn summary_lines_leave_an_unmatched_marker_literal() {
        let lines = super::popups::summary_lines("**cut off here");
        let flat: String = lines[0]
            .spans
            .iter()
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(flat, "**cut off here");
        assert!(
            !lines[0]
                .spans
                .iter()
                .any(|s| s.style.add_modifier.contains(Modifier::BOLD)),
            "an unmatched marker must not bold anything"
        );
    }

    // Four zeroes read the same whether the tool is broken or the machine has
    // never run Claude Code. The guidance must appear only in the empty case —
    // a caption on every launch would be noise for everyone else.
    #[test]
    fn the_overview_names_the_search_path_only_when_nothing_was_found() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};

        let mut empty = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        empty.loading = false;
        let text = render_to_text(&mut empty, 140, 45);
        assert!(text.contains("No Claude Code sessions found"), "{text}");
        assert!(
            text.contains("~/.claude/projects"),
            "the path has to be named"
        );
        // The panel's inner height is two; a third line would be clipped away.
        assert_eq!(
            super::dashboard::empty_dashboard_lines().len(),
            2,
            "the Overview panel only has two inner rows"
        );

        let today = chrono::Local::now().date_naive();
        let mut filled = crate::test_helpers::helpers::make_test_app_state(vec![make_daily_group(
            today,
            vec![make_session_with_tokens("proj", 10, 10, "claude-opus-5")],
        )]);
        filled.loading = false;
        let text = render_to_text(&mut filled, 140, 45);
        assert!(
            !text.contains("No Claude Code sessions found"),
            "guidance leaked into a populated dashboard"
        );
        assert!(text.contains("active days"), "the cards still render");
        let t = &filled.stats.total_tokens;
        let (work, total) = (
            crate::format_number(t.work_tokens()),
            crate::format_number(t.all_tokens()),
        );
        let rows: Vec<&str> = text.lines().collect();
        let (values, labels) = rows
            .windows(2)
            .map(|w| (w[0], w[1]))
            .find(|(_, l)| l.contains("work tokens"))
            .expect("token cards");
        // One value over one label: each number sits over the label naming it.
        for (value, label) in [(&work, "work tokens"), (&total, "total tokens")] {
            let l = labels.find(label).expect(label);
            assert!(
                values
                    .get(l..l + label.len())
                    .is_some_and(|over| over.contains(value.as_str())),
                "{value} not over {label}:\n{values}\n{labels}"
            );
        }
        let narrow = render_to_text(&mut filled, 60, 45);
        assert!(
            narrow.contains("work tokens") && !narrow.contains("total tokens"),
            "a narrow overview keeps four whole labels: {narrow}"
        );

        // A filter matching nothing empties the view, not the disk.
        filled.daily_groups.clear();
        let text = render_to_text(&mut filled, 140, 45);
        assert!(
            !text.contains("No Claude Code sessions found"),
            "an empty filter result was reported as a missing install"
        );
    }

    #[test]
    fn breakdown_bar_never_vanishes_for_a_non_zero_share() {
        use super::breakdown_bar_len;
        assert_eq!(breakdown_bar_len(0.0), 0, "a zero share draws nothing");
        for pct in [0.01f64, 1.0, 13.0, 16.6] {
            assert!(
                breakdown_bar_len(pct) >= 1,
                "{pct}% rounded away to a blank row"
            );
        }
        assert_eq!(breakdown_bar_len(100.0), 3, "a full share fills the column");
    }

    // Key dispatch is exclusive, so a tab footer advertising `←→` / `Enter`
    // while a modal is up names keys that cannot fire. Every blocking variant
    // has to collapse the bar, and every non-blocking one has to leave it.
    #[test]
    fn tab_footer_collapses_for_every_blocking_popup() {
        use crate::ActivePopup;
        let pairs = [("?", "help"), ("q", "quit"), ("←→", "panel")];
        let full = help_bar(&pairs).spans.len();
        let mut state = create_test_state();

        // Every blocking variant, so making one non-blocking by mistake fails
        // here instead of shipping a footer that lies on that popup.
        for popup in [
            ActivePopup::Help { scroll: 0 },
            ActivePopup::ProjectDetail {
                path: "p".into(),
                scroll: 0,
                cursor: 0,
            },
            ActivePopup::Summary { scroll: 0 },
            ActivePopup::detail(None),
            ActivePopup::DashboardDetail,
            ActivePopup::InsightsDetail { scroll: 0 },
            ActivePopup::TitleEdit {
                input: crate::state::TextInput::default(),
                path: std::path::PathBuf::from("p"),
                return_to: crate::state::TitleEditReturn::Root,
            },
        ] {
            state.active_popup = popup;
            let bar = tab_help_lines(&state, u16::MAX, &pairs).remove(0);
            let text: String = bar.spans.iter().map(|s| s.content.to_string()).collect();
            assert!(
                bar.spans.len() < full && text.contains("Esc"),
                "blocking popup kept the tab bar: {text:?}"
            );
        }

        for popup in [
            ActivePopup::None,
            ActivePopup::ProjectPopup {
                selected: 0,
                scroll: 0,
                query: crate::state::TextInput::default(),
            },
        ] {
            state.active_popup = popup;
            assert_eq!(
                tab_help_lines(&state, u16::MAX, &pairs)[0].spans.len(),
                full,
                "non-blocking popup collapsed the tab bar"
            );
        }
    }

    fn create_test_state() -> crate::AppState {
        use crate::aggregator::{DailyGroup, SessionInfo, TokenStats};

        let today = chrono::Local::now().date_naive();
        let first_date = today - chrono::Duration::days(9); // 10 calendar days

        let mut hourly_work = std::collections::HashMap::new();
        hourly_work.insert(10u8, 3000u64);
        hourly_work.insert(11u8, 3000u64);

        let mut day_tokens_by_model = std::collections::HashMap::new();
        day_tokens_by_model.insert(
            "claude-sonnet-4-20250514".to_string(),
            crate::aggregator::ModelTokens {
                input_tokens: 4000,
                output_tokens: 800,
                cache_creation_tokens: 0,
                cache_read_tokens: 0,
                cache_creation_5m_tokens: 0,
                cache_creation_1h_tokens: 0,
                non_standard_speed: false,
            },
        );

        let mut day_tool_usage = std::collections::HashMap::new();
        day_tool_usage.insert("Bash".to_string(), 5);

        let mut day_language_usage = std::collections::HashMap::new();
        day_language_usage.insert("Rust".to_string(), 10);
        day_language_usage.insert("TypeScript".to_string(), 5);

        let mut day_extension_usage = std::collections::HashMap::new();
        day_extension_usage.insert("rs".to_string(), 10);
        day_extension_usage.insert("ts".to_string(), 3);
        day_extension_usage.insert("tsx".to_string(), 2);

        let session = SessionInfo {
            verified_cwd: None,
            file_path: std::path::PathBuf::from("/tmp/test.jsonl"),
            project_name: "test-project".to_string(),
            git_branch: None,
            session_first_timestamp: chrono::Utc::now() - chrono::Duration::hours(1),
            model: Some("claude-sonnet-4-20250514".to_string()),
            day_input_tokens: 5000,
            day_output_tokens: 1000,
            day_user_msgs: 0,
            day_prompts: 0,
            day_tool_errors: 0,
            day_tool_successes: 0,
            day_assistant_msgs: 0,
            day_tokens_by_model,
            day_hourly_activity: std::collections::HashMap::new(),
            day_hourly_work_tokens: hourly_work,
            day_tool_usage,
            day_language_usage,
            day_extension_usage,
            day_first_timestamp: chrono::Utc::now() - chrono::Duration::hours(1),
            day_last_timestamp: chrono::Utc::now(),
            summary: None,
            custom_title: None,
            ai_title: None,
            last_user_message: None,
            first_user_message: None,
            is_subagent: false,
            parent_path: None,
            is_continued: false,
            line_churn: Default::default(),
        };

        let group = DailyGroup {
            date: today,
            sessions: vec![session],
        };

        let past_group = DailyGroup {
            date: first_date,
            sessions: vec![],
        };

        let mut stats = crate::aggregator::Stats::default();
        stats.total_tokens = TokenStats {
            input_tokens: 50000,
            output_tokens: 10000,
            cache_creation_tokens: 0,
            cache_read_tokens: 40000,
            cache_creation_5m_tokens: 0,
            cache_creation_1h_tokens: 0,
            non_standard_speed: false,
        };
        stats.tool_success_count = 90;
        stats.tool_error_count = 10;
        stats.total_sessions_count = 10;
        stats.tool_usage.insert("Bash".to_string(), 50);
        stats.tool_usage.insert("Read".to_string(), 30);
        stats.language_usage.insert("Rust".to_string(), 120);
        stats.language_usage.insert("TypeScript".to_string(), 85);
        stats.language_usage.insert("Other".to_string(), 30);
        stats.extension_usage.insert("rs".to_string(), 120);
        stats.extension_usage.insert("ts".to_string(), 60);
        stats.extension_usage.insert("tsx".to_string(), 25);
        stats.extension_usage.insert("example".to_string(), 15);
        stats.extension_usage.insert("xyz".to_string(), 10);
        stats.extension_usage.insert("abc".to_string(), 5);

        let mut aggregated_model_tokens = std::collections::HashMap::new();
        aggregated_model_tokens.insert(
            "Sonnet 4".to_string(),
            TokenStats {
                input_tokens: 40000,
                output_tokens: 10000,
                cache_creation_tokens: 0,
                cache_read_tokens: 0,
                cache_creation_5m_tokens: 0,
                cache_creation_1h_tokens: 0,
                non_standard_speed: false,
            },
        );

        let daily_groups = vec![past_group, group];
        let daily_costs = vec![(today, 10.0), (first_date, 5.0)];
        let model_costs = vec![("Sonnet 4".to_string(), 100.0)];

        // Start from the shared fixture (every zero/empty/None field) and
        // override only the ~16 fields this Insights-render test cares about.
        // `make_test_app_state` is the single exhaustive non-production
        // AppState literal; new_initial remains the compiler-enforced field
        // parity site (state.rs invariant).
        let mut state = crate::test_helpers::helpers::make_test_app_state(daily_groups.clone());
        state.tab = crate::Tab::Insights;
        state.stats = stats.clone();
        state.total_cost = 100.0;
        state.model_costs = model_costs.clone();
        state.aggregated_model_tokens = aggregated_model_tokens.clone();
        state.daily_costs = daily_costs.clone();
        state.data_limit = 50;
        state.project_list = vec![
            ("~/projects/app-a".to_string(), 50000, today),
            (
                "~/projects/other-project".to_string(),
                20000,
                today - chrono::Duration::days(3),
            ),
        ];
        state.original_daily_costs = daily_costs;
        state.original_stats = stats;
        state.original_total_cost = 100.0;
        state.original_model_costs = model_costs;
        state.original_aggregated_model_tokens = aggregated_model_tokens;
        state
    }

    #[test]
    fn the_dashboard_draws_every_panel() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 140, 45);
        for title in ["◇ Hourly avg", "◇ Projects ", "◇ Models "] {
            assert!(text.contains(title), "missing {title}:\n{text}");
        }
    }

    fn render_to_text(state: &mut crate::AppState, width: u16, height: u16) -> String {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, state)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    // Golden footers: the exact bottom-bar text per tab, in the documented
    // `key:action` single-space format. Written against the hand-rolled span
    // lists BEFORE the help_bar consolidation so the refactor is provably
    // byte-identical; afterwards they pin the helper's spacing rules.
    #[test]
    fn tab_footers_render_exact_golden_strings() {
        let cases: [(crate::Tab, &str); 3] = [
            (
                crate::Tab::Dashboard,
                " ?:help q:quit ←→:panel ↑↓:scroll Enter:detail /:search m:pins",
            ),
            (
                crate::Tab::Daily,
                " ?:help q:quit ←→:day ↑↓:session Enter:info s:summary S:day-summary y:copy-resume t:title /:search Space:pin m:pins",
            ),
            (
                crate::Tab::Insights,
                " ?:help q:quit ←→:panel Enter:detail /:search m:pins",
            ),
        ];
        for (tab, golden) in cases {
            let mut state = create_test_state();
            state.tab = tab;
            let text = render_to_text(&mut state, 140, 45);
            assert!(
                text.contains(golden),
                "footer golden mismatch for tab — expected {golden:?} in:\n{}",
                text.lines().rev().take(3).collect::<Vec<_>>().join("\n")
            );
        }
    }

    // The Live tab count is unknown until the first live poll returns; a
    // hardcoded 0 that flips to the real number a moment later reads as a
    // glitch, so the badge must stay hidden until the poll lands.
    #[test]
    fn live_tab_count_hidden_until_first_poll() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            !text.contains("Live ("),
            "no count before the first live poll: {text}"
        );

        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.live_last_update = Some(std::time::Instant::now());
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("Live (0)"),
            "count appears once the poll has landed: {text}"
        );
    }

    // A float cost can carry a tiny negative value; unclamped it renders
    // as the nonsensical "-0.00" in the block header segment.
    // A 6-digit language count in a 5-wide cell would be cut to its first
    // digits and read as a much smaller number; K/M formatting keeps the
    // magnitude visible (and the % column consistent with the count).
    #[test]
    fn languages_panel_formats_large_counts() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.stats.language_usage.insert("C".to_string(), 132_500);
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            !text.contains("13250"),
            "raw-cut 6-digit count must not render: {text}"
        );
        assert!(
            text.contains("132K") || text.contains("133K"),
            "count renders K-formatted: {text}"
        );
    }

    // The Activity panel's bottom border carries a left date label and a
    // right-aligned intensity legend; the legend must drop (not overlap the
    // date) when the panel can't fit both.
    #[test]
    fn activity_legend_shown_wide_dropped_narrow() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        let wide = render_to_text(&mut state, 140, 45);
        assert!(wide.contains("Less"), "intensity legend at 140 cols");

        // 30 cols leaves the panel narrower than date + legend; the date
        // keeps the border line and the legend must drop, not overlap it.
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        let narrow = render_to_text(&mut state, 30, 20);
        assert!(
            !narrow.contains("Less"),
            "legend must drop when date + legend can't both fit"
        );
    }

    #[test]
    fn format_cost_marked_surfaces_unknown_pricing() {
        // Fully unknown → "$?", partially priced → lower bound + "*",
        // fully priced → plain format_cost.
        assert_eq!(format_cost_marked(0.0, true, 0), "$?");
        assert_eq!(format_cost_marked(5.0, true, 0), "$5.0*");
        assert_eq!(format_cost_marked(5.0, false, 0), "$5.0");
    }

    // A session whose model has no pricing entry must show "$?" in the Daily
    // list — a silent $0 reads as "this session was free", which is wrong.
    #[test]
    fn daily_row_long_title_truncates_with_single_ellipsis() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let mut session = make_session_with_tokens("~/proj", 1000, 500, "claude-sonnet-4-20250514");
        // Wider than any summary column so the truncation path must fire.
        session.custom_title = Some("word ".repeat(60));
        let mut state = make_test_app_state(vec![make_daily_group(date, vec![session])]);
        state.tab = crate::Tab::Daily;
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains('…'), "long title must end with an ellipsis");
        assert!(
            !text.contains("…."),
            "ellipsis must never be followed by extra dots"
        );
    }

    // A narrow Daily stacks its panels instead of hiding the chart: the
    // focused panel stays on screen, and one stacked off screen keeps a
    // zero-height rect, so ↑ can reach it while no click lands there.
    #[test]
    fn a_narrow_daily_stacks_its_panels_and_keeps_the_focused_one_on_screen() {
        use crate::state::DailyPanel;
        let mut state = create_test_state();
        state.tab = crate::Tab::Daily;
        state.daily_panel = DailyPanel::Activity;
        render_to_text(&mut state, 70, 45);
        let chart = state.layout.activity_panel_area.expect("chart laid out");
        assert_eq!((chart.width, state.daily_panel), (70, DailyPanel::Activity));
        assert!(chart.height > 0);

        state.daily_panel = DailyPanel::Sessions;
        let text = render_to_text(&mut state, 40, 24);
        let chart = state.layout.activity_panel_area.expect("chart laid out");
        assert_eq!(chart.height, 0, "scrolled off:\n{text}");
        assert!(state.layout.session_list_area.is_some(), "{text}");
        let (_, chip) = *state
            .layout
            .stack_strip
            .iter()
            .find(|(t, _)| *t == crate::StripTarget::Daily(DailyPanel::Activity))
            .expect("strip names the chart");
        crate::handlers::mouse::handle_mouse_click(&mut state, chip.x, chip.y);
        assert_eq!(state.daily_panel, DailyPanel::Activity);

        render_to_text(&mut state, 40, 24);
        state.daily_panel = DailyPanel::Breakdown;
        let key = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Up);
        crate::handlers::keyboard::handle_default_key(&mut state, key, |_| {});
        assert_eq!(state.daily_panel, DailyPanel::Activity);
    }

    /// The test state on its Daily tab, showing today: the day with sessions.
    fn daily_state_on_today() -> crate::AppState {
        let mut state = create_test_state();
        state.tab = crate::Tab::Daily;
        let today = chrono::Local::now().date_naive();
        state.selected_day = state
            .daily_groups
            .iter()
            .position(|g| g.date == today)
            .expect("the test state has today");
        state
    }

    // A cramped date header sheds its extras, never the date or the count.
    #[test]
    fn a_narrow_daily_header_keeps_the_date_and_the_day_count() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Daily;
        state.selected_day = 0;
        let count = format!("(1/{})", state.daily_groups.len());
        let wide = render_to_text(&mut state, 140, 45);
        assert!(
            wide.contains("no billable") && wide.contains(&count),
            "{wide}"
        );
        let narrow = render_to_text(&mut state, 40, 90);
        let header = narrow.lines().nth(3).unwrap();
        assert!(header.contains(&count), "{header}");

        // One column short of the full header, closing the counter's gap
        // is enough: the note stays.
        let full = wide.lines().nth(3).unwrap().trim_matches(['│', ' ']);
        let width = u16::try_from(UnicodeWidthStr::width(full)).unwrap() + 1;
        let tight = render_to_text(&mut state, width, 90);
        let header = tight.lines().nth(3).unwrap();
        assert!(
            header.contains("no billable") && header.contains(&count),
            "{header}"
        );
    }

    // A row whose figures would run past the frame moves them to a line of
    // their own, every row alike, so no cost or model is cut at the border.
    #[test]
    fn narrow_daily_rows_move_their_figures_down_a_line() {
        let mut state = daily_state_on_today();
        let text = render_to_text(&mut state, 140, 45);
        assert_eq!(
            state.layout.session_list_area.map(|a| a.2),
            Some(2),
            "{text}"
        );

        let text = render_to_text(&mut state, 40, 90);
        assert_eq!(
            state.layout.session_list_area.map(|a| a.2),
            Some(3),
            "{text}"
        );
        let lines: Vec<&str> = text.lines().collect();
        let figures: Vec<&&str> = lines
            .iter()
            .filter(|l| l.contains('$') && l.contains('['))
            .collect();
        assert!(!figures.is_empty(), "{text}");
        assert!(figures.iter().all(|l| l.contains(']')), "{text}");
        for title in ["Projects(", "Models(", "Tools("] {
            assert!(
                lines
                    .iter()
                    .any(|l| l.trim_start_matches('│').trim_start().starts_with(title)),
                "{title} heads its own section:\n{text}"
            );
        }
    }

    // The hour axis is as wide as a bar row, scale column included, so the
    // `0` sits under the first hour's bar at every width.
    #[test]
    fn the_daily_hour_axis_starts_under_the_first_bar() {
        let mut state = daily_state_on_today();
        for (w, h) in [(140, 45), (40, 90)] {
            let text = render_to_text(&mut state, w, h);
            let lines: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
            let title = lines
                .iter()
                .position(|l| l.iter().collect::<String>().contains("Activity"))
                .unwrap();
            let scale_row = &lines[title + 1];
            let label_end = (1..scale_row.len())
                .find(|&i| {
                    scale_row[i - 1] != ' ' && scale_row[i - 1] != '│' && scale_row[i] == ' '
                })
                .expect("scale label");
            let axis = lines
                .iter()
                .find(|l| l.iter().collect::<String>().contains("0     6    12"))
                .expect("axis");
            let zero = axis.iter().position(|c| *c == '0').unwrap();
            assert_eq!(zero, label_end + 1, "{w}x{h}:\n{text}");
        }
    }

    #[test]
    fn the_daily_cursor_row_is_marked_only_while_the_list_has_focus() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let sessions = vec![
            make_session_with_tokens("~/a", 1000, 500, "claude-sonnet-4-20250514"),
            make_session_with_tokens("~/b", 1000, 500, "claude-sonnet-4-20250514"),
        ];
        let mut state = make_test_app_state(vec![make_daily_group(date, sessions)]);
        state.tab = crate::Tab::Daily;
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("▶ "), "{text}");
        assert!(text.contains("Sessions (1/2)"), "{text}");
        for panel in [
            crate::state::DailyPanel::Breakdown,
            crate::state::DailyPanel::Activity,
        ] {
            state.daily_panel = panel;
            let text = render_to_text(&mut state, 140, 45);
            assert!(!text.contains("▶ "), "{panel:?} focused: {text}");
            assert!(text.contains("Sessions (2)"), "{panel:?} focused: {text}");
        }
    }

    #[test]
    fn daily_row_unknown_model_cost_shows_question_not_zero() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let session = make_session_with_tokens("~/proj", 1000, 500, "mystery-model-x");
        let mut state = make_test_app_state(vec![make_daily_group(date, vec![session])]);
        state.tab = crate::Tab::Daily;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("$?"),
            "unknown pricing must render $?, not $0"
        );
    }

    /// Render, then return only the text WITHIN the active popup's rect
    /// (`state.layout.active_popup_area`, set by `draw`). Scoping `contains()` to the
    /// popup avoids the false-positive class where a match lands on the panel
    /// BEHIND the popup (e.g. a stripped name that also appears in a background
    /// list). Empty string when no popup is open.
    fn render_popup_text(state: &mut crate::AppState, width: u16, height: u16) -> String {
        let buffer = render_buffer(state, width, height);
        let Some(rect) = state.layout.active_popup_area else {
            return String::new();
        };
        let mut text = String::new();
        let x1 = (rect.x + rect.width).min(buffer.area.width);
        let y1 = (rect.y + rect.height).min(buffer.area.height);
        for y in rect.y..y1 {
            for x in rect.x..x1 {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    fn render_buffer(
        state: &mut crate::AppState,
        width: u16,
        height: u16,
    ) -> ratatui::buffer::Buffer {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, state)).unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn test_draw_insights_renders_without_panic() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        let text = render_to_text(&mut state, 120, 35);
        assert!(text.contains("/day"), "should contain /day metric");
    }

    #[test]
    fn show_conversation_clears_stale_tab_bar_triggers() {
        // Regression: draw_tabs is skipped in conv view, so any trigger Rect
        // captured by the previous (non-conv) frame is stale and would shadow
        // widgets placed at the same coords by the conv layout. draw() must
        // clear those triggers before drawing the conv view.
        use ratatui::layout::Rect;
        let mut state = create_test_state();
        state.show_conversation = true;
        state.layout.filter_popup_area_trigger = Some(Rect {
            x: 1,
            y: 1,
            width: 5,
            height: 1,
        });
        state.layout.project_popup_area_trigger = Some(Rect {
            x: 1,
            y: 1,
            width: 5,
            height: 1,
        });
        state.layout.pin_view_trigger = Some(Rect {
            x: 1,
            y: 1,
            width: 3,
            height: 1,
        });
        let _ = render_to_text(&mut state, 140, 45);
        assert!(state.layout.filter_popup_area_trigger.is_none());
        assert!(state.layout.project_popup_area_trigger.is_none());
        assert!(state.layout.pin_view_trigger.is_none());
    }

    #[test]
    fn test_draw_insights_uses_calendar_days() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        let text = render_to_text(&mut state, 120, 35);

        // total_work_tokens = 50000 + 10000 = 60000
        // calendar_days = 10
        // tokens_per_day = 60000 / 10 = 6000 = "6.00K"
        // If active_days were used: 60000 / 2 = 30000 = "30.0K"
        assert!(
            text.contains("6.00K/day"),
            "tokens/day should use calendar_days (10), got buffer:\n{text}"
        );
        assert!(
            !text.contains("30.0K/day"),
            "should NOT use active_days (2) for tokens/day"
        );
    }

    #[test]
    fn test_draw_dashboard_renders_without_panic() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        render_to_text(&mut state, 120, 35);
    }

    #[test]
    fn test_languages_compact_panel_expands_unknown_exts_no_other_bucket() {
        // The fixture seeds `language_usage["Other"] = 30` plus `.example`,
        // `.xyz`, `.abc` in `extension_usage`. The compact Languages panel
        // must show those extensions individually (per the categorization
        // rule) and never render the literal "Other" row.
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Languages;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            !text.contains(" Other "),
            "compact Languages panel must not render an 'Other' catch-all row"
        );
        // At least one of the unknown extensions should surface as a row.
        assert!(
            text.contains("example") || text.contains("xyz") || text.contains("abc"),
            "unknown extensions should be visible individually in the Languages panel"
        );
    }

    #[test]
    fn test_insights_weekly_monthly_no_bottom_padding() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        let buffer = render_buffer(&mut state, 120, 35);

        let help_row = buffer.area.height.saturating_sub(1);
        let panel_last_row = help_row.saturating_sub(1);
        let mut has_border = false;
        for x in 0..buffer.area.width {
            let sym = buffer[(x, panel_last_row)].symbol();
            if sym == "─" || sym == "┘" || sym == "└" || sym == "┴" {
                has_border = true;
                break;
            }
        }
        assert!(
            has_border,
            "last row before help should be panel bottom border, not empty space"
        );
    }

    #[test]
    fn test_draw_daily_renders_without_panic() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Daily;
        render_to_text(&mut state, 120, 35);
    }

    // Metrics takes the rows Weekly / Monthly leave and fills them in order:
    // trend charts, the work line, then the totals; a shorter terminal sheds
    // the totals first and keeps the charts, the shortest keeps the cards.
    #[test]
    fn the_metrics_block_fills_its_height_in_priority_order() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        let tall = render_to_text(&mut state, 140, 45);
        for needle in [
            "Last 30 days",
            "Tokens per session",
            "Sessions per day",
            "Lines edited",
            "Built-in tools",
            "Cost by model",
        ] {
            assert!(tall.contains(needle), "{needle}:\n{tall}");
        }
        // The date axis starts at the window's first day and ends at today.
        let first = (chrono::Local::now().date_naive() - chrono::Duration::days(29))
            .format("%m-%d")
            .to_string();
        let axis = tall
            .lines()
            .find(|l| l.contains(&first))
            .unwrap_or_default();
        assert!(axis.contains("today"), "{first} … today:\n{tall}");
        // Every chart row names its value: no bare `┤` step.
        let bare = tall.lines().find(|l| {
            l.split('┤')
                .next()
                .is_some_and(|lead| l.contains('┤') && lead.trim_matches(['│', ' ']).is_empty())
        });
        assert!(bare.is_none(), "unlabelled step: {bare:?}");
        assert!(!tall.contains("── "), "no rule lines:\n{tall}");
        let mid = render_to_text(&mut state, 120, 35);
        assert!(
            mid.contains("Sessions per day") && mid.contains("Lines edited"),
            "{mid}"
        );
        assert!(!mid.contains("Built-in tools"), "totals go first:\n{mid}");
        let short = render_to_text(&mut state, 100, 24);
        assert!(short.contains("cache"), "{short}");
        assert!(!short.contains("Last 30 days"), "{short}");
    }

    // Weekly is one compact bar row per weekday, its panel exactly as wide as
    // a row, today's weekday marked; Monthly takes the rest of the width.
    #[test]
    fn the_weekly_panel_is_a_compact_row_per_weekday() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        // Side by side; narrower, the panels stack at the full width.
        for (w, h) in [(140, 45), (80, 20)] {
            let text = render_to_text(&mut state, w, h);
            let top = text.lines().find(|l| l.contains("┌ Weekly avg")).unwrap();
            let corner = top.chars().position(|c| c == '┐').unwrap();
            assert_eq!(
                corner + 1,
                usize::from(insights::WEEKLY_W),
                "{w}x{h}: {top}"
            );
            let rows: Vec<usize> = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
                .iter()
                .map(|d| {
                    text.lines()
                        .position(|l| {
                            l.chars()
                                .take(corner)
                                .collect::<String>()
                                .contains(&format!("{d} "))
                        })
                        .unwrap_or_else(|| panic!("{w}x{h}: {d}\n{text}"))
                })
                .collect();
            assert!(
                rows.windows(2).all(|p| p[1] == p[0] + 1),
                "{w}x{h}: {rows:?}"
            );
        }
        let today = chrono::Local::now().date_naive().format("%a").to_string();
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains(&format!("▶{} ", &today[..2])), "{text}");
    }

    // Metrics fits its content, so no terminal height leaves a blank band
    // inside it; rows its chart steps cannot use go to Weekly / Monthly.
    #[test]
    fn metrics_has_no_blank_rows_at_any_height() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        for h in 24..=60 {
            let text = render_to_text(&mut state, 120, h);
            let body: Vec<&str> = text
                .lines()
                .skip_while(|l| !l.contains("┌ Metrics"))
                .skip(1)
                .take_while(|l| !l.starts_with('└'))
                .collect();
            let blank = body
                .iter()
                .position(|l| l.trim_matches(['│', ' ']).is_empty());
            assert!(blank.is_none(), "h={h}: blank row in Metrics\n{text}");
        }
    }

    #[test]
    fn test_draw_insights_detail_popup_renders() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };

        let panel_markers = [
            (crate::InsightsPanel::Metrics, "Cache Hit Rate"),
            (crate::InsightsPanel::Weekly, "Monday"),
            (crate::InsightsPanel::Monthly, "avg"),
        ];
        assert_eq!(panel_markers.len(), crate::InsightsPanel::ALL.len());
        for (panel, expected) in panel_markers {
            state.insights_panel = panel;
            let text = render_to_text(&mut state, 120, 35);
            assert!(
                text.contains(expected),
                "insights detail panel {panel:?} should contain '{expected}', got:\n{text}"
            );
            let position = format!(
                "[{}/{}]",
                panel as usize + 1,
                crate::InsightsPanel::ALL.len()
            );
            assert!(text.contains(&position), "{position} in:\n{text}");
        }
    }

    #[test]
    fn test_draw_dashboard_detail_popup_renders() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;

        let panel_markers = [
            (crate::DashPanel::Costs, "Daily Costs"),
            (crate::DashPanel::Projects, "close"), // dynamic title: check the footer
            (crate::DashPanel::Models, "Model Tokens"),
            (crate::DashPanel::Ecosystem, "Ecosystem"),
            (crate::DashPanel::Languages, "Languages"),
            (crate::DashPanel::Activity, "Daily Activity"),
            (crate::DashPanel::Hourly, "Hourly Average"),
        ];
        for (panel, expected) in panel_markers {
            state.dashboard_panel = panel;
            let text = render_to_text(&mut state, 120, 35);
            assert!(
                text.contains(expected),
                "dashboard detail panel {panel:?} should contain '{expected}', got:\n{text}"
            );
        }
    }

    #[test]
    fn test_tools_detail_popup_tab_labels_use_official_names() {
        // Regression: tab labels must be Tools / Skills / Subagents / Commands
        // (Built-in + MCP are merged under "Tools" since both are tools the
        // assistant calls).
        let mut state = create_test_state();
        // Inject one of each category to populate sections (generic placeholders only).
        state.stats.tool_usage.insert("Bash".to_string(), 10);
        state
            .stats
            .tool_usage
            .insert("mcp__server1__action".to_string(), 4);
        state
            .stats
            .tool_usage
            .insert("skill:my-skill".to_string(), 3);
        state.stats.tool_usage.insert("agent:type-a".to_string(), 2);
        // Zero-count sections drop their jump-digit prefix, so every
        // category needs at least one call for the order assertion below.
        state
            .stats
            .tool_usage
            .insert("command:my-cmd".to_string(), 1);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;

        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("Tools"),
            "should show Tools tab. Got:\n{text}"
        );
        assert!(
            text.contains("Skills"),
            "should show Skills tab. Got:\n{text}"
        );
        assert!(
            text.contains("Subagents"),
            "should show Subagents tab. Got:\n{text}"
        );
        // Inactive tab shortcut prefixes pin the section ORDER (Tools →
        // Skills → Commands → Subagents); an `||` here would let a swapped
        // pair slip through unnoticed.
        assert!(
            text.contains("2:Skills")
                && text.contains("3:Commands")
                && text.contains("4:Subagents"),
            "inactive tabs must show ordered shortcut prefixes. Got:\n{text}"
        );
    }

    #[test]
    fn test_tools_detail_tab_click_areas_align_with_drawn_row() {
        // The tab click Rects (`tools_detail_tab_areas`) must sit on the SAME
        // buffer row where the tab labels are drawn — TestBackend asserts text
        // only, so a y-offset in the hit-test would pass every render test yet
        // make clicking a tab silently miss. Lock the alignment here.
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 10);
        state
            .stats
            .tool_usage
            .insert("skill:my-skill".to_string(), 3);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;

        // Render populates `tools_detail_tab_areas` as a side effect.
        let text = render_to_text(&mut state, 140, 35);
        let lines: Vec<&str> = text.lines().collect();
        let drawn_row = lines
            .iter()
            .position(|l| l.contains("Tools") && l.contains("Subagents"))
            .expect("tab bar line should be in the rendered buffer");

        assert!(
            !state.layout.tools_detail_tab_areas.is_empty(),
            "tab click areas should be recorded after render"
        );
        for (idx, rect) in &state.layout.tools_detail_tab_areas {
            assert_eq!(
                rect.y as usize, drawn_row,
                "tab {idx} click Rect (y={}) must align with the drawn tab row {drawn_row}",
                rect.y
            );
        }
    }

    #[test]
    fn test_ecosystem_recency_sort_does_not_overflow_section_bars() {
        // Regression: recency sort orders section items by last-used, so the
        // first item is NOT the max-count one. The bar denominator must be the
        // true max, else a later higher-count row gives ratio>1 and panics in
        // the bar `repeat`. Render every section in recency mode.
        let mut state = create_test_state();
        // Items where the MOST-RECENT key has FEWER calls than an older one.
        // Recency sort puts the low-count recent item first; the old bar
        // denominator (first item) then made the older high-count item's
        // ratio > 1 and overflowed the bar repeat.
        let recent = chrono::Utc::now();
        let old = recent - chrono::Duration::days(100);
        // `s1` = most-recent + low count, `s2` = older + high count.
        for (k, c, ts) in [
            ("skill:s1", 2usize, recent),
            ("skill:s2", 500, old),
            ("command:c1", 3, recent),
            ("command:c2", 700, old),
            ("agent:s1", 1, recent),
            ("agent:s2", 900, old),
        ] {
            state.stats.tool_usage.insert(k.to_string(), c);
            state.tool_last_used.insert(k.to_string(), ts);
        }
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.dashboard_ecosystem_sort = crate::state::RankSort::Recency;
        // Render each section (0=Tools,1=Skills,2=Commands,3=Subagents) — none
        // may panic. (render_to_text panics propagate and fail the test.)
        for section in 0..4 {
            state.tools_detail_section = section;
            let text = render_to_text(&mut state, 140, 35);
            assert!(
                text.contains("Ecosystem"),
                "section {section} should render"
            );
        }
    }

    #[test]
    fn test_projects_panel_long_name_truncates_with_ellipsis() {
        // A project label wider than the name column must shrink to `…`, not get
        // raw-cut at the panel border (the compact Projects panel mirrors Models).
        let long = "this-is-an-extremely-long-project-directory-name-that-overflows-everything";
        let mut state = create_test_state();
        state.stats.project_stats.clear();
        state.stats.project_stats.insert(
            long.to_string(),
            crate::aggregator::ProjectStats {
                sessions: 1,
                tokens: 1000,
                work_tokens: 1000,
            },
        );
        state
            .project_labels
            .insert(long.to_string(), long.to_string());
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 70, 24);
        assert!(
            text.contains('…'),
            "long project name should ellipsis-truncate:\n{text}"
        );
        assert!(!text.contains(long), "full long name must not render uncut");
    }

    #[test]
    fn test_ecosystem_line_count_includes_mcp_servers_divider() {
        // Tools tab body with Built-in + MCP = 5 lines (summary + 2 group
        // rows + ratio + divider). No mcp_status ⇒ no stale legend.
        // Missing divider clips the last server row.
        let mut state = create_test_state();
        state.stats.tool_usage.clear();
        state.mcp_status.clear();
        state.configured_resources = Default::default();
        state.stats.tool_usage.insert("Bash".to_string(), 5);
        state
            .stats
            .tool_usage
            .insert("mcp__server1__do".to_string(), 3);
        state.tools_detail_section = 0;
        assert_eq!(
            crate::view_model::dashboard::tool_usage_line_count(&state),
            5
        );
    }

    #[test]
    fn test_costs_popup_oldest_day_reachable_under_month_dividers() {
        // daily_costs spanning more days than fit on one screen. 40 consecutive
        // days always cross at least one month boundary, so the body inserts a
        // divider row: a day-based scroll clamp would push the oldest day below
        // the visible fold; the line-based clamp must keep it reachable at max
        // scroll. Dates are relative to today so the fixture never rots.
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let dc: Vec<(chrono::NaiveDate, f64)> = (0..40)
            .map(|k| (today - chrono::Duration::days(k), 5.0))
            .collect();
        let oldest = today - chrono::Duration::days(39);
        state.daily_costs = dc.clone();
        state.original_daily_costs = dc;
        assert!(
            crate::view_model::dashboard::active_days_body_line_count(&state, today) >= 41,
            "40 day rows + at least one month divider"
        );
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Costs;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        // Past the end — the popup clamps to the last full line-based page.
        state.dashboard_scroll[crate::DashPanel::Costs] = 9999;
        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains(&oldest.to_string()),
            "oldest day must render at max scroll:\n{text}"
        );
    }

    // A past view judges a server's ⚠ at its last day, as the header count
    // does: a server used on that day is not stale, however long ago it was.
    #[test]
    fn a_past_views_server_row_is_judged_at_the_views_end() {
        let mut state = create_test_state();
        let end = chrono::Local::now().date_naive() - chrono::Duration::days(40);
        // Midnight keeps the floored age at 40 days whatever the hour now.
        let used = end
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .unwrap()
            .with_timezone(&chrono::Utc);
        state.period_filter =
            crate::PeriodFilter::Custom(end - chrono::Duration::days(5), Some(end));
        state.stats.tool_usage.clear();
        state
            .stats
            .tool_usage
            .insert("mcp__server1__do".to_string(), 3);
        state.mcp_status = vec![crate::derived::McpServerStatus {
            name: "server1".to_string(),
            configured: true,
            last_used: Some(used),
            total_calls: 3,
        }];
        state.configured_resources = Default::default();
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.tools_detail_section = 0;
        let text = render_to_text(&mut state, 140, 45);
        let row = text
            .lines()
            .find(|l| l.contains("server1"))
            .unwrap_or_default();
        assert!(row.contains("40d ago"), "{text}");
        assert!(!row.contains('⚠'), "{row}");
    }

    // A project's recent sessions read by their titles, the cursor row is
    // marked, and the view follows the cursor down the list.
    #[test]
    fn project_sessions_show_titles_and_follow_the_cursor() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let groups = (0..30)
            .map(|d| {
                let mut s = make_session("proj", None, None);
                s.file_path = std::path::PathBuf::from(format!("/tmp/proj/s{d}.jsonl"));
                s.custom_title = Some(format!("topic number {d}"));
                make_daily_group(today - chrono::Duration::days(d), vec![s])
            })
            .collect();
        let mut state = make_test_app_state(groups);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        let text = render_popup_text(&mut state, 140, 45);
        assert!(text.contains("topic number 0"), "{text}");
        assert!(text.contains("▶  1."), "{text}");
        state.set_project_detail_cursor(25);
        let text = render_popup_text(&mut state, 140, 45);
        assert!(
            text.contains("▶ 26.") && text.contains("topic number 25"),
            "{text}"
        );
    }

    // The title carries the full path the short label stands for.
    #[test]
    fn the_project_detail_title_names_the_full_path() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let s = make_session("~/work/app", None, None);
        let mut state = make_test_app_state(vec![make_daily_group(today, vec![s])]);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "~/work/app".to_string(),
            scroll: 0,
            cursor: 0,
        };
        let text = render_popup_text(&mut state, 140, 45);
        assert!(text.contains("Project · app · ~/work/app"), "{text}");
    }

    // The totals fold the view: under a period they are not the lifetime.
    #[test]
    fn project_totals_name_the_period_they_cover() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let group = make_daily_group(today, vec![make_session("proj", None, None)]);
        let mut state = make_test_app_state(vec![group]);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        assert!(render_popup_text(&mut state, 140, 45).contains("Lifetime totals"));
        state.period_filter = crate::PeriodFilter::Last7d;
        state.apply_filter();
        let text = render_popup_text(&mut state, 140, 45);
        assert!(text.contains("Totals · 7d ("), "{text}");
        assert!(!text.contains("Lifetime"), "{text}");
    }

    // A long branch gives way; the cost and model beside it stay readable.
    #[test]
    fn a_long_branch_leaves_a_session_rows_figures_in_view() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let mut s = make_session_with_tokens("proj", 900_000, 800_000, "claude-opus-5");
        s.git_branch = Some("a-branch-name-that-goes-on-".repeat(6));
        let mut state = make_test_app_state(vec![make_daily_group(today, vec![s])]);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        for width in [140, 100, 40] {
            let text = render_popup_text(&mut state, width, 60);
            assert!(text.contains("#a-branch"), "{text}");
            assert!(text.contains("…"), "{text}");
            assert!(text.contains("[Opus 5]"), "at {width}\n{text}");
        }
    }

    // Before the day's first use the streak stands at yesterday; under a past
    // period the header speaks of that period's last week, not this one.
    #[test]
    fn the_activity_header_follows_the_views_last_day() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let group = |back: i64| {
            let date = today - chrono::Duration::days(back);
            let mut s = make_session("proj", None, None);
            s.day_input_tokens = 100;
            make_daily_group(date, vec![s])
        };
        let mut state = make_test_app_state((1..=20).map(group).collect());
        let header = |state: &crate::AppState| -> String {
            let lines = super::dashboard::activity_header_lines(state, today);
            lines.iter().map(|l| l.to_string() + "\n").collect()
        };
        let all = header(&state);
        assert!(all.contains("Streak 20d · This week "), "{all}");
        assert!(all.contains("(all-time)"), "{all}");
        // A period bounds the view, not the streak that runs into it.
        state.period_filter = crate::PeriodFilter::Last7d;
        state.apply_filter();
        assert!(header(&state).contains("Streak 20d"), "{}", header(&state));
        let end = today - chrono::Duration::days(10);
        let start = end - chrono::Duration::days(5);
        state.period_filter = crate::PeriodFilter::Custom(start, Some(end));
        state.apply_filter();
        let past = header(&state);
        assert!(past.contains("Streak 11d · Week of "), "{past}");
        assert!(!past.contains("This week"), "{past}");
        assert!(!past.contains("(all-time)"), "{past}");
        assert!(!past.contains("no activity yet"), "{past}");
    }

    // Idle months are not in the cost map; counting its keys would stop the
    // scroll short of the first month used.
    #[test]
    fn the_monthly_detail_reaches_back_past_idle_months() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let first = today - chrono::Duration::days(31 * 30);
        state.daily_costs.push((first, 12.0));
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Monthly;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        state.insights_months_back = usize::MAX;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains(&first.format("%Y-%m").to_string()[2..]),
            "{text}"
        );
    }

    // Only a view that reaches today has a day and a week still under way.
    #[test]
    fn a_past_views_weekly_detail_claims_no_today() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Weekly;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        let live = render_popup_text(&mut state, 140, 60);
        assert!(live.contains('▶') && live.contains("so far"), "{live}");
        let today = chrono::Local::now().date_naive();
        let end = today - chrono::Duration::days(1);
        state.period_filter =
            crate::PeriodFilter::Custom(today - chrono::Duration::days(9), Some(end));
        state.apply_filter();
        let past = render_popup_text(&mut state, 140, 60);
        assert!(!past.contains('▶') && !past.contains("so far"), "{past}");
    }

    // The subagent rule: a model or language only a subagent used was used.
    #[test]
    fn last_used_dates_count_subagents() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let mut sub = make_session_with_tokens("proj", 1_000, 10, "claude-opus-5");
        sub.is_subagent = true;
        sub.day_language_usage.insert("Rust".to_string(), 1);
        let state = make_test_app_state(vec![make_daily_group(today, vec![sub])]);
        assert_eq!(state.model_last_used().get("Opus 5"), Some(&today));
        assert_eq!(state.language_last_used().get("Rust"), Some(&today));
    }

    // A model with no price costs $0 here, but the month was not idle.
    #[test]
    fn an_unpriced_month_still_names_its_models() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let s = make_session_with_tokens("proj", 1_000, 10, "claude-not-released-9");
        let mut state = make_test_app_state(vec![make_daily_group(today, vec![s])]);
        state.daily_costs = vec![(today, 0.0)];
        let lines = super::dashboard::costs_header_lines(&state, today, 120);
        let text: String = lines.iter().map(|l| l.to_string() + "\n").collect();
        assert!(!text.contains("no spend"), "{text}");
        assert!(text.contains("claude-not-released-9 $?"), "{text}");
    }

    // Text cut at the message cap says so; text that just fits does not.
    #[test]
    fn a_message_cut_at_the_cap_says_it_continues() {
        let render = |n: usize| {
            let body = (0..n).map(|i| format!("row {i}")).collect::<Vec<_>>();
            let message = conv_msg(
                "assistant",
                vec![crate::ConversationBlock::Text(body.join("\n"))],
            );
            let (lines, _, _) = render_conversation_lines(&[message], 80, None);
            lines
                .iter()
                .map(|l| l.to_string() + "\n")
                .collect::<String>()
        };
        assert!(!render(100).contains("message continues"));
        let cut = render(101);
        assert_eq!(cut.matches("message continues past 100 lines").count(), 1);
    }

    // On a short terminal the chart above the session list fills the popup;
    // picking the first session still brings its row into view.
    #[test]
    fn the_first_session_row_shows_when_the_popup_is_short() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let sessions = (0..3)
            .map(|i| {
                let mut s = make_session("proj", None, None);
                s.file_path = std::path::PathBuf::from(format!("/tmp/proj/s{i}.jsonl"));
                s.custom_title = Some(format!("topic number {i}"));
                s
            })
            .collect();
        let mut state = make_test_app_state(vec![make_daily_group(today, sessions)]);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        let text = render_popup_text(&mut state, 140, 16);
        assert!(text.contains("▶  1."), "project detail:\n{text}");

        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        let text = render_to_text(&mut state, 140, 16);
        assert!(text.contains("▶ "), "day activity:\n{text}");
    }

    // The Day activity name column grows into the popup's spare width, so a
    // wide popup shows a whole title; a narrow one still fits every row.
    #[test]
    fn day_activity_names_use_the_spare_width() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let title = "a fairly long session title that used to be cut short";
        let mut s = make_session("proj", None, None);
        s.custom_title = Some(title.to_string());
        let mut state = make_test_app_state(vec![make_daily_group(today, vec![s])]);
        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        let text = render_to_text(&mut state, 160, 45);
        assert!(text.contains(title), "{text}");
        // The day chart keeps its narrow scale column, not the name column.
        let legend = text.lines().find(|l| l.contains("within usual")).unwrap();
        let bars = legend.find("██").unwrap();
        let border = legend[..bars].rfind('│').unwrap();
        assert!(
            legend[border..bars].chars().count() <= 12,
            "the chart sits after its scale: {legend}"
        );
        for (w, h) in [(120, 35), (60, 20)] {
            let buf = render_buffer(&mut state, w, h);
            let right_border = (0..h).any(|y| buf[(w - 1, y)].symbol() == "│");
            assert!(right_border, "{w}x{h}: the popup's right edge is drawn");
        }
    }

    // The cursor model's cost splits by the rate each request got, so a
    // fast-mode share shows apart from the standard one.
    #[test]
    fn a_models_cost_splits_by_the_rate_each_request_got() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let mut s = make_session("p", None, None);
        let tokens = crate::aggregator::TokenStats {
            input_tokens: 1_000_000,
            ..Default::default()
        };
        s.day_tokens_by_model
            .insert("claude-opus-5-5".to_string(), tokens.clone());
        s.day_tokens_by_model
            .insert("claude-opus-5-5+fast".to_string(), tokens.clone());
        let mut state = make_test_app_state(vec![make_daily_group(
            chrono::Local::now().date_naive(),
            vec![s],
        )]);
        state
            .aggregated_model_tokens
            .insert("Opus 5.5".to_string(), tokens);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        let text = render_to_text(&mut state, 140, 45);
        let billed = text.lines().find(|l| l.contains("billed as")).unwrap();
        assert!(billed.contains("fast mode $8.00"), "{billed}");
        assert!(billed.contains("standard $4.00"), "{billed}");
    }

    // On a short terminal the Models detail still shows the cursor row, and
    // its figures when there is room, never a popup of grid alone.
    #[test]
    fn a_short_models_detail_keeps_the_cursor_row_in_view() {
        let mut state = create_test_state();
        for i in 0..20 {
            state.aggregated_model_tokens.insert(
                format!("Model {i:02}"),
                crate::aggregator::TokenStats {
                    input_tokens: 1_000 + i,
                    ..Default::default()
                },
            );
        }
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        state.dashboard_scroll[crate::DashPanel::Models] = 15;
        for h in [18, 24, 30] {
            let text = render_to_text(&mut state, 140, h);
            assert!(text.contains("cache hit"), "{h}: no table header:\n{text}");
            assert!(text.contains(" ▶ "), "{h}: cursor row not shown:\n{text}");
            assert!(text.contains("16/"), "{h}:\n{text}");
        }
        let text = render_to_text(&mut state, 140, 24);
        assert!(
            text.contains("billed as"),
            "the figures fit at 24 rows:\n{text}"
        );
    }

    // The cursor model's daily line keeps its date range whole beside the bars.
    #[test]
    fn the_models_daily_line_keeps_its_date_range_whole() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        let text = render_to_text(&mut state, 140, 45);
        let daily = text.lines().find(|l| l.contains("  daily ")).unwrap();
        let today = chrono::Local::now()
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();
        assert!(daily.contains(&format!("..{today}")), "{daily}");
    }

    // A click on a Models table row moves the cursor to that model.
    #[test]
    fn a_click_on_a_model_row_selects_it() {
        let mut state = create_test_state();
        for i in 0..3 {
            state.aggregated_model_tokens.insert(
                format!("Model {i}"),
                crate::aggregator::TokenStats {
                    input_tokens: 10 + i,
                    ..Default::default()
                },
            );
        }
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        render_to_text(&mut state, 140, 45);
        let (_, area) = state
            .layout
            .cursor_row_areas
            .iter()
            .find(|(i, _)| *i == 2)
            .copied()
            .unwrap();
        crate::handlers::mouse::handle_mouse_click(&mut state, area.x + 1, area.y);
        assert_eq!(state.dashboard_scroll[crate::DashPanel::Models], 2);
        assert!(
            state.show_dashboard_detail(),
            "the click stays in the popup"
        );
    }

    // A session row in a cursor popup answers the mouse: a click moves the
    // cursor to it, a double-click opens it as Enter does.
    #[test]
    fn cursor_popup_rows_take_clicks_and_double_clicks() {
        use crate::handlers::mouse::{handle_double_click, handle_mouse_click};
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let sessions = (0..3)
            .map(|i| {
                let mut s = make_session("proj", None, None);
                s.file_path = std::path::PathBuf::from(format!("/tmp/proj/s{i}.jsonl"));
                s
            })
            .collect();
        let mut state = make_test_app_state(vec![make_daily_group(today, sessions)]);
        let row_at = |state: &AppState, idx: usize| {
            let (_, a) = state
                .layout
                .cursor_row_areas
                .iter()
                .find(|(i, _)| *i == idx)
                .unwrap();
            (a.x + 1, a.y)
        };

        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        render_to_text(&mut state, 140, 45);
        let (x, y) = row_at(&state, 2);
        handle_mouse_click(&mut state, x, y);
        assert_eq!(state.day_activity_cursor(), 2, "a click moves the cursor");
        handle_double_click(&mut state, x, y);
        assert!(
            matches!(
                state.active_popup,
                crate::ActivePopup::Detail(crate::state::DetailPopup {
                    back: Some(crate::state::DetailBack::DayActivity { cursor: 2, .. }),
                    ..
                })
            ),
            "a double-click opens the row's detail"
        );

        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        render_popup_text(&mut state, 140, 45);
        let (x, y) = row_at(&state, 1);
        handle_mouse_click(&mut state, x, y);
        assert_eq!(state.project_detail_cursor(), 1);
        handle_double_click(&mut state, x, y);
        assert!(state.show_detail(), "a double-click opens the session");
    }

    #[test]
    fn test_ecosystem_popup_sort_label_reflects_mode() {
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 10);
        state
            .stats
            .tool_usage
            .insert("mcp__server1__tool".to_string(), 4);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;

        state.dashboard_ecosystem_sort = crate::state::RankSort::Recency;
        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("Ecosystem · recent"),
            "recency mode should label the title 'recent'. Got:\n{text}"
        );

        state.dashboard_ecosystem_sort = crate::state::RankSort::Tokens;
        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("Ecosystem · calls"),
            "magnitude mode should label the title 'calls'. Got:\n{text}"
        );
    }

    #[test]
    fn test_mcp_server_row_areas_align_under_scroll() {
        // The Tools-section body is post-sliced (`lines[headers..].skip(scroll)`),
        // not rendered via Paragraph.scroll, so a server row's click Rect must
        // be recorded at its SCROLLED screen row — and only for rows in view.
        // TestBackend asserts text only, so a `+scroll` drift passes every
        // render test yet sends clicks to the wrong server.
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 100);
        for n in 0..20 {
            state
                .stats
                .tool_usage
                .insert(format!("mcp__srv{n:02}__tool"), 60 - n);
        }
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 0; // Tools tab (Built-in + MCP)
        state.dashboard_scroll[crate::DashPanel::Ecosystem] = 4; // force a scrolled viewport

        let buffer = render_buffer(&mut state, 140, 24);
        assert!(
            state.dashboard_scroll[crate::DashPanel::Ecosystem] > 0,
            "the body must actually be scrolled to exercise the offset"
        );
        assert!(
            !state.layout.mcp_server_row_areas.is_empty(),
            "server rows should be recorded after render"
        );
        for (idx, rect) in &state.layout.mcp_server_row_areas {
            let row_text: String = (0..buffer.area.width)
                .map(|x| buffer[(x, rect.y)].symbol())
                .collect();
            assert!(
                row_text.contains('▸') || row_text.contains('▾'),
                "server {idx} click Rect at y={} must land on a drawn server \
                 row (▸/▾), got: {row_text:?}",
                rect.y
            );
        }
    }

    #[test]
    fn test_tools_detail_popup_active_section_switches() {
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 10);
        state
            .stats
            .tool_usage
            .insert("skill:my-skill".to_string(), 3);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;

        // Active = 0 (Tools): body should show the synthetic Built-in group row
        // (collapsed by default — individual tool names appear only when expanded).
        // `render_popup_text` scopes to the popup so background tool rows can't
        // satisfy these assertions.
        state.tools_detail_section = 0;
        let text = render_popup_text(&mut state, 140, 35);
        assert!(
            text.contains("Built-in"),
            "Tools body should show the Built-in group row. Got:\n{text}"
        );

        // Expanding the Built-in group should reveal Bash.
        state.mcp_expanded_servers.insert("Built-in".to_string());
        let text = render_popup_text(&mut state, 140, 35);
        assert!(
            text.contains("Bash"),
            "expanded Built-in group should show Bash. Got:\n{text}"
        );

        // Active = 1 (Skills; Tools merge collapsed Built-in+MCP into idx 0).
        // The Skills section shows the stripped name (`format_tool_short` drops
        // the `skill:` prefix). Scope to the popup rect: the raw `skill:my-skill`
        // key also renders in the Ecosystem panel BEHIND the popup, so a
        // whole-frame assertion would false-positive on it.
        state.tools_detail_section = 1;
        let text = render_popup_text(&mut state, 140, 35);
        assert!(
            text.contains("my-skill") && !text.contains("skill:my-skill"),
            "Skills popup body should show the stripped name `my-skill`. Got:\n{text}"
        );
    }

    #[test]
    fn test_tools_detail_non_mcp_tab_scroll_skips_first_row() {
        // Skills/Commands/Subagents tabs had headers=5 (off-by-one) which
        // pinned the first body row, so j-scroll only moved rows 2+ out
        // of view while row "1." stayed sticky. With headers=4 the first
        // row is part of the body and scrolls normally.
        let mut state = create_test_state();
        // Inject 60 distinct skills so the body has more rows than the
        // popup viewport can show. With fewer rows the `max_scroll` clamp
        // in `draw_dashboard_detail_popup` would silently zero `scroll`
        // and the test wouldn't actually exercise the body slice.
        for i in 0..60 {
            state
                .stats
                .tool_usage
                .insert(format!("skill:my-skill{i:02}"), 1);
        }
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 1;
        state.dashboard_scroll[crate::DashPanel::Ecosystem] = 0;
        let text_top = render_to_text(&mut state, 140, 24);
        assert!(
            text_top.contains("1. my-skill00"),
            "row 1 should appear at scroll=0. Got:\n{text_top}"
        );
        // Scroll past the first 2 rows — row 1 / row 2 must drop off,
        // row 3 must remain.
        state.dashboard_scroll[crate::DashPanel::Ecosystem] = 2;
        let text_scrolled = render_to_text(&mut state, 140, 24);
        assert!(
            !text_scrolled.contains("1. my-skill00"),
            "row 1 must scroll off with dashboard_scroll[crate::DashPanel::Ecosystem]=2. Got:\n{text_scrolled}"
        );
        assert!(
            text_scrolled.contains("3. my-skill02"),
            "row 3 must remain visible after scrolling past 2. Got:\n{text_scrolled}"
        );
    }

    #[test]
    fn test_tools_detail_popup_empty_section_falls_back() {
        // If user sets active to a section with zero items, render should fall back
        // to the first non-empty section (Tools).
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 5);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 2; // Subagents (empty)

        let text = render_to_text(&mut state, 140, 35);
        // Should not panic and should show the Built-in group row from the Tools fallback.
        assert!(
            text.contains("Built-in"),
            "should fall back to Tools and show Built-in row. Got:\n{text}"
        );
    }

    #[test]
    fn test_insights_metrics_shows_usage_row_absolute_counts() {
        // Metrics row 4 shows absolute usage counts per category; a
        // cross-category `%` would compare incommensurable invocation
        // semantics, so the test guards against re-introducing one.
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.stats.total_sessions_count = 100;
        state.stats.sessions_using_skills = 20;
        state.stats.sessions_using_subagents = 30;
        state.stats.sessions_using_mcp = 10;

        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("Sessions using"),
            "should contain 'Sessions using' label. Got:\n{text}"
        );
        assert!(
            text.contains("MCP"),
            "should contain MCP category. Got:\n{text}"
        );
        assert!(text.contains("Skills"), "should contain Skills category");
        assert!(
            text.contains("Subagents"),
            "should contain Subagents category"
        );
        // Absolute counts should be present.
        assert!(text.contains("20") && text.contains("30") && text.contains("10"));
        // No cross-category percentage should appear in this row.
        // (We can't grep loose "%" because other rows use it — just verify "20%" absent.)
        assert!(
            !text.contains("20%") || !text.contains("30%"),
            "row should not carry cross-category %. Got:\n{text}"
        );
    }

    #[test]
    fn test_insights_metrics_row_renders_when_no_sessions() {
        // Regression: zero session_days must not panic (no div-by-zero from the old % calc).
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.stats.total_sessions_count = 0;
        state.stats.sessions_using_skills = 0;

        let text = render_to_text(&mut state, 140, 35);
        assert!(text.contains("Sessions using"));
    }

    #[test]
    fn test_dashboard_tools_panel_shows_all_categories_one_line_each() {
        // Regression: the Dashboard Tools preview must render exactly 1 line per non-
        // empty category (Tools, Skills, Subagents) so all rows are visible at once
        // even in narrow panel slots. Built-in and MCP are merged under "Tools"
        // since both are tools the assistant calls. Each row ends with a `▶` marker
        // indicating it is clickable to open the detail popup at that section.
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 100);
        state
            .stats
            .tool_usage
            .insert("mcp__server1__action".to_string(), 50);
        state
            .stats
            .tool_usage
            .insert("skill:my-skill".to_string(), 30);
        state
            .stats
            .tool_usage
            .insert("agent:type-a".to_string(), 20);
        state.tab = crate::Tab::Dashboard;

        let text = render_to_text(&mut state, 100, 35);
        for label in ["Tools", "Skills", "Subagents"] {
            assert!(
                text.contains(label),
                "Tools panel should show '{label}' row. Got:\n{text}"
            );
        }
        assert!(
            text.contains("▶"),
            "each category row should end with '▶' marker. Got:\n{text}"
        );
    }

    #[test]
    fn test_ecosystem_panel_title_renamed() {
        // `Ecosystem` is the canonical panel title — it covers built-in
        // tools plus Skills / Subagents / MCP servers, so a bare "Tools"
        // label would understate scope.
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 5);
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("Ecosystem"),
            "panel title should read 'Ecosystem'. Got:\n{text}"
        );
    }

    #[test]
    fn test_ecosystem_panel_health_alerts_pricing_gap() {
        // When the cost calculator flags some models as untracked, the
        // dashboard must surface that with a "pricing gap" health alert in the
        // Ecosystem panel so users notice silently-undercounted spend.
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 5);
        state
            .models_without_pricing
            .insert("Some Future Model".to_string());
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("pricing gap"),
            "Ecosystem panel should surface pricing-gap alert. Got:\n{text}"
        );
    }

    #[test]
    fn test_ecosystem_panel_nominal_when_clean() {
        // No alerts -> the bottom tier collapses to a single positive line so the
        // panel still feels balanced instead of empty.
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 5);
        state.models_without_pricing.clear();
        state.mcp_status.clear();
        state.retention_warning = None;
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("all systems nominal"),
            "no alerts should render the nominal line. Got:\n{text}"
        );
    }

    #[test]
    fn test_ecosystem_panel_tier1_only_when_short() {
        // At a small terminal height the bottom row's panels get squeezed; the
        // Ecosystem panel must drop to category summaries only and not bleed
        // top-tools or alert lines into adjacent panels.
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 5);
        state
            .stats
            .tool_usage
            .insert("mcp__server1__action".to_string(), 3);
        state.tab = crate::Tab::Dashboard;
        // 100x27 → bottom-bottom-row panels get ~6 rows tall → inner ~4 rows,
        // exactly enough for Tier 1 categories but no room for Tier 2/3.
        let text = render_to_text(&mut state, 100, 27);
        // "Top tools" header is the easy probe — when Tier 2 is dropped it must
        // not appear. Categories should still be present.
        assert!(
            !text.contains("Top tools"),
            "Tier 2 'Top tools' header must be dropped at narrow heights. Got:\n{text}"
        );
        assert!(
            text.contains("Tools"),
            "Tier 1 categories must remain even at narrow heights. Got:\n{text}"
        );
    }

    #[test]
    fn test_mcp_tab_collapsed_by_default_shows_arrow_but_no_tools() {
        // Regression: with `mcp_expanded_servers` empty the MCP tab renders a collapsed
        // "▸ server …" row and no sub-row for any of the server's tools.
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 1);
        state
            .stats
            .tool_usage
            .insert("mcp__server1__action1".to_string(), 3);
        state
            .stats
            .tool_usage
            .insert("mcp__server1__action2".to_string(), 2);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 0;
        assert!(state.mcp_expanded_servers.is_empty());

        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("▸ "),
            "collapsed server row should display the right-pointing caret. Got:\n{text}"
        );
        assert!(
            text.contains("server1"),
            "server row should appear. Got:\n{text}"
        );
        // Tool sub-rows (indented `       1. action1` lines) must NOT appear while
        // the server is collapsed. Bare matches on "action1" are too broad — the
        // dashboard Ecosystem panel may legitimately surface tool names in its
        // top-tools section behind the popup, which is unrelated to this regression.
        assert!(
            !text.contains("       1. action1") && !text.contains("       1. action2"),
            "expanded sub-rows must be hidden while the server is collapsed. Got:\n{text}"
        );
    }

    #[test]
    fn test_mcp_tab_expand_shows_tool_rows_with_within_server_pct() {
        // Regression: expanding a server via `mcp_expanded_servers` injects per-tool rows
        // below the server row. % displayed on tool rows must be within-server (a tool
        // that accounts for 60% of its server's calls reads "60%", not "60% of grand total").
        let mut state = create_test_state();
        state
            .stats
            .tool_usage
            .insert("mcp__server1__action1".to_string(), 60); // 60% of server1
        state
            .stats
            .tool_usage
            .insert("mcp__server1__action2".to_string(), 40); // 40% of server1
        state
            .stats
            .tool_sessions
            .insert("mcp__server1__action1".to_string(), 3);
        state
            .stats
            .tool_sessions
            .insert("mcp__server1__action2".to_string(), 2);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 0;
        state.mcp_expanded_servers.insert("server1".to_string());

        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("▾ "),
            "expanded server row should display the down-pointing caret. Got:\n{text}"
        );
        assert!(
            text.contains("action1"),
            "top-ranked tool should appear in expanded sub-rows. Got:\n{text}"
        );
        assert!(
            text.contains("action2"),
            "second tool should also appear when expanded. Got:\n{text}"
        );
        // 60% is within-server for action1; guards against a future refactor that
        // mistakenly uses grand-total as the denominator.
        assert!(
            text.contains("60%"),
            "tool row should show within-server percentage (action1 = 60%). Got:\n{text}"
        );
    }

    #[test]
    fn test_tools_detail_popup_renders_plugin_mcp_form_aggregated_by_server() {
        // Plugin-form MCP keys must aggregate at SERVER level
        // (`<org>/<server>`), not per tool. Built-in renders as a synthetic
        // group alongside MCP, so the header says "groups" not "servers".
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Bash".to_string(), 1);
        state
            .stats
            .tool_usage
            .insert("mcp__plugin_orgA_serverB__action1".to_string(), 3);
        state
            .stats
            .tool_usage
            .insert("mcp__plugin_orgA_serverB__action2".to_string(), 2);
        state
            .stats
            .tool_sessions
            .insert("mcp__plugin_orgA_serverB__action1".to_string(), 1);
        state
            .stats
            .tool_sessions
            .insert("mcp__plugin_orgA_serverB__action2".to_string(), 1);
        state
            .stats
            .mcp_server_sessions
            .insert("orgA/serverB".to_string(), 1);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 0; // Tools tab (Built-in + MCP merged)

        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("orgA/serverB"),
            "Tools section should show the plugin server name. Got:\n{text}"
        );
        // After server aggregation the body shows "2 tools" for this single server
        // (two distinct actions from the same server collapse into one row).
        assert!(
            text.contains("2 tools"),
            "Tools section should report per-server tool count. Got:\n{text}"
        );
        // Header reports "2 groups" (Built-in synthetic + 1 MCP server).
        assert!(
            text.contains("2 groups"),
            "Tools section header should list group count. Got:\n{text}"
        );
    }

    #[test]
    fn test_insights_metrics_usage_counts_plugin_mcp_sessions() {
        // Metrics usage row's MCP count must include sessions that used
        // only plugin-form MCP tools. The assertion uses the absolute
        // count rather than a cross-category percentage.
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.stats.total_sessions_count = 100;
        state.stats.sessions_using_mcp = 50;
        state.stats.sessions_using_skills = 0;
        state.stats.sessions_using_subagents = 0;
        state
            .stats
            .tool_sessions
            .insert("mcp__plugin_orgA_serverB__action".to_string(), 50);

        let text = render_to_text(&mut state, 140, 35);
        // The absolute MCP session count must appear near the MCP label.
        assert!(
            text.contains("MCP") && text.contains("50"),
            "should show MCP 50 sessions. Got:\n{text}"
        );
    }

    #[test]
    fn test_resume_copy_preserves_newlines_in_static_popup_selection() {
        // Copying a multi-line block from a static popup (Session Detail)
        // must preserve `\<newline>` continuation. Popup path:
        // `extract_selected_text_from_buffer(conv_area=Some, wrap_flags=None)`.
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;

        // Popup inner area (arbitrary position).
        let inner = Rect::new(10, 5, 70, 4);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 100, 20));
        // Write the rendered lines into the popup's inner rows.
        let line1 = "    cd /path && \\";
        let line2 = "      claude -r abc-123";
        let row1 = inner.y;
        let row2 = inner.y + 1;
        for (i, ch) in line1.chars().enumerate() {
            buffer[(inner.x + i as u16, row1)].set_char(ch);
        }
        for (i, ch) in line2.chars().enumerate() {
            buffer[(inner.x + i as u16, row2)].set_char(ch);
        }

        // Select both rows fully.
        let sel = (inner.x, row1, inner.x + inner.width.saturating_sub(1), row2);
        let text = crate::handlers::pane::extract_selected_text_from_buffer(
            &sel,
            &buffer,
            Some(inner),
            None,
            0,
            0,
        );

        assert!(
            text.contains("\\\n"),
            "resume copy should preserve `\\<newline>` between lines. Got:\n{text:?}"
        );
        assert!(
            text.contains("    cd /path && \\"),
            "first line should be preserved verbatim (leading indent + trailing backslash). Got:\n{text:?}"
        );
        assert!(
            text.contains("      claude -r abc-123"),
            "second line should be preserved verbatim. Got:\n{text:?}"
        );
    }

    #[test]
    fn test_overview_flags_cost_when_pricing_gap_exists() {
        // Regression: when any model lacks pricing, the Overview cost figure must carry
        // a `*` marker and a caption warning so the silent-$0 risk is visible without
        // digging into the Models detail popup.
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state
            .models_without_pricing
            .insert("claude-future-experimental-x".to_string());

        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("models lack pricing"),
            "Overview should surface the pricing-gap warning. Got:\n{text}"
        );
    }

    #[test]
    fn test_overview_clean_when_no_pricing_gap() {
        // Regression: without unknown-pricing models, the Overview must NOT show the `*`
        // marker nor the warning caption (to avoid warning fatigue).
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        assert!(state.models_without_pricing.is_empty());

        let text = render_to_text(&mut state, 140, 35);
        assert!(
            !text.contains("models lack pricing"),
            "Overview should not show a warning when all models have pricing. Got:\n{text}"
        );
    }

    #[test]
    fn test_insights_metrics_shows_pricing_gap_row() {
        // Regression: Insights Metrics block must add the `⚠ Pricing gap` row when any
        // model in the current view lacks pricing. Guards against the row being dropped
        // if the layout gets refactored.
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state
            .models_without_pricing
            .insert("claude-future-experimental-x".to_string());

        let text = render_to_text(&mut state, 140, 35);
        assert!(
            text.contains("Pricing gap"),
            "Insights Metrics should show 'Pricing gap' row. Got:\n{text}"
        );
        assert!(
            text.contains("1 models"),
            "Pricing gap row should show model count. Got:\n{text}"
        );
    }

    // The recent sort reorders the Models table, while each share stays one
    // of the whole view.
    #[test]
    fn a_recent_sort_orders_the_model_table_by_last_use() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let groups = vec![
            make_daily_group(
                today,
                vec![make_session_with_tokens("p", 100, 0, "claude-sonnet-4-6")],
            ),
            make_daily_group(
                today - chrono::Duration::days(3),
                vec![make_session_with_tokens("p", 10_000, 0, "claude-opus-4-6")],
            ),
        ];
        let mut state = make_test_app_state(groups);
        for (model, input) in [("Sonnet 4.6", 100), ("Opus 4.6", 10_000)] {
            state.aggregated_model_tokens.insert(
                model.to_string(),
                crate::tokens::TokenStats {
                    input_tokens: input,
                    ..Default::default()
                },
            );
        }
        state.dashboard_models_sort = crate::RankSort::Recency;
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        let text = render_to_text(&mut state, 140, 45);
        let table: Vec<&str> = text
            .lines()
            .skip_while(|l| !l.contains("cache hit"))
            .collect();
        let row = |m: &str| table.iter().position(|l| l.contains(m)).unwrap();
        assert!(row("Sonnet 4.6") < row("Opus 4.6"), "{text}");
        assert!(table[row("Opus 4.6")].contains("99%"), "{text}");
    }

    // Costs and Projects details put the cache-inclusive total beside work,
    // since their cost follows it; a narrow popup moves the figures under the
    // row, each still under its heading, and drops none.
    #[test]
    fn cost_details_keep_total_under_its_heading_at_every_width() {
        for panel in [crate::DashPanel::Costs, crate::DashPanel::Projects] {
            let mut state = create_test_state();
            state.tab = crate::Tab::Dashboard;
            state.active_popup = crate::ActivePopup::DashboardDetail;
            state.dashboard_panel = panel;
            state.stats.project_stats.insert(
                "proj".to_string(),
                crate::aggregator::stats::ProjectStats {
                    sessions: 1,
                    tokens: 500_000,
                    work_tokens: 60_000,
                },
            );
            let (work, total) = match panel {
                crate::DashPanel::Projects => (60_000, 500_000),
                _ => {
                    let newest = state.daily_groups.iter().max_by_key(|g| g.date).unwrap();
                    (newest.work_tokens(), newest.billable_tokens())
                }
            };
            let (work, total) = (crate::format_number(work), crate::format_number(total));
            for (w, h) in [(140, 45), (60, 40)] {
                let text = render_to_text(&mut state, w, h);
                let lines: Vec<&str> = text.lines().collect();
                let head = lines
                    .iter()
                    .position(|l| l.contains(" work ") && l.contains(" total"))
                    .unwrap_or_else(|| panic!("{panel:?} {w}: no column header\n{text}"));
                let row = lines[head + 1..]
                    .iter()
                    .find(|l| l.contains(&total) && l.contains('$') && !l.contains("── "))
                    .unwrap_or_else(|| panic!("{panel:?} {w}: no {total} row\n{text}"));
                // A right-aligned figure ends where its heading ends.
                let end = |line: &str, word: &str| {
                    let at = line
                        .find(word)
                        .unwrap_or_else(|| panic!("{word} in {line}"));
                    line[..at].chars().count() + word.chars().count()
                };
                let header = lines[head];
                assert_eq!(end(header, " work"), end(row, &work), "{header}\n{row}");
                assert_eq!(end(header, " total"), end(row, &total), "{header}\n{row}");
            }
        }
    }

    // Daily Activity names its columns once and right-aligns each figure
    // under its name, as Daily Costs does.
    #[test]
    fn daily_activity_figures_sit_under_their_headings() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Activity;
        let text = render_to_text(&mut state, 140, 45);
        let lines: Vec<&str> = text.lines().collect();
        let head = lines
            .iter()
            .position(|l| l.contains(" work ") && l.contains(" cr "))
            .unwrap_or_else(|| panic!("no column header\n{text}"));
        let newest = state.daily_groups.iter().max_by_key(|g| g.date).unwrap();
        let work = crate::format_number(newest.work_tokens());
        let row = lines[head + 1..]
            .iter()
            .find(|l| {
                [
                    "(Mon)", "(Tue)", "(Wed)", "(Thu)", "(Fri)", "(Sat)", "(Sun)",
                ]
                .iter()
                .any(|d| l.contains(d))
            })
            .unwrap_or_else(|| panic!("no day row\n{text}"));
        let end = |line: &str, word: &str| {
            let at = line
                .find(word)
                .unwrap_or_else(|| panic!("{word} in {line}"));
            line[..at].chars().count() + word.chars().count()
        };
        assert_eq!(
            end(lines[head], " work"),
            end(row, &work),
            "{}\n{row}",
            lines[head]
        );
        assert!(!row.contains(" in ") && !row.contains(" cr "), "{row}");
    }

    // Mondays take the week-start colour wherever days are listed, so a
    // week reads at a glance; every other day keeps its own colour.
    #[test]
    fn mondays_stand_out_in_lists_of_days() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let mon = chrono::NaiveDate::from_ymd_opt(2026, 11, 23).unwrap(); // lint-ok: date-literal
        let tue = mon + chrono::Duration::days(1);
        let style = Style::default().fg(theme::TIME);
        let [d, w, _] = super::dated_spans(mon, "%m-%d", style);
        assert_eq!(
            (d.style.fg, w.style.fg),
            (Some(theme::TIME), Some(theme::WEEK_START))
        );
        let [_, w, _] = super::dated_spans(tue, "%m-%d", style);
        assert_eq!(w.style.fg, Some(theme::TIME));

        let groups = [tue, mon]
            .iter()
            .map(|d| {
                make_daily_group(
                    *d,
                    vec![make_session_with_tokens("p", 1_000, 100, "claude-opus-4-6")],
                )
            })
            .collect();
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups);
        state.daily_costs = vec![(tue, 1.0), (mon, 1.0)];
        state.tab = crate::Tab::Dashboard;
        // The colours of a drawn row's first date digit and its weekday.
        let colours = |state: &mut crate::AppState, date: chrono::NaiveDate, fmt: &str| {
            let label = date.format(fmt).to_string();
            let buf = render_buffer(state, 140, 45);
            let area = buf.area;
            let text: Vec<String> = (0..area.height)
                .map(|y| (0..area.width).map(|x| buf[(x, y)].symbol()).collect())
                .collect();
            let (y, line) = text
                .iter()
                .enumerate()
                .find(|(_, l)| l.contains(&label))
                .unwrap_or_else(|| panic!("{label} not drawn"));
            let at = line[..line.find(&label).unwrap()].chars().count();
            let weekday = at + label.chars().count() - 4;
            (
                buf[(at as u16, y as u16)].fg,
                buf[(weekday as u16, y as u16)].fg,
            )
        };
        let check = |state: &mut crate::AppState, fmt: &str| {
            let (digit, weekday) = colours(state, mon, fmt);
            assert_eq!(weekday, theme::WEEK_START, "{fmt}: Mon");
            assert_ne!(digit, theme::WEEK_START, "{fmt}: date digits stay");
            let (_, weekday) = colours(state, tue, fmt);
            assert_ne!(weekday, theme::WEEK_START, "{fmt}: Tue");
        };
        // Dashboard Costs panel, the Daily Costs and Daily Activity popups,
        // then the Daily tab's day header.
        check(&mut state, "%m-%d (%a)");
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Costs;
        check(&mut state, "%Y-%m-%d (%a)");
        state.dashboard_panel = crate::DashPanel::Activity;
        state.activity_view_weekly = false;
        check(&mut state, "%Y-%m-%d (%a)");
        state.active_popup = crate::ActivePopup::None;
        state.tab = crate::Tab::Daily;
        let dates: Vec<_> = state.daily_groups.iter().map(|g| g.date).collect();
        for d in [mon, tue] {
            state.selected_day = dates.iter().position(|g| *g == d).unwrap();
            let (_, weekday) = colours(&mut state, d, "%Y-%m-%d (%a)");
            assert_eq!(weekday == theme::WEEK_START, d == mon, "Daily header {d}");
        }
    }

    // Weekly avg uses the rows its panel has spare for a column header and
    // the work-week / weekend split; a panel without them stays as it was.
    #[test]
    fn weekly_avg_fills_its_spare_rows() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains(" tok   % "), "{text}");
        let split = text
            .lines()
            .find(|l| l.contains("Mo–Fr "))
            .expect("split row");
        assert!(split.contains(" Sa–Su "), "{split}");
        // The split's own margin: it ends a column short of the border.
        assert!(split.contains(" ││") || split.ends_with(" │"), "{split}");
    }

    // Spare rows in the Weekly panel go to separators before any padding:
    // while they number three or fewer, its header and split row stay on its
    // first and last rows.
    #[test]
    fn weekly_avg_spends_spare_rows_before_padding() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        for h in 30..=57u16 {
            let text = render_to_text(&mut state, 140, h);
            let lines: Vec<&str> = text.lines().collect();
            let top = lines
                .iter()
                .position(|l| l.starts_with("┌ Weekly avg"))
                .unwrap_or_else(|| panic!("no Weekly panel at {h}\n{text}"));
            let bottom = lines
                .iter()
                .position(|l| l.starts_with("└ avg:"))
                .expect("Weekly bottom");
            assert!(lines[top + 1].contains(" tok "), "height {h}\n{text}");
            assert!(lines[bottom - 1].contains("Mo–Fr "), "height {h}\n{text}");
        }
    }

    // Monthly shows as many months as the panel fits, back to the first
    // month with data and never before it.
    #[test]
    fn monthly_fills_the_panel_with_history() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        use chrono::Datelike;
        let today = chrono::Local::now().date_naive();
        let first = today.with_day(1).unwrap() - chrono::Months::new(17);
        let groups: Vec<_> = (0..18)
            .map(|i| {
                make_daily_group(
                    first + chrono::Months::new(i),
                    vec![make_session_with_tokens("p", 1_000, 100, "claude-opus-4-6")],
                )
            })
            .rev()
            .collect();
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups);
        state.tab = crate::Tab::Insights;
        let label = |d: chrono::NaiveDate| format!("{:02}-{:02}", d.year() % 100, d.month());
        let text = render_to_text(&mut state, 220, 45);
        let monthly = text
            .lines()
            .find(|l| l.contains(&label(today)))
            .expect("month row");
        assert!(
            monthly.contains(&label(first)),
            "oldest month missing: {monthly}"
        );
        let before = first - chrono::Months::new(1);
        assert!(!monthly.contains(&label(before)), "{monthly}");
        let text = render_to_text(&mut state, 140, 45);
        let monthly = text
            .lines()
            .find(|l| l.contains(&label(today)))
            .expect("month row");
        let shown = (0..18)
            .filter(|&i| monthly.contains(&label(first + chrono::Months::new(i))))
            .count();
        assert_eq!(shown, 15, "{monthly}");
    }

    // A phone-width Insights stacks Metrics, Weekly and Monthly at the full
    // width; the cards go two to a row, the Ecosystem row splits before its
    // session counts, and each total's items sit under its label.
    #[test]
    fn a_narrow_insights_stacks_with_every_card_and_total_whole() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        // Four-digit counts make even the short Ecosystem row overflow.
        state.stats.sessions_using_mcp = 1108;
        state.stats.sessions_using_skills = 1212;
        state.stats.sessions_using_commands = 1199;
        state.stats.sessions_using_subagents = 2032;
        let text = render_to_text(&mut state, 40, 90);
        let areas = &state.layout.insights_panel_areas;
        assert!(
            areas.iter().all(|(_, a)| a.width == 40 && a.height > 0),
            "{areas:?}"
        );
        for card in ["44.4% cache", "90.0% ok", "$10.00 per day", "10 sessions"] {
            assert!(text.contains(card), "{card}:\n{text}");
        }
        let lines: Vec<&str> = text.lines().collect();
        let inner = |l: &str| l.trim_matches(['│', ' ']).to_string();
        assert!(
            lines.iter().any(|l| inner(l).starts_with("ses: M")),
            "{text}"
        );
        let label = lines
            .iter()
            .position(|l| l.contains("Tokens by kind"))
            .unwrap();
        assert!(inner(lines[label + 1]).starts_with("input"), "{text}");
    }

    // Monthly takes the spare rows, so it asks only its least height: when
    // the three panels fit, focusing Monthly keeps Metrics on screen.
    #[test]
    fn focusing_monthly_keeps_all_three_panels_when_they_fit() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Monthly;
        render_to_text(&mut state, 40, 90);
        let [(_, metrics), (_, weekly), (_, monthly)] = state.layout.insights_panel_areas[..]
        else {
            panic!()
        };
        // Monthly fills to the footer here, so the rows past it are the footer.
        let footer = 90 - monthly.bottom();
        // Tight enough that a taller Monthly floor would not fit beside them.
        let h = metrics.y + metrics.height + weekly.height + 11 + footer;
        let text = render_to_text(&mut state, 40, h);
        let areas = &state.layout.insights_panel_areas;
        assert!(areas.iter().all(|(_, a)| a.height > 0), "{areas:?}\n{text}");
    }

    // Cramped, the Monthly title drops its legend before the window note.
    #[test]
    fn a_narrow_monthly_title_keeps_its_window_note() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        use chrono::Datelike;
        let today = chrono::Local::now().date_naive();
        let first = today.with_day(1).unwrap() - chrono::Months::new(23);
        let groups: Vec<_> = (0..24)
            .map(|i| {
                make_daily_group(
                    first + chrono::Months::new(i),
                    vec![make_session_with_tokens("p", 1_000, 100, "claude-opus-4-6")],
                )
            })
            .rev()
            .collect();
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups);
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Monthly;
        let wide = render_to_text(&mut state, 140, 45);
        assert!(
            wide.contains("tokens") && wide.contains(" of 24 "),
            "{wide}"
        );
        let text = render_to_text(&mut state, 40, 60);
        let title = text.lines().find(|l| l.contains("Monthly")).unwrap();
        assert!(
            title.contains(" of 24 ") && !title.contains("cost"),
            "{title}"
        );
    }

    // On the main view ↓/↑ move the Monthly panel's window, and its detail
    // popup opens where the panel stands.
    // The detail shows more months than the panel, so it reaches less far
    // back; opening it at the panel's oldest window leaves that window alone.
    #[test]
    fn the_monthly_detail_does_not_move_the_panels_window() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        use chrono::Datelike;
        use crossterm::event::{KeyCode, KeyEvent};
        let today = chrono::Local::now().date_naive();
        let first = today.with_day(1).unwrap() - chrono::Months::new(23);
        let groups: Vec<_> = (0..24)
            .map(|i| {
                make_daily_group(
                    first + chrono::Months::new(i),
                    vec![make_session_with_tokens("p", 1_000, 100, "claude-opus-4-6")],
                )
            })
            .rev()
            .collect();
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups);
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Monthly;
        let down = KeyEvent::from(KeyCode::Down);
        render_to_text(&mut state, 140, 45);
        for _ in 0..40 {
            crate::handlers::keyboard::handle_default_key(&mut state, down, |_| {});
        }
        let oldest = state.insights_months_back;
        assert_eq!(
            oldest, state.layout.insights_months_max,
            "keys stop at the end"
        );
        let panel = render_to_text(&mut state, 140, 45);

        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        render_to_text(&mut state, 140, 45);
        assert!(
            state.layout.insights_months_max < oldest,
            "the detail reaches less far"
        );
        assert_eq!(
            state.insights_months_back, oldest,
            "drawing it changes nothing"
        );
        state.active_popup = crate::ActivePopup::None;
        assert_eq!(render_to_text(&mut state, 140, 45), panel);
    }

    #[test]
    fn the_monthly_panel_steps_months_and_shares_them_with_its_popup() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        use chrono::Datelike;
        use crossterm::event::{KeyCode, KeyEvent};
        let today = chrono::Local::now().date_naive();
        let first = today.with_day(1).unwrap() - chrono::Months::new(23);
        let groups: Vec<_> = (0..24)
            .map(|i| {
                make_daily_group(
                    first + chrono::Months::new(i),
                    vec![make_session_with_tokens("p", 1_000, 100, "claude-opus-4-6")],
                )
            })
            .rev()
            .collect();
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups);
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Monthly;
        let label = |d: chrono::NaiveDate| format!("{:02}-{:02}", d.year() % 100, d.month());
        let month_row = |state: &mut AppState| -> String {
            let text = render_to_text(state, 140, 45);
            let row = text
                .lines()
                .rev()
                .find(|l| l.contains(&label(first + chrono::Months::new(20))))
                .expect("month row");
            row.to_string()
        };
        assert!(month_row(&mut state).contains(&label(today)));
        for _ in 0..3 {
            crate::handlers::keyboard::handle_default_key(
                &mut state,
                KeyEvent::from(KeyCode::Down),
                |_| {},
            );
        }
        let stepped = month_row(&mut state);
        assert!(!stepped.contains(&label(today)), "{stepped}");
        assert_eq!(state.insights_months_back, 3);
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        let text = render_to_text(&mut state, 140, 45);
        let range = text
            .lines()
            .find_map(|l| l.split("newer months").nth(1))
            .expect("range");
        let end: usize = range
            .trim()
            .split(['-', ' '])
            .nth(1)
            .and_then(|n| n.parse().ok())
            .expect("range end");
        assert!(end < 24, "the popup keeps the panel's place: {range}");
    }

    // ↓/↑ step the month window and stop at either end; the page keys stay
    // the body's scroll for rows a short popup cannot hold.
    #[test]
    fn the_monthly_popup_steps_months_apart_from_its_scroll() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        use chrono::Datelike;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let today = chrono::Local::now().date_naive();
        let first = today.with_day(1).unwrap() - chrono::Months::new(23);
        let groups: Vec<_> = (0..24)
            .map(|i| {
                make_daily_group(
                    first + chrono::Months::new(i),
                    vec![make_session_with_tokens("p", 1_000, 100, "claude-opus-4-6")],
                )
            })
            .rev()
            .collect();
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups);
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Monthly;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        let range = |state: &mut AppState| -> String {
            let text = render_to_text(state, 140, 45);
            let line = text
                .lines()
                .find(|l| l.contains("newer months"))
                .expect("range");
            let tail = line.split("newer months").nth(1).unwrap();
            tail.trim().trim_end_matches('│').trim().to_string()
        };
        let press = |state: &mut AppState, code| {
            crate::handlers::keyboard::handle_insights_detail_key(
                state,
                KeyEvent::new(code, KeyModifiers::NONE),
            );
        };
        let newest = range(&mut state);
        let mut seen = vec![newest.clone()];
        for _ in 0..3 {
            press(&mut state, KeyCode::Down);
            seen.push(range(&mut state));
        }
        seen.dedup();
        assert_eq!(seen.len(), 4, "{seen:?}");
        for _ in 0..40 {
            press(&mut state, KeyCode::Down);
        }
        let oldest = range(&mut state);
        assert!(oldest.starts_with("1-"), "{oldest}");
        press(&mut state, KeyCode::Up);
        assert!(
            range(&mut state).starts_with("2-"),
            "one step back from the end"
        );
        for _ in 0..40 {
            press(&mut state, KeyCode::Up);
        }
        assert_eq!(range(&mut state), newest);

        let short = |state: &mut AppState| render_to_text(state, 140, 16);
        let top = short(&mut state);
        press(&mut state, KeyCode::PageDown);
        assert_ne!(
            short(&mut state),
            top,
            "a page key scrolls a body that overflows"
        );
        assert_eq!(state.insights_months_back, 0);
    }

    // A compact panel's figures end on one edge, so a column reads by size.
    #[test]
    fn compact_panel_figures_are_right_aligned() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 140, 45);
        let days = [
            "(Mon)", "(Tue)", "(Wed)", "(Thu)", "(Fri)", "(Sat)", "(Sun)",
        ];
        let ends: Vec<usize> = text
            .lines()
            .filter(|l| days.iter().any(|d| l.contains(d)) && l.contains('$'))
            .map(|l| {
                let at = l.find('$').unwrap();
                let len = l[at..].find([' ', '│']).unwrap_or(l.len() - at);
                l[..at].chars().count() + l[at..at + len].chars().count()
            })
            .collect();
        assert!(ends.len() >= 2, "{text}");
        assert!(ends.windows(2).all(|w| w[0] == w[1]), "{ends:?}\n{text}");
    }

    #[test]
    fn wrap_line_breaks_after_spaces_and_indents_the_rest() {
        let text = |lines: Vec<Line<'static>>| -> Vec<String> {
            lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        let line = Line::from(vec![
            Span::raw("  Time      "),
            Span::styled("first-day 10:00–11:00", Style::default().fg(theme::TIME)),
        ]);
        assert_eq!(
            text(wrap_line(line.clone(), 40, 12)),
            ["  Time      first-day 10:00–11:00"],
            "a fitting line is untouched"
        );
        assert_eq!(
            text(wrap_line(line, 24, 12)),
            ["  Time      first-day ", "            10:00–11:00"]
        );
        let id = Line::from("  ID        0123456789abcdef");
        assert_eq!(
            text(wrap_line(id, 20, 12)),
            ["  ID        01234567", "            89abcdef"],
            "a value without spaces stays beside its label"
        );
        let word = Line::from("abcdefghij");
        assert_eq!(
            text(wrap_line(word, 4, 0)),
            ["abcd", "efgh", "ij"],
            "no space: mid-word"
        );
        let styled = wrap_line(
            Line::from(vec![
                Span::raw("aa "),
                Span::styled("bb", Style::default().bold()),
            ]),
            3,
            0,
        );
        assert_eq!(
            styled[1].spans[0].style,
            Style::default().bold(),
            "styles kept"
        );
    }

    // A break falls between items (two spaces or after `·`) before it falls
    // between a label and its value.
    #[test]
    fn wrap_line_breaks_between_items_first() {
        let line = Line::from("  in 2.55M  out 14.2M  cache read 2.95B");
        let text: Vec<String> = wrap_line(line, 30, 2)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(text, ["  in 2.55M  out 14.2M  ", "  cache read 2.95B"]);

        // An item gap that would leave most of the line empty gives way.
        let line = Line::from("  ab · forecast is long enough to wrap");
        let first: String = wrap_line(line, 30, 2)[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(first, "  ab · forecast is long ");

        let line = Line::from("  avg: $1/mo | this mo: $2");
        let text: Vec<String> = wrap_line(line, 20, 4)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(text, ["  avg: $1/mo | ", "    this mo: $2"]);
    }

    // On a phone width the Day activity popup draws an hour per column and
    // puts each session's name and total above its hours, so all 24 show; a
    // click on either line picks that session.
    #[test]
    fn a_narrow_day_activity_popup_shows_every_hour() {
        let mut state = daily_state_on_today();
        let mut second = crate::test_helpers::helpers::make_session("~/other", None, Some("dev"));
        second.day_hourly_work_tokens = [(14, 2_000)].into_iter().collect();
        state.daily_groups[state.selected_day].sessions.push(second);
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        let text = render_to_text(&mut state, 40, 90);
        assert_eq!(
            state.layout.active_popup_area,
            Some(state.layout.popup_body)
        );
        assert!(text.contains("0     6     12    18    24"), "{text}");
        let rows = state.layout.cursor_row_areas.clone();
        assert!(rows.len() >= 2, "{rows:?}");
        assert!(rows.iter().all(|(_, a)| a.height == 2), "{rows:?}");
        let (idx, area) = rows[1];
        crate::handlers::mouse::handle_mouse_click(&mut state, area.x + 6, area.y + 1);
        assert_eq!(state.day_activity_cursor(), idx);
    }

    // Session Detail rows wrap under their value rather than being cut, so
    // the last token figure survives a phone width.
    #[test]
    fn a_narrow_session_detail_wraps_rows_under_their_value() {
        let mut state = daily_state_on_today();
        state.active_popup = crate::ActivePopup::detail(None);
        let wide = render_to_text(&mut state, 140, 45);
        assert!(wide.contains("cr:"), "{wide}");
        let text = render_to_text(&mut state, 40, 90);
        assert!(text.contains("cr:"), "{text}");
    }

    // Narrow Breakdown rows shorten the name, never the count and share.
    #[test]
    fn a_narrow_breakdown_keeps_every_share() {
        let mut state = daily_state_on_today();
        state.active_popup = crate::ActivePopup::DailyBreakdown { scroll: 0 };
        let text = render_to_text(&mut state, 40, 90);
        let rows: Vec<&str> = text
            .lines()
            .filter(|l| l.contains('█') && l.contains('('))
            .collect();
        assert!(!rows.is_empty(), "{text}");
        assert!(rows.iter().all(|l| l.contains('%')), "{text}");
    }

    /// Each word of `line` with the column it ends at, borders dropped.
    fn word_ends(line: &str) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        let mut word = String::new();
        for (i, c) in line.chars().chain([' ']).enumerate() {
            if c.is_whitespace() || c == '│' {
                if !word.is_empty() {
                    out.push((std::mem::take(&mut word), i));
                }
            } else {
                word.push(c);
            }
        }
        out
    }

    fn dashboard_detail(panel: crate::DashPanel) -> crate::AppState {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = panel;
        state
    }

    // The heatmap scrolls by week and the Activity detail by row; each opens
    // on the other's date, so opening and closing the detail moves neither.
    #[test]
    fn the_activity_detail_and_heatmap_hand_over_by_date() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let groups = (0..400)
            .map(|d| {
                let date = today - chrono::Duration::days(d);
                make_daily_group(
                    date,
                    vec![make_session_with_tokens("p", 100, 0, "claude-opus")],
                )
            })
            .collect();
        let mut state = make_test_app_state(groups);
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Activity;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        // As ↑ on the heatmap leaves it: three weeks back, the detail to follow.
        state.activity_weeks_back = 3;
        state.activity_heatmap_moved = true;
        let saturday = |weeks: i64| {
            use chrono::Datelike;
            let back = i64::from(today.weekday().num_days_from_sunday());
            today + chrono::Duration::days(6 - back - 7 * weeks)
        };
        let ymd = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();

        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains(&ymd(saturday(3))),
            "opens on the heatmap's week\n{text}"
        );
        let sunday_after = saturday(3) + chrono::Duration::days(1);
        assert!(
            !text.contains(&ymd(sunday_after)),
            "nothing newer above it\n{text}"
        );
        assert_eq!(state.activity_weeks_back, 3);
        assert!(!state.activity_heatmap_moved, "followed once");

        // One row at a time in the detail; the heatmap follows its week.
        let opened = state.dashboard_scroll[crate::DashPanel::Activity];
        state.dashboard_scroll[crate::DashPanel::Activity] = opened + 9;
        render_to_text(&mut state, 140, 45);
        assert_eq!(
            state.dashboard_scroll[crate::DashPanel::Activity],
            opened + 9,
            "the detail's own step stands"
        );
        assert_eq!(
            state.activity_weeks_back, 4,
            "the heatmap takes the detail's week"
        );

        state.activity_view_weekly = true;
        state.dashboard_scroll[crate::DashPanel::Activity] = 0;
        state.activity_heatmap_moved = true;
        let text = render_to_text(&mut state, 140, 45);
        // Rows are Monday weeks, heatmap columns Sunday ones: on a Sunday the
        // row holding a column's Saturday sits one nearer.
        let monday = |d: chrono::NaiveDate| d.week(chrono::Weekday::Mon).first_day();
        let row = (monday(today) - monday(saturday(4))).num_weeks();
        assert_eq!(
            state.dashboard_scroll[crate::DashPanel::Activity] as i64,
            row,
            "weekly: row per week\n{text}"
        );
        assert_eq!(state.activity_weeks_back, 4);
    }

    // A narrow Costs or Activity popup moves a day's figures to a line under
    // its date, each right under its heading, so none is cut off.
    #[test]
    fn narrow_day_tables_keep_every_figure_under_its_heading() {
        for panel in [crate::DashPanel::Costs, crate::DashPanel::Activity] {
            let mut state = dashboard_detail(panel);
            let newest = state.daily_groups.iter().max_by_key(|g| g.date).unwrap();
            let date = newest.date.format("%Y-%m-%d").to_string();
            let mut figures = vec![newest.work_tokens()];
            if panel == crate::DashPanel::Costs {
                figures.push(newest.billable_tokens());
            } else {
                let sessions = &newest.sessions;
                let kinds = |f: fn(&crate::aggregator::TokenStats) -> u64| -> u64 {
                    sessions
                        .iter()
                        .flat_map(|s| s.day_tokens_by_model.values())
                        .map(f)
                        .sum()
                };
                figures.extend([
                    sessions.iter().map(|s| s.day_input_tokens).sum(),
                    sessions.iter().map(|s| s.day_output_tokens).sum(),
                    kinds(|t| t.cache_creation_tokens),
                    kinds(|t| t.cache_read_tokens),
                ]);
            }
            let text = render_to_text(&mut state, 40, 60);
            let lines: Vec<&str> = text.lines().collect();
            let head = lines
                .iter()
                .position(|l| l.contains(" work "))
                .unwrap_or_else(|| panic!("{panel:?}: no heading\n{text}"));
            let day = lines
                .iter()
                .position(|l| l.contains(&date))
                .unwrap_or_else(|| panic!("{panel:?}: no {date}\n{text}"));
            let heading = word_ends(lines[head]);
            let row = word_ends(lines[day + 1]);
            assert_eq!(
                heading.len(),
                row.len(),
                "{}\n{}",
                lines[head],
                lines[day + 1]
            );
            let shown: Vec<&str> = row.iter().map(|(w, _)| w.as_str()).collect();
            let tokens: Vec<String> = figures.iter().map(|n| crate::format_number(*n)).collect();
            assert!(
                shown.ends_with(&tokens.iter().map(String::as_str).collect::<Vec<_>>()),
                "{shown:?}"
            );
            for (h, r) in heading.iter().zip(&row) {
                assert_eq!(h.1, r.1, "{} over {}", h.0, r.0);
            }
        }
    }

    // A narrow Projects row puts the bar beside the name and every figure on
    // the next line under its heading, the date span below that.
    #[test]
    fn a_narrow_project_row_keeps_every_figure() {
        let mut state = dashboard_detail(crate::DashPanel::Projects);
        state.stats.project_stats.insert(
            "test-project".to_string(),
            crate::aggregator::stats::ProjectStats {
                sessions: 7,
                tokens: 500_000,
                work_tokens: 60_000,
            },
        );
        let text = render_to_text(&mut state, 40, 60);
        let lines: Vec<&str> = text.lines().collect();
        let name = lines
            .iter()
            .position(|l| l.contains(" test-project ") && l.contains('█'))
            .unwrap_or_else(|| panic!("no row with its bar\n{text}"));
        let heading = word_ends(lines[3]);
        let row = word_ends(lines[name + 1]);
        let words: Vec<&str> = row.iter().map(|(w, _)| w.as_str()).collect();
        assert_eq!(words[..3], ["60.0K", "500K", "7"], "{}", lines[name + 1]);
        assert!(
            words[3].starts_with('$') && words[4].ends_with('d'),
            "{words:?}"
        );
        for (h, r) in heading.iter().zip(&row) {
            assert_eq!(h.1, r.1, "{} over {}", h.0, r.0);
        }
        let newest = state.daily_groups.iter().map(|g| g.date).max().unwrap();
        let span = lines[name + 2];
        assert!(
            span.contains(&newest.format("%Y-%m-%d").to_string()),
            "{span}"
        );
    }

    /// Body rows of a popup filling a `w`-wide screen whose text reaches the
    /// column next to the right border, which is where a too-long row clips.
    fn rows_touching_the_border(text: &str, w: usize) -> Vec<String> {
        text.lines()
            .filter(|l| l.starts_with('│'))
            .filter(|l| l.chars().nth(w - 2).is_some_and(|c| c != ' '))
            .map(str::to_string)
            .collect()
    }

    // A footer too wide for its border drops whole hints from the end, keeps
    // its tail, and only the hints shown are clickable.
    #[test]
    fn a_narrow_footer_drops_whole_hints_and_keeps_its_tail() {
        let pairs = [("←→", "switch"), ("↑↓", "scroll"), ("Enter/i/q", "close")];
        let tail = || vec![Span::raw(" ▼ "), Span::raw("1-3/9 ")];
        let text = |l: &Line| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        assert_eq!(
            text(&fit_footer(&pairs, tail(), 80)),
            " ←→: switch  ↑↓: scroll  Enter/i/q: close  ▼ 1-3/9 "
        );
        assert_eq!(
            text(&fit_footer(&pairs, tail(), 40)),
            " ←→: switch  ↑↓: scroll  ▼ 1-3/9 "
        );
        assert_eq!(
            text(&fit_footer(&pairs, tail(), 28)),
            " ←→: switch  ▼ 1-3/9 "
        );

        let mut layout = crate::LayoutAreas::default();
        popup_hints(&mut layout, Rect::new(0, 0, 40, 10), &pairs, tail());
        let keys: Vec<_> = layout.hint_areas.iter().map(|(_, k)| k.code).collect();
        assert_eq!(
            keys,
            [
                crossterm::event::KeyCode::Left,
                crossterm::event::KeyCode::Right,
                crossterm::event::KeyCode::Up,
                crossterm::event::KeyCode::Down,
            ]
        );
    }

    // Narrow help wraps a description under its own column, never cutting it.
    #[test]
    fn narrow_help_wraps_every_row_under_its_description_column() {
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::Help { scroll: 0 };
        let text = render_to_text(&mut state, 40, 90);
        assert!(rows_touching_the_border(&text, 40).is_empty(), "{text}");
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.contains("Tab / 1-4     Switch tabs"))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(
            lines[at + 1].starts_with("│                (Dashboard"),
            "{}",
            lines[at + 1]
        );
        let at = lines
            .iter()
            .position(|l| l.contains("↑↓ navigate results"))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(
            lines[at + 1].starts_with("│                · ↑ recalls"),
            "{}",
            lines[at + 1]
        );
    }

    // A narrow Insights detail wraps or shrinks every row instead of cutting
    // it, starts right under its title, and keeps 6-character costs apart.
    #[test]
    fn narrow_insights_details_keep_every_row_inside_the_border() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        for k in 0..13 {
            let month = today - chrono::Duration::days(31 * k);
            state.daily_costs.push((month, 12_345.0));
        }
        state.stats.project_stats.insert(
            "test-project".to_string(),
            crate::aggregator::stats::ProjectStats {
                sessions: 1_262,
                tokens: 900_000_000,
                work_tokens: 223_000_000,
            },
        );
        state.tab = crate::Tab::Insights;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        for panel in crate::InsightsPanel::ALL {
            state.insights_panel = panel;
            let text = render_to_text(&mut state, 40, 90);
            let clipped = rows_touching_the_border(&text, 40);
            assert!(clipped.is_empty(), "panel {panel:?}: {clipped:#?}\n{text}");
            let lines: Vec<&str> = text.lines().collect();
            let top = lines.iter().position(|l| l.starts_with('┌')).unwrap();
            assert!(
                !lines[top + 1].trim_matches(['│', ' ']).is_empty(),
                "panel {panel:?} opens on a blank row\n{text}"
            );
        }
        state.insights_panel = crate::InsightsPanel::Metrics;
        let metrics = render_to_text(&mut state, 40, 90);
        assert!(metrics.contains("/ses"), "{metrics}");
        // A project row keeps its figures beside its bar.
        let bar_rows: Vec<&str> = metrics
            .lines()
            .filter(|l| l.contains(" ses ") && !l.starts_with("│  "))
            .collect();
        assert!(!bar_rows.is_empty(), "{metrics}");
        for row in bar_rows {
            assert!(row.contains('█') || row.contains('░'), "{row}");
        }
        assert!(metrics.contains(" 1262 ses 223M"), "{metrics}");
        state.insights_panel = crate::InsightsPanel::Monthly;
        let monthly = render_to_text(&mut state, 40, 90);
        let costs = monthly.lines().find(|l| l.contains("$12345")).unwrap();
        assert!(!costs.contains("5$"), "{costs}");
        assert!(monthly.contains("total: $"), "{monthly}");
    }

    // A narrow project detail packs its lifetime totals whole and splits each
    // session row after its date and branch.
    #[test]
    fn a_narrow_project_detail_keeps_every_figure() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let sessions = (0..3)
            .map(|i| {
                let mut s = make_session_with_tokens("proj", 900_000, 800_000, "claude-opus-5");
                s.file_path = std::path::PathBuf::from(format!("/tmp/proj/s{i}.jsonl"));
                s.git_branch = Some("feature/a-branch".to_string());
                s.day_tool_usage.insert(
                    "mcp__server1__a_tool_name_longer_than_any_narrow_row".to_string(),
                    7,
                );
                s
            })
            .collect();
        let mut state = make_test_app_state(vec![make_daily_group(today, sessions)]);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        let text = render_popup_text(&mut state, 40, 60);
        assert!(
            text.contains("…(21)"),
            "a long tool name keeps its count\n{text}"
        );
        let clipped = rows_touching_the_border(&text, 40);
        assert!(clipped.is_empty(), "{clipped:#?}\n{text}");
        for item in [
            "Cost ",
            "Tokens ",
            "Sessions 3",
            "Prompts ",
            "Range ",
            "Active 1d",
            "Opus 5",
        ] {
            assert!(text.contains(item), "{item}\n{text}");
        }
        let lines: Vec<&str> = text.lines().collect();
        let row = lines.iter().position(|l| l.contains("▶  1.")).unwrap();
        assert!(lines[row].contains("#a-branch"), "{}", lines[row]);
        assert!(
            lines[row + 1].contains('$') && lines[row + 1].contains('['),
            "{}",
            lines[row + 1]
        );
    }

    // A split row is three lines tall; picking the last one scrolls far
    // enough to show its title too.
    #[test]
    fn a_narrow_project_detail_shows_the_whole_last_row() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let sessions = (0..30)
            .map(|i| {
                let mut s = make_session("proj", None, None);
                s.file_path = std::path::PathBuf::from(format!("/tmp/proj/s{i}.jsonl"));
                s.custom_title = Some(format!("topic number {i}"));
                s
            })
            .collect();
        let mut state = make_test_app_state(vec![make_daily_group(today, sessions)]);
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "proj".to_string(),
            scroll: 0,
            cursor: 29,
        };
        let text = render_popup_text(&mut state, 40, 30);
        assert!(
            text.contains("▶ 30.") && text.contains("topic number 29"),
            "{text}"
        );
    }

    #[test]
    fn pack_items_never_splits_an_item() {
        let item = |s: &'static str| vec![Span::raw(s)];
        let text = |lines: Vec<Line>| -> Vec<String> {
            lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        let items = || vec![item("aaaa bb"), item("cc"), item("dddddd")];
        assert_eq!(text(pack_items(items(), 80)), ["  aaaa bb   cc   dddddd"]);
        assert_eq!(
            text(pack_items(items(), 14)),
            ["  aaaa bb   cc", "  dddddd"]
        );
        assert_eq!(
            text(pack_items(items(), 13)),
            ["  aaaa bb", "  cc   dddddd"]
        );
    }

    // The Models table keeps two columns at phone width; the cursor model's
    // detail lists the rest, right under the table rather than a page below.
    #[test]
    fn a_narrow_models_detail_lists_the_columns_the_table_drops() {
        let mut state = dashboard_detail(crate::DashPanel::Models);
        let text = render_to_text(&mut state, 40, 90);
        let lines: Vec<&str> = text.lines().collect();
        let rule = lines
            .iter()
            .position(|l| l.contains("  ─ ") && l.contains("───"))
            .unwrap_or_else(|| panic!("no detail rule\n{text}"));
        let detail: String = lines[rule..].concat();
        for label in [
            "total",
            "cost",
            "cache hit",
            "sessions",
            "$/ses",
            "last used",
        ] {
            assert!(detail.contains(label), "{label} missing\n{text}");
        }
        let blank = |l: &str| l.trim_matches(|c: char| c == '│' || c == ' ').is_empty();
        assert!(blank(lines[rule - 1]), "the spacer");
        assert!(
            !blank(lines[rule - 2]),
            "a table row sits right above\n{text}"
        );
    }

    // A narrow Ecosystem row keeps its name on the first line and moves the
    // session count and last use to a second, so neither is cut off.
    #[test]
    fn a_narrow_ecosystem_row_takes_two_lines() {
        let mut state = dashboard_detail(crate::DashPanel::Ecosystem);
        state
            .stats
            .tool_usage
            .insert("mcp__server1__do".to_string(), 3);
        let text = render_to_text(&mut state, 40, 60);
        let lines: Vec<&str> = text.lines().collect();
        for name in ["Built-in", "server1"] {
            let row = lines
                .iter()
                .position(|l| l.contains(name) && l.contains('▸'))
                .unwrap_or_else(|| panic!("{name} row\n{text}"));
            assert!(
                lines[row + 1].contains(" ses · "),
                "{name}: {}",
                lines[row + 1]
            );
        }
        let wide = render_to_text(&mut state, 140, 45);
        assert!(
            wide.lines()
                .any(|l| l.contains("server1") && l.contains(" ses · ")),
            "{wide}"
        );
    }

    // Hourly and Languages shrink their bars on a narrow popup, so the hour,
    // the name and the share all stay.
    #[test]
    fn narrow_hourly_and_languages_keep_names_and_shares() {
        let mut state = dashboard_detail(crate::DashPanel::Hourly);
        let text = render_to_text(&mut state, 40, 60);
        let row = text.lines().find(|l| l.contains("12:00-13:00")).unwrap();
        assert!(row.contains('%'), "{row}");

        let mut state = dashboard_detail(crate::DashPanel::Languages);
        let text = render_to_text(&mut state, 40, 60);
        let row = text
            .lines()
            .find(|l| l.contains("Rust"))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(row.contains('%') && row.contains('█'), "{row}");
    }

    // A detail popup too wide to centre with a margin fills the body under
    // the header and tabs instead; a wide screen keeps the centred box.
    #[test]
    fn a_narrow_detail_popup_fills_the_body() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        render_to_text(&mut state, 40, 90);
        let popup = state.layout.active_popup_area.expect("popup");
        assert_eq!(popup, state.layout.popup_body);
        assert_eq!((popup.x, popup.y, popup.width), (0, 2, 40));
        assert_eq!(popup.bottom(), 89, "the footer row stays");

        render_to_text(&mut state, 140, 45);
        let wide = ratatui::layout::Rect::new(0, 0, 140, 45);
        assert_eq!(
            state.layout.active_popup_area,
            Some(centered(wide, 104, 36))
        );
        assert_eq!(
            detail_popup_area(wide, state.layout.popup_body),
            Placement::Centered(centered(wide, 104, 36))
        );
    }

    // A phone-width dashboard stacks every panel at the full width, and the
    // Overview cards go two by two so each label shows whole.
    #[test]
    fn a_narrow_dashboard_stacks_its_panels_full_width() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 40, 90);
        for label in ["sessions", "active days", "work tokens", "cost (est.)"] {
            assert!(text.contains(label), "{label}:\n{text}");
        }
        let areas = &state.layout.dashboard_panel_areas;
        assert!(areas.len() >= 5, "{areas:?}");
        assert!(areas.iter().all(|(_, a)| a.width == 40), "{areas:?}");
    }

    // Stacked panels taller than the screen scroll whole panels, so the
    // focused one is always the one on screen.
    #[test]
    fn the_stacked_dashboard_scrolls_to_the_focused_panel() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        for panel in crate::DashPanel::ALL {
            state.dashboard_panel = panel;
            let text = render_to_text(&mut state, 40, 40);
            assert!(
                state
                    .layout
                    .dashboard_panel_areas
                    .iter()
                    .any(|(p, _)| *p == panel),
                "{panel:?}:\n{text}"
            );
        }
        state.dashboard_panel = crate::DashPanel::Languages;
        let text = render_to_text(&mut state, 40, 40);
        assert!(!text.contains("Overview"), "{text}");
    }

    // While stacked panels run off screen, a strip above the footer names
    // them all; a click on a name or on `▼` focuses that panel, and the
    // stack scrolls it in. With every panel on screen there is no strip.
    // The compact view marks time with dividers only at the first row, a new
    // day and a long pause; anything closer shares the divider above.
    #[test]
    fn time_dividers_mark_the_start_pauses_hours_and_days() {
        use chrono::TimeZone;
        let at = |d: u32, h: u32, m: u32| {
            chrono::Local
                .with_ymd_and_hms(2026, 3, d, h, m, 0) // lint-ok: date-literal
                .single()
                .map(|t| t.with_timezone(&chrono::Utc))
        };
        let label = |l: Option<Line>| l.map(|l| l.spans[1].content.trim().to_string());
        let mut clock = TimeDividers::default();
        assert_eq!(
            label(clock.before(at(2, 11, 31), 40)),
            Some("03-02 11:31".into())
        );
        assert_eq!(label(clock.before(at(2, 12, 20), 40)), None, "new hour");
        assert_eq!(label(clock.before(None, 40)), None, "no stamp");
        assert_eq!(label(clock.before(at(2, 13, 20), 40)), Some("13:20".into()));
        assert_eq!(label(clock.before(at(2, 14, 19), 40)), None);
        assert_eq!(label(clock.before(at(2, 23, 50), 40)), Some("23:50".into()));
        assert_eq!(
            label(clock.before(at(3, 0, 5), 40)),
            Some("03-03 00:05".into()),
            "a new day, however close"
        );
        let line = clock.before(at(3, 1, 30), 40).expect("pause");
        assert_eq!(line.width(), 40, "the rule spans the row");
    }

    // A popup title too long for a narrow border ends in `…`, never cut bare.
    #[test]
    fn a_narrow_project_picker_title_ends_in_an_ellipsis() {
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::ProjectPopup {
            selected: 0,
            scroll: 0,
            query: crate::state::TextInput::default(),
        };
        let text = render_to_text(&mut state, 40, 60);
        let top = text
            .lines()
            .find(|l| l.contains("Filter Project"))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(top.ends_with("…┐"), "{top}");
    }

    // A narrow conversation view puts the list over the panes, one under
    // another, instead of hiding the list and squeezing the panes side by side.
    #[test]
    fn a_narrow_conversation_view_stacks_the_list_over_the_panes() {
        let mut state = create_test_state();
        state.show_conversation = true;
        state.panes = vec![Default::default(), Default::default()];
        state.active_pane_index = Some(0);
        render_to_text(&mut state, 40, 90);
        let (list, _, _) = state.layout.session_list_area.expect("list shown");
        let panes: Vec<Rect> = state.layout.pane_areas.iter().map(|h| h.area).collect();
        assert_eq!(panes.len(), 2);
        assert!(list.bottom() <= panes[0].y && panes[0].bottom() <= panes[1].y);
        assert!(panes.iter().all(|p| p.width == 40), "{panes:?}");
        assert!(state.layout.stack_strip.is_empty(), "everything fits");

        // A hidden list leaves the panes the whole height.
        state.session_list_hidden = true;
        render_to_text(&mut state, 40, 90);
        assert!(state.layout.session_list_area.is_none());
        assert!(state.layout.pane_areas.iter().all(|p| p.area.height >= 12));

        // 140 columns keep the side-by-side layout.
        state.session_list_hidden = false;
        render_to_text(&mut state, 140, 45);
        let panes = &state.layout.pane_areas;
        assert_eq!(panes[0].area.y, panes[1].area.y);
    }

    // When the stack runs past the screen the strip names the list and every
    // pane; a click on one focuses it and scrolls it on screen.
    #[test]
    fn the_conversation_strip_focuses_what_it_names() {
        use crate::handlers::mouse::handle_mouse_click;
        let mut state = create_test_state();
        state.show_conversation = true;
        state.panes = (0..4).map(|_| Default::default()).collect();
        state.active_pane_index = Some(3);
        render_to_text(&mut state, 40, 30);
        assert!(state.layout.session_list_area.is_none(), "scrolled off");
        assert!(state.layout.pane_areas[3].area.height > 0);
        let (_, list) = *state
            .layout
            .stack_strip
            .iter()
            .find(|(t, _)| *t == crate::StripTarget::Conversation(None))
            .expect("list on the strip");
        handle_mouse_click(&mut state, list.x, list.y);
        assert_eq!(state.active_pane_index, None);
        render_to_text(&mut state, 40, 30);
        assert!(state.layout.session_list_area.is_some());
    }

    #[test]
    fn the_panel_strip_appears_only_when_panels_are_off_screen() {
        use crate::handlers::mouse::handle_mouse_click;
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        render_to_text(&mut state, 140, 45);
        assert!(state.layout.stack_strip.is_empty());

        state.dashboard_panel = crate::DashPanel::Activity;
        let text = render_to_text(&mut state, 40, 40);
        assert!(text.contains("Act Hour Cost"), "{text}");
        let shown = |state: &crate::AppState, p| {
            state
                .layout
                .dashboard_panel_areas
                .iter()
                .any(|(q, _)| *q == p)
        };
        assert!(!shown(&state, crate::DashPanel::Languages));
        let (down, area) = *state.layout.stack_strip.last().expect("strip");
        let crate::StripTarget::Dashboard(next) = down else {
            panic!("{down:?}")
        };
        assert!(!shown(&state, next), "▼ points below the shown panels");
        handle_mouse_click(&mut state, area.x, area.y);
        assert_eq!(state.dashboard_panel, next);
        render_to_text(&mut state, 40, 40);
        assert!(shown(&state, next));

        let (_, lang) = *state
            .layout
            .stack_strip
            .iter()
            .find(|(t, _)| *t == crate::StripTarget::Dashboard(crate::DashPanel::Languages))
            .unwrap();
        handle_mouse_click(&mut state, lang.x, lang.y);
        render_to_text(&mut state, 40, 40);
        assert!(shown(&state, crate::DashPanel::Languages));
    }

    // Moving focus onto a panel already on screen does not scroll: the stack
    // moves only when the focused panel would leave the screen.
    #[test]
    fn focus_within_the_screen_keeps_the_stack_still() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Languages;
        render_to_text(&mut state, 40, 40);
        let before = state.layout.dashboard_panel_areas.clone();
        assert!(
            before
                .iter()
                .any(|(p, _)| *p == crate::DashPanel::Ecosystem)
        );
        let left = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Left);
        crate::handlers::keyboard::handle_default_key(&mut state, left, |_| {});
        assert_eq!(state.dashboard_panel, crate::DashPanel::Ecosystem);
        render_to_text(&mut state, 40, 40);
        assert_eq!(state.layout.dashboard_panel_areas, before);
    }

    // A month label never runs into the frame: past the last week it is
    // right-aligned instead, so every label on the month row is whole.
    #[test]
    fn heatmap_month_labels_are_whole_at_every_width() {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Activity;
        for width in 40..=140 {
            let text = render_to_text(&mut state, width, 45);
            let lines: Vec<&str> = text.lines().collect();
            let title = lines.iter().position(|l| l.contains("Activity")).unwrap();
            let row = lines[title + 1];
            let inner: String = row.chars().skip(1).take_while(|c| *c != '│').collect();
            for token in inner.split_whitespace() {
                let month = token.split_once('/').map_or(token, |(_, m)| m);
                assert!(MONTHS.contains(&month), "{width}: {token:?} in {row}");
            }
        }
    }

    // On a narrow terminal the name column gives way, never a figure: a
    // right-aligned number cut at its head reads as a smaller one.
    #[test]
    fn narrow_compact_panels_keep_whole_figures() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.aggregated_model_tokens.insert(
            "Model Long Name".to_string(),
            crate::tokens::TokenStats {
                input_tokens: 42_900_000,
                ..Default::default()
            },
        );
        // A stacked dashboard scrolls to the focused panel.
        state.dashboard_panel = crate::DashPanel::Models;
        let text = render_to_text(&mut state, 80, 30);
        assert!(text.contains("42.9M"), "{text}");
    }

    // A month divider heads the days it sums: the first body line under the
    // column header is the newest month's divider.
    #[test]
    fn a_month_divider_heads_its_month() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Costs;
        let text = render_to_text(&mut state, 140, 45);
        let lines: Vec<&str> = text.lines().collect();
        let head = lines
            .iter()
            .position(|l| l.contains(" cost ") && l.contains(" work "))
            .unwrap_or_else(|| panic!("no column header\n{text}"));
        let newest = state.daily_groups.iter().map(|g| g.date).max().unwrap();
        let month = {
            use chrono::Datelike;
            format!("{:02}-{:02}", newest.year() % 100, newest.month())
        };
        assert!(
            lines[head + 1].contains("── ") && lines[head + 1].contains(&month),
            "{}\n{text}",
            lines[head + 1]
        );
    }

    // Server rows pad the tool count, so the session column stays aligned
    // whether a server has one tool or many.
    #[test]
    fn ecosystem_server_rows_keep_their_columns_aligned() {
        let mut state = create_test_state();
        state
            .stats
            .tool_usage
            .insert("mcp__server1__a".to_string(), 5);
        for t in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"] {
            state
                .stats
                .tool_usage
                .insert(format!("mcp__server2__{t}"), 3);
        }
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 0;
        let text = render_to_text(&mut state, 140, 45);
        let ses_at: Vec<usize> = text
            .lines()
            .filter(|l| l.contains(" tool") && l.contains(" ses"))
            .map(|l| l[..l.find(" ses").unwrap()].chars().count())
            .collect();
        assert!(ses_at.len() >= 2, "{text}");
        assert!(
            ses_at.windows(2).all(|w| w[0] == w[1]),
            "{ses_at:?}\n{text}"
        );
    }

    // The table names both figures: work for comparing models, total (cache
    // included) for reading the cost column beside it.
    #[test]
    fn the_model_table_shows_work_and_cache_inclusive_total() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let today = chrono::Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![make_session_with_tokens("p", 1_000, 0, "claude-opus-4-6")],
        )];
        let mut state = make_test_app_state(groups);
        state.aggregated_model_tokens.insert(
            "Opus 4.6".to_string(),
            crate::tokens::TokenStats {
                input_tokens: 1_000,
                cache_read_tokens: 9_000,
                ..Default::default()
            },
        );
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        let text = render_to_text(&mut state, 140, 45);
        let header = text
            .lines()
            .find(|l| l.contains("cache hit"))
            .expect("header");
        let words: Vec<&str> = header.split_whitespace().collect();
        assert!(
            words.contains(&"work") && words.contains(&"total"),
            "{header}"
        );
        let row = text
            .lines()
            .skip_while(|l| !l.contains("cache hit"))
            .find(|l| l.contains("Opus 4.6"))
            .expect("row");
        assert!(row.contains("1.00K") && row.contains("10.0K"), "{row}");
    }

    #[test]
    fn a_recent_sort_scales_project_bars_by_the_largest_project() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let groups = vec![
            make_daily_group(today, vec![make_session("small", None, None)]),
            make_daily_group(
                today - chrono::Duration::days(3),
                vec![make_session("big", None, None)],
            ),
        ];
        let mut state = make_test_app_state(groups);
        state.stats.project_stats.clear();
        for (name, work) in [("small", 100), ("big", 10_000)] {
            state.stats.project_stats.insert(
                name.to_string(),
                crate::aggregator::stats::ProjectStats {
                    sessions: 1,
                    tokens: work,
                    work_tokens: work,
                },
            );
        }
        // Recency ranks by `project_list`; the smaller project is the newer one.
        state.project_list = vec![
            ("small".to_string(), 100, today),
            ("big".to_string(), 10_000, today - chrono::Duration::days(3)),
        ];
        state.dashboard_projects_sort = crate::RankSort::Recency;
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Projects;
        let text = render_to_text(&mut state, 140, 45);
        let full = "█".repeat(12);
        let full_bars = text.lines().filter(|l| l.contains(&full)).count();
        assert_eq!(
            full_bars, 1,
            "only the largest project fills its bar:\n{text}"
        );
    }

    // A model with no pricing entry can't pass as free: its cost cell reads
    // `$?`, and with the cursor on it the figures below say why.
    #[test]
    fn a_model_without_pricing_is_flagged_in_the_table_and_its_figures() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        let unknown_model = "claude-future-x".to_string();
        let tokens = crate::tokens::TokenStats {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        };
        state
            .aggregated_model_tokens
            .insert(unknown_model.clone(), tokens.clone());
        state.models_without_pricing.insert(unknown_model.clone());
        // A session on the model, so $/ses has a count to divide by.
        let mut session = crate::test_helpers::helpers::make_session("p", None, None);
        session.file_path = std::path::PathBuf::from("/t/future.jsonl");
        session
            .day_tokens_by_model
            .insert(unknown_model.clone(), tokens);
        state.daily_groups[0].sessions.push(session);
        let mut models: Vec<(String, u64, ())> = state
            .aggregated_model_tokens
            .iter()
            .map(|(n, t)| (n.clone(), t.work_tokens(), ()))
            .collect();
        state.sort_models(&mut models);
        state.dashboard_scroll[crate::DashPanel::Models] =
            models.iter().position(|m| m.0 == unknown_model).unwrap();
        let text = render_to_text(&mut state, 140, 35);
        // Both money columns flag the gap, $/ses included.
        assert!(
            text.lines()
                .any(|l| l.contains("claude-futur") && l.matches("$?").count() == 2),
            "{text}"
        );
        assert!(text.contains("⚠ no pricing"), "{text}");
    }

    #[test]
    fn projects_sharing_a_basename_stay_distinguishable_in_the_detail() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Projects;
        state.stats.project_stats.clear();
        let names = ["/work/dev/foo", "/other/area/foo"];
        let labels = ["foo (dev)", "foo (area)"];
        for (name, label) in names.into_iter().zip(labels) {
            state.stats.project_stats.insert(
                name.to_string(),
                crate::aggregator::ProjectStats {
                    sessions: 1,
                    tokens: 10,
                    work_tokens: 10,
                },
            );
            state
                .project_labels
                .insert(name.to_string(), label.to_string());
        }
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("foo (dev)") && text.contains("foo (area)"),
            "{text}"
        );
    }

    #[test]
    fn the_monthly_panel_shows_tokens_beside_cost() {
        for (w, h) in [(120, 35), (140, 45)] {
            let mut state = create_test_state();
            state.tab = crate::Tab::Insights;
            // The fixture's two days may straddle a month end.
            let first = state.first_active_day().unwrap();
            let one = chrono::Datelike::month(&first)
                == chrono::Datelike::month(&chrono::Local::now().date_naive());
            let average = if one { "6.00K/mo" } else { "3.00K/mo" };
            let text = render_to_text(&mut state, w, h);
            assert!(text.contains(average), "{w}x{h}:\n{text}");
            assert!(
                text.contains("██ cost  ██ tokens"),
                "{w}x{h}: legend missing"
            );
        }
    }

    // With history older than a year, the popup scrolls further back than
    // the panel shows, yet both quote the same trailing-year average.
    #[test]
    fn the_monthly_panel_and_popup_quote_one_average() {
        let avg_of = |text: &str| -> String {
            let i = text.find("avg: $").expect("avg label");
            let head = text[i..].split('|').next().unwrap();
            head.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let mut state = create_test_state();
        // A cost on the 1st of each of the last 13 months: more history than
        // the trailing year, with the oldest month the priciest.
        let first = chrono::Datelike::with_day(&chrono::Local::now().date_naive(), 1).unwrap();
        for k in 1..=13 {
            let month = first.checked_sub_months(chrono::Months::new(k)).unwrap();
            let mut s = crate::test_helpers::helpers::make_session("old", None, Some("b"));
            s.day_input_tokens = 1_000 * u64::from(k);
            state
                .daily_groups
                .push(crate::test_helpers::helpers::make_daily_group(
                    month,
                    vec![s],
                ));
            state.daily_costs.push((month, 100.0 * f64::from(k)));
        }
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Monthly;
        let panel = render_to_text(&mut state, 140, 45);
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        let popup = render_to_text(&mut state, 140, 45);
        let popup_avg = popup.lines().find(|l| l.contains("total: $")).map(avg_of);
        assert_eq!(popup_avg, Some(avg_of(&panel)), "{panel}\n{popup}");
    }

    #[test]
    fn the_week_trend_and_hour_grid_live_in_the_weekly_popup_only() {
        for (w, h) in [(120, 35), (140, 45)] {
            let mut state = create_test_state();
            // A prior same weekday, active from midnight, so today has a usual to
            // compare with at any hour.
            let week_ago = chrono::Local::now().date_naive() - chrono::Duration::days(7);
            let mut prior = crate::test_helpers::helpers::make_session("proj", None, Some("w"));
            prior.day_hourly_work_tokens.insert(0, 1_000);
            state
                .daily_groups
                .push(crate::test_helpers::helpers::make_daily_group(
                    week_ago,
                    vec![prior],
                ));
            state.tab = crate::Tab::Insights;
            let panel = render_to_text(&mut state, w, h);
            // The Weekly panel is the fixed-width left of the bottom row;
            // Monthly's own `so far` sits to its right.
            let weekly_cols = usize::from(insights::WEEKLY_W);
            let in_weekly = panel.lines().any(|l| {
                l.chars()
                    .take(weekly_cols)
                    .collect::<String>()
                    .contains("so far")
            });
            assert!(!in_weekly, "{w}x{h}: the week trend is popup-only");
            assert!(
                !panel.contains("of usual"),
                "{w}x{h}: today against its weekday lives on Daily"
            );
            state.insights_panel = crate::InsightsPanel::Weekly;
            state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
            let popup = render_to_text(&mut state, w, h);
            assert!(popup.contains("Last 12 weeks"), "{w}x{h}:\n{popup}");
        }
        let mut state = create_test_state();
        state.insights_panel = crate::InsightsPanel::Weekly;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        let popup = render_to_text(&mut state, 140, 45);
        assert!(popup.contains("By hour"), "{popup}");
        render_to_text(&mut state, 60, 20);
    }

    // A day's tokens count its subagents on every surface, as its cost does.
    #[test]
    fn the_costs_panel_day_row_counts_subagent_tokens() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let mut sub = crate::test_helpers::helpers::make_session("proj", None, Some("sub"));
        sub.is_subagent = true;
        sub.day_input_tokens = 40_000;
        sub.day_output_tokens = 0;
        let group = state
            .daily_groups
            .iter_mut()
            .find(|g| g.date == today)
            .unwrap();
        let before = group.work_tokens();
        group.sessions.push(sub);
        let expected = crate::format_number(before + 40_000);
        state.tab = crate::Tab::Dashboard;
        let text = render_to_text(&mut state, 140, 45);
        let costs_row = text
            .lines()
            .find(|l| l.contains("1.") && l.contains("(") && l.contains("$"))
            .unwrap_or_default();
        assert!(
            costs_row.contains(&expected),
            "{expected} missing: {costs_row}"
        );
    }

    // The panel and popup take a language's share of the same rows, so the
    // catch-all "Other" count never enters one denominator but not the other.
    #[test]
    fn a_languages_share_is_the_same_in_the_panel_and_the_popup() {
        let mut state = create_test_state();
        state.stats.language_usage = [("Rust".to_string(), 60), ("Other".to_string(), 40)]
            .into_iter()
            .collect();
        state.stats.extension_usage = [("rs".to_string(), 60), ("xyz".to_string(), 30)]
            .into_iter()
            .collect();
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Languages;
        let panel = render_to_text(&mut state, 140, 45);
        state.active_popup = crate::ActivePopup::DashboardDetail;
        let popup = render_to_text(&mut state, 140, 45);
        for text in [&panel, &popup] {
            let row = text
                .lines()
                .find(|l| l.contains("Rust"))
                .unwrap_or_default();
            assert!(row.contains("66%"), "{row}");
        }
    }

    // The project popup counts what the project's subagents did, as the
    // Ecosystem view does; its session count stays the user's.
    #[test]
    fn the_project_popup_counts_its_subagents_tool_calls() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let mut user = crate::test_helpers::helpers::make_session("~/solo", None, None);
        user.day_tool_usage.insert("Grep".to_string(), 1);
        let mut sub = crate::test_helpers::helpers::make_session("~/solo", None, Some("sub"));
        sub.is_subagent = true;
        sub.parent_path = Some(user.file_path.clone());
        sub.day_tool_usage.insert("Grep".to_string(), 6);
        let group = state
            .daily_groups
            .iter_mut()
            .find(|g| g.date == today)
            .unwrap();
        group.sessions.extend([user, sub]);
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "~/solo".to_string(),
            scroll: 0,
            cursor: 0,
        };
        let text = render_to_text(&mut state, 140, 45);
        let row = text
            .lines()
            .find(|l| l.contains("Grep"))
            .unwrap_or_default();
        assert!(row.contains('7'), "{row}\n{text}");
    }

    // Daily sets the day against its weekday: today up to this hour, a past
    // day in full, each average built from the same weekday before it.
    #[test]
    fn the_daily_activity_sets_the_day_against_its_usual_weekday() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let day = |back: i64, tokens: u64| {
            let mut s = make_session("proj", None, None);
            s.day_hourly_work_tokens.insert(0, tokens);
            make_daily_group(today - chrono::Duration::days(back), vec![s])
        };
        let mut state = make_test_app_state(vec![day(0, 300), day(7, 100), day(14, 200)]);
        state.tab = crate::Tab::Daily;
        let wd = today.format("%a").to_string();
        let at = |state: &AppState, back: i64| {
            state
                .daily_groups
                .iter()
                .position(|g| g.date == today - chrono::Duration::days(back))
                .unwrap()
        };

        state.selected_day = at(&state, 0);
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains(&format!("200% of usual {wd} by now")),
            "{text}"
        );
        state.selected_day = at(&state, 7);
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains(&format!("50% of usual {wd}")), "{text}");
        assert!(
            !text.contains("by now"),
            "a past day compares in full: {text}"
        );
        // Narrowing drops the share before active hours, never a figure.
        for w in (90..=140).step_by(5) {
            let text = render_to_text(&mut state, w, 35);
            let line = text.lines().find(|l| l.contains('$')).unwrap_or_default();
            if line.contains("of usual") {
                assert!(line.contains("active:"), "{w}: {line}");
            }
        }

        state.selected_day = at(&state, 0);
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        let popup = render_popup_text(&mut state, 140, 45);
        assert!(popup.contains("300 vs 150 (200%)"), "{popup}");
    }

    // A narrow Activity box drops optional fields before it cuts a figure:
    // the day's cost always ends the line whole.
    #[test]
    fn the_daily_activity_line_never_cuts_the_cost() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let mut sub = crate::test_helpers::helpers::make_session("proj", None, Some("sub"));
        sub.is_subagent = true;
        sub.day_input_tokens = 432_000;
        sub.day_hourly_work_tokens.insert(14, 432_000);
        let group = state
            .daily_groups
            .iter_mut()
            .find(|g| g.date == today)
            .unwrap();
        for s in &mut group.sessions {
            s.day_input_tokens = 1_100_000;
        }
        group.sessions.push(sub);
        state.selected_day = state
            .daily_groups
            .iter()
            .position(|g| g.date == today)
            .unwrap();
        state.tab = crate::Tab::Daily;
        for (w, h) in (90..=140).step_by(5).map(|w| (w, 35)) {
            let text = render_to_text(&mut state, w, h);
            let line = text
                .lines()
                .find(|l| l.contains("active:") || l.contains(" sub)"))
                .unwrap_or_default();
            let cell = line.split('│').nth(1).unwrap_or_default().trim_end();
            assert!(
                cell.chars().last().is_some_and(|c| c.is_ascii_digit()),
                "{w}x{h}: cost cut in `{cell}`"
            );
        }
    }

    // Breakdown names an MCP tool as every other view does, not by its key.
    #[test]
    fn the_breakdown_shows_mcp_tools_by_their_short_name() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let key = "mcp__server1__action";
        let group = state
            .daily_groups
            .iter_mut()
            .find(|g| g.date == today)
            .unwrap();
        group.sessions[0].day_tool_usage.insert(key.to_string(), 3);
        state.selected_day = state
            .daily_groups
            .iter()
            .position(|g| g.date == today)
            .unwrap();
        state.tab = crate::Tab::Daily;
        let text = render_to_text(&mut state, 140, 45);
        assert!(!text.contains("mcp__server1"), "{text}");
        assert!(
            text.contains(&crate::aggregator::format_tool_short(key)),
            "{text}"
        );
    }

    // The grid stays put above a long table; the table scrolls so the cursor
    // row stays in view, and the footer counts the cursor's place.
    #[test]
    fn the_model_table_scrolls_under_a_fixed_grid_to_keep_the_cursor_seen() {
        let mut state = create_test_state();
        for i in 0..30 {
            let name = format!("Model {i:02}");
            state.aggregated_model_tokens.insert(
                name.clone(),
                crate::aggregator::TokenStats {
                    input_tokens: 1_000 + i,
                    ..Default::default()
                },
            );
            state.model_costs.push((name, 1.0));
        }
        state.dashboard_models_sort = crate::RankSort::Tokens;
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Models;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        let label = short_month(
            &chrono::Local::now()
                .date_naive()
                .format("%Y-%m")
                .to_string(),
        );
        let total = state.aggregated_model_tokens.len();
        state.dashboard_scroll[crate::DashPanel::Models] = total - 1;
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains(&label), "the grid stays:\n{text}");
        assert!(text.contains(&format!("{total}/{total}")), "{text}");
        let cursor_row = text.lines().find(|l| l.contains(" ▶ ")).unwrap();
        assert!(
            cursor_row.contains("Sonnet 4") || cursor_row.contains("Model 00"),
            "{text}"
        );
    }

    // The Projects list names its drill-in, and the project popup it opens is
    // the size every detail popup shares.
    #[test]
    fn the_projects_drill_in_is_hinted_and_full_size() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Projects;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        let list = render_to_text(&mut state, 140, 45);
        assert!(list.contains("Enter: open-project"), "{list}");
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "~/proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        render_to_text(&mut state, 140, 45);
        let area = ratatui::layout::Rect::new(0, 0, 140, 45);
        assert_eq!(
            state.layout.active_popup_area,
            Some(detail_popup_area(area, area).rect())
        );
    }

    // Each popup's footer names the keys it takes, and the Breakdown detail is
    // the shared detail size.
    #[test]
    fn popup_footers_name_their_keys_and_breakdown_is_full_size() {
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::Help { scroll: 0 };
        assert!(render_to_text(&mut state, 140, 45).contains("?/q/Esc: close"));

        state.tab = crate::Tab::Insights;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        assert!(render_to_text(&mut state, 140, 45).contains("↑↓: scroll  Enter/i/q: close"));

        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "~/proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        assert!(render_to_text(&mut state, 140, 45).contains("Enter: info  q/Esc: back"));

        state.active_popup = crate::ActivePopup::None;
        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::DailyBreakdown { scroll: 0 };
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("Enter/Esc: close"), "{text}");
        let area = ratatui::layout::Rect::new(0, 0, 140, 45);
        let popup = detail_popup_area(area, area).rect();
        let row = text.lines().position(|l| l.contains("┌ Breakdown ("));
        assert_eq!(
            row,
            Some(usize::from(popup.y)),
            "not the shared size:\n{text}"
        );
    }

    // The breakdown popup overlays the day panels: a click inside keeps it,
    // a click on a panel behind it closes it without moving the focus.
    #[test]
    fn a_click_outside_the_breakdown_popup_closes_it() {
        use crate::handlers::mouse::handle_mouse_click;
        let mut state = create_test_state();
        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::DailyBreakdown { scroll: 0 };
        render_to_text(&mut state, 140, 45);
        let popup = state.layout.active_popup_area.expect("popup area recorded");
        let panel = state.layout.activity_panel_area.expect("activity panel");
        handle_mouse_click(&mut state, popup.x + 2, popup.y + 2);
        assert!(state.show_daily_breakdown(), "a click inside keeps it open");

        let before = state.daily_panel;
        let (col, row) = (0..panel.height)
            .flat_map(|dy| (0..panel.width).map(move |dx| (panel.x + dx, panel.y + dy)))
            .find(|&(c, r)| !popup.contains(ratatui::layout::Position::new(c, r)))
            .expect("part of the activity panel shows beside the popup");
        handle_mouse_click(&mut state, col, row);
        assert!(!state.show_daily_breakdown());
        assert_eq!(state.daily_panel, before);
    }

    // The day's activity popup: the day against its usual weekday, then a row
    // per session with its subagents' hours folded in, at the shared size.
    #[test]
    fn the_day_activity_popup_folds_subagent_hours_into_their_session() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let idx = state
            .daily_groups
            .iter()
            .position(|g| g.date == today)
            .unwrap();
        let group = &mut state.daily_groups[idx];
        group.sessions[0].day_hourly_work_tokens = [(9, 1_000)].into_iter().collect();
        let parent = group.sessions[0].file_path.clone();
        let mut sub = crate::test_helpers::helpers::make_session("proj", None, Some("sub"));
        sub.is_subagent = true;
        sub.parent_path = Some(parent);
        sub.day_hourly_work_tokens = [(9, 500)].into_iter().collect();
        group.sessions.push(sub);
        state.selected_day = idx;
        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("against a usual") && text.contains("Sessions (1)"),
            "{text}"
        );
        assert!(
            text.contains("within usual") && text.contains("short of usual"),
            "{text}"
        );
        let lines: Vec<&str> = text.lines().collect();
        let header = lines
            .iter()
            .position(|l| l.contains("Sessions (1)"))
            .unwrap();
        // The header, the axis, then the session's own row.
        assert!(
            lines[header + 2].contains("1.50K"),
            "subagent hours not folded:\n{text}"
        );
        let area = ratatui::layout::Rect::new(0, 0, 140, 45);
        assert_eq!(
            state.layout.active_popup_area,
            Some(detail_popup_area(area, area).rect())
        );
        render_to_text(&mut state, 60, 20);
    }

    // Each hour fills to the higher of the day and its usual: muted where
    // both reach, full where the day is past it, shaded where it fell short.
    #[test]
    fn a_taller_bar_changes_tone_at_the_usual() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let idx = state
            .daily_groups
            .iter()
            .position(|g| g.date == today)
            .unwrap();
        state.daily_groups[idx].sessions[0].day_hourly_work_tokens =
            [(9, 1_000), (14, 100)].into_iter().collect();
        let mut prior = crate::test_helpers::helpers::make_session("proj", None, Some("w"));
        prior.day_hourly_work_tokens = [(9, 400), (14, 800)].into_iter().collect();
        state
            .daily_groups
            .push(crate::test_helpers::helpers::make_daily_group(
                today - chrono::Duration::days(7),
                vec![prior],
            ));
        state.selected_day = idx;
        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        let buf = render_buffer(&mut state, 140, 45);
        let tone_of = |fg| {
            buf.content()
                .iter()
                .any(|c| c.symbol() == "█" && c.fg == fg)
        };
        assert!(
            tone_of(theme::primary_with_intensity(0.35)),
            "no muted part within the usual"
        );
        assert!(tone_of(theme::TOKENS), "no full part above the usual");
        let shaded = buf.content().iter().any(|c| c.symbol() == "░");
        assert!(shaded, "the shortfall below the usual is not shaded");
        assert!(
            !buf.content()
                .iter()
                .any(|c| c.symbol() == "─" && c.bg == theme::TOKENS)
        );
    }

    // The cursor row is marked, and the view follows it down past the chart.
    #[test]
    fn the_activity_cursor_row_is_marked_and_kept_in_view() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let idx = state
            .daily_groups
            .iter()
            .position(|g| g.date == today)
            .unwrap();
        for i in 0..30u8 {
            let mut s = crate::test_helpers::helpers::make_session(&format!("p{i:02}"), None, None);
            s.day_hourly_work_tokens.insert(i % 24, 10);
            state.daily_groups[idx].sessions.push(s);
        }
        state.selected_day = idx;
        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::DayActivity {
            scroll: 0,
            cursor: 0,
        };
        assert!(render_to_text(&mut state, 140, 45).contains("▶ "));
        state.set_day_activity_cursor(30);
        let text = render_to_text(&mut state, 140, 45);
        assert!(state.day_activity_scroll() > 0, "the view did not follow");
        assert!(text.contains("▶ "), "cursor row scrolled out:\n{text}");
    }

    #[test]
    fn test_session_count_uses_ses_suffix_not_s() {
        // Regression: `Xs` suffix is confusable with seconds. Must be `X ses`.
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Projects; // Projects

        let text = render_to_text(&mut state, 140, 35);
        // Must contain " ses" (space prefix) — never " 357s" raw form.
        if text.contains("ses") {
            // OK if Projects detail rendered with at least one row.
            assert!(
                !text.contains("357s") && !text.contains("100s"),
                "should NOT use raw `Ns` suffix. Got:\n{text}"
            );
        }
    }

    #[test]
    fn test_draw_help_overlay_renders() {
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::Help { scroll: 0 };
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("Switch tabs"),
            "help overlay should contain keybinding text 'Switch tabs'"
        );
        assert!(
            text.contains("Quit (press twice"),
            "help overlay should contain the quit line"
        );
    }

    #[test]
    fn test_draw_narrow_terminal() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        render_to_text(&mut state, 60, 20);

        state.tab = crate::Tab::Insights;
        render_to_text(&mut state, 60, 20);

        state.tab = crate::Tab::Daily;
        render_to_text(&mut state, 60, 20);
    }

    #[test]
    fn test_draw_minimal_terminal() {
        let mut state = create_test_state();
        for tab in [
            crate::Tab::Dashboard,
            crate::Tab::Daily,
            crate::Tab::Insights,
        ] {
            state.tab = tab;
            render_to_text(&mut state, 40, 10);
        }
    }

    #[test]
    fn test_draw_loading_state() {
        let mut state = create_test_state();
        state.loading = true;
        // Loading screen shows animated logo, not a tab view
        // Just verify it renders without panic
        render_to_text(&mut state, 120, 35);
    }

    #[test]
    fn test_draw_error_state() {
        let mut state = create_test_state();
        state.error = Some("Test error message".to_string());
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("Test error message"),
            "error state should display the error message"
        );
    }

    #[test]
    fn test_draw_empty_data() {
        let mut state = create_test_state();
        state.daily_groups.clear();
        state.daily_costs.clear();
        state.total_cost = 0.0;
        state.stats = crate::aggregator::Stats::default();

        for tab in [
            crate::Tab::Dashboard,
            crate::Tab::Daily,
            crate::Tab::Insights,
        ] {
            state.tab = tab;
            render_to_text(&mut state, 120, 35);
        }
    }

    // A rate over nothing is not computable: 0% would read as "every tool
    // call failed" or "nothing was cached for long", both claims about data.
    #[test]
    fn a_rate_with_nothing_to_divide_reads_as_a_dash() {
        let mut state = create_test_state();
        state.stats.tool_success_count = 0;
        state.stats.tool_error_count = 0;
        state.stats.total_tokens = crate::aggregator::TokenStats::default();
        state.tab = crate::Tab::Insights;
        state.insights_panel = crate::InsightsPanel::Metrics;
        let panel = render_to_text(&mut state, 140, 45);
        assert!(panel.contains("— tool success"), "{panel}");
        assert!(panel.contains("— cache hit"), "{panel}");
        assert!(panel.contains("— read per work token"), "{panel}");
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        let popup = render_to_text(&mut state, 140, 45);
        for label in ["Cache Hit Rate", "Cache 5m/(5m+1h)", "Tool Success Rate"] {
            let line = popup.lines().find(|l| l.contains(label)).expect(label);
            assert!(line.contains('—') && !line.contains("0.0%"), "{line}");
        }
    }

    #[test]
    fn test_insights_metrics_values() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        let text = render_to_text(&mut state, 120, 35);

        // cache_hit_rate = 40000 / (50000 + 40000) * 100 = 44.4%
        assert!(
            text.contains("44.4% cache hit"),
            "should show Cache Hit Rate"
        );
        // tool_success_rate = 90 / (90+10) * 100 = 90.0%
        assert!(
            text.contains("90.0% tool success"),
            "should show tool success rate 90.0%"
        );
        // avg_cost_per_day = 100.0 / 10 = $10.00
        assert!(
            text.contains("$10.00 per day"),
            "should show $10.00 per day"
        );
        // tokens_per_day = 60000 / 10 = 6000
        assert!(
            text.contains("6.00K tokens per day"),
            "should show 6.00K tokens per day"
        );
        // reread = (50000 + 10000 + 40000) / 60000 = ×1.7; a phone-width card,
        // even two to a row, is too narrow for the long label.
        assert!(text.contains("×1.7 read per work token"), "{text}");
        let narrow = render_to_text(&mut state, 40, 30);
        assert!(narrow.contains("×1.7 re-read"), "{narrow}");
        let wide = render_to_text(&mut state, 140, 45);
        let kinds = state.stats.tool_usage.len();
        assert!(wide.contains(&format!("{kinds} tools used")), "{wide}");
        // Both card rows share one grid: each card's text centres over the
        // card below it.
        let centre = |line: &str, card: &str| {
            let chars: Vec<char> = line.chars().collect();
            let needle: Vec<char> = card.chars().collect();
            let at = chars
                .windows(needle.len())
                .position(|w| w == needle.as_slice())
                .unwrap();
            at * 2 + needle.len()
        };
        let top = wide
            .lines()
            .find(|l| l.contains("cache hit"))
            .expect("top row");
        let bottom = wide
            .lines()
            .find(|l| l.contains("tokens per day"))
            .expect("bottom row");
        let tools = format!("{kinds} tools used");
        let ups = [
            "44.4% cache hit",
            "×1.7 read per work token",
            "90.0% tool success",
            &tools,
        ];
        let downs = [
            "$10.00 per day",
            "6.00K tokens per day",
            "6.00K tokens per session",
            "10 sessions",
        ];
        for (up, down) in ups.into_iter().zip(downs) {
            let (a, b) = (centre(top, up), centre(bottom, down));
            assert!(
                a.abs_diff(b) <= 4,
                "{up} centres at {a}/2, {down} at {b}/2\n{top}\n{bottom}"
            );
        }
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        let popup = render_to_text(&mut state, 140, 45);
        let line = popup
            .lines()
            .find(|l| l.contains("Re-read"))
            .expect("popup row");
        assert!(
            line.contains("×1.7"),
            "card and popup quote one figure: {line}"
        );
        // The ratio's two sides sit on the line above it.
        let sides = popup
            .lines()
            .find(|l| l.contains(" Work "))
            .expect("work row");
        let total = crate::format_number(state.stats.total_tokens.all_tokens());
        assert!(sides.contains("60.0K") && sides.contains(&total), "{sides}");
    }

    #[test]
    fn test_cost_style_boundary_values() {
        // Each cutoff uses a strict `>` comparison, so the cutoff itself
        // belongs to the lower tier. Spot-check every band edge.
        assert_eq!(cost_style(20.0).fg, Some(theme::SUCCESS));
        assert_eq!(cost_style(20.01).fg, Some(theme::WARNING));
        assert_eq!(cost_style(60.0).fg, Some(theme::WARNING));
        assert_eq!(cost_style(60.01).fg, Some(theme::ERROR));
        assert_eq!(cost_style(100.0).fg, Some(theme::ERROR));
        assert_eq!(cost_style(100.01).fg, Some(theme::DANGER));
        assert_eq!(cost_style(300.0).fg, Some(theme::DANGER));
        assert_eq!(cost_style(300.01).fg, Some(theme::CRITICAL));
    }

    #[test]
    fn test_draw_insights_single_day_data() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        // Only today's data, so calendar_days = 1
        let today = chrono::Local::now().date_naive();
        state.daily_groups.retain(|g| g.date == today);

        let text = render_to_text(&mut state, 120, 35);
        // calendar_days = 1, tokens_per_day = 60000 / 1 = 60000 = "60.0K"
        assert!(
            text.contains("60.0K/day"),
            "with single day, tokens_per_day should be 60.0K, got:\n{text}"
        );
    }

    #[test]
    fn test_draw_insights_subagent_excluded() {
        use crate::aggregator::SessionInfo;

        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;

        let today = chrono::Local::now().date_naive();
        let subagent_session = SessionInfo {
            verified_cwd: None,
            file_path: std::path::PathBuf::from("/tmp/agent-test.jsonl"),
            project_name: "test-project".to_string(),
            git_branch: None,
            session_first_timestamp: chrono::Utc::now(),
            model: Some("claude-haiku-4-5-20250514".to_string()),
            day_input_tokens: 100000,
            day_output_tokens: 100000,
            day_user_msgs: 0,
            day_prompts: 0,
            day_tool_errors: 0,
            day_tool_successes: 0,
            day_assistant_msgs: 0,
            day_tokens_by_model: std::collections::HashMap::new(),
            day_hourly_activity: std::collections::HashMap::new(),
            day_hourly_work_tokens: std::collections::HashMap::new(),
            day_tool_usage: std::collections::HashMap::new(),
            day_language_usage: std::collections::HashMap::new(),
            day_extension_usage: std::collections::HashMap::new(),
            day_first_timestamp: chrono::Utc::now(),
            day_last_timestamp: chrono::Utc::now(),
            summary: None,
            custom_title: None,
            ai_title: None,
            last_user_message: None,
            first_user_message: None,
            is_subagent: true,
            parent_path: None,
            is_continued: false,
            line_churn: Default::default(),
        };

        // Add subagent session to today's group
        if let Some(group) = state.daily_groups.iter_mut().find(|g| g.date == today) {
            group.sessions.push(subagent_session);
        }
        // The count folds from the groups, as a load folds it.
        state.stats = crate::aggregator::Stats::from_groups(&state.daily_groups);

        let text = render_to_text(&mut state, 120, 35);
        // tokens_per_day should still be 6.00K (subagent excluded from count)
        // total_sessions in draw_insights counts only non-subagent sessions
        assert!(
            text.contains("1 sessions"),
            "subagent sessions should be excluded from session count, got:\n{text}"
        );
    }

    #[test]
    fn test_draw_empty_data_all_panels() {
        let mut state = create_test_state();
        state.daily_groups.clear();
        state.daily_costs.clear();
        state.total_cost = 0.0;
        state.stats = crate::aggregator::Stats::default();

        state.tab = crate::Tab::Insights;
        for panel in crate::InsightsPanel::ALL {
            state.insights_panel = panel;
            render_to_text(&mut state, 120, 35);
        }

        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        for panel in crate::InsightsPanel::ALL {
            state.insights_panel = panel;
            render_to_text(&mut state, 120, 35);
        }
    }

    #[test]
    fn test_insights_detail_popup_calendar_days_consistency() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        state.insights_panel = crate::InsightsPanel::Metrics;

        let text = render_to_text(&mut state, 120, 35);
        // Popup-specific text: "/day   tokens" (with extra spaces) is unique to detail popup
        // Main view uses "6.00K/day tokens" (no extra spaces)
        assert!(
            text.contains("Cache Hit Rate"),
            "the Costs detail popup should be visible"
        );
        assert!(
            text.contains("/day"),
            "detail popup should show /day metric"
        );
        // Verify calendar_days is used: total is "$100.00 / 10d"
        assert!(
            text.contains("10 days"),
            "detail popup should show 10 calendar days"
        );
    }

    #[test]
    fn insights_detail_popup_states_which_divisor_the_per_day_figures_use() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        state.insights_panel = crate::InsightsPanel::Metrics;

        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("divide by all 10 days, not the 2 active ones"),
            "the popup must name the divisor; a bare $/day reads as either average"
        );
    }

    #[test]
    fn metric_per_day_zero_fills_or_skips_days_with_no_activity() {
        use super::insights::{DailyTrendValue, MissingDay, metric_per_day, summarise_series};
        let state = create_test_state();
        let today = chrono::Local::now().date_naive();
        // The fixture is active on `today` and on `today - 9`; the eight days
        // between are absent, so a 10-day window exercises both arms.
        let sample = |g: &crate::aggregator::DailyGroup| DailyTrendValue {
            num: g.sessions.len() as f64,
            den: 1.0,
        };
        let zero = metric_per_day(&state, today, 10, MissingDay::Zero, sample);
        let skip = metric_per_day(&state, today, 10, MissingDay::Skip, sample);
        assert_eq!(zero.iter().filter(|(_, v)| v.is_some()).count(), 10);
        assert_eq!(skip.iter().filter(|(_, v)| v.is_some()).count(), 2);

        // The divisor difference is the whole point: the same samples average
        // over 10 days one way and over 2 the other.
        let (_, zero_baseline) = summarise_series(&zero);
        let (_, skip_baseline) = summarise_series(&skip);
        let sum: f64 = zero.iter().filter_map(|(_, v)| *v).sum();
        assert!((zero_baseline.unwrap() - sum / 10.0).abs() < f64::EPSILON);
        assert!((skip_baseline.unwrap() - sum / 2.0).abs() < f64::EPSILON);
    }

    // Averaging in the time before the first use would sink every baseline.
    #[test]
    fn trends_start_at_the_first_active_day() {
        use super::insights::{DailyTrendValue, MissingDay, metric_per_day};
        let state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let sample = |_: &crate::aggregator::DailyGroup| DailyTrendValue { num: 1.0, den: 1.0 };
        let zero = metric_per_day(&state, today, 30, MissingDay::Zero, sample);
        assert_eq!(zero.len(), 30, "the window keeps its shape");
        assert_eq!(zero.iter().filter(|(_, v)| v.is_some()).count(), 10);
    }

    // A window reaching back past the filter's first day leaves those days
    // out of the series rather than averaging them in as zeros.
    #[test]
    fn metric_per_day_leaves_out_days_the_filter_excludes() {
        use super::insights::{DailyTrendValue, MissingDay, metric_per_day};
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        state.period_filter =
            crate::state::PeriodFilter::Custom(today - chrono::Duration::days(3), None);
        let sample = |_: &crate::aggregator::DailyGroup| DailyTrendValue { num: 1.0, den: 1.0 };
        let zero = metric_per_day(&state, today, 10, MissingDay::Zero, sample);
        assert_eq!(zero.len(), 10, "the window keeps its shape");
        assert_eq!(zero.iter().filter(|(_, v)| v.is_some()).count(), 4);
    }

    /// Churn reaches all three popups it is exposed in. A render assertion
    /// because there is no other user-visible surface: wiring the aggregator
    /// without a panel would leave the number unreachable.
    #[test]
    fn churn_renders_in_session_insights_and_project_popups() {
        let mut state = create_test_state();
        for session in state
            .daily_groups
            .iter_mut()
            .flat_map(|g| g.sessions.iter_mut())
        {
            session.line_churn = crate::domain::LineChurn {
                added: 12,
                removed: 7,
            };
        }
        state.stats.line_churn = crate::domain::LineChurn {
            added: 1200,
            removed: 700,
        };

        state.tab = crate::Tab::Insights;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        state.insights_panel = crate::InsightsPanel::Metrics;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("+1.20K / -700 lines"),
            "insights detail: {text}"
        );

        state.tab = crate::Tab::Daily;
        // The fixture's first group has no sessions; the popup needs one that
        // does or it renders nothing at all.
        state.selected_day = state.daily_groups.len() - 1;
        state.selected_session = 0;
        state.active_popup = crate::ActivePopup::detail(None);
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("+12 / -7 lines"), "session detail: {text}");

        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "test-project".to_string(),
            scroll: 0,
            cursor: 0,
        };
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("lines"), "project detail: {text}");
    }

    /// The Ecosystem panel's compact "Top:" row is built by appending, so
    /// nothing bounds it unless the builder stops at the panel edge — a long
    /// tool name or a six-digit count used to run past the border.
    #[test]
    fn ecosystem_compact_top_row_stays_inside_the_panel() {
        use unicode_width::UnicodeWidthStr;
        let mut state = create_test_state();
        for (name, count) in [
            ("BashOutputStream", 715_000usize),
            ("ReadFileContents", 351_000),
            ("EditManyFilesAtOnce", 240_000),
            ("WriteWholeFile", 190_000),
            ("GrepAcrossRepo", 120_000),
        ] {
            state.stats.tool_usage.insert(name.to_string(), count);
        }
        state.tab = crate::Tab::Dashboard;
        // Narrow enough that the Ecosystem panel takes the compressed form.
        for width in [100u16, 120, 140] {
            let text = render_to_text(&mut state, width, 30);
            for line in text.lines() {
                assert!(
                    UnicodeWidthStr::width(line) <= width as usize,
                    "row overflows at {width}: {line}"
                );
            }
        }
    }

    #[test]
    fn test_insights_popup_on_non_insights_tab() {
        // show_insights_detail is checked outside of tab guard in draw()
        // Verify it doesn't panic on Dashboard or Daily tabs
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        state.insights_panel = crate::InsightsPanel::Metrics;

        state.tab = crate::Tab::Dashboard;
        render_to_text(&mut state, 120, 35);

        state.tab = crate::Tab::Daily;
        render_to_text(&mut state, 120, 35);
    }

    // A priced model whose cost is unknown only through an unrated speed says
    // so, rather than claiming it has no pricing at all.
    #[test]
    fn a_model_unpriced_by_its_speed_names_the_speed_as_the_reason() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        state.models_without_pricing.insert("Sonnet 4".to_string());
        if let Some(t) = state.aggregated_model_tokens.get_mut("Sonnet 4") {
            t.non_standard_speed = true;
        }
        let text = render_to_text(&mut state, 140, 45);
        // The priced part stays a lower bound, as the Costs panel shows it.
        assert!(text.contains("$100*"), "{text}");
        assert!(text.contains("⚠ unrated speed"), "{text}");
        assert!(!text.contains("no pricing"), "{text}");
    }

    #[test]
    fn test_model_efficiency_in_detail_popup() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Dashboard;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_panel = crate::DashPanel::Models;
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("cache hit"),
            "the table compares efficiency:\n{text}"
        );
        assert!(
            text.contains("base $3 / $15"),
            "the cursor row names its rates:\n{text}"
        );
    }

    #[test]
    fn test_monthly_actual_in_insights() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("this mo:"),
            "Insights Monthly panel should label current month, got:\n{text}"
        );
    }

    #[test]
    fn test_monthly_actual_in_insights_detail() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        state.active_popup = crate::ActivePopup::InsightsDetail { scroll: 0 };
        state.insights_panel = crate::InsightsPanel::Monthly;
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("this mo:"),
            "the Monthly detail should label the current month, got:\n{text}"
        );
    }

    #[test]
    fn test_period_filter_label() {
        use crate::PeriodFilter;
        assert_eq!(PeriodFilter::All.label(), "All");
        assert_eq!(PeriodFilter::Today.label(), "Today");
        assert_eq!(PeriodFilter::Last7d.label(), "7d");
        assert_eq!(PeriodFilter::Last30d.label(), "30d");
        assert_eq!(PeriodFilter::ThisMonth.label(), "This Month");
        assert_eq!(PeriodFilter::LastMonth.label(), "Last Month");
        assert_eq!(PeriodFilter::Last90d.label(), "90d");
    }

    #[test]
    fn test_period_filter_date_range() {
        use crate::PeriodFilter;
        use chrono::Datelike;

        let (start, end) = PeriodFilter::All.date_range();
        assert!(start.is_none());
        assert!(end.is_none());

        let (start, end) = PeriodFilter::Today.date_range();
        let today = chrono::Local::now().date_naive();
        assert_eq!(start, Some(today));
        assert!(end.is_none());

        let (start, end) = PeriodFilter::LastMonth.date_range();
        assert!(start.is_some());
        assert!(end.is_some());
        let s = start.unwrap();
        let e = end.unwrap();
        assert_eq!(s.day(), 1);
        assert!(e < today);
        assert_eq!(e.month(), s.month());
    }

    #[test]
    fn test_period_filter_all_variants_count() {
        assert_eq!(crate::PeriodFilter::ALL_VARIANTS.len(), 8);
    }

    #[test]
    fn test_apply_filter_7d_excludes_old_data() {
        let mut state = create_test_state();
        let today = chrono::Local::now().date_naive();
        let old_date = today - chrono::Duration::days(9);

        assert_eq!(state.daily_groups.len(), 2);
        assert!(state.daily_groups.iter().any(|g| g.date == old_date));

        state.period_filter = crate::PeriodFilter::Last7d;
        state.apply_filter();

        assert!(!state.daily_groups.iter().any(|g| g.date == old_date));
        assert!(state.daily_groups.iter().any(|g| g.date == today));
    }

    #[test]
    fn test_apply_filter_all_restores_data() {
        let mut state = create_test_state();
        let original_len = state.daily_groups.len();

        state.period_filter = crate::PeriodFilter::Last7d;
        state.apply_filter();
        assert!(state.daily_groups.len() < original_len);

        state.period_filter = crate::PeriodFilter::All;
        state.apply_filter();
        assert_eq!(state.daily_groups.len(), original_len);
    }

    #[test]
    fn test_filter_header_shows_label() {
        let mut state = create_test_state();
        state.period_filter = crate::PeriodFilter::Last7d;
        state.apply_filter();
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("7d"),
            "Header should show filter label '7d' when filter is active, got:\n{text}"
        );
    }

    #[test]
    fn test_filtered_rendering_no_panic() {
        let mut state = create_test_state();
        for filter in crate::PeriodFilter::ALL_VARIANTS {
            state.period_filter = filter;
            state.apply_filter();
            for tab in [
                crate::Tab::Dashboard,
                crate::Tab::Daily,
                crate::Tab::Insights,
            ] {
                state.tab = tab;
                render_to_text(&mut state, 120, 35);
            }
        }
    }

    #[test]
    fn test_filter_popup_renders() {
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::FilterPopup {
            selected: 2,
            input_mode: false,
            input: crate::TextInput::default(),
            input_error: false,
        };
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("Filter Period"),
            "Filter popup should show title"
        );
        assert!(text.contains("All"), "Filter popup should show All option");
        assert!(
            text.contains("Today"),
            "Filter popup should show Today option"
        );
    }

    #[test]
    fn test_help_popup_shows_filter_keybind() {
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::Help { scroll: 0 };
        let text = render_to_text(&mut state, 120, 40);
        assert!(
            text.contains("period filter"),
            "Help popup should mention period filter, got:\n{text}"
        );
    }

    #[test]
    fn test_project_popup_renders() {
        let mut state = create_test_state();
        state.active_popup = crate::ActivePopup::ProjectPopup {
            selected: 1,
            scroll: 0,
            query: crate::state::TextInput::default(),
        };
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("Filter Project"),
            "Project popup should show title, got:\n{text}"
        );
        assert!(
            text.contains("test-project"),
            "Project popup should show project name, got:\n{text}"
        );
    }

    #[test]
    fn a_narrow_project_picker_drops_activity_before_the_name_squeezes() {
        let wide = ProjectColumns::fit(98);
        assert!(wide.spark && wide.sessions && wide.cost);
        let narrow = ProjectColumns::fit(50);
        assert!(!narrow.spark, "activity goes first");
        assert!(narrow.cost);
        let row = narrow.row(
            " ● name",
            Some("··"),
            3,
            1.5,
            false,
            1200,
            Some("2d ago".into()),
        );
        assert_eq!(unicode_width::UnicodeWidthStr::width(row.as_str()), 50);
        assert!(row.ends_with("2d ago"), "{row}");
    }

    /// Scrolled to its end, the Languages popup's last page is full: one-line
    /// rows are counted as one line, so nothing blank trails the last row.
    #[test]
    fn the_languages_popup_ends_on_its_last_row() {
        let mut state = create_test_state();
        state.stats.language_usage.clear();
        state.stats.extension_usage.clear();
        for i in 0..60usize {
            state
                .stats
                .extension_usage
                .insert(format!("zz{i:02}"), 100 - i);
        }
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Languages;
        state.dashboard_languages_sort = crate::state::RankSort::Tokens;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_scroll[crate::DashPanel::Languages] = usize::MAX;
        let text = render_to_text(&mut state, 140, 45);
        let rows: Vec<&str> = text.lines().collect();
        let bottom = rows
            .iter()
            .rposition(|l| l.contains("└ ←→: panel"))
            .unwrap_or_else(|| panic!("no popup:\n{text}"));
        assert!(rows[bottom - 1].contains(".zz59"), "blank tail:\n{text}");
        assert!(rows[bottom].contains("/60 "), "{}", rows[bottom]);
        assert!(
            rows[bottom].contains("-60/60"),
            "the range runs to the end: {}",
            rows[bottom]
        );
    }

    /// The Projects cursor rests on the last project, which the popup draws;
    /// a page-based clamp would stop it a screen short of the end.
    #[test]
    fn the_projects_cursor_reaches_the_last_project() {
        let mut state = create_test_state();
        for i in 0..30u64 {
            state.stats.project_stats.insert(
                format!("~/proj/p{i:02}"),
                crate::aggregator::ProjectStats {
                    sessions: 1,
                    tokens: 1000 - i,
                    work_tokens: 1000 - i,
                },
            );
        }
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Projects;
        state.dashboard_projects_sort = crate::state::RankSort::Tokens;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        let total = state.stats.project_stats.len();
        state.dashboard_scroll[crate::DashPanel::Projects] = usize::MAX;
        let text = render_to_text(&mut state, 140, 45);
        assert_eq!(
            state.dashboard_scroll[crate::DashPanel::Projects],
            total - 1
        );
        assert!(text.contains("p29"), "last project not drawn:\n{text}");
        assert!(text.contains(&format!("{total}/{total}")), "{text}");
    }

    /// ↓ walks the Tools cursor to the last server and keeps it on screen: the
    /// cursor counts the ratio line and the MCP divider the body draws.
    #[test]
    fn the_tools_cursor_brings_the_last_server_into_view() {
        let mut state = create_test_state();
        state.stats.tool_usage.insert("Read".into(), 500);
        for i in 0..40 {
            state
                .stats
                .tool_usage
                .insert(format!("mcp__server{i:02}__do"), 100 - i);
        }
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 0;
        state.dashboard_ecosystem_sort = crate::state::RankSort::Tokens;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        let mut text = render_to_text(&mut state, 140, 30);
        for _ in 0..60 {
            crate::handlers::keyboard::handle_dashboard_detail_key(
                &mut state,
                crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Down),
            );
            text = render_to_text(&mut state, 140, 30);
        }
        assert!(text.contains("server39"), "last server hidden:\n{text}");
    }

    #[test]
    fn the_ecosystem_popup_scrolls_to_its_last_entry() {
        let mut state = create_test_state();
        for i in 0..80 {
            state
                .stats
                .tool_usage
                .insert(format!("skill:my-skill{i:02}"), 100 - i);
        }
        state.tab = crate::Tab::Dashboard;
        state.dashboard_panel = crate::DashPanel::Ecosystem;
        state.tools_detail_section = 1;
        state.active_popup = crate::ActivePopup::DashboardDetail;
        state.dashboard_scroll[crate::DashPanel::Ecosystem] = usize::MAX;
        let text = render_to_text(&mut state, 140, 45);
        // Fewest calls sorts last; it must be on screen once scrolled to the end.
        assert!(
            text.contains("my-skill79"),
            "last skill unreachable:\n{text}"
        );
    }

    /// A narrow bar sheds tab counts and the filter's dates first, so an
    /// active filter still shows: losing it hides why every number shrank.
    #[test]
    fn an_active_filter_stays_on_a_narrow_tab_bar() {
        let mut state = create_test_state();
        state.period_filter = crate::PeriodFilter::Last7d;
        state.project_filter = Some("~/projects/app-a".to_string());
        for w in [140, 80, 60] {
            let text = render_to_text(&mut state, w, 24);
            let bar = text.lines().nth(1).unwrap_or_default();
            assert!(bar.contains("f:7d"), "width {w}: {bar}");
            assert!(bar.contains("p:app-a"), "width {w}: {bar}");
        }
    }

    #[test]
    fn an_unknown_search_filter_says_which_values_work() {
        let mut state = create_test_state();
        state.search_mode = true;
        state.search_input.set("filter:yesterday".into());
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("⚠ filter:yesterday? try today"), "{text}");
    }

    #[test]
    fn a_past_days_tab_badge_names_its_day() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let day = chrono::NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(); // lint-ok: date-literal
        let mut state = make_test_app_state(vec![make_daily_group(
            day,
            vec![make_session("p", None, None)],
        )]);
        state.loading = false;
        let text = render_to_text(&mut state, 140, 30);
        assert!(text.contains("Daily (01-02 · 1)"), "{text}");
    }

    #[test]
    fn the_search_title_names_the_view_filters_that_narrow_it() {
        let mut state = create_test_state();
        state.period_filter = crate::PeriodFilter::Last7d;
        state.search_mode = true;
        state.search_input.set("anything".into());
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("in f:7d"), "{text}");
    }

    #[test]
    fn a_narrow_bar_names_a_custom_range_by_its_dates() {
        let mut state = create_test_state();
        let d = |m, day| chrono::NaiveDate::from_ymd_opt(2026, m, day).unwrap(); // lint-ok: date-literal
        state.period_filter = crate::PeriodFilter::Custom(d(9, 1), Some(d(9, 30)));
        let text = render_to_text(&mut state, 80, 24);
        let bar = text.lines().nth(1).unwrap_or_default();
        assert!(bar.contains("f:09-01–09-30"), "{bar}");
    }

    #[test]
    fn test_project_filter_header() {
        let mut state = create_test_state();
        state.project_filter = Some("~/projects/app-a".to_string());
        let text = render_to_text(&mut state, 120, 35);
        assert!(
            text.contains("app-a"),
            "Header should show project name when filter is active, got:\n{text}"
        );
    }

    #[test]
    fn test_session_detail_popup_past_day_label_shows_date_not_today() {
        // Multi-day session whose slice is from 2 days ago. Pre-fix the
        // popup always labelled the per-day block "[Today]", which lied on
        // both Daily-tab past-day opens and Live opens whose latest activity
        // wasn't today. The label must instead carry the slice's actual
        // date (with weekday) per the project's full-date format rule.
        use crate::aggregator::{DailyGroup, ModelTokens, SessionInfo};
        let today = chrono::Local::now().date_naive();
        let past_date = today - chrono::Duration::days(2);
        let past_first = past_date.and_hms_opt(10, 0, 0).unwrap().and_utc();
        let past_last = past_first + chrono::Duration::hours(1);
        let yesterday_first = (today - chrono::Duration::days(1))
            .and_hms_opt(10, 0, 0)
            .unwrap()
            .and_utc();
        let yesterday_last = yesterday_first + chrono::Duration::hours(1);
        let mut tokens = std::collections::HashMap::new();
        tokens.insert(
            "claude-sonnet-4-20250514".to_string(),
            ModelTokens {
                input_tokens: 1000,
                output_tokens: 200,
                cache_creation_tokens: 0,
                cache_read_tokens: 0,
                cache_creation_5m_tokens: 0,
                cache_creation_1h_tokens: 0,
                non_standard_speed: false,
            },
        );
        let past_slice = SessionInfo {
            verified_cwd: None,
            file_path: std::path::PathBuf::from("/tmp/past.jsonl"),
            project_name: "x".to_string(),
            git_branch: None,
            session_first_timestamp: past_first,
            model: Some("claude-sonnet-4-20250514".to_string()),
            day_input_tokens: 1000,
            day_output_tokens: 200,
            day_user_msgs: 1,
            day_prompts: 1,
            day_tool_errors: 0,
            day_tool_successes: 0,
            day_assistant_msgs: 1,
            day_tokens_by_model: tokens.clone(),
            day_hourly_activity: Default::default(),
            day_hourly_work_tokens: Default::default(),
            day_tool_usage: Default::default(),
            day_language_usage: Default::default(),
            day_extension_usage: Default::default(),
            day_first_timestamp: past_first,
            day_last_timestamp: past_last,
            summary: None,
            custom_title: None,
            ai_title: None,
            last_user_message: None,
            first_user_message: None,
            is_subagent: false,
            parent_path: None,
            is_continued: false,
            line_churn: Default::default(),
        };
        // Second slice the next day so cumulative.days > 1 → multi_day
        // path triggers the per-day [date] header.
        let later_slice = SessionInfo {
            day_first_timestamp: yesterday_first,
            day_last_timestamp: yesterday_last,
            ..past_slice.clone()
        };
        let groups = vec![
            DailyGroup {
                date: today - chrono::Duration::days(1),
                sessions: vec![later_slice],
            },
            DailyGroup {
                date: past_date,
                sessions: vec![past_slice.clone()],
            },
        ];
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups.clone());
        state.original_daily_groups = groups;
        // Park the cursor on the past-day group and request its detail.
        state.tab = crate::Tab::Daily;
        state.selected_day = 1;
        state.selected_session = 0;
        state.active_popup = crate::ActivePopup::detail(None);

        let text = render_popup_text(&mut state, 140, 40);
        let expected = past_date.format("[%Y-%m-%d (%a)]").to_string();
        assert!(
            text.contains(&expected),
            "past-day popup header must contain {expected:?} — got:\n{text}"
        );
        // The hardcoded "[Today]" header must not leak into a past-day view.
        assert!(
            !text.contains("[Today]"),
            "past-day popup must not label its slice as [Today] — got:\n{text}"
        ); // Two active days, whatever the calendar span between them.
        assert!(text.contains("· 2 active days ·"), "{text}");
    }

    // A mixed-model session (one priced, one unpriced) must mark BOTH the
    // Cost row (lower-bound "*") and the unpriced model's breakdown row
    // ("$?") — an unmarked $0 next to a marked total reads as a free model.
    #[test]
    fn session_detail_marks_unpriced_model_in_cost_and_breakdown() {
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let mut session = make_session_with_tokens("~/proj", 1000, 500, "claude-sonnet-4-6");
        session.day_tokens_by_model.insert(
            "mystery-model-x".to_string(),
            crate::aggregator::TokenStats {
                input_tokens: 200,
                output_tokens: 100,
                ..Default::default()
            },
        );
        let mut state = make_test_app_state(vec![make_daily_group(date, vec![session])]);
        state.tab = crate::Tab::Daily;
        state.selected_day = 0;
        state.selected_session = 0;
        state.active_popup = crate::ActivePopup::detail(None);

        let text = render_popup_text(&mut state, 140, 40);
        assert!(
            text.contains("$?"),
            "unpriced model's breakdown row must show $? — got:\n{text}"
        );
        assert!(
            text.contains('*'),
            "mixed-model Cost row must carry the lower-bound mark — got:\n{text}"
        );
    }

    #[test]
    fn test_session_detail_recent_conversation_renders_and_loading_state() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let date = chrono::Local::now().date_naive();
        let groups = vec![make_daily_group(
            date,
            vec![make_session("~/proj", None, Some("main"))],
        )];
        let mut state = make_test_app_state(groups.clone());
        state.original_daily_groups = groups;
        state.tab = crate::Tab::Daily;
        state.selected_day = 0;
        state.selected_session = 0;
        state.active_popup = crate::ActivePopup::detail(None);

        // Loaded → section renders the messages with role glyphs. Scope to
        // the popup rect so background panels can't satisfy the assertions.
        state.session_detail_recent = Some(vec![
            (
                "user".to_string(),
                "how should the preview look".to_string(),
            ),
            ("assistant".to_string(), "one line per message".to_string()),
        ]);
        let text = render_popup_text(&mut state, 140, 40);
        assert!(
            text.contains("Recent conversation"),
            "section header: {text}"
        );
        assert!(
            text.contains("how should the preview look"),
            "user message text: {text}"
        );
        assert!(
            text.contains('❯') && text.contains('⬡'),
            "user/assistant role glyphs: {text}"
        );
        // Footer exposes both the summary gateway and the direct title write.
        assert!(
            text.contains("s: summary") && text.contains("t: title"),
            "session detail footer must show s: summary and t: title: {text}"
        );

        // Still loading (background task not yet returned) → placeholder.
        state.session_detail_recent = None;
        let text = render_popup_text(&mut state, 140, 40);
        assert!(
            text.contains("Recent conversation") && text.contains("Loading"),
            "loading placeholder: {text}"
        );
    }

    // ── Live tab render tests ───────────────────────────────────────────
    // Live discovery needs real disk state, so tests inject pre-built
    // `LiveSession` records into `live_active` / `live_paused` directly.

    // A Live row that cannot keep its model and cache mark on one line moves
    // its figures to a line of their own; every row alike, and the click
    // math reads the recorded height.
    #[test]
    fn narrow_live_rows_move_their_figures_down_a_line() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let mut session = make_session("~/proj", None, Some("main"));
        session.file_path = std::path::PathBuf::from("/tmp/wrap-row.jsonl");
        session.model = Some("claude-opus-4-6".to_string());
        let mut state = create_test_state();
        state.original_daily_groups = vec![make_daily_group(
            chrono::Local::now().date_naive(),
            vec![session],
        )];
        state.tab = crate::Tab::Live;
        state.live_active = vec![live_session_fixture("wrap-row", "/p", Some("busy"), 5)];

        render_to_text(&mut state, 140, 45);
        assert_eq!(state.layout.live_list_area.map(|a| a.3), Some(3));

        let text = render_to_text(&mut state, 40, 45);
        assert_eq!(state.layout.live_list_area.map(|a| a.3), Some(4), "{text}");
        let lines: Vec<&str> = text.lines().collect();
        let head = lines.iter().position(|l| l.contains(" 1 ▶")).expect("row");
        let figures = lines[head + 1];
        assert!(
            figures.contains('Σ') && figures.contains('$') && figures.contains("[Opus"),
            "{text}"
        );
        // Wherever a row stays on one line, its model is on it.
        for width in 40..=140 {
            let text = render_to_text(&mut state, width, 45);
            if state.layout.live_list_area.map(|a| a.3) == Some(3) {
                assert!(text.contains("[Opus"), "{width}:\n{text}");
            }
        }
    }

    fn proc_sample(pid: u32, name: &str, rss: u64) -> crate::infrastructure::processes::ProcSample {
        crate::infrastructure::processes::ProcSample {
            pid,
            parent: Some(1),
            name: name.to_string(),
            script: None,
            rss_bytes: rss,
            cpu_percent: Some(5.0),
            start_time: 0,
            claude_pid: None,
            session_id: None,
        }
    }

    fn proc_group(
        samples: Vec<crate::infrastructure::processes::ProcSample>,
    ) -> crate::infrastructure::processes::ProcessGroup {
        crate::infrastructure::processes::ProcessGroup { processes: samples }
    }

    // A live row totals its process tree, giving way before the model does;
    // an ended session's leftovers get their own strip, names and pids shown.
    #[test]
    fn live_rows_total_their_processes_and_leftovers_get_a_strip() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_active = vec![live_session_fixture("usage-row", "/p", Some("busy"), 5)];
        state.live_processes.live.insert(
            "usage-row".to_string(),
            proc_group(vec![
                proc_sample(10, "claude", 300_000_000),
                proc_sample(11, "srv", 20_000_000),
            ]),
        );
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("mem 320 MB cpu 10%"), "{text}");
        assert!(!text.contains("Left running"), "{text}");

        state.live_processes.leftovers = vec![(
            "pid 77".to_string(),
            proc_group(vec![proc_sample(88, "devserver", 5_000_000)]),
        )];
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("Left running after exit (1)"), "{text}");
        assert!(
            text.contains("pid 77") && text.contains("devserver 88 mem 5.0 MB cpu 5%"),
            "{text}"
        );

        for width in [40, 60, 120] {
            let text = render_to_text(&mut state, width, 20);
            assert!(!text.contains("320 MB 10%…"), "{width}:\n{text}");
        }
    }

    // Resuming a session a process still holds opens a second copy, so the
    // detail says which it is, and stays silent while no poll vouches for it.
    #[test]
    fn the_session_detail_says_whether_a_process_holds_the_session() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        use std::time::{Duration, Instant};
        let mut session = make_session("~/proj", None, Some("main"));
        session.file_path = std::path::PathBuf::from("/tmp/held-session.jsonl");
        let groups = vec![make_daily_group(
            chrono::Local::now().date_naive(),
            vec![session],
        )];
        let mut state = make_test_app_state(groups.clone());
        state.original_daily_groups = groups;
        state.tab = crate::Tab::Daily;
        state.active_popup = crate::ActivePopup::detail(None);
        let row = |state: &mut AppState| {
            render_popup_text(state, 140, 45)
                .lines()
                .find(|l| l.contains("Process   "))
                .map(str::to_string)
        };

        assert_eq!(row(&mut state), None, "no poll yet");
        state.live_polled_at = Some(Instant::now());
        let idle = row(&mut state).expect("a poll answered");
        assert!(idle.contains("not running"), "{idle}");

        let mut live = live_session_fixture("held-session", "/p", Some("busy"), 5);
        live.pid = 4242;
        state.live_active = vec![live];
        let held = row(&mut state).expect("held");
        assert!(
            held.contains("running") && held.contains("pid 4242"),
            "{held}"
        );
        assert!(!held.contains("not running"), "{held}");
        state.live_processes.live.insert(
            "held-session".to_string(),
            proc_group(vec![
                proc_sample(4242, "claude", 300_000_000),
                proc_sample(4300, "srv", 20_000_000),
            ]),
        );
        let popup = render_popup_text(&mut state, 140, 45);
        assert!(
            popup.contains("pid 4242") && popup.contains("mem 320 MB cpu 10% · 2 processes"),
            "{popup}"
        );
        // The tree trails the popup, so the resume line keeps its place.
        let at = |needle: &str| popup.lines().position(|l| l.contains(needle));
        assert!(at("Resume") < at("Processes  (2)"), "{popup}");
        assert!(
            popup
                .lines()
                .any(|l| l.contains("srv") && l.contains("4300") && l.contains("mem 20 MB cpu 5%")),
            "{popup}"
        );

        state.live_polled_at = Instant::now().checked_sub(Duration::from_secs(120));
        assert_eq!(row(&mut state), None, "a stale poll vouches for nothing");
    }

    #[test]
    fn a_pane_title_marks_a_session_a_process_holds() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let path = std::path::PathBuf::from("/tmp/held-pane.jsonl");
        let mut session = make_session("~/proj", None, Some("main"));
        session.file_path = path.clone();
        let mut state = create_test_state();
        state.original_daily_groups = vec![make_daily_group(
            chrono::Local::now().date_naive(),
            vec![session],
        )];
        state.show_conversation = true;
        state.active_pane_index = Some(0);
        state.panes = vec![crate::ConversationPane {
            file_path: Some(path),
            loading: true,
            ..Default::default()
        }];
        state.live_polled_at = Some(std::time::Instant::now());
        assert!(!render_to_text(&mut state, 140, 45).contains("◉ live"));

        let mut live = live_session_fixture("held-pane", "/p", None, 60);
        live.is_live = true;
        state.live_active = vec![live];
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("◉ live"), "{text}");
    }

    #[test]
    fn a_session_waiting_for_the_user_leads_the_live_tab_and_says_on_what() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        let mut waiting = live_session_fixture("wait-row", "/p/asks", Some("waiting"), 7200);
        waiting.waiting_for = Some("permission prompt".to_string());
        state.live_active = vec![
            live_session_fixture("busy-row", "/p/works", Some("busy"), 5),
            waiting,
        ];
        crate::view_model::live::sort_active_by_recency(&mut state);
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("1 waiting for you"), "{text}");
        let row = text.lines().find(|l| l.contains("permission prompt"));
        assert!(row.is_some_and(|l| l.contains('🟡')), "{text}");
        assert_eq!(state.live_active[0].session_id, "wait-row");
    }

    #[test]
    fn test_live_tab_renders_with_busy_today_older_glyphs() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        // 30s ago = busy. 1h ago = still today (local calendar). 48h ago =
        // definitely older. Avoid 24h offset which races the midnight boundary.
        let mut today_row = live_session_fixture("bbbb-today", "/Users/me/repo-today", None, 3600);
        today_row.is_live = true;
        let mut older_row = live_session_fixture("cccc-older", "/Users/me/repo-older", None, 0);
        older_row.is_live = true;
        older_row.updated_at = Some(chrono::Utc::now() - chrono::Duration::hours(48));
        state.live_active = vec![
            live_session_fixture("aaaa-busy", "/Users/me/repo-busy", Some("busy"), 30),
            today_row,
            older_row,
        ];
        let text = render_to_text(&mut state, 140, 50);
        assert!(text.contains("Active now (3)"), "section header: {text}");
        assert!(text.contains("🟢"), "busy glyph missing: {text}");
        assert!(text.contains("◉"), "today glyph missing: {text}");
        assert!(text.contains("○"), "older glyph missing: {text}");
    }

    #[test]
    fn test_live_tab_fresh_session_no_jsonl_shows_started_range_and_no_activity() {
        // A just-spawned session whose JSONL hasn't been written yet has no
        // SessionInfo in daily_groups. Instead of a bare "—" row, ccsight
        // must render the started-at range (from pid.json) and an explicit
        // "(no activity yet)" label so the row isn't an opaque ghost.
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        let mut fresh = live_session_fixture("fresh-no-jsonl", "/Users/me/work", Some("idle"), 0);
        // No JSONL on disk → no meta. started_at is what pid.json supplies.
        fresh.jsonl_path = Some(std::path::PathBuf::from("/tmp/does-not-exist.jsonl"));
        fresh.jsonl_mtime = None;
        fresh.started_at = Some(chrono::Utc::now() - chrono::Duration::minutes(4));
        fresh.is_live = true;
        state.live_active = vec![fresh];
        let text = render_to_text(&mut state, 140, 50);
        assert!(
            text.contains("(no activity yet)"),
            "fresh session should show '(no activity yet)': {text}"
        );
        // The range column must render rather than being omitted (as it
        // would when both meta and started_at are absent). The `–` en-dash
        // separating start–last is the range's signature — `[` alone also
        // matches unrelated TUI chrome.
        assert!(
            text.contains('–'),
            "started-at range (start–last) should render for a fresh session: {text}"
        );
    }

    #[test]
    fn test_live_tab_renders_snapshot_recovered_paused_with_glyph() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        let mut paused = live_session_fixture("recovered", "/Users/me/r", None, 24 * 3600);
        paused.was_recently_live = true;
        state.live_paused = vec![paused];
        let text = render_to_text(&mut state, 140, 50);
        assert!(
            text.contains("Recently paused (1)"),
            "paused header: {text}"
        );
        assert!(
            text.contains("⟳"),
            "snapshot-recovered glyph missing: {text}"
        );
    }

    // The paused panel's note keeps the margin the Active-now summary has,
    // with or without a restorable count before it.
    #[test]
    fn the_paused_note_keeps_its_margin() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_paused = vec![live_session_fixture("p", "/Users/me/p", None, 3600)];
        let text = render_to_text(&mut state, 140, 50);
        assert!(text.contains("│  last 24h + prior-run snapshot"), "{text}");
    }

    // A long last prompt ends where a long title does, not on the border.
    #[test]
    fn a_live_rows_prompt_line_ends_with_its_title_line() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        let mut s = live_session_fixture("p", "/Users/me/p", None, 3600);
        s.name = Some("t".repeat(300));
        state.live_paused = vec![s];
        state.original_daily_groups = state.daily_groups.clone();
        let sess = state
            .original_daily_groups
            .iter_mut()
            .flat_map(|g| g.sessions.iter_mut())
            .next()
            .expect("a fixture session");
        sess.file_path = std::path::PathBuf::from("/tmp/p.jsonl");
        sess.last_user_message = Some("m".repeat(300));
        let text = render_to_text(&mut state, 140, 50);
        let end = |needle: char| {
            text.lines()
                .find(|l| l.contains(&needle.to_string().repeat(20)))
                .map(|l| l.trim_end_matches(['│', ' ']).chars().count())
        };
        assert_eq!(end('t'), end('m'), "{text}");
    }

    #[test]
    fn the_session_detail_spells_out_the_prompt_cache_state() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Daily;
        state.selected_day = state.daily_groups.len() - 1;
        state.selected_session = 0;
        state.active_popup = crate::ActivePopup::detail(None);
        let path = crate::view_model::session::detail_session(&state)
            .map(|s| s.file_path)
            .unwrap();
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let now = chrono::Utc::now();
        let mut detail = |secs_ago: i64| {
            let tail = crate::session_state::CacheTail {
                at: now - chrono::Duration::seconds(secs_ago),
                tokens: 1_200_000,
                ttl_secs: Some(3600),
                model: Some("claude-opus-5-5".into()),
            };
            state.live_cache.insert(id.clone(), (None, tail));
            render_to_text(&mut state, 140, 45)
        };
        let warm = detail(630);
        assert!(
            warm.contains("Cache     ●50m left · 1.20M cached (1h TTL)"),
            "{warm}"
        );
        let cold = detail(7200);
        assert!(
            cold.contains("↻ expired · resuming rewrites 1.20M ≈ $"),
            "{cold}"
        );
    }

    /// On a tight row the date range gives way before the totals; the totals
    /// carry `Σ`, as they span every day of the session.
    #[test]
    fn a_tight_live_row_drops_its_range_before_its_totals() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        let mut row_a = live_session_fixture("row-a", "/tmp", None, 0);
        row_a.started_at = Some(chrono::Utc::now() - chrono::Duration::days(3));
        state.live_active = vec![row_a];
        let row = |state: &mut crate::AppState, w| {
            render_to_text(state, w, 30)
                .lines()
                .find(|l| l.contains('Σ'))
                .unwrap_or_else(|| panic!("no totals at width {w}"))
                .to_string()
        };
        assert!(
            row(&mut state, 140).contains('–'),
            "a wide row keeps its range"
        );
        let tight = row(&mut state, 48);
        assert!(!tight.contains('–'), "{tight}");
        assert!(tight.contains('$'), "the cost stays: {tight}");
    }

    #[test]
    fn a_live_row_shows_whether_its_prompt_cache_is_still_warm() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_active = vec![live_session_fixture("cached", "/tmp", None, 0)];
        let now = chrono::Utc::now();
        let row = |state: &mut crate::AppState, secs_ago: i64, ttl| {
            state.live_cache.insert(
                "cached".into(),
                (
                    None,
                    crate::session_state::CacheTail {
                        at: now - chrono::Duration::seconds(secs_ago),
                        tokens: 1_000_000,
                        ttl_secs: ttl,
                        model: Some("claude-opus-5-5".into()),
                    },
                ),
            );
            render_to_text(state, 140, 45)
        };
        // 30s spare so the ceil-to-minute stays put while the frame draws.
        assert!(row(&mut state, 630, Some(3600)).contains("●50m"));
        let p = crate::aggregator::CostCalculator::global()
            .get_pricing(Some("claude-opus-5-5"))
            .unwrap();
        let usd = p.cache_write_1h_cost_per_mtok - p.cache_read_cost_per_mtok;
        let cold = row(&mut state, 7200, Some(3600));
        assert!(
            cold.contains(&format!("↻{}", format_cost(usd, 0))),
            "{cold}"
        );
        assert!(row(&mut state, 10, None).contains(" ? "));
    }

    #[test]
    fn test_live_tab_row_has_three_lines_per_session() {
        // metadata + title + ❯ message — even if title/message are "—" the
        // row should still occupy 3 visual lines so auto-scroll math
        // (row idx → body line 1 + idx * 3) stays consistent.
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_active = vec![live_session_fixture("only-row", "/tmp", Some("busy"), 0)];
        let text = render_to_text(&mut state, 140, 50);
        let lines: Vec<&str> = text.lines().collect();
        // "Active now" is the frame title (border row). Body line 0 is the
        // status breakdown, then the 3-line row: rank, title, ❯ message.
        let header_idx = lines
            .iter()
            .position(|l| l.contains("Active now"))
            .expect("Active now header");
        assert!(
            lines[header_idx + 2].contains(" 1 "),
            "rank row: {:?}",
            lines[header_idx + 2]
        );
        assert!(
            lines[header_idx + 4].contains('❯'),
            "third row should contain ❯ marker: {:?}",
            lines[header_idx + 4]
        );
    }

    #[test]
    fn test_live_tab_empty_paused_frame_is_minimal_height() {
        // With no paused sessions the paused frame must shrink to its 1-line
        // placeholder at the very bottom — not reserve the 3/5 cap's worth of
        // empty space — so the active list gets the rest of the tab.
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_active = vec![live_session_fixture("only-row", "/tmp", Some("busy"), 0)];
        state.live_paused = Vec::new();
        let text = render_to_text(&mut state, 140, 50);
        let lines: Vec<&str> = text.lines().collect();
        let paused_row = lines
            .iter()
            .position(|l| l.contains("Recently paused (0)"))
            .expect("paused frame title");
        // Body is 49 rows (1 footer); a minimal 3-row paused frame sits at the
        // bottom, so its title lands within the last few lines.
        assert!(
            paused_row >= lines.len() - 5,
            "empty paused frame must be minimal at the bottom — title at row {paused_row} of {}",
            lines.len()
        );
        assert!(
            text.contains("No paused sessions"),
            "placeholder must still render inside the minimal frame:\n{text}"
        );
    }

    #[test]
    fn test_live_tab_two_frame_scroll_crossing_and_cap() {
        // The headline split feature: with more content than fits, the active
        // frame is capped (paused stays visible) and j/k flows continuously
        // across the boundary while each frame scrolls independently.
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_active = (0..12)
            .map(|i| live_session_fixture(&format!("act{i}"), "/tmp/a", Some("busy"), 0))
            .collect();
        state.live_paused = (0..8)
            .map(|i| live_session_fixture(&format!("pause{i}"), "/tmp/p", None, 3600))
            .collect();

        // Last active row: active content exceeds the cap, so cursor-follow
        // must scroll the active frame.
        state.live_selected = 11;
        let _ = render_to_text(&mut state, 140, 40);
        assert!(
            state.live_scroll > 0,
            "active frame must scroll to reveal the last active row; got {}",
            state.live_scroll
        );

        // Cross into the first paused row: BOTH frames stay on screen (cap
        // works), paused snaps to its top, and the active frame keeps its
        // scroll (independent per-frame viewport).
        state.live_selected = 12;
        let prev_active_scroll = state.live_scroll;
        let text = render_to_text(&mut state, 140, 40);
        assert!(
            text.contains("Active now (12)") && text.contains("Recently paused (8)"),
            "both frames must remain visible under the cap: {text}"
        );
        assert_eq!(
            state.live_paused_scroll, 0,
            "first paused row snaps the paused frame to its top"
        );
        assert_eq!(
            state.live_scroll, prev_active_scroll,
            "active frame keeps its scroll while the cursor is in the paused frame"
        );

        // Last paused row: the paused frame scrolls to reveal it.
        state.live_selected = 19;
        let _ = render_to_text(&mut state, 140, 40);
        assert!(
            state.live_paused_scroll > 0,
            "paused frame must scroll to reveal the last paused row; got {}",
            state.live_paused_scroll
        );
    }

    #[test]
    fn test_live_tab_footer_has_required_keys() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        let text = render_to_text(&mut state, 140, 50);
        for key in [
            "?:help",
            "q:quit",
            "↑↓:session",
            "Enter:info",
            "Space:pin",
            "y:copy-resume",
            "←→:snapshot",
            "m:pins",
        ] {
            assert!(text.contains(key), "Live footer missing {key:?}: {text}");
        }
    }

    #[test]
    fn test_title_edit_popup_renders_prefilled() {
        // ASCII title: TestBackend pads a wide (CJK) glyph with a space in its
        // continuation cell, so an ASCII string round-trips cleanly here; the
        // real terminal renders either correctly.
        let mut state = create_test_state();
        let mut input = crate::TextInput::default();
        input.set("renamed-session-title".to_string());
        state.active_popup = crate::ActivePopup::TitleEdit {
            input,
            path: std::path::PathBuf::from("/tmp/x.jsonl"),
            return_to: crate::TitleEditReturn::Root,
        };
        let text = render_to_text(&mut state, 120, 35);
        assert!(text.contains("Edit session title"), "title bar: {text}");
        assert!(
            text.contains("renamed-session-title"),
            "prefilled text: {text}"
        );
        assert!(
            text.contains("^R") && text.contains("AI"),
            "footer explains ^R → AI: {text}"
        );
    }

    #[test]
    fn test_live_pane_mode_full_screens_active_or_paused() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_active = vec![live_session_fixture("act", "/Users/me/a", Some("busy"), 0)];
        state.live_paused = vec![live_session_fixture("pau", "/Users/me/b", None, 3600)];

        // Split: both frames visible.
        state.live_pane_mode = crate::LivePaneMode::Split;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("Active now") && text.contains("Recently paused"),
            "split shows both frames: {text}"
        );

        // Active-only: paused frame hidden (zero height → no title).
        state.live_pane_mode = crate::LivePaneMode::ActiveOnly;
        state.live_selected = 0;
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("Active now"),
            "active-only keeps active: {text}"
        );
        assert!(
            !text.contains("Recently paused"),
            "active-only hides paused: {text}"
        );

        // Paused-only: active frame hidden; cursor moves into the paused range.
        state.live_pane_mode = crate::LivePaneMode::PausedOnly;
        state.live_selected = state.live_active.len();
        let text = render_to_text(&mut state, 140, 45);
        assert!(
            text.contains("Recently paused"),
            "paused-only keeps paused: {text}"
        );
        assert!(
            !text.contains("Active now"),
            "paused-only hides active: {text}"
        );
    }

    #[test]
    fn test_live_row_cost_and_tokens_are_session_lifetime_total() {
        // A live row's cost/tokens must be the session's full lifetime total
        // summed across every day it appears, not just the most-recent day's
        // slice. Two days for the same file_path: latest = 3.80K work tokens,
        // older = 1.20K → lifetime 5.00K must render (and 3.80K must not).
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        let path = std::path::PathBuf::from("/tmp/multi.jsonl");
        let today = chrono::Local::now().date_naive();
        let older_date = today - chrono::Duration::days(2);

        let mut recent = make_session_with_tokens("~/proj", 3000, 800, "claude-sonnet-4-6");
        recent.file_path = path.clone();
        let mut older = make_session_with_tokens("~/proj", 1000, 200, "claude-sonnet-4-6");
        older.file_path = path.clone();

        let groups = vec![
            make_daily_group(today, vec![recent]),
            make_daily_group(older_date, vec![older]),
        ];
        let mut state = make_test_app_state(groups.clone());
        state.original_daily_groups = groups;
        state.tab = crate::Tab::Live;

        let mut row = live_session_fixture("multi", "/Users/me/repo", Some("busy"), 30);
        row.is_live = true;
        state.live_active = vec![row];

        let text = render_to_text(&mut state, 140, 50);
        // Scope to the live row itself ("just now" age) — the Insights tab
        // label also carries a token figure and must not satisfy these.
        let row_line = text.lines().find(|l| l.contains("just now")).unwrap_or("");
        assert!(
            row_line.contains("5.00K"),
            "Live tokens must be the lifetime total 1.20K+3.80K=5.00K, got:\n{text}"
        );
        assert!(
            !row_line.contains("3.80K"),
            "Live must not show only the latest day's tokens (3.80K), got:\n{text}"
        );
    }

    #[test]
    fn test_live_tab_past_view_renders_snapshot_header_and_today_hint() {
        // Park the view on the most-recent past snapshot (offset = 1)
        // with synthetic meta so the header carries a captured_at clock
        // and the (offset/total) position indicator. Verifies the new
        // multi-snapshot semantics — header MUST include the wall-clock
        // (HH:MM) time and the position fraction.
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_view_snapshot_offset = 1;
        state.live_past_snapshot_total = 1;
        let captured_at = chrono::Utc::now() - chrono::Duration::hours(2);
        let snap_date = captured_at.with_timezone(&chrono::Local).date_naive();
        state.live_past_snapshot_meta = Some((captured_at, snap_date));
        state.live_past_sessions = vec![live_session_fixture(
            "frozen-1",
            "/Users/me/work/project",
            None,
            3600,
        )];
        let text = render_to_text(&mut state, 140, 50);
        // Header includes "Alive at YYYY-MM-DD (Xxx) HH:MM (1/1) (1)".
        let snap_local = captured_at.with_timezone(&chrono::Local);
        let expected_header_prefix = format!("Alive at {}", snap_local.format("%Y-%m-%d (%a)"));
        assert!(
            text.contains(&expected_header_prefix),
            "past header missing {expected_header_prefix:?}: {text}"
        );
        assert!(
            text.contains("(1/1)"),
            "past header should show (offset/total): {text}"
        );
        assert!(text.contains("T:now"), "past footer missing T:now: {text}");
        assert!(
            text.contains("t:title"),
            "past footer missing t:title: {text}"
        );
        assert!(
            text.contains("←→:snapshot"),
            "past footer missing ←→:snapshot: {text}"
        );
        // Title bar advertises the time-travel directions so `←/→` is
        // discoverable rather than hidden in the footer.
        assert!(
            text.contains("newer") && text.contains("T now"),
            "past title should hint `→ newer · T now`: {text}"
        );
        // Today-only "Recently paused" section must NOT appear in past view.
        assert!(
            !text.contains("Recently paused"),
            "past view must not render Recently paused: {text}"
        );
    }

    #[test]
    fn test_live_past_view_shows_diff_vs_current_active() {
        // Past snapshot froze two sessions; the current alive set keeps one
        // ("still"), drops the other ("gone"), and adds one ("fresh"). The past
        // view must summarize 1 live / 1 ended / 1 new and mark still-live rows.
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_view_snapshot_offset = 1;
        state.live_past_snapshot_total = 1;
        let captured_at = chrono::Utc::now() - chrono::Duration::hours(2);
        let snap_date = captured_at.with_timezone(&chrono::Local).date_naive();
        state.live_past_snapshot_meta = Some((captured_at, snap_date));
        state.live_past_sessions = vec![
            live_session_fixture("still", "/Users/me/a", None, 3600),
            live_session_fixture("gone", "/Users/me/b", None, 3600),
        ];
        state.live_active = vec![
            live_session_fixture("still", "/Users/me/a", Some("busy"), 0),
            live_session_fixture("fresh", "/Users/me/c", Some("busy"), 0),
        ];
        let text = render_to_text(&mut state, 140, 50);
        assert!(text.contains("vs now:"), "missing diff summary: {text}");
        // Each count carries its row glyph, so the header doubles as the legend.
        assert!(text.contains("● 1 live"), "expected 1 still-live: {text}");
        assert!(text.contains("· 1 ended"), "expected 1 ended: {text}");
        assert!(text.contains("1 new"), "expected 1 new-since: {text}");
        // Still-live rows carry the `●` diff glyph (unambiguous — the ended `·`
        // collides with the continued-session marker, so assert on `●`).
        assert!(text.contains("●"), "still-live glyph ● missing: {text}");
    }

    #[test]
    fn past_view_row_ages_count_back_from_the_snapshot() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        state.live_view_snapshot_offset = 1;
        state.live_past_snapshot_total = 1;
        let captured_at = chrono::Utc::now() - chrono::Duration::hours(2);
        let snap_date = captured_at.with_timezone(&chrono::Local).date_naive();
        state.live_past_snapshot_meta = Some((captured_at, snap_date));
        state.live_past_sessions = vec![
            live_session_fixture("idle", "/Users/me/a", None, 3 * 3600 + 120),
            live_session_fixture("kept-going", "/Users/me/b", None, 1800),
        ];
        let text = render_to_text(&mut state, 140, 50);
        assert!(
            text.contains("1h ago"),
            "idle row counts from the snapshot: {text}"
        );
        assert!(!text.contains("3h ago"), "wall-clock age leaked: {text}");
        assert!(text.contains("continued"), "post-snapshot activity: {text}");
    }

    #[test]
    fn the_daily_session_header_names_the_row_glyphs_it_counts() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Daily;
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("· new: "), "{text}");
        assert!(text.contains("» continued: "), "{text}");
    }

    #[test]
    fn a_session_row_and_its_detail_carry_the_subagents_it_launched() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let mut parent = make_session_with_tokens("proj", 1_000_000, 0, "claude-opus-4-6");
        parent.file_path = std::path::PathBuf::from("/p/slug/pid.jsonl");
        let mut sub = make_session_with_tokens("proj", 1_000_000, 0, "claude-opus-4-6");
        sub.file_path = std::path::PathBuf::from("/p/slug/pid/subagents/agent-a.jsonl");
        sub.is_subagent = true;
        sub.parent_path = Some(parent.file_path.clone());
        let calculator = crate::aggregator::CostCalculator::global();
        let own = parent.cost(calculator);
        let groups = vec![make_daily_group(
            chrono::Local::now().date_naive(),
            vec![parent, sub],
        )];
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups.clone());
        state.original_daily_groups = groups;
        state.tab = crate::Tab::Daily;
        let row = render_to_text(&mut state, 140, 45);
        let total = format_cost(2.0 * own, 0);
        assert!(
            row.contains(&format!(" proj  2.00M {total} ")),
            "row sums the subagent's tokens and cost: {row}"
        );

        state.active_popup = crate::ActivePopup::ProjectDetail {
            path: "proj".to_string(),
            scroll: 0,
            cursor: 0,
        };
        let project = render_popup_text(&mut state, 140, 45);
        assert!(
            project.contains(&format!(
                "Cost  {}   Tokens 2.00M",
                format_cost(2.0 * own, 2)
            )),
            "project total carries the subagent: {project}"
        );

        state.active_popup = crate::ActivePopup::detail(None);
        let popup = render_popup_text(&mut state, 140, 45);
        let split = format!(
            "(session {} + subagents {})",
            format_cost(own, 2),
            format_cost(own, 2)
        );
        assert!(popup.contains(&split), "{split}: {popup}");
        // The Tokens headline is the row's figure; the split mirrors Cost's.
        assert!(
            popup.contains("work:2.00M (session 1.00M + subagents 1.00M)"),
            "{popup}"
        );
        assert!(popup.contains("session in:"), "{popup}");
        assert!(popup.contains(&format_cost(2.0 * own, 2)), "{popup}");
    }

    #[test]
    fn test_live_tab_empty_state_renders_cleanly() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Live;
        // No live_active, no live_paused — should render the "No active"
        // and "No paused" placeholders rather than panic / blank.
        let text = render_to_text(&mut state, 140, 50);
        assert!(
            text.contains("Active now (0)"),
            "empty active header: {text}"
        );
        assert!(
            text.contains("No active sessions"),
            "empty placeholder: {text}"
        );
        assert!(
            text.contains("Recently paused (0)"),
            "empty paused header: {text}"
        );
    }

    #[test]
    fn test_search_popup_is_content_forward() {
        let mut state = create_test_state();
        // daily_groups = [past (empty), today (1 session)]; index the today one.
        let day = state.daily_groups.len() - 1;
        {
            let s = &mut state.daily_groups[day].sessions[0];
            s.summary = Some("scheduler lock rework".to_string());
            s.git_branch = Some("feature/smp-scheduler".to_string());
            s.first_user_message = Some("opening line about the run queue".to_string());
        }
        // Rebuild the title cache so `resolved_title` sees the new summary.
        state.session_titles = crate::aggregator::meta_by_path(&state.daily_groups)
            .into_iter()
            .filter_map(|(p, m)| m.display_title().map(|t| (p.to_path_buf(), t.to_string())))
            .collect();
        state.search_mode = true;
        state.search_input.set("scheduler".to_string());
        state.search_results = vec![crate::search::SearchResult {
            day_idx: day,
            session_idx: 0,
            snippet: Some("…run-queue locks in scheduler order but the…".to_string()),
            match_type: crate::search::SearchMatchType::Content,
            session_path: Some("/tmp/test.jsonl".to_string()),
            message_date: None,
        }];

        let text = render_to_text(&mut state, 140, 45);
        let row = text
            .lines()
            .find(|l| l.contains("scheduler lock rework"))
            .expect("title should lead a result row");
        let title_col = row.find("scheduler lock rework").unwrap();
        let meta_col = row
            .find("test-project#smp-scheduler")
            .expect("meta on line 1");
        // Content-forward: title left of the right-aligned project#branch meta.
        assert!(title_col < meta_col, "title must lead the metadata: {row}");
        let date = state.daily_groups[day]
            .date
            .format("· %Y-%m-%d")
            .to_string();
        assert!(row.contains(&date), "date present in meta: {row}");
        // Line 2 carries the matched snippet, and the query term inside it
        // renders BOLD (the visual cue for WHY the row matched).
        assert!(
            text.contains("run-queue locks in scheduler order"),
            "snippet on line 2: {text}"
        );
        let buffer = render_buffer(&mut state, 140, 45);
        let mut bold_hit = false;
        for y in 0..45u16 {
            for x in 0..131u16 {
                let run: String = (x..(x + 9).min(139))
                    .map(|xx| buffer[(xx, y)].symbol())
                    .collect();
                if run == "scheduler"
                    && buffer[(x, y)].style().add_modifier.contains(Modifier::BOLD)
                {
                    bold_hit = true;
                }
            }
        }
        assert!(bold_hit, "query term must render bold somewhere");

        // A narrow screen gives the meta its own row, so the title stays whole.
        let text = render_to_text(&mut state, 40, 60);
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.contains("scheduler lock rework"))
            .unwrap_or_else(|| panic!("whole title: {text}"));
        assert!(lines[at + 1].contains("test-project#smp-sch"), "{text}");
        assert!(lines[at + 2].contains("run-queue"), "{text}");
    }

    // The search box hangs from the top of the body, so a warning banner or
    // a two-row tab bar above pushes it down instead of being covered.
    #[test]
    fn the_search_box_starts_below_the_banner_and_tabs() {
        let mut state = create_test_state();
        state.search_mode = true;
        state.retention_warning = Some(crate::infrastructure::RetentionWarning {
            days: 30,
            is_default: true,
        });
        let text = render_to_text(&mut state, 140, 45);
        let body = state.layout.popup_body;
        let (results, _, _) = state.layout.search_results_area.expect("drawn");
        assert!(body.y > 3, "the banner takes rows above the body");
        assert_eq!(
            results.y,
            body.y + 1 + 3,
            "a row down, input box, then results\n{text}"
        );
    }

    // A click picks the result drawn under it, scrolled or not, at any width:
    // the draw records where the rows went and the click reads that back.
    #[test]
    fn a_search_click_selects_the_result_drawn_under_it() {
        for width in [40u16, 140] {
            let mut state = create_test_state();
            let day = state.daily_groups.len() - 1;
            state.search_mode = true;
            state.search_results = (0..12)
                .map(|_| crate::search::SearchResult {
                    day_idx: day,
                    session_idx: 0,
                    snippet: None,
                    match_type: crate::search::SearchMatchType::GitBranch,
                    session_path: Some("/tmp/test.jsonl".to_string()),
                    message_date: None,
                })
                .collect();
            state.search_selected = 11;
            render_buffer(&mut state, width, 30);
            let (area, start, rows) = state.layout.search_results_area.expect("drawn");
            assert!(start > 0, "{width}: scrolled to the last result");
            let y = area.y + u16::try_from(rows).unwrap();
            crate::handlers::mouse::handle_mouse_click(&mut state, area.x + 2, y);
            assert_eq!(state.search_selected, start + 1, "{width}");
            let buffer = render_buffer(&mut state, width, 30);
            assert_eq!(
                buffer[(area.x + 2, y)].style().bg,
                Some(theme::SELECTED_BG),
                "{width}"
            );
        }
    }

    #[test]
    fn test_search_quick_path_rows_bold_title_and_preview() {
        // Branch/summary matches carry no snippet; the query must still
        // render bold in the title and the opening-message preview.
        let mut state = create_test_state();
        let day = state.daily_groups.len() - 1;
        {
            let s = &mut state.daily_groups[day].sessions[0];
            s.summary = Some("scheduler lock rework".to_string());
            s.first_user_message = Some("the scheduler wakeup path races".to_string());
        }
        state.session_titles = crate::aggregator::meta_by_path(&state.daily_groups)
            .into_iter()
            .filter_map(|(p, m)| m.display_title().map(|t| (p.to_path_buf(), t.to_string())))
            .collect();
        state.search_mode = true;
        state.search_input.set("scheduler".to_string());
        state.search_results = vec![crate::search::SearchResult {
            day_idx: day,
            session_idx: 0,
            snippet: None,
            match_type: crate::search::SearchMatchType::GitBranch,
            session_path: Some("/tmp/test.jsonl".to_string()),
            message_date: None,
        }];

        let buffer = render_buffer(&mut state, 140, 45);
        let mut bold_rows: Vec<u16> = Vec::new();
        for y in 0..45u16 {
            for x in 0..131u16 {
                let run: String = (x..(x + 9).min(139))
                    .map(|xx| buffer[(xx, y)].symbol())
                    .collect();
                if run == "scheduler"
                    && buffer[(x, y)].style().add_modifier.contains(Modifier::BOLD)
                {
                    bold_rows.push(y);
                }
            }
        }
        assert!(
            bold_rows.len() >= 2,
            "bold in both title and preview rows, got rows {bold_rows:?}"
        );
    }

    // Back-to-back matches both light up, and no span is empty: an empty
    // span is a wasted cell at best and a stray style at worst.
    #[test]
    fn adjacent_matches_both_highlight_with_no_empty_spans() {
        let base = Style::default();
        let hit = Style::default().add_modifier(Modifier::BOLD);
        let spans = highlight_terms("abab", "ab", base, hit);
        let parts: Vec<(&str, bool)> = spans
            .iter()
            .map(|s| (s.content.as_ref(), s.style == hit))
            .collect();
        assert_eq!(parts, [("ab", true), ("ab", true)]);
        let spans = highlight_terms("xx ab yy", "ab", base, hit);
        assert!(spans.iter().all(|s| !s.content.is_empty()), "{spans:?}");
        assert_eq!(spans.len(), 3);
    }

    // The last key's action ends the bar: no trailing space after it.
    #[test]
    fn a_help_bar_ends_on_its_last_action() {
        let text: String = help_bar(&[("a", "one"), ("b", "two")])
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(text, " a:one b:two");
    }

    #[test]
    fn highlight_terms_survives_non_ascii_text() {
        let base = Style::default();
        let hit = Style::default().add_modifier(Modifier::BOLD);
        // Em dash before the match — lowercase byte offsets differ from
        // original offsets, so the map-back must stay on char boundaries.
        let spans = highlight_terms("locks — the Scheduler path", "scheduler", base, hit);
        let bolded: Vec<&str> = spans
            .iter()
            .filter(|s| s.style.add_modifier.contains(Modifier::BOLD))
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(
            bolded,
            vec!["Scheduler"],
            "case-insensitive match survives —"
        );

        // CJK text around an ASCII term.
        let spans = highlight_terms("スケジューラの scheduler を直す", "scheduler", base, hit);
        let joined: String = spans.iter().map(|s| s.content.as_ref()).collect::<String>();
        assert_eq!(
            joined, "スケジューラの scheduler を直す",
            "text survives intact"
        );
        assert!(
            spans
                .iter()
                .any(|s| s.content == "scheduler" && s.style.add_modifier.contains(Modifier::BOLD)),
            "term bolded amid CJK"
        );

        // Multiple terms, multiple occurrences.
        let spans = highlight_terms("dma race in the dma engine", "dma race", base, hit);
        let bold_count = spans
            .iter()
            .filter(|s| s.style.add_modifier.contains(Modifier::BOLD))
            .count();
        assert_eq!(bold_count, 3, "both dma hits and the race hit");
    }

    // ── Property tests: rendering ──────────────────────────────────────────────
    // Nested module to keep proptest's prelude out of the main test namespace.
    mod render_prop {
        use super::render_to_text;
        use crate::test_helpers::helpers::{
            make_daily_group, make_session_with_tokens, make_test_app_state,
        };
        use proptest::prelude::*;

        fn arb_groups() -> impl Strategy<Value = Vec<crate::aggregator::DailyGroup>> {
            proptest::collection::vec(
                (
                    0i64..40,
                    proptest::collection::vec((0u64..200_000, 0u64..200_000), 0..4),
                ),
                0..5,
            )
            .prop_map(|days| {
                let base = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
                days.into_iter()
                    .enumerate()
                    .map(|(i, (off, sessions))| {
                        let date = base + chrono::Duration::days(off + i as i64);
                        let sess = sessions
                            .into_iter()
                            .map(|(inp, out)| {
                                make_session_with_tokens("~/proj", inp, out, "claude-sonnet-4-6")
                            })
                            .collect();
                        make_daily_group(date, sess)
                    })
                    .collect()
            })
        }

        /// Every overlay, so the property reaches popup inner-width math —
        /// where this codebase's width panics and truncation bugs live. Index
        /// rather than a `prop_oneof!` of values: the variants carry input
        /// buffers and paths that add nothing to the layout arithmetic.
        fn popup_at(i: usize) -> crate::ActivePopup {
            use crate::ActivePopup as P;
            match i {
                1 => P::Help { scroll: 0 },
                2 => P::ProjectDetail {
                    path: "~/proj".to_string(),
                    scroll: 0,
                    cursor: 0,
                },
                3 => P::Summary { scroll: 0 },
                4 => P::detail(None),
                5 => P::DashboardDetail,
                6 => P::InsightsDetail { scroll: 0 },
                7 => P::FilterPopup {
                    selected: 0,
                    input_mode: false,
                    input: crate::TextInput::default(),
                    input_error: false,
                },
                8 => P::ProjectPopup {
                    selected: 0,
                    scroll: 0,
                    query: crate::state::TextInput::default(),
                },
                9 => P::TitleEdit {
                    input: crate::TextInput::default(),
                    path: std::path::PathBuf::from("~/proj/s.jsonl"),
                    return_to: crate::TitleEditReturn::default(),
                },
                _ => P::None,
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(128))]

            // Rendering any tab or overlay over arbitrary data at any terminal
            // size must not panic — exercises the saturating_sub layout math.
            #[test]
            fn render_never_panics(
                groups in arb_groups(),
                tab_i in 0usize..crate::Tab::ALL.len(),
                popup_i in 0usize..10,
                conv in any::<bool>(),
                pane_count in 0usize..=crate::state::MAX_PANES,
                msgs_per_pane in 0usize..3,
                // Half the samples land in the cramped range. Uniform 1..200
                // spends most cases on widths no layout guard reacts to, so a
                // popup's inner-width math is barely sampled at gate case counts.
                w in prop_oneof![1u16..24, 24u16..200],
                h in prop_oneof![1u16..16, 16u16..80],
            ) {
                let mut state = make_test_app_state(groups);
                state.tab = crate::Tab::ALL[tab_i];
                state.active_popup = popup_at(popup_i);
                // The conversation view has layout arithmetic the tab views
                // never reach (session-list width, per-pane splitting), gated
                // on a non-empty pane list. Vary the flag and the pane count
                // independently: deriving one from the other skips either the
                // tab views or the empty-pane guard.
                state.show_conversation = conv;
                state.panes = (0..pane_count)
                    .map(|_| {
                        let mut pane = crate::ConversationPane::default();
                        // An empty pane short-circuits before the per-message
                        // wrap / scroll arithmetic, so seed a few messages.
                        pane.messages = std::sync::Arc::new(
                            (0..msgs_per_pane).map(make_message).collect(),
                        );
                        pane
                    })
                    .collect();
                state.active_pane_index = (pane_count > 0).then_some(0);
                let _ = render_to_text(&mut state, w, h);
            }
        }

        /// Keys with no effect outside the process. AI summaries, clipboard,
        /// pins, title writes and the search index sit behind keys left out.
        fn arb_key() -> impl Strategy<Value = crossterm::event::KeyEvent> {
            use crossterm::event::{KeyCode as K, KeyEvent, KeyModifiers};
            proptest::sample::select(vec![
                K::Char('j'),
                K::Char('k'),
                K::Char('h'),
                K::Char('l'),
                K::Char('g'),
                K::Char('G'),
                K::Char('1'),
                K::Char('2'),
                K::Char('3'),
                K::Char('4'),
                K::Char('?'),
                K::Char('f'),
                K::Char('p'),
                K::Char('i'),
                K::Char('x'),
                K::Char('q'),
                K::Tab,
                K::BackTab,
                K::Up,
                K::Down,
                K::Left,
                K::Right,
                K::PageUp,
                K::PageDown,
                K::Home,
                K::End,
                K::Enter,
                K::Esc,
            ])
            .prop_map(|code| KeyEvent::new(code, KeyModifiers::NONE))
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(64))]

            // A single key is tested where it is handled; a sequence reaches
            // states no fixture sets up. After every key the screen draws at
            // both sizes and the cursor names a row that exists, and Esc
            // always finds a way back out of every overlay.
            #[test]
            fn any_key_sequence_keeps_the_view_drawable_and_escapable(
                groups in arb_groups(),
                keys in proptest::collection::vec(arb_key(), 0..40),
            ) {
                let mut state = make_test_app_state(groups);
                for key in keys {
                    if crate::handlers::dispatch::dispatch_key(&mut state, key) {
                        return Ok(());
                    }
                    let _ = render_to_text(&mut state, 140, 45);
                    let _ = render_to_text(&mut state, 60, 20);
                    let days = state.daily_groups.len();
                    prop_assert!(days == 0 || state.selected_day < days, "day {} of {}", state.selected_day, days);
                    // The conversation view's Pinned / All / Live lists index
                    // their own rows; only the Day list shares the Daily rows.
                    let day_rows = !state.show_conversation
                        || state.conv_list_mode == crate::state::ConvListMode::Day;
                    if let Some(group) = state.daily_groups.get(state.selected_day).filter(|_| day_rows) {
                        let rows = group.user_sessions().count();
                        prop_assert!(rows == 0 || state.selected_session < rows, "row {} of {}", state.selected_session, rows);
                    }
                }
                let esc = crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Esc,
                    crossterm::event::KeyModifiers::NONE,
                );
                for _ in 0..10 {
                    if !crate::has_blocking_popup(&state) {
                        break;
                    }
                    prop_assert!(!crate::handlers::dispatch::dispatch_key(&mut state, esc));
                }
                prop_assert!(!crate::has_blocking_popup(&state), "{:?}", state.active_popup);
            }
        }

        fn make_message(i: usize) -> crate::ConversationMessage {
            crate::ConversationMessage {
                role: if i.is_multiple_of(2) {
                    "user"
                } else {
                    "assistant"
                }
                .to_string(),
                blocks: vec![crate::ConversationBlock::Text(format!(
                    "message {i} with enough words to wrap at a narrow width"
                ))],
                timestamp: None,
                timestamp_utc: None,
                model: None,
                tokens: None,
                billed: Vec::new(),
            }
        }
    }

    // The banner names its dismiss key; a mouse user must reach it as well.
    #[test]
    fn the_retention_banner_dismiss_hint_is_clickable() {
        let mut state = create_test_state();
        state.retention_warning = Some(crate::infrastructure::RetentionWarning {
            days: 30,
            is_default: true,
        });
        state.retention_warning_dismissed = false;
        let text = render_to_text(&mut state, 140, 45);
        let (row, line) = text
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains("x to dismiss"))
            .expect("banner drawn");
        let col = line[..line.find("x to dismiss").unwrap()].chars().count() as u16;
        let key = hint_at(&state.layout, col, row as u16);
        assert_eq!(
            key.map(|k| k.code),
            Some(crossterm::event::KeyCode::Char('x'))
        );
    }

    // A border title past its block is cut by the renderer with no mark;
    // fitted, it ends in `…` and keeps every span's style up to the cut.
    #[test]
    fn a_title_too_long_for_its_block_ends_in_an_ellipsis() {
        let line = Line::from(vec![
            Span::styled(" Models 1/18", Style::default().fg(theme::PRIMARY)),
            Span::raw(" · recent "),
        ]);
        let fitted = fit_title(line.clone(), 16);
        let text: String = fitted.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, " Models 1/18 …");
        assert_eq!(fitted.spans[0].style, Style::default().fg(theme::PRIMARY));
        assert_eq!(
            fit_title(line.clone(), 40),
            line,
            "a title that fits is left alone"
        );
        assert_eq!(spans_width(&fit_title(line, 5).spans), 3);
    }

    // The trend divides each day by that day's sessions, the headline by
    // distinct sessions: the trend's name says which, so the two read apart.
    #[test]
    fn the_per_session_trend_names_its_session_days() {
        let mut state = create_test_state();
        state.tab = crate::Tab::Insights;
        let text = render_to_text(&mut state, 140, 45);
        assert!(text.contains("Tokens per session-day"), "{text}");
    }
}
