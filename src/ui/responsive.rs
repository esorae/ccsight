//! Narrow-terminal layout. A row of panels sits side by side only while every
//! panel keeps the width its content needs; otherwise the tab stacks the
//! panels and scrolls whole panels, so the focused one is always on screen.
//! ratatui cannot draw a widget from its middle, so scrolling is per panel.

use std::rc::Rc;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::theme;

/// Rows below this leave a panel nothing but its frame.
const MIN_PANEL_H: u16 = 3;

/// `area` split by `constraints`, or `None` when a part would fall below its
/// entry in `min_widths`.
pub(super) fn side_by_side(
    area: Rect,
    constraints: &[Constraint],
    min_widths: &[u16],
) -> Option<Rc<[Rect]>> {
    let parts = Layout::horizontal(constraints.to_vec()).split(area);
    parts
        .iter()
        .zip(min_widths)
        .all(|(part, min)| part.width >= *min)
        .then_some(parts)
}

/// Panels stacked down `area` from panel `start`, and that start, moved only
/// as far as it must: up to a focused panel above it, down until the focused
/// one ends on screen, back up while rows go unused. Panels off screen are
/// `None`; the last one shown shrinks to the rows left, and `grow` takes the
/// spare rows when every panel from the start fits.
pub(super) fn stack(
    area: Rect,
    heights: &[u16],
    focus: usize,
    grow: usize,
    start: usize,
) -> (Vec<Option<Rect>>, usize) {
    let focus = focus.min(heights.len().saturating_sub(1));
    let rows = |from: usize, to: usize| heights[from..to].iter().sum::<u16>();
    let mut start = start.min(focus);
    while start < focus && rows(start, focus + 1) > area.height {
        start += 1;
    }
    while start > 0 && rows(start - 1, heights.len()) <= area.height {
        start -= 1;
    }
    let spare = area.height.saturating_sub(rows(start, heights.len()));

    let mut out = vec![None; heights.len()];
    let mut y = area.y;
    let bottom = area.y + area.height;
    for (i, &h) in heights.iter().enumerate().skip(start) {
        let h = if i == grow { h + spare } else { h };
        let h = h.min(bottom - y);
        if h < MIN_PANEL_H.min(area.height) || h == 0 {
            break;
        }
        out[i] = Some(Rect::new(area.x, y, area.width, h));
        y += h;
    }
    (out, start)
}

/// A panel as the strip names it.
pub(super) struct Named<T> {
    pub full: &'static str,
    pub short: &'static str,
    pub target: T,
}

/// One stacked part: its rows and the panels it holds. A part holding no
/// panel is a header the strip leaves unnamed.
pub(super) struct Part<T> {
    pub height: u16,
    pub panels: Vec<Named<T>>,
}

/// Stacks `parts` so the one holding `focused` shows, and draws the strip
/// naming every panel while a part is off screen. Returns each part's area
/// and the strip's click targets (empty without a strip).
pub(super) fn stack_panels<T: Copy + PartialEq>(
    frame: &mut Frame,
    area: Rect,
    parts: &[Part<T>],
    focused: T,
    grow: usize,
    start: &mut usize,
) -> (Vec<Option<Rect>>, Vec<(T, Rect)>) {
    let heights: Vec<u16> = parts.iter().map(|p| p.height).collect();
    let focus = parts
        .iter()
        .position(|p| p.panels.iter().any(|n| n.target == focused))
        .unwrap_or(0);
    let (rects, strip) = stack_with_strip(area, &heights, focus, grow, start);
    let Some(strip) = strip else {
        return (rects, Vec::new());
    };
    let items: Vec<_> = parts
        .iter()
        .zip(&rects)
        .flat_map(|(part, rect)| {
            part.panels.iter().map(move |n| StripItem {
                full: n.full,
                short: n.short,
                target: n.target,
                focused: n.target == focused,
                shown: rect.is_some(),
            })
        })
        .collect();
    let lead_hidden = parts.first().is_some_and(|p| p.panels.is_empty()) && rects[0].is_none();
    let hits = draw_strip(frame, strip, &items, lead_hidden);
    (rects, hits)
}

/// `stack`, keeping the bottom row for a panel strip when a panel is left off
/// screen; the strip is `None` while every panel shows. `start` is read and
/// updated in place.
fn stack_with_strip(
    area: Rect,
    heights: &[u16],
    focus: usize,
    grow: usize,
    start: &mut usize,
) -> (Vec<Option<Rect>>, Option<Rect>) {
    let (all, from) = stack(area, heights, focus, grow, *start);
    if all.iter().all(Option::is_some) {
        *start = from;
        return (all, None);
    }
    let body = Rect {
        height: area.height.saturating_sub(1),
        ..area
    };
    let strip = Rect::new(area.x, area.y + body.height, area.width, 1);
    let (rects, from) = stack(body, heights, focus, grow, *start);
    *start = from;
    (rects, Some(strip))
}

/// One panel named on the strip.
struct StripItem<T> {
    full: &'static str,
    short: &'static str,
    target: T,
    focused: bool,
    shown: bool,
}

/// Draws the strip: the panels top to bottom, the focused one bright and
/// those off screen faint, with `▲` / `▼` where panels hide above / below.
/// `lead_hidden` marks an unnamed part (a header) scrolled off above. Returns
/// each clickable cell run with the panel it focuses; `▲` / `▼` step one
/// panel past the shown ones, which scrolls the hidden ones in.
fn draw_strip<T: Copy>(
    frame: &mut Frame,
    area: Rect,
    items: &[StripItem<T>],
    lead_hidden: bool,
) -> Vec<(T, Rect)> {
    let first = items.iter().position(|i| i.shown).unwrap_or(0);
    let last = items.iter().rposition(|i| i.shown).unwrap_or(0);
    let up = (lead_hidden || first > 0).then(|| items[first.saturating_sub(1)].target);
    let down = items.get(last + 1).map(|i| i.target);

    let names_w = |short: bool| -> usize {
        items
            .iter()
            .map(|i| if short { i.short } else { i.full }.len() + 1)
            .sum::<usize>()
            + 4
    };
    let short = names_w(false) > usize::from(area.width);

    let mut spans = Vec::new();
    let mut hits = Vec::new();
    let mut x = area.x;
    let mut push = |text: String, style: Style, target: Option<T>| {
        let w = u16::try_from(text.chars().count()).unwrap_or(u16::MAX);
        if let Some(t) = target {
            hits.push((
                t,
                Rect::new(x, area.y, w.min(area.right().saturating_sub(x)), 1),
            ));
        }
        x = x.saturating_add(w);
        spans.push(Span::styled(text, style));
    };
    let arrow = Style::default().fg(theme::META);
    push(
        if up.is_some() { "▲ " } else { "  " }.to_string(),
        arrow,
        up,
    );
    for item in items {
        let style = if item.focused {
            Style::default()
                .fg(theme::PRIMARY)
                .add_modifier(Modifier::BOLD)
        } else if item.shown {
            Style::default().fg(theme::LABEL)
        } else {
            Style::default().fg(theme::FAINT)
        };
        let name = if short { item.short } else { item.full };
        push(name.to_string(), style, Some(item.target));
        push(" ".to_string(), Style::default(), None);
    }
    if down.is_some() {
        push("▼".to_string(), arrow, down);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_splits_only_while_every_part_keeps_its_width() {
        let constraints = [Constraint::Percentage(50), Constraint::Percentage(50)];
        let wide = Rect::new(0, 0, 80, 10);
        let parts = side_by_side(wide, &constraints, &[36, 30]).expect("fits");
        assert_eq!((parts[0].width, parts[1].width), (40, 40));
        assert!(side_by_side(Rect::new(0, 0, 70, 10), &constraints, &[36, 30]).is_none());
    }

    #[test]
    fn the_stack_moves_only_as_far_as_the_focused_panel_needs() {
        let area = Rect::new(0, 2, 40, 20);
        let heights = [6, 10, 10, 10];
        let (top, start) = stack(area, &heights, 0, 0, 0);
        assert_eq!(start, 0);
        assert_eq!(top[0], Some(Rect::new(0, 2, 40, 6)));
        assert_eq!(top[1], Some(Rect::new(0, 8, 40, 10)));
        assert_eq!(
            top[2],
            Some(Rect::new(0, 18, 40, 4)),
            "shrinks to the rows left"
        );
        assert_eq!(top[3], None);

        let (bottom, start) = stack(area, &heights, 3, 0, 0);
        assert_eq!(start, 2, "down just far enough");
        assert_eq!(bottom[..2], [None, None]);
        assert_eq!(bottom[2], Some(Rect::new(0, 2, 40, 10)));
        assert_eq!(bottom[3], Some(Rect::new(0, 12, 40, 10)));

        // Focus back onto a panel already on screen: nothing scrolls.
        assert_eq!(stack(area, &heights, 2, 0, 2).1, 2);
        // Focus above the start: up to it.
        assert_eq!(stack(area, &heights, 1, 0, 2).1, 1);
    }

    #[test]
    fn a_taller_screen_pulls_the_start_back_up() {
        let heights = [6, 10, 10, 10];
        let (_, start) = stack(Rect::new(0, 0, 40, 36), &heights, 3, 0, 2);
        assert_eq!(start, 0, "every panel fits, so none hides above");
    }

    #[test]
    fn spare_rows_go_to_the_growing_panel_and_slivers_are_dropped() {
        let area = Rect::new(0, 0, 40, 30);
        let (fits, _) = stack(area, &[6, 10], 1, 1, 0);
        assert_eq!(fits[1], Some(Rect::new(0, 6, 40, 24)));

        let (sliver, _) = stack(Rect::new(0, 0, 40, 18), &[6, 10, 10], 0, 0, 0);
        assert_eq!(sliver[2], None, "two rows would be a bare frame");
    }

    #[test]
    fn a_panel_taller_than_the_screen_takes_the_whole_screen() {
        let area = Rect::new(0, 0, 40, 8);
        let (out, _) = stack(area, &[6, 20], 1, 0, 0);
        assert_eq!(out, vec![None, Some(Rect::new(0, 0, 40, 8))]);
    }

    #[test]
    fn the_strip_names_the_panels_and_marks_a_header_hidden_above() {
        use ratatui::{Terminal, backend::TestBackend};
        let named = |name: &'static str| Named {
            full: name,
            short: name,
            target: name,
        };
        let parts = [
            Part {
                height: 3,
                panels: Vec::new(),
            },
            Part {
                height: 10,
                panels: vec![named("Alpha")],
            },
            Part {
                height: 10,
                panels: vec![named("Beta")],
            },
        ];
        let mut terminal = Terminal::new(TestBackend::new(30, 12)).expect("backend");
        let mut start = 0;
        let mut out = None;
        terminal
            .draw(|f| out = Some(stack_panels(f, f.area(), &parts, "Alpha", 2, &mut start)))
            .expect("draw");
        let (rects, hits) = out.expect("drawn");
        assert_eq!(rects[..2], [None, Some(Rect::new(0, 0, 30, 10))]);
        let buf = terminal.backend().buffer();
        let strip: String = (0..30).map(|x| buf[(x, 11)].symbol()).collect();
        assert!(strip.starts_with("▲ Alpha Beta ▼"), "{strip}");
        assert_eq!(hits[0].0, "Alpha", "▲ scrolls the header back in");
        assert!(buf[(2, 11)].modifier.contains(Modifier::BOLD), "focused");
        assert!(!buf[(8, 11)].modifier.contains(Modifier::BOLD));
    }
}
