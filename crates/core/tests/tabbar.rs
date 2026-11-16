//! The tab bar line: templates, display columns and the degradation ladder.
//!
//! Pure formatting, one clock, no disk and no network. Every case states the whole
//! line, because the line is the product: a person reads it at a glance and Herdr
//! renders whatever bytes it is handed.

use jiff::Timestamp;
use quorgi_core::config::TabbarConfig;
use quorgi_core::domain::{
    AccountId, Balance, ErrorInfo, ProviderId, Snapshot, Status, Unit, Window, WindowKind,
};
use std::collections::BTreeMap;

use quorgi_core::tabbar::{Entry, MAX_CELLS, display_width, render};
use unicode_width::UnicodeWidthStr;

fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

fn window(id: &str, primary: bool, used: f64, left: f64) -> Window {
    Window {
        id: id.to_string(),
        name: id.to_string(),
        primary,
        kind: WindowKind::Recurring,
        duration_secs: None,
        anchor: None,
        starts_at: None,
        resets_at: None,
        expires_at: None,
        used: None,
        limit: None,
        remaining: None,
        used_percent: Some(used),
        remaining_percent: Some(left),
    }
}

fn snapshot(account: &str, status: Status, windows: Vec<Window>) -> Snapshot {
    Snapshot {
        account: AccountId::new(account),
        provider: ProviderId::new("codex"),
        status,
        plan: None,
        windows,
        balances: Vec::new(),
        unlimited: false,
        reset_cards: None,
        observed_at: Some(at("2026-11-13T00:10:00Z")),
        source_time: None,
        error: None,
    }
}

/// The two windows a Codex account reports: `57%` left in the primary, `29%` weekly.
fn codex(account: &str) -> Snapshot {
    snapshot(
        account,
        Status::Ok,
        vec![
            window("5h", true, 43.0, 57.0),
            window("7d", false, 71.0, 29.0),
        ],
    )
}

fn entry<'a>(label: &'a str, snapshot: &'a Snapshot, ttl_secs: Option<u64>) -> Entry<'a> {
    Entry {
        id: label,
        label,
        provider: "codex",
        short: None,
        snapshot: Some(snapshot),
        ttl_secs,
    }
}

/// The same entry, with the provider stating `CX` for its product.
fn stated<'a>(label: &'a str, snapshot: &'a Snapshot) -> Entry<'a> {
    Entry {
        short: Some("CX"),
        ..entry(label, snapshot, Some(300))
    }
}

fn format(template: &str) -> TabbarConfig {
    TabbarConfig {
        default_format: template.to_string(),
        ..TabbarConfig::default()
    }
}

fn line(entries: &[Entry<'_>], config: &TabbarConfig) -> String {
    render(entries, config, at("2026-11-13T00:10:00Z"))
}

#[test]
fn one_template_reads_well_for_a_quota_and_for_a_balance() {
    // A person writes one format for every account, and the tokens an account has no
    // value for must not leave a hole in the line.
    let mut quota = snapshot("glm", Status::Ok, vec![window("5h", true, 0.0, 100.0)]);
    quota.plan = None;
    let mut money = snapshot("anyrouter", Status::Ok, Vec::new());
    money.plan = None;
    money.balances = vec![Balance {
        value: 64.991496,
        unit: Unit::Usd {
            currency: "USD".to_string(),
        },
    }];
    let entries = [
        entry("GLM", &quota, Some(300)),
        entry("AnyRouter", &money, Some(300)),
    ];
    let config = TabbarConfig {
        default_format: "{short} {primary.left} {balance}".to_string(),
        max_accounts: 2,
        budget_cells: MAX_CELLS,
        ..TabbarConfig::default()
    };

    assert_eq!(line(&entries, &config), "GLM 100% · AR $64.99");
}

#[test]
fn two_accounts_are_short_names_and_remaining_percent_joined_by_a_dot() {
    let main = codex("codex-main");
    let glm = codex("glm-work");

    let rendered = line(
        &[
            entry("Codex CLI", &main, Some(300)),
            entry("GLM", &glm, Some(300)),
        ],
        &TabbarConfig::default(),
    );

    assert_eq!(rendered, "CC 57% · GLM 57%");
}

#[test]
fn the_short_name_is_the_initials_of_a_multi_word_label() {
    let main = codex("codex-main");
    let one_word = codex("glm");

    let rendered = line(
        &[
            entry("OpenCode Go", &main, Some(300)),
            entry("GLM", &one_word, Some(300)),
        ],
        &format("{short}"),
    );

    assert_eq!(rendered, "OG · GLM");
}

#[test]
fn a_one_word_label_shrinks_to_its_initials_or_two_letters() {
    let main = codex("codex-main");
    let short = |label: &str| line(&[entry(label, &main, Some(300))], &format("{short}"));

    // The casing names the parts, so the initials are the person's own abbreviation.
    assert_eq!(short("MiniMax"), "MM");
    assert_eq!(short("RelaySample"), "RS");
    assert_eq!(short("HTTPServer"), "HS");
    // More parts than a short name has room for stop at two.
    assert_eq!(short("OneTwoThree"), "OT");

    // With no casing to read, the first two letters are the best a label can offer.
    assert_eq!(short("Qwen"), "QW");
    assert_eq!(short("Copilot"), "CO");

    // An abbreviation the person wrote is already short and keeps its meaning.
    assert_eq!(short("GLM"), "GLM");
    assert_eq!(short("Z.AI"), "ZA");
}

#[test]
fn a_short_name_the_provider_states_beats_the_one_a_label_would_suggest() {
    let main = codex("codex-main");

    // People write Codex as `CX`; initials would say `CC`, which is Claude Code.
    assert_eq!(line(&[stated("Codex", &main)], &format("{short}")), "CX");

    // A provider that states nothing leaves the label to decide.
    assert_eq!(
        line(&[entry("Codex", &main, Some(300))], &format("{short}")),
        "CO"
    );
}

#[test]
fn a_stated_short_name_prints_no_twice_so_two_accounts_fall_back_to_their_labels() {
    let main = codex("codex-main");
    let work = codex("codex-work");

    // One Codex account is `CX`; a second would print the same three columns, so both
    // accounts are told apart by their labels instead.
    assert_eq!(
        line(
            &[stated("Codex", &main), entry("GLM", &work, Some(300))],
            &format("{short}")
        ),
        "CX · GLM"
    );
    assert_eq!(
        line(
            &[stated("Codex main", &main), stated("Codex work", &work)],
            &format("{short}")
        ),
        "CM · CW"
    );
}

#[test]
fn the_account_token_is_the_label_and_the_short_token_is_the_initials() {
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{account}")
        ),
        "Codex CLI"
    );
    assert_eq!(
        line(&[entry("Codex CLI", &main, Some(300))], &format("{short}")),
        "CC"
    );
}

#[test]
fn the_provider_token_is_the_provider_id() {
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{provider}")
        ),
        "codex"
    );
}

#[test]
fn left_and_used_come_from_the_primary_window() {
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{primary.left} {primary.used}")
        ),
        "57% 43%"
    );
}

#[test]
fn a_window_can_be_read_by_id() {
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{win:7d.left}/{win:7d.used}")
        ),
        "29%/71%"
    );
}

#[test]
fn tight_is_the_window_with_the_least_left() {
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{tight.left}")
        ),
        "29%"
    );
}

#[test]
fn an_unknown_window_id_renders_nothing_and_an_unknown_token_keeps_its_braces() {
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{win:9d.left}|{nosuch}|{win:5h.foo}")
        ),
        "|{nosuch}|{win:5h.foo}"
    );
}

#[test]
fn bars_are_one_column_per_window_in_the_order_the_provider_reported_them() {
    // Two cycles on one account: a column each, butted together so the block costs
    // exactly two cells. The heights are the remaining percentages.
    let main = codex("codex-main");

    assert_eq!(
        line(&[entry("Codex CLI", &main, Some(300))], &format("{bars}")),
        "▅▂"
    );
}

#[test]
fn two_equal_columns_draw_as_one_wider_column() {
    // Without a separator, neighbours of the same height merge. The block's width
    // still says there are two windows, and the shapes still say how much is left.
    let mut main = codex("codex-main");
    main.windows[1].remaining_percent = Some(57.0);

    assert_eq!(
        line(&[entry("Codex CLI", &main, Some(300))], &format("{bars}")),
        "▅▅"
    );
}

#[test]
fn a_column_is_the_nearest_eighth_of_the_remaining_percent() {
    // Every glyph is exactly as tall as the number it stands for: half left is half
    // a cell, all left is a full cell.
    for (left, expected) in [
        (0.0, "▁"),
        (6.0, "▁"),
        (25.0, "▂"),
        (50.0, "▄"),
        (57.0, "▅"),
        (75.0, "▆"),
        (88.0, "▇"),
        (100.0, "█"),
    ] {
        let mut main = codex("codex-main");
        main.windows.truncate(1);
        main.windows[0].remaining_percent = Some(left);
        main.windows[0].used_percent = Some(100.0 - left);

        assert_eq!(
            line(&[entry("Codex CLI", &main, Some(300))], &format("{bars}")),
            expected,
            "{left}% left"
        );
    }
}

#[test]
fn an_account_with_one_window_draws_one_column_and_an_empty_one_still_shows() {
    // Qianwen reports a single monthly window; an exhausted window keeps the lowest
    // column rather than disappearing into a blank.
    let only = |left: f64| {
        snapshot(
            "qianwen",
            Status::Ok,
            vec![window("monthly", true, 100.0 - left, left)],
        )
    };

    assert_eq!(
        line(&[entry("Qwen", &only(100.0), Some(300))], &format("{bars}")),
        "█"
    );
    assert_eq!(
        line(&[entry("Qwen", &only(0.0), Some(300))], &format("{bars}")),
        "▁"
    );
}

#[test]
fn a_window_without_a_remaining_percentage_leaves_no_column() {
    let mut main = codex("codex-main");
    main.windows[0].remaining_percent = None;

    assert_eq!(
        line(&[entry("Codex CLI", &main, Some(300))], &format("{bars}")),
        "▂"
    );
}

#[test]
fn a_column_counts_as_one_display_column() {
    // The budget is measured in display columns, so a column a terminal drew double
    // wide would make Herdr's own layout disagree with the budget.
    assert_eq!(display_width("▁▂▃▄▅▆▇█"), 8);
}

#[test]
fn the_meter_is_the_windows_when_one_is_readable_and_the_balance_when_none_is() {
    // A plan that also quotes a wallet: the wallet is a leftover, the windows are the
    // answer, so `¥0.00` never reaches the line.
    let mut plan = codex("glm-plan");
    plan.balances = vec![Balance {
        value: 0.0,
        unit: Unit::Usd {
            currency: "CNY".to_string(),
        },
    }];
    assert_eq!(
        line(&[entry("GLM", &plan, Some(300))], &format("{meter}")),
        "▅▂"
    );

    // A prepaid provider reports no window at all: its balance is the whole reading.
    let mut wallet = snapshot("relay", Status::Ok, Vec::new());
    wallet.balances = vec![Balance {
        value: 64.99,
        unit: Unit::Usd {
            currency: "USD".to_string(),
        },
    }];
    assert_eq!(
        line(&[entry("Relay", &wallet, Some(300))], &format("{meter}")),
        "$64.99"
    );

    // An account with neither leaves no gap, as any empty token does.
    let mut bare = snapshot("bare", Status::Ok, Vec::new());
    bare.plan = None;
    assert_eq!(
        line(&[entry("Bare", &bare, Some(300))], &format("[{meter}]")),
        "[]"
    );

    // An uncapped account still says so: "no upper bound" is the answer.
    let mut unlimited = snapshot("relay", Status::Ok, Vec::new());
    unlimited.unlimited = true;
    assert_eq!(
        line(&[entry("Relay", &unlimited, Some(300))], &format("{meter}")),
        "unlimited"
    );

    // Windows whose percentages are unknown draw nothing, so the balance is what is
    // left to say.
    let mut unread = codex("codex-main");
    for window in &mut unread.windows {
        window.remaining_percent = None;
    }
    unread.balances = vec![Balance {
        value: 12.4,
        unit: Unit::Credits,
    }];
    assert_eq!(
        line(&[entry("Codex", &unread, Some(300))], &format("{meter}")),
        "12.4 credits"
    );

    // A wallet with money in it is still not the meter while the plan reports windows.
    let mut topped = codex("codex-paid");
    topped.balances = vec![Balance {
        value: 12.5,
        unit: Unit::Credits,
    }];
    assert_eq!(
        line(&[entry("Codex", &topped, Some(300))], &format("{meter}")),
        "▅▂"
    );

    // `{bars}` and `{balance}` keep their own meaning for a format that wants both.
    assert_eq!(
        line(
            &[entry("GLM", &plan, Some(300))],
            &format("{bars} {balance}")
        ),
        "▅▂ ¥0.00"
    );
}

#[test]
fn one_window_can_be_read_as_a_column_on_its_own() {
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{primary.bar}/{win:7d.bar}/{tight.bar}|{win:9d.bar}")
        ),
        "▅/▂/▂|"
    );
}

#[test]
fn the_reset_token_is_the_nearest_countdown() {
    let mut main = codex("codex-main");
    main.windows[0].resets_at = Some(at("2026-11-13T01:10:00Z"));
    main.windows[1].resets_at = Some(at("2026-11-13T12:10:00Z"));

    assert_eq!(
        line(&[entry("Codex CLI", &main, Some(300))], &format("{reset}")),
        "1h0m"
    );
}

#[test]
fn the_plan_token_is_the_provider_plan_name_and_absent_is_empty() {
    let mut main = codex("codex-main");
    main.plan = Some("pro".to_string());

    assert_eq!(
        line(&[entry("Codex CLI", &main, Some(300))], &format("[{plan}]")),
        "[pro]"
    );

    main.plan = None;
    assert_eq!(
        line(&[entry("Codex CLI", &main, Some(300))], &format("[{plan}]")),
        "[]"
    );
}

#[test]
fn the_balance_token_keeps_the_original_unit() {
    let mut credits = codex("codex-main");
    credits.balances = vec![Balance {
        value: 12.5,
        unit: Unit::Credits,
    }];
    let mut money = codex("relay");
    money.balances = vec![Balance {
        value: 12.4,
        unit: Unit::Usd {
            currency: "USD".to_string(),
        },
    }];

    assert_eq!(
        line(
            &[entry("Codex CLI", &credits, Some(300))],
            &format("{balance}")
        ),
        "12.5 credits"
    );
    assert_eq!(
        line(&[entry("Relay", &money, Some(300))], &format("{balance}")),
        "$12.40"
    );
}

#[test]
fn the_balance_token_says_unlimited_when_the_provider_caps_nothing() {
    let mut unlimited = snapshot("anyrouter", Status::Ok, Vec::new());
    unlimited.unlimited = true;

    assert_eq!(
        line(
            &[entry("AnyRouter", &unlimited, Some(300))],
            &format("{balance}")
        ),
        "unlimited"
    );

    // A finite amount is still the number a person acts on, so the fact does not
    // replace it.
    unlimited.balances = vec![Balance {
        value: 12.4,
        unit: Unit::Usd {
            currency: "USD".to_string(),
        },
    }];
    assert_eq!(
        line(
            &[entry("AnyRouter", &unlimited, Some(300))],
            &format("{balance}")
        ),
        "$12.40"
    );
}

#[test]
fn a_snapshot_without_the_token_value_renders_nothing_not_a_placeholder() {
    let bare = snapshot("codex-bare", Status::Ok, Vec::new());

    assert_eq!(
        line(
            &[entry("Bare", &bare, Some(300))],
            &format("{primary.left}|{tight.left}|{balance}|{reset}")
        ),
        "|||"
    );
}

#[test]
fn a_stale_snapshot_trails_a_tilde_and_show_stale_false_removes_it() {
    // Observed twelve minutes ago against a five-minute TTL.
    let mut old = codex("codex-main");
    old.observed_at = Some(at("2026-11-12T23:58:00Z"));
    let entries = [entry("Codex CLI", &old, Some(300))];

    assert_eq!(line(&entries, &TabbarConfig::default()), "CC 57% ~");

    let quiet = TabbarConfig {
        show_stale: false,
        ..TabbarConfig::default()
    };
    assert_eq!(line(&entries, &quiet), "CC 57%");
}

#[test]
fn the_stale_token_places_the_mark_and_suppresses_the_trailing_one() {
    let mut old = codex("codex-main");
    old.observed_at = Some(at("2026-11-12T23:58:00Z"));
    let entries = [entry("Codex CLI", &old, Some(300))];

    assert_eq!(line(&entries, &format("[{stale}] {short}")), "[~] CC");

    let quiet = TabbarConfig {
        show_stale: false,
        ..format("[{stale}] {short}")
    };
    assert_eq!(line(&entries, &quiet), "[] CC");
}

#[test]
fn a_failed_account_carries_its_status_marker_and_keeps_its_numbers() {
    let cases = [
        (Status::Unauthenticated, "auth!"),
        (Status::RateLimited, "⏳"),
        (Status::Unavailable, "!"),
        (Status::Misconfigured, "cfg!"),
    ];

    for (status, marker) in cases {
        let failed = snapshot("codex-main", status, vec![window("5h", true, 43.0, 57.0)]);
        let rendered = line(
            &[entry("Codex CLI", &failed, Some(300))],
            &TabbarConfig::default(),
        );

        assert_eq!(rendered, format!("CC 57% {marker}"), "{status:?}");
    }
}

#[test]
fn an_account_prints_its_own_template_beside_the_default_one() {
    let plan = codex("glm-plan");
    let mut wallet = snapshot("relay", Status::Ok, Vec::new());
    wallet.balances = vec![Balance {
        value: 64.99,
        unit: Unit::Usd {
            currency: "USD".to_string(),
        },
    }];

    let config = TabbarConfig {
        default_format: "{short} {balance}".to_string(),
        formats: BTreeMap::from([("GLM".to_string(), "{short} {bars}".to_string())]),
        max_accounts: 2,
        budget_cells: MAX_CELLS,
        ..TabbarConfig::default()
    };

    // The plan account asked for its cycles, so its own template wins; the wallet is
    // left to the default and still prints its money.
    assert_eq!(
        line(
            &[
                entry("GLM", &plan, Some(300)),
                entry("Relay", &wallet, Some(300))
            ],
            &config
        ),
        "GLM ▅▂ · RE $64.99"
    );
}

#[test]
fn an_account_template_degrades_by_the_same_ladder_as_the_default() {
    let plan = codex("glm-plan");
    let config = TabbarConfig {
        default_format: "{short} {balance}".to_string(),
        formats: BTreeMap::from([("GLM".to_string(), "{account} {primary.left}".to_string())]),
        max_accounts: 1,
        budget_cells: 6,
        ..TabbarConfig::default()
    };

    // The account asked for its label and its percentage; six columns take the percent
    // sign, exactly as they would for the default template.
    assert_eq!(line(&[entry("GLM", &plan, Some(300))], &config), "GLM 57");
}

#[test]
fn an_account_with_no_snapshot_is_skipped_entirely() {
    let glm = codex("glm-work");
    let missing = Entry {
        id: "codex-missing",
        label: "Codex CLI",
        provider: "codex",
        short: None,
        snapshot: None,
        ttl_secs: Some(300),
    };

    let rendered = line(
        &[missing, entry("GLM", &glm, Some(300))],
        &TabbarConfig::default(),
    );

    assert_eq!(rendered, "GLM 57%");
}

#[test]
fn same_provider_accounts_are_neither_deduplicated_nor_merged() {
    let first = codex("codex-one");
    let second = codex("codex-two");

    let rendered = line(
        &[
            entry("Codex CLI", &first, Some(300)),
            entry("Codex CLI", &second, Some(300)),
        ],
        &TabbarConfig::default(),
    );

    assert_eq!(rendered, "CC 57% · CC 57%");
}

#[test]
fn max_accounts_keeps_the_configured_priority_order_without_an_ellipsis() {
    let first = codex("codex-one");
    let second = codex("codex-two");
    let third = codex("codex-three");

    let rendered = line(
        &[
            entry("Codex One", &first, Some(300)),
            entry("Codex Two", &second, Some(300)),
            entry("Codex Three", &third, Some(300)),
        ],
        &TabbarConfig::default(),
    );

    assert_eq!(rendered, "CO 57% · CT 57%");
}

#[test]
fn the_first_rung_drops_the_label_and_keeps_the_short_name() {
    let main = codex("codex-main");
    let glm = codex("glm-work");
    let entries = [
        entry("Codex CLI", &main, Some(300)),
        entry("GLM", &glm, Some(300)),
    ];

    let config = TabbarConfig {
        default_format: "{account} {primary.left}".to_string(),
        budget_cells: 18,
        ..TabbarConfig::default()
    };

    assert_eq!(line(&entries, &config), "CC 57% · GLM 57%");
}

#[test]
fn the_second_rung_drops_the_percent_sign() {
    let main = codex("codex-main");
    let glm = codex("glm-work");
    let entries = [
        entry("Codex CLI", &main, Some(300)),
        entry("GLM", &glm, Some(300)),
    ];

    let config = TabbarConfig {
        budget_cells: 15,
        ..TabbarConfig::default()
    };

    assert_eq!(line(&entries, &config), "CC 57 · GLM 57");
}

#[test]
fn dropping_the_percent_sign_never_rewrites_a_label_or_a_plan() {
    let main = codex("codex-main");

    // The label has no alphanumeric word, so its short form is the label itself.
    // "% 57%" is five columns; only the percentage's own sign may go.
    let config = TabbarConfig {
        default_format: "{account} {primary.left}".to_string(),
        budget_cells: 4,
        ..TabbarConfig::default()
    };
    assert_eq!(line(&[entry("%", &main, Some(300))], &config), "% 57");

    // Same rule for a plan name: only the formatted percentage loses its sign.
    let mut planned = codex("codex-main");
    planned.plan = Some("50% off".to_string());
    let config = TabbarConfig {
        default_format: "{plan} {primary.left}".to_string(),
        budget_cells: 10,
        ..TabbarConfig::default()
    };
    assert_eq!(
        line(&[entry("Codex CLI", &planned, Some(300))], &config),
        "50% off 57"
    );
}

#[test]
fn the_third_rung_drops_the_lowest_priority_account_and_says_so() {
    let main = codex("codex-main");
    let glm = codex("glm-work");
    let entries = [
        entry("Codex CLI", &main, Some(300)),
        entry("GLM", &glm, Some(300)),
    ];

    let config = TabbarConfig {
        budget_cells: 13,
        ..TabbarConfig::default()
    };

    assert_eq!(line(&entries, &config), "CC 57 · …");
}

#[test]
fn the_last_rung_is_the_short_name_and_the_remaining_percent() {
    let main = codex("codex-main");
    let glm = codex("glm-work");
    let entries = [
        entry("Codex CLI", &main, Some(300)),
        entry("GLM", &glm, Some(300)),
    ];

    let config = TabbarConfig {
        budget_cells: 8,
        ..TabbarConfig::default()
    };

    assert_eq!(line(&entries, &config), "CC 57%");
}

#[test]
fn even_the_last_rung_is_cut_to_the_budget_in_display_columns() {
    let main = codex("codex-main");
    let entries = [entry("Codex CLI", &main, Some(300))];

    let config = TabbarConfig {
        budget_cells: 4,
        ..TabbarConfig::default()
    };
    let rendered = line(&entries, &config);

    assert_eq!(rendered, "CC …");
    assert_eq!(UnicodeWidthStr::width(rendered.as_str()), 4);
}

#[test]
fn a_zero_budget_renders_nothing_and_still_exits_cleanly() {
    let main = codex("codex-main");

    let config = TabbarConfig {
        budget_cells: 0,
        ..TabbarConfig::default()
    };

    assert_eq!(line(&[entry("Codex CLI", &main, Some(300))], &config), "");
}

#[test]
fn width_is_counted_in_display_columns_so_a_wide_character_is_two() {
    let main = codex("codex-main");
    let entries = [entry("周期", &main, Some(300))];

    let config = TabbarConfig {
        budget_cells: 3,
        ..TabbarConfig::default()
    };
    let rendered = line(&entries, &config);

    assert_eq!(rendered, "周…");
    assert_eq!(UnicodeWidthStr::width(rendered.as_str()), 3);
}

#[test]
fn no_line_ever_exceeds_eighty_columns_even_with_a_huge_budget() {
    let snapshots: Vec<Snapshot> = (0..40)
        .map(|index| codex(&format!("codex-{index}")))
        .collect();
    let entries: Vec<Entry<'_>> = snapshots
        .iter()
        .map(|snapshot| entry("Codex CLI", snapshot, Some(300)))
        .collect();

    let config = TabbarConfig {
        budget_cells: 10_000,
        max_accounts: 40,
        ..TabbarConfig::default()
    };
    let rendered = line(&entries, &config);

    assert!(
        UnicodeWidthStr::width(rendered.as_str()) <= MAX_CELLS,
        "{} columns",
        UnicodeWidthStr::width(rendered.as_str())
    );
    assert!(rendered.ends_with('…'), "{rendered}");
}

#[test]
fn a_format_with_space_around_a_token_is_trimmed_not_padded() {
    let main = codex("codex-main");
    let bare = snapshot("codex-bare", Status::Ok, Vec::new());

    assert_eq!(
        line(
            &[
                entry("Codex CLI", &main, Some(300)),
                entry("Bare", &bare, Some(300)),
            ],
            &format("{short} {primary.left}")
        ),
        "CC 57% · BA"
    );
}

#[test]
fn a_snapshot_error_never_reaches_the_line() {
    let mut main = codex("codex-main");
    main.error = Some(ErrorInfo::new("provider said: Bearer abcdefghijklmnop"));

    let rendered = line(
        &[entry("Codex CLI", &main, Some(300))],
        &TabbarConfig::default(),
    );

    assert_eq!(rendered, "CC 57%");
}

#[test]
fn an_amount_that_is_not_finite_does_not_become_a_number() {
    let mut main = codex("codex-main");
    main.balances = vec![Balance {
        value: f64::INFINITY,
        unit: Unit::Credits,
    }];

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("[{balance}]")
        ),
        "[]"
    );
}

#[test]
fn the_balance_uses_its_own_unit_and_never_invents_one() {
    let mut unknown = codex("codex-main");
    unknown.balances = vec![Balance {
        value: 7.0,
        unit: Unit::Unknown,
    }];
    let mut other_money = codex("relay");
    other_money.balances = vec![Balance {
        value: 3.5,
        unit: Unit::Usd {
            currency: "CHF".to_string(),
        },
    }];

    assert_eq!(
        line(
            &[entry("Codex CLI", &unknown, Some(300))],
            &format("{balance}")
        ),
        "7"
    );
    assert_eq!(
        line(
            &[entry("Relay", &other_money, Some(300))],
            &format("{balance}")
        ),
        "3.50 CHF"
    );
}
