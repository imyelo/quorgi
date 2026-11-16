//! The one-line tab bar: a template per account, display columns, and a fixed way to
//! shrink. Most accounts share one template; an account that names its own prints what
//! that template asks for, so a plan account can show its cycles beside a prepaid one
//! showing its money.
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
//!
//! One token trades digits for shape: `{bars}` draws each window as a column whose
//! height, not length, is the percentage. It costs one column per window, so an
//! account with a single window and one with three both read truthfully, and the
//! width of the block says how many cycles the provider runs. `{meter}` is that block
//! where an account reports windows and its balance where it reports only money, so one
//! format reads truthfully for a plan and for a prepaid wallet.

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

/// The heights one column can take, lowest first: `▁` fills an eighth of the cell,
/// `█` all of it. A height is eight steps, which is the finest a cell can say.
const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// One account as the renderer sees it. The caller has already chosen which
/// accounts are candidates, in priority order; `snapshot` is `None` when nothing was
/// ever stored for the account, which is not an error and prints nothing.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    /// The account id, which picks the account's own template when it has one.
    pub id: &'a str,
    /// The display name, `{account}`.
    pub label: &'a str,
    /// The provider id, `{provider}`.
    pub provider: &'a str,
    /// The short name the provider states for its own product, if it states one:
    /// `codex` says `CX`, since people write the name a certain way and no rule over
    /// its letters recovers that. It names the product, not the account, so a line
    /// holding two accounts of one provider falls back to their labels (see
    /// [`disambiguate`]).
    pub short: Option<&'a str>,
    pub snapshot: Option<&'a Snapshot>,
    /// The provider's freshness target, used to decide whether the account is stale.
    pub ttl_secs: Option<u64>,
}

/// The whole line, without a trailing newline.
pub fn render(entries: &[Entry<'_>], config: &TabbarConfig, now: Timestamp) -> String {
    let budget = config.budget_cells.min(MAX_CELLS);

    let mut accounts: Vec<Account<'_, '_>> = entries
        .iter()
        .filter_map(|entry| Account::new(entry, config, now))
        .filter(|account| !account.render(Form::Label).is_empty())
        .take(config.max_accounts)
        .collect();

    if accounts.is_empty() {
        return String::new();
    }

    disambiguate(&mut accounts);

    let total = accounts.len();
    let mut count = total;
    let mut form = Form::Label;

    loop {
        let line = joined(&accounts[..count], form, count < total);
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

/// One line where accounts would be, for a tab bar that has nothing else to say.
///
/// A surface with one slot cannot hold a paragraph, so the sentence is cut to the same
/// budget the accounts use and never wrapped: Herdr drops a line longer than its slot
/// whole. A budget of zero asks for no line at all, and gets none — the same silence the
/// configured width gives the accounts.
pub fn notice(text: &str, config: &TabbarConfig) -> String {
    cut(text, config.budget_cells.min(MAX_CELLS))
}

/// Drops a stated short name when the line would print it twice.
///
/// `CX` says Codex, and says nothing about which Codex account: two of them would draw
/// the same three columns. The labels are the only thing that tells those accounts
/// apart, so on a repeated short name they take the line back. One account of a
/// provider keeps the name people write for it.
fn disambiguate(accounts: &mut [Account<'_, '_>]) {
    let mut stated: Vec<&str> = accounts
        .iter()
        .filter_map(|account| account.stated)
        .collect();
    stated.sort_unstable();

    let repeated: Vec<&str> = stated
        .windows(2)
        .filter(|pair| pair[0] == pair[1])
        .map(|pair| pair[0])
        .collect();

    for account in accounts.iter_mut() {
        if account
            .stated
            .is_some_and(|short| repeated.contains(&short))
        {
            account.short = short_name(account.label);
        }
    }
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
struct Account<'a, 'b> {
    snapshot: &'a Snapshot,
    label: &'a str,
    /// The template this account prints, its own when it wrote one, else the default.
    /// It lives in the config, not in the entry, hence its own lifetime.
    format: &'b str,
    short: String,
    /// The short name the provider states for its product, kept so [`disambiguate`] can
    /// fall back to the label when that name would print twice.
    stated: Option<&'a str>,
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

impl<'a, 'b> Account<'a, 'b> {
    fn new(entry: &'a Entry<'a>, config: &'b TabbarConfig, now: Timestamp) -> Option<Self> {
        let snapshot = entry.snapshot?;
        let format = config
            .formats
            .get(entry.id)
            .map_or(config.default_format.as_str(), String::as_str);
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
        if !stale.is_empty() && !format.contains("{stale}") {
            suffix.push(' ');
            suffix.push_str(stale);
        }

        Some(Self {
            snapshot,
            label: entry.label,
            format,
            short: entry
                .short
                .map(str::to_string)
                .unwrap_or_else(|| short_name(entry.label)),
            stated: entry.short,
            provider: entry.provider,
            plan: snapshot.plan.as_deref().map(redact).unwrap_or_default(),
            balances: balances(snapshot),
            reset: reset(snapshot, now),
            stale,
            suffix,
        })
    }

    fn render(&self, form: Form) -> String {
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

        self.finish(substitute(self.format, &tokens))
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
            "primary.bar" => window_bar(primary_window(self.snapshot)),
            "tight.bar" => window_bar(tight_window(self.snapshot)),
            "bars" => self.bars(),
            "meter" => self.meter(),
            "balance" => self.balances.to_string(),
            "reset" => self.reset.to_string(),
            "plan" => self.plan.to_string(),
            "stale" => self.stale.to_string(),
            other => return named_window(self.snapshot, other, self.keep_percent),
        })
    }

    /// One column per window, in the order the provider reported them, with nothing
    /// between them: a separator would cost one cell per window, and the widths
    /// already say how many there are. Two equal neighbours therefore draw as one
    /// wider column, which is the price of the tighter line.
    ///
    /// A window with no finite remaining percentage leaves no column rather than a
    /// gap, so the width never claims a cycle the provider did not report.
    fn bars(&self) -> String {
        self.snapshot
            .windows
            .iter()
            .filter_map(|window| {
                let column = column(window);
                (!column.is_empty()).then_some(column)
            })
            .collect()
    }

    /// What meters this account: its windows as columns when one of them is readable,
    /// its balance when it reports only money.
    ///
    /// A provider that quotes a balance beside a plan quotes what is left of something
    /// the plan does not spend — a `¥0.00` wallet under a subscription says nothing about
    /// the subscription. The windows meter the account wherever a column can be drawn
    /// from them, which is also why a window without a percentage falls through to the
    /// balance: an unreadable meter is not a reading. An account that reports neither
    /// takes the balance's own empty form, so the token still leaves no gap.
    fn meter(&self) -> String {
        let bars = self.bars();
        if bars.is_empty() {
            self.balances.to_string()
        } else {
            bars
        }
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

/// Which part of a window a numeric token asks for.
#[derive(Debug, Clone, Copy)]
enum Field {
    /// The percentage still available.
    Left,
    /// The percentage already spent.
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

/// `{primary.bar}`, `{tight.bar}` and `{win:<id>.bar}`: one window as a column.
fn window_bar(window: Option<&Window>) -> String {
    window.map(column).unwrap_or_default()
}

/// A window's remaining percentage as a column of height, or nothing when the window
/// reports no finite one.
///
/// The level is the nearest eighth. A window with nothing left keeps the lowest
/// column instead of vanishing: a missing column would read as a window that was
/// never reported, and "empty" is an answer worth showing.
fn column(window: &Window) -> String {
    let Some(percent) = window
        .remaining_percent
        .filter(|percent| percent.is_finite())
    else {
        return String::new();
    };

    let level = (percent / 100.0 * LEVELS.len() as f64).round();
    let index = (level as i64).clamp(1, LEVELS.len() as i64) as usize - 1;
    LEVELS[index].to_string()
}

/// `{win:<id>.left}`, `{win:<id>.used}` and `{win:<id>.bar}`.
///
/// An id nobody reports renders empty; a token whose suffix is not one of those three
/// is not a token at all and keeps its braces. The id is everything before the last
/// dot, so an id may itself contain one.
fn named_window(snapshot: &Snapshot, name: &str, keep_percent: bool) -> Option<String> {
    let rest = name.strip_prefix("win:")?;
    let (id, suffix) = rest.rsplit_once('.')?;
    let window = snapshot.windows.iter().find(|window| window.id == id);
    match suffix {
        "left" => Some(window_field(window, Field::Left, keep_percent)),
        "used" => Some(window_field(window, Field::Used, keep_percent)),
        "bar" => Some(window_bar(window)),
        _ => None,
    }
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

/// The widest a short name may be, in display columns.
const SHORT_CELLS: usize = 3;

/// A compact name for a label, at most [`SHORT_CELLS`] columns wide.
///
/// Every label is treated the same way, however many words it has: the casing the
/// person wrote says where a name can be cut. Words split on anything that is not
/// alphanumeric, so a multi-word label keeps their initials (`Codex CLI` becomes `CC`,
/// `OpenCode Go` becomes `OG`). A one-word label is left alone when it is already an
/// abbreviation (`GLM`); one whose capitals mark sub-words keeps their initials
/// (`MiniMax` becomes `MM`, `RelaySample` becomes `RS`); and one with nothing to read
/// keeps its first two letters (`Copilot` becomes `CO`). Without the last two steps a
/// label like `MiniMax` would reach the tab bar in full, which is the label, not its
/// short form. A product whose own name resists those rules states its short name
/// ([`Entry::short`]) and this function is not asked.
fn short_name(label: &str) -> String {
    let words: Vec<&str> = label
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();

    match words.as_slice() {
        [] => label.trim().to_string(),
        [word] => abbreviated(word),
        words => cap(&words.iter().map(|word| letter(word)).collect::<String>()),
    }
}

/// One word on its own: its initials when the casing draws the parts, two letters
/// otherwise, untouched when it is already an abbreviation.
fn abbreviated(word: &str) -> String {
    let segments = camel_segments(word);

    if segments.len() > 1 {
        return cap(&segments
            .iter()
            .take(2)
            .map(|segment| letter(segment))
            .collect::<String>());
    }

    // An all-capitals word no wider than a short name is the person's own
    // abbreviation: `GLM` and `AI` mean what they say, and cutting them again would
    // only lose that meaning.
    let width: usize = word
        .chars()
        .map(|character| character.width().unwrap_or(0))
        .sum();
    if width <= SHORT_CELLS && !word.chars().any(char::is_lowercase) {
        return word.to_string();
    }

    cap(&word
        .chars()
        .take(2)
        .flat_map(char::to_uppercase)
        .collect::<String>())
}

/// A word cut where its casing starts a new part: `MiniMax` splits into `Mini` and
/// `Max`, and an acronym before a word splits too (`HTTPServer` into `HTTP` and
/// `Server`). A run of capitals is one part otherwise, so `GLM` stays whole.
fn camel_segments(word: &str) -> Vec<&str> {
    let characters: Vec<(usize, char)> = word.char_indices().collect();
    let mut segments = Vec::new();
    let mut start = 0;

    for index in 1..characters.len() {
        let (offset, current) = characters[index];
        let previous = characters[index - 1].1;
        let next = characters.get(index + 1).map(|(_, next)| *next);

        let opens_word = previous.is_lowercase() && current.is_uppercase();
        let closes_acronym = previous.is_uppercase()
            && current.is_uppercase()
            && next.is_some_and(char::is_lowercase);

        if opens_word || closes_acronym {
            segments.push(&word[start..offset]);
            start = offset;
        }
    }

    if !word.is_empty() {
        segments.push(&word[start..]);
    }

    segments
}

/// The first character of a word, uppercased.
fn letter(word: &str) -> String {
    let mut out = String::new();
    if let Some(character) = word.chars().next() {
        out.extend(character.to_uppercase());
    }
    out
}

/// The text cut to [`SHORT_CELLS`] display columns, never splitting a wide character.
fn cap(text: &str) -> String {
    let mut out = String::new();
    let mut used = 0;

    for character in text.chars() {
        let width = character.width().unwrap_or(0);
        if used + width > SHORT_CELLS {
            break;
        }
        out.push(character);
        used += width;
    }

    out
}

fn joined(accounts: &[Account<'_, '_>], form: Form, dropped: bool) -> String {
    let mut line = accounts
        .iter()
        .map(|account| account.render(form))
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
