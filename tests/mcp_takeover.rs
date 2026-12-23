//! A running `ccsight --mcp` hands its client to a newer build in place.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

struct Server {
    dir: PathBuf,
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Value>,
}

impl Server {
    fn start(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ccsight_{name}_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        install(&dir, |to| {
            std::fs::copy(env!("CARGO_BIN_EXE_ccsight"), to).unwrap();
        });
        let mut child = Command::new(dir.join("ccsight"))
            .arg("--mcp")
            .env("HOME", dir.join("home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if tx.send(serde_json::from_str(&line).unwrap()).is_err() {
                    return;
                }
            }
        });
        Self {
            dir,
            child,
            stdin,
            lines,
        }
    }

    fn send(&mut self, requests: &[Value]) {
        let text: String = requests.iter().map(|r| format!("{r}\n")).collect();
        self.stdin.write_all(text.as_bytes()).unwrap();
    }

    fn next(&self) -> Value {
        self.lines.recv_timeout(Duration::from_secs(30)).unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// Puts a new executable in place by rename, the way an installer does.
fn install(dir: &Path, write: impl Fn(&Path)) {
    use std::os::unix::fs::PermissionsExt;
    let staged = dir.join("staged");
    write(&staged);
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
    let file = std::fs::File::options().write(true).open(&staged).unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
    drop(file);
    std::fs::rename(&staged, dir.join("ccsight")).unwrap();
}

fn request(id: u32, method: &str, extra: Value) -> Value {
    let mut params = json!({"_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {},
    }});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn listen(id: u32) -> Value {
    let wanted = json!({"notifications": {"toolsListChanged": true}});
    request(id, "subscriptions/listen", wanted)
}

#[test]
fn a_newer_build_answers_without_dropping_the_connection() {
    let mut server = Server::start("takeover");
    server.send(&[listen(1)]);
    assert_eq!(
        server.next()["method"],
        "notifications/subscriptions/acknowledged"
    );
    server.send(&[request(2, "tools/list", json!({}))]);
    assert_eq!(server.next()["id"], 2);

    for round in [10, 20] {
        install(&server.dir, |to| {
            std::fs::copy(env!("CARGO_BIN_EXE_ccsight"), to).unwrap();
        });
        // Sent as one write, so the outgoing build reads past the request that
        // triggers the takeover.
        server.send(&[
            request(round, "tools/list", json!({})),
            request(round + 1, "tools/list", json!({})),
        ]);
        let changed = server.next();
        assert_eq!(changed["method"], "notifications/tools/list_changed");
        let closed = server.next();
        assert_eq!(closed["result"]["resultType"], "complete");
        let mut answered = [server.next(), server.next()].map(|m| {
            assert!(m["result"]["tools"].is_array(), "{m}");
            m["id"].as_u64().unwrap()
        });
        answered.sort_unstable();
        assert_eq!(answered, [u64::from(round), u64::from(round) + 1]);

        server.send(&[listen(round + 2)]);
        assert_eq!(
            server.next()["method"],
            "notifications/subscriptions/acknowledged"
        );
    }
    assert!(server.child.try_wait().unwrap().is_none());
}

#[test]
fn a_build_that_does_not_start_never_takes_over() {
    let mut server = Server::start("broken");
    server.send(&[request(1, "tools/list", json!({}))]);
    assert_eq!(server.next()["id"], 1);

    install(&server.dir, |to| {
        std::fs::write(to, "#!/bin/sh\nexit 2\n").unwrap();
    });
    server.send(&[request(2, "tools/list", json!({}))]);
    let answer = server.next();
    assert_eq!(answer["id"], 2);
    assert!(answer["result"]["tools"].is_array());
}
