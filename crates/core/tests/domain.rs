//! Domain normalisation, exercised without a fixture, network or disk.
//!
//! Each case feeds provider-shaped values in and asserts the values a snapshot
//! would carry out.

use quorgi_core::domain::{Amount, Unit, WindowKind};
use quorgi_core::normalise::{
    duration_id, format_countdown, format_percent_at, percentages, timestamp_from_epoch,
    unit_from_label, window_id, window_kind, window_name,
};

// DOM-01
#[test]
fn a_duration_gives_a_window_its_id_and_default_name() {
    let duration_secs = 18_000u64;
    let id = window_id(None, Some(duration_secs), None);

    assert_eq!(id, "5h");
    assert_eq!(duration_id(duration_secs), id);
    assert_eq!(window_name(None, &id), "5h");
}

// DOM-02
#[test]
fn duration_ids_use_days_hours_or_seconds_without_rounding() {
    assert_eq!(duration_id(604_800), "7d");
    assert_eq!(duration_id(86_400), "1d");
    assert_eq!(duration_id(3_600), "1h");
}

// DOM-03
#[test]
fn a_non_whole_hour_stays_in_seconds() {
    assert_eq!(duration_id(5_400), "5400s");
}

// DOM-04
#[test]
fn a_provider_key_wins_over_the_derived_id() {
    assert_eq!(window_id(Some("weekly"), Some(604_800), None), "weekly");
    assert_eq!(duration_id(604_800), "7d");
}

// DOM-05
#[test]
fn without_key_or_duration_the_name_becomes_the_id() {
    let id = window_id(None, None, Some("Monthly limit"));

    assert_eq!(id, "monthly-limit");
    assert_eq!(window_name(Some("Monthly limit"), &id), "Monthly limit");
}

// DOM-06
#[test]
fn used_and_limit_derive_both_percentages() {
    let (used, remaining) = percentages(None, Some(50.0), Some(200.0));

    assert_eq!(used, Some(25.0));
    assert_eq!(remaining, Some(75.0));
}

// DOM-07
#[test]
fn a_given_used_percent_derives_the_remaining_percent() {
    let (used, remaining) = percentages(Some(42.0), None, None);

    assert_eq!(used, Some(42.0));
    assert_eq!(remaining, Some(58.0));
}

// DOM-08
#[test]
fn percentages_outside_the_range_are_clamped() {
    assert_eq!(
        percentages(Some(112.0), None, None),
        (Some(100.0), Some(0.0))
    );
    assert_eq!(
        percentages(Some(-3.0), None, None),
        (Some(0.0), Some(100.0))
    );
}

// DOM-09
#[test]
fn missing_percentage_and_amounts_stay_absent() {
    assert_eq!(percentages(None, None, None), (None, None));
}

// DOM-10
#[test]
fn a_zero_limit_does_not_divide() {
    assert_eq!(percentages(None, Some(0.0), Some(0.0)), (None, None));
}

// DOM-11
#[test]
fn amounts_keep_their_unit_or_fall_back_to_unknown() {
    let credits = Amount {
        value: 12.5,
        unit: unit_from_label("credits"),
    };
    assert_eq!(credits.unit, Unit::Credits);
    assert_eq!(
        serde_json::to_value(&credits).expect("amount json"),
        serde_json::json!({"value": 12.5, "unit": "credits"})
    );

    let dollars = Amount {
        value: 3.0,
        unit: unit_from_label("usd"),
    };
    assert_eq!(
        serde_json::to_value(&dollars).expect("amount json"),
        serde_json::json!({"value": 3.0, "unit": {"usd": "USD"}})
    );

    let gems = Amount {
        value: 7.0,
        unit: unit_from_label("gems"),
    };
    assert_eq!(gems.value, 7.0);
    assert_eq!(gems.unit, Unit::Unknown);
    assert_eq!(
        serde_json::to_value(&gems).expect("amount json"),
        serde_json::json!({"value": 7.0, "unit": "unknown"})
    );
}

// DOM-12
#[test]
fn countdowns_use_the_largest_one_or_two_units() {
    assert_eq!(format_countdown(90), "1m30s");
    assert_eq!(format_countdown(3_900), "1h5m");
    assert_eq!(format_countdown(90_000), "1d1h");
    assert_eq!(format_countdown(-30), "now");
}

// DOM-12b
#[test]
fn a_percentage_rounded_to_whole_points_keeps_every_digit() {
    // Trimming the fraction of a whole number used to read `100%` as `1%`: there is no
    // dot to stop the trim, so the zeros that are the number must stay.
    assert_eq!(format_percent_at(100.0, 0).as_deref(), Some("100%"));
    assert_eq!(format_percent_at(50.0, 0).as_deref(), Some("50%"));
    assert_eq!(format_percent_at(0.0, 0).as_deref(), Some("0%"));
    assert_eq!(format_percent_at(57.5, 0).as_deref(), Some("58%"));
    assert_eq!(format_percent_at(57.25, 1).as_deref(), Some("57.3%"));
}

// DOM-13
#[test]
fn epochs_serialise_as_utc_seconds() {
    let timestamp = timestamp_from_epoch(1_794_528_000).expect("timestamp");

    assert_eq!(
        serde_json::to_string(&timestamp).expect("timestamp json"),
        "\"2026-11-13T00:00:00Z\""
    );
}

// DOM-14
#[test]
fn a_window_with_start_and_expiry_is_an_allowance() {
    let start = timestamp_from_epoch(1_794_528_000).expect("timestamp");
    let expiry = timestamp_from_epoch(1_794_614_400).expect("timestamp");

    assert_eq!(window_kind(None, None), WindowKind::Recurring);
    assert_eq!(
        window_kind(Some(start), Some(expiry)),
        WindowKind::Allowance
    );
    assert_eq!(window_kind(Some(start), None), WindowKind::Recurring);
}

// DOM-15
#[test]
fn no_combination_produces_nan_or_an_unbounded_percentage() {
    let used_percentages = [
        f64::NEG_INFINITY,
        -1_000.0,
        -0.5,
        0.0,
        1_000.0,
        f64::INFINITY,
    ];
    let used_values = [f64::NEG_INFINITY, -5.0, 0.0, 10.0, f64::INFINITY];
    let limits = [0.0, -1.0, 1.0, 1.0e308, f64::INFINITY];

    for used_percent in used_percentages {
        for used in used_values {
            for limit in limits {
                let (used, remaining) = percentages(Some(used_percent), Some(used), Some(limit));

                for value in [used, remaining].into_iter().flatten() {
                    assert!(value.is_finite(), "finite: {value}");
                    assert!((0.0..=100.0).contains(&value), "range: {value}");
                }
            }
        }
    }
}

// C30: an adapter that marks no primary window must not leave the default tab-bar
// format empty, so the shortest recurring window is promoted.
#[test]
fn a_window_list_without_a_primary_promotes_the_shortest_one() {
    use quorgi_core::domain::Window;
    use quorgi_core::normalise::ensure_primary;

    fn window(id: &str, duration_secs: Option<u64>) -> Window {
        Window {
            id: id.to_owned(),
            name: id.to_owned(),
            primary: false,
            kind: WindowKind::Recurring,
            duration_secs,
            anchor: None,
            starts_at: None,
            resets_at: None,
            expires_at: None,
            used: None,
            limit: None,
            remaining: None,
            used_percent: None,
            remaining_percent: None,
        }
    }

    let mut windows = vec![
        window("monthly", Some(2_592_000)),
        window("5h", Some(18_000)),
    ];
    ensure_primary(&mut windows);
    assert_eq!(
        windows.iter().position(|w| w.primary),
        Some(1),
        "shortest recurring window wins"
    );

    let mut marked = vec![
        window("monthly", Some(2_592_000)),
        window("5h", Some(18_000)),
    ];
    marked[0].primary = true;
    ensure_primary(&mut marked);
    assert_eq!(
        marked.iter().filter(|w| w.primary).count(),
        1,
        "an existing mark stands"
    );

    let mut undated = vec![window("rolling", None), window("weekly", None)];
    ensure_primary(&mut undated);
    assert!(undated[0].primary, "no durations means provider order");

    let mut empty: Vec<Window> = Vec::new();
    ensure_primary(&mut empty);
}
