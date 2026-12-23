use std::io::IsTerminal;

use clap::Parser;

use crate::aggregator::{CostCalculator, DailyGrouper};
use crate::infrastructure::FileDiscovery;

// ANSI escape sequences. Emitted only when stdout is a TTY so pipes (e.g.
// `ccsight --daily | column -t`) stay clean. Cost tier coloring mirrors
// the TUI's `cost_color` tier scale (5-tier scale, same boundaries) so the daily $
// reads the same in CLI and TUI.
const C_RESET: &str = "\x1b[0m";
const C_BOLD: &str = "\x1b[1m";
const C_DIM: &str = "\x1b[2m";
const C_CYAN: &str = "\x1b[36m";
const C_GREEN: &str = "\x1b[32m"; // SUCCESS — lowest cost tier
const C_YELLOW: &str = "\x1b[33m"; // WARNING
const C_BR_RED: &str = "\x1b[91m"; // ERROR
const C_RED: &str = "\x1b[31m"; // DANGER
const C_BR_MAGENTA: &str = "\x1b[95m"; // CRITICAL — highest tier

/// CLI mirror of the TUI's `cost_color` tier scale. Boundaries and tier-to-color mapping
/// must stay in lockstep with the TUI — when the TUI rebalances tiers,
/// update both. Tiers from low to high spend: SUCCESS / WARNING / ERROR
/// / DANGER / CRITICAL.
fn cost_color(amount: f64) -> &'static str {
    let c = amount.max(0.0);
    if c > 300.0 {
        C_BR_MAGENTA
    } else if c > 100.0 {
        C_RED
    } else if c > 60.0 {
        C_BR_RED
    } else if c > 20.0 {
        C_YELLOW
    } else {
        C_GREEN
    }
}

/// The day groups over `limit` files, or `None` after saying why there are
/// none. `report_empty` prints the no-files notice a table wants; `--json`
/// prints its empty document instead.
fn load_groups(limit: usize, report_empty: bool) -> Option<Vec<crate::aggregator::DailyGroup>> {
    let files = match FileDiscovery::find_jsonl_files_with_limit(limit) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Error finding files: {e}");
            return None;
        }
    };
    if report_empty && files.is_empty() {
        println!("No session files found");
        return None;
    }
    let mut cache = crate::infrastructure::Cache::load().ok();
    Some(DailyGrouper::group_by_date_with_shared_cache(
        &files, &mut cache,
    ))
}

fn day_label(d: chrono::NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub fn show_daily_costs(limit: usize) {
    let Some(groups) = load_groups(limit, true) else {
        return;
    };
    print_bucket_rows(aggregate_buckets(&groups, day_label), "Date", 12);
}

/// One table / JSON row: a day, an ISO week or a month.
#[derive(Debug, Clone, Default)]
struct Bucket {
    label: String,
    input: u64,
    output: u64,
    cache_write: u64,
    cache_read: u64,
    cost: f64,
    /// A model in this bucket has no known price, so `cost` is a floor.
    unpriced: bool,
}

impl Bucket {
    fn is_empty(&self) -> bool {
        self.input == 0 && self.output == 0 && self.cache_write == 0 && self.cache_read == 0
    }

    /// Every token the bucket's requests carried, cache included: the figure
    /// other usage totals are matched against.
    fn total(&self) -> u64 {
        self.input + self.output + self.cache_write + self.cache_read
    }

    fn add(&mut self, other: &Bucket) {
        self.input += other.input;
        self.output += other.output;
        self.cache_write += other.cache_write;
        self.cache_read += other.cache_read;
        self.cost += other.cost;
        self.unpriced |= other.unpriced;
    }
}

fn cost_cell(cost: f64, unpriced: bool) -> String {
    let mark = if unpriced { "*" } else { "" };
    format!("{}{mark}", crate::text::format_cost(cost, 2))
}

/// Aggregate `daily_groups` into buckets keyed by a label string (e.g. ISO
/// week or year-month), in label order for chronological output.
fn aggregate_buckets<F>(daily_groups: &[crate::aggregator::DailyGroup], label: F) -> Vec<Bucket>
where
    F: Fn(chrono::NaiveDate) -> String,
{
    use std::collections::BTreeMap;
    let calculator = CostCalculator::global();
    let mut acc: BTreeMap<String, Bucket> = BTreeMap::new();
    for group in daily_groups {
        let key = label(group.date);
        let entry = acc.entry(key.clone()).or_insert_with(|| Bucket {
            label: key,
            ..Bucket::default()
        });
        for session in &group.sessions {
            let t = session.day_token_total();
            entry.add(&Bucket {
                input: t.input_tokens,
                output: t.output_tokens,
                cache_write: t.cache_creation_tokens,
                cache_read: t.cache_read_tokens,
                cost: session.cost(calculator),
                unpriced: session.has_unpriced_model(calculator),
                ..Bucket::default()
            });
        }
    }
    acc.into_values().collect()
}

fn print_bucket_rows(rows: Vec<Bucket>, label_header: &str, label_w: usize) {
    let is_tty = std::io::stdout().is_terminal();
    let use_color = color_allowed(is_tty, std::env::var_os("NO_COLOR").as_deref());
    let _ = write_bucket_rows(
        &mut std::io::stdout().lock(),
        &rows,
        label_header,
        label_w,
        is_tty,
        use_color,
    );
}

/// no-color.org: a set, non-empty `NO_COLOR` turns colour off; an empty one
/// does not.
fn color_allowed(is_tty: bool, no_color: Option<&std::ffi::OsStr>) -> bool {
    is_tty && no_color.is_none_or(std::ffi::OsStr::is_empty)
}

fn write_bucket_rows(
    out: &mut impl std::io::Write,
    rows: &[Bucket],
    label_header: &str,
    label_w: usize,
    is_tty: bool,
    use_color: bool,
) -> std::io::Result<()> {
    let c = |code: &'static str| -> &'static str { if use_color { code } else { "" } };
    let fmt = |n: u64| {
        if is_tty {
            crate::format_number(n)
        } else {
            n.to_string()
        }
    };
    // Total table width = label + 6 numeric columns + 6 separators.
    let total_w = label_w + 12 * 5 + 10 + 6;

    writeln!(
        out,
        "{bold}{:>label_w$} {:>12} {:>12} {:>12} {:>12} {:>12} {:>10}{reset}",
        label_header,
        "Input",
        "Output",
        "CacheW",
        "CacheR",
        "Total",
        "Cost",
        bold = c(C_BOLD),
        reset = c(C_RESET),
    )?;
    if is_tty {
        writeln!(
            out,
            "{dim}{}{reset}",
            "-".repeat(total_w),
            dim = c(C_DIM),
            reset = c(C_RESET)
        )?;
    }

    let mut total = Bucket::default();
    for row in rows.iter().filter(|r| !r.is_empty()) {
        total.add(row);
        let cost_col = c(cost_color(row.cost));
        let reset = c(C_RESET);
        writeln!(
            out,
            "{cyan}{:>label_w$}{reset} {:>12} {:>12} {dim}{:>12} {:>12}{reset} {:>12} {bold}{cost_col}{:>10}{reset}",
            row.label,
            fmt(row.input),
            fmt(row.output),
            fmt(row.cache_write),
            fmt(row.cache_read),
            fmt(row.total()),
            cost_cell(row.cost, row.unpriced),
            cyan = c(C_CYAN),
            dim = c(C_DIM),
            bold = c(C_BOLD),
        )?;
    }
    if is_tty {
        writeln!(
            out,
            "{dim}{}{reset}",
            "-".repeat(total_w),
            dim = c(C_DIM),
            reset = c(C_RESET)
        )?;
    }
    let total_cost_col = c(cost_color(total.cost));
    writeln!(
        out,
        "{bold}{:>label_w$}{reset} {bold}{:>12} {:>12} {:>12} {:>12} {:>12}{reset} {bold}{total_cost_col}{:>10}{reset}",
        "Total",
        fmt(total.input),
        fmt(total.output),
        fmt(total.cache_write),
        fmt(total.cache_read),
        fmt(total.total()),
        cost_cell(total.cost, total.unpriced),
        bold = c(C_BOLD),
        reset = c(C_RESET),
    )?;
    if total.unpriced {
        writeln!(
            out,
            "{dim}* includes a model without known pricing, counted as $0: the cost is a lower bound{reset}",
            dim = c(C_DIM),
            reset = c(C_RESET)
        )?;
    }
    Ok(())
}

/// Pure JSON assembly for `--json`: zero rows are skipped and the total is
/// summed over kept rows only, matching the table renderers exactly so the
/// two output shapes can never disagree.
fn buckets_to_json(period: &str, rows: &[Bucket]) -> serde_json::Value {
    let mut total = Bucket::default();
    let json_rows: Vec<serde_json::Value> = rows
        .iter()
        .filter(|r| !r.is_empty())
        .map(|r| {
            total.add(r);
            serde_json::json!({
                "label": r.label,
                "input_tokens": r.input,
                "output_tokens": r.output,
                "cache_write_tokens": r.cache_write,
                "cache_read_tokens": r.cache_read,
                "total_tokens": r.total(),
                "cost_usd": crate::text::round_cents(r.cost),
                "cost_is_lower_bound": r.unpriced,
            })
        })
        .collect();
    serde_json::json!({
        "period": period,
        "rows": json_rows,
        "total": {
            "input_tokens": total.input,
            "output_tokens": total.output,
            "cache_write_tokens": total.cache_write,
            "cache_read_tokens": total.cache_read,
            "total_tokens": total.total(),
            "cost_usd": crate::text::round_cents(total.cost),
            "cost_is_lower_bound": total.unpriced,
        },
    })
}

/// `--json` with `--daily` / `--weekly` / `--monthly`: same buckets and
/// labels as the tables, one JSON document on stdout.
pub fn show_costs_json(period: &str, limit: usize) {
    let Some(daily_groups) = load_groups(limit, false) else {
        return;
    };
    let rows = match period {
        "weekly" => aggregate_buckets(&daily_groups, week_label),
        "monthly" => aggregate_buckets(&daily_groups, month_label),
        _ => aggregate_buckets(&daily_groups, day_label),
    };
    println!("{}", buckets_to_json(period, &rows));
}

/// ISO 8601-1:2019 §5.5.4 time-interval notation for a Mon-Sun week: two
/// endpoints joined by `/`, the end abbreviated to whatever differs from
/// the start. Shared by the weekly table and `--json` so labels agree.
fn week_label(d: chrono::NaiveDate) -> String {
    use chrono::{Datelike, Duration};
    let monday = d - Duration::days(d.weekday().num_days_from_monday() as i64);
    let sunday = monday + Duration::days(6);
    let end_fmt = if monday.year() == sunday.year() {
        if monday.month() == sunday.month() {
            "%d"
        } else {
            "%m-%d"
        }
    } else {
        "%Y-%m-%d"
    };
    format!("{}/{}", monday.format("%Y-%m-%d"), sunday.format(end_fmt))
}

fn month_label(d: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    format!("{}-{:02}", d.year(), d.month())
}

/// Group days into ISO weeks (Mon-Sun), each labelled by its date interval
/// (`week_label`) so a reader need not convert a week number into dates.
pub fn show_weekly_costs(limit: usize) {
    let Some(groups) = load_groups(limit, true) else {
        return;
    };
    print_bucket_rows(aggregate_buckets(&groups, week_label), "ISO week", 22);
}

/// Group days into calendar months. Label `YYYY-MM`.
pub fn show_monthly_costs(limit: usize) {
    let Some(groups) = load_groups(limit, true) else {
        return;
    };
    print_bucket_rows(aggregate_buckets(&groups, month_label), "Month", 12);
}

#[derive(Parser, Debug)]
#[command(name = "ccsight")]
#[command(author, version, about = "Claude Code session analytics TUI", long_about = None)]
pub(crate) struct Args {
    /// Load only the N most recently modified session files (0 = all)
    #[arg(short, long, default_value = "0")]
    pub(crate) limit: usize,

    /// Clear the cache before loading
    #[arg(long)]
    pub(crate) clear_cache: bool,

    /// Show daily cost summary and exit
    #[arg(long)]
    pub(crate) daily: bool,

    /// Show weekly (ISO Mon-Sun) cost summary and exit
    #[arg(long)]
    pub(crate) weekly: bool,

    /// Show monthly cost summary and exit
    #[arg(long)]
    pub(crate) monthly: bool,

    /// With --daily / --weekly / --monthly: print JSON instead of a table
    #[arg(long)]
    pub(crate) json: bool,

    /// Run as MCP server (stdio transport)
    #[arg(long)]
    pub(crate) mcp: bool,

    /// Set by a running MCP server when it starts a newer build in its place
    #[arg(long, hide = true)]
    pub(crate) mcp_takeover: bool,

    /// Wait for ONE session (id or unique prefix) to need attention — awaiting
    /// input, stalled, error, exited mid-task — or to end. Prints one
    /// tab-separated line (state, session id, reason) and exits 0; an unknown
    /// or ambiguous id exits 2 with candidates on stderr. Composable:
    /// `ccsight --wait <id> && your-notifier`; conflicts with the report modes.
    #[arg(long, value_name = "SESSION_ID", conflicts_with_all = ["daily", "weekly", "monthly", "json", "mcp"])]
    pub(crate) wait: Option<String>,
}

pub(crate) fn cli_help_lines() -> Vec<(String, String)> {
    use clap::CommandFactory;
    let cmd = Args::command();
    let mut lines = Vec::new();
    for arg in cmd.get_arguments() {
        if arg.is_hide_set() || arg.get_id() == "help" || arg.get_id() == "version" {
            continue;
        }
        let flag = if let Some(short) = arg.get_short() {
            if let Some(long) = arg.get_long() {
                format!("-{short}, --{long}")
            } else {
                format!("-{short}")
            }
        } else if let Some(long) = arg.get_long() {
            format!("    --{long}")
        } else {
            continue;
        };
        let help = arg.get_help().map_or_else(String::new, ToString::to_string);
        lines.push((flag, help));
    }
    lines
}

#[cfg(test)]
mod tests {
    //! Fixture arithmetic: two non-zero rows (10+5 input, 20+1 output,
    //! 30 cache-write, 40 cache-read, $1.5+$0.25) plus one all-zero row
    //! that must be skipped by both the table and the JSON path.
    use super::*;

    fn bucket(label: &str, t: [u64; 4], cost: f64) -> Bucket {
        Bucket {
            label: label.to_string(),
            input: t[0],
            output: t[1],
            cache_write: t[2],
            cache_read: t[3],
            cost,
            unpriced: false,
        }
    }

    fn rows() -> Vec<Bucket> {
        // Labels are opaque to the JSON assembly; day-N stands in for dates.
        vec![
            bucket("day-1", [10, 20, 30, 40], 1.5),
            bucket("day-2", [0, 0, 0, 0], 0.0),
            bucket("day-3", [5, 1, 0, 0], 0.25),
        ]
    }

    // A model without pricing adds 0 to the sum, so the figure is a floor:
    // both shapes must say so rather than print it as the real total.
    #[test]
    fn a_bucket_with_an_unpriced_model_is_marked_as_a_lower_bound() {
        let mut rows = rows();
        rows[2].unpriced = true;
        let v = buckets_to_json("daily", &rows);
        assert_eq!(v["rows"][0]["cost_is_lower_bound"], false);
        assert_eq!(v["rows"][1]["cost_is_lower_bound"], true);
        assert_eq!(v["total"]["cost_is_lower_bound"], true);
        assert_eq!(
            buckets_to_json("daily", &self::rows())["total"]["cost_is_lower_bound"],
            false
        );
        assert_eq!(cost_cell(0.25, true), "$0.25*");
        assert_eq!(cost_cell(0.25, false), "$0.25");
    }

    #[test]
    fn json_skips_zero_rows_and_totals_kept_rows() {
        let v = buckets_to_json("daily", &rows());
        assert_eq!(v["period"], "daily");
        let out_rows = v["rows"].as_array().unwrap();
        assert_eq!(out_rows.len(), 2);
        assert_eq!(out_rows[0]["label"], "day-1");
        assert_eq!(out_rows[1]["label"], "day-3");
        assert_eq!(v["total"]["input_tokens"], 15);
        assert_eq!(v["total"]["output_tokens"], 21);
        assert_eq!(v["total"]["cache_write_tokens"], 30);
        assert_eq!(v["total"]["cache_read_tokens"], 40);
        assert_eq!(v["total"]["total_tokens"], 15 + 21 + 30 + 40);
        assert_eq!(
            out_rows[0]["total_tokens"],
            out_rows[0]["input_tokens"].as_u64().unwrap()
                + out_rows[0]["output_tokens"].as_u64().unwrap()
                + out_rows[0]["cache_write_tokens"].as_u64().unwrap()
                + out_rows[0]["cache_read_tokens"].as_u64().unwrap()
        );
        assert!((v["total"]["cost_usd"].as_f64().unwrap() - 1.75).abs() < 1e-9);
    }

    // Cents, like the MCP tools: a raw float sum prints long binary tails.
    #[test]
    fn json_costs_are_rounded_to_cents() {
        let v = buckets_to_json(
            "daily",
            &[
                bucket("day-1", [1, 1, 0, 0], 1.234_567),
                bucket("day-2", [1, 1, 0, 0], 0.1),
            ],
        );
        assert_eq!(v["rows"][0]["cost_usd"], 1.23);
        assert_eq!(v["total"]["cost_usd"], 1.33);
    }

    #[test]
    fn json_row_carries_full_schema() {
        let v = buckets_to_json("weekly", &rows());
        let row = &v["rows"][0];
        for key in [
            "label",
            "input_tokens",
            "output_tokens",
            "cache_write_tokens",
            "cache_read_tokens",
            "total_tokens",
            "cost_usd",
            "cost_is_lower_bound",
        ] {
            assert!(row.get(key).is_some(), "missing key: {key}");
        }
    }

    #[test]
    fn week_label_matches_iso_interval_notation() {
        // Mid-week date collapses to its Mon-Sun span; same month → day-only end.
        let d = chrono::NaiveDate::from_ymd_opt(2026, 1, 7).unwrap(); // lint-ok: date-literal
        assert_eq!(week_label(d), "2026-01-05/11"); // lint-ok: date-literal
        // Month boundary keeps month in the end label.
        let d = chrono::NaiveDate::from_ymd_opt(2026, 1, 30).unwrap(); // lint-ok: date-literal
        assert_eq!(week_label(d), "2026-01-26/02-01"); // lint-ok: date-literal
    }

    #[test]
    fn a_bucket_with_any_token_kind_is_not_empty() {
        assert!(Bucket::default().is_empty());
        for t in [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]] {
            assert!(!bucket("x", t, 0.0).is_empty(), "{t:?} read as empty");
        }
    }

    // Days fold into the bucket their label names, every token kind, cost
    // and the unpriced mark carried, in label order.
    #[test]
    fn days_fold_into_the_bucket_their_label_names() {
        use crate::test_helpers::helpers::{make_daily_group, make_session_with_tokens};
        let day = |d| chrono::NaiveDate::from_ymd_opt(2026, 1, d).unwrap(); // lint-ok: date-literal
        let mut priced = make_session_with_tokens("p", 10, 20, "claude-opus-4-6");
        if let Some(t) = priced.day_tokens_by_model.get_mut("claude-opus-4-6") {
            t.cache_creation_tokens = 30;
            t.cache_read_tokens = 40;
        }
        let unpriced = make_session_with_tokens("p", 5, 1, "unknown-model");
        let later = make_session_with_tokens("p", 7, 0, "claude-opus-4-6");
        let calc = CostCalculator::global();
        let first_cost = priced.cost(calc) + unpriced.cost(calc);
        let later_cost = later.cost(calc);
        assert!(first_cost > 0.0 && later_cost > 0.0);
        let groups = vec![
            make_daily_group(day(12), vec![later]),
            make_daily_group(day(7), vec![unpriced]),
            make_daily_group(day(5), vec![priced]),
        ];
        let rows = aggregate_buckets(&groups, week_label);
        assert_eq!(rows.len(), 2);
        let (a, b) = (&rows[0], &rows[1]);
        assert_eq!(a.label, "2026-01-05/11"); // lint-ok: date-literal
        assert_eq!(
            (a.input, a.output, a.cache_write, a.cache_read),
            (15, 21, 30, 40)
        );
        assert!((a.cost - first_cost).abs() < 1e-9);
        assert!(a.unpriced);
        assert_eq!(b.label, "2026-01-12/18"); // lint-ok: date-literal
        assert_eq!((b.input, b.output), (7, 0));
        assert!((b.cost - later_cost).abs() < 1e-9);
        assert!(!b.unpriced);
    }

    // The table and `--json` keep the same rows: an all-zero one is left out
    // of both, and the total sums the kept ones.
    #[test]
    fn the_table_skips_zero_rows_and_totals_kept_rows() {
        let mut out = Vec::new();
        write_bucket_rows(&mut out, &rows(), "Date", 12, false, false).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(lines[1].contains("day-1") && lines[2].contains("day-3"));
        assert!(!text.contains("day-2"), "{text}");
        let total: Vec<&str> = lines[3].split_whitespace().collect();
        assert_eq!(total, ["Total", "15", "21", "30", "40", "106", "$1.75"]);
    }

    #[test]
    fn colour_needs_a_terminal_and_no_set_no_color() {
        use std::ffi::OsStr;
        assert!(color_allowed(true, None));
        assert!(color_allowed(true, Some(OsStr::new(""))));
        assert!(!color_allowed(true, Some(OsStr::new("1"))));
        assert!(!color_allowed(false, None));
    }

    // NO_COLOR drops only the escapes; a terminal keeps its rules and grouping.
    #[test]
    fn a_terminal_table_without_colour_has_no_escapes() {
        let mut out = Vec::new();
        write_bucket_rows(&mut out, &rows(), "Date", 12, true, false).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains('\x1b'), "{text}");
        assert_eq!(
            text.lines().filter(|l| l.starts_with("---")).count(),
            2,
            "{text}"
        );

        let mut out = Vec::new();
        write_bucket_rows(&mut out, &rows(), "Date", 12, true, true).unwrap();
        assert!(String::from_utf8(out).unwrap().contains('\x1b'));
    }

    mod bucket_prop {
        use super::*;
        use crate::test_helpers::helpers::{usage_rows, walk_usage_rows};
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(48))]

            // Days, weeks and months bucket the same slices, so each table
            // totals what the whole view does: a day dropped or counted twice
            // by one granularity shows as a gap against the others.
            #[test]
            fn day_week_and_month_tables_total_the_view(rows in usage_rows()) {
                let groups = walk_usage_rows(&rows, &[0, 1, 2, 3]);
                let stats = crate::aggregator::Stats::from_groups(&groups);
                let t = &stats.total_tokens;
                let view = (t.input_tokens, t.output_tokens, t.cache_creation_tokens, t.cache_read_tokens);
                let view_cost = crate::aggregator::cost_summary(&groups).total;
                for rows in [
                    aggregate_buckets(&groups, day_label),
                    aggregate_buckets(&groups, week_label),
                    aggregate_buckets(&groups, month_label),
                ] {
                    let mut total = Bucket::default();
                    for row in &rows {
                        total.add(row);
                    }
                    prop_assert_eq!((total.input, total.output, total.cache_write, total.cache_read), view);
                    prop_assert!((total.cost - view_cost).abs() <= 1e-9 * view_cost.max(1.0));
                }
            }
        }
    }

    #[test]
    fn month_label_is_year_dash_month() {
        let d = chrono::NaiveDate::from_ymd_opt(2026, 3, 9).unwrap(); // lint-ok: date-literal
        assert_eq!(month_label(d), "2026-03");
    }
}
