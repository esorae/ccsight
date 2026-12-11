//! Syntax and markup highlighting for message text and tool output.

use super::*;

pub(super) fn get_cat_n_pattern() -> &'static regex::Regex {
    static PATTERN: OnceLock<regex::Regex> = OnceLock::new();
    PATTERN.get_or_init(|| regex::Regex::new(r"^\s*\d+[→\t]").unwrap())
}

pub(super) fn get_syntax_set() -> &'static SyntaxSet {
    static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

pub(super) fn get_theme_set() -> &'static ThemeSet {
    static THEME_SET: OnceLock<ThemeSet> = OnceLock::new();
    THEME_SET.get_or_init(ThemeSet::load_defaults)
}

pub fn warmup_syntax_highlighting() {
    let _ = get_syntax_set();
    let _ = get_theme_set();
}

pub(super) fn syntect_to_ratatui_color(color: syntect::highlighting::Color) -> Color {
    Color::Rgb(color.r, color.g, color.b) // lint-ok: raw-rgb — syntect conversion
}

pub(super) fn highlight_xml_tags(line: &str) -> Line<'static> {
    if !line.contains('<') {
        return Line::from(line.to_string());
    }
    let mut spans = Vec::new();
    let mut last = 0;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(end) = line[i..].find('>')
        {
            let tag = &line[i..i + end + 1];
            if tag.len() >= 3
                && (tag.as_bytes()[1].is_ascii_alphabetic() || tag.as_bytes()[1] == b'/')
            {
                if last < i {
                    spans.push(Span::raw(line[last..i].to_string()));
                }
                spans.push(Span::styled(
                    tag.to_string(),
                    Style::default().fg(theme::LABEL),
                ));
                last = i + end + 1;
                i = last;
                continue;
            }
        }
        i += 1;
    }
    if last < line.len() {
        spans.push(Span::raw(line[last..].to_string()));
    }
    if spans.is_empty() {
        Line::from(line.to_string())
    } else {
        Line::from(spans)
    }
}

pub(super) fn highlight_code_line(
    line: &str,
    highlighter: &mut HighlightLines,
    syntax_set: &SyntaxSet,
) -> Vec<Span<'static>> {
    let cat_n_pattern = get_cat_n_pattern();

    let (prefix, code_part) = if let Some(mat) = cat_n_pattern.find(line) {
        let prefix = &line[..mat.end()];
        let code = &line[mat.end()..];
        (
            Some(Span::styled(
                prefix.to_string(),
                Style::default().fg(theme::LABEL),
            )),
            code,
        )
    } else {
        (None, line)
    };

    let mut spans = Vec::new();
    if let Some(p) = prefix {
        spans.push(p);
    }

    if let Ok(highlighted) = highlighter.highlight_line(code_part, syntax_set) {
        for (style, text) in highlighted {
            spans.push(Span::styled(
                text.to_string(),
                Style::default().fg(syntect_to_ratatui_color(style.foreground)),
            ));
        }
    } else {
        spans.push(Span::raw(code_part.to_string()));
    }

    spans
}

pub fn render_tool_result_with_highlighting(
    content: &str,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<bool>) {
    use crate::text::wrap_text_with_continuation;

    let syntax_set = get_syntax_set();
    let theme_set = get_theme_set();
    let theme = &theme_set.themes["base16-ocean.dark"];

    let mut lines = Vec::new();
    let mut wrap_flags = Vec::new();
    let cat_n_pattern = get_cat_n_pattern();

    let has_line_numbers = content.lines().take(3).any(|l| cat_n_pattern.is_match(l));

    if has_line_numbers {
        let extension = content
            .lines()
            .find_map(|l| {
                if let Some(mat) = cat_n_pattern.find(l) {
                    let after = &l[mat.end()..];
                    if after.contains("fn ") || after.contains("let ") || after.contains("impl ") {
                        return Some("rs");
                    }
                    if after.contains("function") || after.contains("const ") {
                        return Some("js");
                    }
                    if after.contains("def ") || after.contains("import ") {
                        return Some("py");
                    }
                }
                None
            })
            .unwrap_or("txt");

        let syntax = syntax_set
            .find_syntax_by_extension(extension)
            .unwrap_or_else(|| syntax_set.find_syntax_plain_text());
        let mut highlighter = HighlightLines::new(syntax, theme);

        for line in content.lines().take(50) {
            let spans = highlight_code_line(line, &mut highlighter, syntax_set);
            lines.push(Line::from(spans));
            wrap_flags.push(false);
        }
        if content.lines().count() > 50 {
            lines.push(Line::from(Span::styled(
                format!("... ({} more lines)", content.lines().count() - 50),
                Style::default().fg(theme::PLACEHOLDER),
            )));
            wrap_flags.push(false);
        }
    } else {
        // Only the first rows show; wrapping the rest of a long result is waste.
        let head = content.lines().take(30).collect::<Vec<_>>().join("\n");
        let (wrapped, flags) = wrap_text_with_continuation(&head, max_width);
        for line in wrapped.into_iter().take(30) {
            lines.push(Line::from(Span::styled(
                line,
                Style::default().fg(theme::VALUE),
            )));
        }
        wrap_flags.extend(flags.into_iter().take(30));
    }

    (lines, wrap_flags)
}

/// Renders at most `max_lines` lines: callers show only a message's head, and
/// highlighting the tail of a long text is most of the cost.
pub fn render_text_with_highlighting(
    text: &str,
    max_width: usize,
    max_lines: usize,
) -> (Vec<Line<'static>>, Vec<bool>) {
    use crate::text::wrap_text_with_continuation;

    let syntax_set = get_syntax_set();
    let theme_set = get_theme_set();
    let theme = &theme_set.themes["base16-ocean.dark"];

    let segments = parse_text_with_code_blocks(text);
    let mut lines = Vec::new();
    let mut wrap_flags = Vec::new();

    for segment in segments {
        if lines.len() >= max_lines {
            break;
        }
        match segment {
            TextSegment::Plain(plain) => {
                let (wrapped, flags) = wrap_text_with_continuation(&plain, max_width);
                let room = max_lines - lines.len();
                for (line, flag) in wrapped.iter().zip(flags).take(room) {
                    lines.push(highlight_xml_tags(line));
                    wrap_flags.push(flag);
                }
            }
            TextSegment::Code { lang, content } => {
                lines.push(Line::from(Span::styled(
                    format!("```{}", lang.as_deref().unwrap_or("")),
                    Style::default().fg(theme::LABEL),
                )));
                wrap_flags.push(false);

                let ext = lang.as_deref().unwrap_or("txt");
                let syntax = syntax_set
                    .find_syntax_by_extension(ext)
                    .or_else(|| syntax_set.find_syntax_by_name(ext))
                    .unwrap_or_else(|| syntax_set.find_syntax_plain_text());
                let mut highlighter = HighlightLines::new(syntax, theme);

                let room = max_lines.saturating_sub(lines.len());
                for code_line in content.lines().take(room.min(30)) {
                    let spans = highlight_code_line(code_line, &mut highlighter, syntax_set);
                    lines.push(Line::from(spans));
                    wrap_flags.push(false);
                }
                if content.lines().count() > 30 {
                    lines.push(Line::from(Span::styled(
                        format!("... ({} more lines)", content.lines().count() - 30),
                        Style::default().fg(theme::PLACEHOLDER),
                    )));
                    wrap_flags.push(false);
                }

                lines.push(Line::from(Span::styled(
                    "```",
                    Style::default().fg(theme::LABEL),
                )));
                wrap_flags.push(false);
            }
        }
    }
    lines.truncate(max_lines);
    wrap_flags.truncate(max_lines);

    (lines, wrap_flags)
}
