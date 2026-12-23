#[cfg(test)]
pub mod helpers {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use chrono::{NaiveDate, Utc};

    use crate::aggregator::{DailyGroup, ModelTokens, SessionInfo};
    use crate::state::TextInput;

    /// Default `SessionInfo` skeleton — every field zeroed/empty. Other helpers
    /// in this module mutate the bits they care about, keeping each helper
    /// focused on its discriminating fields rather than re-listing 18 defaults.
    fn default_session() -> SessionInfo {
        SessionInfo {
            verified_cwd: None,
            file_path: PathBuf::from("/tmp/test.jsonl"),
            project_name: String::new(),
            git_branch: None,
            session_first_timestamp: Utc::now(),
            day_first_timestamp: Utc::now(),
            day_last_timestamp: Utc::now(),
            day_input_tokens: 0,
            day_output_tokens: 0,
            day_user_msgs: 0,
            day_prompts: 0,
            day_tool_errors: 0,
            day_tool_successes: 0,
            day_assistant_msgs: 0,
            day_tokens_by_model: HashMap::new(),
            day_hourly_activity: HashMap::new(),
            day_hourly_work_tokens: HashMap::new(),
            day_tool_usage: HashMap::new(),
            day_language_usage: HashMap::new(),
            day_extension_usage: HashMap::new(),
            summary: None,
            custom_title: None,
            ai_title: None,
            last_user_message: None,
            first_user_message: None,
            model: None,
            is_subagent: false,
            parent_path: None,
            is_continued: false,
            line_churn: Default::default(),
        }
    }

    pub fn make_session(project: &str, summary: Option<&str>, branch: Option<&str>) -> SessionInfo {
        // Synthesize a unique-per-session file_path so callers that build
        // multiple sessions per group don't collide on the default `/tmp/test.jsonl`.
        // perform_search dedupes by file_path, so without this fixture sessions
        // sharing a path would disappear from the result set.
        let path = format!(
            "/tmp/test/{}/{}.jsonl",
            project.replace('/', "_"),
            branch.unwrap_or("none")
        );
        SessionInfo {
            file_path: PathBuf::from(path),
            project_name: project.to_string(),
            git_branch: branch.map(std::string::ToString::to_string),
            day_input_tokens: 1000,
            day_output_tokens: 500,
            summary: summary.map(std::string::ToString::to_string),
            ..default_session()
        }
    }

    pub fn make_session_with_tokens(
        project: &str,
        input_tokens: u64,
        output_tokens: u64,
        model: &str,
    ) -> SessionInfo {
        let mut tokens_by_model = HashMap::new();
        tokens_by_model.insert(
            model.to_string(),
            ModelTokens {
                input_tokens,
                output_tokens,
                cache_creation_tokens: 0,
                cache_read_tokens: 0,
                cache_creation_5m_tokens: 0,
                cache_creation_1h_tokens: 0,
                non_standard_speed: false,
            },
        );
        SessionInfo {
            project_name: project.to_string(),
            day_input_tokens: input_tokens,
            day_output_tokens: output_tokens,
            day_tokens_by_model: tokens_by_model,
            model: Some(model.to_string()),
            ..default_session()
        }
    }

    pub fn make_daily_group(date: NaiveDate, sessions: Vec<SessionInfo>) -> DailyGroup {
        DailyGroup { date, sessions }
    }

    pub fn live_session_fixture(
        id: &str,
        cwd: &str,
        status: Option<&str>,
        updated_at_secs_ago: i64,
    ) -> crate::infrastructure::live_sessions::LiveSession {
        use chrono::Utc;
        use std::path::PathBuf;
        crate::infrastructure::live_sessions::LiveSession {
            session_id: id.to_string(),
            jsonl_path: Some(PathBuf::from(format!("/tmp/{id}.jsonl"))),
            cwd: PathBuf::from(cwd),
            name: None,
            status: status.map(str::to_string),
            waiting_for: None,
            pid: 0,
            started_at: None,
            updated_at: Some(Utc::now() - chrono::Duration::seconds(updated_at_secs_ago)),
            jsonl_mtime: None,
            is_live: status.is_some(),
            was_recently_live: false,
        }
    }

    pub fn make_test_app_state(groups: Vec<DailyGroup>) -> crate::AppState {
        let daily_costs: Vec<(NaiveDate, f64)> = groups.iter().map(|g| (g.date, 1.0)).collect();
        // The figures fold from the groups, as a load folds them: a view never
        // shows a count its own groups would not produce.
        let stats = crate::aggregator::Stats::from_groups(&groups);

        let mut state = crate::AppState {
            needs_draw: false,
            tab: crate::Tab::Dashboard,
            pins: crate::pins::Pins::empty(),
            conv_list_mode: crate::ConvListMode::Day,
            conv_back: None,
            stats: stats.clone(),
            total_cost: daily_costs.len() as f64,
            model_costs: Vec::new(),
            aggregated_model_tokens: HashMap::new(),
            models_without_pricing: std::collections::HashSet::new(),
            daily_groups: groups.clone(),
            daily_costs: daily_costs.clone(),
            selected_day: 0,
            selected_session: 0,
            active_popup: crate::ActivePopup::None,
            live_active: Vec::new(),
            live_paused: Vec::new(),
            live_selected: 0,
            last_input_at: None,
            live_scroll: 0,
            live_paused_scroll: 0,
            live_has_snapshot_history: false,
            live_sessions_task: None,
            live_processes: Default::default(),
            process_scanner: None,
            live_last_update: None,
            live_polled_at: None,
            live_cache: crate::state::LiveCaches::new(),
            prior_run_alive: std::collections::HashMap::new(),
            live_view_snapshot_offset: 0,
            live_past_sessions: Vec::new(),
            live_past_snapshot_meta: None,
            live_past_snapshot_total: 0,
            // Mirror production: build the cumulative cache from the same groups
            // so Live-tab render tests see real lifetime totals, not zeros.
            live_cumulative: crate::aggregator::cumulative_owned_by_path(&groups),
            live_pane_mode: crate::LivePaneMode::Split,
            session_titles: crate::aggregator::meta_by_path(&groups)
                .into_iter()
                .filter_map(|(p, m)| m.display_title().map(|t| (p.to_path_buf(), t.to_string())))
                .collect(),
            show_conversation: false,
            summary_content: String::new(),
            summary_type: None,
            daily_panel: crate::state::DailyPanel::Sessions,
            generating_summary: false,
            summary_task: None,
            loading: false,
            error: None,
            cache_stats: None,
            dashboard_panel: crate::DashPanel::Costs,
            dashboard_scroll: crate::state::PerPanel::default(),
            activity_weeks_back: 0,
            activity_heatmap_moved: false,
            dashboard_viewport: crate::state::PerPanel::default(),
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
            search_history: crate::search_history::SearchHistory::default(),
            mcp_status: Vec::new(),
            configured_resources: crate::infrastructure::ConfiguredResources::default(),
            tool_last_used: HashMap::new(),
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
            data_limit: 0,
            animation_frame: 0,
            retention_warning: None,
            retention_warning_dismissed: false,
            session_detail_recent: None,
            session_detail_recent_task: None,
            session_detail_recent_for: None,
            session_detail_cache: None,
            insights_panel: crate::InsightsPanel::Metrics,
            insights_months_back: 0,
            stack_start: crate::StackStart::default(),
            toast_message: None,
            toast_time: None,
            toast_warning: false,
            panes: Vec::new(),
            active_pane_index: None,
            session_list_hidden: false,
            layout: crate::LayoutAreas::default(),
            period_filter: crate::PeriodFilter::All,
            project_filter: None,
            project_list: Vec::new(),
            project_rows: None,
            project_popup_sort: crate::state::ProjectSort::default(),
            project_labels: HashMap::new(),
            original_daily_groups: groups,
            verified_project_paths: std::collections::HashMap::new(),
            original_daily_costs: daily_costs.clone(),
            original_stats: stats,
            original_total_cost: daily_costs.len() as f64,
            original_model_costs: Vec::new(),
            original_aggregated_model_tokens: HashMap::new(),
            dashboard_projects_sort: crate::state::RankSort::default(),
            dashboard_models_sort: crate::state::RankSort::default(),
            models_detail_offset: 0,
            dashboard_ecosystem_sort: crate::state::RankSort::default(),
            dashboard_languages_sort: crate::state::RankSort::default(),
        };
        // Derived exactly as a data load derives it, so a popup under test
        // sees the project rows the real one would.
        state.rebuild_project_list();
        state
    }

    /// One assistant response: (file, day, hour, model, input, output,
    /// cache write, cache read). Files 0-1 sit in one project, 2-3 in another.
    pub type UsageRow = (usize, u32, u32, usize, u64, u64, u64, u64);

    pub fn usage_rows() -> impl proptest::strategy::Strategy<Value = Vec<UsageRow>> {
        proptest::collection::vec(
            (
                0usize..4,
                0u32..6,
                0u32..24,
                0usize..2,
                0u64..100_000,
                0u64..100_000,
                0u64..100_000,
                0u64..100_000,
            ),
            0..24,
        )
    }

    /// The per-day slices the one entry walk builds from `rows` written as
    /// transcripts, files in `order`; nothing is left on disk.
    pub fn walk_usage_rows(rows: &[UsageRow], order: &[usize]) -> Vec<DailyGroup> {
        use std::io::Write;
        static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let run = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ccsight-usage-{}-{run}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        const MODELS: [&str; 2] = ["claude-opus-4-8", "claude-sonnet-4-6"];
        let mut files = Vec::new();
        for &idx in order {
            let project = if idx < 2 { "a" } else { "b" };
            let path = dir
                .join(format!("-p-{project}"))
                .join(format!("s{idx}.jsonl"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut f = std::fs::File::create(&path).unwrap();
            for (i, &(file, day, hour, model, inp, out, cw, cr)) in rows.iter().enumerate() {
                if file != idx {
                    continue;
                }
                let model = MODELS[model];
                let day = day + 1;
                writeln!(
                    f,
                    r#"{{"type":"assistant","uuid":"u{i}","timestamp":"2026-01-{day:02}T{hour:02}:00:00Z","sessionId":"s{idx}","cwd":"/p/{project}","requestId":"req-{i}","message":{{"id":"msg-{i}","role":"assistant","model":"{model}","content":[{{"type":"text","text":"x"}}],"usage":{{"input_tokens":{inp},"output_tokens":{out},"cache_creation_input_tokens":{cw},"cache_read_input_tokens":{cr},"cache_creation":{{"ephemeral_5m_input_tokens":{cw},"ephemeral_1h_input_tokens":0}}}}}}}}"#
                )
                .unwrap();
            }
            files.push(path);
        }
        let mut cache = Some(crate::infrastructure::Cache::new_empty());
        let groups =
            crate::aggregator::DailyGrouper::group_by_date_with_shared_cache(&files, &mut cache);
        let _ = std::fs::remove_dir_all(&dir);
        groups
    }
}
