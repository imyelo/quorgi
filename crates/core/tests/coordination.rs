//! Request coordination at the core seam: lock, interval, TTL and backoff.
//!
//! Time is a [`ManualClock`] and every path lives under a temporary root, so the
//! boundaries in these tests are exact rather than approximate. The refresh itself is
//! a closure, because the coordinator's contract is "at most one refresh", not "at
//! most one HTTP request": the adapter turns one refresh into one or two requests and
//! is tested where the HTTP seam lives.
//!
//! The tests name their cases after `.scratch/quorgi-v1/test-cases.md`.

use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use tempfile::TempDir;

use quorgi_core::clock::{Clock, ManualClock, SystemClock};
use quorgi_core::coordinator::{Coordinator, Outcome, RefreshPolicy, Trigger};
use quorgi_core::domain::{
    Account, AccountId, CredentialKind, CredentialRef, Failure, Observation, ProviderId, ResetCard,
    ResetCards, Snapshot, Status, Window, WindowKind,
};
use quorgi_core::envelope;
use quorgi_core::lock::AccountLock;
use quorgi_core::state::{AccountState, StateStore};
use quorgi_core::store::SnapshotStore;

/// What the fake provider answers with.
#[derive(Debug, Clone, Copy)]
enum Response {
    Ok,
    OkWithCards,
    Failed(Status),
}

struct Harness {
    /// Kept alive for as long as the harness exists.
    _home: TempDir,
    store: SnapshotStore,
    state: StateStore,
    locks: PathBuf,
    clock: ManualClock,
    calls: Cell<usize>,
}

impl Harness {
    fn new(start: &str) -> Self {
        let home = TempDir::new().expect("temp dir");
        let state_dir = home.path().join("state");
        let store = SnapshotStore::new(home.path().join("cache/snapshots"));
        let state = StateStore::new(state_dir.join("state.json"));
        let clock = ManualClock::at(start.parse().expect("start time"));

        Self {
            locks: state_dir.join("locks"),
            store,
            state,
            clock,
            calls: Cell::new(0),
            _home: home,
        }
    }

    fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// Moves the clock to `timestamp`, which must be in the future.
    fn at(&self, timestamp: &str) {
        let target: Timestamp = timestamp.parse().expect("timestamp");
        self.clock
            .advance_secs(target.as_second() - self.now().as_second());
    }

    fn run(
        &self,
        account: &Account,
        trigger: Trigger,
        limits: RefreshPolicy,
        response: Response,
    ) -> Outcome {
        self.run_holding(account, trigger, limits, None, response)
    }

    /// A run with the precondition verdict a caller would have resolved first.
    fn run_holding(
        &self,
        account: &Account,
        trigger: Trigger,
        limits: RefreshPolicy,
        hold: Option<&str>,
        response: Response,
    ) -> Outcome {
        let coordinator = Coordinator::new(&self.store, &self.state, &self.locks, &self.clock);
        let calls = &self.calls;

        coordinator
            .run(account, trigger, limits, hold, |now| {
                calls.set(calls.get() + 1);
                match response {
                    Response::Ok => Ok(observed(now)),
                    Response::OkWithCards => {
                        let mut observation = observed(now);
                        observation.reset_cards = Some(ResetCards {
                            count: 2,
                            cards: Some(vec![ResetCard {
                                expires_at: Timestamp::from_second(now.as_second() + 86_400).ok(),
                                status: "available".to_string(),
                            }]),
                        });
                        Ok(observation)
                    }
                    Response::Failed(status) => Err(Failure {
                        status,
                        message: "provider returned HTTP 500".to_string(),
                    }),
                }
            })
            .expect("coordination")
    }

    fn calls(&self) -> usize {
        self.calls.get()
    }

    fn stored(&self, account: &Account) -> Snapshot {
        self.store.load(&account.id).expect("snapshot on disk")
    }

    fn recorded(&self, account: &Account) -> AccountState {
        self.state
            .load()
            .get(&account.id)
            .cloned()
            .unwrap_or_default()
    }

    /// The account object as the envelope would print it right now.
    fn envelope(&self, snapshot: &Snapshot, limits: RefreshPolicy) -> serde_json::Value {
        let rendered =
            envelope::render_json_at_with(std::slice::from_ref(snapshot), self.now(), |_| {
                Some(limits.ttl_secs)
            });
        serde_json::from_str(&rendered).expect("json")
    }
}

fn account() -> Account {
    Account {
        id: AccountId::new("codex-work"),
        provider: ProviderId::new("codex"),
        label: "codex-work".to_string(),
        credential: CredentialRef {
            kind: CredentialKind::None,
            name: None,
        },
        options: toml_edit::Table::new(),
        enabled: true,
    }
}

fn observed(now: Timestamp) -> Observation {
    Observation {
        plan: Some("pro".to_string()),
        windows: vec![Window {
            id: "5h".to_string(),
            name: "5h".to_string(),
            primary: true,
            kind: WindowKind::Recurring,
            duration_secs: Some(18_000),
            anchor: None,
            starts_at: None,
            resets_at: Timestamp::from_second(now.as_second() + 3_600).ok(),
            expires_at: None,
            used: None,
            limit: None,
            remaining: None,
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
        }],
        balances: Vec::new(),
        unlimited: false,
        reset_cards: None,
        source_time: None,
    }
}

fn snapshot_of(outcome: &Outcome) -> &Snapshot {
    match outcome {
        Outcome::Reused(snapshot) | Outcome::Refreshed(snapshot) => snapshot,
        Outcome::TimedOut(previous) => previous.as_ref().expect("a previous snapshot"),
        Outcome::Held { .. } => panic!("a held run writes its snapshot; read it with `stored`"),
    }
}

const T0: &str = "2026-11-13T00:00:00Z";

/// A reason shaped like the one `precondition::evaluate` produces for a mismatch.
const MISMATCH: &str = "public IP mismatch: got 198.51.100.4, want 203.0.113.7";

#[test]
fn crd_01_a_first_get_refreshes_once_and_stores_the_observation_time() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);

    let outcome = harness.run(&account, Trigger::Implicit, limits, Response::Ok);

    assert!(matches!(outcome, Outcome::Refreshed(_)));
    assert_eq!(harness.calls(), 1, "the first get is one refresh");
    assert!(
        harness.store.path(&account.id).is_file(),
        "a snapshot appears"
    );
    assert_eq!(harness.stored(&account).observed_at, Some(harness.now()));

    let wire = harness.envelope(&harness.stored(&account), limits);
    assert_eq!(wire["accounts"][0]["age_secs"], 0);
    assert_eq!(wire["accounts"][0]["stale"], false);
}

#[test]
fn crd_02_fresh_data_is_reused_without_a_request_and_keeps_its_age() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);

    let first = harness.run(&account, Trigger::Implicit, limits, Response::Ok);
    let observed_at = snapshot_of(&first).observed_at;

    harness.at("2026-11-13T00:02:00Z");
    let outcome = harness.run(&account, Trigger::Implicit, limits, Response::Ok);

    assert!(matches!(outcome, Outcome::Reused(_)), "TTL has not run out");
    assert_eq!(harness.calls(), 1, "no second refresh");
    assert_eq!(snapshot_of(&outcome).observed_at, observed_at);

    let wire = harness.envelope(snapshot_of(&outcome), limits);
    assert_eq!(wire["accounts"][0]["age_secs"], 120);
    assert_eq!(wire["accounts"][0]["stale"], false);
}

#[test]
fn crd_03_an_expired_ttl_does_not_by_itself_permit_a_request() {
    let harness = Harness::new(T0);
    let account = account();

    harness.run(
        &account,
        Trigger::Implicit,
        RefreshPolicy::new(60, 300),
        Response::Ok,
    );
    harness.at("2026-11-13T00:10:00Z");

    // The TTL has run out, but the minimum interval has not: two gates, both needed.
    let limits = RefreshPolicy::new(900, 300);
    let outcome = harness.run(&account, Trigger::Implicit, limits, Response::Ok);

    assert!(matches!(outcome, Outcome::Reused(_)));
    assert_eq!(harness.calls(), 1, "the interval is the second gate");

    let wire = harness.envelope(snapshot_of(&outcome), limits);
    assert_eq!(wire["accounts"][0]["age_secs"], 600);
    assert_eq!(wire["accounts"][0]["stale"], true);
}

#[test]
fn crd_04_an_explicit_refresh_ignores_backoff_and_a_success_cancels_it() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);

    harness.run(
        &account,
        Trigger::Implicit,
        limits,
        Response::Failed(Status::Unavailable),
    );
    harness.at("2026-11-13T00:01:00Z");
    harness.run(
        &account,
        Trigger::Implicit,
        limits,
        Response::Failed(Status::Unavailable),
    );
    // Level two waits two minutes, so this moment is still inside the backoff.
    harness.at("2026-11-13T00:02:01Z");
    assert_eq!(harness.recorded(&account).backoff_level, 2);

    let blocked = harness.run(
        &account,
        Trigger::Implicit,
        limits,
        Response::Failed(Status::Unavailable),
    );
    assert!(matches!(blocked, Outcome::Reused(_)), "backoff blocks get");
    assert_eq!(harness.calls(), 2);

    let outcome = harness.run(&account, Trigger::Explicit, limits, Response::Ok);

    assert!(
        matches!(outcome, Outcome::Refreshed(_)),
        "refresh ignores backoff"
    );
    assert_eq!(harness.calls(), 3);
    let recorded = harness.recorded(&account);
    assert_eq!(recorded.backoff_level, 0, "a success resets the level");
    assert_eq!(recorded.next_attempt_at(), None);
}

#[test]
fn crd_05_an_explicit_refresh_inside_the_interval_is_not_a_failure() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);

    harness.run(&account, Trigger::Implicit, limits, Response::Ok);
    harness.at("2026-11-13T00:00:05Z");

    let outcome = harness.run(&account, Trigger::Explicit, limits, Response::Ok);

    assert!(matches!(outcome, Outcome::Reused(_)));
    assert_eq!(
        harness.calls(),
        1,
        "after a success the interval still holds, even for an explicit refresh"
    );
    assert_eq!(snapshot_of(&outcome).status, Status::Ok);
}

#[test]
fn crd_06_a_failed_refresh_keeps_the_numbers_and_staleness_keeps_growing() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);

    harness.run(&account, Trigger::Implicit, limits, Response::Ok);
    harness.at("2026-11-13T00:10:00Z");

    let outcome = harness.run(
        &account,
        Trigger::Explicit,
        limits,
        Response::Failed(Status::Unauthenticated),
    );

    let failed = snapshot_of(&outcome);
    assert_eq!(failed.status, Status::Unauthenticated);
    assert_eq!(failed.windows.len(), 1);
    assert_eq!(
        failed.windows[0].used_percent,
        Some(42.0),
        "numbers survive"
    );
    assert_eq!(
        failed.observed_at,
        Some(T0.parse().expect("T0")),
        "a failure does not move the observation time"
    );

    let wire = harness.envelope(failed, limits);
    assert_eq!(wire["accounts"][0]["age_secs"], 600);
    assert_eq!(wire["accounts"][0]["stale"], true);
    assert_eq!(harness.stored(&account).status, Status::Unauthenticated);

    // The cached read half of the case: reading later only changes the age.
    harness.at("2026-11-13T00:15:00Z");
    let cached = harness.store.load(&account.id).expect("snapshot on disk");
    let wire = harness.envelope(&cached, limits);
    assert_eq!(wire["accounts"][0]["observed_at"], "2026-11-13T00:00:00Z");
    assert_eq!(wire["accounts"][0]["age_secs"], 900);
}

#[test]
fn crd_06b_a_failed_refresh_keeps_the_card_detail_of_the_last_success() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);

    harness.run(&account, Trigger::Implicit, limits, Response::OkWithCards);
    let observed_at = harness.now();
    harness.at("2026-11-13T00:10:00Z");

    let outcome = harness.run(
        &account,
        Trigger::Explicit,
        limits,
        Response::Failed(Status::RateLimited),
    );

    let failed = snapshot_of(&outcome);
    assert_eq!(failed.status, Status::RateLimited);
    assert_eq!(failed.observed_at, Some(observed_at));
    let cards = failed
        .reset_cards
        .as_ref()
        .expect("the last detail survives");
    assert_eq!(cards.count, 2);
    assert!(cards.cards.is_some(), "a failure does not erase the detail");
}

#[test]
fn crd_07_backoff_waits_one_minute_then_doubles() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);
    let start: Timestamp = T0.parse().expect("T0");

    // The first attempt is allowed because nothing has been tried yet.
    harness.run(
        &account,
        Trigger::Implicit,
        limits,
        Response::Failed(Status::Unavailable),
    );
    let mut last_failure = start;

    for (index, wait) in [60i64, 120, 240, 480].into_iter().enumerate() {
        let before = harness.calls();

        let early = Timestamp::from_second(last_failure.as_second() + wait - 1).expect("early");
        harness.at(&early.to_string());
        let blocked = harness.run(
            &account,
            Trigger::Implicit,
            limits,
            Response::Failed(Status::Unavailable),
        );
        assert!(
            matches!(blocked, Outcome::Reused(_)),
            "failure {} must not retry one second early",
            index + 1
        );
        assert_eq!(harness.calls(), before);

        let boundary = Timestamp::from_second(last_failure.as_second() + wait).expect("boundary");
        harness.at(&boundary.to_string());
        harness.run(
            &account,
            Trigger::Implicit,
            limits,
            Response::Failed(Status::Unavailable),
        );
        assert_eq!(
            harness.calls(),
            before + 1,
            "failure {} retries at the {wait}s boundary",
            index + 1
        );

        last_failure = boundary;
    }

    assert_eq!(harness.recorded(&account).backoff_level, 5);
}

#[test]
fn crd_08_backoff_stops_growing_at_thirty_minutes() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);
    let waits = [60i64, 120, 240, 480, 960, 1_800, 1_800];

    for wait in waits {
        harness.run(
            &account,
            Trigger::Implicit,
            limits,
            Response::Failed(Status::Unavailable),
        );
        let last_failure = harness.now();
        harness.at(&Timestamp::from_second(last_failure.as_second() + wait)
            .expect("next attempt")
            .to_string());
    }

    assert_eq!(harness.recorded(&account).backoff_level, 7);
    let last_failure = harness
        .recorded(&account)
        .last_attempt_at
        .expect("last attempt");

    harness.at(&Timestamp::from_second(last_failure.as_second() + 1_799)
        .expect("one second early")
        .to_string());
    let before = harness.calls();
    let blocked = harness.run(
        &account,
        Trigger::Implicit,
        limits,
        Response::Failed(Status::Unavailable),
    );
    assert!(matches!(blocked, Outcome::Reused(_)));
    assert_eq!(harness.calls(), before);

    harness.at(&Timestamp::from_second(last_failure.as_second() + 1_800)
        .expect("cap boundary")
        .to_string());
    let before = harness.calls();
    harness.run(
        &account,
        Trigger::Implicit,
        limits,
        Response::Failed(Status::Unavailable),
    );
    assert_eq!(harness.calls(), before + 1, "half an hour is the cap");

    let recorded = harness.recorded(&account);
    assert_eq!(recorded.backoff_level, 8);
    let next = recorded.next_attempt_at().expect("scheduled retry");
    assert_eq!(
        next.as_second() - recorded.last_attempt_at.unwrap().as_second(),
        1_800
    );
}

// C33: after a failure, a person asking again should not wait out the interval.
#[test]
fn crd_05b_an_explicit_refresh_after_a_failure_ignores_the_interval() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(600, 1800);

    harness.run(
        &account,
        Trigger::Implicit,
        limits,
        Response::Failed(Status::Unauthenticated),
    );
    harness.at("2026-11-13T00:00:05Z");

    let outcome = harness.run(&account, Trigger::Explicit, limits, Response::Ok);

    assert!(matches!(outcome, Outcome::Refreshed(_)));
    assert_eq!(harness.calls(), 2, "a failed last attempt lets it through");
    assert_eq!(snapshot_of(&outcome).status, Status::Ok);
}

#[test]
fn crd_09_a_hold_never_replaces_fresh_data() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);

    harness.run(&account, Trigger::Implicit, limits, Response::Ok);
    harness.at("2026-11-13T00:01:00Z");

    let outcome = harness.run_holding(
        &account,
        Trigger::Implicit,
        limits,
        Some(MISMATCH),
        Response::Ok,
    );

    assert!(
        matches!(outcome, Outcome::Reused(_)),
        "the TTL is the first rule, so a hold is not even reached"
    );
    assert_eq!(harness.calls(), 1, "a hold asks no provider");

    let stored = harness.stored(&account);
    assert_eq!(stored.status, Status::Ok, "fresh data keeps its own status");
    assert_eq!(stored.error, None, "and its lack of an error");
}

#[test]
fn crd_10_a_held_refresh_keeps_the_numbers_and_records_no_attempt() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(60, 300);

    harness.run(&account, Trigger::Implicit, limits, Response::Ok);
    let observed_at = harness.now();
    harness.at("2026-11-13T00:10:00Z");

    let outcome = harness.run_holding(
        &account,
        Trigger::Implicit,
        limits,
        Some(MISMATCH),
        Response::Ok,
    );

    assert!(
        matches!(&outcome, Outcome::Held { reason } if reason == MISMATCH),
        "the reason travels out with the outcome"
    );
    assert_eq!(harness.calls(), 1, "a held refresh issues no request");

    let held = harness.stored(&account);
    assert_eq!(held.status, Status::Held);
    assert_eq!(
        held.observed_at,
        Some(observed_at),
        "a hold does not move the observation time"
    );
    assert_eq!(held.windows.len(), 1, "the numbers are kept");
    assert_eq!(held.windows[0].used_percent, Some(42.0));
    assert_eq!(
        held.error.as_ref().expect("the reason").message,
        MISMATCH,
        "the account says why it was held"
    );

    let wire = harness.envelope(&held, limits);
    assert_eq!(wire["accounts"][0]["status"], "held");
    assert_eq!(wire["accounts"][0]["error"]["message"], MISMATCH);
    assert_eq!(wire["accounts"][0]["observed_at"], "2026-11-13T00:00:00Z");
    assert_eq!(wire["accounts"][0]["stale"], true);

    let recorded = harness.recorded(&account);
    assert_eq!(
        recorded.last_attempt_at,
        Some(observed_at),
        "no attempt was recorded"
    );
    assert_eq!(recorded.backoff_level, 0, "a hold applies no backoff");
    assert_eq!(recorded.next_attempt_at(), None);

    // The next due refresh is not held back by anything the hold left behind: same
    // clock, no verdict, one request.
    let outcome = harness.run(&account, Trigger::Implicit, limits, Response::Ok);

    assert!(
        matches!(outcome, Outcome::Refreshed(_)),
        "a hold must not suppress the next implicit refresh"
    );
    assert_eq!(harness.calls(), 2);
    assert_eq!(harness.stored(&account).status, Status::Ok);
}

#[test]
fn crd_11_an_explicit_trigger_is_held_too() {
    let harness = Harness::new(T0);
    let account = account();
    let limits = RefreshPolicy::new(600, 300);

    harness.run(
        &account,
        Trigger::Implicit,
        limits,
        Response::Failed(Status::Unavailable),
    );
    harness.at("2026-11-13T00:00:05Z");

    let outcome = harness.run_holding(
        &account,
        Trigger::Explicit,
        limits,
        Some(MISMATCH),
        Response::Ok,
    );

    assert!(
        matches!(outcome, Outcome::Held { .. }),
        "an explicit trigger bypasses backoff, not the precondition"
    );
    assert_eq!(harness.calls(), 1, "the person asking now gets no request");

    let held = harness.stored(&account);
    assert_eq!(held.status, Status::Held);
    assert_eq!(
        held.observed_at, None,
        "a hold never invents an observation time"
    );

    let recorded = harness.recorded(&account);
    assert_eq!(
        recorded.last_attempt_at,
        Some(T0.parse().expect("T0")),
        "the failed attempt is still the last one"
    );
    assert_eq!(recorded.backoff_level, 1, "the hold recorded nothing");
}

#[test]
fn crd_12_a_held_refresh_returns_before_the_account_lock() {
    let harness = Harness::new(T0);
    let account = account();

    // Somebody else is already refreshing this account. A refresh of our own would wait
    // for them and time out after REFRESH_TIMEOUT; a hold must not wait at all.
    let other = AccountLock::acquire(&harness.locks, &account.id, Duration::ZERO, &SystemClock)
        .expect("acquire")
        .expect("the lock is free before this test holds it");

    let started = Instant::now();
    let outcome = harness.run_holding(
        &account,
        Trigger::Implicit,
        RefreshPolicy::new(60, 300),
        Some(MISMATCH),
        Response::Ok,
    );
    let waited = started.elapsed();

    assert!(
        matches!(outcome, Outcome::Held { .. }),
        "a hold that waited for the lock would have come back as TimedOut"
    );
    assert_eq!(harness.calls(), 0, "no refresh ran");
    assert!(
        waited < Duration::from_secs(2),
        "a held account never contends the lock; waited {waited:?}"
    );
    assert_eq!(harness.stored(&account).status, Status::Held);

    drop(other);
}
