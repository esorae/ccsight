use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use chrono::Local;

use crate::domain::{ContentBlock, EntryType, LogEntry, MessageContent, Role};
use crate::parser::JsonlParser;

/// Maximum characters of a `thinking` block to keep in the conversation preview.
/// Long thinking blocks are common; truncation keeps the popup readable.
const MAX_THINKING_PREVIEW_CHARS: usize = 500;

/// Characters kept of one tool input value or result. The view shows a call
/// in full, but a dumped file or log can run to megabytes per call.
const MAX_TOOL_TEXT_CHARS: usize = 100_000;

/// Maximum characters of a Bash `command` value rendered in the tool-input summary.
const MAX_BASH_COMMAND_PREVIEW_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationBlock {
    Text(String),
    Thinking(String),
    ToolUse {
        /// Pairs the call with its result, which arrives in a later message.
        id: String,
        name: String,
        input_summary: String,
        /// Every input field as `(key, value)`; non-string values as JSON.
        input: Vec<(String, String)>,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationMessage {
    pub role: String,
    pub blocks: Vec<ConversationBlock>,
    pub timestamp: Option<String>,
    /// Raw UTC timestamp used to compute the previous-message gap (response
    /// latency). Kept separately from the human-readable `timestamp` string
    /// so the renderer doesn't have to re-parse.
    pub timestamp_utc: Option<chrono::DateTime<chrono::Utc>>,
    pub model: Option<String>,
    pub tokens: Option<(u64, u64)>,
    /// Each billed attempt as `(pricing key, usage)`, the returned one
    /// first, so a turn's cost keeps the 1h-vs-5m cache split.
    pub billed: Vec<(String, crate::tokens::TokenStats)>,
}

impl ConversationMessage {
    /// Text the pane search scans — the block contents the renderer shows
    /// when the message is expanded. Blocks join with '\n' so an occurrence
    /// can't span two blocks (the renderer never displays them joined).
    pub fn search_text(&self) -> String {
        let mut s = String::new();
        for b in &self.blocks {
            match b {
                ConversationBlock::Text(t) | ConversationBlock::Thinking(t) => s.push_str(t),
                ConversationBlock::ToolUse {
                    name,
                    input_summary,
                    ..
                } => {
                    s.push_str(name);
                    s.push(' ');
                    s.push_str(input_summary);
                }
                ConversationBlock::ToolResult { content, .. } => s.push_str(content),
            }
            s.push('\n');
        }
        s
    }
}

#[derive(Debug)]
pub enum LoadError {
    Io(io::Error),
    Parse(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "IO error: {e}"),
            Self::Parse(msg) => write!(f, "Parse error: {msg}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<io::Error> for LoadError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Loads and parses a conversation from a JSONL file.
///
/// # Errors
/// Returns `LoadError` if the file cannot be read or parsed.
pub fn load_conversation(
    file_path: &std::path::Path,
) -> Result<Vec<ConversationMessage>, LoadError> {
    let entries =
        JsonlParser::parse_file(file_path).map_err(|e| LoadError::Parse(e.to_string()))?;
    Ok(messages_from_entries(entries))
}

/// `load_conversation`, counting the bytes read off disk into `read`.
///
/// # Errors
/// Returns `LoadError` if the file cannot be read or parsed.
pub fn load_conversation_tracked(
    file_path: &std::path::Path,
    read: &std::sync::atomic::AtomicU64,
) -> Result<Vec<ConversationMessage>, LoadError> {
    let entries = JsonlParser::parse_file_tracked(file_path, read)
        .map_err(|e| LoadError::Parse(e.to_string()))?;
    Ok(messages_from_entries(entries))
}

fn messages_from_entries(entries: Vec<LogEntry>) -> Vec<ConversationMessage> {
    entries
        .into_iter()
        .filter(|e| matches!(e.entry_type, EntryType::User | EntryType::Assistant))
        .filter_map(|e| {
            let message = e.message?;

            let blocks: Vec<ConversationBlock> = match &message.content {
                MessageContent::Empty => vec![],
                MessageContent::Text(s) => {
                    if s.is_empty() {
                        vec![]
                    } else {
                        vec![ConversationBlock::Text(s.clone())]
                    }
                }
                MessageContent::Blocks(content_blocks) => content_blocks
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => {
                            if text.is_empty() {
                                None
                            } else {
                                Some(ConversationBlock::Text(text.clone()))
                            }
                        }
                        ContentBlock::Thinking { thinking, .. } => {
                            if thinking.is_empty() {
                                None
                            } else {
                                let truncated: String =
                                    thinking.chars().take(MAX_THINKING_PREVIEW_CHARS).collect();
                                Some(ConversationBlock::Thinking(truncated))
                            }
                        }
                        ContentBlock::ToolUse { id, name, input } => {
                            Some(ConversationBlock::ToolUse {
                                id: id.clone().unwrap_or_default(),
                                name: name.clone(),
                                input_summary: summarize_tool_input(name, input),
                                input: tool_input_fields(input),
                            })
                        }
                        ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            let text = match content {
                                serde_json::Value::String(s) => s.clone(),
                                serde_json::Value::Array(arr) => arr
                                    .iter()
                                    .filter_map(|v| v.get("text").and_then(|t| t.as_str()))
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                                _ => content.to_string(),
                            };
                            Some(ConversationBlock::ToolResult {
                                tool_use_id: tool_use_id.clone().unwrap_or_default(),
                                content: cap_tool_text(text),
                                is_error: *is_error,
                            })
                        }
                        ContentBlock::Unknown => None,
                    })
                    .collect(),
            };

            if blocks.is_empty() {
                return None;
            }

            // Claude Code's context-compaction recap and its own injected
            // notes arrive as `user` entries nobody typed; their own roles
            // keep them out of "You".
            let injected = || {
                blocks.iter().all(|b| match b {
                    ConversationBlock::Text(t) => crate::text::looks_like_system_injection(t),
                    _ => false,
                })
            };
            let role = match message.role {
                _ if e.is_compact_summary => "recap".to_string(),
                _ if e.is_meta => "meta".to_string(),
                // A harness note sent with the user role is not the user's.
                Role::User if injected() => "meta".to_string(),
                Role::User => "user".to_string(),
                Role::Assistant => "assistant".to_string(),
                Role::Unknown => "unknown".to_string(),
            };

            let timestamp = e
                .timestamp
                .map(|ts| ts.with_timezone(&Local).format("%H:%M:%S").to_string());
            let timestamp_utc = e.timestamp;

            let billed = {
                let model = message.model.as_deref().unwrap_or_default();
                crate::aggregator::billed_message_attempts(model, &message, timestamp_utc)
                    .into_iter()
                    .map(|(key, attempt)| {
                        let mut stats = crate::aggregator::TokenStats::default();
                        stats.add(&attempt);
                        (key, stats)
                    })
                    .collect::<Vec<_>>()
            };
            // Counted over the same attempts as the turn's cost.
            let tokens = message.usage.is_some().then(|| {
                billed.iter().fold((0, 0), |(i, o), (_, t)| {
                    (i + t.input_tokens, o + t.output_tokens)
                })
            });

            Some(ConversationMessage {
                role,
                blocks,
                timestamp,
                timestamp_utc,
                model: message.model,
                tokens,
                billed,
            })
        })
        .collect()
}

/// Last `n` user/assistant messages that carry visible text, oldest-first,
/// each collapsed to a single line `(role, text)`. Tool-only / thinking-only
/// turns and user-role wrapper injections (slash commands, hook and `!` bash
/// output) are skipped so the Session Detail "Recent conversation" preview
/// reads as an actual exchange rather than machinery.
pub fn recent_message_previews(
    messages: &[ConversationMessage],
    n: usize,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    // A recap is not a turn; its opening lines are boilerplate.
    for msg in messages
        .iter()
        .rev()
        .filter(|m| m.role != "recap" && m.role != "meta")
    {
        let Some(text) = msg.blocks.iter().find_map(|b| match b {
            ConversationBlock::Text(t) if !t.trim().is_empty() => Some(t.trim()),
            _ => None,
        }) else {
            continue;
        };
        // Slash commands, hook output and `!` bash results reach the transcript
        // as user-role XML wrappers carrying no prose. Only user text is
        // filtered — an assistant reply may legitimately quote a kebab tag.
        let one_line = if msg.role == "user" {
            let cleaned = crate::text::clean_user_message_preview(text);
            if cleaned.is_empty() || crate::text::looks_like_system_injection(&cleaned) {
                continue;
            }
            cleaned
        } else {
            // Collapse newlines / whitespace runs so each message is one line.
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        out.push((msg.role.clone(), one_line));
        if out.len() == n {
            break;
        }
    }
    out.reverse();
    out
}

/// Keeps the first [`MAX_TOOL_TEXT_CHARS`] and says how much was cut, so a
/// shortened value never reads as the whole.
fn cap_tool_text(text: String) -> String {
    let total = text.chars().count();
    if total <= MAX_TOOL_TEXT_CHARS {
        return text;
    }
    let kept: String = text.chars().take(MAX_TOOL_TEXT_CHARS).collect(); // lint-ok: truncate — a stored cap, not a display cut
    format!(
        "{kept}\n… ({} more characters)",
        total - MAX_TOOL_TEXT_CHARS
    )
}

/// A tool input's fields in key order; strings as written, anything else as
/// pretty JSON. Input that is not an object becomes one `input` field.
fn tool_input_fields(input: &serde_json::Value) -> Vec<(String, String)> {
    let show = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => cap_tool_text(s.clone()),
        other => cap_tool_text(serde_json::to_string_pretty(other).unwrap_or_default()),
    };
    match input {
        serde_json::Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), show(v))).collect(),
        serde_json::Value::Null => Vec::new(),
        other => vec![("input".to_string(), show(other))],
    }
}

fn summarize_tool_input(name: &str, input: &serde_json::Value) -> String {
    let str_field = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
    };
    match name {
        "Read" | "Write" | "Edit" => str_field("file_path").unwrap_or_default(),
        "Bash" => input
            .get("command")
            .and_then(|v| v.as_str())
            .map(|s| {
                let cmd: String = s.chars().take(MAX_BASH_COMMAND_PREVIEW_CHARS).collect();
                if s.chars().count() > MAX_BASH_COMMAND_PREVIEW_CHARS {
                    format!("{cmd}...")
                } else {
                    cmd
                }
            })
            .unwrap_or_default(),
        "Glob" | "Grep" => str_field("pattern").unwrap_or_default(),
        // `Task` / `Agent` carry `subagent_type`; show that plus optional description.
        "Task" | "Agent" => {
            let subagent = str_field("subagent_type");
            let desc = str_field("description");
            match (subagent, desc) {
                (Some(s), Some(d)) => format!("{s}: {d}"),
                (Some(s), None) => s,
                (None, Some(d)) => d,
                (None, None) => String::new(),
            }
        }
        // `Skill` carries `skill` (the skill name). `args` is freeform.
        "Skill" => {
            let skill = str_field("skill").unwrap_or_default();
            let args = str_field("args");
            match args {
                Some(a) if !a.is_empty() => format!("{skill}: {a}"),
                _ => skill,
            }
        }
        "WebFetch" | "WebSearch" => str_field("url")
            .or_else(|| str_field("query"))
            .unwrap_or_default(),
        _ => {
            // MCP tools (mcp__server__action / mcp__plugin_*) end up here. Show first
            // few input keys as a hint.
            let keys: Vec<_> = input
                .as_object()
                .map(|o| o.keys().take(3).cloned().collect())
                .unwrap_or_default();
            keys.join(", ")
        }
    }
}

type CachedMessages = Arc<Vec<ConversationMessage>>;

/// Parsed-conversation cache keyed by (path, mtime): reopening the same
/// unchanged session skips the full JSONL re-parse. The buffer is shared
/// by `Arc`, so a cache hit is a refcount bump, not a deep copy.
/// Module-global (like `CostCalculator::global()`) so no call site has to
/// thread it through.
static CONV_CACHE: OnceLock<Mutex<Vec<(PathBuf, u64, CachedMessages)>>> = OnceLock::new();

const CONV_CACHE_CAP: usize = 8;

fn conv_cache() -> &'static Mutex<Vec<(PathBuf, u64, CachedMessages)>> {
    CONV_CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn conv_cache_get(path: &std::path::Path, mtime: u64) -> Option<CachedMessages> {
    let cache = conv_cache().lock().ok()?;
    cache
        .iter()
        .find(|(p, m, _)| p == path && *m == mtime)
        .map(|(_, _, msgs)| Arc::clone(msgs))
}

fn conv_cache_put(path: PathBuf, mtime: u64, messages: CachedMessages) {
    let Ok(mut cache) = conv_cache().lock() else {
        return;
    };
    cache.retain(|(p, _, _)| p != &path);
    cache.push((path, mtime, messages));
    if cache.len() > CONV_CACHE_CAP {
        cache.remove(0);
    }
}

/// `read` counts the bytes parsed so far, for the loading view.
pub(crate) fn spawn_load_conversation(
    file_path: &std::path::Path,
    read: Arc<std::sync::atomic::AtomicU64>,
) -> mpsc::Receiver<CachedMessages> {
    let fp = file_path.to_path_buf();
    let (tx, rx) = mpsc::channel();
    // mtime captured BEFORE the parse: a file that grows mid-parse lands in
    // the cache under the old stamp, so the next open re-parses correctly.
    let mtime = crate::infrastructure::get_file_modified_secs(&fp);
    if mtime != 0
        && let Some(hit) = conv_cache_get(&fp, mtime)
    {
        let _ = tx.send(hit);
        return rx;
    }
    std::thread::spawn(move || {
        let messages = Arc::new(
            crate::conversation::load_conversation_tracked(&fp, &read).unwrap_or_default(),
        );
        if mtime != 0 {
            conv_cache_put(fp, mtime, Arc::clone(&messages));
        }
        let _ = tx.send(messages);
    });
    rx
}

pub(crate) fn is_tool_only_message(msg: &ConversationMessage) -> bool {
    !msg.blocks.is_empty()
        && msg.blocks.iter().all(|b| {
            matches!(
                b,
                ConversationBlock::ToolUse { .. } | ConversationBlock::ToolResult { .. }
            )
        })
}

pub(crate) fn is_thinking_only_message(msg: &ConversationMessage) -> bool {
    !msg.blocks.is_empty()
        && msg
            .blocks
            .iter()
            .all(|b| matches!(b, ConversationBlock::Thinking(_)))
}

pub(crate) fn extract_message_text(msg: &ConversationMessage) -> String {
    let mut parts: Vec<String> = Vec::new();

    for block in &msg.blocks {
        match block {
            ConversationBlock::Text(text) => {
                parts.push(text.clone());
            }
            ConversationBlock::ToolUse {
                name,
                input_summary,
                ..
            } => {
                parts.push(format!("[Tool: {name}] {input_summary}"));
            }
            ConversationBlock::ToolResult {
                content, is_error, ..
            } => {
                let prefix = if *is_error { "[Error] " } else { "" };
                parts.push(format!("{prefix}{content}"));
            }
            ConversationBlock::Thinking(text) => {
                parts.push(format!("[Thinking] {text}"));
            }
        }
    }

    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conv_cache_hits_same_mtime_misses_on_change_and_evicts_at_cap() {
        // Unique paths so the process-global cache can't collide with other
        // tests that load conversations concurrently.
        let base = std::env::temp_dir().join(format!("ccsight-convcache-{}", std::process::id()));
        let p = |i: usize| base.join(format!("{i}.jsonl"));

        conv_cache_put(p(0), 1, std::sync::Arc::new(Vec::new()));
        assert!(
            conv_cache_get(&p(0), 1).is_some(),
            "same (path, mtime) hits"
        );
        assert!(conv_cache_get(&p(0), 2).is_none(), "mtime change misses");

        for i in 1..=CONV_CACHE_CAP {
            conv_cache_put(p(i), 1, std::sync::Arc::new(Vec::new()));
        }
        assert!(
            conv_cache_get(&p(0), 1).is_none(),
            "oldest entry falls out once the cap is exceeded"
        );
    }

    #[test]
    fn test_summarize_tool_input_read() {
        let input = serde_json::json!({"file_path": "/path/to/file.rs"});
        assert_eq!(summarize_tool_input("Read", &input), "/path/to/file.rs");
    }

    #[test]
    fn test_summarize_tool_input_write() {
        let input = serde_json::json!({"file_path": "/path/to/output.txt", "content": "data"});
        assert_eq!(summarize_tool_input("Write", &input), "/path/to/output.txt");
    }

    #[test]
    fn test_summarize_tool_input_bash() {
        let input = serde_json::json!({"command": "ls -la"});
        assert_eq!(summarize_tool_input("Bash", &input), "ls -la");
    }

    #[test]
    fn test_summarize_tool_input_bash_truncates_long_command() {
        let long_cmd = "a".repeat(100);
        let input = serde_json::json!({"command": long_cmd});
        let result = summarize_tool_input("Bash", &input);
        assert!(result.ends_with("..."));
        assert_eq!(result.len(), 83);
    }

    #[test]
    fn test_summarize_tool_input_grep() {
        let input = serde_json::json!({"pattern": "fn main"});
        assert_eq!(summarize_tool_input("Grep", &input), "fn main");
    }

    #[test]
    fn test_summarize_tool_input_unknown() {
        let input =
            serde_json::json!({"key1": "val1", "key2": "val2", "key3": "val3", "key4": "val4"});
        let result = summarize_tool_input("UnknownTool", &input);
        let keys: Vec<&str> = result.split(", ").collect();
        assert!(keys.len() <= 3);
    }

    #[test]
    fn test_summarize_tool_input_edit() {
        let input = serde_json::json!({"file_path": "/path/to/edit.rs", "old_string": "a", "new_string": "b"});
        assert_eq!(summarize_tool_input("Edit", &input), "/path/to/edit.rs");
    }

    #[test]
    fn test_summarize_tool_input_glob() {
        let input = serde_json::json!({"pattern": "**/*.rs"});
        assert_eq!(summarize_tool_input("Glob", &input), "**/*.rs");
    }

    #[test]
    fn test_summarize_tool_input_task() {
        let input = serde_json::json!({"description": "Find files", "prompt": "..."});
        assert_eq!(summarize_tool_input("Task", &input), "Find files");
    }

    #[test]
    fn test_summarize_tool_input_web_fetch() {
        let input = serde_json::json!({"url": "https://example.com"});
        assert_eq!(
            summarize_tool_input("WebFetch", &input),
            "https://example.com"
        );
    }

    #[test]
    fn test_summarize_tool_input_web_search() {
        let input = serde_json::json!({"query": "rust tutorial"});
        assert_eq!(summarize_tool_input("WebSearch", &input), "rust tutorial");
    }

    #[test]
    fn test_summarize_tool_input_missing_field() {
        let input = serde_json::json!({});
        assert_eq!(summarize_tool_input("Read", &input), "");
    }

    #[test]
    fn test_summarize_tool_input_bash_exact_80() {
        let cmd = "a".repeat(80);
        let input = serde_json::json!({"command": cmd});
        let result = summarize_tool_input("Bash", &input);
        assert_eq!(result.len(), 80);
        assert!(!result.ends_with("..."));
    }

    use std::sync::atomic::{AtomicU64, Ordering};
    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn write_jsonl(lines: &[serde_json::Value]) -> std::path::PathBuf {
        use std::io::Write;
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ccsight_test_{}_{}.jsonl", std::process::id(), id));
        let mut f = std::fs::File::create(&path).unwrap();
        for line in lines {
            writeln!(f, "{}", serde_json::to_string(line).unwrap()).unwrap();
        }
        path
    }

    fn make_entry(entry_type: &str, role: &str, text: &str) -> serde_json::Value {
        serde_json::json!({
            "type": entry_type,
            "timestamp": "2026-02-25T10:00:00Z",
            "message": {
                "role": role,
                "content": text
            }
        })
    }

    // A fallback turn's tokens and cost both cover every billed attempt,
    // so the header's in/out never disagree with the cost beside them.
    #[test]
    fn a_fallback_turn_counts_tokens_over_the_attempts_it_bills() {
        let path = write_jsonl(&[serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-02-25T10:00:00Z", // lint-ok: date-literal
            "message": {
                "role": "assistant",
                "model": "claude-opus-4-8",
                "content": "ok",
                "usage": {
                    "input_tokens": 10, "output_tokens": 7,
                    "iterations": [
                        {"type": "message", "model": "claude-fable-5",
                         "input_tokens": 20, "output_tokens": 5},
                        {"type": "fallback_message", "input_tokens": 10, "output_tokens": 7}
                    ]
                }
            }
        })]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        let msg = &msgs[0];
        let keys: Vec<&str> = msg.billed.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["claude-opus-4-8", "claude-fable-5"]);
        assert_eq!(msg.tokens, Some((30, 12)));
    }

    #[test]
    fn test_load_conversation_basic_text() {
        let path = write_jsonl(&[
            make_entry("user", "user", "Hello"),
            make_entry("assistant", "assistant", "Hi there"),
        ]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[1].role, "assistant");
        assert!(matches!(&msgs[0].blocks[0], ConversationBlock::Text(t) if t == "Hello"));
    }

    // A tool call keeps its id and every input field, and its result keeps
    // the whole output: the conversation view shows a call in full.
    #[test]
    fn a_tool_call_keeps_its_whole_input_and_output() {
        let long = "line\n".repeat(1_000);
        let path = write_jsonl(&[
            serde_json::json!({
                "type": "assistant",
                "message": {"role": "assistant", "content": [{
                    "type": "tool_use", "id": "call-1", "name": "Bash",
                    "input": {"command": "make test", "description": "Run the tests", "timeout": 600}
                }]}
            }),
            serde_json::json!({
                "type": "user",
                "message": {"role": "user", "content": [{
                    "type": "tool_result", "tool_use_id": "call-1", "content": long
                }]}
            }),
        ]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();
        let ConversationBlock::ToolUse { id, input, .. } = &msgs[0].blocks[0] else {
            panic!("{:?}", msgs[0].blocks);
        };
        assert_eq!(id, "call-1");
        let field = |k: &str| {
            input
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(field("command"), Some("make test"));
        assert_eq!(field("description"), Some("Run the tests"));
        assert_eq!(field("timeout"), Some("600"));
        let ConversationBlock::ToolResult {
            tool_use_id,
            content,
            ..
        } = &msgs[1].blocks[0]
        else {
            panic!("{:?}", msgs[1].blocks);
        };
        assert_eq!(tool_use_id, "call-1");
        assert_eq!(content, &long, "the whole output, not a preview");
    }

    #[test]
    fn an_oversized_tool_text_says_how_much_was_cut() {
        let text = "x".repeat(MAX_TOOL_TEXT_CHARS + 5);
        let capped = cap_tool_text(text);
        assert!(
            capped.ends_with("… (5 more characters)"),
            "{}",
            &capped[capped.len() - 40..]
        );
        assert_eq!(cap_tool_text("short".into()), "short");
    }

    #[test]
    fn test_load_conversation_empty_file() {
        let path = write_jsonl(&[]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert!(msgs.is_empty());
    }

    #[test]
    fn test_load_conversation_skips_summary_entries() {
        let path = write_jsonl(&[
            make_entry("user", "user", "hello"),
            serde_json::json!({
                "type": "summary",
                "timestamp": "2026-02-25T10:01:00Z",
                "summary": "A summary of the session"
            }),
            make_entry("assistant", "assistant", "response"),
        ]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[1].role, "assistant");
    }

    #[test]
    fn test_load_conversation_skips_empty_content() {
        let path = write_jsonl(&[
            make_entry("user", "user", ""),
            make_entry("assistant", "assistant", "real response"),
        ]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, "assistant");
    }

    #[test]
    fn test_load_conversation_with_blocks() {
        let path = write_jsonl(&[serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-02-25T10:00:00Z",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "Let me read the file."},
                    {"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "/src/main.rs"}},
                ],
                "model": "claude-sonnet-4-20250514"
            }
        })]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].blocks.len(), 2);
        assert!(
            matches!(&msgs[0].blocks[0], ConversationBlock::Text(t) if t.contains("read the file"))
        );
        assert!(
            matches!(&msgs[0].blocks[1], ConversationBlock::ToolUse { name, input_summary, .. } if name == "Read" && input_summary.contains("main.rs"))
        );
        assert_eq!(msgs[0].model.as_deref(), Some("claude-sonnet-4-20250514"));
    }

    #[test]
    fn test_load_conversation_with_tool_result() {
        let path = write_jsonl(&[serde_json::json!({
            "type": "user",
            "timestamp": "2026-02-25T10:00:00Z",
            "message": {
                "role": "user",
                "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "file contents here", "is_error": false}
                ]
            }
        })]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(msgs.len(), 1);
        assert!(matches!(&msgs[0].blocks[0], ConversationBlock::ToolResult {
 content, is_error, ..
 } if content == "file contents here" && !is_error));
    }

    #[test]
    fn test_load_conversation_with_tool_result_error() {
        let path = write_jsonl(&[serde_json::json!({
            "type": "user",
            "timestamp": "2026-02-25T10:00:00Z",
            "message": {
                "role": "user",
                "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "permission denied", "is_error": true}
                ]
            }
        })]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(msgs.len(), 1);
        assert!(
            matches!(&msgs[0].blocks[0], ConversationBlock::ToolResult { is_error, .. } if *is_error)
        );
    }

    #[test]
    fn test_load_conversation_thinking_truncated() {
        let long_thinking = "x".repeat(1000);
        let path = write_jsonl(&[serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-02-25T10:00:00Z",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": long_thinking}
                ]
            }
        })]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(msgs.len(), 1);
        if let ConversationBlock::Thinking(t) = &msgs[0].blocks[0] {
            assert_eq!(t.chars().count(), 500);
        } else {
            panic!("expected Thinking block");
        }
    }

    #[test]
    fn test_load_conversation_with_usage_tokens() {
        let path = write_jsonl(&[serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-02-25T10:00:00Z",
            "message": {
                "role": "assistant",
                "content": "response",
                "usage": {"input_tokens": 100, "output_tokens": 50}
            }
        })]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(msgs[0].tokens, Some((100, 50)));
    }

    #[test]
    fn test_load_conversation_nonexistent_file() {
        let result = load_conversation(std::path::Path::new("/nonexistent/file.jsonl"));
        assert!(result.is_err());
    }

    #[test]
    fn test_load_conversation_has_timestamp() {
        let path = write_jsonl(&[make_entry("user", "user", "test")]);
        let msgs = load_conversation(&path).unwrap();
        std::fs::remove_file(&path).ok();

        assert!(msgs[0].timestamp.is_some());
    }

    fn msg(role: &str, blocks: Vec<ConversationBlock>) -> ConversationMessage {
        ConversationMessage {
            role: role.to_string(),
            blocks,
            timestamp: None,
            timestamp_utc: None,
            model: None,
            tokens: None,
            billed: Vec::new(),
        }
    }

    #[test]
    fn recent_previews_takes_last_n_text_messages_oldest_first() {
        use ConversationBlock::{Text, Thinking, ToolUse};
        let messages = vec![
            msg("user", vec![Text("first".into())]),
            msg("assistant", vec![Thinking("...".into())]), // no text → skipped
            msg("assistant", vec![Text("second\nline".into())]),
            msg(
                "user",
                vec![ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Read".into(),
                    input_summary: "x".into(),
                }],
            ), // no text → skipped
            msg("user", vec![Text("third".into())]),
            msg("assistant", vec![Text("fourth".into())]),
        ];
        // Last 3 text-bearing messages, oldest-first, newlines collapsed.
        assert_eq!(
            recent_message_previews(&messages, 3),
            vec![
                ("assistant".to_string(), "second line".to_string()),
                ("user".to_string(), "third".to_string()),
                ("assistant".to_string(), "fourth".to_string()),
            ]
        );
    }

    #[test]
    fn recent_previews_drop_user_wrapper_noise_and_backfill_from_older_messages() {
        use ConversationBlock::Text;
        let messages = vec![
            msg("user", vec![Text("real question".into())]),
            msg("assistant", vec![Text("real answer".into())]),
            // Known wrapper, stripped to nothing.
            msg(
                "user",
                vec![Text("<command-name>/foo</command-name>".into())],
            ),
            // Unknown kebab wrapper — the heuristic drops the whole message.
            msg(
                "user",
                vec![Text(
                    "<bash-input>ls</bash-input>\n<bash-stdout>a</bash-stdout>".into(),
                )],
            ),
            // Prose survives even when a known wrapper is appended to it.
            msg(
                "user",
                vec![Text(
                    "keep me <system-reminder>ignore</system-reminder>".into(),
                )],
            ),
        ];
        assert_eq!(
            recent_message_previews(&messages, 3),
            vec![
                ("user".to_string(), "real question".to_string()),
                ("assistant".to_string(), "real answer".to_string()),
                ("user".to_string(), "keep me".to_string()),
            ]
        );
    }

    #[test]
    fn recent_previews_keep_assistant_text_containing_kebab_tags() {
        use ConversationBlock::Text;
        let messages = vec![msg(
            "assistant",
            vec![Text("use <my-element> in the template".into())],
        )];
        assert_eq!(
            recent_message_previews(&messages, 3),
            vec![(
                "assistant".to_string(),
                "use <my-element> in the template".to_string()
            )]
        );
    }

    #[test]
    fn recent_previews_empty_when_no_text() {
        let messages = vec![msg(
            "assistant",
            vec![ConversationBlock::Thinking("t".into())],
        )];
        assert!(recent_message_previews(&messages, 6).is_empty());
    }
}

#[cfg(test)]
mod recap_tests {
    use super::*;

    // Claude Code writes its compaction recap as a `user` entry. Rendering it
    // as "You" credits the user with a summary they never typed.
    #[test]
    fn a_compaction_recap_gets_its_own_role_and_stays_out_of_recent_turns() {
        let path = std::env::temp_dir().join(format!("ccsight-recap-{}.jsonl", std::process::id()));
        let lines = [
            r#"{"type":"user","timestamp":"2026-03-20T10:00:00Z","message":{"role":"user","content":"real question"}}"#,
            r#"{"type":"user","isCompactSummary":true,"timestamp":"2026-03-20T11:00:00Z","message":{"role":"user","content":"This session is being continued..."}}"#,
            r#"{"type":"user","isMeta":true,"timestamp":"2026-03-20T12:00:00Z","message":{"role":"user","content":"Continue from where you left off."}}"#,
            r#"{"type":"user","timestamp":"2026-03-20T13:00:00Z","message":{"role":"user","content":"[Request interrupted by user]"}}"#,
        ];
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let messages = load_conversation(&path).unwrap();
        let roles: Vec<&str> = messages.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(
            roles,
            ["user", "recap", "meta", "meta"],
            "a harness note is not You"
        );
        let recent = recent_message_previews(&messages, 5);
        assert!(
            recent
                .iter()
                .all(|(_, t)| !t.contains("continued") && !t.contains("left off")),
            "a recap or injected note showed as a recent turn: {recent:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    // message judgment function tests
    #[test]
    fn test_is_tool_only_message_true() {
        let msg = ConversationMessage {
            role: "assistant".to_string(),
            blocks: vec![
                ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Read".to_string(),
                    input_summary: "/path".to_string(),
                },
                ConversationBlock::ToolResult {
                    tool_use_id: String::new(),
                    content: "content".to_string(),
                    is_error: false,
                },
            ],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        };
        assert!(is_tool_only_message(&msg));
    }

    #[test]
    fn test_is_tool_only_message_false() {
        let msg = ConversationMessage {
            role: "assistant".to_string(),
            blocks: vec![
                ConversationBlock::Text("Hello".to_string()),
                ConversationBlock::ToolUse {
                    id: String::new(),
                    input: Vec::new(),
                    name: "Read".to_string(),
                    input_summary: "/path".to_string(),
                },
            ],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        };
        assert!(!is_tool_only_message(&msg));
    }

    #[test]
    fn test_is_thinking_only_message_true() {
        let msg = ConversationMessage {
            role: "assistant".to_string(),
            blocks: vec![ConversationBlock::Thinking("thinking...".to_string())],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        };
        assert!(is_thinking_only_message(&msg));
    }

    #[test]
    fn test_extract_message_text_from_text_block() {
        let msg = ConversationMessage {
            role: "assistant".to_string(),
            blocks: vec![ConversationBlock::Text("Hello world".to_string())],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        };
        assert_eq!(extract_message_text(&msg), "Hello world");
    }

    #[test]
    fn test_extract_message_text_from_tool_result() {
        let msg = ConversationMessage {
            role: "user".to_string(),
            blocks: vec![ConversationBlock::ToolResult {
                tool_use_id: String::new(),
                content: "result content".to_string(),
                is_error: false,
            }],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        };
        assert_eq!(extract_message_text(&msg), "result content");
    }

    #[test]
    fn test_extract_message_text_error_result() {
        let msg = ConversationMessage {
            role: "user".to_string(),
            blocks: vec![ConversationBlock::ToolResult {
                tool_use_id: String::new(),
                content: "error message".to_string(),
                is_error: true,
            }],
            timestamp: None,
            model: None,
            tokens: None,
            timestamp_utc: None,
            billed: Vec::new(),
        };
        assert_eq!(extract_message_text(&msg), "[Error] error message");
    }
}
