use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use chrono::NaiveDate;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::aggregator::{CacheStats, CostCalculator, DailyGroup, Stats, TokenStats};
use crate::derived::SearchIndex;
use crate::infrastructure::RetentionWarning;
use std::collections::HashMap;

use crate::{ConversationMessage, pins, search};

/// Canonical text-input field. `cursor` is a CHAR index translated via
/// `char_indices`, so multi-byte input (CJK / emoji) won't panic on
/// non-char-boundary slicing. Lint #15 enforces (no raw `.remove(cursor)`).
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct TextInput {
    pub text: String,
    pub cursor: usize,
}

impl TextInput {
    pub fn insert_char(&mut self, c: char) {
        let byte_pos = self
            .text
            .char_indices()
            .nth(self.cursor)
            .map_or(self.text.len(), |(i, _)| i);
        self.text.insert(byte_pos, c);
        self.cursor += 1;
    }

    pub fn delete_back(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let byte_pos = self
                .text
                .char_indices()
                .nth(self.cursor)
                .map_or(self.text.len(), |(i, _)| i);
            self.text.remove(byte_pos);
        }
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.text.chars().count() {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.text.chars().count();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn set(&mut self, text: String) {
        self.cursor = text.chars().count();
        self.text = text;
    }

    pub fn render_spans(
        &self,
        prefix: &str,
        style: Style,
        cursor_style: Style,
    ) -> Vec<Span<'static>> {
        let byte_cursor = self
            .text
            .char_indices()
            .nth(self.cursor)
            .map_or(self.text.len(), |(i, _)| i);
        let (before, after) = self.text.split_at(byte_cursor);
        let cursor_char_len = after.chars().next().map_or(0, char::len_utf8);
        let cursor_char = if after.is_empty() {
            " "
        } else {
            &after[..cursor_char_len]
        };
        let rest = if after.is_empty() {
            ""
        } else {
            &after[cursor_char_len..]
        };
        vec![
            Span::styled(prefix.to_string(), style),
            Span::styled(before.to_string(), style),
            Span::styled(cursor_char.to_string(), cursor_style),
            Span::styled(rest.to_string(), style),
        ]
    }
}

/// Which text field currently has focus. `active_text_input` resolves it once
/// so typed and pasted text share one routing decision instead of two
/// divergent `Event::Key` / `Event::Paste` branches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputKind {
    Title,
    Search,
    Filter,
    Project,
    PaneSearch,
}

impl InputKind {
    /// The per-field character policy, shared by typing and paste so they can't
    /// diverge. Returns the char to insert, or None to drop it.
    pub fn sanitize_input_char(self, c: char) -> Option<char> {
        match self {
            // Custom date range accepts only digits and the `YYYY-MM-DD` separators.
            InputKind::Filter => (c.is_ascii_digit() || c == '-' || c == '.').then_some(c),
            // Single-line title: fold control chars (newlines/tabs) to spaces so
            // a multi-line paste stays one line.
            InputKind::Title => Some(if c.is_control() { ' ' } else { c }),
            // Search fields take text as-is but never a control char (typing
            // can't produce one; a pasted newline would corrupt the query).
            InputKind::Search | InputKind::Project | InputKind::PaneSearch => {
                (!c.is_control()).then_some(c)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Dashboard,
    Daily,
    Insights,
    /// Currently-running and recently-paused Claude Code sessions.
    /// Sourced from `~/.claude/sessions/<pid>.json` (active) and
    /// `~/.claude/projects/**/*.jsonl` mtime (recently paused).
    Live,
}

impl Tab {
    /// Tab-order source of truth for anything that iterates tabs (cycling,
    /// the render property test). `tab_all_lists_every_variant` fails to
    /// compile when a variant is added without extending this.
    pub const ALL: [Tab; 4] = [Tab::Dashboard, Tab::Daily, Tab::Insights, Tab::Live];
}

/// The Daily panel Enter acts on. ↑ past the first session climbs to the
/// Breakdown, then the Activity chart; ↓ comes back down the same way.
/// One project in the picker: enough to tell projects apart and to choose.
/// Counts follow the subagent rule (sessions leave subagents out; tokens,
/// cost and activity take them in), as `Stats::from_groups` does.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRow {
    pub name: String,
    pub sessions: usize,
    pub work_tokens: u64,
    pub cost: f64,
    /// Some model has no price, so `cost` is a lower bound.
    pub unpriced: bool,
    pub first: NaiveDate,
    pub last: chrono::DateTime<chrono::Utc>,
    pub daily_work_tokens: HashMap<NaiveDate, u64>,
    pub branches: usize,
    /// The model with the most work tokens, by display name, and its share.
    pub top_model: Option<(String, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProjectSort {
    #[default]
    Recent,
    Tokens,
    Cost,
    Sessions,
}

impl ProjectSort {
    pub fn next(self) -> Self {
        match self {
            Self::Recent => Self::Tokens,
            Self::Tokens => Self::Cost,
            Self::Cost => Self::Sessions,
            Self::Sessions => Self::Recent,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Tokens => "tokens",
            Self::Cost => "cost",
            Self::Sessions => "sessions",
        }
    }
}

/// Fold every session slice into its project's row, unfiltered: the picker
/// chooses among all projects, whatever filter is on now.
pub(crate) fn build_project_rows(groups: &[DailyGroup]) -> Vec<ProjectRow> {
    let calc = crate::aggregator::CostCalculator::global();
    let mut rows: HashMap<&str, ProjectRow> = HashMap::new();
    let mut seen: std::collections::HashSet<&std::path::Path> = std::collections::HashSet::new();
    let mut branches: HashMap<&str, std::collections::HashSet<&str>> = HashMap::new();
    let mut models: HashMap<&str, HashMap<String, u64>> = HashMap::new();
    for group in groups {
        for s in &group.sessions {
            let row = rows.entry(&s.project_name).or_insert_with(|| ProjectRow {
                name: s.project_name.clone(),
                sessions: 0,
                work_tokens: 0,
                cost: 0.0,
                unpriced: false,
                first: group.date,
                last: s.day_last_timestamp,
                daily_work_tokens: HashMap::new(),
                branches: 0,
                top_model: None,
            });
            if !s.is_subagent && seen.insert(&s.file_path) {
                row.sessions += 1;
            }
            let work = s.work_tokens();
            row.work_tokens += work;
            row.cost += s.cost(calc);
            row.unpriced |= s.has_unpriced_model(calc);
            row.first = row.first.min(group.date);
            row.last = row.last.max(s.day_last_timestamp);
            *row.daily_work_tokens.entry(group.date).or_insert(0) += work;
            if let Some(b) = s.git_branch.as_deref().filter(|_| !s.is_subagent) {
                branches.entry(&s.project_name).or_default().insert(b);
            }
            let per_model = models.entry(&s.project_name).or_default();
            for (model, t) in &s.day_tokens_by_model {
                *per_model
                    .entry(crate::aggregator::normalize_model_name(model))
                    .or_insert(0) += t.work_tokens();
            }
        }
    }
    rows.into_iter()
        .map(|(name, mut row)| {
            row.branches = branches.get(name).map_or(0, std::collections::HashSet::len);
            if let Some(per_model) = models.get(name) {
                let total: u64 = per_model.values().sum();
                row.top_model = per_model
                    .iter()
                    .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
                    .filter(|_| total > 0)
                    .map(|(m, t)| (m.clone(), *t as f64 / total as f64));
            }
            row
        })
        .collect()
}

pub struct LivePoll {
    pub active: Vec<crate::infrastructure::live_sessions::LiveSession>,
    pub paused: Vec<crate::infrastructure::live_sessions::LiveSession>,
    pub caches: LiveCaches,
    pub processes: crate::infrastructure::processes::ProcessUsage,
    pub scanner: Option<crate::infrastructure::processes::ProcessScanner>,
}

pub type LiveCaches = std::collections::HashMap<
    String,
    (
        Option<std::time::SystemTime>,
        crate::session_state::CacheTail,
    ),
>;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DailyPanel {
    #[default]
    Sessions,
    Breakdown,
    Activity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConvListMode {
    Day,
    Pinned,
    All,
    /// Conv view was opened from the Live tab — left list shows live
    /// sessions (active + paused) and j/k navigates among them.
    Live,
}

/// The Dashboard's panels, in focus and click-area order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DashPanel {
    #[default]
    Costs,
    Projects,
    Models,
    Ecosystem,
    Languages,
    Activity,
    Hourly,
}

impl DashPanel {
    pub const ALL: [Self; 7] = [
        Self::Costs,
        Self::Projects,
        Self::Models,
        Self::Ecosystem,
        Self::Languages,
        Self::Activity,
        Self::Hourly,
    ];

    /// The panel after this one, wrapping; `forward = false` steps back.
    pub fn step(self, forward: bool) -> Self {
        let n = Self::ALL.len();
        let i = self as usize;
        Self::ALL[if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        }]
    }
}

/// The Insights tab's panels, in focus and click-area order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InsightsPanel {
    #[default]
    Metrics,
    Weekly,
    Monthly,
}

impl InsightsPanel {
    pub const ALL: [Self; 3] = [Self::Metrics, Self::Weekly, Self::Monthly];

    /// The panel after this one, wrapping; `forward = false` steps back.
    pub fn step(self, forward: bool) -> Self {
        let n = Self::ALL.len();
        let i = self as usize;
        Self::ALL[if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        }]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Metrics => "Metrics",
            Self::Weekly => "Weekly",
            Self::Monthly => "Monthly",
        }
    }
}

/// One value per Dashboard panel, indexed by the panel itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PerPanel<T>(pub [T; 7]);

impl<T> std::ops::Index<DashPanel> for PerPanel<T> {
    type Output = T;
    fn index(&self, panel: DashPanel) -> &T {
        &self.0[panel as usize]
    }
}

impl<T> std::ops::IndexMut<DashPanel> for PerPanel<T> {
    fn index_mut(&mut self, panel: DashPanel) -> &mut T {
        &mut self.0[panel as usize]
    }
}

/// Which Live-tab panes are shown. `v` cycles Split → ActiveOnly → PausedOnly.
/// The full-screen modes let one list use the whole tab; the selection cursor
/// is confined to the visible pane's range (see `live_selectable_range`).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum LivePaneMode {
    #[default]
    Split,
    ActiveOnly,
    PausedOnly,
}

/// Where closing the title editor lands. Not `Box<ActivePopup>`: only
/// popups that offer `t` are valid return targets, and the closed set
/// keeps restore trivially correct.
#[derive(Debug, Clone, Default)]
pub enum TitleEditReturn {
    #[default]
    Root,
    Detail(DetailPopup),
    Summary,
}

/// The popup a session's detail was opened from, where it stood, so closing
/// the detail lands back on the same row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailBack {
    DayActivity {
        /// The day the popup showed: the conversation view can step away.
        date: NaiveDate,
        scroll: usize,
        cursor: usize,
    },
    ProjectDetail {
        path: String,
        scroll: usize,
        cursor: usize,
    },
}

/// The Session Detail popup's per-open state.
#[derive(Debug, Clone, Default)]
pub struct DetailPopup {
    /// Where closing returns: the popup row it was opened from.
    pub back: Option<DetailBack>,
    /// The day slice shown when it is not the cursor's: a Live or project
    /// row can sit outside the filtered list.
    pub session: Option<Box<crate::aggregator::SessionInfo>>,
    pub scroll: usize,
}

impl ActivePopup {
    pub(crate) fn detail(back: Option<DetailBack>) -> Self {
        Self::Detail(DetailPopup {
            back,
            ..DetailPopup::default()
        })
    }
}

impl TitleEditReturn {
    pub(crate) fn restore(self) -> ActivePopup {
        match self {
            TitleEditReturn::Root => ActivePopup::None,
            TitleEditReturn::Detail(detail) => ActivePopup::Detail(detail),
            TitleEditReturn::Summary => ActivePopup::Summary { scroll: 0 },
        }
    }
}

/// The single modal overlay currently shown, or `None`. Exactly one popup
/// at a time — "two open at once" is unrepresentable, and the dismiss /
/// guard sites match exhaustively so a new variant forces a decision.
/// Per-open state (scroll / input / target) lives IN the variant (close
/// resets it); cross-open caches and panel-shared state stay on `AppState`.
#[derive(Debug, Clone, Default)]
pub enum ActivePopup {
    #[default]
    None,
    /// Scroll offset lives in the variant so closing the popup resets it
    /// by construction — the pattern every popup's satellite state
    /// migrates toward.
    Help {
        scroll: u16,
    },
    /// `cursor` picks a row of the project's sessions; `scroll` follows it.
    ProjectDetail {
        path: String,
        scroll: usize,
        cursor: usize,
    },
    /// Body scroll only — `summary_content` / `summary_type` stay on
    /// AppState: they cache an AI generation (real API cost) that must
    /// survive close/reopen.
    Summary {
        scroll: usize,
    },
    Detail(DetailPopup),
    DashboardDetail,
    InsightsDetail {
        scroll: usize,
    },
    /// The Daily day's activity: the day against its usual weekday, and each
    /// session's hours. `cursor` picks a session row; `scroll` follows it.
    DayActivity {
        scroll: usize,
        cursor: usize,
    },
    /// The Daily day's token breakdown by project, model and tool.
    DailyBreakdown {
        scroll: usize,
    },
    FilterPopup {
        selected: usize,
        input_mode: bool,
        input: TextInput,
        input_error: bool,
    },
    ProjectPopup {
        selected: usize,
        scroll: usize,
        /// Typed text narrowing the list to projects whose name holds it.
        query: TextInput,
    },
    /// Free-text editor for a session's custom title. Enter saves the
    /// typed text as a `custom-title` row for `path`; empty Enter is
    /// rejected and `Ctrl+R` AI-generates instead. Save / cancel / AI all
    /// restore `return_to`, so an editor opened from a popup lands back
    /// there instead of dropping the user to the root view.
    TitleEdit {
        input: TextInput,
        path: std::path::PathBuf,
        return_to: TitleEditReturn,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodFilter {
    All,
    Pinned,
    Today,
    Last7d,
    Last30d,
    ThisMonth,
    LastMonth,
    Last90d,
    Custom(NaiveDate, Option<NaiveDate>),
}

impl PeriodFilter {
    pub const ALL_VARIANTS: [PeriodFilter; 8] = [
        PeriodFilter::All,
        PeriodFilter::Pinned,
        PeriodFilter::Today,
        PeriodFilter::Last7d,
        PeriodFilter::Last30d,
        PeriodFilter::ThisMonth,
        PeriodFilter::LastMonth,
        PeriodFilter::Last90d,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PeriodFilter::All => "All",
            PeriodFilter::Pinned => "* Pinned",
            PeriodFilter::Today => "Today",
            PeriodFilter::Last7d => "7d",
            PeriodFilter::Last30d => "30d",
            PeriodFilter::ThisMonth => "This Month",
            PeriodFilter::LastMonth => "Last Month",
            PeriodFilter::Last90d => "90d",
            PeriodFilter::Custom(_, _) => "Custom",
        }
    }

    pub fn date_range(self) -> (Option<NaiveDate>, Option<NaiveDate>) {
        use chrono::Datelike;
        let today = chrono::Local::now().date_naive();
        match self {
            PeriodFilter::All | PeriodFilter::Pinned => (None, None),
            PeriodFilter::Today => (Some(today), None),
            // N days counting today, as `filter:week` / `filter:month` count.
            PeriodFilter::Last7d => (Some(today - chrono::Duration::days(6)), None),
            PeriodFilter::Last30d => (Some(today - chrono::Duration::days(29)), None),
            PeriodFilter::ThisMonth => {
                let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
                (Some(first), None)
            }
            PeriodFilter::LastMonth => {
                let first_this = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
                let last_prev = first_this - chrono::Duration::days(1);
                let first_prev =
                    NaiveDate::from_ymd_opt(last_prev.year(), last_prev.month(), 1).unwrap();
                (Some(first_prev), Some(last_prev))
            }
            PeriodFilter::Last90d => (Some(today - chrono::Duration::days(89)), None),
            PeriodFilter::Custom(start, end) => (Some(start), end),
        }
    }

    pub fn date_range_label(self) -> String {
        let (start, end) = self.date_range();
        let today = chrono::Local::now().date_naive();
        // Preset filters (Today/7d/30d/...) are always anchored on today, so the
        // year is implicit and we save header real-estate by showing only `%m-%d`.
        // Custom ranges can span arbitrary years, so spell out the year there
        // to avoid ambiguity (e.g. "04-01 - 04-30" of which year?).
        let (fmt, sep) = match self {
            PeriodFilter::Custom(_, _) => ("%Y-%m-%d", ".."),
            _ => ("%m-%d", " - "),
        };
        match (start, end) {
            (Some(s), None) if s == today => format!("({})", s.format(fmt)),
            (Some(s), None) => {
                format!("({}{sep}{})", s.format(fmt), today.format(fmt))
            }
            (Some(s), Some(e)) if s == e => format!("({})", s.format(fmt)),
            (Some(s), Some(e)) => {
                format!("({}{sep}{})", s.format(fmt), e.format(fmt))
            }
            _ => String::new(),
        }
    }

    /// [`Self::parse_custom`], or why the input cannot be a period: the
    /// message names the fix, so a wrong digit is told from a wrong shape.
    pub fn check_custom(input: &str, today: NaiveDate) -> Result<PeriodFilter, &'static str> {
        match Self::parse_custom(input) {
            Some(PeriodFilter::Custom(start, _)) if start > today => {
                Err("Starts after today — nothing to show yet")
            }
            Some(p) => Ok(p),
            None if !input.trim().is_empty()
                && input
                    .trim()
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-' || c == '.') =>
            {
                Err("No such date — check the month and day")
            }
            None => Err("Use YYYY, YYYY-MM, YYYY-MM-DD or FROM..TO"),
        }
    }

    pub fn parse_custom(input: &str) -> Option<PeriodFilter> {
        let input = input.trim();
        if let Some((left, right)) = input.split_once("..") {
            let start = NaiveDate::parse_from_str(left.trim(), "%Y-%m-%d").ok()?;
            let end = NaiveDate::parse_from_str(right.trim(), "%Y-%m-%d").ok()?;
            Some(PeriodFilter::Custom(start, Some(end)))
        } else if let Ok(date) = NaiveDate::parse_from_str(input, "%Y-%m-%d") {
            Some(PeriodFilter::Custom(date, Some(date)))
        } else {
            let parts: Vec<&str> = input.split('-').collect();
            match parts.as_slice() {
                [y] => {
                    // `YYYY` — whole calendar year (Jan 1 - Dec 31).
                    let year: i32 = y.parse().ok()?;
                    let first = NaiveDate::from_ymd_opt(year, 1, 1)?;
                    let last = NaiveDate::from_ymd_opt(year, 12, 31)?;
                    Some(PeriodFilter::Custom(first, Some(last)))
                }
                [y, m] => {
                    // `YYYY-MM` — whole month.
                    let year: i32 = y.parse().ok()?;
                    let month: u32 = m.parse().ok()?;
                    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
                    let next = if month == 12 {
                        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
                    } else {
                        NaiveDate::from_ymd_opt(year, month + 1, 1)?
                    };
                    Some(PeriodFilter::Custom(
                        first,
                        Some(next - chrono::Duration::days(1)),
                    ))
                }
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tab_tests {
    use super::*;

    #[test]
    fn tab_all_lists_every_variant() {
        // The exhaustive match is the enforcement: a new variant stops
        // compiling here instead of silently dropping out of `ALL` — and out
        // of every consumer that iterates it, including the render property.
        for tab in Tab::ALL {
            match tab {
                Tab::Dashboard | Tab::Daily | Tab::Insights | Tab::Live => {}
            }
        }
        let mut seen: Vec<usize> = Tab::ALL
            .iter()
            .map(|t| match t {
                Tab::Dashboard => 0,
                Tab::Daily => 1,
                Tab::Insights => 2,
                Tab::Live => 3,
            })
            .collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), Tab::ALL.len(), "ALL repeats a variant");
    }
}

#[cfg(test)]
mod period_filter_tests {
    use super::*;

    #[test]
    fn a_rejected_custom_period_says_what_to_fix() {
        let today = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap(); // lint-ok: date-literal
        assert!(PeriodFilter::check_custom("2026-10", today).is_ok());
        let err = |s: &str| PeriodFilter::check_custom(s, today).unwrap_err();
        assert!(err("2026-02-30").starts_with("No such date")); // lint-ok: date-literal
        assert!(err("2026-13").starts_with("No such date"));
        assert!(err("2030").starts_with("Starts after today"));
        assert!(err("last week").starts_with("Use YYYY"));
    }

    /// `7d` and `filter:week` (and `30d` / `filter:month`) are one range:
    /// N days counting today, so the preset and the search token agree.
    #[test]
    fn a_preset_spans_the_same_days_as_its_search_token() {
        use crate::search::{PeriodFilter as Token, period_bounds};
        let today = chrono::Local::now().date_naive();
        assert_eq!(
            PeriodFilter::Last7d.date_range().0,
            period_bounds(Some(Token::Week), today).0
        );
        assert_eq!(
            PeriodFilter::Last30d.date_range().0,
            period_bounds(Some(Token::Month), today).0
        );
        let (from, _) = PeriodFilter::Last90d.date_range();
        assert_eq!((today - from.unwrap()).num_days() + 1, 90);
    }

    #[test]
    fn test_parse_custom_year_only() {
        match PeriodFilter::parse_custom("2025") {
            Some(PeriodFilter::Custom(s, Some(e))) => {
                assert_eq!(s, NaiveDate::from_ymd_opt(2025, 1, 1).unwrap()); // lint-ok: date-literal
                assert_eq!(e, NaiveDate::from_ymd_opt(2025, 12, 31).unwrap()); // lint-ok: date-literal
            }
            other => panic!("expected Custom(2025-01-01, 2025-12-31), got {other:?}"), // lint-ok: date-literal
        }
    }

    #[test]
    fn test_parse_custom_year_month() {
        match PeriodFilter::parse_custom("2026-02") {
            Some(PeriodFilter::Custom(s, Some(e))) => {
                assert_eq!(s, NaiveDate::from_ymd_opt(2026, 2, 1).unwrap()); // lint-ok: date-literal
                assert_eq!(e, NaiveDate::from_ymd_opt(2026, 2, 28).unwrap()); // lint-ok: date-literal
            }
            other => panic!("expected Custom for 2026-02, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_custom_invalid() {
        assert!(PeriodFilter::parse_custom("abc").is_none());
        assert!(PeriodFilter::parse_custom("2025-13").is_none());
        assert!(PeriodFilter::parse_custom("2025-02-30").is_none()); // lint-ok: date-literal
    }
}

#[cfg(test)]
mod resume_dir_tests {
    use super::*;
    use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};

    #[test]
    fn resume_dir_resolves_only_verified_existing_dirs() {
        let real = std::env::temp_dir().join(format!("ccsight-vpp-{}", std::process::id()));
        std::fs::create_dir_all(&real).unwrap();
        let real_str = real.to_string_lossy().into_owned();
        let slug = crate::infrastructure::live_sessions::official_project_slug(&real_str);

        let mut session = make_session("p", None, None);
        session.file_path = PathBuf::from(format!("/x/projects/{slug}/abc.jsonl"));
        session.verified_cwd = Some(real_str.clone());
        let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let groups = vec![make_daily_group(date, vec![session])];

        let map = build_verified_project_paths(&groups, vec!["/nonexistent/extra".to_string()]);
        assert_eq!(map.get(&slug).map(PathBuf::as_path), Some(real.as_path()));

        let mut state = make_test_app_state(Vec::new());
        state.verified_project_paths = map;
        // Verified witness + dir exists → resolves.
        assert_eq!(
            state.resume_dir(std::path::Path::new(&format!(
                "/x/projects/{slug}/abc.jsonl"
            ))),
            Some(real.clone())
        );
        // Extra witnesses (claude.json keys) fill their slug, but a deleted
        // dir still refuses at use time — cd would fail anyway.
        let extra_slug =
            crate::infrastructure::live_sessions::official_project_slug("/nonexistent/extra");
        assert!(state.verified_project_paths.contains_key(&extra_slug));
        assert!(
            state
                .resume_dir(std::path::Path::new(&format!(
                    "/x/projects/{extra_slug}/z.jsonl"
                )))
                .is_none()
        );
        // No witness at all → None (never a guess).
        assert!(
            state
                .resume_dir(std::path::Path::new("/x/projects/-unknown-dir/z.jsonl"))
                .is_none()
        );
        std::fs::remove_dir_all(&real).ok();
    }
}

#[cfg(test)]
mod view_end_tests {
    use super::*;
    use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};

    /// A past period divides by its own days: running on to today would
    /// count every day since as an idle one and shrink each per-day figure.
    #[test]
    fn a_past_period_averages_over_its_own_days() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap(); // lint-ok: date-literal
        let mut state = make_test_app_state(vec![make_daily_group(
            d(9, 1),
            vec![make_session("p", None, None)],
        )]);
        let today = d(10, 26);
        state.period_filter = PeriodFilter::Custom(d(9, 1), Some(d(9, 30)));
        assert_eq!(state.view_end(today), d(9, 30));
        assert_eq!(state.calendar_days(today), 30);
        // An open-ended period runs to today, and never past it.
        state.period_filter = PeriodFilter::Custom(d(9, 1), None);
        assert_eq!(state.calendar_days(today), 56);
        state.period_filter = PeriodFilter::Custom(d(9, 1), Some(d(12, 31)));
        assert_eq!(state.view_end(today), today);
    }
}

#[cfg(test)]
mod view_cover_tests {
    use super::*;
    use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};

    // A day or month the filter leaves out is outside the view, not idle:
    // counting it as zero spend sinks every average taken across it.
    #[test]
    fn a_filtered_out_day_or_month_is_outside_the_view_not_idle() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap(); // lint-ok: date-literal
        let mut state = make_test_app_state(vec![make_daily_group(
            d(9, 10),
            vec![make_session("p", None, None)],
        )]);
        let today = d(10, 26);
        state.period_filter = PeriodFilter::Custom(d(9, 10), Some(d(9, 30)));
        assert!(state.view_covers(d(9, 10), today));
        assert!(!state.view_covers(d(9, 9), today));
        assert!(!state.view_covers(d(10, 1), today));
        assert!(state.view_overlaps_month(d(9, 1)));
        assert!(!state.view_overlaps_month(d(8, 1)));
        assert!(!state.view_overlaps_month(d(10, 1)));
        assert!(!state.view_covers_month_to_date(today));

        state.period_filter = PeriodFilter::All;
        assert!(state.view_covers(d(1, 1), today));
        assert!(state.view_covers_month_to_date(today));
        state.period_filter = PeriodFilter::Custom(d(10, 1), None);
        assert!(state.view_covers_month_to_date(today));
        state.period_filter = PeriodFilter::Custom(d(10, 5), None);
        assert!(
            !state.view_covers_month_to_date(today),
            "a month cut short has no month-to-date"
        );
    }
}

#[cfg(test)]
mod project_rows_tests {
    use super::*;
    use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};

    /// A session that spans two days counts once; its subagent spends but is
    /// not a session; branches and the leading model come from the main chain.
    #[test]
    fn a_project_row_follows_the_subagent_rule_and_counts_a_session_once() {
        let d1 = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(); // lint-ok: date-literal
        let d2 = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap(); // lint-ok: date-literal
        let main = |branch: &str| {
            let mut s = make_session_with_tokens("p", 100, 50, "claude-opus-5-5");
            s.file_path = PathBuf::from("/x/main.jsonl");
            s.git_branch = Some(branch.into());
            s
        };
        let mut sub = make_session_with_tokens("p", 10, 5, "claude-haiku-5-5");
        sub.file_path = PathBuf::from("/x/main/subagents/agent-1.jsonl");
        sub.is_subagent = true;
        sub.git_branch = Some("sub-branch".into());
        let groups = vec![
            make_daily_group(d1, vec![main("a")]),
            make_daily_group(d2, vec![main("b"), sub]),
        ];
        let rows = build_project_rows(&groups);
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(
            r.sessions, 1,
            "one transcript over two days, subagent left out"
        );
        assert_eq!(r.work_tokens, 150 + 150 + 15, "subagent work counts");
        assert_eq!((r.first, r.branches), (d1, 2));
        assert_eq!(r.daily_work_tokens.get(&d2), Some(&165));
        let (model, share) = r.top_model.clone().unwrap();
        assert_eq!(
            model,
            crate::aggregator::normalize_model_name("claude-opus-5-5")
        );
        assert!((share - 300.0 / 315.0).abs() < 1e-9);
    }

    #[test]
    fn the_picker_view_narrows_by_query_and_orders_by_its_sort() {
        let d = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(); // lint-ok: date-literal
        let groups = vec![make_daily_group(
            d,
            vec![
                make_session_with_tokens("~/a/alpha", 900, 0, "claude-opus-5-5"),
                make_session_with_tokens("~/a/beta", 100, 0, "claude-opus-5-5"),
                make_session_with_tokens("~/a/alphabet", 500, 0, "claude-opus-5-5"),
            ],
        )];
        let mut state = crate::test_helpers::helpers::make_test_app_state(groups);
        state.active_popup = ActivePopup::ProjectPopup {
            selected: 0,
            scroll: 0,
            query: TextInput::default(),
        };
        let names = |state: &mut AppState| -> Vec<String> {
            let view = state.project_popup_view();
            let rows = state.project_rows.as_deref().unwrap_or_default();
            view.iter().map(|&i| rows[i].name.clone()).collect()
        };
        state.project_popup_sort = ProjectSort::Tokens;
        assert_eq!(names(&mut state), ["~/a/alpha", "~/a/alphabet", "~/a/beta"]);
        if let Some(q) = state.project_popup_query_mut() {
            q.set("ALPHA".into());
        }
        assert_eq!(
            names(&mut state),
            ["~/a/alpha", "~/a/alphabet"],
            "case-insensitive"
        );
    }
}

#[cfg(test)]
mod project_label_tests {
    use super::*;
    use crate::aggregator::DailyGroup;
    use crate::test_helpers::helpers::make_session;

    fn state_with_projects(names: &[&str]) -> AppState {
        let sessions: Vec<_> = names
            .iter()
            .map(|n| make_session(n, None, Some("main")))
            .collect();
        let mut state = AppState::new_initial(0);
        state.original_daily_groups = vec![DailyGroup {
            date: NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(), // lint-ok: date-literal
            sessions,
        }];
        state.rebuild_project_list();
        state
    }

    #[test]
    fn label_disambiguates_colliding_basenames() {
        let state = state_with_projects(&["/work/dev/foo", "/other/area/foo"]);
        assert_eq!(state.project_label("/work/dev/foo"), "foo (dev)");
        assert_eq!(state.project_label("/other/area/foo"), "foo (area)");
    }

    #[test]
    fn label_uses_basename_only_when_unique() {
        let state = state_with_projects(&["/work/dev/alpha", "/work/dev/beta"]);
        assert_eq!(state.project_label("/work/dev/alpha"), "alpha");
        assert_eq!(state.project_label("/work/dev/beta"), "beta");
    }

    #[test]
    fn label_falls_back_for_unknown_path() {
        let state = state_with_projects(&["/work/dev/known"]);
        assert_eq!(state.project_label("/never/seen/path"), "path");
    }

    #[test]
    fn label_handles_three_way_collision() {
        let state = state_with_projects(&["/a/x/tmp", "/b/y/tmp", "/c/z/tmp"]);
        assert_eq!(state.project_label("/a/x/tmp"), "tmp (x)");
        assert_eq!(state.project_label("/b/y/tmp"), "tmp (y)");
        assert_eq!(state.project_label("/c/z/tmp"), "tmp (z)");
    }
}

#[derive(Clone)]
pub enum SummaryType {
    Session(Box<crate::aggregator::SessionInfo>),
    Day(crate::aggregator::DailyGroup),
}

/// Sort key for rankable Dashboard panels (Projects, Models, ...). Toggled
/// with `s` while the panel is focused; defaults to `Recency` so the
/// "what have I been using lately" question is answered at a glance.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum RankSort {
    #[default]
    Recency,
    Tokens,
}

impl RankSort {
    pub fn toggle(self) -> Self {
        match self {
            RankSort::Recency => RankSort::Tokens,
            RankSort::Tokens => RankSort::Recency,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RankSort::Recency => "recent",
            RankSort::Tokens => "tokens",
        }
    }

    /// Title label for panels whose magnitude axis isn't tokens (e.g. the
    /// Ecosystem popup ranks by call count). `Recency` is always "recent";
    /// the magnitude variant takes the caller's word.
    pub fn magnitude_label(self, word: &'static str) -> &'static str {
        match self {
            RankSort::Recency => "recent",
            RankSort::Tokens => word,
        }
    }
}

pub const MAX_PANES: usize = 4;
pub const SCROLL_LINES: usize = 5;

pub struct ConversationPane {
    /// `Arc` so the load channel and the parse cache hand the same buffer
    /// around without deep-copying it; the pane only ever replaces it
    /// wholesale (never mutates in place).
    pub messages: std::sync::Arc<Vec<ConversationMessage>>,
    pub scroll: usize,
    pub message_lines: Vec<(usize, usize)>,
    pub rendered: Option<(Vec<Line<'static>>, Vec<(usize, usize)>, Vec<bool>)>,
    pub file_path: Option<PathBuf>,
    pub last_modified: Option<std::time::SystemTime>,
    pub reload_check: Option<std::time::Instant>,
    pub loading: bool,
    pub load_task: Option<mpsc::Receiver<std::sync::Arc<Vec<ConversationMessage>>>>,
    /// Bytes of the transcript the load task has read so far, out of
    /// `load_total` (its size when the load started): the loading view's progress.
    pub load_read: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub load_total: u64,
    pub last_width: Option<u16>,
    pub selected_message: usize,
    pub focused_timestamp: Option<String>,
    /// Compact mode: one summary line per message, expand individual messages
    /// inline (accordion). Default for new panes; `c` toggles the whole pane
    /// to the classic full-transcript reading view.
    pub compact: bool,
    /// Message indices expanded to full text while `compact`. Independent of
    /// the cursor — several messages can be open at once.
    pub expanded: std::collections::HashSet<usize>,
    pub search_mode: bool,
    pub search_input: TextInput,
    /// `(message_idx, occurrence_idx)` per query occurrence, computed over
    /// the LOGICAL message text — collapsed compact messages are searchable
    /// without forcing the whole pane to full mode.
    pub search_matches: Vec<(usize, usize)>,
    pub search_current: usize,
    pub search_saved_scroll: Option<(usize, usize)>,
    /// Message auto-expanded because the current match sits inside it
    /// (peek). Collapses back when the cursor moves on; user-expanded
    /// messages are never tracked here, so they persist.
    pub peek_expanded: Option<usize>,
    /// Deferred jump: the draw fn (which knows line layout + viewport
    /// height) centers the current match and clears this flag.
    pub pending_search_scroll: bool,
    /// Day of the message a content hit matched: the seeded search starts at
    /// that day's first match instead of the transcript's first.
    pub search_seed_day: Option<chrono::NaiveDate>,
    /// Reopened bar carries the previous query "selected" — the first
    /// typed char replaces it wholesale (VS Code find-widget behavior).
    pub search_select_all: bool,
    // Last viewport height seen by the draw function. Used by j/k to scroll
    // inside a tall message when no next/prev message exists.
    pub last_visible_height: Option<usize>,
    /// Hash of the inputs the last `rendered` cache was built from (mode,
    /// expanded set, focused message). The draw re-renders when it changes.
    pub rendered_sig: u64,
    /// The view sat at the transcript's end when a reload began: the next
    /// draw scrolls to the new end, so a growing session stays followed.
    pub follow_tail: bool,
}

// Manual `Default` (not derived) solely so `compact` starts `true`: compact is
// the intended default for every pane, and a derived bool would silently give
// `false`. Listing all fields makes the compiler flag a new field here, so the
// two construction paths (this and `load_from`) can't drift on the default.
impl Default for ConversationPane {
    fn default() -> Self {
        Self {
            messages: std::sync::Arc::new(Vec::new()),
            scroll: 0,
            message_lines: Vec::new(),
            rendered: None,
            file_path: None,
            last_modified: None,
            reload_check: None,
            loading: false,
            load_task: None,
            load_read: std::sync::Arc::default(),
            load_total: 0,
            last_width: None,
            selected_message: 0,
            focused_timestamp: None,
            compact: true,
            expanded: std::collections::HashSet::new(),
            search_mode: false,
            search_input: TextInput::default(),
            search_matches: Vec::new(),
            search_current: 0,
            search_saved_scroll: None,
            peek_expanded: None,
            pending_search_scroll: false,
            search_seed_day: None,
            search_select_all: false,
            last_visible_height: None,
            rendered_sig: 0,
            follow_tail: false,
        }
    }
}

impl ConversationPane {
    /// Post-edit refresh shared by every pane-search text mutation (typing,
    /// Backspace, paste): consume the selection, recompute matches, restart at
    /// the first one from where the search began (wrapping), and arm the jump.
    /// One path so the sites can't drift.
    pub fn on_search_edit(&mut self) {
        self.search_select_all = false;
        self.update_search_matches();
        let row = self
            .search_saved_scroll
            .map_or(self.selected_message, |(_, row)| row);
        let origin = self.message_lines.get(row).map_or(0, |&(_, m)| m);
        self.search_current = self
            .search_matches
            .iter()
            .position(|&(m, _)| m >= origin)
            .unwrap_or(0);
        self.pending_search_scroll = !self.search_matches.is_empty();
    }

    /// Recompute `(message_idx, occurrence_idx)` matches over the LOGICAL
    /// message text — collapsed compact messages stay searchable without
    /// forcing the pane to full mode. Callers reset `search_current` on text
    /// change; here we only clamp it into the new bounds.
    pub fn update_search_matches(&mut self) {
        let query_lower = self.search_input.text.to_lowercase();
        self.search_matches.clear();
        if !query_lower.is_empty() {
            for (msg_idx, msg) in self.messages.iter().enumerate() {
                let n = crate::text::count_query_occurrences(&msg.search_text(), &query_lower);
                for k in 0..n {
                    self.search_matches.push((msg_idx, k));
                }
            }
        }
        if self.search_matches.is_empty() {
            self.search_current = 0;
        } else if self.search_current >= self.search_matches.len() {
            self.search_current = self.search_matches.len() - 1;
        }
    }

    /// Construct a fresh pane wired up to a background load task. Caller is
    /// responsible for polling `load_task`.
    pub(crate) fn load_from(file_path: &std::path::Path) -> Self {
        let mut pane = Self::default();
        pane.start_load(file_path);
        pane.scroll = usize::MAX;
        pane.file_path = Some(file_path.to_path_buf());
        pane.last_modified = std::fs::metadata(file_path).and_then(|m| m.modified()).ok();
        pane
    }

    /// Starts a background (re)load of `file_path` with fresh progress.
    pub(crate) fn start_load(&mut self, file_path: &std::path::Path) {
        self.load_read = std::sync::Arc::default();
        self.load_total = std::fs::metadata(file_path).map_or(0, |m| m.len());
        self.load_task = Some(crate::conversation::spawn_load_conversation(
            file_path,
            std::sync::Arc::clone(&self.load_read),
        ));
        self.loading = true;
    }

    pub fn clear(&mut self) {
        self.messages = std::sync::Arc::new(Vec::new());
        self.scroll = 0;
        self.message_lines.clear();
        self.rendered = None;
        self.file_path = None;
        self.last_modified = None;
        self.reload_check = None;
        self.loading = false;
        self.load_task = None;
        self.last_width = None;
        self.selected_message = 0;
        self.focused_timestamp = None;
        self.search_mode = false;
        self.search_input.clear();
        self.search_matches.clear();
        self.search_current = 0;
        self.last_visible_height = None;
        self.follow_tail = false;
        self.search_saved_scroll = None;
        self.expanded.clear();
        self.peek_expanded = None;
        self.pending_search_scroll = false;
        self.search_seed_day = None;
        self.search_select_all = false;
        // `compact` intentionally NOT reset — clear() reuses the pane for a
        // new session and the user's view-mode preference should persist.
    }
}

pub struct LoadedData {
    pub(crate) stats: Stats,
    pub(crate) cost: f64,
    pub(crate) model_costs: Vec<(String, f64)>,
    pub(crate) aggregated_model_tokens: std::collections::HashMap<String, TokenStats>,
    pub(crate) models_without_pricing: std::collections::HashSet<String>,
    pub(crate) daily_groups: Vec<DailyGroup>,
    pub(crate) daily_costs: Vec<(NaiveDate, f64)>,
    pub(crate) cache_stats: CacheStats,
    /// What was on disk when this was loaded; see `main::load_signature`.
    pub(crate) signature: u64,
}

pub(crate) type LoadResult = Result<LoadedData, String>;
/// `None` when nothing on disk changed since the load it follows.
pub(crate) type ReloadResult = Result<Option<LoadedData>, String>;

/// First shown panel of each stacked tab; see `AppState::stack_start`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StackStart {
    pub dashboard: usize,
    pub daily: usize,
    pub insights: usize,
    pub conversation: usize,
}

/// One conversation pane as the last frame drew it.
#[derive(Debug, Clone, Copy, Default)]
pub struct PaneHit {
    pub area: ratatui::layout::Rect,
    /// The conversation lines, below the session header; `None` before they render.
    pub content: Option<ratatui::layout::Rect>,
    /// The `[i]` button opening the session's detail.
    pub info_button: Option<ratatui::layout::Rect>,
}

/// The panel a click on a stacked tab's strip focuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripTarget {
    Dashboard(DashPanel),
    Daily(DailyPanel),
    Insights(InsightsPanel),
    /// The conversation view's list (`None`) or pane `i`.
    Conversation(Option<usize>),
}

/// Per-frame layout scratch: hit-test Rects the render pass writes and the
/// mouse handlers read. No cross-field invariant — each field is reset by the
/// draw pass that owns it (some in `draw()`, the trigger Rects in `draw_tabs`).
/// Grouped out of `AppState` to keep the stateful fields legible.
#[derive(Default)]
pub struct LayoutAreas {
    pub conversation_content_area: Option<ratatui::layout::Rect>,
    pub tab_areas: Vec<(Tab, ratatui::layout::Rect)>,
    pub tools_detail_tab_areas: Vec<(usize, ratatui::layout::Rect)>,
    /// Click areas for the per-category rows in the Dashboard Tools panel preview.
    /// `(section_index, area)` where section_index matches `tools_detail_section`
    /// (0=Tools (Built-in + MCP), 1=Skills, 2=Commands, 3=Subagents). Built-in and
    /// MCP both route to section 0. Clicking opens the detail popup with that
    /// section pre-selected.
    pub tools_panel_category_areas: Vec<(usize, ratatui::layout::Rect)>,
    /// Click areas for MCP server rows in the Tools detail MCP tab. Each entry is
    /// `(server_index, area)` where the index matches the sorted server list position.
    /// Clicking a recorded area toggles expansion and moves the cursor to that server.
    pub mcp_server_row_areas: Vec<(usize, ratatui::layout::Rect)>,
    /// Click areas for project rows in the Projects detail popup (Dashboard
    /// Projects). `(project_index, area)` where index is the sorted projects
    /// list position. Click selects the row; second click (or Enter) opens
    /// the per-project detail popup.
    pub project_detail_row_areas: Vec<(usize, ratatui::layout::Rect)>,
    /// `(cursor index, area)` of each visible session row in a popup with a
    /// session cursor (Day activity, Project detail). A click moves the
    /// cursor there; a double-click opens it as Enter does.
    pub cursor_row_areas: Vec<(usize, ratatui::layout::Rect)>,
    /// Every on-screen `key:action` hint and the key it stands for: a click
    /// presses that key, so anything a footer advertises works by mouse.
    pub hint_areas: Vec<(ratatui::layout::Rect, crossterm::event::KeyEvent)>,
    pub pane_areas: Vec<PaneHit>,
    /// What a popup too wide to centre fills: the body under the header and
    /// tabs, above the footer row. Set by every draw.
    pub popup_body: ratatui::layout::Rect,
    /// The panel strip a stacked tab shows when panels are off screen: each
    /// name (and the `▲` / `▼` ends) and the panel a click there focuses.
    pub stack_strip: Vec<(StripTarget, ratatui::layout::Rect)>,
    pub dashboard_panel_areas: Vec<(DashPanel, ratatui::layout::Rect)>,
    pub insights_panel_areas: Vec<(InsightsPanel, ratatui::layout::Rect)>,
    pub session_list_area: Option<(ratatui::layout::Rect, usize, usize)>,
    /// The furthest back the last drawn Monthly view (panel or detail) can
    /// move its window; keys keep `insights_months_back` within it.
    pub insights_months_max: usize,
    /// Active-frame row hit-test data. `(inner_rect, scroll, active_count,
    /// row_height)` so
    /// `handle_mouse_click` can translate row coords into a session index.
    /// The past-snapshot view reuses this single frame.
    pub live_list_area: Option<(ratatui::layout::Rect, usize, usize, usize)>,
    /// Paused-frame row hit-test data. `(inner_rect, scroll, row_height)`; the global
    /// session index is `live_active.len() + row`. `None` in past view.
    pub live_paused_list_area: Option<(ratatui::layout::Rect, usize, usize)>,
    pub breakdown_panel_area: Option<ratatui::layout::Rect>,
    pub activity_panel_area: Option<ratatui::layout::Rect>,
    pub summary_popup_area: Option<ratatui::layout::Rect>,
    pub active_popup_area: Option<ratatui::layout::Rect>,
    pub daily_header_area: Option<ratatui::layout::Rect>,
    // Tab-bar trigger Rects. Populated by `draw_tabs` only, which is skipped
    // in conv view — `draw()` MUST reset these before rendering the conv
    // layout, otherwise stale Rects from the previous frame shadow widgets
    // placed at the same coords (e.g. per-pane `[i]` buttons).
    pub filter_popup_area_trigger: Option<ratatui::layout::Rect>,
    pub project_popup_area_trigger: Option<ratatui::layout::Rect>,
    pub pin_view_trigger: Option<ratatui::layout::Rect>,
    pub filter_popup_area: Option<ratatui::layout::Rect>,
    pub project_popup_area: Option<ratatui::layout::Rect>,
    /// The picker's list rows, below which its detail lines sit.
    pub project_popup_list_area: Option<ratatui::layout::Rect>,
    /// The search results as drawn: `(rect, first result shown, rows per
    /// result)`, so a click maps to the result under it.
    pub search_results_area: Option<(ratatui::layout::Rect, usize, usize)>,
    /// The whole search popup, input box included.
    pub search_popup_area: Option<ratatui::layout::Rect>,
}

pub struct AppState {
    pub needs_draw: bool,
    pub tab: Tab,
    pub pins: pins::Pins,
    pub conv_list_mode: ConvListMode,
    /// The popup the conversation view was opened from, reopened on close.
    pub conv_back: Option<DetailBack>,
    pub stats: Stats,
    pub total_cost: f64,
    pub model_costs: Vec<(String, f64)>,
    pub aggregated_model_tokens: std::collections::HashMap<String, TokenStats>,
    pub models_without_pricing: std::collections::HashSet<String>,
    pub daily_groups: Vec<DailyGroup>,
    /// Per-day cost sums for the aggregate panels (Recent Costs, Costs
    /// detail, monthly rollups). Deliberately carries no unpriced flag: the
    /// "$?"/"*" marking is a per-session-view concern, and aggregate panels
    /// render the plain (lower-bound) sum. `models_without_pricing` is the
    /// surface that says WHICH models are missing rates.
    pub daily_costs: Vec<(NaiveDate, f64)>,
    pub selected_day: usize,
    pub selected_session: usize,
    pub active_popup: ActivePopup,
    /// Live sessions tab data — populated by `live_sessions_task` poller.
    pub live_active: Vec<crate::infrastructure::live_sessions::LiveSession>,
    pub live_paused: Vec<crate::infrastructure::live_sessions::LiveSession>,
    pub live_selected: usize,
    /// Last key or mouse event; `LIVE_ORDER_HOLD` is measured from it.
    pub last_input_at: Option<std::time::Instant>,
    /// Active-frame viewport scroll. The Live tab renders Active now and
    /// Recently paused in two separate frames, each scrolling independently;
    /// `live_scroll` follows the cursor while it is in the active section,
    /// `live_paused_scroll` while it is in the paused section.
    pub live_scroll: usize,
    pub live_paused_scroll: usize,
    /// Cached "any frozen snapshot exists" flag, gating the Live tab's
    /// time-travel title hint. The live poll recomputes it instead of
    /// re-scanning the snapshot dir on every render frame.
    pub live_has_snapshot_history: bool,
    pub live_sessions_task: Option<mpsc::Receiver<LivePoll>>,
    /// CPU / memory of each live session's processes and of ended sessions'
    /// leftovers, from the latest poll.
    pub live_processes: crate::infrastructure::processes::ProcessUsage,
    /// Moved into each poll thread and handed back with its result, so CPU
    /// is measured across polls; `None` while a poll holds it.
    pub process_scanner: Option<crate::infrastructure::processes::ProcessScanner>,
    pub live_last_update: Option<std::time::Instant>,
    /// When a Live poll last returned a list. A panicked poll stamps
    /// `live_last_update` too, so "not running" is judged from this alone.
    pub live_polled_at: Option<std::time::Instant>,
    /// Each Live row's prompt-cache tail by session id, keyed with the
    /// transcript mtime it was read at so an unchanged file is not re-read.
    pub live_cache: LiveCaches,
    /// Alive-session set from the prior run's final snapshot, frozen once
    /// at boot. Drives the Live tab's `⟳ restorable` marker: a paused
    /// session is restorable iff it was alive when ccsight last had a view
    /// (= the most recent snapshot that existed before this run's first
    /// poll overwrote the latest file).
    pub prior_run_alive:
        std::collections::HashMap<String, crate::infrastructure::live_snapshots::LiveSnapshotEntry>,
    /// Live tab "time travel": 0 = now (live poll), 1..=N = N-th most
    /// recent frozen snapshot from `~/.ccsight/live_snapshots/`. The
    /// `←/→` stepper crosses snapshot boundaries (multiple per day are
    /// possible within the multi-snapshot window) instead of always
    /// stepping a whole day.
    pub live_view_snapshot_offset: usize,
    /// Pseudo-`LiveSession` rows materialised from the frozen snapshot at
    /// `live_view_snapshot_offset`. Populated by the snapshot stepper so
    /// the existing renderer + `live_selected_session` can iterate
    /// uniformly with today's `live_active`. Empty on today (offset = 0).
    pub live_past_sessions: Vec<crate::infrastructure::live_sessions::LiveSession>,
    /// Captured-at and date of the snapshot referenced by
    /// `live_view_snapshot_offset > 0`. `None` on today.
    pub live_past_snapshot_meta: Option<(chrono::DateTime<chrono::Utc>, chrono::NaiveDate)>,
    /// Total snapshots available in the retention window. Drives the
    /// "(M/N)" position indicator in the past-day header. Refreshed
    /// alongside `live_past_sessions`.
    pub live_past_snapshot_total: usize,
    /// Memoized lifetime cumulative per session, rebuilt only when
    /// `original_daily_groups` changes (in `apply_loaded_data`). The Live tab
    /// indexes this each frame instead of re-folding every slice (a pricing
    /// lookup per slice) on every draw. Owned (a borrowed map can't be stored
    /// alongside the groups it points into).
    pub(crate) live_cumulative:
        std::collections::HashMap<std::path::PathBuf, crate::aggregator::SessionCumulative>,
    /// Live-tab pane layout: split, or one list full-screen. Cycled by `v`.
    pub live_pane_mode: LivePaneMode,
    /// Single source of truth for a session's displayed title, keyed by
    /// `file_path`. Built from the newest-day slice at load; a `t` rename
    /// updates the one entry so every surface (Live / Daily / detail / conv)
    /// reflects it immediately instead of waiting for the next reload.
    pub(crate) session_titles: std::collections::HashMap<std::path::PathBuf, String>,
    pub show_conversation: bool,
    pub summary_content: String,
    pub summary_type: Option<SummaryType>,
    pub daily_panel: DailyPanel,
    pub generating_summary: bool,
    pub summary_task: Option<mpsc::Receiver<String>>,
    pub loading: bool,
    pub error: Option<String>,
    pub cache_stats: Option<CacheStats>,
    pub dashboard_panel: DashPanel,
    pub dashboard_scroll: PerPanel<usize>,
    /// Weeks the Activity heatmap looks back from this one. The Activity
    /// detail scrolls by row in `dashboard_scroll`; it draws both onto one date.
    pub activity_weeks_back: usize,
    /// The heatmap scrolled since the detail last drew, so the detail moves
    /// to its week rather than the heatmap to the detail's.
    pub activity_heatmap_moved: bool,
    /// Viewport (edge-triggered) for cursor-bearing dashboard popups
    /// (Projects). Cursor-less panels keep both in
    /// `dashboard_scroll`. Vim `scrolloff` pattern; mirrors MCP server detail.
    pub dashboard_viewport: PerPanel<usize>,
    /// Daily Activity detail popup view toggle: `false` = per-day
    /// bars, `true` = ISO-week aggregation. Toggled
    /// by `w` inside the popup; persisted for the session so reopening keeps
    /// the chosen mode.
    pub activity_view_weekly: bool,
    /// Costs / Daily-Activity detail popups: `false` (default) lists only active
    /// days (`daily_costs`); `true` fills every calendar day from the oldest
    /// active date through today so idle gaps show. Toggled by `z` in the popup.
    pub show_empty_days: bool,
    /// Active section in Tools detail popup: 0=Tools (Built-in + MCP),
    /// 1=Skills, 2=Commands, 3=Subagents. Tools merges Built-in and MCP since
    /// both are tools the assistant calls; Subagents are dispatcher-tier meta-
    /// tools and shown last. Only meaningful when
    /// `dashboard_panel == crate::DashPanel::Ecosystem && show_dashboard_detail`.
    pub tools_detail_section: usize,
    /// MCP servers whose tool breakdown is currently expanded (shown inline below the
    /// server row) in the Tools detail Tools tab (MCP subsection). Retained while
    /// the app is running so re-opening the popup preserves the expand/collapse state.
    pub mcp_expanded_servers: std::collections::HashSet<String>,
    /// Cursor index into the sorted MCP server list in the Tools detail Tools tab.
    /// `j`/`k` move this; `Enter`/`Space` toggles the selected server's expansion.
    pub mcp_selected_server: usize,
    /// Tool index within the currently selected server, when the cursor has descended
    /// into an expanded server's tool rows. `None` = cursor is on the server header
    /// row itself. `Enter`/`Space` toggle expansion only when this is `None`.
    pub mcp_selected_tool: Option<usize>,
    pub search_mode: bool,
    pub search_input: TextInput,
    /// Restored query is "selected" (reverse video): the next typed char /
    /// paste replaces it wholesale. Same semantics as the pane search's
    /// per-pane flag.
    pub search_select_all: bool,
    pub search_results: Vec<search::SearchResult>,
    pub search_selected: usize,
    /// First search result shown; moves only when the cursor leaves view.
    pub search_scroll: usize,
    pub search_task: Option<(mpsc::Receiver<Vec<search::SearchResult>>, String)>,
    pub searching: bool,
    pub search_preview_mode: bool,
    pub search_saved_state: Option<(Tab, usize, usize, bool)>,
    /// A result the cursor was on before a reload rebuilt the list, still
    /// to come back with the content hits.
    pub search_reselect: Option<std::path::PathBuf>,
    /// Persisted query history. ↑/↓ in search mode walks past entries;
    /// Enter (commit) appends the current input.
    pub search_history: crate::search_history::SearchHistory,
    pub mcp_status: Vec<crate::derived::McpServerStatus>,
    /// Installed Skills / Commands / Subagents from
    /// `~/.claude/{skills,commands,agents}/` + enabled plugin paths.
    /// Names bare; plugin entries namespaced `<plugin>:<resource>` to
    /// match `tool_usage` key form. Drives zero-call rows in Tools popup.
    pub configured_resources: crate::infrastructure::ConfiguredResources,
    /// Last-used timestamp per `tool_usage` key (Built-in / Skill / Subagent / MCP tool).
    /// Computed by `compute_tool_last_used` from `daily_groups`. Mirrors the per-server
    /// timestamps in `mcp_status` but at tool granularity, so non-MCP categories can also
    /// surface "last used N days ago" in detail popups.
    pub tool_last_used: std::collections::HashMap<String, chrono::DateTime<chrono::Utc>>,
    pub search_index: Option<Arc<SearchIndex>>,
    pub index_build_task: Option<mpsc::Receiver<Arc<SearchIndex>>>,
    pub ctrl_c_pressed: bool,
    pub last_click_time: Option<std::time::Instant>,
    pub last_click_pos: (u16, u16),
    pub text_selection: Option<(u16, u16, u16, u16)>,
    pub selecting: bool,
    pub mouse_down_pos: Option<(u16, u16)>,
    pub screen_buffer: Option<ratatui::buffer::Buffer>,
    pub updating_session: Option<(usize, usize)>,
    pub updating_task: Option<(mpsc::Receiver<Result<String, String>>, PathBuf)>,
    pub last_data_update: Option<std::time::Instant>,
    /// When the last successful tantivy build/incremental update finished.
    /// Throttles `start_index_build` so an actively-growing session JSONL
    /// doesn't keep the indexing indicator lit on every reload.
    pub last_index_build: Option<std::time::Instant>,
    pub data_reload_task: Option<mpsc::Receiver<ReloadResult>>,
    /// `LoadedData::signature` of the data on screen.
    pub data_signature: u64,
    /// Data arrived while the index build was throttled, so it still lacks it.
    pub index_behind: bool,
    /// Result of the most recent `spawn_clipboard_write`. The main loop
    /// polls this so a failure (no display server, no clipboard daemon)
    /// can overwrite the optimistic "Copied" toast with an error message.
    pub clipboard_task: Option<ClipboardTask>,
    pub data_limit: usize,
    pub animation_frame: usize,
    pub retention_warning: Option<RetentionWarning>,
    pub retention_warning_dismissed: bool,
    /// "Recent conversation" preview for the Session Detail popup: the last few
    /// `(role, one-line text)` messages, loaded once per session in the
    /// background. `None` while loading. `session_detail_recent_for` records
    /// which session's file the result belongs to so switching sessions
    /// reloads and reopening the same one is instant.
    pub session_detail_recent: Option<Vec<(String, String)>>,
    pub session_detail_recent_task: Option<mpsc::Receiver<Vec<(String, String)>>>,
    pub session_detail_recent_for: Option<PathBuf>,
    /// The detail's prompt-cache tail for a session the Live poll does not
    /// cover, read once per transcript mtime rather than every frame.
    pub session_detail_cache: Option<(
        PathBuf,
        Option<std::time::SystemTime>,
        Option<crate::session_state::CacheTail>,
    )>,
    pub insights_panel: InsightsPanel,
    /// How many months the Monthly window sits before the newest; the panel
    /// and its detail popup share it, and each draw clamps it to the history.
    pub insights_months_back: usize,
    /// The first panel a stacked tab shows, per tab. It moves only when the
    /// focused panel would leave the screen, so focus moving between panels
    /// already on screen does not scroll.
    pub stack_start: StackStart,
    pub toast_message: Option<String>,
    pub toast_time: Option<std::time::Instant>,
    /// Painted in the warning color and held longer than a confirmation.
    pub toast_warning: bool,
    pub panes: Vec<ConversationPane>,
    pub active_pane_index: Option<usize>,
    pub session_list_hidden: bool,
    pub layout: LayoutAreas,
    pub period_filter: PeriodFilter,
    pub project_filter: Option<String>,
    pub project_list: Vec<(String, u64, NaiveDate)>,
    /// The project picker's rows, folded on first open after a load.
    pub project_rows: Option<Vec<ProjectRow>>,
    /// The picker's order; kept across opens.
    pub project_popup_sort: ProjectSort,
    /// Pre-computed disambiguated display labels keyed by full project_name.
    /// Built alongside `project_list` so render paths can append a `(parent)`
    /// suffix on basename collision without re-scanning `project_list` per call.
    pub project_labels: std::collections::HashMap<String, String>,
    pub original_daily_groups: Vec<DailyGroup>,
    /// Storage-dir slug → verified real path: the only cd target `claude -r`
    /// can resolve for sessions stored under that dir. Rebuilt on every data
    /// load from transcript witnesses + `~/.claude.json` project keys; the
    /// live poll adds pid-file cwds as further witnesses.
    pub verified_project_paths: std::collections::HashMap<String, PathBuf>,
    pub original_daily_costs: Vec<(NaiveDate, f64)>,
    pub original_stats: Stats,
    pub original_total_cost: f64,
    pub original_model_costs: Vec<(String, f64)>,
    pub original_aggregated_model_tokens: std::collections::HashMap<String, TokenStats>,
    /// Sort mode for the Dashboard Projects panel + detail popup. Toggled
    /// with `s` while the Projects panel is focused. Defaults to `Recency`
    /// so currently-active projects sit at the top.
    pub dashboard_projects_sort: RankSort,
    /// Sort mode for the Dashboard Models panel + detail popup. Same toggle
    /// semantics as `dashboard_projects_sort`, scoped to the Models panel.
    pub dashboard_models_sort: RankSort,
    /// First model row the Models detail table shows. Apart from the cursor
    /// (`dashboard_scroll[crate::DashPanel::Models]`): the view moves only when the cursor leaves it.
    pub models_detail_offset: usize,
    /// Sort mode for the Dashboard Ecosystem detail popup — all
    /// tabs' item lists and the MCP server rows. `Recency` ranks by
    /// last-used (default); the magnitude variant ranks by call count.
    pub dashboard_ecosystem_sort: RankSort,
    /// Sort mode for the Dashboard Languages panel + detail popup.
    /// Same toggle semantics as the other rankable panels; `Recency` (default)
    /// ranks by the last day a file of that language/extension was touched.
    pub dashboard_languages_sort: RankSort,
}

/// Row the cursor lands on once a list is rebuilt. Rows are named by `prev` /
/// `next` keys, because a bare position points at whichever row moved into
/// it: the same row if it survived, else the one that sat just below it (just
/// above when it was last), so the cursor stays where the reader was looking.
pub(crate) fn follow_selection<K: PartialEq>(prev: &[K], prev_sel: usize, next: &[K]) -> usize {
    let find = |k: &K| next.iter().position(|n| n == k);
    if let Some(k) = prev.get(prev_sel) {
        if let Some(i) = find(k) {
            return i;
        }
        if let Some(i) = prev[prev_sel + 1..].iter().find_map(&find) {
            return i;
        }
        if let Some(i) = prev[..prev_sel].iter().rev().find_map(&find) {
            return i;
        }
    }
    prev_sel.min(next.len().saturating_sub(1))
}

/// Put `items` back in the order `prev` showed them; items `prev` lacks follow
/// in their own order. The sort is stable, so a refresh that lands while the
/// reader is steering updates each row's contents but not where it sits.
pub(crate) fn hold_order<T, K: PartialEq>(items: &mut [T], prev: &[K], key: impl Fn(&T) -> K) {
    items.sort_by_key(|t| {
        let k = key(t);
        prev.iter().position(|p| *p == k).unwrap_or(usize::MAX)
    });
}

/// How long after the last key or mouse event the Live rows keep their order.
/// Status flips re-sort them every few seconds, which moves the row under the
/// cursor while the reader is reaching for it.
pub(crate) const LIVE_ORDER_HOLD: std::time::Duration = std::time::Duration::from_secs(10);

/// Fold every session's verified cwd into a storage-dir-slug → path map,
/// then let `extra_paths` (`~/.claude.json` project keys) fill dirs whose
/// own transcripts carry no matching cwd (e.g. summary-only files). Every
/// candidate self-verifies: its official slug IS the map key.
pub(crate) fn build_verified_project_paths(
    groups: &[DailyGroup],
    extra_paths: Vec<String>,
) -> std::collections::HashMap<String, PathBuf> {
    let mut map = std::collections::HashMap::new();
    for group in groups {
        for s in &group.sessions {
            if let (Some(cwd), Some(dir)) = (
                &s.verified_cwd,
                s.file_path.parent().and_then(|p| p.file_name()),
            ) && let Some(dir) = dir.to_str()
            {
                map.entry(dir.to_string())
                    .or_insert_with(|| PathBuf::from(cwd));
            }
        }
    }
    for path in extra_paths {
        let slug = crate::infrastructure::live_sessions::official_project_slug(&path);
        map.entry(slug).or_insert_with(|| PathBuf::from(path));
    }
    map
}

/// Whether a transcript's session has a `claude` process on this machine.
pub(crate) enum ProcessState<'a> {
    /// No Live poll has answered recently, so neither claim is safe.
    Unknown,
    NotRunning,
    /// The live process and, once a poll measured it, its process tree.
    Running(
        &'a crate::infrastructure::live_sessions::LiveSession,
        Option<&'a crate::infrastructure::processes::ProcessGroup>,
    ),
}

/// Older than this, the Live list may describe processes long gone or miss
/// new ones; the poll runs every few seconds when healthy.
const LIVE_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

impl AppState {
    /// The live process holding `session_id`, matched on the id its
    /// `~/.claude/sessions/<pid>.json` records.
    pub(crate) fn running_session(
        &self,
        session_id: &str,
    ) -> Option<&crate::infrastructure::live_sessions::LiveSession> {
        self.live_active
            .iter()
            .find(|s| s.is_live && s.session_id == session_id)
    }

    /// Resuming a running session opens a second copy of it, so every view
    /// of a transcript asks here rather than reading `live_active` itself.
    pub(crate) fn process_state(&self, transcript: &std::path::Path) -> ProcessState<'_> {
        if self
            .live_polled_at
            .is_none_or(|t| t.elapsed() > LIVE_STALE_AFTER)
        {
            return ProcessState::Unknown;
        }
        match transcript
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|id| self.running_session(id))
        {
            Some(s) => ProcessState::Running(s, self.live_processes.live.get(&s.session_id)),
            None => ProcessState::NotRunning,
        }
    }

    /// The only cd target `claude -r <id>` can resolve for this transcript:
    /// the real path whose official slug equals the parent dir name. `None`
    /// when no witness verified or the dir is gone — callers say so honestly
    /// instead of guessing (a wrong cd silently fails to find the session).
    pub(crate) fn resume_dir(&self, jsonl_path: &std::path::Path) -> Option<PathBuf> {
        let dir = jsonl_path.parent()?.file_name()?.to_str()?;
        let path = self.verified_project_paths.get(dir)?;
        path.is_dir().then(|| path.clone())
    }

    /// The focused conversation pane, if any.
    pub(crate) fn active_pane_mut(&mut self) -> Option<&mut ConversationPane> {
        self.active_pane_index.and_then(|i| self.panes.get_mut(i))
    }

    /// Show a transient toast. Sets message and timestamp together so a caller
    /// can't leave `toast_time` unset (which would strand the toast on screen).
    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toast_message = Some(msg.into());
        self.toast_time = Some(std::time::Instant::now());
        self.toast_warning = false;
    }

    pub fn toast_warn(&mut self, msg: impl Into<String>) {
        self.toast(msg);
        self.toast_warning = true;
    }

    pub fn show_help(&self) -> bool {
        matches!(self.active_popup, ActivePopup::Help { .. })
    }
    pub(crate) fn help_scroll(&self) -> u16 {
        match &self.active_popup {
            ActivePopup::Help { scroll } => *scroll,
            _ => 0,
        }
    }
    pub(crate) fn project_detail_path(&self) -> &str {
        match &self.active_popup {
            ActivePopup::ProjectDetail { path, .. } => path,
            _ => "",
        }
    }
    pub(crate) fn project_detail_scroll(&self) -> usize {
        match &self.active_popup {
            ActivePopup::ProjectDetail { scroll, .. } => *scroll,
            _ => 0,
        }
    }
    pub(crate) fn set_project_detail_scroll(&mut self, scroll: usize) {
        if let ActivePopup::ProjectDetail { scroll: s, .. } = &mut self.active_popup {
            *s = scroll;
        }
    }
    pub(crate) fn project_detail_cursor(&self) -> usize {
        match &self.active_popup {
            ActivePopup::ProjectDetail { cursor, .. } => *cursor,
            _ => 0,
        }
    }
    pub(crate) fn set_project_detail_cursor(&mut self, cursor: usize) {
        if let ActivePopup::ProjectDetail { cursor: c, .. } = &mut self.active_popup {
            *c = cursor;
        }
    }
    pub(crate) fn project_popup_selected(&self) -> usize {
        match &self.active_popup {
            ActivePopup::ProjectPopup { selected, .. } => *selected,
            _ => 0,
        }
    }
    pub(crate) fn set_project_popup_selected(&mut self, selected: usize) {
        if let ActivePopup::ProjectPopup { selected: s, .. } = &mut self.active_popup {
            *s = selected;
        }
    }
    pub(crate) fn project_popup_scroll(&self) -> usize {
        match &self.active_popup {
            ActivePopup::ProjectPopup { scroll, .. } => *scroll,
            _ => 0,
        }
    }
    pub(crate) fn set_project_popup_scroll(&mut self, scroll: usize) {
        if let ActivePopup::ProjectPopup { scroll: s, .. } = &mut self.active_popup {
            *s = scroll;
        }
    }
    pub(crate) fn project_popup_query(&self) -> &str {
        match &self.active_popup {
            ActivePopup::ProjectPopup { query, .. } => &query.text,
            _ => "",
        }
    }
    pub(crate) fn project_popup_query_mut(&mut self) -> Option<&mut TextInput> {
        match &mut self.active_popup {
            ActivePopup::ProjectPopup { query, .. } => Some(query),
            _ => None,
        }
    }

    /// The project picker's rows after its query and sort, as indexes into
    /// `project_rows`. Draw, keys, clicks and the wheel all index this one
    /// view, so a row number means the same project on each.
    pub(crate) fn project_popup_view(&mut self) -> Vec<usize> {
        if self.project_rows.is_none() {
            self.project_rows = Some(build_project_rows(&self.original_daily_groups));
        }
        let query = self.project_popup_query().to_lowercase();
        let rows = self.project_rows.as_deref().unwrap_or_default();
        let mut view: Vec<usize> = (0..rows.len())
            .filter(|&i| {
                query.is_empty()
                    || rows[i].name.to_lowercase().contains(&query)
                    || self
                        .project_label(&rows[i].name)
                        .to_lowercase()
                        .contains(&query)
            })
            .collect();
        let sort = self.project_popup_sort;
        view.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            let key = match sort {
                ProjectSort::Recent => b.last.cmp(&a.last),
                ProjectSort::Tokens => b.work_tokens.cmp(&a.work_tokens),
                ProjectSort::Cost => b.cost.total_cmp(&a.cost),
                ProjectSort::Sessions => b.sessions.cmp(&a.sessions),
            };
            key.then_with(|| a.name.cmp(&b.name))
        });
        view
    }
    pub(crate) fn summary_scroll(&self) -> usize {
        match &self.active_popup {
            ActivePopup::Summary { scroll } => *scroll,
            _ => 0,
        }
    }
    pub(crate) fn set_summary_scroll(&mut self, scroll: usize) {
        if let ActivePopup::Summary { scroll: s } = &mut self.active_popup {
            *s = scroll;
        }
    }
    pub(crate) fn insights_detail_scroll(&self) -> usize {
        match &self.active_popup {
            ActivePopup::InsightsDetail { scroll } => *scroll,
            _ => 0,
        }
    }
    pub(crate) fn set_insights_detail_scroll(&mut self, scroll: usize) {
        if let ActivePopup::InsightsDetail { scroll: s } = &mut self.active_popup {
            *s = scroll;
        }
    }
    pub(crate) fn day_activity_scroll(&self) -> usize {
        match &self.active_popup {
            ActivePopup::DayActivity { scroll, .. } => *scroll,
            _ => 0,
        }
    }
    pub(crate) fn set_day_activity_scroll(&mut self, scroll: usize) {
        if let ActivePopup::DayActivity { scroll: s, .. } = &mut self.active_popup {
            *s = scroll;
        }
    }
    pub(crate) fn daily_breakdown_scroll(&self) -> usize {
        match &self.active_popup {
            ActivePopup::DailyBreakdown { scroll } => *scroll,
            _ => 0,
        }
    }
    pub(crate) fn set_daily_breakdown_scroll(&mut self, scroll: usize) {
        if let ActivePopup::DailyBreakdown { scroll: s } = &mut self.active_popup {
            *s = scroll;
        }
    }
    pub(crate) fn day_activity_cursor(&self) -> usize {
        match &self.active_popup {
            ActivePopup::DayActivity { cursor, .. } => *cursor,
            _ => 0,
        }
    }
    pub(crate) fn set_day_activity_cursor(&mut self, cursor: usize) {
        if let ActivePopup::DayActivity { cursor: c, .. } = &mut self.active_popup {
            *c = cursor;
        }
    }
    pub(crate) fn filter_popup_selected(&self) -> usize {
        match &self.active_popup {
            ActivePopup::FilterPopup { selected, .. } => *selected,
            _ => 0,
        }
    }
    pub(crate) fn set_filter_popup_selected(&mut self, selected: usize) {
        if let ActivePopup::FilterPopup { selected: s, .. } = &mut self.active_popup {
            *s = selected;
        }
    }
    pub(crate) fn filter_input_mode(&self) -> bool {
        matches!(
            self.active_popup,
            ActivePopup::FilterPopup {
                input_mode: true,
                ..
            }
        )
    }
    pub(crate) fn set_filter_input_mode(&mut self, mode: bool) {
        if let ActivePopup::FilterPopup { input_mode, .. } = &mut self.active_popup {
            *input_mode = mode;
        }
    }
    pub(crate) fn filter_input(&self) -> Option<&TextInput> {
        match &self.active_popup {
            ActivePopup::FilterPopup { input, .. } => Some(input),
            _ => None,
        }
    }
    pub(crate) fn filter_input_mut(&mut self) -> Option<&mut TextInput> {
        match &mut self.active_popup {
            ActivePopup::FilterPopup { input, .. } => Some(input),
            _ => None,
        }
    }
    pub(crate) fn filter_input_error(&self) -> bool {
        matches!(
            self.active_popup,
            ActivePopup::FilterPopup {
                input_error: true,
                ..
            }
        )
    }
    pub(crate) fn set_filter_input_error(&mut self, error: bool) {
        if let ActivePopup::FilterPopup { input_error, .. } = &mut self.active_popup {
            *input_error = error;
        }
    }
    pub(crate) fn title_input(&self) -> Option<&TextInput> {
        match &self.active_popup {
            ActivePopup::TitleEdit { input, .. } => Some(input),
            _ => None,
        }
    }
    pub(crate) fn set_help_scroll(&mut self, scroll: u16) {
        if let ActivePopup::Help { scroll: s } = &mut self.active_popup {
            *s = scroll;
        }
    }
    pub fn show_project_detail(&self) -> bool {
        matches!(self.active_popup, ActivePopup::ProjectDetail { .. })
    }
    pub fn show_summary(&self) -> bool {
        matches!(self.active_popup, ActivePopup::Summary { .. })
    }
    pub fn show_detail(&self) -> bool {
        matches!(self.active_popup, ActivePopup::Detail(_))
    }
    /// Closes the session detail, back to the Activity popup it came from.
    pub(crate) fn close_detail(&mut self) {
        self.active_popup = match std::mem::take(&mut self.active_popup) {
            ActivePopup::Detail(DetailPopup {
                back: Some(back), ..
            }) => {
                self.reopen(back);
                return;
            }
            _ => ActivePopup::None,
        };
    }

    /// Reopen the popup a session was opened from, on the day it showed.
    pub(crate) fn reopen(&mut self, back: DetailBack) {
        self.active_popup = match back {
            DetailBack::DayActivity {
                date,
                scroll,
                cursor,
            } => {
                let Some(day) = self.daily_groups.iter().position(|g| g.date == date) else {
                    self.active_popup = ActivePopup::None;
                    return;
                };
                if self.selected_day != day {
                    self.selected_day = day;
                    self.selected_session = 0;
                }
                ActivePopup::DayActivity { scroll, cursor }
            }
            DetailBack::ProjectDetail {
                path,
                scroll,
                cursor,
            } => ActivePopup::ProjectDetail {
                path,
                scroll,
                cursor,
            },
        };
    }
    /// Shows `tab`, closing any popup open over the one it leaves.
    pub(crate) fn switch_tab(&mut self, tab: Tab) {
        // Reads `show_summary()`, so it runs before the popup is cleared.
        if self.show_summary() || self.generating_summary {
            self.clear_summary();
        }
        self.active_popup = ActivePopup::None;
        self.tab = tab;
    }
    pub(crate) fn detail_popup(&self) -> Option<&DetailPopup> {
        match &self.active_popup {
            ActivePopup::Detail(d) => Some(d),
            _ => None,
        }
    }
    pub(crate) fn session_detail_scroll(&self) -> usize {
        self.detail_popup().map_or(0, |d| d.scroll)
    }
    pub(crate) fn set_session_detail_scroll(&mut self, scroll: usize) {
        if let ActivePopup::Detail(d) = &mut self.active_popup {
            d.scroll = scroll;
        }
    }
    pub fn show_dashboard_detail(&self) -> bool {
        matches!(self.active_popup, ActivePopup::DashboardDetail)
    }
    pub fn show_insights_detail(&self) -> bool {
        matches!(self.active_popup, ActivePopup::InsightsDetail { .. })
    }
    pub fn show_day_activity(&self) -> bool {
        matches!(self.active_popup, ActivePopup::DayActivity { .. })
    }
    pub fn show_daily_breakdown(&self) -> bool {
        matches!(self.active_popup, ActivePopup::DailyBreakdown { .. })
    }
    pub fn show_filter_popup(&self) -> bool {
        matches!(self.active_popup, ActivePopup::FilterPopup { .. })
    }

    pub fn show_title_edit(&self) -> bool {
        matches!(self.active_popup, ActivePopup::TitleEdit { .. })
    }

    /// Update the one cached title so a rename shows on every surface at once.
    pub(crate) fn set_session_title(&mut self, path: &std::path::Path, title: &str) {
        self.session_titles
            .insert(path.to_path_buf(), title.to_string());
    }

    /// Single focus-resolution point for text entry: the field receiving typed/
    /// pasted chars plus its kind. Priority mirrors key dispatch — blocking
    /// popup over inline search over pane search. A new text field needs one arm
    /// here, else paste routing (which reads this) silently drops it.
    pub(crate) fn active_text_input(&mut self) -> Option<(&mut TextInput, InputKind)> {
        // Two phases (decide the kind read-only, then borrow the one field)
        // because two popup variants own their inputs — chained `if let
        // &mut` arms would hold overlapping mutable borrows.
        let kind = if matches!(self.active_popup, ActivePopup::TitleEdit { .. }) {
            InputKind::Title
        } else if matches!(self.active_popup, ActivePopup::ProjectPopup { .. }) {
            InputKind::Project
        } else if self.search_mode {
            InputKind::Search
        } else if self.filter_input_mode() {
            InputKind::Filter
        } else if let Some(idx) = self.active_pane_index
            && self.panes.get(idx).is_some_and(|p| p.search_mode)
        {
            InputKind::PaneSearch
        } else {
            return None;
        };
        match kind {
            InputKind::Title => match &mut self.active_popup {
                ActivePopup::TitleEdit { input, .. } => Some((input, InputKind::Title)),
                _ => None,
            },
            InputKind::Search => Some((&mut self.search_input, InputKind::Search)),
            InputKind::Project => self
                .project_popup_query_mut()
                .map(|i| (i, InputKind::Project)),
            InputKind::Filter => self.filter_input_mut().map(|i| (i, InputKind::Filter)),
            InputKind::PaneSearch => {
                let idx = self.active_pane_index?;
                self.panes
                    .get_mut(idx)
                    .map(|p| (&mut p.search_input, InputKind::PaneSearch))
            }
        }
    }

    pub fn show_project_popup(&self) -> bool {
        matches!(self.active_popup, ActivePopup::ProjectPopup { .. })
    }

    /// When the view's MCP servers are judged stale; see `stale_reference`.
    pub(crate) fn stale_reference(&self) -> chrono::DateTime<chrono::Utc> {
        crate::derived::stale_reference(self.period_filter.date_range().1)
    }

    /// Single source of truth for "active days" — calendar days with at
    /// least one billable-token session. Matches the Costs panel ratio
    /// and the Overview headline so all surfaces agree.
    pub(crate) fn active_days(&self) -> usize {
        self.daily_costs.len()
    }

    /// The view's last day: a past period ends before `today`, and averages
    /// and trend windows that ran on to today would count days it excludes.
    pub(crate) fn view_end(&self, today: chrono::NaiveDate) -> chrono::NaiveDate {
        self.period_filter
            .date_range()
            .1
            .map_or(today, |end| end.min(today))
    }

    /// Whether `date` lies in the view. A day outside it is not an idle day:
    /// averaging it in as zero sinks every figure taken across it.
    pub(crate) fn view_covers(&self, date: NaiveDate, today: NaiveDate) -> bool {
        let start = self.period_filter.date_range().0;
        start.is_none_or(|s| date >= s) && date <= self.view_end(today)
    }

    /// Whether any day of `month_start`'s month lies in the view.
    pub(crate) fn view_overlaps_month(&self, month_start: NaiveDate) -> bool {
        use chrono::Datelike;
        let (start, end) = self.period_filter.date_range();
        let month_end = month_start
            .with_day(crate::aggregator::days_in_month(month_start))
            .unwrap_or(month_start);
        start.is_none_or(|s| month_end >= s) && end.is_none_or(|e| month_start <= e)
    }

    /// Whether the view holds today's month from its first day through today,
    /// which a running month total and its forecast both assume.
    pub(crate) fn view_covers_month_to_date(&self, today: NaiveDate) -> bool {
        use chrono::Datelike;
        let first = today.with_day(1).unwrap_or(today);
        self.view_covers(first, today) && self.view_covers(today, today)
    }

    /// The view's first active day, where every average and trend starts:
    /// the time before it is not idle time.
    pub(crate) fn first_active_day(&self) -> Option<NaiveDate> {
        self.daily_groups.iter().map(|g| g.date).min()
    }

    /// Days from the view's first active day through its last, idle days
    /// included: the divisor every per-day average uses.
    pub(crate) fn calendar_days(&self, today: chrono::NaiveDate) -> usize {
        let end = self.view_end(today);
        self.first_active_day()
            .map_or(1, |first| (end - first).num_days().max(0) as usize + 1)
    }

    /// Sort a `(name, ProjectStats)` vec in place to match the Projects
    /// panel order. The panel draw, the detail popup draw, the keyboard
    /// Enter handler, and the mouse double-click handler all call this so
    /// they index into the same list — independent copies of this
    /// comparator drifted apart between surfaces in prior versions.
    pub(crate) fn sort_projects(
        &self,
        projects: &mut [(&String, &crate::aggregator::ProjectStats)],
    ) {
        match self.dashboard_projects_sort {
            RankSort::Tokens => {
                projects.sort_by(|a, b| {
                    b.1.work_tokens
                        .cmp(&a.1.work_tokens)
                        .then_with(|| a.0.cmp(b.0))
                });
            }
            RankSort::Recency => {
                // Build the name → last-date map once (mirrors sort_models)
                // so the comparator is O(1) per probe instead of scanning
                // `project_list` on every comparison.
                let last_date: std::collections::HashMap<&str, chrono::NaiveDate> = self
                    .project_list
                    .iter()
                    .map(|(n, _, d)| (n.as_str(), *d))
                    .collect();
                let last_date_for = |name: &str| last_date.get(name).copied();
                projects.sort_by(|a, b| {
                    last_date_for(b.0)
                        .cmp(&last_date_for(a.0))
                        .then_with(|| b.1.work_tokens.cmp(&a.1.work_tokens))
                        .then_with(|| a.0.cmp(b.0))
                });
            }
        }
    }

    /// Map of model display-name → last date a session, or a subagent of
    /// one, used it. Recomputed per call (cheap relative to dashboard render);
    /// shared by the Models panel sort, the detail popup sort, and any
    /// future "when did I last use X" surface.
    pub(crate) fn model_last_used(&self) -> std::collections::HashMap<String, chrono::NaiveDate> {
        let mut out = std::collections::HashMap::new();
        for group in &self.daily_groups {
            for session in &group.sessions {
                for model_name in session.day_tokens_by_model.keys() {
                    let normalized = crate::aggregator::normalize_model_name(model_name);
                    let entry = out.entry(normalized).or_insert(group.date);
                    if group.date > *entry {
                        *entry = group.date;
                    }
                }
            }
        }
        out
    }

    /// Sort a `(name, work_tokens, ...)` vec in place to match the Models
    /// panel order. Mirrors `sort_projects` so the panel draw and the
    /// detail popup line up.
    pub(crate) fn sort_models<T>(&self, models: &mut [(String, u64, T)]) {
        match self.dashboard_models_sort {
            RankSort::Tokens => {
                models.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            }
            RankSort::Recency => {
                let last_used = self.model_last_used();
                let last_date_for = |name: &str| last_used.get(name).copied();
                models.sort_by(|a, b| {
                    last_date_for(&b.0)
                        .cmp(&last_date_for(&a.0))
                        .then_with(|| b.1.cmp(&a.1))
                        .then_with(|| a.0.cmp(&b.0))
                });
            }
        }
    }

    /// Map of language name / raw extension → last date a session, or a subagent of
    /// one, touched it. Languages and extensions live in distinct keyspaces
    /// (`"Rust"` vs `"rs"`), so one map serves both the known-language rows
    /// and the unknown-extension rows of the Languages panel. Mirrors
    /// `model_last_used`.
    pub(crate) fn language_last_used(
        &self,
    ) -> std::collections::HashMap<String, chrono::NaiveDate> {
        let mut out = std::collections::HashMap::new();
        for group in &self.daily_groups {
            for session in &group.sessions {
                for key in session
                    .day_language_usage
                    .keys()
                    .chain(session.day_extension_usage.keys())
                {
                    let entry = out.entry(key.clone()).or_insert(group.date);
                    if group.date > *entry {
                        *entry = group.date;
                    }
                }
            }
        }
        out
    }

    /// Sort the Languages panel rows `(name, count, is_unknown)` in place to
    /// match the active sort mode. Shared by the compact panel and the detail
    /// popup so both surfaces agree on rank.
    pub(crate) fn sort_languages(&self, entries: &mut [(String, usize, bool)]) {
        match self.dashboard_languages_sort {
            RankSort::Tokens => {
                entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            }
            RankSort::Recency => {
                let last_used = self.language_last_used();
                // An unknown extension's row reads `.ext`; its usage is keyed `ext`.
                let last_date_for = |(name, _, unknown): &(String, usize, bool)| {
                    let key = if *unknown {
                        name.trim_start_matches('.')
                    } else {
                        name.as_str()
                    };
                    last_used.get(key).copied()
                };
                entries.sort_by(|a, b| {
                    last_date_for(b)
                        .cmp(&last_date_for(a))
                        .then_with(|| b.1.cmp(&a.1))
                        .then_with(|| a.0.cmp(&b.0))
                });
            }
        }
    }

    /// Construct a fresh `AppState` with everything zero/empty/None except
    /// `loading = true`, `tab = Dashboard`, the persisted pin list, and the
    /// retention warning derived from the user config. `data_limit` is the
    /// CLI `--limit` value carried into the data-load thread.
    pub(crate) fn new_initial(data_limit: usize) -> Self {
        // Freeze the prior run's final alive set BEFORE any poll runs — the
        // first `save_if_changed` would otherwise overwrite the latest
        // snapshot with the current (mostly empty post-reboot) alive set and
        // break restorable recovery. A non-empty latest snapshot also means
        // time-travel history exists (`load_recent` skips empties).
        let prior_run_alive = crate::infrastructure::live_snapshots::latest_snapshot_alive();
        let live_has_snapshot_history = !prior_run_alive.is_empty();
        Self {
            needs_draw: true,
            tab: Tab::Dashboard,
            pins: crate::pins::Pins::load().unwrap_or_else(|_| crate::pins::Pins::empty()),
            conv_list_mode: ConvListMode::Day,
            conv_back: None,
            stats: crate::aggregator::Stats::default(),
            total_cost: 0.0,
            model_costs: Vec::new(),
            aggregated_model_tokens: std::collections::HashMap::new(),
            models_without_pricing: std::collections::HashSet::new(),
            daily_groups: Vec::new(),
            daily_costs: Vec::new(),
            selected_day: 0,
            selected_session: 0,
            active_popup: ActivePopup::None,
            live_active: Vec::new(),
            live_paused: Vec::new(),
            live_selected: 0,
            last_input_at: None,
            live_scroll: 0,
            live_paused_scroll: 0,
            live_has_snapshot_history,
            live_sessions_task: None,
            live_processes: Default::default(),
            process_scanner: None,
            live_last_update: None,
            live_polled_at: None,
            live_cache: LiveCaches::new(),
            prior_run_alive,
            live_view_snapshot_offset: 0,
            live_past_sessions: Vec::new(),
            live_past_snapshot_meta: None,
            live_past_snapshot_total: 0,
            live_cumulative: std::collections::HashMap::new(),
            live_pane_mode: LivePaneMode::Split,
            session_titles: std::collections::HashMap::new(),
            show_conversation: false,
            summary_content: String::new(),
            summary_type: None,
            daily_panel: DailyPanel::Sessions,
            generating_summary: false,
            summary_task: None,
            loading: true,
            error: None,
            cache_stats: None,
            dashboard_panel: DashPanel::Costs,
            dashboard_scroll: PerPanel::default(),
            activity_weeks_back: 0,
            activity_heatmap_moved: false,
            dashboard_viewport: PerPanel::default(),
            activity_view_weekly: false,
            show_empty_days: false,
            tools_detail_section: 0,
            mcp_expanded_servers: std::collections::HashSet::new(),
            mcp_selected_server: 0,
            mcp_selected_tool: None,
            search_mode: false,
            search_input: TextInput::default(),
            search_select_all: false,
            search_results: Vec::new(),
            search_selected: 0,
            search_scroll: 0,
            search_task: None,
            searching: false,
            search_preview_mode: false,
            search_saved_state: None,
            search_reselect: None,
            search_history: crate::search_history::SearchHistory::load(),
            mcp_status: Vec::new(),
            configured_resources: crate::infrastructure::ConfiguredResources::default(),
            tool_last_used: std::collections::HashMap::new(),
            search_index: None,
            index_build_task: None,
            ctrl_c_pressed: false,
            last_click_time: None,
            last_click_pos: (0, 0),
            text_selection: None,
            selecting: false,
            mouse_down_pos: None,
            screen_buffer: None,
            updating_session: None,
            updating_task: None,
            last_data_update: None,
            last_index_build: None,
            data_reload_task: None,
            data_signature: 0,
            index_behind: false,
            clipboard_task: None,
            data_limit,
            animation_frame: 0,
            retention_warning: crate::infrastructure::check_cleanup_period(),
            retention_warning_dismissed: false,
            session_detail_recent: None,
            session_detail_recent_task: None,
            session_detail_recent_for: None,
            session_detail_cache: None,
            insights_panel: InsightsPanel::Metrics,
            insights_months_back: 0,
            stack_start: StackStart::default(),
            toast_message: None,
            toast_time: None,
            toast_warning: false,
            panes: Vec::new(),
            active_pane_index: None,
            session_list_hidden: false,
            layout: LayoutAreas::default(),
            period_filter: PeriodFilter::All,
            project_filter: None,
            project_list: Vec::new(),
            project_rows: None,
            project_popup_sort: ProjectSort::default(),
            project_labels: std::collections::HashMap::new(),
            original_daily_groups: Vec::new(),
            verified_project_paths: std::collections::HashMap::new(),
            original_daily_costs: Vec::new(),
            original_stats: crate::aggregator::Stats::default(),
            original_total_cost: 0.0,
            original_model_costs: Vec::new(),
            original_aggregated_model_tokens: std::collections::HashMap::new(),
            dashboard_projects_sort: RankSort::default(),
            dashboard_models_sort: RankSort::default(),
            models_detail_offset: 0,
            dashboard_ecosystem_sort: RankSort::default(),
            dashboard_languages_sort: RankSort::default(),
        }
    }

    pub(crate) fn clear_summary(&mut self) {
        self.active_popup = crate::ActivePopup::None;
        self.generating_summary = false;
        self.summary_task = None;
        self.summary_content.clear();
        self.summary_type = None;
    }

    pub(crate) fn apply_loaded_data(&mut self, data: LoadedData) {
        self.original_stats = data.stats.clone();
        self.original_total_cost = data.cost;
        self.original_model_costs = data.model_costs.clone();
        self.original_aggregated_model_tokens = data.aggregated_model_tokens.clone();
        self.original_daily_groups = data.daily_groups.clone();
        self.original_daily_costs = data.daily_costs.clone();
        // Rebuild the Live tab's cumulative cache once here (the only place the
        // groups change) so per-frame draws never re-fold every slice.
        self.live_cumulative =
            crate::aggregator::cumulative_owned_by_path(&self.original_daily_groups);
        // Resolve each session's display title from its newest-day slice once —
        // the single source every surface reads (a rename updates just the one
        // entry, so it shows everywhere without a reload).
        self.session_titles = crate::aggregator::meta_by_path(&self.original_daily_groups)
            .into_iter()
            .filter_map(|(p, m)| m.display_title().map(|t| (p.to_path_buf(), t.to_string())))
            .collect();
        self.verified_project_paths = build_verified_project_paths(
            &self.original_daily_groups,
            crate::infrastructure::live_sessions::claude_json_project_paths(),
        );

        self.stats = data.stats;
        self.total_cost = data.cost;
        self.model_costs = data.model_costs;
        self.aggregated_model_tokens = data.aggregated_model_tokens;
        self.models_without_pricing = data.models_without_pricing;
        self.daily_groups = data.daily_groups;
        self.daily_costs = data.daily_costs;
        self.cache_stats = Some(data.cache_stats);
        self.data_signature = data.signature;
        self.last_data_update = Some(std::time::Instant::now());
        self.mcp_status = crate::derived::compute_mcp_status(&self.original_daily_groups);
        self.configured_resources = crate::infrastructure::discover_configured_resources();
        self.tool_last_used = crate::aggregator::compute_tool_last_used(&self.daily_groups);
        self.rebuild_project_list();

        if !matches!(self.period_filter, PeriodFilter::All) || self.project_filter.is_some() {
            self.apply_filter();
        }
    }

    pub fn apply_filter(&mut self) {
        let (start, end) = self.period_filter.date_range();
        let has_period = start.is_some() || end.is_some();
        let has_project = self.project_filter.is_some();
        let has_pinned = matches!(self.period_filter, PeriodFilter::Pinned);

        if !has_period && !has_project && !has_pinned {
            self.daily_groups = self.original_daily_groups.clone();
            self.daily_costs = self.original_daily_costs.clone();
            self.total_cost = self.original_total_cost;
            self.model_costs = self.original_model_costs.clone();
            self.aggregated_model_tokens = self.original_aggregated_model_tokens.clone();
            self.models_without_pricing =
                CostCalculator::global().models_without_pricing(&self.original_stats.model_tokens);
            self.stats = self.original_stats.clone();
        } else {
            let in_range = |date: &NaiveDate| -> bool {
                start.is_none_or(|s| *date >= s) && end.is_none_or(|e| *date <= e)
            };

            let mut groups: Vec<DailyGroup> = if has_pinned {
                self.original_daily_groups
                    .iter()
                    .filter_map(|g| {
                        // A pinned session keeps the subagents it launched, so
                        // its rows and totals carry them as they do unfiltered.
                        let pinned: Vec<_> = g
                            .sessions
                            .iter()
                            .filter(|s| {
                                self.pins.is_pinned(&s.file_path)
                                    || s.parent_path
                                        .as_deref()
                                        .is_some_and(|p| self.pins.is_pinned(p))
                            })
                            .cloned()
                            .collect();
                        if pinned.iter().all(|s| s.is_subagent) {
                            None
                        } else {
                            Some(DailyGroup {
                                date: g.date,
                                sessions: pinned,
                            })
                        }
                    })
                    .collect()
            } else {
                self.original_daily_groups
                    .iter()
                    .filter(|g| in_range(&g.date))
                    .cloned()
                    .collect()
            };

            if let Some(ref project) = self.project_filter {
                groups = groups
                    .into_iter()
                    .filter_map(|mut g| {
                        g.sessions.retain(|s| &s.project_name == project);
                        if g.sessions.is_empty() { None } else { Some(g) }
                    })
                    .collect();
            }
            self.daily_groups = groups;

            // Every figure folds the filtered slices, so a project or pin
            // filter (which keeps only some of a day's sessions) prices only
            // what it kept.
            self.rebuild_filtered_stats();
            let costs = crate::aggregator::cost_summary(&self.daily_groups);
            self.daily_costs = costs.daily;
            self.total_cost = costs.total;
            self.model_costs = costs.by_model;
            let calculator = CostCalculator::global();
            self.aggregated_model_tokens =
                CostCalculator::aggregate_tokens_by_model(&self.stats.model_tokens);
            self.models_without_pricing =
                calculator.models_without_pricing(&self.stats.model_tokens);
        }

        // The view's own calls and last uses; staleness is then judged at the
        // view's end (`stale_reference`), so a past range is not all stale.
        self.mcp_status = crate::derived::compute_mcp_status(&self.daily_groups);
        self.tool_last_used = crate::aggregator::compute_tool_last_used(&self.daily_groups);

        if self.selected_day >= self.daily_groups.len() {
            self.selected_day = self.daily_groups.len().saturating_sub(1);
        }
        // The conversation view's other lists number rows of their own.
        if self.conv_list_mode == ConvListMode::Day
            && let Some(group) = self.daily_groups.get(self.selected_day)
        {
            let session_count = group.user_sessions().count();
            if self.selected_session >= session_count {
                self.selected_session = session_count.saturating_sub(1);
            }
        }
    }

    fn rebuild_filtered_stats(&mut self) {
        self.stats = Stats::from_groups(&self.daily_groups);
    }

    pub(crate) fn rebuild_project_list(&mut self) {
        // All sessions (including subagents) are counted — see the matching
        // rule in `aggregator::stats` where `project_stats` is built. Both
        // surfaces must agree on per-project totals.
        let mut map: std::collections::HashMap<String, (u64, NaiveDate)> =
            std::collections::HashMap::new();
        for group in &self.original_daily_groups {
            for session in &group.sessions {
                let entry = map
                    .entry(session.project_name.clone())
                    .or_insert((0, group.date));
                entry.0 += session.work_tokens();
                if group.date > entry.1 {
                    entry.1 = group.date;
                }
            }
        }
        let mut list: Vec<_> = map
            .into_iter()
            .map(|(name, (tokens, date))| (name, tokens, date))
            .collect();
        // Tiebreaker on name keeps tied-token projects stable across
        // rebuilds; source is a HashMap so unordered tied values would
        // otherwise shuffle.
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        // Pre-compute disambiguated labels: when two projects share a basename,
        // append the parent dir so panels can tell them apart.
        let mut basename_counts: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (name, _, _) in &list {
            *basename_counts
                .entry(crate::text::shorten_project(name))
                .or_insert(0) += 1;
        }
        self.project_labels = list
            .iter()
            .map(|(name, _, _)| {
                let basename = crate::text::shorten_project(name);
                let label = if basename_counts.get(basename).copied().unwrap_or(0) <= 1 {
                    basename.to_string()
                } else {
                    let parent = name
                        .rsplit_once('/')
                        .map_or("", |(p, _)| p)
                        .rsplit('/')
                        .next()
                        .unwrap_or("");
                    if parent.is_empty() {
                        basename.to_string()
                    } else {
                        format!("{basename} ({parent})")
                    }
                };
                (name.clone(), label)
            })
            .collect();

        self.project_list = list;
        self.project_rows = None;
    }

    /// Display label for a project, disambiguated against other projects that
    /// share the same basename. Falls back to `shorten_project` for names not
    /// yet in `project_labels` (e.g. session created mid-frame before reload).
    pub fn project_label(&self, name: &str) -> String {
        self.project_labels
            .get(name)
            .cloned()
            .unwrap_or_else(|| crate::text::shorten_project(name).to_string())
    }
}

#[cfg(test)]
mod filtered_stats_tests {
    use super::*;
    use crate::test_helpers::helpers::{
        make_daily_group, make_session_with_tokens, make_test_app_state,
    };

    // Under a filter, the rebuilt stats must INCLUDE subagent tokens (so the
    // token cards reconcile with the always-subagent-inclusive cost) while the
    // user-facing session COUNT excludes them — matching the unfiltered path.
    #[test]
    fn filtered_rebuild_includes_subagent_tokens_excludes_from_count() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let mut sub = make_session_with_tokens("~/proj", 5000, 2000, "claude-sonnet-4-20250514");
        sub.is_subagent = true;
        let group = make_daily_group(
            date,
            vec![
                make_session_with_tokens("~/proj", 1000, 500, "claude-sonnet-4-20250514"),
                sub,
            ],
        );
        let mut state = make_test_app_state(vec![group]);
        // A Custom range covering the date takes the filtered-rebuild path.
        state.period_filter = PeriodFilter::Custom(date, Some(date));
        state.apply_filter();
        assert_eq!(
            state.stats.total_tokens.input_tokens, 6000,
            "filtered tokens must include the subagent's input"
        );
        assert_eq!(state.stats.total_tokens.output_tokens, 2500);
        assert_eq!(
            state.stats.total_sessions_count, 1,
            "session count must exclude the subagent"
        );
    }

    #[test]
    fn the_pinned_view_keeps_the_subagents_a_pinned_session_launched() {
        let day = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let model = "claude-sonnet-4-20250514";
        let parent = make_session_with_tokens("~/proj", 10, 0, model);
        let mut own_sub = make_session_with_tokens("~/proj", 20, 0, model);
        own_sub.is_subagent = true;
        own_sub.file_path = std::path::PathBuf::from("/tmp/test/own-sub.jsonl");
        own_sub.parent_path = Some(parent.file_path.clone());
        let mut other_sub = own_sub.clone();
        other_sub.file_path = std::path::PathBuf::from("/tmp/test/other-sub.jsonl");
        other_sub.parent_path = Some(std::path::PathBuf::from("/tmp/test/unpinned.jsonl"));
        let mut state = make_test_app_state(vec![make_daily_group(
            day,
            vec![parent.clone(), own_sub, other_sub],
        )]);
        state.pins.toggle(&parent.file_path);
        state.period_filter = PeriodFilter::Pinned;
        state.apply_filter();
        let kept: Vec<_> = state.daily_groups[0]
            .sessions
            .iter()
            .map(|s| s.file_path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(kept.iter().any(|p| p.ends_with("own-sub.jsonl")));
        assert_eq!(
            state.daily_groups[0]
                .subagent_spend(&parent.file_path)
                .work_tokens,
            20
        );
    }

    #[test]
    fn a_filtered_view_counts_its_own_tool_results_and_cache_tokens() {
        let day = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let model = "claude-sonnet-4-20250514";
        let mut kept = make_session_with_tokens("~/proj", 10, 0, model);
        kept.day_tool_successes = 3;
        kept.day_tool_errors = 1;
        if let Some(t) = kept.day_tokens_by_model.get_mut(model) {
            t.cache_read_tokens = 90;
        }
        let mut dropped = make_session_with_tokens("~/proj", 10, 0, model);
        dropped.day_tool_errors = 50;
        let older = day - chrono::Duration::days(5);
        let mut state = make_test_app_state(vec![
            make_daily_group(day, vec![kept]),
            make_daily_group(older, vec![dropped]),
        ]);
        state.original_stats.tool_error_count = 999;
        state.period_filter = PeriodFilter::Custom(day, Some(day));
        state.apply_filter();
        assert_eq!(
            (state.stats.tool_success_count, state.stats.tool_error_count),
            (3, 1),
            "the view's own results, not the unfiltered totals"
        );
        assert_eq!(
            state.stats.project_stats["~/proj"].tokens, 100,
            "cache counts"
        );
    }

    #[test]
    fn filtered_rebuild_counts_a_projects_distinct_user_sessions() {
        let day = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let model = "claude-sonnet-4-20250514";
        let user = make_session_with_tokens("~/proj", 10, 0, model);
        let mut sub = make_session_with_tokens("~/proj", 10, 0, model);
        sub.is_subagent = true;
        sub.file_path = std::path::PathBuf::from("/tmp/test/sub.jsonl");
        // The same user session on two days is still one session.
        let groups = vec![
            make_daily_group(day, vec![user.clone(), sub]),
            make_daily_group(day - chrono::Duration::days(1), vec![user]),
        ];
        let mut state = make_test_app_state(groups);
        state.period_filter = PeriodFilter::Custom(day - chrono::Duration::days(1), Some(day));
        state.apply_filter();
        let p = &state.stats.project_stats["~/proj"];
        assert_eq!(p.sessions, 1);
        assert_eq!(p.work_tokens, 30);
    }

    // A filtered view counts a tool's sessions as user sessions, crediting a
    // subagent's use to its parent — never `N calls · 0 ses`, never above the
    // view's session count.
    #[test]
    fn filtered_rebuild_credits_a_subagents_tools_to_its_parent_session() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let model = "claude-sonnet-4-20250514";
        let mut user = make_session_with_tokens("~/proj", 1, 1, model);
        user.day_tool_usage.insert("Read".to_string(), 3);
        let mut sub = make_session_with_tokens("~/proj", 1, 1, model);
        sub.is_subagent = true;
        sub.file_path = std::path::PathBuf::from("/tmp/test/sub.jsonl");
        sub.parent_path = Some(user.file_path.clone());
        sub.day_tool_usage.insert("Read".to_string(), 2);
        sub.day_tool_usage.insert("Grep".to_string(), 1);
        let mut state = make_test_app_state(vec![make_daily_group(date, vec![user, sub])]);
        state.period_filter = PeriodFilter::Custom(date, Some(date));
        state.apply_filter();
        assert_eq!(state.stats.tool_sessions.get("Read"), Some(&1));
        assert_eq!(
            state.stats.tool_sessions.get("Grep"),
            Some(&1),
            "subagent-only tool"
        );
        assert_eq!(state.stats.tool_usage.get("Read"), Some(&5));
    }

    // Under a filter, a server's calls are the view's own calls.
    #[test]
    fn a_filtered_view_counts_mcp_calls_in_its_own_range() {
        let today = chrono::Local::now().date_naive();
        let old = today - chrono::Duration::days(60);
        let call = |date, n| {
            let mut s = make_session_with_tokens("~/proj", 1, 1, "claude-sonnet-4");
            s.file_path = std::path::PathBuf::from(format!("/tmp/test/{date}.jsonl"));
            s.day_tool_usage
                .insert("mcp__server1__action".to_string(), n);
            make_daily_group(date, vec![s])
        };
        let mut state = make_test_app_state(vec![call(today, 2), call(old, 5)]);
        state.period_filter = PeriodFilter::Custom(today, Some(today));
        state.apply_filter();
        let s = state
            .mcp_status
            .iter()
            .find(|s| s.name == "server1")
            .unwrap();
        assert_eq!(s.total_calls, 2);
    }

    // The per-model fold must carry the 5m/1h cache split — calculate_cost
    // prices ONLY those two fields (no fallback to the flat total), so a
    // hand-rolled fold that drops them zeroes the cache-write cost for
    // every model. Pins the rebuild path at its bug site.
    #[test]
    fn filtered_rebuild_keeps_per_model_cache_ttl_split() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(); // lint-ok: date-literal
        let model = "claude-sonnet-4-20250514";
        let mut s = make_session_with_tokens("~/proj", 1000, 500, model);
        {
            let ts = s.day_tokens_by_model.get_mut(model).unwrap();
            ts.cache_creation_tokens = 300;
            ts.cache_creation_5m_tokens = 200;
            ts.cache_creation_1h_tokens = 100;
            ts.cache_read_tokens = 50;
        }
        let mut state = make_test_app_state(vec![make_daily_group(date, vec![s])]);
        state.period_filter = PeriodFilter::Custom(date, Some(date));
        state.apply_filter();
        let folded = &state.stats.model_tokens[model];
        assert_eq!(folded.cache_creation_5m_tokens, 200, "5m split dropped");
        assert_eq!(folded.cache_creation_1h_tokens, 100, "1h split dropped");
        assert_eq!(folded.cache_creation_tokens, 300);
        assert_eq!(folded.cache_read_tokens, 50);
    }

    #[test]
    fn sort_languages_defaults_to_recency_then_toggles_to_tokens() {
        // "Rust" was touched on the older day with many hits; "Python" on the
        // newer day with few. Recency (the default) must float Python despite
        // its lower count; toggling to Tokens flips to Rust.
        let older = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(); // lint-ok: date-literal
        let newer = NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(); // lint-ok: date-literal
        let mut s_old = make_session_with_tokens("~/p", 1, 1, "claude-sonnet-4-20250514");
        s_old.day_language_usage.insert("Rust".to_string(), 100);
        let mut s_new = make_session_with_tokens("~/p", 1, 1, "claude-sonnet-4-20250514");
        s_new.day_language_usage.insert("Python".to_string(), 5);
        let mut state = make_test_app_state(vec![
            make_daily_group(older, vec![s_old]),
            make_daily_group(newer, vec![s_new]),
        ]);

        assert_eq!(state.dashboard_languages_sort, RankSort::Recency);
        let mut entries = vec![
            ("Rust".to_string(), 100usize, false),
            ("Python".to_string(), 5usize, false),
        ];
        state.sort_languages(&mut entries);
        assert_eq!(
            entries[0].0, "Python",
            "recency ranks the more recently used language first"
        );

        state.dashboard_languages_sort = RankSort::Tokens;
        state.sort_languages(&mut entries);
        assert_eq!(
            entries[0].0, "Rust",
            "tokens ranks the higher-count language first"
        );
    }
}

#[cfg(test)]
mod input_routing_tests {
    use super::*;
    use crate::test_helpers::helpers::make_test_app_state;

    #[test]
    fn filter_char_policy_keeps_only_date_shape() {
        for c in ['0', '9', '-', '.'] {
            assert_eq!(InputKind::Filter.sanitize_input_char(c), Some(c), "{c:?}");
        }
        for c in ['a', 'f', '/', ' ', '\n'] {
            assert_eq!(InputKind::Filter.sanitize_input_char(c), None, "{c:?}");
        }
    }

    #[test]
    fn title_char_policy_folds_control_to_space() {
        assert_eq!(InputKind::Title.sanitize_input_char('\n'), Some(' '));
        assert_eq!(InputKind::Title.sanitize_input_char('\t'), Some(' '));
        assert_eq!(InputKind::Title.sanitize_input_char('x'), Some('x'));
    }

    #[test]
    fn search_char_policy_drops_control_keeps_text() {
        assert_eq!(InputKind::Search.sanitize_input_char('\n'), None);
        assert_eq!(InputKind::Search.sanitize_input_char('a'), Some('a'));
        assert_eq!(InputKind::PaneSearch.sanitize_input_char('\r'), None);
    }

    #[test]
    fn active_text_input_priority_title_over_search() {
        // A blocking popup outranks the inline search bar, so paste while the
        // title editor is open must not leak into the search field.
        let mut state = make_test_app_state(Vec::new());
        state.search_mode = true;
        state.active_popup = ActivePopup::TitleEdit {
            input: TextInput::default(),
            path: std::path::PathBuf::from("/tmp/x.jsonl"),
            return_to: crate::TitleEditReturn::Root,
        };
        assert_eq!(
            state.active_text_input().map(|(_, k)| k),
            Some(InputKind::Title)
        );
    }

    #[test]
    fn active_text_input_none_when_no_field_focused() {
        let mut state = make_test_app_state(Vec::new());
        assert!(state.active_text_input().is_none());
        state.active_popup = ActivePopup::FilterPopup {
            selected: 0,
            input_mode: true,
            input: TextInput::default(),
            input_error: false,
        };
        assert_eq!(
            state.active_text_input().map(|(_, k)| k),
            Some(InputKind::Filter)
        );
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn the_cursor_stays_on_its_row_when_the_list_reorders() {
        let prev = ["a", "b", "c", "d"];
        // `c` moved to the top; the cursor was on it.
        assert_eq!(follow_selection(&prev, 2, &["c", "a", "b", "d"]), 0);
    }

    #[test]
    fn a_vanished_row_hands_the_cursor_to_the_row_below_it() {
        let prev = ["a", "b", "c", "d"];
        assert_eq!(
            follow_selection(&prev, 1, &["d", "a", "c"]),
            2,
            "the row below b is c"
        );
        // The last row gone: the one above takes over.
        assert_eq!(follow_selection(&prev, 3, &["a", "b", "c"]), 2);
        assert_eq!(
            follow_selection(&prev, 1, &[] as &[&str]),
            0,
            "an empty list"
        );
    }

    #[test]
    fn held_order_keeps_known_rows_in_place_and_appends_new_ones() {
        let mut next = vec!["d", "new", "b", "a"];
        hold_order(&mut next, &["a", "b", "c", "d"], |s| *s);
        assert_eq!(next, vec!["a", "b", "d", "new"]);
    }
}

#[cfg(test)]
mod dash_panel_tests {
    use super::DashPanel;

    // h / l walk every panel once in each direction and wrap at both ends.
    #[test]
    fn stepping_visits_every_panel_and_wraps() {
        let mut forward = vec![DashPanel::Costs];
        for _ in 1..DashPanel::ALL.len() {
            forward.push(forward.last().unwrap().step(true));
        }
        assert_eq!(forward, DashPanel::ALL);
        assert_eq!(DashPanel::Hourly.step(true), DashPanel::Costs);
        assert_eq!(DashPanel::Costs.step(false), DashPanel::Hourly);
        for p in DashPanel::ALL {
            assert_eq!(p.step(true).step(false), p, "{p:?}");
        }
    }
}

/// A clipboard write in flight. The text rides along so a failed write can be
/// resent through the terminal ([`osc52`]) from the main thread.
pub struct ClipboardTask {
    pub(crate) rx: mpsc::Receiver<Result<(), String>>,
    pub(crate) text: String,
}

pub(crate) fn has_blocking_popup(state: &AppState) -> bool {
    use crate::ActivePopup::{
        DailyBreakdown, DashboardDetail, DayActivity, Detail, FilterPopup, Help, InsightsDetail,
        None, ProjectDetail, ProjectPopup, Summary, TitleEdit,
    };
    // Exhaustive so a new ActivePopup variant forces a blocking/non-blocking
    // decision here. FilterPopup / ProjectPopup are non-blocking (clicks fall
    // through to the underlying tab); the detail/help overlays and the modal
    // title editor block.
    match &state.active_popup {
        Help { .. }
        | ProjectDetail { .. }
        | Summary { .. }
        | Detail { .. }
        | DashboardDetail
        | InsightsDetail { .. }
        | DayActivity { .. }
        | DailyBreakdown { .. }
        | TitleEdit { .. } => true,
        None | FilterPopup { .. } | ProjectPopup { .. } => false,
    }
}
