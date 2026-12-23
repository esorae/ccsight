use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, NaiveDate, Utc};

use crate::aggregator::{DailyGroup, mcp_server_of};

/// Represents an MCP server configured in Claude Code.
#[derive(Debug, Clone)]
pub struct McpServerStatus {
    pub name: String,
    pub configured: bool,
    pub last_used: Option<DateTime<Utc>>,
    pub total_calls: usize,
}

impl McpServerStatus {
    pub fn days_since_last_use(&self, now: DateTime<Utc>) -> Option<i64> {
        self.last_used.map(|t| (now - t).num_days())
    }

    pub fn is_underutilized(&self, now: DateTime<Utc>, threshold_days: i64) -> bool {
        if !self.configured {
            return false;
        }
        match self.days_since_last_use(now) {
            None => true,
            Some(days) => days >= threshold_days,
        }
    }
}

/// MCP servers Claude Code considers configured: global
/// (`~/.claude.json`) + each enabled plugin's `.mcp.json`, namespaced
/// `<plugin>/<server>` to match `aggregator/tool_category::mcp_server_of`.
/// Project-scope configs intentionally excluded.
pub fn read_configured_mcp_servers() -> HashSet<String> {
    let mut servers = read_global_mcp_servers();
    servers.extend(read_plugin_mcp_servers());
    servers
}

fn read_global_mcp_servers() -> HashSet<String> {
    let Some(path) = claude_config_path() else {
        return HashSet::new();
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        return HashSet::new();
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&content) else {
        return HashSet::new();
    };
    parsed
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .map(|obj| obj.keys().cloned().collect())
        .unwrap_or_default()
}

/// Walk every enabled plugin and collect its bundled MCP server names,
/// returning `<plugin-name>/<server-name>` strings to match the runtime form.
/// Empty set when settings or installed_plugins.json are missing.
fn read_plugin_mcp_servers() -> HashSet<String> {
    let Ok(home) = std::env::var("HOME") else {
        return HashSet::new();
    };
    let mut result = HashSet::new();
    let installs =
        crate::infrastructure::resource_config::enabled_plugin_installs(Path::new(&home));
    for (plugin_name, install_path) in installs {
        for server in plugin_servers_from_install_path(&install_path) {
            // Single source of truth for the compression rule: see
            // `aggregator::tool_category::plugin_server_key` doc comment.
            result.insert(crate::aggregator::plugin_server_key(&plugin_name, &server));
        }
    }
    result
}

/// Server names a plugin declares: its `.mcp.json`, plus the manifest's
/// `mcpServers` — an inline map, a path to a `.json` file, or a list of either.
fn plugin_servers_from_install_path(install_path: &Path) -> HashSet<String> {
    let read = |path: PathBuf| {
        let content = std::fs::read_to_string(path).ok()?;
        serde_json::from_str::<serde_json::Value>(&content).ok()
    };
    let mut out = HashSet::new();
    if let Some(file) = read(install_path.join(".mcp.json")) {
        out.extend(servers_in_file(&file));
    }
    let manifest = read(install_path.join(".claude-plugin/plugin.json"));
    let declared = match manifest.as_ref().and_then(|m| m.get("mcpServers")) {
        Some(serde_json::Value::Array(items)) => items.iter().collect(),
        Some(one) => vec![one],
        None => Vec::new(),
    };
    for item in declared {
        match item {
            serde_json::Value::Object(map) => out.extend(map.keys().cloned()),
            serde_json::Value::String(path) if path.ends_with(".json") => {
                if let Some(file) = read(install_path.join(path)) {
                    out.extend(servers_in_file(&file));
                }
            }
            _ => {}
        }
    }
    out
}

/// A server file holds its map under `mcpServers` or is the map itself.
fn servers_in_file(file: &serde_json::Value) -> Vec<String> {
    let is_server = |v: &serde_json::Value| v.get("command").is_some() || v.get("url").is_some();
    match file.get("mcpServers").and_then(|v| v.as_object()) {
        Some(map) => map.keys().cloned().collect(),
        None => file
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| is_server(v))
            .map(|(k, _)| k.clone())
            .collect(),
    }
}

fn claude_config_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    Some(PathBuf::from(home).join(".claude.json"))
}

/// The instant `is_underutilized` judges at for a view ending `view_end`: that
/// day's close when the view ends before today, else now. A past range then
/// asks "idle as of its own end" instead of marking every server stale.
pub fn stale_reference(view_end: Option<NaiveDate>) -> DateTime<Utc> {
    let today = Local::now().date_naive();
    match view_end {
        Some(end) if end < today => end
            .and_hms_opt(23, 59, 59)
            .and_then(|t| t.and_local_timezone(Local).single())
            .map_or_else(Utc::now, |t| t.with_timezone(&Utc)),
        _ => Utc::now(),
    }
}

/// Compute MCP server usage status by joining configured servers with observed tool_usage.
pub fn compute_mcp_status(daily_groups: &[DailyGroup]) -> Vec<McpServerStatus> {
    use std::collections::HashMap;

    let configured = read_configured_mcp_servers();

    // Aggregate per-server last_used + total_calls from daily_groups
    let mut last_used_map: HashMap<String, DateTime<Utc>> = HashMap::new();
    let mut total_calls_map: HashMap<String, usize> = HashMap::new();

    for group in daily_groups {
        // Subagents included: a server only a subagent calls is in use, and its
        // calls sum to the Ecosystem total the same rows sit under.
        for session in &group.sessions {
            let last_ts = session.day_last_timestamp;
            for (tool_name, count) in &session.day_tool_usage {
                let Some(server) = mcp_server_of(tool_name) else {
                    continue;
                };
                *total_calls_map.entry(server.clone()).or_insert(0) += count;
                let entry = last_used_map.entry(server).or_insert(last_ts);
                if last_ts > *entry {
                    *entry = last_ts;
                }
            }
        }
    }

    let mut all_servers: HashSet<String> = configured.iter().cloned().collect();
    all_servers.extend(total_calls_map.keys().cloned());

    let mut statuses: Vec<McpServerStatus> = all_servers
        .into_iter()
        .map(|name| {
            let configured = configured.contains(&name);
            let last_used = last_used_map.get(&name).copied();
            let total_calls = total_calls_map.get(&name).copied().unwrap_or(0);
            McpServerStatus {
                name,
                configured,
                last_used,
                total_calls,
            }
        })
        .collect();

    // Sort by total_calls descending so the most-used servers come first.
    // Underutilized servers (zero or stale calls) naturally end up at the bottom.
    // Tiebreak on name to keep equal-call servers in a stable order across rebuilds
    // (HashMap iteration order is non-deterministic, so without a tiebreak the UI
    // would shuffle them on every redraw).
    statuses.sort_by(|a, b| {
        b.total_calls
            .cmp(&a.total_calls)
            .then_with(|| a.name.cmp(&b.name))
    });
    statuses
}

#[cfg(test)]
mod tests {
    // A past view is judged at its own close; a view reaching today, at now.
    #[test]
    fn staleness_is_judged_at_the_views_end() {
        let today = Local::now().date_naive();
        let past = today - chrono::Duration::days(40);
        let at = stale_reference(Some(past)).with_timezone(&Local);
        assert_eq!(at.date_naive(), past);
        let now_ish = |t: DateTime<Utc>| (Utc::now() - t).num_seconds().abs() < 5;
        assert!(now_ish(stale_reference(Some(today))));
        assert!(now_ish(stale_reference(None)));
    }

    // A server only a subagent calls is in use: its calls and last use count.
    #[test]
    fn a_server_only_a_subagent_calls_reads_as_used() {
        let mut sub = crate::test_helpers::helpers::make_session("p", None, Some("sub"));
        sub.is_subagent = true;
        sub.day_tool_usage
            .insert("mcp__server1__action".to_string(), 5);
        let groups = vec![crate::test_helpers::helpers::make_daily_group(
            chrono::Local::now().date_naive(),
            vec![sub],
        )];
        let status = compute_mcp_status(&groups);
        let s = status
            .iter()
            .find(|s| s.name == "server1")
            .expect("server listed");
        assert_eq!(s.total_calls, 5);
        assert!(s.last_used.is_some());
    }

    use super::*;
    use chrono::{Duration, Utc};

    #[test]
    fn test_underutilized_never_used() {
        let s = McpServerStatus {
            name: "foo".to_string(),
            configured: true,
            last_used: None,
            total_calls: 0,
        };
        assert!(s.is_underutilized(Utc::now(), 30));
    }

    // A manifest names its servers inline, by file, or as a list of both; a
    // server file may leave out the `mcpServers` wrapper.
    #[test]
    fn plugin_servers_are_read_from_every_declared_shape() {
        let dir = std::env::temp_dir().join(format!("ccsight-shapes-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
        let put = |name: &str, body: &str| std::fs::write(dir.join(name), body).unwrap();
        put(
            ".mcp.json",
            r#"{"flat":{"command":"x"},"note":{"text":"x"}}"#,
        );
        put("extra.json", r#"{"mcpServers":{"by-path":{"url":"x"}}}"#);
        let declare = |servers: &str| {
            let manifest = format!(r#"{{"name":"p","mcpServers":{servers}}}"#);
            put(".claude-plugin/plugin.json", &manifest);
            let mut names: Vec<_> = plugin_servers_from_install_path(&dir).into_iter().collect();
            names.sort();
            names
        };
        assert_eq!(declare(r#""./extra.json""#), ["by-path", "flat"]);
        assert_eq!(
            declare(r#"["./extra.json", {"inline":{"command":"x"}}, "./b.mcpb"]"#),
            ["by-path", "flat", "inline"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_plugin_servers_from_install_path_reads_dot_mcp_json() {
        // Plugins surface their MCP servers via `<install>/.mcp.json::mcpServers`.
        // Without recognising this, plugin-installed servers (e.g. an internal
        // company plugin shipping 15 servers) get incorrectly flagged as
        // "inactive" in the Tools detail popup.
        let tmp = std::env::temp_dir().join(format!("ccsight-plugin-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join(".mcp.json"),
            r#"{"mcpServers":{"server1":{"command":"x"},"server2":{"command":"y"}}}"#,
        )
        .unwrap();
        let names = plugin_servers_from_install_path(&tmp);
        assert!(names.contains("server1"));
        assert!(names.contains("server2"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_plugin_servers_from_install_path_reads_inline_plugin_json() {
        // Some plugins inline `mcpServers` in `.claude-plugin/plugin.json`
        // instead of providing a separate `.mcp.json`. Both forms must be
        // honoured (per the official plugins reference).
        let tmp =
            std::env::temp_dir().join(format!("ccsight-plugin-inline-test-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join(".claude-plugin")).unwrap();
        std::fs::write(
            tmp.join(".claude-plugin/plugin.json"),
            r#"{"name":"my-plugin","mcpServers":{"alpha":{"command":"x"}}}"#,
        )
        .unwrap();
        let names = plugin_servers_from_install_path(&tmp);
        assert!(names.contains("alpha"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_underutilized_recent() {
        let now = Utc::now();
        let s = McpServerStatus {
            name: "foo".to_string(),
            configured: true,
            last_used: Some(now - Duration::days(5)),
            total_calls: 10,
        };
        assert!(!s.is_underutilized(now, 30));
    }

    #[test]
    fn test_underutilized_old() {
        let now = Utc::now();
        let s = McpServerStatus {
            name: "foo".to_string(),
            configured: true,
            last_used: Some(now - Duration::days(60)),
            total_calls: 10,
        };
        assert!(s.is_underutilized(now, 30));
    }

    #[test]
    fn is_underutilized_boundary_is_inclusive_at_threshold() {
        // The comparison is `>=`, so exactly `threshold_days` counts as
        // stale (not just days strictly greater than it).
        let now = Utc::now();
        let just_under = McpServerStatus {
            name: "foo".to_string(),
            configured: true,
            last_used: Some(now - Duration::days(29)),
            total_calls: 10,
        };
        assert!(!just_under.is_underutilized(now, 30), "29d < 30d threshold");

        let at_threshold = McpServerStatus {
            name: "foo".to_string(),
            configured: true,
            last_used: Some(now - Duration::days(30)),
            total_calls: 10,
        };
        assert!(
            at_threshold.is_underutilized(now, 30),
            "30d hits the >= boundary"
        );
    }

    #[test]
    fn test_compute_mcp_status_stable_sort_on_equal_calls() {
        // Regression: when multiple servers have the same total_calls, their ordering
        // must be deterministic (alphabetical by name) so the UI doesn't shuffle them
        // on scroll. HashMap iteration order is non-deterministic, so without the
        // name tiebreak equal-call servers would swap positions across redraws.
        use crate::aggregator::{DailyGroup, SessionInfo};
        use chrono::Local;
        use std::collections::HashMap;
        use std::path::PathBuf;

        let today = Local::now().date_naive();
        let mk = |name: &str| {
            let mut tu = HashMap::new();
            tu.insert(format!("mcp__{name}__action"), 5);
            SessionInfo {
                verified_cwd: None,
                file_path: PathBuf::from(format!("/tmp/{name}.jsonl")),
                project_name: "p".to_string(),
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
                day_tool_usage: tu,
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
        };
        // Three servers all with 5 calls — tied.
        let groups = vec![DailyGroup {
            date: today,
            sessions: vec![mk("zeta"), mk("alpha"), mk("mu")],
        }];

        // Run twice; ordering must match. `compute_mcp_status` also pulls in any MCP
        // servers configured in the host's `~/.claude.json`; filter to only the ones
        // we injected so the assertion is environment-independent.
        let first = compute_mcp_status(&groups);
        let second = compute_mcp_status(&groups);
        let filter = |s: &McpServerStatus| matches!(s.name.as_str(), "zeta" | "alpha" | "mu");
        let names1: Vec<_> = first
            .iter()
            .filter(|s| filter(s))
            .map(|s| s.name.clone())
            .collect();
        let names2: Vec<_> = second
            .iter()
            .filter(|s| filter(s))
            .map(|s| s.name.clone())
            .collect();
        assert_eq!(names1, names2, "sort must be deterministic across calls");
        assert_eq!(
            names1,
            vec!["alpha".to_string(), "mu".to_string(), "zeta".to_string()]
        );
    }

    #[test]
    fn test_not_underutilized_if_not_configured() {
        // Used in logs but not in current config (e.g., removed from ~/.claude.json)
        let s = McpServerStatus {
            name: "foo".to_string(),
            configured: false,
            last_used: None,
            total_calls: 0,
        };
        assert!(!s.is_underutilized(Utc::now(), 30));
    }
}
