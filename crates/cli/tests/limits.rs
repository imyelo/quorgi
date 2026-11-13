//! `[providers.<id>]` overrides, as a user can observe them.
//!
//! The adapter ships with a one-minute interval and a five-minute TTL. These cases
//! write different values into the config and watch whether `get` and `refresh` make
//! another request, which is the only effect the overrides are supposed to have.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::Timestamp;
use support::{Server, fixture, fixture_text};
use tempfile::TempDir;

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(home: &Path, arguments: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_quorgi"))
        .args(arguments)
        .env("QUORGI_HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME")
        .output()
        .expect("running the quorgi binary");

    Output {
        code: output.status.code().expect("the binary exits with a code"),
        stdout: String::from_utf8(output.stdout).expect("utf8 on stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf8 on stderr"),
    }
}

fn temp_home() -> TempDir {
    TempDir::new().expect("temp dir")
}

fn write_config(home: &Path, base_url: &str, min_interval_secs: u64, ttl_secs: u64) {
    fs::write(
        home.join("config.toml"),
        format!(
            concat!(
                "[providers.codex]\n",
                "min_interval_secs = {}\n",
                "ttl_secs = {}\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{}\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            min_interval_secs,
            ttl_secs,
            fixture("ok-full", "auth.json").display(),
            base_url,
        ),
    )
    .expect("write config");
}

fn snapshot_path(home: &Path) -> PathBuf {
    home.join("cache/snapshots/codex-work.json")
}

/// Produces a snapshot dated `age_secs` in the past, then hides the coordination
/// state of the refresh that produced it.
fn seed_old_snapshot(home: &Path, server: &Server, age_secs: i64) -> PathBuf {
    write_config(home, &server.base_url(), 60, 300);
    let refreshed = run(home, &["refresh", "--json"]);
    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);

    let path = snapshot_path(home);
    let mut snapshot: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("snapshot")).expect("json");
    let observed =
        Timestamp::from_second(Timestamp::now().as_second() - age_secs).expect("timestamp");
    snapshot["observed_at"] = serde_json::json!(observed.to_string());
    fs::write(&path, serde_json::to_string(&snapshot).expect("json")).expect("rewrite snapshot");

    path
}

fn envelope(output: &Output) -> serde_json::Value {
    serde_json::from_str(&output.stdout).expect("json on stdout")
}

#[test]
fn ttl_secs_override_decides_whether_get_requests() {
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    let source = temp_home();
    let seeded = seed_old_snapshot(source.path(), &server, 120);
    let hits_after_seed = server.hits();

    let fresh_home = temp_home();
    let stale_home = temp_home();
    for home in [fresh_home.path(), stale_home.path()] {
        fs::create_dir_all(home.join("cache/snapshots")).expect("snapshots dir");
        fs::copy(&seeded, snapshot_path(home)).expect("copy the snapshot");
    }

    // The same snapshot, two TTLs: five minutes is longer than its age, one minute is not.
    write_config(fresh_home.path(), &server.base_url(), 0, 900);
    write_config(stale_home.path(), &server.base_url(), 0, 60);

    let fresh = run(fresh_home.path(), &["get", "--json"]);
    assert_eq!(fresh.code, 0, "stderr: {}", fresh.stderr);
    assert_eq!(
        server.hits(),
        hits_after_seed,
        "fresh data is not refreshed"
    );
    assert_eq!(envelope(&fresh)["accounts"][0]["stale"], false);

    let stale = run(stale_home.path(), &["get", "--json"]);
    assert_eq!(stale.code, 0, "stderr: {}", stale.stderr);
    assert_eq!(
        server.hits(),
        hits_after_seed + 2,
        "an expired TTL with an open interval refreshes once"
    );
    assert_eq!(
        envelope(&stale)["accounts"][0]["stale"],
        false,
        "just refreshed"
    );
}

#[test]
fn min_interval_secs_override_decides_whether_a_second_refresh_requests() {
    let server = Server::start(fixture_text("ok-full", "usage.json"));

    let unthrottled = temp_home();
    write_config(unthrottled.path(), &server.base_url(), 0, 300);
    for _ in 0..2 {
        let output = run(unthrottled.path(), &["refresh", "--json"]);
        assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    }
    assert_eq!(
        server.hits(),
        4,
        "an interval of zero lets both refreshes through"
    );

    let throttled = temp_home();
    write_config(throttled.path(), &server.base_url(), 60, 300);
    let first = run(throttled.path(), &["refresh", "--json"]);
    assert_eq!(first.code, 0, "stderr: {}", first.stderr);
    let hits_after_first = server.hits();

    let second = run(throttled.path(), &["refresh", "--json"]);
    assert_eq!(
        second.code, 0,
        "a refresh suppressed by the interval is not a failure: {}",
        second.stderr
    );
    assert_eq!(
        server.hits(),
        hits_after_first,
        "the default interval suppresses the second refresh"
    );
    assert_eq!(envelope(&second)["accounts"][0]["status"], "ok");
}
