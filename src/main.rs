// Fire-and-forget `let _ = tx.send(...)` from worker threads (a dropped
// receiver — main loop moved on — isn't an error to react to) and
// best-effort terminal-mode restores on shutdown, both widespread enough
// to warrant a crate-level allow over per-site ones.
#![allow(clippy::let_underscore_must_use)]

mod aggregator;
mod cli;
mod conversation;
mod derived;
mod handlers;
mod infrastructure;
mod language;
mod mcp;
mod mcp_stdio;
mod search;
mod search_history;
mod session_state;
mod shell;
mod state;
mod summary;
#[cfg(test)]
mod test_helpers;
mod text;
mod tokens;
mod ui;
mod view_model;
mod wait_run;

// `domain`, `parser`, `pins` live in the library crate; re-export so
// `crate::domain` / `crate::parser` / `crate::pins` resolve identically here.
// Moving a module into the lib means adding the matching re-export.
pub(crate) use ccsight::{domain, parser, pins};

pub use state::*;

pub use conversation::{ConversationBlock, ConversationMessage};

// `join_conversation_lines` is referenced from `main_tests.rs` only.
#[cfg(test)]
pub(crate) use handlers::pane::join_conversation_lines;

use crate::handlers::dispatch::{
    apply_text_input_side_effects, dispatch_key, paste_into_active_input,
};
use crate::handlers::pane::extract_selected_text_from_buffer;
use crate::handlers::search::{build_search_filter_ctx, rerun_search, start_content_search};
use crate::view_model::live::live_selectable_range;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDate};
use clap::Parser;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind, MouseEventKind,
    },
    execute,
    terminal::{
        BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
        disable_raw_mode, enable_raw_mode,
    },
};
use ratatui::DefaultTerminal;

use crate::aggregator::{CostCalculator, DailyGroup, DailyGrouper};
use crate::infrastructure::FileDiscovery;

fn main() -> io::Result<()> {
    let args = cli::Args::parse();

    // `--clear-cache` composes with mode flags (`--daily`, `--mcp`) and
    // falls through to the TUI if interactive; non-interactive `--clear-cache`
    // alone exits to keep cron-style pipelines TTY-error-free.
    // Path migration before any state path is looked up.
    infrastructure::migrate_legacy_state_dirs();
    infrastructure::ensure_private_state_root();

    if args.clear_cache {
        match infrastructure::Cache::clear_all() {
            Ok(removed) if !removed.is_empty() => {
                for path in removed {
                    eprintln!("Cache cleared: {}", path.display());
                }
            }
            _ => eprintln!("No cache file found"),
        }
        if derived::SearchIndex::clear_index().is_ok() {
            eprintln!("Search index cleared");
        }
        if !args.daily
            && !args.weekly
            && !args.monthly
            && !args.mcp
            && args.wait.is_none()
            && !std::io::IsTerminal::is_terminal(&std::io::stdout())
        {
            return Ok(());
        }
    }

    if args.json && !args.daily && !args.weekly && !args.monthly {
        eprintln!("--json requires --daily, --weekly, or --monthly");
        std::process::exit(2);
    }
    if args.daily {
        if args.json {
            cli::show_costs_json("daily", args.limit);
        } else {
            cli::show_daily_costs(args.limit);
        }
        return Ok(());
    }
    if args.weekly {
        if args.json {
            cli::show_costs_json("weekly", args.limit);
        } else {
            cli::show_weekly_costs(args.limit);
        }
        return Ok(());
    }
    if args.monthly {
        if args.json {
            cli::show_costs_json("monthly", args.limit);
        } else {
            cli::show_monthly_costs(args.limit);
        }
        return Ok(());
    }

    if args.mcp {
        let rt = tokio::runtime::Runtime::new().map_err(io::Error::other)?;
        rt.block_on(mcp::run_mcp_server(args.limit, args.mcp_takeover))
            .map_err(io::Error::other)?;
        return Ok(());
    }

    if let Some(prefix) = &args.wait {
        return wait_run::run_wait(prefix);
    }

    let quit = quit_on_signals(QUIT_SIGNALS)?;

    let original_hook = std::panic::take_hook();
    let ui_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |panic_info| {
        // A worker's panic reaches the TUI as a closed channel, and the TUI
        // draws on: leaving its screen or printing would garble it.
        if std::thread::current().id() != ui_thread {
            return;
        }
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            LeaveAlternateScreen,
            DisableMouseCapture,
            DisableBracketedPaste
        );
        original_hook(panic_info);
    }));

    enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let terminal = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(io::stdout()))?;

    let result = run(terminal, args.limit, &quit);

    disable_raw_mode()?;
    execute!(
        io::stdout(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste
    )?;
    result
}

#[cfg(unix)]
const QUIT_SIGNALS: &[i32] = &[
    signal_hook::consts::SIGTERM,
    signal_hook::consts::SIGHUP,
    signal_hook::consts::SIGINT,
];
#[cfg(not(unix))]
const QUIT_SIGNALS: &[i32] = &[];

/// A kill must still leave through the restore path: dying in raw mode
/// hands the shell a terminal that echoes nothing. A second signal exits at
/// once, so a loop that never checks the flag stays killable. SIGHUP exits
/// on the first: the terminal is gone, so there is nothing to restore, and
/// input polling on a closed tty spins without ever returning to the flag.
#[cfg(unix)]
fn quit_on_signals(signals: &[i32]) -> io::Result<Arc<AtomicBool>> {
    let flag = Arc::new(AtomicBool::new(false));
    for &sig in signals {
        let armed = if sig == signal_hook::consts::SIGHUP {
            Arc::new(AtomicBool::new(true))
        } else {
            Arc::clone(&flag)
        };
        signal_hook::flag::register_conditional_shutdown(sig, 1, armed)?;
        signal_hook::flag::register(sig, Arc::clone(&flag))?;
    }
    Ok(flag)
}
#[cfg(not(unix))]
fn quit_on_signals(_signals: &[i32]) -> io::Result<Arc<AtomicBool>> {
    Ok(Arc::new(AtomicBool::new(false)))
}

/// File paths of one day's user sessions, in the order `selected_session`
/// counts them.
fn day_session_paths(state: &AppState, day: usize) -> Vec<PathBuf> {
    state.daily_groups.get(day).map_or_else(Vec::new, |g| {
        g.user_sessions().map(|s| s.file_path.clone()).collect()
    })
}

/// Session ids of the Live rows in display order — active, then paused, the
/// order `live_selected` counts in.
fn live_row_keys(state: &AppState) -> Vec<String> {
    state
        .live_active
        .iter()
        .chain(&state.live_paused)
        .map(|s| s.session_id.clone())
        .collect()
}

/// Prompt-cache tails for the Live rows. A transcript whose mtime has not moved
/// keeps its previous tail: the read scans up to the file's last few hundred KB.
fn live_cache_tails(
    active: &[infrastructure::live_sessions::LiveSession],
    paused: &[infrastructure::live_sessions::LiveSession],
    mut prev: crate::state::LiveCaches,
) -> crate::state::LiveCaches {
    let mut out = crate::state::LiveCaches::new();
    for s in active.iter().chain(paused) {
        let Some(path) = s.jsonl_path.as_deref() else {
            continue;
        };
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let tail = match prev.remove(&s.session_id) {
            Some((at, tail)) if at.is_some() && at == mtime => Some(tail),
            _ => crate::session_state::read_cache_tail(path),
        };
        if let Some(tail) = tail {
            out.insert(s.session_id.clone(), (mtime, tail));
        }
    }
    out
}

fn poll_live_sessions_task(state: &mut AppState) {
    if let Some(ref rx) = state.live_sessions_task {
        match rx.try_recv() {
            Ok(crate::state::LivePoll {
                mut active,
                mut paused,
                caches,
                processes,
                scanner,
            }) => {
                state.live_cache = caches;
                state.live_processes = processes;
                state.process_scanner = scanner;
                // ccsight's own `claude -p` calls are not sessions to return to.
                let generated: std::collections::HashSet<&std::path::Path> = state
                    .original_daily_groups
                    .iter()
                    .flat_map(|g| &g.sessions)
                    .filter(|s| s.ccsight_generated().is_some())
                    .map(|s| s.file_path.as_path())
                    .collect();
                let own = |s: &infrastructure::live_sessions::LiveSession| {
                    s.jsonl_path
                        .as_deref()
                        .is_some_and(|p| generated.contains(p))
                };
                active.retain(|s| !own(s));
                paused.retain(|s| !own(s));
                // A live pid's cwd is a fresh resume witness: after an
                // in-session relocation the transcript's early cwds no longer
                // slug-match the storage dir, but the process cwd does.
                for s in &active {
                    if let Some(dir) = s
                        .jsonl_path
                        .as_deref()
                        .and_then(|p| p.parent())
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        && infrastructure::live_sessions::official_project_slug(
                            &s.cwd.to_string_lossy(),
                        ) == dir
                    {
                        state
                            .verified_project_paths
                            .entry(dir.to_string())
                            .or_insert_with(|| s.cwd.clone());
                    }
                }
                // Captured before the lists are replaced: rows are re-found by
                // session id, as a position alone would name whichever session
                // moved into it.
                let prev_keys = live_row_keys(state);
                state.live_active = active;
                state.live_paused = paused;
                // The discovery thread sorts paused by jsonl_mtime, which
                // clusters on bulk touches. Re-sort here, where the aggregation
                // is available, by the real last-activity the age column shows.
                crate::view_model::live::sort_paused_by_recency(state);
                crate::view_model::live::sort_active_by_recency(state);
                if state
                    .last_input_at
                    .is_some_and(|t| t.elapsed() < crate::state::LIVE_ORDER_HOLD)
                {
                    let id = |s: &infrastructure::live_sessions::LiveSession| s.session_id.clone();
                    crate::state::hold_order(&mut state.live_active, &prev_keys, id);
                    crate::state::hold_order(&mut state.live_paused, &prev_keys, id);
                }
                state.live_last_update = Some(std::time::Instant::now());
                state.live_polled_at = state.live_last_update;
                // Refresh the time-travel-hint flag once per poll (the poll
                // thread just ran `save_if_changed`) instead of re-scanning
                // the snapshot dir every render frame.
                state.live_has_snapshot_history =
                    !infrastructure::live_snapshots::LiveSnapshot::load_recent().is_empty();
                state.live_sessions_task = None;
                // A past snapshot's cursor indexes a different list.
                if state.live_view_snapshot_offset == 0 {
                    let next_keys = live_row_keys(state);
                    let followed =
                        crate::state::follow_selection(&prev_keys, state.live_selected, &next_keys);
                    // The session may have crossed into the pane the current
                    // view hides; stay on a row that is on screen.
                    let (lo, hi) = live_selectable_range(state);
                    state.live_selected = followed.clamp(lo, hi.saturating_sub(1).max(lo));
                    if state.conv_list_mode == crate::ConvListMode::Live {
                        state.selected_session = crate::state::follow_selection(
                            &prev_keys,
                            state.selected_session,
                            &next_keys,
                        );
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.live_sessions_task = None;
                state.live_last_update = Some(std::time::Instant::now());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

fn poll_summary_task(state: &mut AppState) {
    if let Some(ref rx) = state.summary_task {
        match rx.try_recv() {
            Ok(content) => {
                state.summary_content = content;
                state.generating_summary = false;
                state.set_summary_scroll(0);
                state.summary_task = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                // Summary thread panicked; reset so the user can retry.
                state.summary_task = None;
                state.generating_summary = false;
                state.summary_content = "❌ Summary generation failed".to_string();
                state.set_summary_scroll(0);
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

fn poll_clipboard_task(state: &mut AppState) {
    let Some(task) = state.clipboard_task.take() else {
        return;
    };
    match task.rx.try_recv() {
        Ok(Ok(())) => {}
        Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
            // Written between frames on this thread, so it never splits one.
            // Sent, the "Copied" toast stays: it names what was copied.
            use std::io::Write;
            let mut out = io::stdout();
            let sent = out
                .write_all(handlers::tasks::osc52(&task.text).as_bytes())
                .and_then(|()| out.flush())
                .is_ok();
            if !sent {
                state.toast("Clipboard unavailable");
            }
        }
        Err(mpsc::TryRecvError::Empty) => state.clipboard_task = Some(task),
    }
}

fn poll_index_build_task(state: &mut AppState) {
    if let Some(ref index_rx) = state.index_build_task {
        match index_rx.try_recv() {
            Ok(index) => {
                // Keep polling after an early (head-chunk) handle: the
                // builder replaces it with the full index, and the ensuing
                // Disconnected clears the "building" indicator.
                state.index_behind |= index.behind;
                state.search_index = Some(index);
                state.last_index_build = Some(std::time::Instant::now());
                state.needs_draw = true;
                // The popup promised content matches once the index lands;
                // re-query so they appear without an edit to the query. From
                // the metadata rows: merging onto the last content hits would
                // list each session twice.
                if state.search_mode && !state.search_preview_mode {
                    let selected_hit = selected_result_path(state);
                    rerun_search(state, start_content_search);
                    if !reselect_result(state, selected_hit.as_deref()) {
                        state.search_reselect = selected_hit;
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                // Builder failed without sending; clear the flag so the
                // top-bar indicator doesn't lie, and surface a toast so
                // the user knows search will be unavailable until the
                // next throttled rebuild (~60s).
                state.index_build_task = None;
                state.last_index_build = Some(std::time::Instant::now());
                state.index_behind = true;
                state.needs_draw = true;
                if state.search_index.is_none() {
                    state.toast("Search index build failed; will retry".to_string());
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// Kick off the background "Recent conversation" load when the detail popup is
/// open and showing a session whose preview isn't loaded yet. Keyed on the
/// file path so switching sessions reloads and reopening the same one is a
/// no-op (cached result renders instantly).
fn ensure_session_recent_load(state: &mut AppState) {
    if !state.show_detail() {
        return;
    }
    let Some(path) = crate::view_model::session::detail_session_path(state) else {
        return;
    };
    if state.session_detail_recent_for.as_ref() == Some(&path) {
        return;
    }
    state.session_detail_recent_for = Some(path.clone());
    state.session_detail_recent = None;
    let (tx, rx) = mpsc::channel();
    state.session_detail_recent_task = Some(rx);
    thread::spawn(move || {
        let recent = conversation::load_conversation(&path)
            .map(|msgs| conversation::recent_message_previews(&msgs, 6))
            .unwrap_or_default();
        let _ = tx.send(recent);
    });
}

fn poll_session_recent_task(state: &mut AppState) {
    if let Some(ref rx) = state.session_detail_recent_task {
        match rx.try_recv() {
            Ok(recent) => {
                state.session_detail_recent = Some(recent);
                state.session_detail_recent_task = None;
                state.needs_draw = true;
            }
            // Loader thread vanished — render as "no messages" rather than a
            // stuck "loading…".
            Err(mpsc::TryRecvError::Disconnected) => {
                state.session_detail_recent = Some(Vec::new());
                state.session_detail_recent_task = None;
                state.needs_draw = true;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// Periodic-reload result. `Disconnected` means the reload thread panicked
/// before sending — clear `data_reload_task` so the `is_some()` guard doesn't
/// block all future reloads.
fn poll_data_reload_task(state: &mut AppState) {
    if let Some(ref reload_rx) = state.data_reload_task {
        let outcome = reload_rx.try_recv();
        match outcome {
            Ok(result) => {
                state.data_reload_task = None;
                // Reset the throttle timestamp regardless of outcome so a
                // transient load failure (filesystem hiccup, partial JSONL)
                // doesn't immediately re-spawn the loader on the next tick
                // and turn into a thread storm.
                state.last_data_update = Some(std::time::Instant::now());
                if matches!(result, Ok(None)) && state.index_behind {
                    start_index_build(state);
                }
                if let Ok(Some(data)) = result {
                    // Named by date and path, not position: a new day enters
                    // at the head of the list, and a session written to
                    // re-sorts to the top of its day, so the same indices
                    // would point at a different day or session.
                    let prev_days: Vec<NaiveDate> =
                        state.daily_groups.iter().map(|g| g.date).collect();
                    let prev_sessions = day_session_paths(state, state.selected_day);
                    let (prev_day, prev_session) = (state.selected_day, state.selected_session);
                    let popup_rows = crate::handlers::keyboard::popup_cursor_rows(state);
                    let list_mode = state.conv_list_mode;
                    let prev_all = (list_mode == crate::ConvListMode::All)
                        .then(|| crate::view_model::session::all_session_keys(state));
                    let selected_hit = selected_result_path(state);
                    let saved_day = state
                        .search_saved_state
                        .map(|(_, day, _, _)| (day, day_session_paths(state, day)));
                    state.apply_loaded_data(data);
                    let next_days: Vec<NaiveDate> =
                        state.daily_groups.iter().map(|g| g.date).collect();
                    state.selected_day =
                        crate::state::follow_selection(&prev_days, prev_day, &next_days);
                    // Where `/` was pressed, followed the same way, so Esc
                    // lands on that day and session, not on their old indices.
                    if let Some((day, paths)) = saved_day {
                        let next_day = crate::state::follow_selection(&prev_days, day, &next_days);
                        let same_day = prev_days.get(day) == next_days.get(next_day);
                        let next_paths = day_session_paths(state, next_day);
                        if let Some(saved) = state.search_saved_state.as_mut() {
                            saved.2 = if same_day {
                                crate::state::follow_selection(&paths, saved.2, &next_paths)
                            } else {
                                0
                            };
                            saved.1 = next_day;
                        }
                    }
                    if state.conv_list_mode == crate::ConvListMode::Day
                        && prev_days.get(prev_day) == next_days.get(state.selected_day)
                    {
                        let next_sessions = day_session_paths(state, state.selected_day);
                        state.selected_session = crate::state::follow_selection(
                            &prev_sessions,
                            prev_session,
                            &next_sessions,
                        );
                    }
                    // The All list renumbers with the days; the Pinned and Live
                    // lists do not come from this data.
                    if let Some(prev_all) = prev_all {
                        state.selected_session = crate::state::follow_selection(
                            &prev_all,
                            prev_session,
                            &crate::view_model::session::all_session_keys(state),
                        );
                    }

                    crate::handlers::keyboard::follow_popup_cursor(state, popup_rows);

                    // The Recent-conversation preview is keyed by path only,
                    // so without this a reopened detail popup would keep the
                    // preview captured before this reload. Only invalidated
                    // while the popup is closed — clearing mid-view would
                    // flash "loading" and re-read the JSONL every reload.
                    if !state.show_detail() {
                        state.session_detail_recent_for = None;
                        state.session_detail_recent = None;
                    }

                    if state.selected_day >= state.daily_groups.len() {
                        state.selected_day = state.daily_groups.len().saturating_sub(1);
                    }
                    let session_count = crate::view_model::session::get_conv_session_count(state);
                    if state.selected_session >= session_count {
                        state.selected_session = session_count.saturating_sub(1);
                    }
                    // The positions point into the replaced groups. A preview
                    // returns to this list, so it is rebuilt then as well.
                    state.search_results.clear();
                    state.search_selected = 0;
                    start_index_build(state);
                    if (state.search_mode || state.search_preview_mode)
                        && !state.search_input.text.is_empty()
                    {
                        crate::handlers::search::rerun_search(state, start_content_search);
                        if !reselect_result(state, selected_hit.as_deref()) {
                            state.search_reselect = selected_hit;
                        }
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.data_reload_task = None;
                state.last_data_update = Some(std::time::Instant::now());
                state.toast("Reload failed (thread panicked); retrying in 30s");
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// Drain a tantivy/content search result into `search_results`, remapping
/// stale `session_path` to the current `daily_groups` and re-applying filters
/// (the view may have changed between dispatch and arrival). `Disconnected`
/// clears the task so the spinner stops and `/` can restart.
fn poll_search_task(state: &mut AppState) {
    if let Some((ref rx, ref query)) = state.search_task {
        match rx.try_recv() {
            Ok(content_results) => {
                if *query == state.search_input.text {
                    // Every day a session occupies, newest first (groups run
                    // newest-first), so the period filter can pick a day it covers.
                    let mut path_lookup: std::collections::HashMap<String, Vec<(usize, usize)>> =
                        std::collections::HashMap::new();
                    for (day_idx, group) in state.daily_groups.iter().enumerate() {
                        for (session_idx, session) in group.user_sessions().enumerate() {
                            path_lookup
                                .entry(session.file_path.to_string_lossy().into_owned())
                                .or_default()
                                .push((day_idx, session_idx));
                        }
                    }
                    let (filters, _) = crate::search::parse_search_query(&state.search_input.text);
                    let ctx_owned = build_search_filter_ctx(state);
                    let ctx = ctx_owned.as_ref();
                    let day_in_period = |day_idx: usize| {
                        state.daily_groups.get(day_idx).is_some_and(|g| {
                            crate::search::period_matches_for_filter(
                                g.date,
                                filters.period,
                                ctx.today,
                            )
                        })
                    };
                    let mut accepted = Vec::new();
                    for mut result in content_results {
                        if let Some(path) = result.session_path.as_ref() {
                            let is_message_day = |day_idx: usize| {
                                result.message_date.is_some_and(|m| {
                                    state.daily_groups.get(day_idx).is_some_and(|g| g.date == m)
                                })
                            };
                            let Some((day_idx, session_idx)) =
                                path_lookup.get(path).and_then(|days| {
                                    crate::search::hit_position(days, day_in_period, is_message_day)
                                })
                            else {
                                continue;
                            };
                            result.day_idx = day_idx;
                            result.session_idx = session_idx;
                        }
                        // Filter step on top of the tantivy / file-content
                        // hits — same predicates as `perform_search`.
                        let group = state.daily_groups.get(result.day_idx);
                        let session = group.and_then(|g| {
                            g.sessions
                                .iter()
                                .filter(|s| !s.is_subagent)
                                .nth(result.session_idx)
                        });
                        let Some(group) = group else { continue };
                        let Some(session) = session else { continue };
                        if !crate::search::period_matches_for_filter(
                            group.date,
                            filters.period,
                            ctx.today,
                        ) {
                            continue;
                        }
                        if !crate::search::session_passes_filters(session, &filters, &ctx) {
                            continue;
                        }
                        accepted.push(result);
                    }
                    // The hits take their tier's place, and the row under the
                    // cursor stays under it as rows move.
                    let groups = &state.daily_groups;
                    let path_of = |r: &crate::search::SearchResult| {
                        groups
                            .get(r.day_idx)
                            .and_then(|g| g.user_sessions().nth(r.session_idx))
                            .map(|s| s.file_path.clone())
                    };
                    let selected = state.search_reselect.take().or_else(|| {
                        state
                            .search_results
                            .get(state.search_selected)
                            .and_then(path_of)
                    });
                    crate::search::merge_content_hits(&mut state.search_results, accepted, path_of);
                    if let Some(i) = selected.and_then(|p| {
                        state
                            .search_results
                            .iter()
                            .position(|r| path_of(r).as_ref() == Some(&p))
                    }) {
                        state.search_selected = i;
                    }
                }
                state.search_task = None;
                state.searching = false;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.search_task = None;
                state.searching = false;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// Splice a JSONL-summary regen result back into the right session, or surface
/// the failure. `Disconnected` clears the slot so a panicked regen thread
/// doesn't block future regens.
fn poll_updating_task(state: &mut AppState) {
    if let Some((ref rx, ref file_path)) = state.updating_task {
        let outcome = rx.try_recv();
        match outcome {
            Ok(result) => {
                let file_path = file_path.clone();
                state.updating_task = None;
                state.updating_session = None;
                // Error surface: a full Summary popup only when nothing else
                // is open — replacing an open popup would clobber it (popups
                // are mutually exclusive). Otherwise a toast, so the failure
                // is still visible without stealing the user's context.
                let report_error = |state: &mut AppState, msg: String| {
                    if matches!(state.active_popup, crate::ActivePopup::None) {
                        state.active_popup = crate::ActivePopup::Summary { scroll: 0 };
                        state.summary_content = msg;
                    } else {
                        state.toast(msg);
                    }
                };
                match result {
                    Ok(new_title) => {
                        // custom-title rows are keyed by sessionId, which is the
                        // transcript's filename stem (`<sessionId>.jsonl`).
                        let session_id = file_path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .map(std::string::ToString::to_string);
                        if let Some(sid) = session_id {
                            if update_jsonl_custom_title(&file_path, &sid, &new_title).is_ok() {
                                // One cache entry drives every surface's title.
                                state.set_session_title(&file_path, &new_title);
                            } else {
                                report_error(state, "❌ Failed to write JSONL file".to_string());
                            }
                        } else {
                            report_error(
                                state,
                                "❌ No session id — cannot write title".to_string(),
                            );
                        }
                    }
                    Err(e) => {
                        report_error(state, format!("❌ Error: {e}"));
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.updating_task = None;
                state.updating_session = None;
                state.toast("Summary regen failed (thread panicked)");
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// Drain each conversation pane's background message-load result. `Disconnected`
/// clears the pane's flag so a panicked loader doesn't leave it "Loading…".
fn poll_pane_loads(state: &mut AppState) {
    for pane in &mut state.panes {
        if let Some(ref rx) = pane.load_task {
            match rx.try_recv() {
                Ok(messages) => {
                    let is_reload = !pane.messages.is_empty();
                    let old_count = pane.message_lines.len();
                    let was_at_last = old_count > 0 && pane.selected_message >= old_count - 1;
                    // At the bottom of the last row — an expanded tool run can be
                    // far taller than the pane — the reader is following the tail.
                    let was_at_bottom = match (&pane.rendered, pane.last_visible_height) {
                        (Some(r), Some(vh)) => pane.scroll + vh >= r.0.len(),
                        _ => false,
                    };

                    pane.messages = messages;
                    pane.loading = false;
                    pane.load_task = None;
                    pane.rendered = None;

                    if is_reload {
                        if was_at_last {
                            // Following the tail selects the last row outright;
                            // a timestamp lookup could land on a preceding message
                            // stamped the same second.
                            if !was_at_bottom
                                && let Some(msg) = pane
                                    .messages
                                    .iter()
                                    .rev()
                                    .find(|m| !crate::conversation::is_thinking_only_message(m))
                            {
                                pane.focused_timestamp = msg.timestamp.clone();
                            }
                            pane.scroll = usize::MAX;
                            pane.selected_message = usize::MAX;
                            pane.follow_tail = was_at_bottom;
                        }
                    } else {
                        pane.search_matches.clear();
                        pane.search_current = 0;
                        pane.search_saved_scroll = None;
                        pane.scroll = usize::MAX;
                        pane.selected_message = usize::MAX;
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    pane.load_task = None;
                    pane.loading = false;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }
}

/// Initial-load result. `Disconnected` means the loader thread panicked before
/// sending — surface the error and clear `loading` so the spinner doesn't spin
/// forever. `rx` is the run-local initial-load channel.
fn poll_initial_load(state: &mut AppState, rx: &mpsc::Receiver<LoadResult>) {
    if !state.loading {
        return;
    }
    match rx.try_recv() {
        Ok(Ok(data)) => {
            state.apply_loaded_data(data);
            state.loading = false;
            start_index_build(state);
        }
        Ok(Err(e)) => {
            state.error = Some(e);
            state.loading = false;
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            state.error = Some("Initial data load failed (thread panicked)".to_string());
            state.loading = false;
        }
        Err(mpsc::TryRecvError::Empty) => {}
    }
}

/// One frame: the longest input is drained before a draw, and the longest a
/// pending draw waits on input.
const FRAME_BUDGET: Duration = Duration::from_millis(16);

fn run(mut terminal: DefaultTerminal, limit: usize, quit: &AtomicBool) -> io::Result<()> {
    thread::spawn(ui::warmup_syntax_highlighting);
    // Warm the user-language cache off the UI thread so the first summary doesn't
    // block on `defaults read NSGlobalDomain AppleLanguages` (macOS).
    summary::prefetch_user_language();

    let mut state = AppState::new_initial(limit);

    execute!(io::stdout(), BeginSynchronizedUpdate)?;
    let completed = terminal.draw(|f| ui::draw(f, &mut state))?;
    state.screen_buffer = Some(completed.buffer.clone());
    execute!(io::stdout(), EndSynchronizedUpdate)?;

    let (tx, rx) = mpsc::channel::<LoadResult>();

    thread::spawn(move || {
        let result = load_data(limit).map_err(|e| e.to_string());
        let _ = tx.send(result);
    });

    let mut last_render = Instant::now();
    'main: loop {
        if quit.load(Ordering::Relaxed) {
            break 'main;
        }
        if state.tab == Tab::Dashboard && !state.show_dashboard_detail() {
            let today = Local::now().date_naive();
            let max = crate::view_model::dashboard::heatmap_max_weeks_back(&state, today);
            state.activity_weeks_back = state.activity_weeks_back.min(max);
        }

        // Coalesce input floods: a trackpad scroll burst emits hundreds of
        // events and a full redraw each would freeze the UI draining the
        // queue. Skip a frame while input is still pending (O(1) handlers),
        // but force one per frame budget so a sustained scroll still animates.
        let render_due = last_render.elapsed() >= FRAME_BUDGET;
        if state.needs_draw && (render_due || !event::poll(Duration::ZERO).unwrap_or(false)) {
            execute!(io::stdout(), BeginSynchronizedUpdate)?;
            let completed = terminal.draw(|f| ui::draw(f, &mut state))?;
            state.screen_buffer = Some(completed.buffer.clone());
            execute!(io::stdout(), EndSynchronizedUpdate)?;
            state.needs_draw = false;
            last_render = Instant::now();
        }

        // Index building is excluded: it can run 10-30s and needs no
        // animation, so it must neither spin redraws by itself nor —
        // by gating the whole condition — freeze the OTHER spinners
        // (summary generation, pane loads) that overlap with it.
        let has_animated_pending = state.loading
            || state.generating_summary
            || state.toast_time.is_some()
            || state.data_reload_task.is_some()
            || state.summary_task.is_some()
            || state.search_task.is_some()
            || state.panes.iter().any(|p| p.loading);
        if has_animated_pending {
            state.needs_draw = true;
        }

        if state.loading || state.generating_summary || state.panes.iter().any(|p| p.loading) {
            state.animation_frame = state.animation_frame.wrapping_add(1);
        }

        let toast_secs = if state.toast_warning { 5 } else { 2 };
        if let Some(toast_time) = state.toast_time
            && toast_time.elapsed() > std::time::Duration::from_secs(toast_secs)
        {
            state.toast_message = None;
            state.toast_time = None;
            state.needs_draw = true;
        }

        poll_initial_load(&mut state, &rx);

        poll_data_reload_task(&mut state);

        // Live sessions: poll every 5s. Reads ~/.claude/sessions/*.json
        // (Claude Code's first-party metadata) so no ambiguity; cost is a
        // dozen ~1KB JSON reads + `kill -0` checks per poll, negligible.
        // `Disconnected` means the discovery thread panicked — clear the
        // slot so the next 5s tick re-spawns instead of freezing the panel.
        poll_live_sessions_task(&mut state);
        if state.live_sessions_task.is_none() {
            let should_poll = state
                .live_last_update
                .is_none_or(|last| last.elapsed() > std::time::Duration::from_secs(5));
            if should_poll {
                let (tx, rx) = mpsc::channel();
                // Boot-frozen prior-run alive set drives the `⟳` marker;
                // clone it into the thread rather than recomputing, since
                // `save_if_changed` below rewrites the latest snapshot.
                let prior_alive = state.prior_run_alive.clone();
                let prev_caches = state.live_cache.clone();
                let scanner = state.process_scanner.take();
                thread::spawn(move || {
                    let active = infrastructure::live_sessions::discover_live();
                    let active_ids: std::collections::HashSet<String> =
                        active.iter().map(|s| s.session_id.clone()).collect();
                    let mut paused = infrastructure::live_sessions::discover_recently_paused(
                        &active_ids,
                        std::time::Duration::from_secs(24 * 3600),
                        std::time::SystemTime::now(),
                    );

                    // Snapshot pipeline (see live_snapshots.rs / live_diagnostic.rs):
                    // save → mark → recover → mark again → diagnostic refresh → prune.
                    // The second mark catches rows that recover_missing adds.
                    let _ = infrastructure::live_snapshots::LiveSnapshot::save_if_changed(&active);
                    infrastructure::live_sessions::mark_was_recently_live(
                        &mut paused,
                        &prior_alive,
                    );
                    let paused_ids: std::collections::HashSet<String> =
                        paused.iter().map(|s| s.session_id.clone()).collect();
                    let recovered =
                        infrastructure::live_diagnostic::LiveDiagnostic::recover_missing(
                            &active_ids,
                            &paused_ids,
                            &prior_alive,
                        );
                    paused.extend(recovered);
                    infrastructure::live_sessions::mark_was_recently_live(
                        &mut paused,
                        &prior_alive,
                    );
                    let mut snapshot = infrastructure::live_diagnostic::LiveDiagnostic::load();
                    snapshot.refresh(&active);
                    snapshot.save();
                    infrastructure::live_snapshots::LiveSnapshot::prune();

                    let caches = live_cache_tails(&active, &paused, prev_caches);
                    let mut scanner =
                        scanner.or_else(infrastructure::processes::ProcessScanner::new);
                    let processes = scanner.as_mut().map_or_else(Default::default, |s| {
                        let keys = infrastructure::processes::live_keys(&active);
                        infrastructure::processes::attribute(s.scan(), &keys)
                    });
                    let _ = tx.send(crate::state::LivePoll {
                        active,
                        paused,
                        caches,
                        processes,
                        scanner,
                    });
                });
                state.live_sessions_task = Some(rx);
            }
        }

        if !state.loading && state.data_reload_task.is_none() {
            let should_reload = state
                .last_data_update
                .is_some_and(|last| last.elapsed() > std::time::Duration::from_secs(30));

            if should_reload {
                let (limit, last) = (state.data_limit, state.data_signature);
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let result = reload_data(limit, last).map_err(|e| e.to_string());
                    let _ = tx.send(result);
                });
                state.data_reload_task = Some(rx);
            }
        }

        poll_updating_task(&mut state);

        if state.show_conversation {
            for pane in &mut state.panes {
                let should_check = pane
                    .reload_check
                    .is_none_or(|last| last.elapsed() > std::time::Duration::from_millis(500));

                if should_check {
                    pane.reload_check = Some(std::time::Instant::now());
                    if let Some(ref file_path) = pane.file_path.clone()
                        && let Ok(metadata) = std::fs::metadata(file_path)
                        && let Ok(modified) = metadata.modified()
                    {
                        let needs_reload = pane.last_modified.is_some_and(|last| modified > last);
                        if needs_reload && pane.load_task.is_none() {
                            if let Some(&(_, msg_idx)) =
                                pane.message_lines.get(pane.selected_message)
                                && let Some(msg) = pane.messages.get(msg_idx)
                            {
                                pane.focused_timestamp = msg.timestamp.clone();
                            }
                            pane.start_load(file_path);
                            pane.last_modified = Some(modified);
                        }
                    }
                }
            }
        }

        poll_pane_loads(&mut state);

        poll_summary_task(&mut state);

        // Clipboard write outcome — overwrite the optimistic "Copied"
        // toast with an error if `arboard` couldn't acquire the system
        // clipboard (no display server, no clipboard daemon, etc.).
        poll_clipboard_task(&mut state);

        poll_index_build_task(&mut state);

        // Session Detail "Recent conversation" preview: trigger a background
        // load when the popup opens on a new session, then drain the result.
        ensure_session_recent_load(&mut state);
        poll_session_recent_task(&mut state);

        poll_search_task(&mut state);

        // Drain every queued event before the next draw: one event per drawn
        // frame lets a held key's repeats outrun a slow frame, so the screen
        // trails the key and keeps moving after release. The frame budget
        // still forces a draw while input never stops.
        // The budget runs from the first event, not from the idle wait.
        let mut batch_start: Option<Instant> = None;
        let mut wait = Duration::from_millis(50);
        while event::poll(wait)? {
            if batch_start.get_or_insert_with(Instant::now).elapsed() >= FRAME_BUDGET {
                break;
            }
            wait = Duration::ZERO;
            let ev = match std::panic::catch_unwind(event::read) {
                Ok(result) => result?,
                Err(_) => continue,
            };
            // Only input the reader directs counts toward `LIVE_ORDER_HOLD`:
            // a bare pointer move or a resize is not steering the list.
            if matches!(ev, Event::Key(_))
                || matches!(ev, Event::Mouse(m) if !matches!(m.kind, MouseEventKind::Moved))
            {
                state.last_input_at = Some(Instant::now());
            }
            match ev {
                Event::Mouse(mouse) => match mouse.kind {
                    MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                        state.text_selection = None;
                        state.selecting = false;
                        state.mouse_down_pos = Some((mouse.column, mouse.row));

                        // A hint presses its key; it is not a click on what lies below.
                        if let Some(key) = ui::hint_at(&state.layout, mouse.column, mouse.row) {
                            state.last_click_time = None;
                            if dispatch_key(&mut state, key) {
                                break 'main;
                            }
                            state.needs_draw = true;
                            continue;
                        }

                        let now = std::time::Instant::now();
                        let is_double_click = state.last_click_time.is_some_and(|t| {
                            now.duration_since(t) < Duration::from_millis(400)
                                && state.last_click_pos == (mouse.column, mouse.row)
                        });
                        if is_double_click {
                            state.last_click_time = None;
                            handlers::mouse::handle_double_click(
                                &mut state,
                                mouse.column,
                                mouse.row,
                            );
                        } else {
                            state.last_click_time = Some(now);
                            state.last_click_pos = (mouse.column, mouse.row);
                            handlers::mouse::handle_mouse_click(
                                &mut state,
                                mouse.column,
                                mouse.row,
                            );
                        }
                    }
                    MouseEventKind::Drag(crossterm::event::MouseButton::Left) => {
                        if let Some((sc, sr)) = state.mouse_down_pos {
                            state.selecting = true;
                            state.text_selection = Some((sc, sr, mouse.column, mouse.row));

                            if state.show_conversation
                                && let Some(ca) = state.layout.conversation_content_area
                            {
                                let mut scrolled = false;
                                let scroll_amount = 2;

                                if mouse.row < ca.y {
                                    let idx = state.active_pane_index.unwrap_or(0);
                                    if let Some(pane) = state.panes.get_mut(idx)
                                        && pane.scroll > 0
                                    {
                                        pane.scroll = pane.scroll.saturating_sub(scroll_amount);
                                        scrolled = true;
                                    }
                                } else if mouse.row >= ca.y + ca.height {
                                    let idx = state.active_pane_index.unwrap_or(0);
                                    if let Some(pane) = state.panes.get_mut(idx)
                                        && let Some(cached) = pane.rendered.as_ref()
                                    {
                                        let max_scroll =
                                            cached.0.len().saturating_sub(ca.height as usize);
                                        if pane.scroll < max_scroll {
                                            pane.scroll =
                                                (pane.scroll + scroll_amount).min(max_scroll);
                                            scrolled = true;
                                        }
                                    }
                                }

                                if scrolled {
                                    state.needs_draw = true;
                                    continue;
                                }
                            }
                        }
                    }
                    MouseEventKind::Up(crossterm::event::MouseButton::Left) => {
                        if state.selecting {
                            state.selecting = false;
                            state.mouse_down_pos = None;
                            if let (Some(sel), Some(buf)) =
                                (&state.text_selection, &state.screen_buffer)
                            {
                                let conv_area = if let Some(pa) = state.layout.active_popup_area {
                                    Some(ratatui::layout::Rect {
                                        x: pa.x + 1,
                                        y: pa.y + 1,
                                        width: pa.width.saturating_sub(2),
                                        height: pa.height.saturating_sub(2),
                                    })
                                } else if state.show_conversation {
                                    state.layout.conversation_content_area
                                } else {
                                    None
                                };
                                // A popup drawn over the conversation (e.g. Detail
                                // via `[i]`) owns `conv_area` above; its text is
                                // not conversation message content, so the pane's
                                // wrap-continuation flags must not be applied to
                                // it — they'd garble the copied text.
                                let (wrap_flags, conv_scroll) = if state
                                    .layout
                                    .active_popup_area
                                    .is_none()
                                    && state.show_conversation
                                {
                                    let idx = state.active_pane_index.unwrap_or(0);
                                    state
                                        .panes
                                        .get(idx)
                                        .and_then(|p| {
                                            p.rendered
                                                .as_ref()
                                                .map(|(_, _, flags)| (flags.as_slice(), p.scroll))
                                        })
                                        .map_or((None, 0), |(flags, scroll)| (Some(flags), scroll))
                                } else {
                                    (None, 0)
                                };
                                // Compact mode prepends a 2-col hang-indent to
                                // body lines; strip it from copied text. Full
                                // mode / popups have no such indent (0).
                                let body_indent = if state.layout.active_popup_area.is_none()
                                    && state.show_conversation
                                    && state
                                        .active_pane_index
                                        .and_then(|i| state.panes.get(i))
                                        .is_some_and(|p| p.compact)
                                {
                                    2
                                } else {
                                    0
                                };
                                let text = extract_selected_text_from_buffer(
                                    sel,
                                    buf,
                                    conv_area,
                                    wrap_flags,
                                    conv_scroll,
                                    body_indent,
                                );
                                if !text.is_empty() {
                                    let len = text.chars().count();
                                    state.toast(format!("Copied ({len} chars)"));
                                    state.clipboard_task =
                                        Some(handlers::tasks::spawn_clipboard_write(text));
                                }
                            }
                        } else {
                            state.mouse_down_pos = None;
                        }
                    }
                    MouseEventKind::ScrollUp => {
                        state.text_selection = None;
                        handlers::mouse::handle_mouse_scroll(
                            &mut state,
                            mouse.column,
                            mouse.row,
                            true,
                        );
                    }
                    MouseEventKind::ScrollDown => {
                        state.text_selection = None;
                        handlers::mouse::handle_mouse_scroll(
                            &mut state,
                            mouse.column,
                            mouse.row,
                            false,
                        );
                    }
                    _ => {}
                },
                Event::Paste(text) => {
                    if let Some(kind) = paste_into_active_input(&mut state, &text) {
                        apply_text_input_side_effects(&mut state, kind);
                    }
                }
                Event::Key(key)
                    if key.kind == KeyEventKind::Press && dispatch_key(&mut state, key) =>
                {
                    break 'main;
                }
                _ => {}
            }
            state.needs_draw = true;
        }
    }
    Ok(())
}

/// The session file of the search result under the cursor.
fn selected_result_path(state: &AppState) -> Option<std::path::PathBuf> {
    let r = state.search_results.get(state.search_selected)?;
    state
        .daily_groups
        .get(r.day_idx)?
        .user_sessions()
        .nth(r.session_idx)
        .map(|s| s.file_path.clone())
}

/// Puts the cursor back on `path`'s row; `false` when the list lacks it.
fn reselect_result(state: &mut AppState, path: Option<&std::path::Path>) -> bool {
    let Some(path) = path else { return false };
    let groups = &state.daily_groups;
    let Some(i) = state.search_results.iter().position(|r| {
        groups
            .get(r.day_idx)
            .and_then(|g| g.user_sessions().nth(r.session_idx))
            .is_some_and(|s| s.file_path == path)
    }) else {
        return false;
    };
    state.search_selected = i;
    true
}

fn load_data(limit: usize) -> anyhow::Result<LoadedData> {
    let cache = crate::infrastructure::Cache::load()
        .unwrap_or_else(|_| crate::infrastructure::Cache::new_empty());
    load_data_with(limit, cache)
}

/// `load_data`, or `None` when nothing it reads changed since `last`.
fn reload_data(limit: usize, last: u64) -> anyhow::Result<Option<LoadedData>> {
    let files = FileDiscovery::find_jsonl_files_with_limit(limit)?;
    if load_signature(&files) == last {
        return Ok(None);
    }
    load_data(limit).map(Some)
}

/// The transcripts' state plus today's date: the period filters are resolved
/// when data is applied, so a new day needs that even over the same files.
fn load_signature(files: &[PathBuf]) -> u64 {
    let today = Local::now().date_naive().to_epoch_days();
    crate::infrastructure::files_signature(files).wrapping_add(today as u64)
}

/// `load_data` over a caller-supplied cache: the aggregation saves whatever
/// cache it is handed, so a test passes one that cannot write back.
fn load_data_with(limit: usize, cache: crate::infrastructure::Cache) -> anyhow::Result<LoadedData> {
    let files = FileDiscovery::find_jsonl_files_with_limit(limit)?;
    // Before the walk, so a line written during it shows as a change.
    let signature = load_signature(&files);
    // One walk: every view, the whole-range figures included, folds the same
    // per-day slices, so no second pass can define a number differently.
    let mut cache = Some(cache);
    let (daily_groups, cache_stats) = DailyGrouper::group_by_date_counted(&files, &mut cache);
    let stats = crate::aggregator::Stats::from_groups(&daily_groups);

    let calculator = CostCalculator::global();
    let aggregated_model_tokens = CostCalculator::aggregate_tokens_by_model(&stats.model_tokens);
    let models_without_pricing = calculator.models_without_pricing(&stats.model_tokens);
    let costs = crate::aggregator::cost_summary(&daily_groups);

    Ok(LoadedData {
        stats,
        cost: costs.total,
        model_costs: costs.by_model,
        aggregated_model_tokens,
        models_without_pricing,
        daily_groups,
        daily_costs: costs.daily,
        cache_stats,
        signature,
    })
}

fn start_index_build(state: &mut AppState) {
    use std::sync::Arc;

    // Skip when a build is already in flight: overwriting the receiver
    // orphans the prior thread (its `tx.send` will fail silently after
    // committing) and leaves a `Vec<DailyGroup>` clone alive in RAM until
    // it finishes. The data reload path can fire this while the initial
    // build is still running.
    state.index_behind = true;
    if state.index_build_task.is_some() {
        return;
    }

    // Throttle to one rebuild per minute. Initial launch (last = None)
    // always builds; subsequent reload-driven rebuilds wait at least 60 s
    // so an actively-growing session JSONL doesn't keep the indicator lit.
    if let Some(last) = state.last_index_build
        && last.elapsed() < std::time::Duration::from_secs(60)
    {
        return;
    }

    // Index unfiltered groups so the manifest covers every session.
    state.index_behind = false;
    let groups: Vec<DailyGroup> = state.original_daily_groups.clone();
    let (tx, rx) = mpsc::channel();
    state.index_build_task = Some(rx);

    // Same cadence as the index, on its own thread: a first-run mirror parses
    // every transcript and must not hold the index back.
    let mirror_groups = groups.clone();
    std::thread::spawn(move || {
        derived::message_export::sync_default(&mirror_groups);
    });
    std::thread::spawn(move || {
        // First-run builds hand out an early head-chunk snapshot so search
        // works while the tail indexes; the final send replaces it.
        let early_tx = tx.clone();
        let early = move |idx: derived::SearchIndex| {
            let _ = early_tx.send(Arc::new(idx));
        };
        match derived::SearchIndex::update_or_build_with_early(&groups, &early) {
            Ok(index) => {
                let _ = tx.send(Arc::new(index));
            }
            // Another ccsight holding the writer lock blocks the catch-up,
            // not the reading: the existing index is still searchable, and
            // hits are remapped by path, so its staleness only misses the
            // newest messages. Without this, search falls to a file scan.
            Err(_) => {
                if let Some((index, _)) = derived::SearchIndex::open_for_read(&groups) {
                    let _ = tx.send(Arc::new(index));
                }
            }
        }
    });
}

pub(crate) use text::format_number;

pub(crate) use summary::update_jsonl_custom_title;

#[cfg(test)]
include!("main_tests.rs");
