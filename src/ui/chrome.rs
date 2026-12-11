//! The frame around every tab: header, retention banner and tab bar.

use super::{record_hint_areas, spans_width, theme};
use crate::{AppState, Tab};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

pub(super) fn draw_header(frame: &mut Frame, area: Rect, state: &AppState) {
    let soft = theme::WARM;
    let dim = theme::LABEL;

    let mut spans = vec![
        Span::styled("  ◈  ", Style::default().fg(theme::PRIMARY)),
        Span::styled(
            "C C S I G H T",
            Style::default().fg(soft).add_modifier(Modifier::BOLD),
        ),
    ];
    // Each segment with the rank it keeps its place by: a narrow header drops
    // the highest rank first. The truncation warning goes last, since it says
    // the figures on screen are understated.
    let mut segments: Vec<(Span, u8)> = Vec::new();

    // Suppress during the initial load — `0 sessions` next to the splash
    // reads as "no data / load failed". Once loaded, always render it
    // (including 0): a real `0` means the active filter matched nothing,
    // which users mistook for a load failure when the span was hidden. The
    // cache / index spans below stay visible while loading.
    if !state.loading {
        let session_count = state.stats.total_sessions_count;
        segments.push((
            Span::styled(
                format!("  ·  {}", crate::text::count_noun(session_count, "session")),
                Style::default().fg(dim),
            ),
            2,
        ));
    }

    if let Some(ref cache) = state.cache_stats
        && cache.cached_files > 0
    {
        // `files`, not `sessions`: one JSONL can span multiple days,
        // so the file count is smaller than the session-day count.
        segments.push((
            Span::styled(
                format!(
                    "  ·  cache {}/{} files",
                    cache.cached_files,
                    cache.cached_files + cache.parsed_files
                ),
                Style::default().fg(theme::META),
            ),
            4,
        ));
    }

    if state.index_build_task.is_some() {
        segments.push((
            Span::styled(
                "  ·  building search index...",
                Style::default().fg(theme::PLACEHOLDER),
            ),
            3,
        ));
    }

    // Sits beside the cache count because both answer "is what I'm looking at
    // complete". A truncated parse drops the newest entries, so the totals and
    // the last-activity times on screen are understated.
    let truncated = crate::parser::truncated_file_count();
    if truncated > 0 {
        segments.push((
            Span::styled(
                format!(
                    "  ·  ⚠ {truncated} file{} truncated (entry cap)",
                    if truncated == 1 { "" } else { "s" }
                ),
                Style::default().fg(theme::WARNING),
            ),
            1,
        ));
    }

    let room = usize::from(area.width).saturating_sub(spans_width(&spans));
    while segments.iter().map(|(sp, _)| sp.width()).sum::<usize>() > room
        && let Some(drop) = segments
            .iter()
            .enumerate()
            .max_by_key(|(i, (_, rank))| (*rank, *i))
            .map(|(i, _)| i)
    {
        segments.remove(drop);
    }
    spans.extend(segments.into_iter().map(|(sp, _)| sp));
    let title = Paragraph::new(Line::from(spans));
    frame.render_widget(title, area);
}

pub(super) fn draw_retention_warning(frame: &mut Frame, area: Rect, state: &mut AppState) {
    if let Some(ref warning) = state.retention_warning {
        let line1 = if warning.is_default {
            "⚠ Log retention period is not set (default: 30 days). Setting a longer period is recommended for ccsight.".to_string()
        } else {
            format!(
                "⚠ Log retention period is set to {} days. A longer period is recommended for ccsight.",
                warning.days
            )
        };
        let line2 = if warning.is_default {
            "  → Add { \"cleanupPeriodDays\": 36500 } to ~/.claude/settings.json"
        } else {
            "  → Increase cleanupPeriodDays in ~/.claude/settings.json (e.g., 36500)"
        };

        let docs = vec![
            Span::styled("  Docs: ", Style::default().fg(theme::LABEL)),
            Span::styled(
                "https://code.claude.com/docs/en/settings",
                Style::default().fg(theme::LINK),
            ),
            Span::styled("  |  ", Style::default().fg(theme::LABEL)),
        ];
        let dismiss = Line::from(vec![
            Span::styled("x", Style::default().fg(theme::LABEL)),
            Span::styled(" to dismiss", Style::default().fg(theme::LABEL)),
        ]);
        let docs_width = docs.iter().map(Span::width).sum::<usize>() as u16;
        let hint_x = area.x.saturating_add(docs_width);
        let hint_row = Rect::new(hint_x, area.y + 2, area.width.saturating_sub(docs_width), 1);
        record_hint_areas(&mut state.layout, hint_row, &dismiss);
        let mut third = docs;
        third.extend(dismiss.spans);
        let content = vec![
            Line::from(Span::styled(line1, Style::default().fg(theme::WARNING))),
            Line::from(Span::styled(line2, Style::default().fg(theme::LABEL))),
            Line::from(third),
        ];

        let banner = Paragraph::new(content).block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(theme::SEPARATOR)),
        );
        frame.render_widget(banner, area);
    }
}

/// What the tab bar shows at a width: the tab labels in the form that fits,
/// and the filter / project / pin chips, beside the tabs or on a row below.
pub(super) struct TabBarPlan {
    tabs: Vec<(Tab, &'static str, String)>,
    filter: Option<String>,
    project: Option<String>,
    pin: Option<String>,
    filtered: bool,
    /// The chips take a second row: they did not fit beside the tabs, and
    /// one of them is on.
    chip_row: bool,
}

pub(super) fn tab_bar_plan(state: &AppState, avail: u16) -> TabBarPlan {
    // Tab label count = latest day in the current view (= today, or the
    // latest day inside an active date filter). Counted the way the Daily
    // tab's own `Sessions (n/N)` header counts, so the two agree on the same
    // glass; a subagent-inclusive badge read as a different day's figure.
    let latest_group = state.daily_groups.iter().max_by_key(|g| g.date);
    let today_sessions = latest_group.map_or(0, |g| g.user_sessions().count());
    let today_tokens: u64 = latest_group.map_or(0, |g| {
        g.sessions
            .iter()
            .flat_map(|s| s.day_tokens_by_model.values())
            .map(crate::tokens::TokenStats::work_tokens)
            .sum()
    });

    // No count until the first live poll lands — a hardcoded "(0)" that
    // flips to the real number a moment later reads as a glitch.
    let live_label = if state.live_last_update.is_some() {
        format!("Live ({})", state.live_active.len())
    } else {
        "Live".to_string()
    };
    // Order: Dashboard (landing / overview) → Live (current activity) →
    // Daily (today drill-down) → Insights (deep analysis).
    // A past period's latest day is not today: the badge says which day.
    let day = latest_group
        .map(|g| g.date)
        .filter(|d| *d != chrono::Local::now().date_naive())
        .map_or_else(String::new, |d| format!("{} · ", d.format("%m-%d")));
    let full_tabs = [
        (Tab::Dashboard, "1", "Dashboard".to_string()),
        (Tab::Live, "2", live_label),
        (Tab::Daily, "3", format!("Daily ({day}{today_sessions})")),
        (
            Tab::Insights,
            "4",
            format!("Insights ({day}{})", crate::format_number(today_tokens)),
        ),
    ];
    let compact_tabs = [
        (Tab::Dashboard, "1", "Dashboard".to_string()),
        (Tab::Live, "2", "Live".to_string()),
        (Tab::Daily, "3", "Daily".to_string()),
        (Tab::Insights, "4", "Insights".to_string()),
    ];
    // The narrowest bar abbreviates the tabs it is not on; the current one
    // keeps its name.
    let tiny_tabs = compact_tabs.clone().map(|(tab, key, label)| {
        let short = match tab {
            _ if tab == state.tab => label,
            Tab::Dashboard => "Dash".to_string(),
            Tab::Daily => "Day".to_string(),
            Tab::Insights => "Ins".to_string(),
            Tab::Live => label,
        };
        (tab, key, short)
    });
    let width = |s: &str| unicode_width::UnicodeWidthStr::width(s);
    let tabs_width = |tabs: &[(Tab, &str, String)]| -> usize {
        1 + tabs
            .iter()
            .map(|(tab, key, label)| {
                if state.tab == *tab {
                    width(label) + 2
                } else {
                    key.len() + width(label) + 2
                }
            })
            .sum::<usize>()
            + 2 * tabs.len().saturating_sub(1)
    };

    // The chip keeps the `f:` / `p:` prefix while a filter is on: it replaces
    // the hint in the same slot, and losing the key exactly when the user
    // wants to change or clear the filter is the worst moment for it.
    let filtered = state.period_filter != crate::PeriodFilter::All;
    // A custom range has no name worth its slot: its short form is its dates.
    let filter_short = match state.period_filter {
        crate::PeriodFilter::Custom(start, Some(end)) if start == end => {
            format!(" f:{} ", start.format("%m-%d"))
        }
        crate::PeriodFilter::Custom(start, end) => format!(
            " f:{}–{} ",
            start.format("%m-%d"),
            end.map_or_else(|| "now".to_string(), |e| e.format("%m-%d").to_string())
        ),
        _ if filtered => format!(" f:{} ", state.period_filter.label()),
        _ => " f:Filter ".to_string(),
    };
    let range = state.period_filter.date_range_label();
    let filter_full = if filtered && !range.is_empty() {
        format!(" f:{} {range} ", state.period_filter.label())
    } else {
        filter_short.clone()
    };
    let project_name = state
        .project_filter
        .as_ref()
        .map(|p| state.project_label(p));
    let project_full = project_name
        .as_ref()
        .map_or_else(|| " p:Project ".to_string(), |n| format!(" p:{n} "));
    let project_short = project_name.as_ref().map_or_else(
        || project_full.clone(),
        |n| format!(" p:{} ", crate::text::truncate_with_ellipsis(n, 12)),
    );
    // A pin whose transcript is gone opens nothing; it is not counted.
    let pin_count = state
        .pins
        .entries()
        .iter()
        .filter(|e| e.path.exists())
        .count();
    let pin_full = if pin_count > 0 {
        format!(" *{pin_count} ")
    } else {
        String::new()
    };
    // A narrow bar sheds in this order, so an active filter always shows:
    // tab counts, the filter's dates, the pin count, the project's tail.
    let fits = |tabs: &[(Tab, &str, String)], chips: &[&str]| {
        tabs_width(tabs) + chips.iter().map(|c| width(c)).sum::<usize>() + 2 <= usize::from(avail)
    };
    let (tabs_data, filter_label, project_label, pin_label) = [
        (&full_tabs, &filter_full, &project_full, &pin_full),
        (&compact_tabs, &filter_full, &project_full, &pin_full),
        (&compact_tabs, &filter_short, &project_full, &pin_full),
        (&compact_tabs, &filter_short, &project_full, &String::new()),
        (&compact_tabs, &filter_short, &project_short, &String::new()),
        (&tiny_tabs, &filter_short, &project_short, &String::new()),
    ]
    .into_iter()
    .find(|(tabs, f, p, pin)| fits(&tabs[..], &[f.as_str(), p.as_str(), pin.as_str()]))
    .map_or((&tiny_tabs, None, None, None), |(tabs, f, p, pin)| {
        (tabs, Some(f.clone()), Some(p.clone()), Some(pin.clone()))
    });
    // Too narrow for the chips beside the tabs, a filter, project or pin
    // that is on gets a row of its own rather than vanishing: the view is
    // narrowed, and nothing else on screen would say so.
    let on = filtered || state.project_filter.is_some() || pin_count > 0;
    let chip_row = filter_label.is_none() && on;
    let (filter_label, project_label, pin_label) = if chip_row {
        let chips = [
            (&filter_full, &project_full, &pin_full),
            (&filter_short, &project_full, &pin_full),
            (&filter_short, &project_short, &pin_full),
        ]
        .into_iter()
        .find(|(f, p, pin)| fits(&[], &[f.as_str(), p.as_str(), pin.as_str()]))
        .unwrap_or((&filter_short, &project_short, &pin_full));
        (
            Some(chips.0.clone()),
            Some(chips.1.clone()),
            Some(chips.2.clone()),
        )
    } else {
        (filter_label, project_label, pin_label)
    };
    TabBarPlan {
        tabs: tabs_data.to_vec(),
        filter: filter_label,
        project: project_label,
        pin: pin_label,
        filtered,
        chip_row,
    }
}

/// Rows the tab bar takes at `width`.
pub(crate) fn tab_bar_height(state: &AppState, width: u16) -> u16 {
    if tab_bar_plan(state, width).chip_row {
        2
    } else {
        1
    }
}

pub(super) fn draw_tabs(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let dim = theme::LABEL;
    let plan = tab_bar_plan(state, area.width);

    // Clear and rebuild tab areas
    state.layout.tab_areas.clear();
    let mut current_x = area.x + 1; // Start after initial space

    let mut all_spans = vec![Span::styled(" ", Style::default())];
    for (i, (tab, key, label)) in plan.tabs.iter().enumerate() {
        let is_selected = state.tab == *tab;
        let tab_width = if is_selected {
            unicode_width::UnicodeWidthStr::width(label.as_str()) + 2 // " label "
        } else {
            key.len() + 1 + unicode_width::UnicodeWidthStr::width(label.as_str()) + 1 // "N:label "
        };

        // Store clickable area for this tab
        state
            .layout
            .tab_areas
            .push((*tab, Rect::new(current_x, area.y, tab_width as u16, 1)));

        if is_selected {
            all_spans.push(Span::styled(
                format!(" {label} "),
                Style::default()
                    .fg(theme::TEXT_DARK)
                    .bg(theme::PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            all_spans.push(Span::styled(
                format!("{key}:"),
                Style::default().fg(theme::FAINT),
            ));
            all_spans.push(Span::styled(format!("{label} "), Style::default().fg(dim)));
        }

        current_x += tab_width as u16;

        // Inter-tab gap: 2 spaces after every tab except the last so all
        // adjacent tabs share the same rhythm.
        if i + 1 < plan.tabs.len() {
            all_spans.push(Span::styled("  ", Style::default()));
            current_x += 2;
        }
    }

    let width = |s: &str| unicode_width::UnicodeWidthStr::width(s);
    let filtered = plan.filtered;
    // The chips' own row starts at the left edge; beside the tabs they
    // follow the last tab.
    let (chip_y, chip_from) = if plan.chip_row {
        (area.y + 1, area.x)
    } else {
        (area.y, current_x)
    };
    let mut chip_spans = Vec::new();
    if let (Some(filter_label), Some(project_label), Some(pin_label)) =
        (plan.filter, plan.project, plan.pin)
    {
        let filter_width = width(&filter_label) as u16;
        let project_width = width(&project_label) as u16;
        let pin_width = width(&pin_label) as u16;
        let right_x = (area.x + area.width)
            .saturating_sub(filter_width + project_width + pin_width + 1)
            .max(chip_from);
        let gap = right_x.saturating_sub(chip_from) as usize;
        let area = Rect { y: chip_y, ..area };
        let all_spans = &mut chip_spans;
        state.layout.filter_popup_area_trigger = Some(Rect::new(right_x, area.y, filter_width, 1));
        let active = Style::default()
            .fg(theme::TEXT_DARK)
            .bg(theme::PRIMARY)
            .add_modifier(Modifier::BOLD);
        let idle = Style::default().fg(theme::LABEL);
        all_spans.push(Span::raw(" ".repeat(gap)));
        all_spans.push(Span::styled(
            filter_label,
            if filtered { active } else { idle },
        ));
        state.layout.project_popup_area_trigger =
            Some(Rect::new(right_x + filter_width, area.y, project_width, 1));
        all_spans.push(Span::styled(
            project_label,
            if state.project_filter.is_some() {
                active
            } else {
                idle
            },
        ));
        if pin_width > 0 {
            state.layout.pin_view_trigger = Some(Rect::new(
                right_x + filter_width + project_width,
                area.y,
                pin_width,
                1,
            ));
            all_spans.push(Span::styled(pin_label, Style::default().fg(theme::WARNING)));
        } else {
            state.layout.pin_view_trigger = None;
        }
    } else {
        state.layout.filter_popup_area_trigger = None;
        state.layout.project_popup_area_trigger = None;
        state.layout.pin_view_trigger = None;
    }

    let lines = if plan.chip_row {
        vec![Line::from(all_spans), Line::from(chip_spans)]
    } else {
        all_spans.extend(chip_spans);
        vec![Line::from(all_spans)]
    };
    frame.render_widget(Paragraph::new(lines), area);
}
