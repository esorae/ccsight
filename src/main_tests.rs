mod tests {
    use super::*;
    use crate::ui::{
        parse_text_with_code_blocks, render_text_with_highlighting,
        render_tool_result_with_highlighting, TextSegment,
    };
    use chrono::Datelike;
    use std::time::Instant;
use crate::handlers::pane::extract_selected_text_from_buffer;
use crate::handlers::dispatch::dismiss_overlay;
use crate::handlers::search::return_to_search;

    /// A walk from an empty cache, then one rebuilding every file from that
    /// cache after a disk-shape round trip; nothing reaches disk. The count is
    /// files the second walk re-parsed: one that changed in between is no
    /// cache rebuild, so a comparison over it proves nothing.
    fn fresh_then_cached(
        files: &[std::path::PathBuf],
    ) -> (
        Vec<crate::aggregator::DailyGroup>,
        Vec<crate::aggregator::DailyGroup>,
        usize,
    ) {
        let mut cache = Some(crate::infrastructure::Cache::new_empty());
        let fresh = DailyGrouper::group_by_date_with_shared_cache(files, &mut cache);
        let mut cache = cache.map(crate::infrastructure::Cache::through_disk_shape);
        let (cached, counts) = DailyGrouper::group_by_date_counted(files, &mut cache);
        (fresh, cached, counts.parsed_files)
    }

    /// Real files not written in the last ten minutes — ones a live session is
    /// unlikely to touch while a comparison runs.
    fn quiet_files(files: Vec<std::path::PathBuf>) -> Vec<std::path::PathBuf> {
        let quiet = std::time::Duration::from_secs(600);
        let now = std::time::SystemTime::now();
        files
            .into_iter()
            .filter(|p| {
                std::fs::metadata(p)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|age| age >= quiet)
            })
            .collect()
    }

    /// Every per-slice field a view reads, keyed by day and transcript, with
    /// maps sorted so HashMap order can't differ between two equal walks.
    fn slice_digest(
        groups: &[crate::aggregator::DailyGroup],
    ) -> std::collections::BTreeMap<(chrono::NaiveDate, std::path::PathBuf), String> {
        fn sorted<K: Ord + std::fmt::Debug, V: std::fmt::Debug>(
            m: &std::collections::HashMap<K, V>,
        ) -> String {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by(|a, b| a.0.cmp(b.0));
            format!("{v:?}")
        }
        groups
            .iter()
            .flat_map(|g| g.sessions.iter().map(move |s| (g.date, s)))
            .map(|(date, s)| {
                let digest = format!(
                    "{:?}",
                    (
                        (s.day_input_tokens, s.day_output_tokens, sorted(&s.day_tokens_by_model)),
                        (s.day_user_msgs, s.day_prompts, s.day_assistant_msgs),
                        (s.day_tool_errors, s.day_tool_successes, s.line_churn),
                        (sorted(&s.day_tool_usage), sorted(&s.day_language_usage)),
                        (sorted(&s.day_extension_usage), sorted(&s.day_hourly_activity)),
                        (sorted(&s.day_hourly_work_tokens), s.day_first_timestamp, s.day_last_timestamp),
                        (&s.project_name, &s.git_branch, &s.model, s.is_subagent, &s.parent_path),
                        (&s.summary, &s.custom_title, &s.ai_title),
                        (&s.first_user_message, &s.last_user_message, &s.verified_cwd),
                        (s.session_first_timestamp, s.is_continued),
                    )
                );
                ((date, s.file_path.clone()), digest)
            })
            .collect()
    }

    #[test]
    fn test_format_number() {
        // Under 1K
        assert_eq!(format_number(0), "0");
        assert_eq!(format_number(500), "500");
        assert_eq!(format_number(999), "999");

        // 1K - 10K (2 decimal places)
        assert_eq!(format_number(1000), "1.00K");
        assert_eq!(format_number(1500), "1.50K");
        assert_eq!(format_number(6800), "6.80K");
        assert_eq!(format_number(9500), "9.50K");

        // 10K - 100K (1 decimal place)
        assert_eq!(format_number(10000), "10.0K");
        assert_eq!(format_number(10900), "10.9K");
        assert_eq!(format_number(99500), "99.5K");

        // 100K - 1M (no decimal)
        assert_eq!(format_number(100000), "100K");
        assert_eq!(format_number(500000), "500K");
        assert_eq!(format_number(961400), "961K");
        assert_eq!(format_number(999_499), "999K");
        assert_eq!(format_number(999_500), "1.00M");
        assert_eq!(format_number(999_999_999), "1.00B");
        assert_eq!(format_number(9_999), "10.0K");
        assert_eq!(format_number(99_999), "100K");

        // 1M - 10M (2 decimal places)
        assert_eq!(format_number(1000000), "1.00M");
        assert_eq!(format_number(1500000), "1.50M");
        assert_eq!(format_number(6800000), "6.80M");
        assert_eq!(format_number(9500000), "9.50M");

        // 10M - 100M (1 decimal place)
        assert_eq!(format_number(10000000), "10.0M");
        assert_eq!(format_number(10900000), "10.9M");

        // 100M - 1B (no decimal)
        assert_eq!(format_number(100000000), "100M");
        assert_eq!(format_number(500000000), "500M");

        // 1B - 10B (2 decimal places)
        assert_eq!(format_number(1000000000), "1.00B");
        assert_eq!(format_number(1500000000), "1.50B");
        assert_eq!(format_number(9500000000), "9.50B");

        // 10B - 100B (1 decimal place)
        assert_eq!(format_number(10000000000), "10.0B");

        // 100B+ (no decimal)
        assert_eq!(format_number(100000000000), "100B");
    }

    /// The developer's cache, read but never written: `load_data` saves the
    /// cache it aggregates with, and a test build with a different
    /// `CACHE_VERSION` would leave the installed release a cache it rejects.
    fn files_walked(data: &LoadedData) -> usize {
        data.cache_stats.cached_files + data.cache_stats.parsed_files
    }

    fn real_cache_read_only() -> crate::infrastructure::Cache {
        crate::infrastructure::Cache::load() // lint-ok: real-cache
            .unwrap_or_else(|_| crate::infrastructure::Cache::new_empty())
            .read_only()
    }

    #[test]
    fn test_load_data_performance() {
        let result = load_data_with(20, real_cache_read_only()).unwrap();
        if files_walked(&result) == 0 {
            return; // No data available (CI environment)
        }
        assert!(files_walked(&result) <= 20);
    }

    #[test]
    #[ignore] // Deletes cache file — run manually with `cargo test -- --ignored`
    fn test_cache_speedup() {
        // Every version's file: the run below reads the current one.
        let _ = crate::infrastructure::Cache::clear_all();

        let start1 = Instant::now();
        let result1 = load_data(20).unwrap(); // lint-ok: real-cache
        let duration1 = start1.elapsed();
        // No ~/.claude data on this runner → nothing to cache or time; no-op
        // like the other real-data #[ignore] tests so the release ignored-test
        // job stays green on a clean runner.
        if files_walked(&result1) == 0 {
            return;
        }
        let _cache1 = result1.cache_stats;

        let start2 = Instant::now();
        let result2 = load_data(20); // lint-ok: real-cache
        let duration2 = start2.elapsed();
        let cache2 = result2.unwrap().cache_stats;

        assert!(cache2.cached_files > 0, "Second load should use cache");
        assert!(
            duration2 < duration1 || duration2.as_millis() < 500,
            "Cached load ({duration2:?}) should be faster than uncached ({duration1:?})"
        );
    }

    #[test]
    fn test_load_data_integration() {
        let result = load_data_with(5, real_cache_read_only()).unwrap();
        if files_walked(&result) == 0 {
            return; // No data available (CI environment)
        }

        assert!(!result.stats.project_stats.is_empty());
        assert!(
            result.models_without_pricing.is_empty(),
            "Models without pricing: {:?}",
            result.models_without_pricing
        );

        let groups = &result.daily_groups;
        assert!(!groups.is_empty());
        for i in 1..groups.len() {
            assert!(groups[i - 1].date >= groups[i].date);
        }
    }

    /// Real-data twin of `fresh_and_cached_walks_agree_on_fixture`: a fresh
    /// parse and a rebuild from the cache it wrote must agree EXACTLY over
    /// `~/.claude`. Recently written files are excluded (live sessions) and the
    /// rest are identity-checked afterwards; if any moved, the run is inconclusive.
    #[test]
    #[ignore = "real-data agreement check — reads all of ~/.claude; run via --ignored"]
    fn test_fresh_and_cached_walks_agree_on_real_data() {
        use std::time::{Duration, SystemTime};
        // A filter, not a tolerance: a file untouched this long is unlikely to
        // be mid-write, and the post-run identity check catches any that was.
        const QUIET: Duration = Duration::from_secs(600);

        let all = crate::infrastructure::FileDiscovery::find_jsonl_files_with_limit(0).unwrap();
        if all.is_empty() {
            return;
        }
        let identity =
            |p: &std::path::Path| std::fs::metadata(p).ok().map(|m| (m.modified().ok(), m.len()));
        let now = SystemTime::now();
        let (files, hot): (Vec<_>, Vec<_>) = all.into_iter().partition(|p| {
            identity(p)
                .and_then(|(m, _)| m)
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age >= QUIET)
        });
        let before: Vec<_> = files.iter().map(|p| identity(p)).collect();

        let started = Instant::now();
        let (fresh, cached, reparsed) = fresh_then_cached(&files);
        let elapsed = started.elapsed();

        let moved = files
            .iter()
            .zip(&before)
            .filter(|(p, b)| identity(p) != **b)
            .count();
        // The premises the result rests on, so a run that excluded most of
        // the data or ran far longer than usual is visibly weaker.
        println!(
            "real-data agreement: compared {} files, excluded {} written in the last {}s, \
             {} moved mid-run, {:.0}s",
            files.len(),
            hot.len(),
            QUIET.as_secs(),
            moved,
            elapsed.as_secs_f64()
        );
        assert!(
            moved == 0 && reparsed == 0,
            "inconclusive: {moved} file(s) changed while the passes ran, so the totals are \
             not comparable — nothing is claimed either way. Re-run when no session is writing."
        );
        assert_eq!(
            slice_digest(&fresh),
            slice_digest(&cached),
            "a cache rebuild diverged from the fresh parse on a frozen input set"
        );
    }

    #[test]
    #[ignore = "perf measurement — run via --ignored --nocapture"]
    fn measure_per_tab_draw() {
        let data = load_data_with(0, real_cache_read_only()).unwrap();
        if files_walked(&data) == 0 {
            return;
        }
        let mut state = crate::AppState::new_initial(0);
        state.apply_loaded_data(data);
        let slices: usize = state
            .original_daily_groups
            .iter()
            .map(|g| g.sessions.len())
            .sum();

        let render_once = |state: &mut crate::AppState| {
            let backend = ratatui::backend::TestBackend::new(140, 45);
            let mut terminal = ratatui::Terminal::new(backend).unwrap();
            terminal.draw(|f| crate::ui::draw(f, state)).unwrap();
        };

        // Populate live_active from real session paths so the Live tab actually
        // indexes cum_map — an empty list lets release DCE elide the build and
        // underreport the Live draw cost.
        let paths: Vec<std::path::PathBuf> = state
            .original_daily_groups
            .iter()
            .flat_map(|g| g.sessions.iter().map(|s| s.file_path.clone()))
            .take(20)
            .collect();
        state.live_active = paths
            .into_iter()
            .enumerate()
            .map(|(i, p)| crate::infrastructure::live_sessions::LiveSession {
                session_id: format!("s{i}"),
                jsonl_path: Some(p.clone()),
                cwd: p.parent().unwrap_or(&p).to_path_buf(),
                name: None,
                status: Some("busy".to_string()),
                waiting_for: None,
                pid: 0,
                started_at: None,
                updated_at: Some(chrono::Utc::now()),
                jsonl_mtime: Some(chrono::Utc::now()),
                is_live: true,
                was_recently_live: false,
            })
            .collect();

        let iters = 30u32;
        for (tab, name) in [
            (crate::Tab::Dashboard, "Dashboard"),
            (crate::Tab::Daily, "Daily"),
            (crate::Tab::Insights, "Insights"),
            (crate::Tab::Live, "Live"),
        ] {
            state.tab = tab;
            render_once(&mut state); // warm
            let start = std::time::Instant::now();
            for _ in 0..iters {
                render_once(&mut state);
            }
            println!("draw {} ({} slices): {:?}/frame", name, slices, start.elapsed() / iters);
        }
    }

    /// Deterministic, fast per-commit twin of the real-data check above. A
    /// fixture exercises the divergence-prone paths: cross-file
    /// `(msg_id, requestId)` dedup, a subagent (`isSidechain`), the cache
    /// 5m/1h split, two models. Static data → fresh and cached must agree
    /// EXACTLY and the deduped totals are known, so it also pins absolute values.
    #[test]
    fn fresh_and_cached_walks_agree_on_fixture() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("ccsight_agree_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // `projA` sorts before `projB`, so A1's hash is inserted first and
        // B1 (its cross-file duplicate) is the one skipped — but the deduped
        // TOTAL is identical either way (the two rows carry equal usage).
        let file_a = dir.join("projA.jsonl");
        let file_b = dir.join("projB.jsonl");
        let mut fa = std::fs::File::create(&file_a).unwrap();
        writeln!(
            fa,
            r#"{{"type":"user","uuid":"ua1","timestamp":"2026-01-01T10:00:00Z","sessionId":"sess-a","cwd":"/tmp/projA","message":{{"role":"user","content":"hi"}}}}"#
        )
        .unwrap();
        writeln!(
            fa,
            r#"{{"type":"assistant","uuid":"aa1","parentUuid":"ua1","timestamp":"2026-01-01T10:00:01Z","sessionId":"sess-a","requestId":"req-1","message":{{"id":"msg-1","role":"assistant","model":"claude-opus-4-8","content":[{{"type":"text","text":"r1"}}],"usage":{{"input_tokens":1000,"output_tokens":500,"cache_creation_input_tokens":300,"cache_read_input_tokens":200,"cache_creation":{{"ephemeral_5m_input_tokens":200,"ephemeral_1h_input_tokens":100}}}}}}}}"#
        )
        .unwrap();
        writeln!(
            fa,
            r#"{{"type":"assistant","uuid":"aa2","parentUuid":"aa1","timestamp":"2026-01-01T10:00:02Z","sessionId":"sess-a","requestId":"req-2","message":{{"id":"msg-2","role":"assistant","model":"claude-sonnet-4-20250514","content":[{{"type":"text","text":"r2"}}],"usage":{{"input_tokens":50,"output_tokens":20}}}}}}"#
        )
        .unwrap();
        let mut fb = std::fs::File::create(&file_b).unwrap();
        writeln!(
            fb,
            r#"{{"type":"user","uuid":"ub1","timestamp":"2026-01-01T11:00:00Z","sessionId":"sess-b","cwd":"/tmp/projB","message":{{"role":"user","content":"hi"}}}}"#
        )
        .unwrap();
        // Cross-file duplicate of req-1/msg-1 → billed once.
        writeln!(
            fb,
            r#"{{"type":"assistant","uuid":"ab1","parentUuid":"ub1","timestamp":"2026-01-01T11:00:01Z","sessionId":"sess-b","requestId":"req-1","message":{{"id":"msg-1","role":"assistant","model":"claude-opus-4-8","content":[{{"type":"text","text":"dup"}}],"usage":{{"input_tokens":1000,"output_tokens":500,"cache_creation_input_tokens":300,"cache_read_input_tokens":200,"cache_creation":{{"ephemeral_5m_input_tokens":200,"ephemeral_1h_input_tokens":100}}}}}}}}"#
        )
        .unwrap();
        // Subagent (isSidechain) — must be included identically in both totals.
        writeln!(
            fb,
            r#"{{"type":"assistant","uuid":"ab2","parentUuid":"ab1","timestamp":"2026-01-01T11:00:02Z","sessionId":"sess-b","isSidechain":true,"requestId":"req-3","message":{{"id":"msg-3","role":"assistant","model":"claude-opus-4-8","content":[{{"type":"text","text":"sub"}}],"usage":{{"input_tokens":100,"output_tokens":40}}}}}}"#
        )
        .unwrap();

        let files = vec![file_a, file_b];
        let (groups, cached, reparsed) = fresh_then_cached(&files);
        assert_eq!(reparsed, 0, "the second walk re-parsed instead of hitting");
        assert_eq!(slice_digest(&groups), slice_digest(&cached), "cache rebuild diverged");
        let stats = crate::aggregator::Stats::from_groups(&groups);
        let s = &stats.total_tokens;

        // Absolute totals after dedup (req-1/msg-1 counted once):
        // input 1000+50+100, output 500+20+40, cache_w 300, cache_r 200.
        assert_eq!(s.input_tokens, 1150, "deduped input total");
        assert_eq!(s.output_tokens, 560, "deduped output total");
        assert_eq!(s.cache_creation_tokens, 300, "deduped cache_w total");
        assert_eq!(s.cache_read_tokens, 200, "deduped cache_r total");
        assert_eq!(s.cache_creation_5m_tokens, 200, "5m split");
        assert_eq!(s.cache_creation_1h_tokens, 100, "1h split");

        // Overview's total (priced once per model over the folded totals) and
        // the Costs panel's sum (priced per session-day-model) round
        // differently — pin that they reconcile to the same total.
        let calculator = CostCalculator::global();
        let overview_cost: f64 = calculator
            .calculate_costs_by_model(&stats.model_tokens)
            .iter()
            .map(|(_, c)| c)
            .sum();
        let daily_panel_cost: f64 = groups
            .iter()
            .flat_map(|g| &g.sessions)
            .flat_map(|s| &s.day_tokens_by_model)
            .filter_map(|(model, tokens)| calculator.calculate_cost(tokens, Some(model.as_str())))
            .sum();
        assert!(
            (overview_cost - daily_panel_cost).abs() < 0.001,
            "Overview cost {overview_cost} must match Costs-panel sum {daily_panel_cost}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Sample of real `~/.claude` JSONL files: the oldest + newest by mtime
    /// (most likely to carry schema drift — old fields vs newest schema) plus a
    /// time-seeded random middle slice, so each run checks a different set of
    /// real shapes. Empty (→ caller no-ops) on CI / a fresh checkout with no
    /// data. Nothing leaves the machine; the test reads but never commits.
    fn sample_real_jsonl(max_random: usize, boundary: usize) -> Vec<std::path::PathBuf> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let Ok(home) = std::env::var("HOME") else {
            return vec![];
        };
        let pattern = format!("{home}/.claude/projects/*/*.jsonl");
        let mut files: Vec<std::path::PathBuf> = glob::glob(&pattern)
            .map(|g| g.filter_map(std::result::Result::ok).collect())
            .unwrap_or_default();
        if files.is_empty() {
            return vec![];
        }
        files.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        let n = files.len();
        let b = boundary.min(n);
        let mut sample: Vec<std::path::PathBuf> = Vec::new();
        sample.extend(files.iter().take(b).cloned());
        sample.extend(files.iter().rev().take(b).cloned());
        if n > 2 * b {
            // Seeded by wall-clock nanos so the middle slice varies per run; the
            // assertion is *agreement* (holds for any correct sample), so the
            // randomness broadens shape coverage over runs without flaking.
            let seed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos()) as u64;
            let mut mid: Vec<std::path::PathBuf> = files[b..n - b].to_vec();
            mid.sort_by_key(|p| {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                seed.hash(&mut h);
                p.hash(&mut h);
                h.finish()
            });
            sample.extend(mid.into_iter().take(max_random));
        }
        sample.sort();
        sample.dedup();
        sample
    }

    /// Real-data twin kept in the per-commit gate: fresh vs cached over a
    /// SAMPLE of real files (not `load_data`-ing everything). Catches shapes the
    /// hand-built fixture can't anticipate; no-ops on CI. The pre-push hook runs
    /// the `#[ignore]`d exhaustive all-files version over ALL of `~/.claude`.
    #[test]
    fn fresh_and_cached_walks_agree_on_sampled_real_files() {
        // Small sample keeps this in the per-commit gate; the time-seeded
        // randomness broadens shape coverage across runs.
        let sample = quiet_files(sample_real_jsonl(12, 2));
        if sample.is_empty() {
            return;
        }
        let (fresh, cached, reparsed) = fresh_then_cached(&sample);
        if reparsed > 0 {
            return; // A sampled file changed between the walks: inconclusive.
        }
        assert_eq!(
            slice_digest(&fresh),
            slice_digest(&cached),
            "a cache rebuild diverged from the fresh parse on sampled real files"
        );
    }

    #[test]
    #[ignore]
    fn bench_search_index() {
        let _ = derived::SearchIndex::clear_index(); // lint-ok: real-index
        let result = load_data_with(0, real_cache_read_only()).unwrap();
        if result.daily_groups.is_empty() {
            return;
        }
        let groups = &result.daily_groups;
        let session_count: usize = groups
            .iter()
            .map(|g| g.user_sessions().count())
            .sum();
        println!("Sessions: {session_count}");

        let start = Instant::now();
        let index = derived::SearchIndex::update_or_build(groups).unwrap(); // lint-ok: real-index
        let build_time = start.elapsed();
        println!("Index build: {build_time:?}");

        let queries = ["cargo", "hello", "commit", "error", "ratatui", "日本語テスト"];
        println!("\n--- Search breakdown ---");
        for q in &queries {
            let start = Instant::now();
            let results = index.search(q, 200, 50);
            let total = start.elapsed();
            println!("'{q}': {total:?} total, {} results", results.len());
        }

        println!("\n--- Warm search (2nd call) ---");
        for q in &queries {
            let start = Instant::now();
            let results = index.search(q, 200, 50);
            let total = start.elapsed();
            println!("'{q}': {total:?} total, {} results", results.len());
        }

        println!("\n--- Fallback regex path ---");
        let special_queries = ["cargo build", "hello world", "fn main()", "state.search_"];
        for q in &special_queries {
            let start = Instant::now();
            let results = index.search(q, 200, 50);
            let total = start.elapsed();
            println!("'{q}': {total:?} total, {} results", results.len());
        }

        println!("\n--- Linear scan comparison ---");
        let start = Instant::now();
        let mut linear_count = 0;
        let mut searched = 0;
        for group in groups {
            for session in group.user_sessions() {
                if searched >= 100 { break; }
                if search::search_session_content(&session.file_path, "cargo").is_some() {
                    linear_count += 1;
                }
                searched += 1;
            }
        }
        let linear_time = start.elapsed();
        println!("Linear 'cargo' ({searched} files): {linear_time:?} ({linear_count} matches)");

        println!("\n--- 2nd update_or_build (no changes) ---");
        let start = Instant::now();
        let _index2 = derived::SearchIndex::update_or_build(groups).unwrap(); // lint-ok: real-index
        println!("Open existing: {:?}", start.elapsed());
    }

    #[test]
    fn test_parse_text_with_code_blocks_simple() {
        let text = "Hello\n```rust\nfn main() {}\n```\nWorld";
        let segments = parse_text_with_code_blocks(text);

        assert_eq!(segments.len(), 3);

        match &segments[0] {
            TextSegment::Plain(s) => assert_eq!(s, "Hello"),
            _ => panic!("Expected Plain segment"),
        }

        match &segments[1] {
            TextSegment::Code { lang, content } => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert_eq!(content, "fn main() {}");
            }
            _ => panic!("Expected Code segment"),
        }

        match &segments[2] {
            TextSegment::Plain(s) => assert_eq!(s, "World"),
            _ => panic!("Expected Plain segment"),
        }
    }

    #[test]
    fn test_parse_text_with_code_blocks_multiple() {
        let text = "```rust\nlet x = 1;\n```\nText\n```python\nprint('hi')\n```";
        let segments = parse_text_with_code_blocks(text);

        assert_eq!(
            segments.len(),
            3,
            "segments: {:?}",
            segments
                .iter()
                .map(|s| match s {
                    TextSegment::Plain(p) => format!("Plain({p:?})"),
                    TextSegment::Code { lang, content } =>
                        format!("Code({lang:?}, {content:?})"),
                })
                .collect::<Vec<_>>()
        );

        match &segments[0] {
            TextSegment::Code { lang, content } => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert_eq!(content, "let x = 1;");
            }
            _ => panic!("Expected Code segment"),
        }

        match &segments[1] {
            TextSegment::Plain(s) => assert_eq!(s, "Text"),
            _ => panic!("Expected Plain segment"),
        }

        match &segments[2] {
            TextSegment::Code { lang, content } => {
                assert_eq!(lang.as_deref(), Some("python"));
                assert_eq!(content, "print('hi')");
            }
            _ => panic!("Expected Code segment"),
        }
    }

    #[test]
    fn test_parse_text_with_code_blocks_no_lang() {
        let text = "```\nsome code\n```";
        let segments = parse_text_with_code_blocks(text);

        assert_eq!(segments.len(), 1);

        match &segments[0] {
            TextSegment::Code { lang, content } => {
                assert!(lang.is_none());
                assert_eq!(content, "some code");
            }
            _ => panic!("Expected Code segment"),
        }
    }

    #[test]
    fn test_parse_text_with_code_blocks_real_jsonl() {
        let text = "コードブロックの例:\n```rust\nfn create_dedup_hash(entry: &LogEntry) -> Option<String> {\n    let request_id = entry.request_id.as_ref()?;\n    Some(format!(\"{}:{}\", message_id, request_id))\n}\n```\n改善点を説明します。";
        let segments = parse_text_with_code_blocks(text);

        assert_eq!(segments.len(), 3);

        match &segments[0] {
            TextSegment::Plain(s) => assert!(s.contains("コードブロックの例")),
            _ => panic!("Expected Plain segment"),
        }

        match &segments[1] {
            TextSegment::Code { lang, content } => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert!(content.contains("create_dedup_hash"));
                assert!(content.contains("Option<String>"));
            }
            _ => panic!("Expected Code segment"),
        }

        match &segments[2] {
            TextSegment::Plain(s) => assert!(s.contains("改善点")),
            _ => panic!("Expected Plain segment"),
        }
    }

    #[test]
    fn test_render_text_with_highlighting() {
        let text = "Hello\n```rust\nfn main() {\n    println!(\"test\");\n}\n```\nWorld";
        let (lines, flags) = render_text_with_highlighting(text, 80, usize::MAX);

        println!("Rendered {} lines:", lines.len());
        for (i, line) in lines.iter().enumerate() {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            println!("Line {i}: {text}");
        }

        assert_eq!(lines.len(), flags.len());
        assert!(lines.len() >= 7, "Should have at least 7 lines (plain + code header + 3 code lines + code footer + plain)");

        let all_text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.as_ref())
            .collect();
        assert!(all_text.contains("Hello"));
        assert!(all_text.contains("rust"));
        assert!(all_text.contains("fn main()"));
        assert!(all_text.contains("World"));
    }

    #[test]
    fn test_highlighting_with_actual_jsonl_text() {
        let text = "全コードを確認しました。レビュー結果をまとめます。\n\n---\n\n## コードレビュー\n\n### 1. 重複エントリ除外\n\n**良い点:**\n- `HashSet`を使った効率的な重複検出\n\n**改善点:**\n```rust\nfn create_dedup_hash(entry: &LogEntry) -> Option<String> {\n    let request_id = entry.request_id.as_ref()?;\n    let message_id = entry.message.as_ref()?.id.as_ref()?;\n    Some(format!(\"{}:{}\", message_id, request_id))\n}\n```\n- 毎回`format!`で文字列を生成";

        let segments = parse_text_with_code_blocks(text);
        println!("Segments: {}", segments.len());

        let mut found_code = false;
        for (i, seg) in segments.iter().enumerate() {
            match seg {
                TextSegment::Plain(p) => println!("Segment {}: Plain({} chars)", i, p.len()),
                TextSegment::Code { lang, content } => {
                    println!(
                        "Segment {}: Code(lang={:?}, {} chars)",
                        i,
                        lang,
                        content.len()
                    );
                    found_code = true;
                    assert_eq!(lang.as_deref(), Some("rust"));
                    assert!(content.contains("create_dedup_hash"));
                }
            }
        }

        assert!(found_code, "Should find at least one code block");

        let (lines, _flags) = render_text_with_highlighting(text, 80, usize::MAX);
        println!("\nRendered {} lines", lines.len());

        let all_text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.as_ref())
            .collect();

        assert!(
            all_text.contains("コードレビュー"),
            "Should contain Japanese text"
        );
        assert!(all_text.contains("rust"), "Should contain language label");
        assert!(
            all_text.contains("create_dedup_hash"),
            "Should contain function name"
        );
    }

    #[test]
    fn test_render_tool_result_with_highlighting() {
        let content = "The file /home/user/project/src/main.rs has been updated. Here's the result of running `cat -n` on a snippet of the edited file:\n     1→use std::io;\n     2→\n     3→fn main() {\n     4→    println!(\"Hello\");\n     5→}\n";

        let (lines, _flags) = render_tool_result_with_highlighting(content, 80);

        println!("Rendered {} lines:", lines.len());
        for (i, line) in lines.iter().enumerate() {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            println!("Line {i}: {text}");
        }

        assert!(lines.len() >= 5, "Should have at least 5 lines");

        let all_text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.as_ref())
            .collect();

        assert!(all_text.contains("use std::io"), "Should contain code");
        assert!(all_text.contains("fn main()"), "Should contain function");
        assert!(
            all_text.contains("1→") || all_text.contains("→"),
            "Should contain line numbers"
        );
    }

    #[test]
    fn test_parse_custom_single_date() {
        let f = PeriodFilter::parse_custom("2026-02-15").unwrap();  // lint-ok: date-literal
        match f {
            PeriodFilter::Custom(start, Some(end)) => {
                assert_eq!(start, NaiveDate::from_ymd_opt(2026, 2, 15).unwrap());  // lint-ok: date-literal
                assert_eq!(end, NaiveDate::from_ymd_opt(2026, 2, 15).unwrap());  // lint-ok: date-literal
            }
            _ => panic!("expected Custom with same start/end"),
        }
    }

    #[test]
    fn test_parse_custom_year_month() {
        let f = PeriodFilter::parse_custom("2026-02").unwrap();
        match f {
            PeriodFilter::Custom(start, Some(end)) => {
                assert_eq!(start, NaiveDate::from_ymd_opt(2026, 2, 1).unwrap());  // lint-ok: date-literal
                assert_eq!(end, NaiveDate::from_ymd_opt(2026, 2, 28).unwrap());  // lint-ok: date-literal
            }
            _ => panic!("expected Custom with month range"),
        }
    }

    #[test]
    fn test_parse_custom_year_month_december() {
        let f = PeriodFilter::parse_custom("2025-12").unwrap();
        match f {
            PeriodFilter::Custom(start, Some(end)) => {
                assert_eq!(start, NaiveDate::from_ymd_opt(2025, 12, 1).unwrap());  // lint-ok: date-literal
                assert_eq!(end, NaiveDate::from_ymd_opt(2025, 12, 31).unwrap());  // lint-ok: date-literal
            }
            _ => panic!("expected Custom with december range"),
        }
    }

    #[test]
    fn test_parse_custom_leap_year_february() {
        let f = PeriodFilter::parse_custom("2024-02").unwrap();
        match f {
            PeriodFilter::Custom(start, Some(end)) => {
                assert_eq!(start, NaiveDate::from_ymd_opt(2024, 2, 1).unwrap());  // lint-ok: date-literal
                assert_eq!(end, NaiveDate::from_ymd_opt(2024, 2, 29).unwrap());  // lint-ok: date-literal
            }
            _ => panic!("expected leap year feb range"),
        }
    }

    #[test]
    fn test_parse_custom_range() {
        let f = PeriodFilter::parse_custom("2026-01-01..2026-01-31").unwrap();  // lint-ok: date-literal
        match f {
            PeriodFilter::Custom(start, Some(end)) => {
                assert_eq!(start, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());  // lint-ok: date-literal
                assert_eq!(end, NaiveDate::from_ymd_opt(2026, 1, 31).unwrap());  // lint-ok: date-literal
            }
            _ => panic!("expected Custom range"),
        }
    }

    #[test]
    fn test_parse_custom_range_with_spaces() {
        let f = PeriodFilter::parse_custom("  2026-01-01 .. 2026-01-31  ").unwrap();  // lint-ok: date-literal
        match f {
            PeriodFilter::Custom(start, Some(end)) => {
                assert_eq!(start, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());  // lint-ok: date-literal
                assert_eq!(end, NaiveDate::from_ymd_opt(2026, 1, 31).unwrap());  // lint-ok: date-literal
            }
            _ => panic!("expected Custom range with trimmed spaces"),
        }
    }

    #[test]
    fn test_parse_custom_invalid_garbage() {
        assert!(PeriodFilter::parse_custom("abc").is_none());
    }

    #[test]
    fn test_parse_custom_invalid_month() {
        assert!(PeriodFilter::parse_custom("2026-13").is_none());
    }

    #[test]
    fn test_parse_custom_empty_string() {
        assert!(PeriodFilter::parse_custom("").is_none());
    }

    #[test]
    fn test_parse_custom_invalid_date() {
        assert!(PeriodFilter::parse_custom("2026-02-30").is_none());  // lint-ok: date-literal
    }

    #[test]
    fn test_date_range_label_all() {
        assert_eq!(PeriodFilter::All.date_range_label(), "");
    }

    #[test]
    fn test_date_range_label_today() {
        let label = PeriodFilter::Today.date_range_label();
        assert!(label.starts_with('('));
        assert!(label.ends_with(')'));
    }

    #[test]
    fn test_date_range_label_custom_range() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();  // lint-ok: date-literal
        let end = NaiveDate::from_ymd_opt(2026, 1, 31).unwrap();  // lint-ok: date-literal
        let label = PeriodFilter::Custom(start, Some(end)).date_range_label();
        assert!(label.contains("01-01"));
        assert!(label.contains("01-31"));
    }

    #[test]
    fn test_period_filter_date_range_all() {
        let (start, end) = PeriodFilter::All.date_range();
        assert!(start.is_none());
        assert!(end.is_none());
    }

    #[test]
    fn test_period_filter_date_range_last_month() {
        let (start, end) = PeriodFilter::LastMonth.date_range();
        assert!(start.is_some());
        assert!(end.is_some());
        let s = start.unwrap();
        let e = end.unwrap();
        assert_eq!(s.day(), 1);
        assert!(e >= s);
    }

    #[test]
    fn test_apply_filter_no_filter_restores_original() {
        use crate::test_helpers::helpers::*;
        let today = chrono::Local::now().date_naive();
        let groups = vec![
            make_daily_group(today, vec![make_session("~/projects/a", None, None)]),
            make_daily_group(
                today - chrono::Duration::days(5),
                vec![make_session("~/projects/b", None, None)],
            ),
        ];
        let mut state = make_test_app_state(groups);
        state.period_filter = PeriodFilter::All;
        state.project_filter = None;
        state.apply_filter();
        assert_eq!(state.daily_groups.len(), 2);
    }

    #[test]
    fn test_apply_filter_project_only() {
        use crate::test_helpers::helpers::*;
        let today = chrono::Local::now().date_naive();
        let groups = vec![make_daily_group(
            today,
            vec![
                make_session_with_tokens("~/projects/alpha", 1000, 500, "claude-sonnet-4-20250514"),
                make_session_with_tokens("~/projects/beta", 2000, 800, "claude-sonnet-4-20250514"),
            ],
        )];
        let mut state = make_test_app_state(groups);
        state.project_filter = Some("~/projects/alpha".to_string());
        state.apply_filter();

        assert_eq!(state.daily_groups.len(), 1);
        assert_eq!(state.daily_groups[0].sessions.len(), 1);
        assert_eq!(
            state.daily_groups[0].sessions[0].project_name,
            "~/projects/alpha"
        );
    }

    #[test]
    fn test_apply_filter_project_removes_empty_groups() {
        use crate::test_helpers::helpers::*;
        let today = chrono::Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let groups = vec![
            make_daily_group(today, vec![make_session("~/projects/alpha", None, None)]),
            make_daily_group(yesterday, vec![make_session("~/projects/beta", None, None)]),
        ];
        let mut state = make_test_app_state(groups);
        state.project_filter = Some("~/projects/alpha".to_string());
        state.apply_filter();

        assert_eq!(state.daily_groups.len(), 1);
        assert_eq!(state.daily_groups[0].date, today);
    }

    #[test]
    fn test_apply_filter_period_and_project_combined() {
        use crate::test_helpers::helpers::*;
        let today = chrono::Local::now().date_naive();
        let old = today - chrono::Duration::days(60);
        let groups = vec![
            make_daily_group(
                today,
                vec![
                    make_session("~/projects/alpha", None, None),
                    make_session("~/projects/beta", None, None),
                ],
            ),
            make_daily_group(old, vec![make_session("~/projects/alpha", None, None)]),
        ];
        let mut state = make_test_app_state(groups);
        state.period_filter = PeriodFilter::Last30d;
        state.project_filter = Some("~/projects/alpha".to_string());
        state.apply_filter();

        assert_eq!(state.daily_groups.len(), 1);
        assert_eq!(state.daily_groups[0].sessions.len(), 1);
        assert_eq!(
            state.daily_groups[0].sessions[0].project_name,
            "~/projects/alpha"
        );
    }

    #[test]
    fn test_apply_filter_resets_selected_day_when_out_of_bounds() {
        use crate::test_helpers::helpers::*;
        let today = chrono::Local::now().date_naive();
        let groups = vec![
            make_daily_group(today, vec![make_session("~/projects/a", None, None)]),
            make_daily_group(
                today - chrono::Duration::days(1),
                vec![make_session("~/projects/b", None, None)],
            ),
        ];
        let mut state = make_test_app_state(groups);
        state.selected_day = 5;
        state.project_filter = Some("~/projects/a".to_string());
        state.apply_filter();

        assert!(state.selected_day < state.daily_groups.len());
    }

    #[test]
    fn test_rebuild_project_list() {
        use crate::test_helpers::helpers::*;
        let today = chrono::Local::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let groups = vec![
            make_daily_group(
                today,
                vec![
                    make_session_with_tokens("~/projects/big", 5000, 3000, "sonnet"),
                    make_session_with_tokens("~/projects/small", 100, 50, "sonnet"),
                ],
            ),
            make_daily_group(
                yesterday,
                vec![make_session_with_tokens("~/projects/big", 2000, 1000, "sonnet")],
            ),
        ];
        let mut state = make_test_app_state(groups);
        state.rebuild_project_list();

        assert_eq!(state.project_list.len(), 2);
        assert_eq!(state.project_list[0].0, "~/projects/big");
        assert!(state.project_list[0].1 > state.project_list[1].1);
        assert_eq!(state.project_list[0].2, today);
    }

    #[test]
    fn test_rebuild_project_list_includes_subagents() {
        // Subagent sessions in their own bucket must appear: project_stats (dashboard
        // panel) and apply_filter both include subagents, and excluding them here
        // would make the project popup understate the total relative to the panel.
        use crate::test_helpers::helpers::*;
        let today = chrono::Local::now().date_naive();
        let mut subagent = make_session("~/projects/agent-task", None, None);
        subagent.is_subagent = true;
        let groups = vec![make_daily_group(
            today,
            vec![make_session("~/projects/main", None, None), subagent],
        )];
        let mut state = make_test_app_state(groups);
        state.rebuild_project_list();

        assert_eq!(state.project_list.len(), 2);
        let names: Vec<&String> = state.project_list.iter().map(|(n, _, _)| n).collect();
        assert!(names.iter().any(|n| n.as_str() == "~/projects/main"));
        assert!(names.iter().any(|n| n.as_str() == "~/projects/agent-task"));
    }

    fn make_buffer(width: u16, height: u16, lines: &[&str]) -> ratatui::buffer::Buffer {
        let area = ratatui::layout::Rect::new(0, 0, width, height);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        for (row, line) in lines.iter().enumerate() {
            buf.set_string(0, row as u16, line, ratatui::style::Style::default());
        }
        buf
    }

    #[test]
    fn test_extract_ascii_single_line() {
        let buf = make_buffer(20, 3, &["Hello, World!       ", "Second line         "]);
        let sel = (0, 0, 12, 0);
        let text = extract_selected_text_from_buffer(&sel, &buf, None, None, 0, 0);
        assert_eq!(text, "Hello, World!");
    }

    #[test]
    fn test_extract_ascii_multi_line() {
        let buf = make_buffer(20, 3, &["Hello               ", "World               "]);
        let sel = (0, 0, 19, 1);
        let text = extract_selected_text_from_buffer(&sel, &buf, None, None, 0, 0);
        assert_eq!(text, "Hello\nWorld");
    }

    #[test]
    fn test_extract_cjk_no_extra_spaces() {
        let buf = make_buffer(20, 2, &["自動スクロール      "]);
        let sel = (0, 0, 19, 0);
        let text = extract_selected_text_from_buffer(&sel, &buf, None, None, 0, 0);
        assert_eq!(text, "自動スクロール");
    }

    #[test]
    fn test_extract_cjk_mixed_with_ascii() {
        let buf = make_buffer(30, 2, &["Hello自動World      "]);
        let sel = (0, 0, 29, 0);
        let text = extract_selected_text_from_buffer(&sel, &buf, None, None, 0, 0);
        assert_eq!(text, "Hello自動World");
    }

    #[test]
    fn test_extract_cjk_partial_selection() {
        let buf = make_buffer(20, 2, &["あいうえお          "]);
        let sel = (2, 0, 7, 0);
        let text = extract_selected_text_from_buffer(&sel, &buf, None, None, 0, 0);
        assert_eq!(text, "いうえ");
    }

    #[test]
    fn test_extract_with_clamp_area() {
        let buf = make_buffer(
            40,
            5,
            &[
                "│ sidebar │content line 1               ",
                "│ sidebar │content line 2               ",
                "│ sidebar │content line 3               ",
            ],
        );
        let conv_area = ratatui::layout::Rect::new(11, 0, 29, 3);
        let sel = (11, 0, 39, 2);
        let text = extract_selected_text_from_buffer(&sel, &buf, Some(conv_area), None, 0, 0);
        assert_eq!(text, "content line 1\ncontent line 2\ncontent line 3");
    }

    #[test]
    fn test_extract_clamp_excludes_outside_rows() {
        let buf = make_buffer(
            30,
            5,
            &[
                "header                        ",
                "content A                     ",
                "content B                     ",
                "footer                        ",
            ],
        );
        let conv_area = ratatui::layout::Rect::new(0, 1, 30, 2);
        let sel = (0, 1, 29, 2);
        let text = extract_selected_text_from_buffer(&sel, &buf, Some(conv_area), None, 0, 0);
        assert_eq!(text, "content A\ncontent B");
    }

    #[test]
    fn test_extract_clamp_not_applied_when_start_outside() {
        let buf = make_buffer(
            40,
            3,
            &[
                "│ sidebar │ content                     ",
                "│ sidebar │ more                        ",
            ],
        );
        let conv_area = ratatui::layout::Rect::new(11, 0, 29, 2);
        let sel = (0, 0, 39, 1);
        let text = extract_selected_text_from_buffer(&sel, &buf, Some(conv_area), None, 0, 0);
        assert!(text.contains("sidebar"));
    }

    #[test]
    fn test_extract_reversed_selection() {
        let buf = make_buffer(20, 2, &["Hello World         "]);
        let sel = (10, 0, 0, 0);
        let text = extract_selected_text_from_buffer(&sel, &buf, None, None, 0, 0);
        assert_eq!(text, "Hello World");
    }

    #[test]
    fn test_extract_trailing_empty_lines_removed() {
        let buf = make_buffer(20, 5, &["Hello", "World", "   ", "   "]);
        let sel = (0, 0, 19, 3);
        let text = extract_selected_text_from_buffer(&sel, &buf, None, None, 0, 0);
        assert_eq!(text, "Hello\nWorld");
    }

    #[test]
    fn test_join_conversation_lines_word_wrap() {
        let lines = vec![
            "  This is a very long line that was word".to_string(),
            "  wrapped by the renderer".to_string(),
        ];
        let flags = vec![false, true];
        let text = join_conversation_lines(&lines, &flags, 0);
        assert_eq!(text, "This is a very long line that was word wrapped by the renderer");
    }

    #[test]
    fn test_join_conversation_lines_preserves_paragraph_break() {
        let lines = vec![
            "  Short line".to_string(),
            "  Another line".to_string(),
        ];
        let flags = vec![false, false];
        let text = join_conversation_lines(&lines, &flags, 0);
        assert_eq!(text, "Short line\nAnother line");
    }

    #[test]
    fn test_join_conversation_lines_strips_arrow_prefix() {
        let lines = vec![
            "▶ First message".to_string(),
            "  continuation".to_string(),
        ];
        let flags = vec![false, false];
        let text = join_conversation_lines(&lines, &flags, 0);
        assert_eq!(text, "First message\ncontinuation");
    }

    #[test]
    fn test_join_conversation_lines_strips_body_indent_keeps_content_indent() {
        // Compact body line = marker(2) + hang-indent(2) + content. With
        // body_indent=2 the hang-indent is dropped but the content's own
        // leading whitespace (e.g. code indentation) survives.
        let lines = vec!["    fn foo".to_string(), "        nested".to_string()];
        let flags = vec![false, false];
        assert_eq!(
            join_conversation_lines(&lines, &flags, 2),
            "fn foo\n    nested"
        );
        // body_indent=0 (full mode / popup) strips only the marker.
        assert_eq!(
            join_conversation_lines(&lines, &flags, 0),
            "  fn foo\n      nested"
        );
    }

    #[test]
    fn test_join_conversation_lines_cjk_word_wrap() {
        let lines = vec![
            "  あいうえおかきくけこさしすせそたちつてと".to_string(),
            "  なにぬねの".to_string(),
        ];
        let flags = vec![false, true];
        let text = join_conversation_lines(&lines, &flags, 0);
        assert_eq!(
            text,
            "あいうえおかきくけこさしすせそたちつてと なにぬねの"
        );
    }

    #[test]
    fn test_join_conversation_lines_empty() {
        let lines: Vec<String> = vec![];
        let flags: Vec<bool> = vec![];
        let text = join_conversation_lines(&lines, &flags, 0);
        assert_eq!(text, "");
    }

    #[test]
    fn test_join_conversation_lines_empty_lines_between() {
        let lines = vec![
            "  Paragraph one end that fills the width".to_string(),
            String::new(),
            "  Paragraph two".to_string(),
        ];
        let flags = vec![false, false, false];
        let text = join_conversation_lines(&lines, &flags, 0);
        assert_eq!(text, "Paragraph one end that fills the width\n\nParagraph two");
    }

    #[test]
    fn test_extract_with_wrap_flags_removes_newlines() {
        let buf = make_buffer(20, 2, &[
            "  hello world this",
            "  is a test",
        ]);
        let conv_area = ratatui::layout::Rect::new(0, 0, 20, 2);
        let flags = vec![false, true];
        let sel = (0, 0, 19, 1);
        let text = extract_selected_text_from_buffer(&sel, &buf, Some(conv_area), Some(&flags), 0, 0);
        assert_eq!(text, "hello world this is a test");
    }

    #[test]
    fn test_extract_with_wrap_flags_preserves_real_newlines() {
        let buf = make_buffer(20, 2, &[
            "  line one",
            "  line two",
        ]);
        let conv_area = ratatui::layout::Rect::new(0, 0, 20, 2);
        let flags = vec![false, false];
        let sel = (0, 0, 19, 1);
        let text = extract_selected_text_from_buffer(&sel, &buf, Some(conv_area), Some(&flags), 0, 0);
        assert_eq!(text, "line one\nline two");
    }

    #[test]
    fn test_extract_with_wrap_flags_scroll_offset() {
        let buf = make_buffer(20, 2, &[
            "  wrapped line",
            "  continuation",
        ]);
        let conv_area = ratatui::layout::Rect::new(0, 0, 20, 2);
        let flags: Vec<bool> = vec![false; 5].into_iter()
            .chain(vec![false, true])
            .collect();
        let sel = (0, 0, 19, 1);
        let text = extract_selected_text_from_buffer(&sel, &buf, Some(conv_area), Some(&flags), 5, 0);
        assert_eq!(text, "wrapped line continuation");
    }

    #[test]
    fn test_extract_with_wrap_flags_cjk() {
        let buf = make_buffer(24, 2, &[
            "  あいうえおかきくけこ",
            "  さしすせそ",
        ]);
        let conv_area = ratatui::layout::Rect::new(0, 0, 24, 2);
        let flags = vec![false, true];
        let sel = (0, 0, 23, 1);
        let text = extract_selected_text_from_buffer(&sel, &buf, Some(conv_area), Some(&flags), 0, 0);
        assert_eq!(text, "あいうえおかきくけこ さしすせそ");
    }

    // ── Property tests: aggregation totals ─────────────────────────────────────
    // An independent oracle alongside the fresh-vs-cached differential: both
    // come from the one entry walk, so a bug there moves them in lockstep.
    mod agg_prop {
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(48))]

            // Independent per-entry re-sum (computed here, via neither
            // aggregator) equals the folded total. Unique request/message
            // ids prevent dedup so every usage bills once. The breakdown is
            // always present: a non-empty one is the cache write, an empty one
            // leaves the flat field as 5m, so the column matches the cost.
            #[test]
            fn stats_total_equals_independent_resum(
                rows in proptest::collection::vec(
                    (
                        0u64..1_000_000,
                        0u64..1_000_000,
                        0u64..1_000_000,
                        0u64..1_000_000,
                        0u64..1_000_000,
                        0u64..1_000_000,
                    ),
                    0..16,
                ),
            ) {
                use std::io::Write;
                let dir = std::env::temp_dir()
                    .join(format!("ccsight-prop-agg-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                let file = dir.join("proj.jsonl");
                let mut f = std::fs::File::create(&file).unwrap();
                let (mut ni, mut no, mut ncw, mut ncr, mut n5, mut n1) =
                    (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
                for (i, (inp, out, cw, cr, e5, e1)) in rows.iter().enumerate() {
                    ni += inp;
                    no += out;
                    ncr += cr;
                    let (m5, h1) = if e5 + e1 > 0 { (*e5, *e1) } else { (*cw, 0) };
                    ncw += m5 + h1;
                    n5 += m5;
                    n1 += h1;
                    writeln!(
                        f,
                        r#"{{"type":"assistant","uuid":"u{i}","timestamp":"2026-01-01T10:00:00Z","sessionId":"s","requestId":"req-{i}","message":{{"id":"msg-{i}","role":"assistant","model":"claude-opus-4-8","content":[{{"type":"text","text":"x"}}],"usage":{{"input_tokens":{inp},"output_tokens":{out},"cache_creation_input_tokens":{cw},"cache_read_input_tokens":{cr},"cache_creation":{{"ephemeral_5m_input_tokens":{e5},"ephemeral_1h_input_tokens":{e1}}}}}}}}}"#
                    )
                    .unwrap();
                }
                drop(f);
                let files = vec![file];
                let walk = || {
                    let mut cache = Some(crate::infrastructure::Cache::new_empty());
                    crate::aggregator::Stats::from_groups(
                        &crate::aggregator::DailyGrouper::group_by_date_with_shared_cache(&files, &mut cache),
                    )
                };
                let stats = walk();
                let stats2 = walk();
                let _ = std::fs::remove_dir_all(&dir);
                let t = &stats.total_tokens;
                prop_assert_eq!(t.input_tokens, ni, "input");
                prop_assert_eq!(t.output_tokens, no, "output");
                prop_assert_eq!(t.cache_creation_tokens, ncw, "cache_creation");
                prop_assert_eq!(t.cache_read_tokens, ncr, "cache_read");
                prop_assert_eq!(t.cache_creation_5m_tokens, n5, "5m");
                prop_assert_eq!(t.cache_creation_1h_tokens, n1, "1h");
                // Determinism: re-aggregating identical input yields identical totals.
                prop_assert_eq!(stats2.total_tokens.input_tokens, t.input_tokens);
                prop_assert_eq!(
                    stats2.total_tokens.cache_creation_tokens,
                    t.cache_creation_tokens
                );
            }
        }
    }

    // ── Metamorphic properties: how the figures move with their input ─────────
    // The re-sum above pins one total against an oracle; these pin how folds
    // relate across a split, a filter and a reordering, which no single
    // expected value can check.
    mod metamorphic {
        use crate::aggregator::{cost_summary, DailyGroup, Stats, TokenStats};
        use crate::test_helpers::helpers::{make_test_app_state, usage_rows, walk_usage_rows};
        use proptest::prelude::*;

        type Six = [u64; 6];
        fn six(t: &TokenStats) -> Six {
            [
                t.input_tokens,
                t.output_tokens,
                t.cache_creation_tokens,
                t.cache_read_tokens,
                t.cache_creation_5m_tokens,
                t.cache_creation_1h_tokens,
            ]
        }
        fn plus(a: Six, b: Six) -> Six {
            std::array::from_fn(|i| a[i] + b[i])
        }
        fn close(a: f64, b: f64) -> bool {
            (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
        }
        const ALL: [usize; 4] = [0, 1, 2, 3];

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(48))]

            // A period filter keeps some days; the days it drops hold the
            // rest. Sums split exactly, and a session spanning both halves
            // counts once in the whole.
            #[test]
            fn splitting_the_days_splits_every_sum(
                rows in usage_rows(),
                keep in proptest::collection::vec(any::<bool>(), 8),
            ) {
                let all = walk_usage_rows(&rows, &ALL);
                let half = |kept: bool| -> Vec<DailyGroup> {
                    all.iter()
                        .enumerate()
                        .filter(|(i, _)| keep[i % keep.len()] == kept)
                        .map(|(_, g)| g.clone())
                        .collect()
                };
                let (a, b) = (half(true), half(false));
                let (sa, sb, s) = (Stats::from_groups(&a), Stats::from_groups(&b), Stats::from_groups(&all));
                prop_assert_eq!(plus(six(&sa.total_tokens), six(&sb.total_tokens)), six(&s.total_tokens));
                for (model, t) in &s.model_tokens {
                    let part = |st: &Stats| st.model_tokens.get(model).map_or([0; 6], six);
                    prop_assert_eq!(plus(part(&sa), part(&sb)), six(t), "{}", model);
                }
                prop_assert!(close(cost_summary(&a).total + cost_summary(&b).total, cost_summary(&all).total));
                prop_assert!(s.total_sessions_count <= sa.total_sessions_count + sb.total_sessions_count);
                prop_assert!(s.total_sessions_count >= sa.total_sessions_count.max(sb.total_sessions_count));
            }

            // Every session has one project, so the project filters partition
            // the view: each is no larger than the whole and together they
            // are the whole, sessions included.
            #[test]
            fn the_project_filters_partition_the_view(rows in usage_rows()) {
                let groups = walk_usage_rows(&rows, &ALL);
                let whole_cost = cost_summary(&groups).total;
                let mut state = make_test_app_state(groups);
                let whole = (six(&state.stats.total_tokens), state.stats.total_sessions_count);
                let projects: Vec<String> = state.project_list.iter().map(|p| p.0.clone()).collect();
                let (mut tokens, mut sessions, mut cost) = ([0; 6], 0, 0.0);
                for project in projects {
                    state.project_filter = Some(project);
                    state.apply_filter();
                    let part = six(&state.stats.total_tokens);
                    prop_assert!((0..6).all(|i| part[i] <= whole.0[i]));
                    prop_assert!(state.stats.total_sessions_count <= whole.1);
                    tokens = plus(tokens, part);
                    sessions += state.stats.total_sessions_count;
                    cost += state.total_cost;
                }
                prop_assert_eq!(tokens, whole.0);
                prop_assert_eq!(sessions, whole.1);
                prop_assert!(close(cost, whole_cost));
            }

            // Nothing a figure means depends on the order files are read or
            // days and sessions are listed in.
            #[test]
            fn the_order_of_files_days_and_sessions_changes_no_figure(rows in usage_rows()) {
                let forward = walk_usage_rows(&rows, &ALL);
                let reversed_files = walk_usage_rows(&rows, &[3, 2, 1, 0]);
                let mut reversed_lists = forward.clone();
                reversed_lists.reverse();
                for g in &mut reversed_lists {
                    g.sessions.reverse();
                }
                let s = Stats::from_groups(&forward);
                let costs = cost_summary(&forward);
                for other in [&reversed_files, &reversed_lists] {
                    let o = Stats::from_groups(other);
                    prop_assert_eq!(&o.total_tokens, &s.total_tokens);
                    prop_assert_eq!(&o.model_tokens, &s.model_tokens);
                    prop_assert_eq!(o.total_sessions_count, s.total_sessions_count);
                    let other_costs = cost_summary(other);
                    prop_assert!(close(other_costs.total, costs.total));
                    let mut a = costs.daily.clone();
                    let mut b = other_costs.daily.clone();
                    a.sort_by_key(|d| d.0);
                    b.sort_by_key(|d| d.0);
                    prop_assert_eq!(a.len(), b.len());
                    for (x, y) in a.iter().zip(&b) {
                        prop_assert!(x.0 == y.0 && close(x.1, y.1));
                    }
                }
            }
        }
    }

    // An index hit names a session, not a day. A session active today and on
    // previous days must land on today under `filter:today`; landing on its
    // oldest day drops it from the very period it was active in.
    #[test]
    fn an_index_hit_on_a_multi_day_session_survives_a_period_filter() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let today = chrono::Local::now().date_naive();
        let older = today - chrono::Duration::days(5);
        let at = |p: &str| {
            let mut s = make_session("~/projects/a", None, None);
            s.file_path = std::path::PathBuf::from(p);
            s
        };
        let groups = vec![
            make_daily_group(today, vec![at("/s/long")]),
            make_daily_group(older, vec![at("/s/long")]),
        ];
        let mut state = make_test_app_state(groups);
        state.search_mode = true;
        state.search_input.text = "needle filter:today".to_string();
        let (tx, rx) = mpsc::channel();
        tx.send(vec![search::SearchResult {
            // Positions the index captured; the stored path is what counts.
            day_idx: 1,
            session_idx: 0,
            snippet: Some("needle".to_string()),
            match_type: search::SearchMatchType::Content,
            session_path: Some("/s/long".to_string()),
            message_date: None,
        }])
        .unwrap();
        state.search_task = Some((rx, state.search_input.text.clone()));
        poll_search_task(&mut state);
        assert_eq!(state.search_results.len(), 1, "the session was dropped");
        assert_eq!(state.search_results[0].day_idx, 0, "not placed on today");
    }

    fn live(id: &str) -> crate::infrastructure::live_sessions::LiveSession {
        crate::infrastructure::live_sessions::LiveSession {
            session_id: id.to_string(),
            jsonl_path: None,
            cwd: std::path::PathBuf::from("/tmp/proj"),
            name: None,
            status: None,
            waiting_for: None,
            pid: 1,
            started_at: None,
            updated_at: None,
            jsonl_mtime: None,
            is_live: true,
            was_recently_live: false,
        }
    }

    #[test]
    fn a_wheel_in_a_single_pane_live_mode_stays_on_that_panes_rows() {
        let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        state.tab = Tab::Live;
        state.live_active = vec![live("a"), live("b")];
        state.live_paused = vec![live("p")];
        state.live_pane_mode = crate::LivePaneMode::ActiveOnly;
        state.live_selected = 1;
        crate::handlers::mouse::handle_mouse_scroll(&mut state, 5, 5, false);
        assert_eq!(state.live_selected, 1, "wheel reached a hidden paused row");

        state.live_pane_mode = crate::LivePaneMode::PausedOnly;
        state.live_selected = 2;
        crate::handlers::mouse::handle_mouse_scroll(&mut state, 5, 5, true);
        assert_eq!(state.live_selected, 2, "wheel reached a hidden active row");
    }

    // A click-away closes the search exactly as Esc does: a result set left
    // behind a closed popup keeps a file scan running and the ↑ history
    // cursor mid-walk.
    #[test]
    fn a_click_away_closes_the_search_like_esc() {
        let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        state.search_mode = true;
        state.search_select_all = true;
        state.search_saved_state = Some((Tab::Insights, 0, 0, false));
        dismiss_overlay(&mut state);
        assert!(!state.search_mode);
        assert!(!state.search_select_all);
        assert!(state.tab == Tab::Insights, "back where `/` was pressed");
    }

    // A result list emptied while a hit was previewed (a data reload clears
    // it) comes back filled for the query, not blank until the next edit.
    #[test]
    fn returning_from_a_preview_refills_an_emptied_result_list() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let day = chrono::Local::now().date_naive();
        let mut state = crate::test_helpers::helpers::make_test_app_state(vec![make_daily_group(
            day,
            vec![make_session("~/proj-x", None, None)],
        )]);
        state.search_input.set("proj-x".to_string());
        state.search_saved_state = Some((Tab::Dashboard, 0, 0, false));
        state.search_preview_mode = true;
        state.show_conversation = true;
        state.search_results.clear();
        return_to_search(&mut state);
        assert!(state.search_mode);
        assert_eq!(state.search_results.len(), 1, "the query's hits are back");
    }

    // Opening a hit leaves the content search running, so its later hits are
    // in the list on the way back.
    #[test]
    fn opening_a_search_hit_keeps_the_content_search_running() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let day = chrono::Local::now().date_naive();
        let mut state = crate::test_helpers::helpers::make_test_app_state(vec![make_daily_group(
            day,
            vec![make_session("~/proj-x", None, None)],
        )]);
        state.search_input.set("proj-x".to_string());
        crate::handlers::search::rerun_search(&mut state, |_| {});
        let (_tx, rx) = mpsc::channel();
        state.search_task = Some((rx, state.search_input.text.clone()));
        state.searching = true;
        crate::handlers::keyboard::open_search_hit(&mut state, |_| {});
        assert!(state.search_task.is_some() && state.searching);
    }

    #[test]
    fn closing_a_search_preview_returns_to_the_results_and_q_ends_it() {
        let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        let enter_preview = |state: &mut AppState| {
            state.search_saved_state = Some((Tab::Insights, 0, 0, false));
            state.search_preview_mode = true;
            state.show_conversation = true;
            state.tab = Tab::Daily;
            state.panes = vec![crate::ConversationPane::default()];
            state.active_pane_index = Some(0);
        };
        enter_preview(&mut state);
        dismiss_overlay(&mut state);
        assert!(state.search_mode, "click-away skipped the result list");
        assert!(!state.show_conversation);

        state.search_mode = false;
        enter_preview(&mut state);
        crate::handlers::keyboard::handle_conversation_key(
            &mut state,
            crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Char('Q')),
            |_| {},
            |_| {},
            |_, _| None,
            |_| 0,
        );
        assert!(!state.show_conversation);
        assert!(!state.search_preview_mode);
        assert!(state.search_saved_state.is_none(), "a later `/` would restore it");
    }

    /// Deliver one Live poll whose active rows arrive in `order`, each last
    /// active a minute before the one ahead of it, as the list sorts them.
    fn deliver_live_poll(state: &mut AppState, order: &[&str]) {
        let now = chrono::Utc::now();
        let rows = order.iter().enumerate().map(|(i, id)| {
            let mut s = live(id);
            s.jsonl_path = None;
            s.updated_at = Some(now - chrono::Duration::minutes(i as i64 + 1));
            s
        });
        let (tx, rx) = mpsc::channel();
        tx.send(crate::state::LivePoll {
            active: rows.collect(),
            paused: Vec::new(),
            caches: crate::state::LiveCaches::new(),
            processes: Default::default(),
            scanner: None,
        })
        .unwrap();
        state.live_sessions_task = Some(rx);
        poll_live_sessions_task(state);
    }

    fn live_ids(state: &AppState) -> Vec<String> {
        state.live_active.iter().map(|s| s.session_id.clone()).collect()
    }

    // A status flip re-sorts the rows every few seconds. While the reader is
    // steering they must not move; once idle they re-sort, and the cursor goes
    // with its session rather than staying on a row number.
    #[test]
    fn a_live_poll_holds_row_order_while_steering_and_follows_the_session_after() {
        let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        state.live_active = vec![live("a"), live("b"), live("c")];
        state.live_selected = 1; // on "b"

        state.last_input_at = Some(Instant::now());
        deliver_live_poll(&mut state, &["c", "a", "b"]);
        assert_eq!(live_ids(&state), ["a", "b", "c"], "rows moved while steering");
        assert_eq!(state.live_selected, 1);

        state.last_input_at = None;
        deliver_live_poll(&mut state, &["c", "a", "b"]);
        assert_eq!(live_ids(&state), ["c", "a", "b"], "idle rows must re-sort");
        assert_eq!(state.live_selected, 2, "the cursor stayed on a row number");
    }

    // With only one pane on screen, a session that crosses into the hidden one
    // must not drag the cursor off the rows the reader can see.
    #[test]
    fn a_live_poll_keeps_the_cursor_inside_the_visible_pane() {
        let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        state.live_pane_mode = crate::LivePaneMode::ActiveOnly;
        state.live_active = vec![live("a"), live("b"), live("c")];
        state.live_selected = 2; // on "c", which goes idle below
        let (tx, rx) = mpsc::channel();
        tx.send(crate::state::LivePoll {
            active: vec![live("a"), live("b")],
            paused: vec![live("c")],
            caches: crate::state::LiveCaches::new(),
            processes: Default::default(),
            scanner: None,
        })
        .unwrap();
        state.live_sessions_task = Some(rx);
        poll_live_sessions_task(&mut state);
        assert_eq!(state.live_selected, 1, "cursor left the active pane");
    }

    // The popup shows "content matches appear once the index is ready" while
    // the index builds; its arrival has to re-run the query, not wait for an edit.
    #[test]
    fn an_index_arriving_under_an_open_search_reruns_the_query() {
        let dir = std::env::temp_dir().join(format!("ccsight-idxarrive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let index = derived::SearchIndex::build_for_test(&dir, &[]).unwrap();
        let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
        state.search_mode = true;
        state.search_input.set("needle".to_string());
        let (tx, rx) = mpsc::channel();
        tx.send(std::sync::Arc::new(index)).unwrap();
        state.index_build_task = Some(rx);
        poll_index_build_task(&mut state);
        assert!(state.search_task.is_some(), "the open query was not re-run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Only an open query re-runs: a closed popup or one previewing a hit
    // keeps what it shows.
    #[test]
    fn an_index_arriving_without_an_open_query_runs_no_search() {
        for (search_mode, preview) in [(false, false), (true, true)] {
            let dir = std::env::temp_dir().join(format!(
                "ccsight-idxquiet-{}-{search_mode}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let index = derived::SearchIndex::build_for_test(&dir, &[]).unwrap();
            let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
            state.search_mode = search_mode;
            state.search_preview_mode = preview;
            state.search_input.set("needle".to_string());
            let (tx, rx) = mpsc::channel();
            tx.send(std::sync::Arc::new(index)).unwrap();
            state.index_build_task = Some(rx);
            poll_index_build_task(&mut state);
            assert!(state.search_task.is_none(), "{search_mode} {preview}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    // An index swap re-runs the open query from its metadata rows: merging
    // the new content hits onto the last ones listed every session twice.
    #[test]
    fn an_index_swap_relists_content_hits_instead_of_adding_them_again() {
        use crate::test_helpers::helpers::{make_daily_group, make_session};
        let dir = std::env::temp_dir().join(format!("ccsight-idxswap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let index = derived::SearchIndex::build_for_test(&dir, &[]).unwrap();
        let at = |p: &str| {
            let mut s = make_session("~/projects/a", None, None);
            s.file_path = std::path::PathBuf::from(p);
            s
        };
        let day = chrono::Local::now().date_naive();
        let mut state = crate::test_helpers::helpers::make_test_app_state(vec![make_daily_group(
            day,
            vec![at("/a"), at("/b")],
        )]);
        state.search_mode = true;
        state.search_input.set("needle".to_string());
        let hit = |i: usize, p: &str| crate::search::SearchResult {
            day_idx: 0,
            session_idx: i,
            snippet: None,
            match_type: crate::search::SearchMatchType::Content,
            session_path: Some(p.to_string()),
            message_date: None,
        };
        state.search_results = vec![hit(0, "/a"), hit(1, "/b")];
        state.search_selected = 1;
        let (tx, rx) = mpsc::channel();
        tx.send(std::sync::Arc::new(index)).unwrap();
        state.index_build_task = Some(rx);
        poll_index_build_task(&mut state);

        let (tx, rx) = mpsc::channel();
        tx.send(vec![hit(0, "/a"), hit(1, "/b")]).unwrap();
        state.search_task = Some((rx, state.search_input.text.clone()));
        poll_search_task(&mut state);
        assert_eq!(state.search_results.len(), 2, "each session listed once");
        assert_eq!(state.search_selected, 1, "the cursor stays on /b");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A reload can put a new day at the head of the list and re-sort the
    // session the reader is on to the top of its day. The cursor must stay on
    // that day and that session, not on the indices it had.
    #[test]
    fn a_data_reload_keeps_the_daily_cursor_on_its_day_and_session() {
        use crate::test_helpers::helpers::{make_daily_group, make_session, make_test_app_state};
        let day = chrono::Local::now().date_naive() - chrono::Duration::days(2);
        let at = |p: &str| {
            let mut s = make_session("~/projects/a", None, None);
            s.file_path = std::path::PathBuf::from(p);
            s
        };
        let mut state = make_test_app_state(vec![make_daily_group(day, vec![at("/a"), at("/b"), at("/c")])]);
        state.selected_day = 0;
        state.selected_session = 1; // on "/b"
        // Inside the rebuild throttle: the reload would otherwise start an
        // index build, and that writes the developer's real index.
        state.last_index_build = Some(Instant::now());

        let groups = vec![
            make_daily_group(day + chrono::Duration::days(1), vec![at("/new")]),
            make_daily_group(day, vec![at("/b"), at("/c"), at("/a")]),
        ];
        let data = LoadedData {
            stats: Default::default(),
            cost: 0.0,
            model_costs: Vec::new(),
            aggregated_model_tokens: Default::default(),
            models_without_pricing: Default::default(),
            daily_groups: groups,
            daily_costs: Vec::new(),
            cache_stats: crate::aggregator::CacheStats {
                cached_files: 0,
                parsed_files: 0,
            },
            signature: 0,
        };
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Some(data))).unwrap();
        state.data_reload_task = Some(rx);
        poll_data_reload_task(&mut state);

        assert_eq!(state.selected_day, 1, "left its day when a new one arrived");
        assert_eq!(state.selected_session, 0, "stayed on an index, not on /b");
    }
}

/// A reload delivering `groups`, inside the index-build throttle so the
/// reload does not write the developer's real index.
fn deliver_reload(state: &mut AppState, groups: Vec<crate::aggregator::DailyGroup>) {
    state.last_index_build = Some(Instant::now());
    let data = LoadedData {
        stats: Default::default(),
        cost: 0.0,
        model_costs: Vec::new(),
        aggregated_model_tokens: Default::default(),
        models_without_pricing: Default::default(),
        daily_groups: groups,
        daily_costs: Vec::new(),
        cache_stats: crate::aggregator::CacheStats {
            cached_files: 0,
            parsed_files: 0,
        },
        signature: 0,
    };
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(Some(data))).unwrap();
    state.data_reload_task = Some(rx);
    poll_data_reload_task(state);
}

fn session_at(path: &str, title: Option<&str>) -> crate::aggregator::SessionInfo {
    let mut s = crate::test_helpers::helpers::make_session("~/projects/a", None, None);
    s.file_path = std::path::PathBuf::from(path);
    s.custom_title = title.map(str::to_string);
    s
}

// Where `/` was pressed follows its day and session through a reload, so Esc
// returns there even after a new day pushed the old one down the list.
#[test]
fn the_search_origin_follows_its_session_through_a_reload() {
    use crate::test_helpers::helpers::{make_daily_group, make_test_app_state};
    let day = chrono::NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(); // lint-ok: date-literal
    let mut state = make_test_app_state(vec![make_daily_group(
        day,
        vec![session_at("/a", None), session_at("/b", None)],
    )]);
    state.search_input.set("zzz".to_string());
    state.search_saved_state = Some((Tab::Daily, 0, 1, false));
    state.search_preview_mode = true;
    deliver_reload(
        &mut state,
        vec![
            make_daily_group(day + chrono::Duration::days(1), vec![session_at("/new", None)]),
            make_daily_group(day, vec![session_at("/b", None), session_at("/a", None)]),
        ],
    );
    let (_, d, s, _) = state.search_saved_state.unwrap();
    assert_eq!((d, s), (1, 0), "still on /b of the original day");
}

// A content hit under the cursor before a reload is under it again once the
// rebuilt list's content hits arrive.
#[test]
fn a_reload_keeps_the_cursor_on_a_content_hit() {
    use crate::test_helpers::helpers::{make_daily_group, make_test_app_state};
    let day = chrono::Local::now().date_naive();
    let groups = || {
        vec![make_daily_group(
            day,
            vec![
                session_at("/a", Some("needle a")),
                session_at("/b", Some("needle b")),
                session_at("/c", None),
            ],
        )]
    };
    let mut state = make_test_app_state(groups());
    state.search_input.set("needle".to_string());
    state.search_mode = true;
    let content_hit = || crate::search::SearchResult {
        day_idx: 0,
        session_idx: 2,
        snippet: None,
        match_type: crate::search::SearchMatchType::Content,
        session_path: Some("/c".to_string()),
        message_date: None,
    };
    crate::handlers::search::rerun_search(&mut state, |_| {});
    state.search_results.push(content_hit());
    state.search_selected = 2;

    deliver_reload(&mut state, groups());
    assert_eq!(state.search_reselect.as_deref(), Some(std::path::Path::new("/c")));
    let (tx, rx) = mpsc::channel();
    tx.send(vec![content_hit()]).unwrap();
    state.search_task = Some((rx, state.search_input.text.clone()));
    poll_search_task(&mut state);
    assert_eq!(state.search_selected, 2, "back on /c, not on the first row");
    assert!(state.search_reselect.is_none());
}

// A reader at the bottom of a growing transcript stays at its bottom across
// a reload, even when the last row is an expanded tool run far taller than
// the pane; one reading higher up keeps the old place.
#[test]
fn a_reload_keeps_the_bottom_in_view_when_the_reader_was_there() {
    use crate::{ConversationBlock, ConversationMessage, ConversationPane};
    let msg = |blocks: Vec<ConversationBlock>| ConversationMessage {
        role: "assistant".to_string(),
        blocks,
        timestamp: Some("10:00".to_string()),
        timestamp_utc: None,
        model: None,
        tokens: None,
        billed: Vec::new(),
    };
    let run = |lines: usize| {
        msg(vec![ConversationBlock::ToolResult {
            tool_use_id: String::new(),
            content: (0..lines).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n"),
            is_error: false,
        }])
    };
    let draw = |state: &mut crate::AppState| {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 45)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, state)).unwrap();
    };
    let reload = |state: &mut crate::AppState, lines: usize| {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(std::sync::Arc::new(vec![
            msg(vec![ConversationBlock::Text("hello".into())]),
            run(lines),
        ]))
        .unwrap();
        state.panes[0].load_task = Some(rx);
        poll_pane_loads(state);
        draw(state);
    };
    let at_bottom = |state: &crate::AppState| {
        let pane = &state.panes[0];
        let total = pane.rendered.as_ref().map_or(0, |r| r.0.len());
        pane.scroll + pane.last_visible_height.unwrap_or(0) >= total
    };

    let mut state = crate::test_helpers::helpers::make_test_app_state(Vec::new());
    state.show_conversation = true;
    let mut pane = ConversationPane {
        messages: std::sync::Arc::new(vec![
            msg(vec![ConversationBlock::Text("hello".into())]),
            run(100),
        ]),
        ..Default::default()
    };
    pane.expanded.insert(1);
    state.panes = vec![pane];
    state.active_pane_index = Some(0);
    draw(&mut state);
    // On the last row, scrolled to its end.
    state.panes[0].selected_message = 1;
    state.panes[0].scroll = usize::MAX - 1;
    draw(&mut state);
    assert!(at_bottom(&state), "fixture starts at the bottom");

    reload(&mut state, 150);
    assert!(at_bottom(&state), "followed to the new bottom");

    state.panes[0].scroll = 10;
    draw(&mut state);
    reload(&mut state, 200);
    assert!(!at_bottom(&state), "a reader higher up is not dragged down");
}

// One signal asks the loop to leave through the restore path; the process
// itself keeps running until it does.
#[cfg(unix)]
#[test]
fn a_quit_signal_raises_the_flag_without_ending_the_process() {
    use signal_hook::consts::SIGUSR2;
    let quit = quit_on_signals(&[SIGUSR2]).unwrap();
    assert!(!quit.load(Ordering::Relaxed));
    signal_hook::low_level::raise(SIGUSR2).unwrap();
    assert!(quit.load(Ordering::Relaxed));
}

/// Reloads, clicks and keys must act on the row the reader is looking at.
mod acts_on_the_shown_row {
    use super::*;
    use crate::aggregator::SessionInfo;
    use crate::handlers::dispatch::dispatch_key;
    use crate::test_helpers::helpers::*;
    use crate::view_model::session::conv_focused_path;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn day(back: i64) -> NaiveDate {
        Local::now().date_naive() - chrono::Duration::days(back)
    }

    fn session(id: &str) -> SessionInfo {
        let mut s = make_session_with_tokens("~/w/p", 100, 50, "claude-opus-5-5");
        s.file_path = PathBuf::from(format!("/nonexist/{id}.jsonl"));
        s.custom_title = Some(format!("title-{id}"));
        s
    }

    fn two_days() -> Vec<DailyGroup> {
        vec![
            make_daily_group(day(0), vec![session("a0")]),
            make_daily_group(day(1), ["b0", "b1", "b2", "b3"].map(session).to_vec()),
        ]
    }

    fn press(state: &mut AppState, code: KeyCode) {
        dispatch_key(state, KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn chord(state: &mut AppState, c: char) {
        dispatch_key(
            state,
            KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
        );
    }

    fn draw(state: &mut AppState) {
        let backend = ratatui::backend::TestBackend::new(140, 45);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::draw(f, state)).unwrap();
    }

    fn reload(state: &mut AppState, groups: Vec<DailyGroup>) {
        let stats = crate::aggregator::Stats::from_groups(&groups);
        let costs = crate::aggregator::cost_summary(&groups);
        let data = LoadedData {
            aggregated_model_tokens: CostCalculator::aggregate_tokens_by_model(&stats.model_tokens),
            models_without_pricing: Default::default(),
            stats,
            cost: costs.total,
            model_costs: costs.by_model,
            daily_groups: groups,
            daily_costs: costs.daily,
            cache_stats: crate::aggregator::CacheStats {
                cached_files: 0,
                parsed_files: 0,
            },
            signature: 0,
        };
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Some(data))).unwrap();
        state.data_reload_task = Some(rx);
        // Just built, so the reload starts no index build of its own.
        state.last_index_build = Some(std::time::Instant::now());
        poll_data_reload_task(state);
    }

    fn in_conversation(mode: ConvListMode, row: usize) -> AppState {
        let mut state = make_test_app_state(two_days());
        state.tab = Tab::Daily;
        state.show_conversation = true;
        state.conv_list_mode = mode;
        state.panes = vec![ConversationPane::default(), ConversationPane::default()];
        for id in ["l0", "l1", "l2"] {
            state
                .live_active
                .push(live_session_fixture(id, "/x", Some("idle"), 60));
        }
        for id in ["b3", "b2", "b1"] {
            state
                .pins
                .toggle(&PathBuf::from(format!("/nonexist/{id}.jsonl")));
        }
        state.selected_session = row;
        state
    }

    #[test]
    fn a_reload_keeps_every_conversation_list_on_its_session() {
        for (mode, row) in [
            (ConvListMode::All, 3),
            (ConvListMode::Pinned, 2),
            (ConvListMode::Live, 2),
        ] {
            let mut state = in_conversation(mode, row);
            let before = conv_focused_path(&state);
            assert!(before.is_some());
            reload(&mut state, two_days());
            assert_eq!(conv_focused_path(&state), before, "the same data");
        }

        // A new session at the head moves the All list's rows down by one.
        let mut state = in_conversation(ConvListMode::All, 3);
        let before = conv_focused_path(&state);
        let mut groups = two_days();
        groups[0].sessions.insert(0, session("new"));
        reload(&mut state, groups);
        assert_eq!(conv_focused_path(&state), before);
        assert_eq!(state.selected_session, 4);
    }

    #[test]
    fn an_unchanged_reload_keeps_the_data_and_catches_the_index_up_later() {
        let mut state = make_test_app_state(two_days());
        state.selected_day = 1;
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(None)).unwrap();
        state.data_reload_task = Some(rx);
        poll_data_reload_task(&mut state);
        assert!(state.data_reload_task.is_none(), "the next reload may start");
        assert!(state.last_data_update.is_some());
        assert_eq!((state.daily_groups.len(), state.selected_day), (2, 1));

        // Data that lands within the index throttle is remembered as missing.
        reload(&mut state, two_days());
        assert!(state.index_behind && state.index_build_task.is_none());
    }

    #[test]
    fn a_reload_keeps_the_project_picker_on_its_project() {
        let groups = |first: &str, second: &str| {
            let mut x = session("x");
            x.project_name = first.into();
            x.day_last_timestamp = chrono::Utc::now();
            let mut y = session("y");
            y.project_name = second.into();
            y.day_last_timestamp = chrono::Utc::now() - chrono::Duration::hours(1);
            vec![make_daily_group(day(0), vec![x, y])]
        };
        let mut state = make_test_app_state(groups("~/A", "~/B"));
        press(&mut state, KeyCode::Char('p'));
        press(&mut state, KeyCode::Down);
        reload(&mut state, groups("~/B", "~/A"));
        press(&mut state, KeyCode::Enter);
        assert_eq!(state.project_filter.as_deref(), Some("~/A"));
    }

    #[test]
    fn going_back_to_search_reads_the_day_list_again() {
        let mut state = in_conversation(ConvListMode::Pinned, 2);
        state.search_preview_mode = true;
        crate::handlers::search::return_to_search(&mut state);
        assert!(state.conv_list_mode == ConvListMode::Day);
    }

    #[test]
    fn a_session_slice_names_its_own_day_not_the_cursors() {
        let state = make_test_app_state(two_days());
        assert_eq!(state.selected_day, 0);
        let slice = state.daily_groups[1].sessions[2].clone();
        assert_eq!(
            crate::view_model::session::slice_date(&state, &slice),
            Some(day(1))
        );
    }

    #[test]
    fn a_click_picks_a_row_of_the_conversation_list_over_any_tab() {
        for tab in Tab::ALL {
            let mut state = in_conversation(ConvListMode::Live, 0);
            state.tab = tab;
            draw(&mut state);
            let (area, _, height) = state.layout.session_list_area.expect("list drawn");
            handlers::mouse::handle_mouse_click(
                &mut state,
                area.x + 5,
                area.y + u16::try_from(height).unwrap(),
            );
            assert_eq!(state.selected_session, 1);
            assert_eq!(state.live_selected, 0, "the Live tab is not on screen");
        }
    }

    // Every cell, with no results listed: the popup takes the click or closes.
    #[test]
    fn no_click_reaches_the_tab_beneath_the_search_popup() {
        let mut state = make_test_app_state(two_days());
        state.tab = Tab::Daily;
        state.selected_day = 1;
        press(&mut state, KeyCode::Char('/'));
        press(&mut state, KeyCode::Char('z'));
        press(&mut state, KeyCode::Char('q'));
        draw(&mut state);
        let popup = state.layout.search_popup_area.expect("search drawn");
        let beneath = |s: &AppState| (s.selected_day, s.selected_session, s.daily_panel, s.tab);
        let before = beneath(&state);
        for y in 0..45u16 {
            for x in 0..140u16 {
                handlers::mouse::handle_mouse_click(&mut state, x, y);
                let inside = popup.contains((x, y).into());
                assert_eq!(state.search_mode, inside, "at {x},{y}");
                assert!(matches!(state.active_popup, ActivePopup::None));
                if inside {
                    assert!(beneath(&state) == before, "at {x},{y}");
                    handlers::mouse::handle_double_click(&mut state, x, y);
                    handlers::mouse::handle_mouse_scroll(&mut state, x, y, false);
                    assert!(state.search_mode && beneath(&state) == before);
                }
                state.search_mode = true;
            }
        }
    }

    #[test]
    fn a_double_click_in_the_title_editor_keeps_what_was_typed() {
        let mut state = make_test_app_state(two_days());
        state.tab = Tab::Daily;
        press(&mut state, KeyCode::Char('t'));
        press(&mut state, KeyCode::Char('Z'));
        draw(&mut state);
        let area = state.layout.active_popup_area.expect("editor drawn");
        handlers::mouse::handle_mouse_click(&mut state, area.x + 4, area.y + 1);
        handlers::mouse::handle_double_click(&mut state, area.x + 4, area.y + 1);
        assert_eq!(state.title_input().expect("still open").text, "title-a0Z");
    }

    #[test]
    fn a_ctrl_chord_neither_types_nor_runs_the_bare_key() {
        let mut state = make_test_app_state(two_days());
        state.tab = Tab::Daily;
        press(&mut state, KeyCode::Char('t'));
        chord(&mut state, 'u');
        assert_eq!(state.title_input().unwrap().text, "title-a0");
        press(&mut state, KeyCode::Esc);

        press(&mut state, KeyCode::Enter);
        assert!(state.show_detail());
        chord(&mut state, 'q');
        assert!(state.show_detail(), "^Q is not q");
    }

    #[test]
    fn a_second_title_generation_leaves_the_first_running() {
        let mut state = make_test_app_state(two_days());
        state.tab = Tab::Daily;
        let first = PathBuf::from("/nonexist/first.jsonl");
        let (_tx, rx) = mpsc::channel();
        state.updating_task = Some((rx, first.clone()));
        press(&mut state, KeyCode::Char('t'));
        chord(&mut state, 'r');
        assert_eq!(state.updating_task.as_ref().unwrap().1, first);
    }

    #[test]
    fn a_paste_reaches_the_project_picker_as_typing_does() {
        let mut state = make_test_app_state(two_days());
        press(&mut state, KeyCode::Char('p'));
        let kind = paste_into_active_input(&mut state, "w/p\n").expect("a field has focus");
        crate::handlers::dispatch::apply_text_input_side_effects(&mut state, kind);
        assert_eq!(state.project_popup_query(), "w/p");
        assert_eq!(state.project_popup_selected(), 1, "on the first match");
    }

    #[test]
    fn day_activity_reopens_on_the_day_it_showed() {
        let mut state = make_test_app_state(two_days());
        state.tab = Tab::Daily;
        state.selected_day = 1;
        state.conv_back = Some(crate::state::DetailBack::DayActivity {
            date: day(1),
            scroll: 0,
            cursor: 2,
        });
        state.show_conversation = true;
        state.selected_day = 0;
        crate::handlers::dispatch::close_conversation_view(&mut state);
        assert_eq!(state.selected_day, 1);
        assert!(state.show_day_activity());
    }

    #[test]
    fn a_snippet_survives_letters_that_change_length_when_lowercased() {
        // Lowercasing these changes their byte length.
        for text in ["\u{212A}\u{212A}x tail", "İİİx tail", "head İ x"] {
            let snippet = crate::search::extract_snippet(text, "X", 60);
            assert!(snippet.contains('x'), "{snippet}");
        }
    }
}
