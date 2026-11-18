//! The public-IP echo fetch, against a loopback server.
//!
//! Every case drives the real [`ReqwestClient`] through the [`HttpClient`] seam at a
//! local stub: the endpoint answers over a real socket, but nothing leaves the
//! machine, and the client's timeout is exercised for real rather than simulated.
//! The `endpoint` parameter is what points the fetch at the stub — the same escape hatch
//! the config offers a locked-down network.

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use quorgi_providers::http::ReqwestClient;
use quorgi_providers::pubip;

/// An HTTP server that answers every request with one canned response.
struct Echo {
    base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
    hits: Arc<AtomicUsize>,
}

impl Echo {
    fn start(status: u16, body: &'static str) -> Self {
        Self::with_delay(status, body, Duration::ZERO)
    }

    /// A server that waits `delay` after reading the request, so a short client
    /// timeout has something to expire against.
    fn with_delay(status: u16, body: &'static str, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local address").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let hits = Arc::new(AtomicUsize::new(0));

        let thread_requests = Arc::clone(&requests);
        let thread_hits = Arc::clone(&hits);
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

                thread_requests
                    .lock()
                    .expect("requests lock")
                    .push(recorded);
                thread_hits.fetch_add(1, Ordering::SeqCst);

                if !delay.is_zero() {
                    thread::sleep(delay);
                }

                let response = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });

        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            requests,
            hits,
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests lock").clone()
    }
}

fn address(text: &str) -> IpAddr {
    text.parse().expect("ip address")
}

#[test]
fn a_trimmed_answer_is_the_machines_public_address() {
    let echo = Echo::start(200, " 203.0.113.7\n");
    let client = ReqwestClient::new().expect("client");

    let found = pubip::public_ip(&client, Some(&echo.base_url)).expect("an answer");

    assert_eq!(found, address("203.0.113.7"));
    assert_eq!(echo.hits(), 1);
}

#[test]
fn the_echo_request_is_one_plain_get_that_names_quorgi() {
    let echo = Echo::start(200, "203.0.113.7");
    let client = ReqwestClient::new().expect("client");

    pubip::public_ip(&client, Some(&echo.base_url)).expect("an answer");

    let requests = echo.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(request.starts_with("GET / HTTP/1.1\r\n"), "{request}");
    let lowercased = request.to_lowercase();
    assert!(
        lowercased.contains("user-agent: quorgi/"),
        "an echo service sees no quorgi agent: {request}"
    );
    assert!(lowercased.contains("accept: text/plain"), "{request}");
}

#[test]
fn a_v6_answer_is_read_as_an_address_too() {
    let echo = Echo::start(200, "2001:db8::1\n");
    let client = ReqwestClient::new().expect("client");

    let found = pubip::public_ip(&client, Some(&echo.base_url)).expect("an answer");

    assert_eq!(found, address("2001:db8::1"));
}

#[test]
fn an_answer_that_is_not_an_address_reports_the_endpoint_and_a_preview() {
    let echo = Echo::start(200, "<html>blocked by the network</html>");
    let client = ReqwestClient::new().expect("client");

    let reason = pubip::public_ip(&client, Some(&echo.base_url)).expect_err("no address");

    assert!(reason.starts_with("no echo endpoint answered"), "{reason}");
    assert!(reason.contains(&echo.base_url), "{reason}");
    assert!(
        reason.contains("not an IP address: <html>blocked by the network"),
        "{reason}"
    );
    assert_eq!(echo.hits(), 1);
}

#[test]
fn an_empty_answer_is_not_an_address() {
    let echo = Echo::start(200, "");
    let client = ReqwestClient::new().expect("client");

    let reason = pubip::public_ip(&client, Some(&echo.base_url)).expect_err("no address");

    assert!(reason.contains("not an IP address: (empty)"), "{reason}");
}

#[test]
fn an_error_status_is_not_read_as_a_body() {
    let echo = Echo::start(503, "203.0.113.7");
    let client = ReqwestClient::new().expect("client");

    let reason = pubip::public_ip(&client, Some(&echo.base_url)).expect_err("no address");

    assert!(reason.contains("answered HTTP 503"), "{reason}");
}

#[test]
fn a_silent_endpoint_times_out_instead_of_waiting_for_the_adapter_budget() {
    // The endpoint holds the answer for longer than the client's timeout: the fetch
    // must give up on its own deadline, not on the server's.
    let echo = Echo::with_delay(200, "203.0.113.7", Duration::from_secs(5));
    let client = ReqwestClient::with_timeout(Duration::from_millis(200)).expect("client");

    let reason = pubip::public_ip(&client, Some(&echo.base_url)).expect_err("no address");

    assert!(reason.contains("timed out"), "{reason}");
}

#[test]
fn a_reachable_endpoint_that_never_answers_like_a_server_is_reported() {
    // Nothing listens on the port the listener just released: the connection is
    // refused, which is a transport failure rather than a timeout.
    let port = TcpListener::bind("127.0.0.1:0")
        .expect("bind loopback")
        .local_addr()
        .expect("local address")
        .port();
    let client = ReqwestClient::with_timeout(Duration::from_millis(500)).expect("client");

    let reason = pubip::public_ip(&client, Some(&format!("http://127.0.0.1:{port}")))
        .expect_err("no address");

    assert!(reason.contains("network error"), "{reason}");
}

#[test]
fn the_configured_endpoint_replaces_the_defaults_instead_of_being_tried_first() {
    // `endpoint` must not fall back to the well-known endpoints: a test (or a locked-down
    // network) would otherwise reach the internet after its own endpoint failed.
    let echo = Echo::start(200, "not an address");
    let client = ReqwestClient::new().expect("client");

    pubip::public_ip(&client, Some(&echo.base_url)).expect_err("no address");

    assert_eq!(echo.hits(), 1, "the configured endpoint was asked once");
}
