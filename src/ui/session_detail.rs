//! The session detail popup: a session's figures, churn, tokens and cache.

use super::{
    SessionCumulative, bottom_border, churn_line, compute_session_cumulative, cost_style_marked,
    detail_popup_area, fit_footer, format_cost_marked, model_color, popup_block, record_hint_areas,
    shorten_project, theme, turns_text, wrap_hanging,
};
use crate::AppState;
use crate::infrastructure::live_sessions::LiveTurn;
use crate::text::truncate_with_ellipsis;
use crate::view_model::resolved_title;
use chrono::Local;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// The popup's Tokens rows. With subagents, the headline takes them in, as
/// the Cost row and the session list row do, and the by-kind split, which
/// only the session's own transcript carries, moves to a `session` row.
pub(super) fn tokens_lines(
    own: &crate::aggregator::TokenStats,
    subagents: crate::aggregator::SubagentSpend,
    label_style: Style,
) -> Vec<Line<'static>> {
    let n = crate::format_number;
    let own_work = own.work_tokens();
    let mut head = vec![
        Span::styled("  Tokens    ", label_style),
        Span::styled(
            format!("work:{}", n(own_work + subagents.work_tokens)),
            Style::default().fg(theme::PRIMARY),
        ),
    ];
    if subagents.count > 0 {
        head.push(Span::styled(
            format!(
                " (session {} + subagents {})",
                n(own_work),
                n(subagents.work_tokens)
            ),
            label_style,
        ));
    }
    head.push(Span::styled(
        format!("  total:{}", n(own.all_tokens() + subagents.all_tokens)),
        label_style,
    ));
    let kinds = format!(
        "in:{} out:{} cw:{} cr:{}",
        n(own.input_tokens),
        n(own.output_tokens),
        n(own.cache_creation_tokens),
        n(own.cache_read_tokens),
    );
    if subagents.count == 0 {
        head.push(Span::styled(format!("  {kinds}"), label_style));
        return vec![Line::from(head)];
    }
    vec![
        Line::from(head),
        Line::from(Span::styled(
            format!("            session {kinds}"),
            label_style,
        )),
    ]
}

/// The popup's Cost row: the session plus the subagents it launched, split
/// out only when there are any.
pub(super) fn cost_line(
    total: f64,
    total_unpriced: bool,
    own: f64,
    own_unpriced: bool,
    subagents: crate::aggregator::SubagentSpend,
    label_style: Style,
) -> Line<'static> {
    let mut spans = vec![
        Span::styled("  Cost      ", label_style),
        Span::styled(
            format_cost_marked(total, total_unpriced, 2),
            cost_style_marked(total, total_unpriced),
        ),
    ];
    if subagents.count > 0 {
        spans.push(Span::styled(
            format!(
                "  (session {} + subagents {})",
                format_cost_marked(own, own_unpriced, 2),
                format_cost_marked(subagents.cost, subagents.unpriced, 2)
            ),
            label_style,
        ));
    }
    Line::from(spans)
}

pub(super) fn draw_session_detail(
    frame: &mut Frame,
    area: Rect,
    session: &crate::aggregator::SessionInfo,
    footer: Line<'static>,
    is_pinned: bool,
    scroll: usize,
    project_labels: &std::collections::HashMap<String, String>,
    session_titles: &std::collections::HashMap<std::path::PathBuf, String>,
    cumulative: &SessionCumulative,
    day_subagents: crate::aggregator::SubagentSpend,
    process: crate::state::ProcessState<'_>,
    // Last few `(role, one-line text)` messages for the "Recent conversation"
    // section. `None` = still loading (shows "Loading…").
    recent: Option<&[(String, String)]>,
    // Verified `claude -r` cd target (`AppState::resume_dir`); `None` renders
    // an honest "unknown" line instead of a guessed path.
    resume_dir: Option<&std::path::Path>,
    cache: Option<&crate::session_state::CacheTail>,
) -> Rect {
    use ratatui::widgets::Clear;

    let popup_area = area;
    let popup_width = popup_area.width;

    frame.render_widget(Clear, popup_area);

    // Use day_* bounds so Time / Duration reflect the selected day's slice
    // (other fields in this popup — tokens, cost, tools — are also day-only).
    let session_start = session.day_first_timestamp.with_timezone(&chrono::Local);
    let end = session.day_last_timestamp.with_timezone(&chrono::Local);
    let duration_mins = session.day_duration_mins();
    let duration_str = crate::text::format_duration_mins(duration_mins);

    let cache_write: u64 = session
        .day_tokens_by_model
        .values()
        .map(|t| t.cache_creation_tokens)
        .sum();
    let cache_read: u64 = session
        .day_tokens_by_model
        .values()
        .map(|t| t.cache_read_tokens)
        .sum();
    let calculator = crate::aggregator::CostCalculator::global();
    let own_cost: f64 = session.cost(calculator);
    let own_unpriced = session.has_unpriced_model(calculator);
    let cost = own_cost + day_subagents.cost;
    let unpriced = own_unpriced || day_subagents.unpriced;

    let model_name = session.model.as_ref().map_or_else(
        || "?".to_string(),
        |m| {
            let normalized = crate::aggregator::normalize_model_name(m);
            if normalized == "Other" {
                m.clone()
            } else {
                normalized
            }
        },
    );
    let model_clr = session
        .model
        .as_ref()
        .map_or(theme::LABEL, |m| model_color(m));

    let label_style = Style::default().fg(theme::LABEL);

    let mut lines: Vec<Line> = Vec::new();

    // Header: project#branch [Model]  tokens $cost
    let mut header = vec![Span::raw("  ")];
    if is_pinned {
        header.push(Span::styled("* ", Style::default().fg(theme::WARNING)));
    }
    let marker = if session.is_continued { "» " } else { "" };
    if !marker.is_empty() {
        header.push(Span::styled(marker, Style::default().fg(theme::PRIMARY)));
    }
    let project_label = project_labels
        .get(&session.project_name)
        .cloned()
        .unwrap_or_else(|| shorten_project(&session.project_name).to_string());
    header.push(Span::styled(
        project_label,
        Style::default().fg(theme::PROJECT).bold(),
    ));
    if let Some(ref branch) = session.git_branch {
        let short = branch.split('/').next_back().unwrap_or(branch);
        header.push(Span::styled(
            format!("#{short}"),
            Style::default().fg(theme::BRANCH),
        ));
    }
    header.push(Span::styled(
        format!("  [{model_name}]"),
        Style::default().fg(model_clr),
    ));
    // No token figure on the header: it would duplicate the labelled value
    // in the `[Today]` block below and read ambiguous whenever the session
    // spans more days than the displayed value.
    lines.push(Line::from(header));

    let summary_text = resolved_title(session_titles, session).unwrap_or("—");
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(summary_text, Style::default().fg(theme::TEXT_BRIGHT)),
    ]));

    // Recent conversation: last few user/assistant text messages, one line
    // each, oldest-first (newest sits next to the stats below). `None` = the
    // background load hasn't returned yet; an empty result skips the section.
    let show_recent = recent.is_none_or(|r| !r.is_empty());
    if show_recent {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "  Recent conversation",
            Style::default().fg(theme::PRIMARY).bold(),
        )));
        match recent {
            None => lines.push(Line::from(Span::styled("    Loading…", label_style))),
            Some(msgs) => {
                let avail = popup_width.saturating_sub(2).saturating_sub(6) as usize;
                for (role, text) in msgs {
                    let is_user = role == "user";
                    let glyph_style = if is_user {
                        Style::default().fg(theme::PRIMARY)
                    } else {
                        Style::default().fg(theme::LABEL)
                    };
                    let text_style = Style::default().fg(theme::SNIPPET);
                    let glyph = if is_user { "❯" } else { "⬡" };
                    lines.push(Line::from(vec![
                        Span::styled(format!("    {glyph} "), glyph_style),
                        Span::styled(truncate_with_ellipsis(text, avail), text_style),
                    ]));
                }
            }
        }
    }
    lines.push(Line::from(""));

    // Time
    let time_display = if session_start.date_naive() == end.date_naive() {
        format!(
            "{}–{}  {}",
            session_start.format("%Y-%m-%d %H:%M"),
            end.format("%H:%M"),
            duration_str,
        )
    } else {
        format!(
            "{}–{}  {}",
            session_start.format("%Y-%m-%d %H:%M"),
            end.format("%Y-%m-%d %H:%M"),
            duration_str,
        )
    };
    lines.push(Line::from(vec![
        Span::styled("  Time      ", label_style),
        Span::styled(time_display, Style::default().fg(theme::VALUE)),
    ]));

    // Multi-day span line: only render when the session is active on more
    // than one day, so single-day sessions stay compact.
    if cumulative.days > 1
        && let Some(earliest) = cumulative.earliest_start
    {
        let started = earliest.with_timezone(&chrono::Local).format("%Y-%m-%d");
        let total_h = cumulative.total_work_mins / 60;
        let total_m = cumulative.total_work_mins % 60;
        let total_dur = if total_h > 0 {
            format!("{total_h}h{total_m}m")
        } else {
            format!("{total_m}m")
        };
        lines.push(Line::from(vec![
            Span::styled("  Session   ", label_style),
            Span::styled(
                format!(
                    "started {started} · {days} active days · {total_dur} total",
                    days = cumulative.days
                ),
                Style::default().fg(theme::VALUE),
            ),
        ]));
    }

    // Sits by the resume line: resuming a running session opens a second copy.
    match process {
        crate::state::ProcessState::Unknown => {}
        crate::state::ProcessState::NotRunning => lines.push(Line::from(vec![
            Span::styled("  Process   ", label_style),
            Span::styled("not running", label_style),
        ])),
        crate::state::ProcessState::Running(live, tree) => {
            let mut spans = vec![
                Span::styled("  Process   ", label_style),
                Span::styled("running", Style::default().fg(theme::SUCCESS)),
                Span::styled(
                    format!("  pid {}", live.pid),
                    Style::default().fg(theme::PRIMARY),
                ),
            ];
            if let Some(status) = &live.status {
                spans.push(Span::styled(format!("  status: {status}"), label_style));
            }
            if let LiveTurn::Waiting(on) = live.turn() {
                spans.push(Span::styled(
                    format!(" ({on})"),
                    Style::default().fg(theme::WARNING),
                ));
            }
            if let Some(t) = live.started_at {
                let started = t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M");
                spans.push(Span::styled(format!("  started {started}"), label_style));
            }
            if let Some(tree) = tree {
                spans.push(Span::styled(
                    format!(
                        "  {}",
                        super::usage_label(tree.rss_bytes(), tree.cpu_percent())
                    ),
                    Style::default().fg(theme::VALUE),
                ));
                spans.push(Span::styled(
                    match tree.processes.len() {
                        1 => " · 1 process".to_string(),
                        n => format!(" · {n} processes"),
                    },
                    label_style,
                ));
            }
            lines.push(Line::from(spans));
        }
    }

    // Directory + ID + Resume command sit immediately under the session
    // header so the copy-pasteable resume command is reachable without
    // scrolling past the variable-length Tools list below.
    let dir_label = "  Directory ";
    let dir_value = session.project_name.as_str();
    let dir_inner_w = popup_width.saturating_sub(2) as usize;
    let dir_avail = dir_inner_w.saturating_sub(dir_label.chars().count());
    if dir_value.chars().count() <= dir_avail {
        lines.push(Line::from(vec![
            Span::styled(dir_label, label_style),
            Span::styled(dir_value, Style::default().fg(theme::VALUE)),
        ]));
    } else {
        let cont_indent: String = std::iter::repeat_n(' ', dir_label.chars().count()).collect();
        let mut chunks: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut current_w = 0usize;
        for ch in dir_value.chars() {
            let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if current_w + cw > dir_avail && !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_w = 0;
            }
            current.push(ch);
            current_w += cw;
        }
        if !current.is_empty() {
            chunks.push(current);
        }
        for (i, chunk) in chunks.iter().enumerate() {
            let prefix = if i == 0 {
                dir_label.to_string()
            } else {
                cont_indent.clone()
            };
            lines.push(Line::from(vec![
                Span::styled(prefix, label_style),
                Span::styled(chunk.clone(), Style::default().fg(theme::VALUE)),
            ]));
        }
    }

    // Session ID + resume command. Cowork audit.jsonl files all share the
    // file stem `audit`, so prefer `cliSessionId` from sibling metadata —
    // and skip the `claude -r` resume command entirely since Cowork sessions
    // run in a sandbox VM that the local CLI cannot attach to.
    let is_cowork = crate::infrastructure::is_cowork_audit_path(&session.file_path);
    let session_id = Some(crate::infrastructure::session_id(&session.file_path))
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "-".to_string());
    lines.push(Line::from(vec![
        Span::styled("  ID        ", label_style),
        Span::styled(session_id.clone(), Style::default().fg(theme::VALUE)),
    ]));
    lines.push(Line::from(vec![Span::styled("  Resume    ", label_style)]));
    let acc_style = Style::default().fg(theme::ACCENT);
    if is_cowork {
        lines.push(Line::from(vec![Span::styled(
            "    (Cowork — re-open from Claude Desktop)",
            Style::default().fg(theme::LABEL),
        )]));
    } else if let Some(dir) = resume_dir {
        // The same verified dir the `y` copy uses — display and clipboard
        // can never disagree on the target.
        let resume_cmd = crate::shell::resume_command(&dir.to_string_lossy(), &session_id);
        let inner_w = popup_width.saturating_sub(2) as usize;
        let avail = inner_w.saturating_sub(4);
        if resume_cmd.chars().count() <= avail {
            lines.push(Line::from(vec![Span::styled(
                format!("    {resume_cmd}"),
                acc_style,
            )]));
        } else {
            let parts: Vec<&str> = resume_cmd.split(" && ").collect();
            for (i, part) in parts.iter().enumerate() {
                let suffix = if i + 1 < parts.len() { " && \\" } else { "" };
                let prefix = if i == 0 { "    " } else { "      " };
                lines.push(Line::from(vec![Span::styled(
                    format!("{prefix}{part}{suffix}"),
                    acc_style,
                )]));
            }
        }
    } else {
        // No witness verified the storage dir (or it was deleted) — say so
        // rather than print a cd that silently fails to find the session.
        lines.push(Line::from(vec![Span::styled(
            "    (resume dir unknown — use the `claude --resume` picker)",
            Style::default().fg(theme::LABEL),
        )]));
    }
    if let Some(tail) = cache {
        lines.push(detail_cache_line(tail, chrono::Utc::now(), label_style));
    }
    lines.push(Line::from(""));

    let multi_day = cumulative.days > 1;
    let section_style = Style::default()
        .fg(theme::PRIMARY)
        .add_modifier(Modifier::BOLD);

    // Multi-day: split per-day vs lifetime. Header carries the slice's
    // actual date (past-day Daily / Live overrides where latest activity
    // isn't today would lie if hardcoded "[Today]"). Single-day skips.
    if multi_day {
        let slice_date = session
            .day_first_timestamp
            .with_timezone(&Local)
            .date_naive();
        let today = Local::now().date_naive();
        let day_label = if slice_date == today {
            "  [Today]".to_string()
        } else {
            slice_date.format("  [%Y-%m-%d (%a)]").to_string()
        };
        lines.push(Line::from(Span::styled(day_label, section_style)));
    }
    lines.push(Line::from(vec![
        Span::styled("  Turns     ", label_style),
        Span::styled(
            turns_text(
                session.day_prompts,
                session.day_assistant_msgs,
                session.day_user_msgs,
            ),
            Style::default().fg(theme::PRIMARY),
        ),
    ]));
    lines.push(churn_line("  Edits     ", session.line_churn, label_style));
    let day_own = crate::aggregator::TokenStats {
        input_tokens: session.day_input_tokens,
        output_tokens: session.day_output_tokens,
        cache_creation_tokens: cache_write,
        cache_read_tokens: cache_read,
        ..Default::default()
    };
    lines.extend(tokens_lines(&day_own, day_subagents, label_style));
    lines.push(cost_line(
        cost,
        unpriced,
        own_cost,
        own_unpriced,
        day_subagents,
        label_style,
    ));

    if multi_day {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("  [All days]", section_style)));
        lines.push(Line::from(vec![
            Span::styled("  Turns     ", label_style),
            Span::styled(
                turns_text(
                    cumulative.prompts,
                    cumulative.assistant_msgs,
                    cumulative.user_msgs,
                ),
                Style::default().fg(theme::PRIMARY),
            ),
        ]));
        lines.push(churn_line(
            "  Edits     ",
            cumulative.line_churn,
            label_style,
        ));
        let cum_own = crate::aggregator::TokenStats {
            input_tokens: cumulative.input_tokens,
            output_tokens: cumulative.output_tokens,
            cache_creation_tokens: cumulative.cache_creation,
            cache_read_tokens: cumulative.cache_read,
            ..Default::default()
        };
        lines.extend(tokens_lines(&cum_own, cumulative.subagents, label_style));
        let (total, total_unpriced) = cumulative.cost_with_subagents();
        lines.push(cost_line(
            total,
            total_unpriced,
            cumulative.cost,
            cumulative.unpriced,
            cumulative.subagents,
            label_style,
        ));
    }

    lines.push(Line::from(""));

    // Model breakdown
    // One row per model: a model's pricing keys fold into its display name.
    let mut models: Vec<(String, crate::aggregator::TokenStats, Option<f64>)> = Vec::new();
    for (key, tokens) in &session.day_tokens_by_model {
        let name = crate::aggregator::normalize_model_name(key);
        let cost = calculator.calculate_cost(tokens, Some(key));
        match models.iter_mut().find(|m| m.0 == name) {
            Some(m) => {
                m.1.merge(tokens);
                m.2 = m.2.zip(cost).map(|(a, b)| a + b);
            }
            None => models.push((name, tokens.clone(), cost)),
        }
    }
    if models.len() > 1 {
        lines.push(Line::from(Span::styled(
            "  Models",
            Style::default().fg(theme::PRIMARY).bold(),
        )));
        models.sort_by(|a, b| {
            b.1.work_tokens()
                .cmp(&a.1.work_tokens())
                .then_with(|| a.0.cmp(&b.0))
        });
        for (normalized, tokens, model_cost) in &models {
            let clr = model_color(normalized);
            // `None` here is the per-model unpriced signal — render "$?" so
            // the row can't read as a free model next to the marked Cost row.
            let unknown = model_cost.is_none();
            let model_cost = model_cost.unwrap_or(0.0);
            lines.push(Line::from(vec![
                Span::styled(format!("    {normalized:<16}"), Style::default().fg(clr)),
                Span::styled(
                    format!("{:>6}", crate::format_number(tokens.work_tokens())),
                    Style::default().fg(theme::PRIMARY),
                ),
                Span::styled(
                    format!("  {}", format_cost_marked(model_cost, unknown, 0)),
                    cost_style_marked(model_cost, unknown),
                ),
            ]));
        }
        lines.push(Line::from(""));
    }

    // Tools
    let mut tools: Vec<_> = session
        .day_tool_usage
        .iter()
        .filter(|(name, count)| !name.is_empty() && **count > 0)
        .collect();
    // Tiebreaker on name keeps tied-count tools in stable alphabetical order
    // across frames (HashMap iteration is randomized per instance).
    tools.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    if !tools.is_empty() {
        let tool_strs: Vec<String> = tools
            .iter()
            .take(8)
            .map(|(name, count)| format!("{name}({count})"))
            .collect();
        let inner_width = popup_width.saturating_sub(6) as usize;
        // Build content lines first so an empty / all-whitespace render leaves
        // no orphan "Tools" header behind. Skip leading whitespace-only flushes
        // (an oversize first tool string would otherwise push "    " alone).
        let mut content_lines: Vec<Line> = Vec::new();
        let mut current_line = String::from("    ");
        for (i, tool_str) in tool_strs.iter().enumerate() {
            let sep = if i > 0 { "  " } else { "" };
            if current_line.len() + sep.len() + tool_str.len() > inner_width {
                if !current_line.trim().is_empty() {
                    content_lines.push(Line::from(Span::styled(current_line.clone(), label_style)));
                }
                current_line = format!("    {tool_str}");
            } else {
                current_line = format!("{current_line}{sep}{tool_str}");
            }
        }
        if !current_line.trim().is_empty() {
            content_lines.push(Line::from(Span::styled(current_line, label_style)));
        }
        if !content_lines.is_empty() {
            lines.push(Line::from(Span::styled(
                "  Tools",
                Style::default().fg(theme::PRIMARY).bold(),
            )));
            lines.extend(content_lines);
            lines.push(Line::from(""));
        }
    }

    // Last, so a long tree never pushes the resume line or the stats down.
    if let crate::state::ProcessState::Running(_, Some(tree)) = process {
        lines.extend(process_tree_lines(tree, popup_width));
    }

    let block = popup_block(" Session Detail ").title_bottom(footer);

    // Clamp scroll to keep at least one line of body content visible. Inner height excludes
    // the top + bottom borders.
    let inner_height = popup_area.height.saturating_sub(2) as usize;
    // A row wider than the popup wraps under its value instead of being cut.
    let inner_w = usize::from(popup_width.saturating_sub(2));
    let lines: Vec<Line> = wrap_hanging(lines, inner_w);
    let max_scroll = lines.len().saturating_sub(inner_height);
    let actual_scroll = scroll.min(max_scroll);
    let paragraph = Paragraph::new(lines)
        .scroll((actual_scroll as u16, 0))
        .block(block);
    frame.render_widget(paragraph, popup_area);
    popup_area
}

fn process_tree_lines(
    tree: &crate::infrastructure::processes::ProcessGroup,
    popup_width: u16,
) -> Vec<Line<'static>> {
    let label_style = Style::default().fg(theme::LABEL);
    let name_w = (popup_width.saturating_sub(2) as usize)
        .saturating_sub(36)
        .clamp(8, 48);
    let mut lines = vec![Line::from(vec![
        Span::styled("  Processes", Style::default().fg(theme::PRIMARY).bold()),
        Span::styled(format!("  ({})", tree.processes.len()), label_style),
    ])];
    lines.extend(tree.processes.iter().map(|p| {
        Line::from(vec![
            Span::raw("    "),
            Span::styled(
                format!("{:<name_w$}", truncate_with_ellipsis(&p.label(), name_w)),
                Style::default().fg(theme::TEXT_BRIGHT),
            ),
            Span::styled(
                format!(" {:>7}", p.pid),
                Style::default().fg(theme::PRIMARY),
            ),
            Span::styled(
                format!("  {}", super::usage_label(p.rss_bytes, p.cpu_percent)),
                Style::default().fg(theme::VALUE),
            ),
        ])
    }));
    lines
}

pub(super) fn draw_detail_popup(frame: &mut Frame, area: Rect, state: &mut AppState) {
    let Some(session) = crate::view_model::session::detail_session(state) else {
        return;
    };
    let pinned = state.pins.is_pinned(&session.file_path);
    // Aggregate across all days (using original groups so cumulative is
    // independent of the active period/project filter).
    let cumulative = compute_session_cumulative(&session.file_path, &state.original_daily_groups);
    let cache = detail_cache_tail(state, &session.file_path);
    let detail_area = detail_popup_area(area, state.layout.popup_body).rect();
    let footer = fit_footer(
        &[
            ("Enter", "open"),
            ("Space", "pin"),
            ("y", "copy-resume"),
            ("s", "summary"),
            ("t", "title"),
            ("C", "new-pane"),
            ("↑↓", "scroll"),
            ("i/Esc", "close"),
        ],
        Vec::new(),
        detail_area.width,
    );
    // Shared size with the Dashboard / Insights detail popups (see
    // `detail_popup_area`) so the three present identically.
    let popup_area = draw_session_detail(
        frame,
        detail_area,
        &session,
        footer.clone(),
        pinned,
        state.session_detail_scroll(),
        &state.project_labels,
        &state.session_titles,
        &cumulative,
        crate::aggregator::day_subagent_spend(&session, &state.original_daily_groups),
        state.process_state(&session.file_path),
        state.session_detail_recent.as_deref(),
        state.resume_dir(&session.file_path).as_deref(),
        cache.as_ref(),
    );
    record_hint_areas(&mut state.layout, bottom_border(popup_area), &footer);
    state.layout.active_popup_area = Some(popup_area);
}

/// The Live poll's tail when it has one, else a read memoized on the
/// transcript's mtime: the detail redraws every frame.
pub(super) fn detail_cache_tail(
    state: &mut AppState,
    path: &std::path::Path,
) -> Option<crate::session_state::CacheTail> {
    let id = path
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if let Some((_, tail)) = state.live_cache.get(id) {
        return Some(tail.clone());
    }
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    match &state.session_detail_cache {
        Some((p, m, tail)) if p == path && *m == mtime => tail.clone(),
        _ => {
            let tail = crate::session_state::read_cache_tail(path);
            state.session_detail_cache = Some((path.to_path_buf(), mtime, tail.clone()));
            tail
        }
    }
}

/// `Cache` row: how long the prompt cache stays warm, or what resuming costs
/// to rewrite it — the Live column's marks, spelled out.
pub(super) fn detail_cache_line(
    tail: &crate::session_state::CacheTail,
    now: chrono::DateTime<chrono::Utc>,
    label_style: Style,
) -> Line<'static> {
    use crate::session_state::{CacheState, cache_state};
    let tokens = crate::format_number(tail.tokens);
    let (mark, color, rest) = match cache_state(tail, now) {
        CacheState::Warm { secs_left } => {
            let ttl = if tail.ttl_secs == Some(300) {
                "5m"
            } else {
                "1h"
            };
            (
                format!("●{}m left", (secs_left + 59) / 60),
                theme::SUCCESS,
                format!(" · {tokens} cached ({ttl} TTL)"),
            )
        }
        CacheState::Cold { rebuild_usd } => (
            "↻ expired".to_string(),
            theme::WARNING,
            match rebuild_usd {
                Some(usd) => format!(" · resuming rewrites {tokens} ≈ ${usd:.2} (API rates)"),
                None => format!(" · resuming rewrites {tokens}"),
            },
        ),
        CacheState::Unknown => (
            "? TTL unknown".to_string(),
            theme::FAINT,
            format!(" · {tokens} cached"),
        ),
    };
    Line::from(vec![
        Span::styled("  Cache     ", label_style),
        Span::styled(mark, Style::default().fg(color)),
        Span::styled(rest, label_style),
    ])
}
