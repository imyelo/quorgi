//! Snapshot storage: one JSON file per account, written atomically.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use jiff::Timestamp;
use quorgi_core::domain::{
    Account, AccountId, Balance, CredentialKind, CredentialRef, ProviderId, ResetCard, ResetCards,
    Snapshot, Status, Unit, Window, WindowKind,
};
use quorgi_core::store::SnapshotStore;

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

fn snapshot(account: &Account, plan: &str, observed_epoch: i64) -> Snapshot {
    Snapshot {
        account: account.id.clone(),
        provider: account.provider.clone(),
        status: Status::Ok,
        plan: Some(plan.to_string()),
        windows: vec![Window {
            id: "5h".to_string(),
            name: "5h".to_string(),
            primary: true,
            kind: WindowKind::Recurring,
            duration_secs: Some(18_000),
            anchor: None,
            starts_at: None,
            resets_at: Some(Timestamp::from_second(observed_epoch + 3_600).expect("reset")),
            expires_at: None,
            used: None,
            limit: None,
            remaining: None,
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
        }],
        balances: vec![Balance {
            value: 12.5,
            unit: Unit::Credits,
        }],
        reset_cards: Some(ResetCards {
            count: 1,
            cards: Some(vec![ResetCard {
                expires_at: None,
                status: "available".to_string(),
            }]),
        }),
        observed_at: Timestamp::from_second(observed_epoch).ok(),
        source_time: None,
        error: None,
    }
}

fn ten_oclock() -> i64 {
    1_794_528_000
}

#[test]
fn a_saved_snapshot_round_trips() {
    let home = tempfile::TempDir::new().expect("temp dir");
    let store = SnapshotStore::new(home.path().join("snapshots"));
    let account = account();
    let original = snapshot(&account, "pro", ten_oclock());

    store.save(&original).expect("save");
    let loaded = store.load(&account.id).expect("snapshot on disk");

    assert_eq!(
        serde_json::to_value(&loaded).expect("loaded json"),
        serde_json::to_value(&original).expect("original json")
    );
}

#[test]
fn a_missing_snapshot_is_absent() {
    let home = tempfile::TempDir::new().expect("temp dir");
    let store = SnapshotStore::new(home.path().join("snapshots"));

    assert!(store.load(&AccountId::new("codex-work")).is_none());
}

#[test]
fn a_corrupt_snapshot_is_absent_not_fatal() {
    let home = tempfile::TempDir::new().expect("temp dir");
    let store = SnapshotStore::new(home.path().join("snapshots"));
    let account = account();
    fs::create_dir_all(store.dir()).expect("snapshots dir");
    fs::write(store.path(&account.id), "{ this is not a snapshot").expect("write corrupt file");

    assert!(store.load(&account.id).is_none());
}

#[test]
fn a_snapshot_for_another_account_is_not_mistaken_for_this_one() {
    let home = tempfile::TempDir::new().expect("temp dir");
    let store = SnapshotStore::new(home.path().join("snapshots"));
    let account = account();
    let mut other = snapshot(&account, "pro", ten_oclock());
    other.account = AccountId::new("someone-else");

    store.save(&other).expect("save");
    fs::copy(store.path(&other.account), store.path(&account.id))
        .expect("copy snapshot under the wrong name");

    assert!(store.load(&account.id).is_none());
}

#[test]
fn a_save_leaves_one_complete_file_and_no_temporary() {
    let home = tempfile::TempDir::new().expect("temp dir");
    let store = SnapshotStore::new(home.path().join("snapshots"));
    let account = account();

    store
        .save(&snapshot(&account, "pro", ten_oclock()))
        .expect("save");

    let names: Vec<String> = fs::read_dir(store.dir())
        .expect("snapshots dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();

    assert_eq!(names, ["codex-work.json"]);
    assert!(store.load(&account.id).is_some());
}

#[test]
fn a_reader_never_sees_a_partial_snapshot() {
    let home = tempfile::TempDir::new().expect("temp dir");
    let store = Arc::new(SnapshotStore::new(home.path().join("snapshots")));
    let account = account();
    store
        .save(&snapshot(&account, "a", ten_oclock()))
        .expect("seed");

    let done = Arc::new(AtomicBool::new(false));
    let writer = {
        let store = Arc::clone(&store);
        let account = account.clone();
        let done = Arc::clone(&done);
        thread::spawn(move || {
            for index in 0..200 {
                let plan = if index % 2 == 0 { "a" } else { "b" };
                store
                    .save(&snapshot(&account, plan, ten_oclock()))
                    .expect("save");
            }
            done.store(true, Ordering::SeqCst);
        })
    };

    let mut reads = 0;
    while !done.load(Ordering::SeqCst) {
        if let Ok(bytes) = fs::read(store.path(&account.id)) {
            let parsed: Snapshot = serde_json::from_slice(&bytes).expect("complete snapshot");
            assert!(matches!(parsed.plan.as_deref(), Some("a") | Some("b")));
            reads += 1;
        }
    }
    writer.join().expect("writer");
    assert!(reads > 0, "the reader observed at least one snapshot");
}
