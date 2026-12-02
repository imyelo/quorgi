mod support;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use quorgi_core::config::ConfigLock;
use serde_json::{Value, json};
use support::{capture, envelope, run, temp_home};

fn command(home: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quorgi"));
    command
        .args(arguments)
        .env("QUORGI_HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn spawn_apply(home: &Path, request: &Value) -> Child {
    let mut child = command(home, &["settings", "apply"])
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(&serde_json::to_vec(request).expect("request JSON"))
        .expect("write request");
    child
}

fn apply(home: &Path, request: Value) -> support::Output {
    capture(
        spawn_apply(home, &request)
            .wait_with_output()
            .expect("apply"),
    )
}

fn read(home: &Path) -> Value {
    let output = run(home, &["settings", "read"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    envelope(&output)
}

fn account(id: &str) -> Value {
    json!({"id":id,"provider":"codex","label":id,"enabled":true,"credential":{"kind":"none"},"options":{}})
}

#[test]
fn an_empty_first_read_is_complete_and_creates_no_files() {
    let home = temp_home();
    let value = read(home.path());
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["accounts"], json!([]));
    assert_eq!(value["display"]["rate"], json!({}));
    assert_eq!(value["protection"], json!({"enabled":false,"expect":[]}));
    assert_eq!(value["refresh"].as_object().expect("refresh").len(), 10);
    assert_eq!(value["refresh"]["newapi"]["default_min_interval_secs"], 600);
    assert!(
        value["revision"]
            .as_str()
            .expect("revision")
            .starts_with("sha256:")
    );
    assert_eq!(fs::read_dir(home.path()).expect("directory").count(), 0);
}

#[test]
fn read_only_reports_whitelisted_configuration_and_never_resolves_credentials() {
    let home = temp_home();
    let external = home.path().join("external.json");
    fs::write(&external, "{\"token\":\"external-secret-sentinel\"}").expect("credential fixture");
    fs::write(
        home.path().join("secrets.toml"),
        "other = 'secret-store-sentinel'",
    )
    .expect("secret fixture");
    fs::write(home.path().join("config.toml"), format!("[[accounts]]\nid='work'\nprovider='codex'\ncredential={{kind='file',name={:?}}}\noptions={{base_url='https://relay.example',future_token='unknown-secret-sentinel'}}\n", external.to_str().expect("path"))).expect("config");
    let output = run(home.path(), &["settings", "read"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    for secret in [
        "external-secret-sentinel",
        "secret-store-sentinel",
        "unknown-secret-sentinel",
    ] {
        assert!(!output.stdout.contains(secret));
        assert!(!output.stderr.contains(secret));
    }
    let value = envelope(&output);
    assert_eq!(
        value["accounts"][0]["options"],
        json!({"base_url":"https://relay.example"})
    );
    assert_eq!(
        value["accounts"][0]["credential"]["name"],
        external.to_str().expect("path")
    );
    assert!(!home.path().join("config.lock").exists());
}

#[test]
fn writes_round_trip_add_monitor_remove_and_misc_without_touching_credentials() {
    let home = temp_home();
    let initial = read(home.path());
    let added = apply(
        home.path(),
        json!({"revision":initial["revision"],"op":"add_account","account":account("work")}),
    );
    assert_eq!(added.code, 0, "{}", added.stderr);
    let added = envelope(&added);
    assert_eq!(added["accounts"][0]["id"], "work");
    assert_ne!(initial["revision"], added["revision"]);
    let paused = apply(
        home.path(),
        json!({"revision":added["revision"],"op":"set_monitoring","id":"work","enabled":false}),
    );
    assert_eq!(paused.code, 0, "{}", paused.stderr);
    let paused = envelope(&paused);
    assert_eq!(paused["accounts"][0]["enabled"], false);
    let display = apply(
        home.path(),
        json!({"revision":paused["revision"],"op":"set_display","display":{"currency":"CNY","rate":{"USD":7.1}}}),
    );
    assert_eq!(display.code, 0, "{}", display.stderr);
    let display = envelope(&display);
    assert_eq!(display["display"]["rate"]["USD"], 7.1);
    let refresh = apply(
        home.path(),
        json!({"revision":display["revision"],"op":"set_refresh","provider":"codex","min_interval_secs":0,"ttl_secs":300}),
    );
    assert_eq!(refresh.code, 0, "{}", refresh.stderr);
    let refresh = envelope(&refresh);
    assert_eq!(refresh["refresh"]["codex"]["min_interval_secs"], 0);
    let protection = apply(
        home.path(),
        json!({"revision":refresh["revision"],"op":"set_protection","protection":{"enabled":true,"expect":["203.0.113.7"],"endpoint":"https://ip.example/ip"}}),
    );
    assert_eq!(protection.code, 0, "{}", protection.stderr);
    let protection = envelope(&protection);
    assert_eq!(protection["protection"]["enabled"], true);
    let removed = apply(
        home.path(),
        json!({"revision":protection["revision"],"op":"remove_account","id":"work"}),
    );
    assert_eq!(removed.code, 0, "{}", removed.stderr);
    assert_eq!(envelope(&removed)["accounts"], json!([]));
    assert!(!home.path().join("secrets.toml").exists());
    assert!(!home.path().join("credentials").exists());
    assert!(!home.path().join("cache").exists());
    assert!(!home.path().join("state").exists());
}

#[test]
fn external_edits_and_missing_to_empty_changes_conflict_without_a_write() {
    let home = temp_home();
    let initial = read(home.path());
    fs::write(home.path().join("config.toml"), "").expect("external editor created a file");
    let output = apply(
        home.path(),
        json!({"revision":initial["revision"],"op":"add_account","account":account("work")}),
    );
    assert_eq!(output.code, 3);
    assert!(output.stdout.is_empty());
    assert_eq!(
        fs::read_to_string(home.path().join("config.toml")).expect("config"),
        ""
    );
    let current = read(home.path());
    fs::write(home.path().join("config.toml"), "# external comment\n").expect("external edit");
    let output = apply(
        home.path(),
        json!({"revision":current["revision"],"op":"set_display","display":{"currency":"USD","rate":{}}}),
    );
    assert_eq!(output.code, 3);
    assert_eq!(
        fs::read_to_string(home.path().join("config.toml")).expect("config"),
        "# external comment\n"
    );
    let current = read(home.path());
    fs::write(home.path().join("config.toml"), "[invalid").expect("external invalid edit");
    let output = apply(
        home.path(),
        json!({"revision":current["revision"],"op":"add_account","account":account("work")}),
    );
    assert_eq!(output.code, 3);
    assert_eq!(
        fs::read_to_string(home.path().join("config.toml")).expect("config"),
        "[invalid"
    );
}

#[test]
fn reordered_accounts_keep_their_nested_options_on_a_fresh_process_read() {
    let home = temp_home();
    fs::write(
        home.path().join("config.toml"),
        concat!(
            "[[accounts]]\nid='first'\nprovider='codex'\n",
            "[accounts.options]\nbase_url='https://first.example'\nfuture='first-private-value'\n",
            "[display]\ncurrency='CNY'\n",
            "[[accounts]]\nid='paused'\nprovider='codex'\nenabled=false\n",
            "[accounts.options]\nbase_url='https://paused.example'\n",
            "[accounts.credential]\nkind='env'\nname='PAUSED_TOKEN'\n",
            "[[accounts]]\nid='third'\nprovider='codex'\n",
            "[accounts.options]\nbase_url='https://third.example'\n",
        ),
    )
    .expect("config");
    let initial = read(home.path());
    let output = apply(
        home.path(),
        json!({"revision":initial["revision"],"op":"reorder_accounts","ids":["third","paused","first"]}),
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let fresh = read(home.path());
    assert_eq!(fresh["accounts"][0]["id"], "third");
    assert_eq!(
        fresh["accounts"][0]["options"]["base_url"],
        "https://third.example"
    );
    assert_eq!(fresh["accounts"][1]["id"], "paused");
    assert_eq!(fresh["accounts"][1]["enabled"], false);
    assert_eq!(fresh["accounts"][1]["credential"]["name"], "PAUSED_TOKEN");
    assert_eq!(fresh["accounts"][2]["id"], "first");
    assert_eq!(
        fresh["accounts"][2]["options"]["base_url"],
        "https://first.example"
    );
    assert_eq!(fresh["display"]["currency"], "CNY");
    assert!(
        fs::read_to_string(home.path().join("config.toml"))
            .expect("config")
            .contains("future='first-private-value'")
    );
}

#[test]
fn invalid_input_does_not_modify_config_and_old_mode_inference_remains_editable() {
    let home = temp_home();
    let original = "# preserve\n[[accounts]]\nid='legacy'\nprovider='newapi'\ncredential={kind='file',name='relative-token.json'}\n[accounts.options]\nbase_url='https://relay.example'\nuser_id=42 # numeric remains\nunknown='private-option'\n";
    fs::write(home.path().join("config.toml"), original).expect("config");
    let initial = read(home.path());
    let mut legacy = initial["accounts"][0].clone();
    legacy["label"] = json!("Renamed legacy");
    let edited = apply(
        home.path(),
        json!({"revision":initial["revision"],"op":"edit_account","account":legacy}),
    );
    assert_eq!(edited.code, 0, "{}", edited.stderr);
    let written = fs::read_to_string(home.path().join("config.toml")).expect("config");
    assert!(written.contains("user_id=42 # numeric remains"));
    assert!(written.contains("unknown='private-option'"));
    assert!(!written.contains("mode="));
    let current = envelope(&edited);
    let invalid = apply(
        home.path(),
        json!({"revision":current["revision"],"op":"add_account","account":{"id":"new","provider":"newapi","label":"New","enabled":true,"credential":{"kind":"env","name":"KEY"},"options":{"base_url":"https://relay.example"}}}),
    );
    assert_eq!(invalid.code, 2);
    assert_eq!(
        fs::read_to_string(home.path().join("config.toml")).expect("config"),
        written
    );
    let invalid = apply(
        home.path(),
        json!({"revision":current["revision"],"op":"set_protection","protection":{"enabled":true,"expect":["invalid"],"endpoint":"https://ip.example"}}),
    );
    assert_eq!(invalid.code, 2);
    assert_eq!(
        fs::read_to_string(home.path().join("config.toml")).expect("config"),
        written
    );
}

#[test]
fn an_antigravity_mode_is_checked_by_name_and_kept_as_written() {
    let home = temp_home();
    let original = "[[accounts]]\nid='agy'\nprovider='antigravity'\ncredential={kind='none'}\n[accounts.options]\nmode=' HTTP '\n";
    fs::write(home.path().join("config.toml"), original).expect("config");
    let current = read(home.path());
    let mut account = current["accounts"][0].clone();
    account["label"] = json!("Renamed agy");
    let edited = apply(
        home.path(),
        json!({"revision":current["revision"],"op":"edit_account","account":account}),
    );
    assert_eq!(edited.code, 0, "{}", edited.stderr);
    assert_eq!(
        envelope(&edited)["accounts"][0]["options"]["mode"],
        " HTTP "
    );

    let current = read(home.path());
    let before = fs::read_to_string(home.path().join("config.toml")).expect("config");
    let typo = apply(
        home.path(),
        json!({"revision":current["revision"],"op":"add_account","account":{"id":"agy-typo","provider":"antigravity","label":"Typo","enabled":true,"credential":{"kind":"none"},"options":{"mode":"curl"}}}),
    );
    assert_eq!(typo.code, 2);
    assert!(typo.stderr.contains("command or http"), "{}", typo.stderr);
    assert_eq!(
        fs::read_to_string(home.path().join("config.toml")).expect("config"),
        before
    );
}

#[test]
fn editing_a_newapi_account_preserves_a_valid_handwritten_mode() {
    let home = temp_home();
    let original = "[[accounts]]\nid='relay'\nprovider='newapi'\ncredential={kind='env',name='RELAY_KEY'}\n[accounts.options]\nbase_url='https://relay.example'\nmode=' Token '\n";
    fs::write(home.path().join("config.toml"), original).expect("config");
    let current = read(home.path());
    let mut account = current["accounts"][0].clone();
    account["label"] = json!("Renamed relay");
    let edited = apply(
        home.path(),
        json!({"revision":current["revision"],"op":"edit_account","account":account}),
    );
    assert_eq!(edited.code, 0, "{}", edited.stderr);
    assert_eq!(
        envelope(&edited)["accounts"][0]["options"]["mode"],
        " Token "
    );
}

#[test]
fn two_settings_writers_with_one_revision_cannot_overwrite_each_other() {
    let home = temp_home();
    let revision = read(home.path())["revision"].clone();
    let lock = ConfigLock::acquire(&home.path().join("config.toml"), Duration::ZERO)
        .expect("lock")
        .expect("held");
    let mut one = spawn_apply(
        home.path(),
        &json!({"revision":revision,"op":"add_account","account":account("one")}),
    );
    let mut two = spawn_apply(
        home.path(),
        &json!({"revision":revision,"op":"add_account","account":account("two")}),
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(one.try_wait().expect("status").is_none());
    assert!(two.try_wait().expect("status").is_none());
    assert!(!home.path().join("config.toml").exists());
    drop(lock);
    let one = capture(one.wait_with_output().expect("writer one"));
    let two = capture(two.wait_with_output().expect("writer two"));
    let mut codes = [one.code, two.code];
    codes.sort_unstable();
    assert_eq!(codes, [0, 3], "one: {} two: {}", one.stderr, two.stderr);
    assert_eq!(
        read(home.path())["accounts"]
            .as_array()
            .expect("accounts")
            .len(),
        1
    );
}

#[test]
fn the_original_add_command_uses_the_same_config_lock() {
    let home = temp_home();
    let lock = ConfigLock::acquire(&home.path().join("config.toml"), Duration::ZERO)
        .expect("lock")
        .expect("held");
    let mut add = command(
        home.path(),
        &["accounts", "add", "--id", "work", "--provider", "codex"],
    )
    .spawn()
    .expect("CLI add");
    std::thread::sleep(Duration::from_millis(100));
    assert!(add.try_wait().expect("status").is_none());
    assert!(!home.path().join("config.toml").exists());
    drop(lock);
    let output = capture(add.wait_with_output().expect("add"));
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(read(home.path())["accounts"][0]["id"], "work");
}

#[cfg(target_os = "macos")]
#[test]
fn keychain_checks_resolve_the_known_entry_without_outputting_its_value() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home();
    let bin = home.path().join("bin");
    fs::create_dir(&bin).expect("bin");
    let security = bin.join("security");
    fs::write(&security, "#!/bin/sh\nprintf '%s' '{\"access_token\":\"keychain-secret-sentinel\",\"expires_at\":\"2099-01-01T00:00:00Z\"}'\n").expect("stub");
    fs::set_permissions(&security, fs::Permissions::from_mode(0o755)).expect("executable");
    let output = capture(
        command(home.path(), &["settings", "check-keychain", "qianwen"])
            .env("PATH", &bin)
            .output()
            .expect("check"),
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.contains("keychain-secret-sentinel"));
    fs::write(
        &security,
        "#!/bin/sh\nprintf '%s' 'keychain-secret-sentinel'\nexit 1\n",
    )
    .expect("denied stub");
    let output = capture(
        command(home.path(), &["settings", "check-keychain", "antigravity"])
            .env("PATH", &bin)
            .output()
            .expect("check"),
    );
    assert_eq!(output.code, 2);
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.contains("keychain-secret-sentinel"));
    let output = run(home.path(), &["settings", "check-keychain", "codex"]);
    assert_eq!(output.code, 2);
    assert!(output.stdout.is_empty());
}

#[test]
fn optional_display_names_preserve_raw_intent_and_use_the_core_id_fallback() {
    let home = temp_home();
    let mut draft = account("work");
    draft["label"] = json!("");
    let initial = read(home.path());
    let added = apply(
        home.path(),
        json!({"revision":initial["revision"],"op":"add_account","account":draft}),
    );
    assert_eq!(added.code, 0, "{}", added.stderr);
    let current = read(home.path());
    assert_eq!(current["accounts"][0]["label"], "");
    let path = home.path().join("config.toml");
    let text = fs::read_to_string(&path).expect("config");
    assert!(!text.contains("label"));
    let parsed =
        quorgi_core::config::parse(&text, &path, quorgi_providers::PROVIDER_IDS).expect("parse");
    assert_eq!(parsed.accounts[0].label, "work");

    // An intentionally entered name equal to the ID remains a real name.
    draft["label"] = json!("work");
    let renamed = apply(
        home.path(),
        json!({"revision":current["revision"],"op":"edit_account","account":draft}),
    );
    assert_eq!(renamed.code, 0, "{}", renamed.stderr);
    assert_eq!(read(home.path())["accounts"][0]["label"], "work");
    assert!(fs::read_to_string(&path).expect("config").contains("label"));

    // Legacy explicitly empty names stay editable, and saving clears the key.
    let text = fs::read_to_string(&path)
        .expect("config")
        .replace("label = \"work\"", "label = \"\"");
    fs::write(&path, text).expect("legacy config");
    let legacy = read(home.path());
    assert_eq!(legacy["accounts"][0]["label"], "");
    draft["label"] = json!("");
    let saved = apply(
        home.path(),
        json!({"revision":legacy["revision"],"op":"edit_account","account":draft}),
    );
    assert_eq!(saved.code, 0, "{}", saved.stderr);
    assert_eq!(read(home.path())["accounts"][0]["label"], "");
    assert!(!fs::read_to_string(&path).expect("config").contains("label"));
}
