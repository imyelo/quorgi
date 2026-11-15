//! The one-line tab bar: a template, display columns, and a fixed way to shrink.
//!
//! This module is pure formatting. It reads snapshots it is handed, never the disk,
//! never a credential and never a socket, and it prints the same bytes whatever the
//! terminal is: Herdr neither truncates nor measures for us, so the line has to fit
//! on its own.
//!
//! Width is counted in display columns ([`unicode_width`]), not characters. Over the
//! budget the line degrades in one fixed order: labels become short names, then the
//! percent signs go, then the lowest-priority accounts are dropped behind `…`, then
//! only the short name and the remaining percentage survive, and finally the result
//! is cut to the budget. Nothing else is ever invented — an account without a
//! snapshot is skipped, an unknown window id renders empty, an unknown token is left
//! exactly as it was written.

use jiff::Timestamp;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::config::TabbarConfig;
use crate::domain::{Snapshot, Window};
use crate::freshness::Freshness;
use crate::normalise::{self, format_countdown, format_percent, status_marker};
use crate::redact::redact;

/// The hard ceiling, whatever `budget_cells` says: Herdr drops a longer line whole.
pub const MAX_CELLS: usize = 80;

/// What separates two accounts. The host uses the same string between entries.
const SEPARATOR: &str = " · ";

/// Shown in place of accounts that did not fit.
const ELLIPSIS: char = '…';

/// One account as the renderer sees it. The caller has already chosen which
/// accounts are candidates, in priority order; `snapshot` is `None` when nothing was
/// ever stored for the account, which is not an error and prints nothing.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    /// The display name, `{account}`.
    pub label: &'a str,
    /// The provider id, `{provider}`.
    pub provider: &'a str,
    pub snapshot: Option<&'a Snapshot>,
    /// The provider's freshness target, used to decide whether the account is stale.
    pub ttl_secs: Option<u64>,
}

/// The whole line, without a trailing newline.
pub fn render(entries: &[Entry<'_>], config: &TabbarConfig, now: Timestamp) -> String {
    let budget = config.budget_cells.min(MAX_CELLS);
    let format = config.format.as_str();

    let accounts: Vec<Account<'_>> = entries
        .iter()
        .filter_map(|entry| Account::new(entry, config, now))
        .filter(|account| !account.render(Form::Label, format).is_empty())
        .take(config.max_accounts)
        .collect();

    if accounts.is_empty() {
        return String::new();
    }

    let total = accounts.len();
    let mut count = total;
    let mut form = Form::Label;

    loop {
        let line = joined(&accounts[..count], form, format, count < total);
        if column_width(&line) <= budget {
            return line;
        }

        match form.next() {
            Some(next) => form = next,
            None if count > 1 => count -= 1,
            None => break,
        }
    }

    cut(&accounts[0].minimal(), budget)
}

/// How much of the label survives. The ladder walks these in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// The configured template, with `{account}` as the full label.
    Label,
    /// The configured template, with `{account}` reduced to the short name.
    Short,
    /// The short form with the percent sign suppressed where percentages are printed.
    NoPercent,
}

impl Form {
    fn next(self) -> Option<Self> {
        match self {
            Self::Label => Some(Self::Short),
            Self::Short => Some(Self::NoPercent),
            Self::NoPercent => None,
        }
    }

    /// Whether a formatted percentage keeps its `%`. Only the sign the formatter adds
    /// is dropped; a `%` a label or plan happens to contain is text, not a unit.
    fn keeps_percent(self) -> bool {
        self != Self::NoPercent
    }
}

/// One account's precomputed values, so the template can be rendered several times
/// without touching the snapshot's arithmetic again.
struct Account<'a> {
    snapshot: &'a Snapshot,
    label: &'a str,
    short: String,
    provider: &'a str,
    plan: String,
    balances: String,
    reset: String,
    /// `~` when the snapshot is stale and `show_stale` allows it, else empty.
    stale: &'static str,
    /// Status marker and trailing stale mark, with their leading space. Empty when
    /// the account is fine.
    suffix: String,
}

impl<'a> Account<'a> {
    fn new(entry: &'a Entry<'a>, config: &TabbarConfig, now: Timestamp) -> Option<Self> {
        let snapshot = entry.snapshot?;
        let freshness = Freshness::measure(snapshot.observed_at, now, entry.ttl_secs);

        let stale = if freshness.stale && config.show_stale {
            "~"
        } else {
            ""
        };

        let mut suffix = String::new();
        if let Some(marker) = status_marker(snapshot.status) {
            suffix.push(' ');
            suffix.push_str(marker);
        }
        // The token is the template's own placement; the suffix is the default one.
        // A template that places `{stale}` itself must not get a second mark.
        if !stale.is_empty() && !config.format.contains("{stale}") {
            suffix.push(' ');
            suffix.push_str(stale);
        }

        Some(Self {
            snapshot,
            label: entry.label,
            short: short_name(entry.label),
            provider: entry.provider,
            plan: snapshot.plan.as_deref().map(redact).unwrap_or_default(),
            balances: balances(snapshot),
            reset: reset(snapshot, now),
            stale,
            suffix,
        })
    }

    fn render(&self, form: Form, format: &str) -> String {
        let account = match form {
            Form::Label => self.label,
            Form::Short | Form::NoPercent => self.short.as_str(),
        };
        let tokens = Tokens {
            account,
            short: &self.short,
            provider: self.provider,
            plan: &self.plan,
            balances: &self.balances,
            reset: &self.reset,
            stale: self.stale,
            snapshot: self.snapshot,
            keep_percent: form.keeps_percent(),
        };

        self.finish(substitute(format, &tokens))
    }

    /// The last rung: the short name, the remaining percentage, the markers. No
    /// template, because by now the template's own shape is what does not fit.
    fn minimal(&self) -> String {
        let left = window_field(primary_window(self.snapshot), Field::Left, true);
        let mut text = self.short.clone();
        if !left.is_empty() {
            text.push(' ');
            text.push_str(&left);
        }

        self.finish(text)
    }

    fn finish(&self, text: String) -> String {
        // A template may name tokens an account has no value for: `{short} {primary.left}
        // {balance}` is written once and has to read well for a quota, for a prepaid
        // balance, and for both. Each empty token leaves its space behind, so the gaps
        // are closed here rather than in every template.
        let mut text = collapse_spaces(&text);
        text.truncate(text.trim_end().len());
        text.push_str(&self.suffix);
        text.trim().to_string()
    }
}

/// The text with every run of spaces reduced to one. A label with a deliberate gap is
/// rare and would only cost a cell; a template with one token missing is the norm.
fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut after_space = false;

    for character in text.chars() {
        if character == ' ' {
            if after_space {
                continue;
            }
            after_space = true;
        } else {
            after_space = false;
        }
        out.push(character);
    }

    out
}

/// The values a template token can resolve to.
struct Tokens<'a> {
    account: &'a str,
    short: &'a str,
    provider: &'a str,
    plan: &'a str,
    balances: &'a str,
    reset: &'a str,
    stale: &'a str,
    snapshot: &'a Snapshot,
    /// Whether a percentage token keeps its `%`; false on the last rung that has room.
    keep_percent: bool,
}

impl Tokens<'_> {
    /// `None` means "not a token this build knows", which keeps its braces.
    fn value(&self, name: &str) -> Option<String> {
        Some(match name {
            "account" => self.account.to_string(),
            "short" => self.short.to_string(),
            "provider" => self.provider.to_string(),
            "primary.left" => window_field(
                primary_window(self.snapshot),
                Field::Left,
                self.keep_percent,
            ),
            "primary.used" => window_field(
                primary_window(self.snapshot),
                Field::Used,
                self.keep_percent,
            ),
            "tight.left" => {
                window_field(tight_window(self.snapshot), Field::Left, self.keep_percent)
            }
            "balance" => self.balances.to_string(),
            "reset" => self.reset.to_string(),
            "plan" => self.plan.to_string(),
            "stale" => self.stale.to_string(),
            other => return named_window(self.snapshot, other, self.keep_percent),
        })
    }
}

/// Fills `{token}` placeholders, leaving anything unknown exactly as written.
fn substitute(format: &str, tokens: &Tokens<'_>) -> String {
    let mut out = String::with_capacity(format.len() + 16);
    let mut rest = format;

    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];

        // An unclosed brace is text, not a token.
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };

        let name = &after[..close];
        match tokens.value(name) {
            Some(value) => out.push_str(&value),
            None => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }

    out.push_str(rest);
    out
}

/// Which side of a window a token asks for.
#[derive(Debug, Clone, Copy)]
enum Field {
    Left,
    Used,
}

fn window_field(window: Option<&Window>, field: Field, keep_percent: bool) -> String {
    let Some(window) = window else {
        return String::new();
    };

    let value = match field {
        Field::Left => window.remaining_percent,
        Field::Used => window.used_percent,
    };

    let formatted = format_percent(value).unwrap_or_default();
    if keep_percent {
        formatted
    } else {
        formatted.trim_end_matches('%').to_string()
    }
}

/// `{win:<id>.left}` and `{win:<id>.used}`.
///
/// An id nobody reports renders empty; a token whose suffix is not `left` or `used`
/// is not a token at all and keeps its braces. The id is everything before the last
/// dot, so an id may itself contain one.
fn named_window(snapshot: &Snapshot, name: &str, keep_percent: bool) -> Option<String> {
    let rest = name.strip_prefix("win:")?;
    let (id, suffix) = rest.rsplit_once('.')?;
    let field = match suffix {
        "left" => Field::Left,
        "used" => Field::Used,
        _ => return None,
    };

    let window = snapshot.windows.iter().find(|window| window.id == id);
    Some(window_field(window, field, keep_percent))
}

fn primary_window(snapshot: &Snapshot) -> Option<&Window> {
    snapshot.windows.iter().find(|window| window.primary)
}

/// The window with the least left, which is the one worth the columns.
fn tight_window(snapshot: &Snapshot) -> Option<&Window> {
    snapshot
        .windows
        .iter()
        .filter(|window| window.remaining_percent.is_some_and(f64::is_finite))
        .min_by(|left, right| {
            let left = left.remaining_percent.unwrap_or(f64::MAX);
            let right = right.remaining_percent.unwrap_or(f64::MAX);
            left.partial_cmp(&right)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// The countdown to the first window that resets, if any window says when.
fn reset(snapshot: &Snapshot, now: Timestamp) -> String {
    match snapshot
        .windows
        .iter()
        .filter_map(|window| window.resets_at)
        .min()
    {
        Some(at) => format_countdown(at.as_second() - now.as_second()),
        None => String::new(),
    }
}

/// The balances in the units the provider stated, one per currency, joined in the
/// order the provider gave them. A currency is a unit, so it prints with its own sign;
/// an unknown unit keeps the number and nothing else. An uncapped account with no
/// finite balance prints that fact instead of an empty token: "no upper bound" is the
/// answer, and a blank would read as missing data.
fn balances(snapshot: &Snapshot) -> String {
    let balances: Vec<String> = snapshot
        .balances
        .iter()
        .filter(|balance| balance.value.is_finite())
        .map(|balance| normalise::format_amount(balance.value, &balance.unit))
        .collect();

    if balances.is_empty() && snapshot.unlimited {
        return "unlimited".to_string();
    }

    balances.join(" · ")
}

/// A compact name for a label: the initials of a multi-word label, the word itself
/// when there is only one. `Codex CLI` becomes `CC`, `GLM` stays `GLM`.
fn short_name(label: &str) -> String {
    let mut words = label
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let Some(first) = words.next() else {
        return label.trim().to_string();
    };

    let mut short = String::new();
    initial(&mut short, first);
    let mut multi_word = false;
    for word in words {
        multi_word = true;
        initial(&mut short, word);
    }

    if multi_word { short } else { first.to_string() }
}

fn initial(out: &mut String, word: &str) {
    if let Some(character) = word.chars().next() {
        out.extend(character.to_uppercase());
    }
}

fn joined(accounts: &[Account<'_>], form: Form, format: &str, dropped: bool) -> String {
    let mut line = accounts
        .iter()
        .map(|account| account.render(form, format))
        .collect::<Vec<_>>()
        .join(SEPARATOR);

    if dropped {
        line.push_str(SEPARATOR);
        line.push(ELLIPSIS);
    }

    line
}

fn column_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// The display columns `text` occupies, in the same units [`render`] budgets.
pub fn display_width(text: &str) -> usize {
    column_width(text)
}

/// The final guarantee: never wider than the budget, in display columns.
///
/// Only a legal line can reach here, so only a pathological short name — one wider
/// than the whole budget by itself — is ever cut. The cut never splits a wide
/// character and always leaves room for the ellipsis that says it happened.
fn cut(text: &str, budget: usize) -> String {
    if column_width(text) <= budget {
        return text.to_string();
    }

    let mut out = String::new();
    let mut used = 0;
    for character in text.chars() {
        let width = character.width().unwrap_or(0);
        if used + width + 1 > budget {
            break;
        }
        out.push(character);
        used += width;
    }

    if budget > 0 {
        out.push(ELLIPSIS);
    }

    out
}
