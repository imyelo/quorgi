//! Property tests for the normalisation invariants (PRD §4.12).
//!
//! These do not replace the concrete cases: they check that no input can produce a
//! value the contract forbids — a NaN, an out-of-range percentage, an empty id or a
//! timestamp that changes shape through the wire format.

use jiff::Timestamp;
use proptest::prelude::*;
use quorgi_core::normalise::{duration_id, percentages, timestamp_from_epoch};

/// Numbers a provider could send, including the non-finite ones the contract
/// explicitly forbids from surviving. `any::<f64>()` alone is finite only.
fn provider_number() -> impl Strategy<Value = Option<f64>> {
    prop_oneof![
        Just(None),
        any::<f64>().prop_map(Some),
        Just(Some(f64::NAN)),
        Just(Some(f64::INFINITY)),
        Just(Some(f64::NEG_INFINITY)),
    ]
}

proptest! {
    /// DOM-15: every percentage is either absent or finite and within 0–100.
    #[test]
    fn percentages_are_always_absent_or_in_range(
        used_percent in provider_number(),
        used in provider_number(),
        limit in provider_number(),
    ) {
        let (used_out, remaining_out) = percentages(used_percent, used, limit);

        for value in [used_out, remaining_out].into_iter().flatten() {
            prop_assert!(value.is_finite(), "non-finite percentage: {}", value);
            prop_assert!(
                (0.0..=100.0).contains(&value),
                "out of range: {}",
                value
            );
        }
    }

    /// A derived pair is complementary: when both sides exist they sum to 100.
    #[test]
    fn a_percentage_pair_sums_to_one_hundred(
        used_percent in provider_number(),
        used in provider_number(),
        limit in provider_number(),
    ) {
        if let (Some(used_out), Some(remaining_out)) = percentages(used_percent, used, limit) {
            prop_assert!(
                (used_out + remaining_out - 100.0).abs() < 1e-9,
                "{} + {} != 100",
                used_out,
                remaining_out
            );
        }
    }

    /// DOM-02/03: a duration always names a window, whatever the number.
    #[test]
    fn a_duration_never_yields_an_empty_id(seconds in any::<u64>()) {
        let id = duration_id(seconds);
        prop_assert!(!id.is_empty(), "empty id for {}", seconds);
        prop_assert!(id.trim() == id, "padded id for {}", seconds);
    }

    /// DOM-13: a timestamp that survives the epoch conversion also survives the wire
    /// format unchanged, in both directions.
    #[test]
    fn a_timestamp_round_trips_through_the_wire_format(seconds in any::<i64>()) {
        let Some(timestamp) = timestamp_from_epoch(seconds) else {
            // Out of range is a documented absent value, not a failure.
            return Ok(());
        };

        let wire = serde_json::to_string(&timestamp).expect("serialise timestamp");
        let parsed: Timestamp = serde_json::from_str(&wire).expect("parse timestamp");
        prop_assert_eq!(parsed, timestamp);

        let text = timestamp.to_string();
        let reparsed: Timestamp = text.parse().expect("parse the printed timestamp");
        prop_assert_eq!(reparsed, timestamp);
    }
}
