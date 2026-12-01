use std::path::Path;

use quorgi_core::config;
use quorgi_core::settings::{self, Operation, Request};

const PROVIDERS: &[&str] = &["codex", "newapi", "magpie"];

fn options(provider: &str) -> &'static [&'static str] {
    match provider {
        "newapi" => &["base_url", "mode", "user_id"],
        "magpie" => &["base_url", "upstream"],
        _ => &["base_url"],
    }
}

fn change(text: &str, operation: serde_json::Value) -> String {
    let request: Request = serde_json::from_value(operation).expect("request");
    settings::update(
        text,
        Path::new("config.toml"),
        &request.operation,
        PROVIDERS,
        options,
    )
    .expect("valid update")
}

const DOCUMENT: &str = r#"# Keep this root comment.
future_root = 'leave me alone'

[[accounts]] # Work subscription
id = 'work'
provider = 'codex'
label = 'Studio' # Keep this label comment.
credential = { kind = 'file', name = '/tmp/auth.json', future = 'credential-metadata' }
options = { base_url = 'https://relay.example', private_extension = 'hidden-value' }
future_account = { keep = true }

[display]
currency = 'USD' # Keep this currency comment.
rate = { EUR = 1.1 }

[[accounts]] # Paused subscription
id = 'personal'
provider = 'codex'
enabled = false
[accounts.options]
base_url = 'https://personal.example' # This belongs to personal.
unknown_option = 'second-private-value'
[accounts.credential]
kind = 'env'
name = 'PERSONAL_TOKEN'

[[accounts]]
id = 'relay'
provider = 'newapi'
credential = { kind = 'none' }
[accounts.options]
base_url = 'https://newapi.example'
mode = 'account'
user_id = 42 # Keep this integer spelling.

[tabbar]
accounts = ['work', 'personal', 'relay']
budget_cells = 37 # Herdr setting remains.
[tabbar.formats]
work = '{short} {balance}'
relay = '{balance}'

[pane]
key = 'prefix+z'

[extensions.custom]
untouched = 'yes'
"#;

#[test]
fn monitoring_changes_only_its_field_and_keeps_unknown_values() {
    let updated = change(
        DOCUMENT,
        serde_json::json!({"revision":"unused","op":"set_monitoring","id":"personal","enabled":true}),
    );
    assert_eq!(
        updated,
        DOCUMENT.replace("enabled = false", "enabled = true")
    );
    assert!(updated.contains("private_extension = 'hidden-value'"));
}

#[test]
fn account_edit_keeps_unknown_fields_comments_and_unchanged_literal_forms() {
    let updated = change(
        DOCUMENT,
        serde_json::json!({"revision":"unused","op":"edit_account","account":{
            "id":"work","provider":"codex","label":"Work renamed","enabled":true,
            "credential":{"kind":"file","name":"/tmp/auth.json"},"options":{"base_url":"https://relay.example"}
        }}),
    );
    assert!(
        updated.contains("label = \"Work renamed\" # Keep this label comment."),
        "{updated}"
    );
    assert!(updated.contains(
        "credential = { kind = 'file', name = '/tmp/auth.json', future = 'credential-metadata' }"
    ));
    assert!(updated.contains("private_extension = 'hidden-value'"));
    assert!(updated.contains("future_account = { keep = true }"));
    assert!(updated.contains("[extensions.custom]\nuntouched = 'yes'"));
    let reparsed = config::parse(&updated, Path::new("config.toml"), PROVIDERS).expect("parse");
    assert_eq!(reparsed.accounts[0].label, "Work renamed");
}

#[test]
fn reorder_changes_the_serialized_order_and_keeps_nested_tables_with_their_account() {
    let updated = change(
        DOCUMENT,
        serde_json::json!({"revision":"unused","op":"reorder_accounts","ids":["relay","personal","work"]}),
    );
    let parsed = config::parse(&updated, Path::new("config.toml"), PROVIDERS)
        .expect("parse serialized TOML");
    assert_eq!(
        parsed
            .accounts
            .iter()
            .map(|account| account.id.as_str())
            .collect::<Vec<_>>(),
        ["relay", "personal", "work"]
    );
    assert_eq!(
        parsed.accounts[0].option_text("user_id").as_deref(),
        Some("42")
    );
    assert_eq!(
        parsed.accounts[1].option_text("base_url").as_deref(),
        Some("https://personal.example")
    );
    assert!(!parsed.accounts[1].enabled);
    assert_eq!(
        parsed.accounts[1].credential.name.as_deref(),
        Some("PERSONAL_TOKEN")
    );
    assert_eq!(
        parsed.accounts[2].credential.name.as_deref(),
        Some("/tmp/auth.json")
    );
    assert!(updated.contains("# This belongs to personal."));
    assert!(updated.contains("# Keep this integer spelling."));
    assert!(updated.contains("[extensions.custom]\nuntouched = 'yes'"));
    let again = change(
        &updated,
        serde_json::json!({"revision":"unused","op":"set_monitoring","id":"work","enabled":false}),
    );
    let parsed_again =
        config::parse(&again, Path::new("config.toml"), PROVIDERS).expect("second read");
    assert_eq!(parsed_again.accounts[0].id.as_str(), "relay");
    assert!(!parsed_again.accounts[2].enabled);
}

#[test]
fn editing_a_numeric_option_keeps_its_existing_integer_form() {
    let updated = change(
        DOCUMENT,
        serde_json::json!({"revision":"unused","op":"edit_account","account":{
            "id":"relay","provider":"newapi","label":"Relay","enabled":true,
            "credential":{"kind":"none"},"options":{"base_url":"https://newapi.example","mode":"account","user_id":"42"}
        }}),
    );
    assert!(updated.contains("user_id = 42 # Keep this integer spelling."));
    let updated = change(
        &updated,
        serde_json::json!({"revision":"unused","op":"edit_account","account":{
            "id":"relay","provider":"newapi","label":"Relay","enabled":true,
            "credential":{"kind":"none"},"options":{"base_url":"https://newapi.example","mode":"account","user_id":"43"}
        }}),
    );
    let parsed = config::parse(&updated, Path::new("config.toml"), PROVIDERS).expect("parse");
    assert_eq!(
        parsed.accounts[2].option_text("user_id").as_deref(),
        Some("43")
    );
}

#[test]
fn removing_an_account_cleans_only_its_dependent_tabbar_references() {
    let updated = change(
        DOCUMENT,
        serde_json::json!({"revision":"unused","op":"remove_account","id":"work"}),
    );
    let parsed =
        config::parse(&updated, Path::new("config.toml"), PROVIDERS).expect("valid references");
    assert_eq!(parsed.accounts.len(), 2);
    assert_eq!(
        parsed.tabbar.accounts,
        Some(vec!["personal".to_string(), "relay".to_string()])
    );
    assert!(!parsed.tabbar.formats.contains_key("work"));
    assert!(parsed.tabbar.formats.contains_key("relay"));
    assert!(updated.contains("budget_cells = 37 # Herdr setting remains."));
    assert!(updated.contains("key = 'prefix+z'"));
}

#[test]
fn display_refresh_and_protection_are_independent_updates() {
    let display = change(
        DOCUMENT,
        serde_json::json!({"revision":"unused","op":"set_display","display":{"currency":"CNY","rate":{"USD":7.1}}}),
    );
    assert!(display.contains("# Keep this currency comment."));
    assert!(display.contains("unknown_option = 'second-private-value'"));
    let refresh = change(
        &display,
        serde_json::json!({"revision":"unused","op":"set_refresh","provider":"codex","min_interval_secs":120,"ttl_secs":600}),
    );
    let protection = change(
        &refresh,
        serde_json::json!({"revision":"unused","op":"set_protection","protection":{"enabled":true,"expect":["203.0.113.7","2001:db8::1"],"endpoint":"https://ip.example/ip"}}),
    );
    let parsed = config::parse(&protection, Path::new("config.toml"), PROVIDERS).expect("parse");
    assert_eq!(parsed.display.currency.as_deref(), Some("CNY"));
    assert_eq!(parsed.providers["codex"].min_interval_secs, Some(120));
    assert_eq!(
        parsed
            .precondition
            .as_ref()
            .expect("guard")
            .public_ip
            .as_ref()
            .expect("IP")
            .expect
            .len(),
        2
    );
    let reset = change(
        &protection,
        serde_json::json!({"revision":"unused","op":"set_refresh","provider":"codex","min_interval_secs":null,"ttl_secs":null}),
    );
    let reset = change(
        &reset,
        serde_json::json!({"revision":"unused","op":"set_protection","protection":{"enabled":false,"expect":[]}}),
    );
    let parsed = config::parse(&reset, Path::new("config.toml"), PROVIDERS).expect("parse reset");
    assert!(!parsed.providers.contains_key("codex"));
    assert!(parsed.precondition.is_none());
    assert_eq!(parsed.display.rate["USD"], 7.1);
}

#[test]
fn invalid_reordering_and_invalid_configuration_never_produce_a_document() {
    let bad_order: Request = serde_json::from_value(serde_json::json!({"revision":"unused","op":"reorder_accounts","ids":["work","work","relay"]})).expect("request");
    assert!(
        settings::update(
            DOCUMENT,
            Path::new("config.toml"),
            &bad_order.operation,
            PROVIDERS,
            options
        )
        .is_err()
    );
    let bad_rate: Request = serde_json::from_value(serde_json::json!({"revision":"unused","op":"set_display","display":{"currency":"CNY","rate":{"USD":0}}})).expect("request");
    assert!(
        settings::update(
            DOCUMENT,
            Path::new("config.toml"),
            &bad_rate.operation,
            PROVIDERS,
            options
        )
        .is_err()
    );
    assert!(matches!(
        bad_order.operation,
        Operation::ReorderAccounts { .. }
    ));
    assert_ne!(settings::revision(None), settings::revision(Some("")));
    assert_ne!(
        settings::revision(Some(DOCUMENT)),
        settings::revision(Some(&(DOCUMENT.to_string() + "\n")))
    );
}
