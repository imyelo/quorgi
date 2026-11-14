//! The one recorded live capture, checked for structure rather than for numbers.
//!
//! Percentages, reset times and card counts move between captures, so nothing here
//! pins them. What must hold is the contract around them: the body parses, the
//! refresh is `ok`, exactly one window is primary, and no identifier was left in
//! the committed bytes.

// A shared helper module: this test file uses only part of the fixture harness.
#[allow(dead_code)]
mod support;

use std::fs;

use jiff::Timestamp;
use quorgi_core::credential;
use quorgi_core::domain::{Snapshot, Status};
use quorgi_providers::FetchContext;
use quorgi_providers::codex;

use support::Scenario;

const RECORDED: &str = "recorded/live-2026-11-13";
const ZERO_UUID: &str = "00000000-0000-4000-8000-000000000000";
const PLACEHOLDER_EMAIL: &str = "user@example.invalid";

fn now() -> Timestamp {
    "2026-11-13T00:00:00Z".parse().expect("timestamp")
}

fn recorded_refresh() -> Snapshot {
    let scenario = Scenario::load(RECORDED);
    let account = scenario.account();
    let replay = scenario.replay();
    let credential = credential::resolve(
        &account.credential,
        std::path::Path::new("/nonexistent/quorgi-test-secrets.toml"),
        now(),
    )
    .expect("the fixture credential resolves");
    let observation = codex::fetch(
        &account,
        &FetchContext {
            http: &replay,
            now: now(),
            credential: &credential,
        },
    )
    .unwrap_or_else(|failure| panic!("the capture must normalise: {failure:?}"));

    Snapshot::observed(&account, now(), observation)
}

// REC-01
#[test]
fn the_live_capture_normalises_to_ok_with_one_primary_window() {
    let snapshot = recorded_refresh();

    assert_eq!(
        snapshot.status,
        Status::Ok,
        "a real body must not degrade: {:?}",
        snapshot.error
    );
    assert!(snapshot.error.is_none());
    assert!(snapshot.plan.is_some(), "the capture names a plan");
    assert!(
        !snapshot.windows.is_empty(),
        "the capture has at least one window"
    );

    let primaries: Vec<&str> = snapshot
        .windows
        .iter()
        .filter(|window| window.primary)
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(
        primaries.len(),
        1,
        "exactly one window is primary, whichever duration the plan chose: {primaries:?}"
    );

    for window in &snapshot.windows {
        assert!(!window.id.is_empty(), "every window has an id");
        assert!(
            window
                .used_percent
                .is_none_or(|percent| (0.0..=100.0).contains(&percent)),
            "percentages stay in range: {}",
            window.id
        );
    }
}

// REC-02
#[test]
fn the_card_count_and_the_card_detail_agree() {
    let snapshot = recorded_refresh();
    let Some(reset_cards) = snapshot.reset_cards.as_ref() else {
        return;
    };

    assert_eq!(
        reset_cards.count as usize,
        reset_cards.cards.as_ref().map_or(0, Vec::len)
    );
    assert!(
        reset_cards
            .cards
            .as_ref()
            .is_some_and(|cards| cards.iter().all(|card| !card.status.is_empty())),
        "every card keeps the status the provider sent"
    );
    assert!(
        reset_cards
            .cards
            .as_ref()
            .is_some_and(|cards| cards.iter().any(|card| card.expires_at.is_some())),
        "this capture has cards with an expiry date"
    );
}

// REC-03
#[test]
fn the_committed_capture_carries_no_identifier() {
    for file in ["usage.json", "reset-cards.json", "auth.json", "meta.toml"] {
        let path = support::fixture(RECORDED, file);
        let text =
            fs::read_to_string(&path).unwrap_or_else(|error| panic!("reading {file}: {error}"));

        for token in emails(&text) {
            assert_eq!(
                token, PLACEHOLDER_EMAIL,
                "{file}: an email survived: {token}"
            );
        }
        for uuid in uuid_like(&text) {
            assert_eq!(uuid, ZERO_UUID, "{file}: a UUID survived: {uuid}");
        }
        for run in long_runs(&text) {
            assert!(
                run == ZERO_UUID || is_key_or_word(run),
                "{file}: a token-like value survived ({} chars)",
                run.chars().count()
            );
        }
        for prefix in ["eyJ", "Bearer ", "sk-", "ghp_", "xoxb-"] {
            assert!(
                !text.contains(prefix),
                "{file}: a credential-shaped string survived: {prefix}"
            );
        }
    }
}

// REC-04
#[test]
fn the_recorded_fixture_says_it_is_a_real_capture() {
    let meta = fs::read_to_string(support::fixture(RECORDED, "meta.toml")).expect("meta");

    assert!(meta.contains("synthetic = false"), "{meta}");
    assert!(meta.contains("recorded = true"), "{meta}");
    assert!(meta.contains("recorded_on = "), "{meta}");
    assert!(
        meta.contains("http_status = 200") && meta.contains("reset_cards_status = 200"),
        "both answers are recorded: {meta}"
    );
}

/// Substrings that look like an email address.
fn emails(text: &str) -> Vec<String> {
    let allowed =
        |character: char| character.is_ascii_alphanumeric() || "._%+-@".contains(character);
    let mut found = Vec::new();
    for (index, character) in text.char_indices() {
        if character != '@' {
            continue;
        }
        let mut start = index;
        for (offset, previous) in text[..index].char_indices().rev() {
            if !allowed(previous) {
                break;
            }
            start = offset;
        }
        let mut end = index + character.len_utf8();
        for (offset, next) in text[index + 1..].char_indices() {
            if !allowed(next) {
                break;
            }
            end = index + 1 + offset + next.len_utf8();
        }
        found.push(text[start..end].to_string());
    }
    found
}

/// Substrings shaped like a UUID.
fn uuid_like(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let hex = |byte: u8| byte.is_ascii_hexdigit();
    let mut found = Vec::new();

    for start in 0..bytes.len().saturating_sub(35) {
        let window = &bytes[start..start + 36];
        let shape = [8, 4, 4, 4, 12];
        let mut cursor = 0;
        let mut valid = true;
        for (index, length) in shape.iter().enumerate() {
            if index > 0 {
                if window[cursor] != b'-' {
                    valid = false;
                    break;
                }
                cursor += 1;
            }
            if !window[cursor..cursor + length]
                .iter()
                .all(|byte| hex(*byte))
            {
                valid = false;
                break;
            }
            cursor += length;
        }
        if valid {
            found.push(text[start..start + 36].to_string());
        }
    }
    found
}

/// Runs of token-alphabet characters long enough to hide a secret.
fn long_runs(text: &str) -> Vec<&str> {
    let alphabet =
        |character: char| character.is_ascii_alphanumeric() || character == '_' || character == '-';
    let mut runs = Vec::new();
    let mut start = None;

    for (index, character) in text.char_indices() {
        match (alphabet(character), start) {
            (true, None) => start = Some(index),
            (false, Some(from)) => {
                runs.push(&text[from..index]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        runs.push(&text[from..]);
    }
    runs.into_iter().filter(|run| run.len() >= 32).collect()
}

/// Key names and prose are lowercase words joined by underscores; secrets are not.
fn is_key_or_word(run: &str) -> bool {
    run.chars()
        .all(|character| character.is_ascii_lowercase() || character == '_')
}
