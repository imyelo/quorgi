//! Pure normalisation rules shared by adapters.
//!
//! Nothing here touches the network or the disk. An adapter feeds provider values
//! in and gets the domain model out, so the rules can be tested without a fixture.

use std::collections::HashSet;

use jiff::Timestamp;

use crate::domain::{Balance, Status, Unit, Window, WindowKind};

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
    format_percent_at(value.filter(|value| value.is_finite())?, 1)
}

/// The most decimals a formatter will print. Ten digits past the point would be a
/// number nobody reads, and Rust's fixed-precision formatting panics above 65535 —
/// so the ceiling sits far below the danger, and a template argument past it is
/// rejected as a typo rather than allowed to reach the formatter.
pub const MAX_DECIMALS: usize = 9;

/// A percentage at most `decimals` long, trailing zeros dropped: `57.5` at two
/// decimals prints `57.5%`, and at none prints `58%`. Non-finite input stays absent.
///
/// The rounding is half away from zero, the way a person rounds, and the decimals are
/// a ceiling rather than a promise: `57.50` reads `57.5`, so a template never prints
/// a column of zeros nobody asked for. More than [`MAX_DECIMALS`] is clamped.
pub fn format_percent_at(value: f64, decimals: usize) -> Option<String> {
    if !value.is_finite() {
        return None;
    }

    let decimals = decimals.min(MAX_DECIMALS);
    let factor = 10f64.powi(decimals as i32);
    let rounded = (value * factor).round() / factor;
    // Rounding keeps the sign of zero, and `-0%` is not how anyone reads nothing.
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    let text = format!("{rounded:.*}", decimals);
    let text = trim_fraction(&text);

    Some(format!("{text}%"))
}

/// Drops the zeros a fixed-precision number does not need: `57.50` reads `57.5`, and
/// `57.00` reads `57`. A whole number has no fraction to trim — trimming it would read
/// `100` as `1`, which is a percentage nobody reported.
fn trim_fraction(text: &str) -> &str {
    let Some((whole, fraction)) = text.split_once('.') else {
        return text;
    };

    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole
    } else {
        &text[..whole.len() + 1 + fraction.len()]
    }
}

/// The word a person needs when an account is not plain `ok`. `None` when it is.
pub fn status_marker(status: Status) -> Option<&'static str> {
    match status {
        Status::Ok => None,
        Status::Unauthenticated => Some("auth!"),
        Status::RateLimited => Some("⏳"),
        Status::Unavailable => Some("!"),
        Status::Misconfigured => Some("cfg!"),
        Status::Held => Some("hold!"),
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

/// The share of a recurring window's span still ahead of `now`, as a percentage.
///
/// `None` when there is nothing to measure: an allowance is granted once and has no
/// cycle to be near the end of, a window without a span cannot say how much of it is
/// left, and a window that states no reset has no countdown at all. A reset already
/// behind `now` leaves nothing ahead, never a negative share.
pub fn reset_share_left(window: &Window, now: Timestamp) -> Option<f64> {
    if window.kind != WindowKind::Recurring {
        return None;
    }
    let span = window.duration_secs? as f64;
    if span <= 0.0 {
        return None;
    }
    let ahead = (window.resets_at?.as_second() - now.as_second()).max(0) as f64;
    Some(ahead / span * 100.0)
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
        Unit::Usd { currency } => format_money_at(value, currency, 2, true),
        Unit::Credits => format!("{} credits", plain_number(value)),
        Unit::Tokens => format!("{} tokens", plain_number(value)),
        Unit::Requests => format!("{} requests", plain_number(value)),
        Unit::Searches => format!("{} searches", plain_number(value)),
        Unit::Unknown => plain_number(value),
    }
}

/// The balances a surface prints: the finite ones, minus a zero in a currency when
/// another currency holds money.
///
/// A zero is a real answer when it is all an account has — a wallet spent down still
/// says `¥0.00`, and hiding it would read as unreported. Beside money in another
/// currency it says nothing: `$0.00 · ¥16.78` reads as two components of one figure
/// rather than two wallets, and the only money the person can spend is the positive
/// one. The stored snapshot keeps every balance; this is only what a glance shows.
pub fn visible_balances(balances: &[Balance]) -> Vec<&Balance> {
    let finite: Vec<&Balance> = balances
        .iter()
        .filter(|balance| balance.value.is_finite())
        .collect();

    if finite.iter().any(|balance| balance.value != 0.0) {
        finite
            .into_iter()
            .filter(|balance| balance.value != 0.0)
            .collect()
    } else {
        finite
    }
}

/// One money amount at exactly `decimals` places: its currency's sign in front when
/// `signed` says so, else the bare number. A currency without a sign keeps its code
/// either way, because a stripped `3.50 CHF` would be a number with no unit at all.
///
/// Unlike [`format_percent_at`], the decimals are a promise, not a ceiling: money is
/// read to the cent, so `12.4` prints `12.40` and not `12.4`.
pub fn format_money_at(value: f64, currency: &str, decimals: usize, signed: bool) -> String {
    let decimals = decimals.min(MAX_DECIMALS);
    let text = format!("{value:.*}", decimals);
    match (currency_symbol(currency), signed) {
        (Some(sign), true) => format!("{sign}{text}"),
        (Some(_), false) => text,
        (None, _) => format!("{text} {currency}"),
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
