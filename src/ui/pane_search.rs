//! In-pane search as drawn: locating and painting the matches on rendered lines.

use super::*;
use crate::conversation::is_tool_only_message;

pub(super) fn first_match_from_day(
    messages: &[crate::conversation::ConversationMessage],
    matches: &[(usize, usize)],
    day: chrono::NaiveDate,
) -> Option<usize> {
    matches.iter().position(|&(m, _)| {
        messages[m]
            .timestamp_utc
            .is_some_and(|t| t.with_timezone(&chrono::Local).date_naive() >= day)
    })
}

/// The `expanded`-set key that opens the compact row holding message `m`:
/// consecutive tool-only messages fold into one row keyed by the run's
/// FIRST message, so peeking any member must insert the run head.
pub(super) fn compact_expand_key(messages: &[crate::ConversationMessage], m: usize) -> usize {
    if messages.get(m).is_none_or(|msg| !is_tool_only_message(msg)) {
        return m;
    }
    let mut start = m;
    while start > 0 && is_tool_only_message(&messages[start - 1]) {
        start -= 1;
    }
    start
}

/// Rendered position of message `m`'s `k`-th query occurrence:
/// `(line_idx, Some(occ_within_line))`, or `(first_line_of_m, None)` when
/// the occurrence isn't in the rendered text (collapsed summary /
/// renderer truncation) so the jump still lands on the message.
pub(super) fn resolve_match_line(
    lines: &[ratatui::text::Line<'_>],
    message_lines: &[(usize, usize)],
    total_lines: usize,
    m: usize,
    k: usize,
    query_lower: &str,
) -> Option<(usize, Option<usize>)> {
    // Rows fold tool runs, so the row holding `m` is the last row whose
    // msg_idx <= m; its line span ends where the next row starts.
    let row = message_lines.iter().rposition(|&(_, idx)| idx <= m)?;
    let start = message_lines[row].0;
    let end = message_lines
        .get(row + 1)
        .map_or(total_lines, |&(line, _)| line);
    let mut seen = 0usize;
    let mut last_hit: Option<(usize, usize)> = None;
    for (li, line) in lines.iter().enumerate().take(end).skip(start) {
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        let n = crate::text::query_char_ranges(&text, query_lower).len();
        if n > 0 {
            last_hit = Some((li, n - 1));
        }
        if seen + n > k {
            return Some((li, Some(k - seen)));
        }
        seen += n;
    }
    // Occurrence `k` isn't in the rendered text (truncated preview or a
    // wrap-split hit): clamp the current-match highlight to the message's
    // last rendered occurrence so navigation never goes visually dark.
    if last_hit.is_some() {
        return last_hit.map(|(li, occ)| (li, Some(occ)));
    }
    Some((start, None))
}

/// Split styled spans at the char positions in `ranges` and paint match
/// backgrounds: every range dim, the `strong`-th range as the current
/// match. Splitting preserves each span's own fg styling.
pub(super) fn apply_bg_ranges(
    spans: &[Span<'_>],
    ranges: &[(usize, usize)],
    strong: Option<usize>,
) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    for span in spans {
        let chars: Vec<char> = span.content.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            let abs = pos + i;
            match ranges.iter().position(|&(s, e)| abs >= s && abs < e) {
                Some(ri) => {
                    let (_, e) = ranges[ri];
                    let take = (e - abs).min(chars.len() - i);
                    let seg: String = chars[i..i + take].iter().collect();
                    let bg = if strong == Some(ri) {
                        theme::SEARCH_CURRENT
                    } else {
                        theme::SEARCH_MATCH
                    };
                    out.push(Span::styled(seg, span.style.bg(bg)));
                    i += take;
                }
                None => {
                    let next = ranges
                        .iter()
                        .filter(|&&(s, _)| s > abs)
                        .map(|&(s, _)| s)
                        .min()
                        .unwrap_or(usize::MAX);
                    let take = next.saturating_sub(abs).min(chars.len() - i);
                    let seg: String = chars[i..i + take].iter().collect();
                    out.push(Span::styled(seg, span.style));
                    i += take;
                }
            }
        }
        pos += chars.len();
    }
    out
}
