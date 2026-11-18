//! `[precondition.public_ip]` as a person can observe it.
//!
//! The echo endpoint is a loopback server this file owns and the config names it in
//! `endpoint`, so nothing here reaches a real echo service; the provider answers from the
//! shared loopback stub. Every case drives the real binary, because "the refresh did
//! not ask the provider" is only observable as a request that never arrived.
//!
//! The interval is zero, so a second query is not throttled, and the TTL is zero, so
//! nothing is fresh — except a snapshot observed in this very second, which is why the
//! tests that need a stale cache date the seeded files back ten minutes. Both knobs are
//! the `[providers.<id>]` overrides' job.

mod support;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use support::{Server, envelope, fixture, fixture_text, run, temp_home};

/// The address `[precondition.public_ip]` accepts in these tests.
const HOME_IP: &str = "203.0.113.7";
/// An address it does not.
const ELSEWHERE_IP: &str = "198.51.100.4";

/// An echo endpoint whose answer a test can change between requests.
///
/// The shared [`Server`] answers one canned body for every path; a precondition test
/// needs the opposite, because the point of two cases here is that the machine's
/// address moves while the process's own files stay put.
struct Echo {
    url: String,
    answer: Arc<Mutex<String>>,
    hits: Arc<AtomicUsize>,
}

impl Echo {
    fn start(answer: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local address").port();
        let answer = Arc::new(Mutex::new(answer.to_string()));
        let hits = Arc::new(AtomicUsize::new(0));

        let thread_answer = Arc::clone(&answer);
        let thread_hits = Arc::clone(&hits);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let Ok(reader_stream) = stream.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(reader_stream);

                // The request line, then the headers up to the blank line.
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    match reader.read_line(&mut header) {
                        Ok(0) => break,
                        Ok(_) if header == "\r\n" || header == "\n" => break,
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }

                thread_hits.fetch_add(1, Ordering::SeqCst);
                let body = thread_answer.lock().expect("answer lock").clone();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });

        Self {
            url: format!("http://127.0.0.1:{port}"),
            answer,
            hits,
        }
    }

    /// The answer every later request gets.
    fn answer(&self, body: &str) {
        *self.answer.lock().expect("answer lock") = body.to_string();
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

/// Two codex accounts, both gated by the same precondition.
fn write_config(home: &Path, base_url: &str, echo: &str, expect: &str) {
    fs::write(
        home.join("config.toml"),
        format!(
            concat!(
                "[providers.codex]\n",
                "min_interval_secs = 0\n",
                "ttl_secs = 0\n",
                "\n",
                "[precondition.public_ip]\n",
                "expect = \"{expect}\"\n",
                "endpoint = \"{echo}\"\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{auth}\" }}\n",
                "options = {{ base_url = \"{base_url}\" }}\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-home\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{auth}\" }}\n",
                "options = {{ base_url = \"{base_url}\" }}\n",
            ),
            base_url = base_url,
            echo = echo,
            expect = expect,
            auth = fixture("ok-full", "auth.json").display(),
        ),
    )
    .expect("write config");
}

/// One stored snapshot, as the file holds it.
fn stored(home: &Path, id: &str) -> serde_json::Value {
    let path = home.join(format!("cache/snapshots/{id}.json"));
    let text =
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).expect("snapshot json")
}

/// Dates the public-IP memo back, so the next implicit query asks the echo endpoint
/// again. This is the test's stand-in for a minute passing: the memo's whole point is
/// that it answers for that long, so a test that needs a new answer must age it.
fn age_memo(home: &Path, age_secs: i64) {
    let path = home.join("state/state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("state file")).expect("state json");
    let answered = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() - age_secs)
        .expect("timestamp");
    state["public_ip"]["at"] = serde_json::json!(answered.to_string());
    fs::write(&path, serde_json::to_string(&state).expect("json")).expect("rewrite state");
}

/// Dates both seeded snapshots back, so a `get` has to decide again instead of
/// reusing data observed in this very second.
fn age_snapshots(home: &Path, age_secs: i64) {
    let observed = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() - age_secs)
        .expect("timestamp");

    for id in ["codex-work", "codex-home"] {
        let mut snapshot = stored(home, id);
        snapshot["observed_at"] = serde_json::json!(observed.to_string());
        let path = home.join(format!("cache/snapshots/{id}.json"));
        fs::write(&path, serde_json::to_string(&snapshot).expect("json"))
            .expect("rewrite snapshot");
    }
}

#[test]
fn a_mismatched_public_ip_holds_both_accounts_after_one_echo_request() {
    let provider = Server::start(fixture_text("ok-full", "usage.json"));
    let echo = Echo::start(HOME_IP);
    let home = temp_home();
    write_config(home.path(), &provider.base_url(), &echo.url, HOME_IP);

    let seeded = run(home.path(), &["refresh", "--json"]);
    assert_eq!(seeded.code, 0, "stderr: {}", seeded.stderr);
    assert_eq!(provider.hits(), 4, "two requests per account");
    age_snapshots(home.path(), 600);
    let observed_at = stored(home.path(), "codex-work")["observed_at"].clone();
    assert!(observed_at.is_string(), "{observed_at}");

    // The machine is now somewhere the config does not accept, and the minute the
    // memo answers for has passed.
    echo.answer(ELSEWHERE_IP);
    age_memo(home.path(), 3_600);
    let provider_hits = provider.hits();
    let echo_hits = echo.hits();

    let held = run(home.path(), &["get", "--json"]);

    assert_eq!(held.code, 0, "a held `get` still answers: {}", held.stderr);
    assert_eq!(
        provider.hits(),
        provider_hits,
        "a held refresh issues no provider request"
    );
    assert_eq!(
        echo.hits(),
        echo_hits + 1,
        "one verdict serves every account of the invocation"
    );

    let value = envelope(&held);
    for account in value["accounts"].as_array().expect("accounts") {
        assert_eq!(account["status"], "held");
        let message = account["error"]["message"].as_str().expect("a reason");
        assert!(
            message.contains(ELSEWHERE_IP) && message.contains(HOME_IP),
            "the reason names what it got and what it wants: {message}"
        );
        assert_eq!(
            account["windows"].as_array().map(Vec::len),
            Some(2),
            "the numbers of the last observation are kept"
        );
    }

    let kept = stored(home.path(), "codex-work");
    assert_eq!(
        kept["observed_at"], observed_at,
        "a hold does not move the observation time"
    );
}

#[test]
fn a_held_account_reads_hold_and_refresh_exits_one() {
    let provider = Server::start(fixture_text("ok-full", "usage.json"));
    let echo = Echo::start(HOME_IP);
    let home = temp_home();
    write_config(home.path(), &provider.base_url(), &echo.url, HOME_IP);

    let seeded = run(home.path(), &["refresh", "--json"]);
    assert_eq!(seeded.code, 0, "stderr: {}", seeded.stderr);
    age_snapshots(home.path(), 600);
    echo.answer(ELSEWHERE_IP);
    age_memo(home.path(), 3_600);

    let text = run(home.path(), &["get"]);
    assert_eq!(text.code, 0, "stderr: {}", text.stderr);
    let marked = text
        .stdout
        .lines()
        .filter(|line| line.contains("hold!"))
        .count();
    assert_eq!(
        marked, 4,
        "every printed line says why it is not moving: {}",
        text.stdout
    );

    let provider_hits = provider.hits();
    let refreshed = run(home.path(), &["refresh"]);

    assert_eq!(
        refreshed.code, 1,
        "a held refresh is the error the person sees: {}",
        refreshed.stdout
    );
    assert!(refreshed.stdout.contains("hold!"), "{}", refreshed.stdout);
    assert_eq!(
        provider.hits(),
        provider_hits,
        "an explicit trigger does not bypass the precondition"
    );
}

#[test]
fn a_matching_public_ip_lets_the_refresh_through() {
    let provider = Server::start(fixture_text("ok-full", "usage.json"));
    let echo = Echo::start(HOME_IP);
    let home = temp_home();
    write_config(home.path(), &provider.base_url(), &echo.url, HOME_IP);

    let refreshed = run(home.path(), &["refresh", "--json"]);

    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);
    assert_eq!(provider.hits(), 4, "both accounts were asked");
    assert_eq!(echo.hits(), 1, "one echo request for the whole invocation");
    let value = envelope(&refreshed);
    assert_eq!(value["accounts"][0]["status"], "ok");
    assert!(
        value["accounts"][0]["error"].is_null(),
        "and no reason is attached"
    );
}

#[test]
fn an_implicit_query_reuses_the_memo_instead_of_asking_again() {
    let provider = Server::start(fixture_text("ok-full", "usage.json"));
    let echo = Echo::start(HOME_IP);
    let home = temp_home();
    write_config(home.path(), &provider.base_url(), &echo.url, HOME_IP);

    let first = run(home.path(), &["get", "--json"]);
    assert_eq!(envelope(&first)["accounts"][0]["status"], "ok");
    age_snapshots(home.path(), 600);

    // The network moved, but the answer on file is seconds old: a minute of reuse is
    // what keeps the tab bar's children and the pane's worker from each asking.
    echo.answer(ELSEWHERE_IP);
    let echo_hits = echo.hits();
    let provider_hits = provider.hits();
    let second = run(home.path(), &["get", "--json"]);

    assert_eq!(
        echo.hits(),
        echo_hits,
        "the memo answered instead of a request"
    );
    assert_eq!(provider.hits(), provider_hits + 4, "and the refresh ran");
    assert_eq!(
        envelope(&second)["accounts"][0]["status"],
        "ok",
        "and the verdict is the memo's"
    );
}

#[test]
fn an_explicit_refresh_re_resolves_past_the_memo() {
    let provider = Server::start(fixture_text("ok-full", "usage.json"));
    let echo = Echo::start(ELSEWHERE_IP);
    let home = temp_home();
    write_config(home.path(), &provider.base_url(), &echo.url, HOME_IP);

    // The first query records the wrong address in the memo and holds the refresh.
    let held = run(home.path(), &["get", "--json"]);
    assert_eq!(envelope(&held)["accounts"][0]["status"], "held");
    assert_eq!(provider.hits(), 0, "held before any provider request");
    let echo_hits = echo.hits();

    // The machine is back on the network it is supposed to query from. An implicit
    // query would reuse the memo; a person's explicit refresh must ask again.
    echo.answer(HOME_IP);
    let refreshed = run(home.path(), &["refresh", "--json"]);

    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);
    assert_eq!(
        echo.hits(),
        echo_hits + 1,
        "the explicit trigger bypassed the memo"
    );
    assert_eq!(provider.hits(), 4, "and the provider answered");
    assert_eq!(envelope(&refreshed)["accounts"][0]["status"], "ok");
}

#[test]
fn an_echo_endpoint_that_cannot_answer_holds_the_refresh() {
    let provider = Server::start(fixture_text("ok-full", "usage.json"));
    let echo = Echo::start("<html>blocked by the network</html>");
    let home = temp_home();
    write_config(home.path(), &provider.base_url(), &echo.url, HOME_IP);

    let held = run(home.path(), &["get", "--json"]);

    assert_eq!(
        provider.hits(),
        0,
        "an undetermined network is treated as the wrong one"
    );
    let value = envelope(&held);
    assert_eq!(value["accounts"][0]["status"], "held");
    assert_eq!(
        value["accounts"][0]["error"]["message"],
        "public IP unknown: no echo endpoint answered"
    );
}
