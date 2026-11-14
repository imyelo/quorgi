//! Pure normalisation rules shared by adapters.
//!
//! Nothing here touches the network or the disk. An adapter feeds provider values
//! in and gets the domain model out, so the rules can be tested without a fixture.

use std::collections::HashSet;

use jiff::Timestamp;

use crate::domain::{Status, Unit, Window, WindowKind};

/// A window id derived from its duration: `604800` to `7d`, `5400` to `5400s`.
///
/// The rule is the one in the model: whole days, else whole hours, else seconds.
/// Nothing is rounded to a friendlier unit, because `5400s` is not `2h`.
pub fn duration_id(duration_secs: u64) -> String {
    if duration_secs == 0 {
        return "0s".to_string();
    }
    if duration_secs.is_multiple_of(86_400) {
        format!("{}d", duration_secs / 86_400)
    } else if duration_secs.is_multiple_of(3_600) {
        format!("{}h", duration_secs / 3_600)
    } else {
        format!("{duration_secs}s")
    }
}

/// A lower-kebab-case slug, used when a provider gives a display name but no key.
pub fn slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut separator = false;

    for character in text.chars() {
        if character.is_alphanumeric() {
            for lower in character.to_lowercase() {
                out.push(lower);
            }
            separator = false;
        } else if !out.is_empty() && !separator {
            out.push('-');
            separator = true;
        }
    }

    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// The stable id of a window: provider key first, then duration, then name slug.
pub fn window_id(key: Option<&str>, duration_secs: Option<u64>, name: Option<&str>) -> String {
    if let Some(key) = key.map(str::trim).filter(|key| !key.is_empty()) {
        return key.to_string();
    }
    if let Some(duration_secs) = duration_secs {
        return duration_id(duration_secs);
    }
    name.map(slug)
        .filter(|slug| !slug.is_empty())
        .unwrap_or_else(|| "window".to_string())
}

/// The display name: the provider's own name, else the id.
pub fn window_name(name: Option<&str>, id: &str) -> String {
    name.map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| id.to_string())
}

/// Makes `base` unique within one account, appending `-2`, `-3`, ... on collision.
pub fn dedupe_id(base: String, used: &mut HashSet<String>) -> String {
    if used.insert(base.clone()) {
        return base;
    }

    let mut suffix = 2;
    loop {
        let candidate = format!("{base}-{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Used and remaining percentages, each either absent or clamped to 0–100.
///
/// A provider percentage wins. Without one the value is derived from used/limit,
/// but only from a positive limit. Every path rejects non-finite input, so no
/// caller can receive a NaN or an infinity.
pub fn percentages(
    used_percent: Option<f64>,
    used: Option<f64>,
    limit: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    let given = used_percent
        .filter(|percent| percent.is_finite())
        .map(|percent| percent.clamp(0.0, 100.0));

    let derived = match (
        used.filter(|value| value.is_finite()),
        limit.filter(|value| value.is_finite()),
    ) {
        (Some(used), Some(limit)) if limit > 0.0 => Some((used / limit * 100.0).clamp(0.0, 100.0)),
        _ => None,
    };

    let used_percent = given.or(derived);
    let remaining_percent = used_percent.map(|percent| (100.0 - percent).clamp(0.0, 100.0));

    (used_percent, remaining_percent)
}

/// The unit a provider label means. An unknown label keeps the value, not the label.
pub fn unit_from_label(label: &str) -> Unit {
    let label = label.trim().to_ascii_lowercase();

    if let Some(currency) = label.strip_prefix("usd:") {
        return Unit::Usd {
            currency: currency.to_ascii_uppercase(),
        };
    }

    match label.as_str() {
        "credits" | "credit" => Unit::Credits,
        "tokens" | "token" => Unit::Tokens,
        "requests" | "request" => Unit::Requests,
        "searches" | "search" => Unit::Searches,
        "usd" => Unit::Usd {
            currency: "USD".to_string(),
        },
        _ => Unit::Unknown,
    }
}

/// A window with both a start and an expiry is an allowance; everything else recurs.
pub fn window_kind(starts_at: Option<Timestamp>, expires_at: Option<Timestamp>) -> WindowKind {
    if starts_at.is_some() && expires_at.is_some() {
        WindowKind::Allowance
    } else {
        WindowKind::Recurring
    }
}

/// A percentage as a person reads it: `58%`, or `57.5%` when the provider is not
/// whole, rounded to one decimal place so a long float does not become a long column.
///
/// Absent and non-finite input stays absent; nothing here invents a zero.
pub fn format_percent(value: Option<f64>) -> Option<String> {
    let value = value.filter(|value| value.is_finite())?;
    let rounded = (value * 10.0).round() / 10.0;

    Some(if rounded.fract() == 0.0 {
        format!("{}%", rounded as i64)
    } else {
        format!("{rounded:.1}%")
    })
}

/// The word a person needs when an account is not plain `ok`. `None` when it is.
pub fn status_marker(status: Status) -> Option<&'static str> {
    match status {
        Status::Ok => None,
        Status::Unauthenticated => Some("auth!"),
        Status::RateLimited => Some("⏳"),
        Status::Unavailable => Some("!"),
        Status::Misconfigured => Some("cfg!"),
    }
}

/// A reset countdown in the shape the human format uses: `42s`, `5m12s`, `2h5m`,
/// `3d4h`. Above a minute the next smaller unit is always shown, including a zero
/// (`1h0m`), so the column does not jump between one and two units.
pub fn format_countdown(seconds: i64) -> String {
    if seconds <= 0 {
        return "now".to_string();
    }

    let days = seconds / 86_400;
    let hours = seconds % 86_400 / 3_600;
    let minutes = seconds % 3_600 / 60;
    let rest = seconds % 60;

    if days > 0 {
        format!("{days}d{hours}h")
    } else if hours > 0 {
        format!("{hours}h{minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m{rest}s")
    } else {
        format!("{rest}s")
    }
}

/// An epoch second as a UTC timestamp. Out-of-range input is absent, never an error.
pub fn timestamp_from_epoch(seconds: i64) -> Option<Timestamp> {
    Timestamp::from_second(seconds).ok()
}

/// Staleness in a shape a person reads at a glance: the largest whole unit only, so
/// twelve minutes of age reads `12m` and not `12m3s`.
pub fn format_age(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds >= 86_400 {
        format!("{}d", seconds / 86_400)
    } else if seconds >= 3_600 {
        format!("{}h", seconds / 3_600)
    } else if seconds >= 60 {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

/// The sign of the currencies one is likely to meet; anything else keeps its code.
pub fn currency_symbol(currency: &str) -> Option<&'static str> {
    match currency {
        "USD" => Some("$"),
        "CNY" | "JPY" => Some("¥"),
        "EUR" => Some("€"),
        "GBP" => Some("£"),
        _ => None,
    }
}

/// A number with at most two decimals, and no trailing `.0`.
pub fn plain_number(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded.fract() == 0.0 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded}")
    }
}

/// One quantity with the sign its currency has, or the word for its unit.
///
/// A currency is a unit (C11), so it prints with its own sign; an unknown unit keeps
/// the number and nothing else, because naming it would be a guess.
pub fn format_amount(value: f64, unit: &Unit) -> String {
    match unit {
        Unit::Usd { currency } => match currency_symbol(currency) {
            Some(symbol) => format!("{symbol}{value:.2}"),
            None => format!("{value:.2} {currency}"),
        },
        Unit::Credits => format!("{} credits", plain_number(value)),
        Unit::Tokens => format!("{} tokens", plain_number(value)),
        Unit::Requests => format!("{} requests", plain_number(value)),
        Unit::Searches => format!("{} searches", plain_number(value)),
        Unit::Unknown => plain_number(value),
    }
}

/// Guarantees exactly one primary window when every adapter marked none.
///
/// C3 lets an adapter designate the account's representative window; C30 lets it
/// decline, because a provider that never says must not leave the default tab-bar
/// format empty. The most constraining recurring window wins: shortest known duration,
/// then provider order.
pub fn ensure_primary(windows: &mut [Window]) {
    if windows.is_empty() || windows.iter().any(|window| window.primary) {
        return;
    }

    let shortest = windows
        .iter()
        .enumerate()
        .filter_map(|(index, window)| window.duration_secs.map(|duration| (duration, index)))
        .min_by_key(|(duration, index)| (*duration, *index))
        .map(|(_, index)| index)
        .unwrap_or(0);

    windows[shortest].primary = true;
}
