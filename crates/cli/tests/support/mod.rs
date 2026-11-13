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
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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
