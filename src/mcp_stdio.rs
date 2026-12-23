//! stdio for `ccsight --mcp` that lets a newer build take over in place.
//!
//! An MCP client keeps its server running for the whole session and does not
//! restart a local one that exits, so an upgrade would otherwise reach no open
//! session. The new build is `exec`ed instead: the pid and both pipes survive.
//! Safe where each request carries its own handshake data (`stands_alone`); a
//! client on a protocol revision without that keeps the build it started.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, DuplexStream};

/// Input already read from the client, for the build taking over.
const UNREAD_ENV: &str = "CCSIGHT_MCP_UNREAD";
const TAKEOVER_FLAG: &str = "--mcp-takeover";
const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
const PIPE_BYTES: usize = 64 * 1024;

/// Requests the client is still owed an answer for.
#[derive(Default)]
struct Traffic {
    pending: Vec<Value>,
    /// Subscriptions stay unanswered for life, so they never block a takeover.
    streams: Vec<Value>,
}

impl Traffic {
    fn incoming(&mut self, msg: &Value) {
        match (msg["method"].as_str(), msg.get("id")) {
            (Some("notifications/cancelled"), _) => self.settle(&msg["params"]["requestId"]),
            (Some("subscriptions/listen"), Some(id)) => self.streams.push(id.clone()),
            (Some(_), Some(id)) => self.pending.push(id.clone()),
            _ => {}
        }
    }

    fn outgoing(&mut self, msg: &Value) {
        if msg.get("method").is_none()
            && let Some(id) = msg.get("id")
        {
            self.settle(id);
        }
    }

    fn settle(&mut self, id: &Value) {
        self.pending.retain(|p| p != id);
        self.streams.retain(|s| s != id);
    }

    /// Tells the client to read the tool list again, then closes each stream
    /// so that it opens a new one with the build taking over.
    fn closing_lines(&self) -> Vec<Value> {
        self.streams
            .iter()
            .flat_map(|id| {
                let meta = json!({ SUBSCRIPTION_ID: id });
                [
                    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed",
                           "params": {"_meta": meta}}),
                    json!({"jsonrpc": "2.0", "id": id,
                           "result": {"resultType": "complete", "_meta": meta}}),
                ]
            })
            .collect()
    }
}

/// A request a freshly started server can answer without a handshake.
fn stands_alone(msg: &Value) -> bool {
    msg.get("id").is_some()
        && msg["method"].is_string()
        && msg["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"].is_string()
}

type Stamp = (SystemTime, u64);

/// The executable this process started from.
struct Build {
    exe: PathBuf,
    running: Stamp,
    rejected: Option<Stamp>,
}

impl Build {
    fn current() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let running = Self::stamp(&exe)?;
        Some(Self {
            exe,
            running,
            rejected: None,
        })
    }

    fn stamp(exe: &std::path::Path) -> Option<Stamp> {
        let meta = std::fs::metadata(exe).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    /// Whether another build is in place and starts. A half-written file, or a
    /// build that does not know the takeover flag, fails the trial run.
    fn replaced(&mut self) -> bool {
        let Some(found) = Self::stamp(&self.exe) else {
            return false;
        };
        if found == self.running || self.rejected == Some(found) {
            return false;
        }
        let starts = Command::new(&self.exe)
            .args([TAKEOVER_FLAG, "--version"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !starts {
            self.rejected = Some(found);
        }
        starts
    }

    /// Returns only when the new build could not be started.
    #[cfg(unix)]
    fn take_over(&self, limit: usize, unread: Vec<u8>) -> io::Error {
        use std::os::unix::{ffi::OsStringExt, process::CommandExt};
        Command::new(&self.exe)
            .args(["--mcp", TAKEOVER_FLAG, "--limit", &limit.to_string()])
            .env(UNREAD_ENV, OsString::from_vec(unread))
            .exec()
    }

    #[cfg(not(unix))]
    fn take_over(&self, _limit: usize, _unread: Vec<u8>) -> io::Error {
        io::ErrorKind::Unsupported.into()
    }
}

fn lock(traffic: &Mutex<Traffic>) -> MutexGuard<'_, Traffic> {
    traffic.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write_line(line: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(line)?;
    out.flush()
}

/// Stdin without the standard library's own buffer, whose content would be
/// out of reach at a takeover.
#[cfg(unix)]
fn raw_stdin() -> io::Result<std::fs::File> {
    use std::os::fd::AsFd;
    Ok(io::stdin().as_fd().try_clone_to_owned()?.into())
}

#[cfg(not(unix))]
fn raw_stdin() -> io::Result<io::Stdin> {
    Ok(io::stdin())
}

/// The input a previous build had read but not answered.
#[cfg(unix)]
fn inherited_input(took_over: bool) -> Vec<u8> {
    use std::os::unix::ffi::OsStringExt;
    let unread = took_over.then(|| std::env::var_os(UNREAD_ENV)).flatten();
    unread.map(OsString::into_vec).unwrap_or_default()
}

#[cfg(not(unix))]
fn inherited_input(_took_over: bool) -> Vec<u8> {
    Vec::new()
}

/// Forwards client lines to the server, stepping aside for a newer build when
/// a request arrives with nothing else in progress.
fn pump_input(
    input: impl Read,
    capacity: usize,
    mut server: DuplexStream,
    traffic: &Mutex<Traffic>,
    limit: usize,
    rt: &tokio::runtime::Handle,
) {
    let mut build = Build::current();
    let mut input = BufReader::with_capacity(capacity, input);
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        if let Ok(msg) = serde_json::from_slice::<Value>(&line) {
            // Held through the takeover: no answer may be half written then.
            let mut open = lock(traffic);
            if open.pending.is_empty()
                && stands_alone(&msg)
                && let Some(build) = build.as_mut()
                && build.replaced()
            {
                for closing in open.closing_lines() {
                    if write_line(format!("{closing}\n").as_bytes()).is_err() {
                        return;
                    }
                }
                open.streams.clear();
                let unread = [line.as_slice(), input.buffer()].concat();
                let _still_running = build.take_over(limit, unread);
            }
            open.incoming(&msg);
        }
        if rt.block_on(server.write_all(&line)).is_err() {
            return;
        }
        line.clear();
    }
}

fn pump_output(server: DuplexStream, traffic: &Mutex<Traffic>, rt: &tokio::runtime::Handle) {
    let mut server = tokio::io::BufReader::new(server);
    let mut line = Vec::new();
    while rt
        .block_on(server.read_until(b'\n', &mut line))
        .is_ok_and(|n| n > 0)
    {
        let mut open = lock(traffic);
        if write_line(&line).is_err() {
            return;
        }
        if let Ok(msg) = serde_json::from_slice(&line) {
            open.outgoing(&msg);
        }
        drop(open);
        line.clear();
    }
}

/// The server's ends of the client's pipes, and the thread that must finish
/// before the process exits for the last answer to be written.
pub(crate) fn connect(
    limit: usize,
    took_over: bool,
) -> io::Result<(DuplexStream, DuplexStream, std::thread::JoinHandle<()>)> {
    let (to_server, server_in) = tokio::io::duplex(PIPE_BYTES);
    let (server_out, from_server) = tokio::io::duplex(PIPE_BYTES);
    let traffic = Arc::new(Mutex::new(Traffic::default()));
    let rt = tokio::runtime::Handle::current();

    let stdin = raw_stdin()?;
    let unread = inherited_input(took_over);
    // One read must drain the inherited input, or a second takeover would
    // leave part of it behind.
    let capacity = unread.len().max(PIPE_BYTES);
    let (seen, handle) = (traffic.clone(), rt.clone());
    std::thread::spawn(move || {
        let input = io::Cursor::new(unread).chain(stdin);
        pump_input(input, capacity, to_server, &seen, limit, &handle);
    });
    let output = std::thread::spawn(move || pump_output(from_server, &traffic, &rt));
    Ok((server_in, server_out, output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unanswered_requests_hold_back_a_takeover() {
        let mut t = Traffic::default();
        t.incoming(&json!({"id": 1, "method": "tools/call"}));
        t.incoming(&json!({"id": "s", "method": "subscriptions/listen"}));
        t.incoming(&json!({"id": 2, "method": "tools/list"}));
        t.incoming(&json!({"method": "notifications/initialized"}));
        assert_eq!(t.pending, [json!(1), json!(2)]);

        t.outgoing(&json!({"method": "notifications/message", "id": 1}));
        t.outgoing(&json!({"id": 1, "result": {}}));
        assert_eq!(t.pending, [json!(2)]);
        t.incoming(&json!({"method": "notifications/cancelled", "params": {"requestId": 2}}));
        assert!(t.pending.is_empty());
        assert_eq!(t.streams, [json!("s")]);

        t.outgoing(&json!({"id": "s", "error": {}}));
        assert!(t.closing_lines().is_empty(), "a refused stream is not open");
    }

    #[test]
    fn a_client_that_shook_hands_once_keeps_its_build() {
        let meta = json!({"io.modelcontextprotocol/protocolVersion": "any"});
        let request = json!({"id": 1, "method": "tools/call", "params": {"_meta": meta}});
        assert!(stands_alone(&request));
        assert!(!stands_alone(
            &json!({"id": 1, "method": "tools/call", "params": {}})
        ));
        assert!(!stands_alone(
            &json!({"method": "notifications/cancelled", "params": {"_meta": meta}})
        ));
    }
}
