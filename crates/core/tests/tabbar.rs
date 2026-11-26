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

/// The two windows a Codex account reports, in the order the provider gives them:
/// `57%` left in the five-hour window, `29%` in the weekly one behind it.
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

fn money(value: f64, currency: &str) -> Balance {
    Balance {
        value,
        unit: Unit::Usd {
            currency: currency.to_string(),
        },
    }
}

/// A prepaid wallet: no windows, one balance in the currency named.
fn wallet(account: &str, value: f64, currency: &str) -> Snapshot {
    let mut snap = snapshot(account, Status::Ok, Vec::new());
    snap.balances = vec![money(value, currency)];
    snap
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
    let quota = snapshot("glm", Status::Ok, vec![window("5h", true, 0.0, 100.0)]);
    let relay = wallet("anyrouter", 64.991496, "USD");
    let entries = [
        entry("GLM", &quota, Some(300)),
        entry("AnyRouter", &relay, Some(300)),
    ];
    let config = TabbarConfig {
        default_format: "{short} {lefts[0]} {balance}".to_string(),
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
fn a_stated_short_name_beats_the_one_a_label_would_suggest() {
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
fn a_stated_short_name_printed_twice_sends_both_accounts_back_to_their_labels() {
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
fn lefts_and_useds_concatenate_every_window_with_no_separator() {
    // Two cycles on one account: `57%29%` is two numbers butted together, the same
    // economy `{bars}` makes with columns.
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{lefts}|{useds}")
        ),
        "57%29%|43%71%"
    );
}

#[test]
fn an_index_reads_one_window_in_the_order_the_provider_reported_them() {
    // Position, not priority: index zero is the first window the provider reported,
    // whatever the pane would call its representative. Spacing inside the brackets is
    // ignored, like every space in the grammar.
    let main = codex("codex-main");
    let printed = |template: &str| line(&[entry("Codex CLI", &main, Some(300))], &format(template));

    assert_eq!(printed("{lefts[0]}"), "57%");
    assert_eq!(printed("{lefts[1]}"), "29%");
    assert_eq!(printed("{useds[1]}"), "71%");
    assert_eq!(printed("{ lefts[ 1 ] }"), "29%");
}

#[test]
fn an_unknown_token_keeps_its_braces_and_an_out_of_range_index_renders_nothing() {
    // Two windows, so index two is past the end: a valid token with no value, which
    // prints nothing rather than a placeholder. `nosuch` is not a token at all, and
    // keeps its braces so the typo stays visible.
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{nosuch}|{lefts[2]}|{bars[2]}")
        ),
        "{nosuch}||"
    );

    // Past the end is missing data, not a typo: a filter over it stays empty.
    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("[{lefts[2] | lte 40}]")
        ),
        "[]"
    );
}

#[test]
fn a_negative_or_non_numeric_index_is_not_a_token() {
    // `-1` would be convenient, but a person reading `{lefts[-1]}` in a line cannot
    // tell a fallback from a mistake; it stays exactly as written.
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{lefts[-1]}|{useds[x]}|{lefts[1")
        ),
        "{lefts[-1]}|{useds[x]}|{lefts[1"
    );
}

#[test]
fn minimum_and_maximum_pick_the_extremes_of_the_family() {
    // The weekly cycle is the one running out first, and the five-hour one the one
    // with the most left, whatever their order in the snapshot.
    let main = codex("codex-main");
    let printed = |template: &str| line(&[entry("Codex CLI", &main, Some(300))], &format(template));

    assert_eq!(printed("{lefts | minimum}"), "29%");
    assert_eq!(printed("{lefts | maximum}"), "57%");
}

#[test]
fn a_gate_prints_its_number_only_while_the_comparison_holds() {
    // The smallest of the two cycles is under forty points, so the token speaks. Told
    // to speak only under twenty, it has nothing to say, and the line degrades
    // without braces.
    let main = codex("codex-main");
    let printed = |template: &str| line(&[entry("Codex CLI", &main, Some(300))], &format(template));

    assert_eq!(printed("{lefts | minimum | lte 40}"), "29%");
    assert_eq!(printed("[{lefts | minimum | lte 20}]"), "[]");
}

#[test]
fn each_comparison_keeps_its_number_only_while_it_holds() {
    // Fifty-seven left: below fifty is false, at fifty-seven the boundary decides,
    // and equality is exact — the same `57` the template wrote.
    let main = codex("codex-main");
    let percent = |template: &str| line(&[entry("Codex CLI", &main, Some(300))], &format(template));

    assert_eq!(percent("[{lefts[0] | lt 50}]"), "[]");
    assert_eq!(percent("[{lefts[0] | lt 57}]"), "[]");
    assert_eq!(percent("[{lefts[0] | lte 57}]"), "[57%]");
    assert_eq!(percent("[{lefts[0] | gt 57}]"), "[]");
    assert_eq!(percent("[{lefts[0] | gte 57}]"), "[57%]");
    assert_eq!(percent("[{lefts[0] | eq 57}]"), "[57%]");
    assert_eq!(percent("[{lefts[0] | ne 57}]"), "[]");
    assert_eq!(percent("[{lefts[1] | ne 57}]"), "[29%]");
}

#[test]
fn a_comparison_on_the_countdown_reads_seconds() {
    // Half an hour to the nearest reset: within the hour, so `lt 3600` speaks and
    // `gt 3600` does not; at exactly the bound, `lte` holds and `gt` does not.
    let mut main = codex("codex-main");
    main.windows[0].resets_at = Some(at("2026-11-13T00:40:00Z"));
    let printed = |template: &str| line(&[entry("Codex CLI", &main, Some(300))], &format(template));

    assert_eq!(printed("{left | lt 3600}"), "30m0s");
    assert_eq!(printed("[{left | gt 3600}]"), "[]");
    assert_eq!(printed("{left | lte 1800}"), "30m0s");
    assert_eq!(printed("[{left | gt 1800}]"), "[]");
}

#[test]
fn a_comparison_on_a_balance_reads_money() {
    // Twelve dollars and forty cents: above ten, so the amount prints; below ten it
    // would not, and the line says nothing rather than a wrong number.
    let relay = wallet("relay", 12.4, "USD");

    assert_eq!(
        line(
            &[entry("Relay", &relay, Some(300))],
            &format("{balance | gt 10}")
        ),
        "$12.40"
    );
    assert_eq!(
        line(
            &[entry("Relay", &relay, Some(300))],
            &format("[{balance | lt 10}]")
        ),
        "[]"
    );
}

#[test]
fn join_prints_every_item_in_its_own_unit_separated_as_written() {
    // The separator is the text between the quotes, whatever it is; each item is
    // printed in its own unit first, so a percent keeps its sign and a bar is a bar.
    let main = codex("codex-main");
    let printed = |template: &str| line(&[entry("Codex CLI", &main, Some(300))], &format(template));

    assert_eq!(printed("{lefts | join \",\"}"), "57%,29%");
    assert_eq!(printed("{lefts | join \" · \"}"), "57% · 29%");
    assert_eq!(printed("{bars | join \"/\"}"), "▅/▂");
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
fn an_indexed_bar_is_one_window_s_column() {
    // `{bars[0]}` is the five-hour cycle alone, `{bars[1]}` the weekly one, and one
    // past the end has no column to draw.
    let main = codex("codex-main");

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{bars[0]}/{bars[1]}|{bars[9]}")
        ),
        "▅/▂|"
    );
}

#[test]
fn the_meter_is_the_windows_when_one_is_readable_and_the_balance_when_none_is() {
    // A plan that also quotes a wallet: the wallet is a leftover, the windows are the
    // answer, so `¥0.00` never reaches the line.
    let mut plan = codex("glm-plan");
    plan.balances = vec![money(0.0, "CNY")];
    assert_eq!(
        line(&[entry("GLM", &plan, Some(300))], &format("{meter}")),
        "▅▂"
    );

    // A prepaid provider reports no window at all: its balance is the whole reading.
    let relay = wallet("relay", 64.99, "USD");
    assert_eq!(
        line(&[entry("Relay", &relay, Some(300))], &format("{meter}")),
        "$64.99"
    );

    // An account with neither leaves no gap, as any empty token does.
    let bare = snapshot("bare", Status::Ok, Vec::new());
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
fn the_left_token_and_the_older_reset_name_print_the_same_countdown() {
    let mut main = codex("codex-main");
    main.windows[0].resets_at = Some(at("2026-11-13T00:40:00Z"));
    main.windows[1].resets_at = Some(at("2026-11-13T12:10:00Z"));

    assert_eq!(
        line(
            &[entry("Codex CLI", &main, Some(300))],
            &format("{left}|{reset}")
        ),
        "30m0s|30m0s"
    );
}

#[test]
fn strip_takes_the_currency_sign_off_and_leaves_an_unknown_code_alone() {
    // A dollar sign is decoration the column already explains; a code like `CHF` is
    // the only unit named, so stripping the sign keeps it.
    let dollars = wallet("relay", 12.4, "USD");
    let francs = wallet("relay", 3.5, "CHF");

    assert_eq!(
        line(
            &[entry("Relay", &dollars, Some(300))],
            &format("{balance | strip currency_symbol}")
        ),
        "12.40"
    );
    assert_eq!(
        line(
            &[entry("Relay", &francs, Some(300))],
            &format("{balance | strip currency_symbol}")
        ),
        "3.50 CHF"
    );
}

#[test]
fn a_rounding_filter_shortens_the_number_and_the_last_one_wins() {
    // 57.25 rounds away from zero to 57.3 at one decimal and to 57 at none; floors
    // and ceils go the direction they name. On money the decimals are kept as the
    // filter named them, so `round 0` prints `$12`, not `$12.0`.
    let mut fraction = codex("codex-main");
    fraction.windows[0].remaining_percent = Some(57.25);
    // The weekly cycle starts full: at no decimals it must print `100%`, not `1%`.
    fraction.windows[1].remaining_percent = Some(100.0);
    let percent = |template: &str| {
        line(
            &[entry("Codex CLI", &fraction, Some(300))],
            &format(template),
        )
    };

    assert_eq!(percent("{lefts[0] | round 0}"), "57%");
    assert_eq!(percent("{lefts[0] | floor 0}"), "57%");
    assert_eq!(percent("{lefts[0] | ceil 0}"), "58%");
    assert_eq!(percent("{lefts[0] | round 1}"), "57.3%");
    assert_eq!(percent("{lefts[0] | floor 1}"), "57.2%");
    assert_eq!(percent("{lefts[0] | round 1 | round 0}"), "57%");

    // A whole hundred at no decimals keeps both zeros; the trim must stop where the
    // number ends, not eat the digits that make it a hundred.
    assert_eq!(percent("{lefts[1] | round 0}"), "100%");
    // A family rounds item by item, and `join` sees the rounded items.
    assert_eq!(percent("{lefts | round 0}"), "57%100%");

    let cash = wallet("relay", 12.4, "USD");
    let printed = |template: &str| line(&[entry("Relay", &cash, Some(300))], &format(template));

    assert_eq!(printed("{balance | round 0}"), "$12");
    assert_eq!(printed("{balance | floor 1}"), "$12.4");
    assert_eq!(printed("{balance | ceil 0}"), "$13");
    assert_eq!(printed("{balance | strip currency_symbol | round 0}"), "12");
}

#[test]
fn a_filter_on_the_wrong_value_or_with_a_wrong_argument_keeps_its_braces() {
    let mut main = codex("codex-main");
    // A reset, so `{left}` has a number for a filter to misread.
    main.windows[0].resets_at = Some(at("2026-11-13T00:40:00Z"));
    let printed = |template: &str| line(&[entry("Codex CLI", &main, Some(300))], &format(template));

    // `join` needs a family; a lone number has nothing to join.
    assert_eq!(
        printed("{lefts[0] | join \",\"}"),
        "{lefts[0] | join \",\"}"
    );
    // Text has no number for an extreme to pick from.
    assert_eq!(printed("{plan | maximum}"), "{plan | maximum}");
    // A countdown has no decimals to round.
    assert_eq!(printed("{left | round 0}"), "{left | round 0}");
    // `near` was a filter once; this build no longer knows it.
    assert_eq!(printed("{left | near}"), "{left | near}");
    // A filter that needs an argument fails without one, and with one that is not a
    // number, not a whole count, or not the one word `strip` knows.
    assert_eq!(printed("{lefts | join}"), "{lefts | join}");
    assert_eq!(printed("{lefts[0] | lt fifty}"), "{lefts[0] | lt fifty}");
    assert_eq!(printed("{balance | round two}"), "{balance | round two}");
    assert_eq!(printed("{balance | strip usd}"), "{balance | strip usd}");
    // A chain fails at the link that cannot read what came before it.
    assert_eq!(
        printed("{lefts | join \",\" | lt 5}"),
        "{lefts | join \",\" | lt 5}"
    );
    // `nan` is not a bound a person writes; compared, it would silently swallow the
    // value. An argument on a filter that takes none is a typo too.
    assert_eq!(printed("{lefts[0] | lt nan}"), "{lefts[0] | lt nan}");
    assert_eq!(printed("{lefts | minimum 5}"), "{lefts | minimum 5}");
    // A precision no line could show: rejected as a typo, never handed to Rust's
    // fixed-precision formatting, which panics past 65535.
    assert_eq!(
        printed("{balance | round 70000}"),
        "{balance | round 70000}"
    );
    assert_eq!(
        printed("{lefts[0] | round 4294967296}"),
        "{lefts[0] | round 4294967296}"
    );
    // An index is digits; `+1` is how nobody writes the first window.
    assert_eq!(printed("{lefts[+1]}"), "{lefts[+1]}");
}

#[test]
fn a_stale_token_written_with_spaces_still_takes_over_the_trailing_mark() {
    // Twelve minutes old against a five-minute TTL. The suffix carries `~` for a
    // template that does not place the token; one that does, however it is spaced,
    // places it exactly once.
    let mut old = codex("codex-main");
    old.observed_at = Some(at("2026-11-12T23:58:00Z"));

    assert_eq!(
        line(
            &[entry("Codex CLI", &old, Some(300))],
            &TabbarConfig::default()
        ),
        "CC 57% ~"
    );
    assert_eq!(
        line(
            &[entry("Codex CLI", &old, Some(300))],
            &format("{lefts[0]} { stale }")
        ),
        "57% ~"
    );
}

#[test]
fn a_filtered_stale_is_an_error_and_the_trailing_mark_stays() {
    // Only a bare `{stale}` takes the mark over. A filtered one fails and keeps its
    // braces, so the suffix must still say the snapshot is old — once, not twice.
    let mut old = codex("codex-main");
    old.observed_at = Some(at("2026-11-12T23:58:00Z"));

    assert_eq!(
        line(
            &[entry("Codex CLI", &old, Some(300))],
            &format("{stale | near}")
        ),
        "{stale | near} ~"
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
    let dollars = wallet("relay", 12.4, "USD");

    assert_eq!(
        line(
            &[entry("Codex CLI", &credits, Some(300))],
            &format("{balance}")
        ),
        "12.5 credits"
    );
    assert_eq!(
        line(&[entry("Relay", &dollars, Some(300))], &format("{balance}")),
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
    unlimited.balances = vec![money(12.4, "USD")];
    assert_eq!(
        line(
            &[entry("AnyRouter", &unlimited, Some(300))],
            &format("{balance}")
        ),
        "$12.40"
    );
}

#[test]
fn a_zero_balance_in_another_currency_leaves_one_amount() {
    // DeepSeek reports USD 0.00 beside the yuan an account holds. Two joined
    // amounts read as two components of one figure; only the money is a balance.
    let mut deepseek = wallet("deepseek", 16.78, "CNY");
    deepseek.balances.insert(0, money(0.0, "USD"));

    for template in ["{balance}", "{meter}"] {
        assert_eq!(
            line(&[entry("DS", &deepseek, Some(300))], &format(template)),
            "¥16.78",
            "{template}"
        );
    }
}

#[test]
fn a_snapshot_without_the_token_value_renders_nothing_not_a_placeholder() {
    let bare = snapshot("codex-bare", Status::Ok, Vec::new());

    assert_eq!(
        line(
            &[entry("Bare", &bare, Some(300))],
            &format("{lefts[0]}|{lefts}|{balance}|{reset}")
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
    let relay = wallet("relay", 64.99, "USD");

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
                entry("Relay", &relay, Some(300))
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
        formats: BTreeMap::from([("GLM".to_string(), "{account} {lefts[0]}".to_string())]),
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
        default_format: "{account} {lefts[0]}".to_string(),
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
        default_format: "{account} {lefts[0]}".to_string(),
        budget_cells: 4,
        ..TabbarConfig::default()
    };
    assert_eq!(line(&[entry("%", &main, Some(300))], &config), "% 57");

    // Same rule for a plan name: only the formatted percentage loses its sign.
    let mut planned = codex("codex-main");
    planned.plan = Some("50% off".to_string());
    let config = TabbarConfig {
        default_format: "{plan} {lefts[0]}".to_string(),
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
fn the_last_rung_reads_the_first_window_that_reports_a_value() {
    // The weekly cycle is reported first; the five-hour one is the adapter's primary.
    // `{lefts[0]}` reads the weekly cycle, so the last rung must read it too: the
    // number cannot change just because the line was squeezed.
    let reversed = snapshot(
        "codex-main",
        Status::Ok,
        vec![
            window("7d", false, 71.0, 29.0),
            window("5h", true, 43.0, 57.0),
        ],
    );

    let config = TabbarConfig {
        default_format: "{account} {provider} {lefts[0]}".to_string(),
        budget_cells: 6,
        ..TabbarConfig::default()
    };

    assert_eq!(
        line(&[entry("AB", &reversed, Some(300))], &config),
        "AB 29%"
    );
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
            &format("{short} {lefts[0]}")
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
    let francs = wallet("relay", 3.5, "CHF");

    assert_eq!(
        line(
            &[entry("Codex CLI", &unknown, Some(300))],
            &format("{balance}")
        ),
        "7"
    );
    assert_eq!(
        line(&[entry("Relay", &francs, Some(300))], &format("{balance}")),
        "3.50 CHF"
    );
}

#[test]
fn a_plan_and_a_wallet_share_one_template_and_empty_tokens_leave_no_gaps() {
    // `{lefts | minimum}` has no answer for an account with no windows, and
    // `{balance}` has none for a plan; each empties and the gaps close behind it.
    let plan = codex("glm-plan");
    let relay = wallet("relay", 64.99, "USD");
    let entries = [
        entry("GLM", &plan, Some(300)),
        entry("Relay", &relay, Some(300)),
    ];
    let config = TabbarConfig {
        default_format: "{short} {lefts | minimum} {balance}".to_string(),
        max_accounts: 2,
        budget_cells: MAX_CELLS,
        ..TabbarConfig::default()
    };

    assert_eq!(line(&entries, &config), "GLM 29% · RE $64.99");
}
