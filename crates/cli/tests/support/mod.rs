//! Shared helpers for CLI process tests: a local replay endpoint and fixtures.
//!
//! The endpoint binds loopback on an ephemeral port, so tests never reach a real
//! provider. Every accepted connection is recorded, counted in total and counted per
//! request path. A configurable delay holds the response open, which is how a test
//! keeps one process inside a refresh while another one arrives.
//!
//! Each test binary uses a different subset of these helpers, so unused items here
//! are expected rather than a sign of dead code.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Output as ProcessOutput};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// What one process run produced.
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The binary against `home`, with every XDG location out of the way.
fn configured(home: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quorgi"));
    command
        .args(arguments)
        .env("QUORGI_HOME", home)
        // Herdr's config must never be the developer's own: a test that reads it
        // inherits whatever bindings that machine happens to have.
        .env("HERDR_CONFIG_PATH", home.join("herdr").join("config.toml"))
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME");
    command
}

/// Starts the binary against `home`, with every XDG location out of the way.
pub fn spawn(home: &Path, arguments: &[&str]) -> Child {
    configured(home, arguments)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("starting the quorgi binary")
}

/// Starts the binary as the leader of a new process group, the way Herdr starts a
/// tab-bar command. The caller can then kill that group to reproduce Herdr's cleanup.
#[cfg(unix)]
pub fn spawn_in_own_group(home: &Path, arguments: &[&str]) -> Child {
    use std::os::unix::process::CommandExt;

    configured(home, arguments)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .expect("starting the quorgi binary in its own process group")
}

pub fn capture(output: ProcessOutput) -> Output {
    Output {
        code: output.status.code().expect("the binary exits with a code"),
        stdout: String::from_utf8(output.stdout).expect("utf8 on stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf8 on stderr"),
    }
}

pub fn run(home: &Path, arguments: &[&str]) -> Output {
    capture(
        spawn(home, arguments)
            .wait_with_output()
            .expect("running the quorgi binary"),
    )
}

pub fn run_with(home: &Path, arguments: &[&str], environment: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quorgi"));
    command
        .args(arguments)
        .env("QUORGI_HOME", home)
        // Herdr's config must never be the developer's own: a test that reads it
        // inherits whatever bindings that machine happens to have.
        .env("HERDR_CONFIG_PATH", home.join("herdr").join("config.toml"))
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME");

    for (name, value) in environment {
        command.env(name, value);
    }

    capture(command.output().expect("running the quorgi binary"))
}

/// A run with plain string environment variables, such as `COLUMNS`.
pub fn run_env(home: &Path, arguments: &[&str], environment: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quorgi"));
    command
        .args(arguments)
        .env("QUORGI_HOME", home)
        // Herdr's config must never be the developer's own: a test that reads it
        // inherits whatever bindings that machine happens to have.
        .env("HERDR_CONFIG_PATH", home.join("herdr").join("config.toml"))
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME");

    for (name, value) in environment {
        command.env(name, value);
    }

    capture(command.output().expect("running the quorgi binary"))
}

pub fn temp_home() -> TempDir {
    TempDir::new().expect("temp dir")
}

pub fn envelope(output: &Output) -> serde_json::Value {
    serde_json::from_str(&output.stdout).expect("json on stdout")
}

pub struct Server {
    port: u16,
    hits: Arc<AtomicUsize>,
    by_path: Arc<Mutex<HashMap<String, usize>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    pub fn start(body: impl Into<String>) -> Self {
        Self::configure(200, body, Duration::ZERO)
    }

    pub fn with_status(status: u16, body: impl Into<String>) -> Self {
        Self::configure(status, body, Duration::ZERO)
    }

    /// A server that waits `delay` after reading a request before answering it.
    pub fn with_delay(status: u16, body: impl Into<String>, delay: Duration) -> Self {
        Self::configure(status, body, delay)
    }

    fn configure(status: u16, body: impl Into<String>, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local address").port();
        let body = Arc::new(body.into());
        let hits = Arc::new(AtomicUsize::new(0));
        let by_path = Arc::new(Mutex::new(HashMap::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));

        let thread_hits = Arc::clone(&hits);
        let thread_by_path = Arc::clone(&by_path);
        let thread_requests = Arc::clone(&requests);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };

                let Ok(reader_stream) = stream.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(reader_stream);
                let mut recorded = String::new();

                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    continue;
                }
                recorded.push_str(&request_line);

                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) if line == "\r\n" || line == "\n" => break,
                        Ok(_) => recorded.push_str(&line),
                        Err(_) => break,
                    }
                }

                if let Some(path) = request_path(&request_line) {
                    *thread_by_path
                        .lock()
                        .expect("path counts")
                        .entry(path)
                        .or_insert(0) += 1;
                }
                thread_requests
                    .lock()
                    .expect("requests lock")
                    .push(recorded);
                thread_hits.fetch_add(1, Ordering::SeqCst);

                if !delay.is_zero() {
                    thread::sleep(delay);
                }

                let response = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });

        Self {
            port,
            hits,
            by_path,
            requests,
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Every connection the endpoint accepted.
    pub fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    /// Connections whose request line named this path.
    pub fn path_hits(&self, path: &str) -> usize {
        self.by_path
            .lock()
            .expect("path counts")
            .get(path)
            .copied()
            .unwrap_or(0)
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests lock").clone()
    }
}

fn request_path(request_line: &str) -> Option<String> {
    let mut parts = request_line.split_whitespace();
    let _method = parts.next()?;
    let target = parts.next()?;
    Some(target.split('?').next().unwrap_or(target).to_string())
}

/// A JSON-RPC client over the real binary's three pipes.
///
/// The server is a process, so a request is written as one line and the answer read as
/// one line. Both streams are drained on their own threads: a server that never answers
/// fails the test through [`McpSession::request`]'s timeout instead of hanging it, and a
/// server that writes more than one line cannot fill a pipe nobody reads.
pub struct McpSession {
    child: Child,
    stdin: Option<ChildStdin>,
    answers: Receiver<String>,
    stdout: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<String>>,
    out_thread: Option<JoinHandle<()>>,
    err_thread: Option<JoinHandle<()>>,
    next_id: u64,
}

impl McpSession {
    /// Starts `quorgi mcp` (plus `arguments`) against `home`, all three streams piped.
    pub fn start(home: &Path, arguments: &[&str]) -> Self {
        let mut child = spawn_piped(home, arguments);
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");

        let (sender, answers) = mpsc::channel();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let thread_lines = Arc::clone(&lines);
        let out_thread = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                thread_lines
                    .lock()
                    .expect("stdout lines")
                    .push(line.clone());
                if sender.send(line).is_err() {
                    break;
                }
            }
        });

        let collected = Arc::new(Mutex::new(String::new()));
        let thread_collected = Arc::clone(&collected);
        let err_thread = thread::spawn(move || {
            let mut text = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut text);
            *thread_collected.lock().expect("stderr text") = text;
        });

        Self {
            child,
            stdin: Some(stdin),
            answers,
            stdout: lines,
            stderr: collected,
            out_thread: Some(out_thread),
            err_thread: Some(err_thread),
            next_id: 0,
        }
    }

    /// One request, its `result` returned; a JSON-RPC error fails the test with it.
    pub fn request(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let answer = self.exchange(method, params);
        assert!(
            answer.get("error").is_none(),
            "{method} answered an error: {answer}"
        );
        answer
            .get("result")
            .cloned()
            .unwrap_or(serde_json::Value::Null)
    }

    /// One request, the whole response returned — the error case included.
    pub fn exchange(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        self.next_id += 1;
        let id = self.next_id;
        self.write(serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));

        let line = self
            .answers
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("no answer to {method}: {error}"));
        let answer: serde_json::Value =
            serde_json::from_str(&line).unwrap_or_else(|error| panic!("{line}: {error}"));
        assert_eq!(
            answer["id"], id,
            "the answer names the request it answers: {answer}"
        );
        answer
    }

    /// One notification: no `id`, so the server answers nothing.
    pub fn notify(&mut self, method: &str, params: serde_json::Value) {
        self.write(serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }));
    }

    fn write(&mut self, message: serde_json::Value) {
        let stdin = self.stdin.as_mut().expect("stdin is still open");
        writeln!(stdin, "{message}").expect("write one message");
        stdin.flush().expect("flush one message");
    }

    /// Closes stdin, waits for the exit, and gives back everything the process wrote.
    pub fn close(mut self) -> (ExitStatus, Vec<String>, String) {
        drop(self.stdin.take());

        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("waiting for quorgi mcp") {
                break status;
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("quorgi mcp did not exit after its stdin closed");
            }
            thread::sleep(Duration::from_millis(20));
        };

        if let Some(handle) = self.out_thread.take() {
            handle.join().expect("stdout thread");
        }
        if let Some(handle) = self.err_thread.take() {
            handle.join().expect("stderr thread");
        }

        let lines = self.stdout.lock().expect("stdout lines").clone();
        let stderr = self.stderr.lock().expect("stderr text").clone();
        (status, lines, stderr)
    }
}

/// Starts the binary with all three streams piped: a JSON-RPC host's view of it.
pub fn spawn_piped(home: &Path, arguments: &[&str]) -> Child {
    configured(home, arguments)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("starting the quorgi binary with piped streams")
}

pub fn fixture(name: &str, file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../providers/tests/fixtures")
        .join(name)
        .join(file)
}

pub fn fixture_text(name: &str, file: &str) -> String {
    std::fs::read_to_string(fixture(name, file))
        .unwrap_or_else(|error| panic!("reading fixture {name}/{file}: {error}"))
}
