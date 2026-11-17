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
//! snapshot is skipped, a token whose account has no value prints nothing, and an
//! unknown token or an impossible filter is left exactly as it was written, braces
//! and all.
//!
//! The windows of one account are one vocabulary: `{lefts}` is every window's
//! remaining percentage in the order the provider reported them, `{lefts[0]}` is the
//! first of them, and `{useds}` is the same for what was spent. An index counts the
//! windows that report a value — a window without a reading leaves no item, exactly
//! as it leaves no column in `{bars}`. One token trades digits for shape: `{bars}`
//! draws each window as a column whose height, not length, is the percentage, and
//! `{meter}` is that block where an account reports windows and its balance where it
//! reports only money, so one format reads truthfully for a plan and for a prepaid
//! wallet.
//!
//! A token answers with a value, not with text: a percentage, a countdown in
//! seconds, a balance in its currency. Filters read that value, and the text is
//! chosen once at the end — so `{lefts | minimum | lte 40}` is the smallest remaining
//! percentage, printed while it is under forty points, and `{left | lte 300}` is the
//! countdown only while the nearest reset is five minutes away. A filter that cannot
//! read what it is given — `join` on a lone number, a comparison on a plan name — is
//! a typo, and keeps its braces like any unknown word.

use jiff::Timestamp;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::config::TabbarConfig;
use crate::domain::{self, Snapshot, Window};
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
    /// The clock `{left}` is measured against.
    now: Timestamp,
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
        // A template that places `{stale}` itself must not get a second mark. The
        // check reads the template the way `substitute` does, so spacing inside the
        // braces does not quietly produce two marks.
        if !stale.is_empty() && !places_stale(format) {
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
            now,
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
            stale: self.stale,
            snapshot: self.snapshot,
            now: self.now,
            keep_percent: form.keeps_percent(),
        };

        self.finish(substitute(self.format, &tokens))
    }

    /// The last rung: the short name, the remaining percentage, the markers. No
    /// template, because by now the template's own shape is what does not fit.
    ///
    /// The window read here is the first that reports a remaining percentage — the
    /// same family rule `{lefts[0]}` uses. Reading the adapter's primary window instead
    /// would change the number at the moment the line is squeezed to this rung, for a
    /// provider that reports its shortest cycle second.
    fn minimal(&self) -> String {
        let left = self
            .snapshot
            .windows
            .iter()
            .filter_map(|window| window.remaining_percent.filter(|value| value.is_finite()))
            .next()
            .and_then(|value| format_percent(Some(value)))
            .unwrap_or_default();
        let mut text = self.short.clone();
        if !left.is_empty() {
            text.push(' ');
            text.push_str(&left);
        }

        self.finish(text)
    }

    fn finish(&self, text: String) -> String {
        // A template may name tokens an account has no value for: `{short} {lefts[0]}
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

/// The unit a number is measured in, kept beside the number so a filter compares like
/// with like: `lte 40` on a percentage is forty points, on a countdown forty seconds.
#[derive(Debug, PartialEq)]
enum Unit {
    Percent,
    Seconds,
    /// Prepaid money, in the currency the provider stated.
    Money(String),
    /// A column glyph; the raw value is the remaining percentage it draws.
    Bar,
}

impl Unit {
    /// Whether a comparison can read this unit. A bar is a shape, not a quantity a
    /// person budgets with.
    fn comparable(&self) -> bool {
        !matches!(self, Self::Bar)
    }

    /// Whether a rounding filter can reshape this unit. A countdown is already counted
    /// in the units a person counts in, and a column has no decimals to keep.
    fn roundable(&self) -> bool {
        matches!(self, Self::Percent | Self::Money(_))
    }
}

/// How a number is to be printed, as the filters left it.
#[derive(Debug, Clone, Copy, Default)]
struct Shape {
    /// Decimal places a rounding filter set; `None` keeps the unit's own default.
    decimals: Option<usize>,
    /// `strip currency_symbol` was applied: the currency's sign stays off.
    bare: bool,
}

/// What a template token resolves to, before anything is printed.
#[derive(Debug)]
enum Value {
    /// The token is known but this account has no value for it: no windows, no reset,
    /// no single balance. Every filter keeps it, and it prints as nothing — data that
    /// is absent, never a typo.
    Missing,
    Text(String),
    Number {
        value: f64,
        unit: Unit,
        shape: Shape,
    },
    /// Every window's value of one kind, in the order the provider reported them.
    Array {
        values: Vec<f64>,
        unit: Unit,
        shape: Shape,
    },
}

/// One filter as written, with its argument already parsed: a name this build does
/// not know, a missing argument and a malformed one all fail here, before any
/// account's data is read, so a typo keeps its braces whether or not the account has
/// a value for the token.
#[derive(Debug)]
enum Filter {
    /// Array → Text: every item printed in its unit, joined by this separator.
    Join(String),
    /// Array → Number: its smallest raw value; an empty family is missing data.
    Minimum,
    /// Array → Number: its largest raw value; an empty family is missing data.
    Maximum,
    /// Number → Number: the value kept while the comparison holds, missing otherwise.
    Gate { comparison: Comparison, bound: f64 },
    /// Money → Money: printed without its currency's sign.
    Strip,
    /// Percent or money, number or family: adjusted to this many decimals.
    Round { rounding: Rounding, decimals: usize },
}

/// The six ways a gate compares a value against its bound.
#[derive(Debug, Clone, Copy)]
enum Comparison {
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
}

impl Comparison {
    /// Exact `f64` comparison, on purpose: the bound and the value both come from
    /// text somebody wrote, and an `eq` that quietly forgave a difference would hide
    /// the very case it was written to catch.
    fn holds(self, value: f64, bound: f64) -> bool {
        match self {
            Self::Less => value < bound,
            Self::LessEqual => value <= bound,
            Self::Greater => value > bound,
            Self::GreaterEqual => value >= bound,
            Self::Equal => value == bound,
            Self::NotEqual => value != bound,
        }
    }
}

/// How a rounding filter treats what is past the last digit it keeps.
#[derive(Debug, Clone, Copy)]
enum Rounding {
    /// Half away from zero, the way a person rounds.
    Nearest,
    Down,
    Up,
}

impl Rounding {
    fn at(self, value: f64, decimals: usize) -> f64 {
        let factor = 10f64.powi(decimals as i32);
        let scaled = value * factor;
        // Scaling a number so large that it overflows would turn a reading into `inf`
        // or `NaN`; unrounded is still the number the provider stated.
        if !scaled.is_finite() {
            return value;
        }

        match self {
            Self::Nearest => scaled.round() / factor,
            Self::Down => scaled.floor() / factor,
            Self::Up => scaled.ceil() / factor,
        }
    }
}

/// The inputs a template is resolved against: the account's names, the strings the
/// snapshot's arithmetic has already settled, and the snapshot itself for the tokens
/// that read it live.
struct Tokens<'a> {
    account: &'a str,
    short: &'a str,
    provider: &'a str,
    plan: &'a str,
    balances: &'a str,
    stale: &'a str,
    snapshot: &'a Snapshot,
    /// The clock every countdown is measured against.
    now: Timestamp,
    /// Whether a percentage keeps its `%`; false on the last rung that has room.
    keep_percent: bool,
}

impl<'a> Tokens<'a> {
    /// A token expression: a name, then the filters it is piped through, in order.
    ///
    /// `{lefts | minimum | lte 40}` resolves `{lefts}` to its family, takes the
    /// smallest value and keeps it while it is under forty points. `None` means the
    /// expression is not one this build understands — an unknown token, an unknown
    /// filter, a filter that cannot read what came before it — and keeps its braces,
    /// so a typo stays visible in the line. A token whose account has no value is not
    /// that: it resolves to [`Value::Missing`] and prints as nothing.
    fn evaluate(&self, expression: &str) -> Option<String> {
        let mut segments = expression.split('|').map(str::trim);
        let mut value = self.token(segments.next()?)?;

        for segment in segments {
            let filter = parse_filter(segment)?;
            // Missing is absent data, not a failure: every filter keeps it missing.
            if !matches!(value, Value::Missing) {
                value = self.apply(&filter, value)?;
            }
        }

        Some(self.print(&value))
    }

    /// One filter applied to the value before it. `None` means the filter cannot read
    /// that value — `join` on a lone number, a comparison on a plan name — which is a
    /// typo in the template, and keeps its braces.
    fn apply(&self, filter: &Filter, value: Value) -> Option<Value> {
        match (filter, value) {
            (
                Filter::Join(separator),
                Value::Array {
                    values,
                    unit,
                    shape,
                },
            ) => {
                let parts: Vec<String> = values
                    .iter()
                    .map(|value| self.print_one(*value, &unit, shape))
                    .collect();
                Some(Value::Text(parts.join(separator)))
            }
            (
                Filter::Minimum,
                Value::Array {
                    values,
                    unit,
                    shape,
                },
            ) => Some(
                values
                    .iter()
                    .copied()
                    .reduce(f64::min)
                    .map_or(Value::Missing, |value| Value::Number { value, unit, shape }),
            ),
            (
                Filter::Maximum,
                Value::Array {
                    values,
                    unit,
                    shape,
                },
            ) => Some(
                values
                    .iter()
                    .copied()
                    .reduce(f64::max)
                    .map_or(Value::Missing, |value| Value::Number { value, unit, shape }),
            ),
            (Filter::Gate { comparison, bound }, Value::Number { value, unit, shape }) => {
                if !unit.comparable() {
                    return None;
                }
                Some(if comparison.holds(value, *bound) {
                    Value::Number { value, unit, shape }
                } else {
                    Value::Missing
                })
            }
            (
                Filter::Strip,
                Value::Number {
                    value,
                    unit,
                    mut shape,
                },
            ) => {
                if !matches!(unit, Unit::Money(_)) {
                    return None;
                }
                shape.bare = true;
                Some(Value::Number { value, unit, shape })
            }
            (
                Filter::Round { rounding, decimals },
                Value::Number {
                    value,
                    unit,
                    mut shape,
                },
            ) if unit.roundable() => {
                shape.decimals = Some(*decimals);
                Some(Value::Number {
                    value: rounding.at(value, *decimals),
                    unit,
                    shape,
                })
            }
            (
                Filter::Round { rounding, decimals },
                Value::Array {
                    values,
                    unit,
                    mut shape,
                },
            ) if unit.roundable() => {
                shape.decimals = Some(*decimals);
                Some(Value::Array {
                    values: values
                        .iter()
                        .map(|value| rounding.at(*value, *decimals))
                        .collect(),
                    unit,
                    shape,
                })
            }
            _ => None,
        }
    }

    /// The token's own value, before any filter sees it: a bare name, or a name with
    /// the `[index]` of one window in the family.
    fn token(&self, segment: &str) -> Option<Value> {
        let (name, index) = split_index(segment)?;

        // A family is the windows that report a value, in the order the provider
        // reported them; an index picks one of them, and one past the end is missing
        // data, not a typo.
        let family = |pick: fn(&Window) -> Option<f64>, unit: Unit| match index {
            None => Value::Array {
                values: self
                    .snapshot
                    .windows
                    .iter()
                    .filter_map(|window| pick(window).filter(|value| value.is_finite()))
                    .collect(),
                unit,
                shape: Shape::default(),
            },
            Some(index) => self
                .snapshot
                .windows
                .iter()
                .filter_map(|window| pick(window).filter(|value| value.is_finite()))
                .nth(index)
                .map_or(Value::Missing, |value| Value::Number {
                    value,
                    unit,
                    shape: Shape::default(),
                }),
        };

        Some(match (name, index) {
            ("account", None) => Value::Text(self.account.to_string()),
            ("short", None) => Value::Text(self.short.to_string()),
            ("provider", None) => Value::Text(self.provider.to_string()),
            ("plan", None) => Value::Text(self.plan.to_string()),
            ("stale", None) => Value::Text(self.stale.to_string()),
            ("meter", None) => Value::Text(self.meter()),
            // `{reset}` is the name older templates write; the value was always the
            // time left, so both names resolve to it.
            ("left" | "reset", None) => self.left(),
            ("balance", None) => self.balance(),
            ("lefts", _) => family(|window| window.remaining_percent, Unit::Percent),
            ("useds", _) => family(|window| window.used_percent, Unit::Percent),
            ("bars", _) => family(|window| window.remaining_percent, Unit::Bar),
            _ => return None,
        })
    }

    /// `{left}`: seconds to the nearest reset, or missing when no window states one.
    /// The clock is read here, at resolution, so a filter compares seconds and the
    /// human shape is chosen once, at print time.
    fn left(&self) -> Value {
        let seconds = nearest_reset(self.snapshot)
            .and_then(|window| window.resets_at)
            .map(|at| (at.as_second() - self.now.as_second()) as f64);

        match seconds {
            Some(value) => Value::Number {
                value,
                unit: Unit::Seconds,
                shape: Shape::default(),
            },
            None => Value::Missing,
        }
    }

    /// `{balance}`: a money number while the account holds exactly one finite balance
    /// in a currency; otherwise the text it has always printed — `unlimited`, several
    /// balances joined, or nothing. A balance in credits or tokens stays text too: it
    /// names its unit in words, and no filter compares words.
    fn balance(&self) -> Value {
        let finite: Vec<&domain::Balance> = self
            .snapshot
            .balances
            .iter()
            .filter(|balance| balance.value.is_finite())
            .collect();

        match finite.as_slice() {
            [only] => match &only.unit {
                domain::Unit::Usd { currency } => Value::Number {
                    value: only.value,
                    unit: Unit::Money(currency.clone()),
                    shape: Shape::default(),
                },
                _ => Value::Text(self.balances.to_string()),
            },
            _ => Value::Text(self.balances.to_string()),
        }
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

    /// Every window as a column, in the order the provider reported them, with nothing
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
            .filter_map(|window| window.remaining_percent.filter(|value| value.is_finite()))
            .map(column)
            .collect()
    }

    /// The value, printed: the one place formatting happens, after every filter has
    /// read numbers as numbers.
    fn print(&self, value: &Value) -> String {
        match value {
            Value::Missing => String::new(),
            Value::Text(text) => text.clone(),
            Value::Number { value, unit, shape } => self.print_one(*value, unit, *shape),
            Value::Array {
                values,
                unit,
                shape,
            } => values
                .iter()
                .map(|item| self.print_one(*item, unit, *shape))
                .collect(),
        }
    }

    /// One number in its unit: a percentage respects the decimals a rounding filter
    /// set and, on the last rung that has room, drops the `%` sign it adds; a
    /// countdown is seconds in the human shape; money keeps two decimals unless a
    /// rounding filter said otherwise; a bar is the column its percentage draws.
    fn print_one(&self, value: f64, unit: &Unit, shape: Shape) -> String {
        match unit {
            Unit::Percent => {
                let text = normalise::format_percent_at(value, shape.decimals.unwrap_or(1))
                    .unwrap_or_default();
                if self.keep_percent {
                    text
                } else {
                    text.trim_end_matches('%').to_string()
                }
            }
            Unit::Seconds => format_countdown(value as i64),
            Unit::Money(currency) => normalise::format_money_at(
                value,
                currency,
                shape.decimals.unwrap_or(2),
                !shape.bare,
            ),
            Unit::Bar => column(value),
        }
    }
}

/// Splits a token segment into its name and the `[index]` a window token may carry.
///
/// `lefts[1]` names `lefts` at one; `lefts[-1]`, `lefts[x]` and `lefts[1` are not
/// tokens this build knows, and keep their braces: an index written by hand should
/// fail loudly rather than quietly mean another window.
fn split_index(segment: &str) -> Option<(&str, Option<usize>)> {
    let Some(open) = segment.find('[') else {
        return Some((segment, None));
    };
    if !segment.ends_with(']') {
        return None;
    }

    let name = segment[..open].trim_end();
    let digits = segment[open + 1..segment.len() - 1].trim();
    // A leading `+`, a sign or a fraction would parse as a number a person did not
    // write; an index is digits, or it is a typo that keeps its braces.
    if digits.is_empty() || !digits.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }

    Some((name, Some(digits.parse().ok()?)))
}

/// Reads one filter segment: its name, then — where the filter takes one — its
/// argument, separated by whitespace. Anything this build does not know is `None`,
/// which keeps the braces of the whole expression.
fn parse_filter(segment: &str) -> Option<Filter> {
    let (name, argument) = match segment.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, Some(rest.trim())),
        None => (segment, None),
    };

    match name {
        "join" => Some(Filter::Join(quoted(argument)?)),
        // A filter that takes no argument must be written without one: `minimum 5` is
        // a typo, not a minimum of five.
        "minimum" if argument.is_none() => Some(Filter::Minimum),
        "maximum" if argument.is_none() => Some(Filter::Maximum),
        "lt" => Some(Filter::Gate {
            comparison: Comparison::Less,
            bound: bound(argument)?,
        }),
        "lte" => Some(Filter::Gate {
            comparison: Comparison::LessEqual,
            bound: bound(argument)?,
        }),
        "gt" => Some(Filter::Gate {
            comparison: Comparison::Greater,
            bound: bound(argument)?,
        }),
        "gte" => Some(Filter::Gate {
            comparison: Comparison::GreaterEqual,
            bound: bound(argument)?,
        }),
        "eq" => Some(Filter::Gate {
            comparison: Comparison::Equal,
            bound: bound(argument)?,
        }),
        "ne" => Some(Filter::Gate {
            comparison: Comparison::NotEqual,
            bound: bound(argument)?,
        }),
        // `strip` knows one thing to strip; any other word, or none, is a typo.
        "strip" if argument == Some("currency_symbol") => Some(Filter::Strip),
        "round" => Some(Filter::Round {
            rounding: Rounding::Nearest,
            decimals: places(argument)?,
        }),
        "floor" => Some(Filter::Round {
            rounding: Rounding::Down,
            decimals: places(argument)?,
        }),
        "ceil" => Some(Filter::Round {
            rounding: Rounding::Up,
            decimals: places(argument)?,
        }),
        _ => None,
    }
}

/// The text between two double quotes, kept exactly as written: a separator has no
/// escape sequences, so `join " · "` joins on space-dot-space, and a quote inside the
/// separator is that quote.
fn quoted(argument: Option<&str>) -> Option<String> {
    let inner = argument?.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.to_string())
}

/// A comparison bound: any finite number, negative included — a reset already behind
/// the clock counts negative seconds. `nan` and `inf` are not numbers a person writes
/// in a bound; compared, they would silently swallow or always keep the value.
fn bound(argument: Option<&str>) -> Option<f64> {
    argument?
        .parse()
        .ok()
        .filter(|value: &f64| value.is_finite())
}

/// A count of decimal places: a whole number, never negative, never fractional, and
/// never more than a line could show — Rust's fixed-precision formatting panics far
/// above [`normalise::MAX_DECIMALS`], and a bound is one line of defence.
fn places(argument: Option<&str>) -> Option<usize> {
    argument?
        .parse()
        .ok()
        .filter(|places| *places <= normalise::MAX_DECIMALS)
}

/// Whether the template places the `{stale}` token itself.
///
/// The suffix carries the mark by default, and a template that places the token takes
/// that job over. This parses the braces instead of searching for the literal text, so
/// `{ stale }` — which resolves to the same token — is not marked twice. Only a bare
/// token takes the mark over: a filtered `{stale | …}` fails and keeps its braces,
/// which is not a placement, so the suffix must still say the snapshot is old.
fn places_stale(format: &str) -> bool {
    let mut rest = format;

    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            return false;
        };

        if after[..close].trim() == "stale" {
            return true;
        }

        rest = &after[close + 1..];
    }

    false
}

/// Fills `{token}` placeholders, and `{token | filter}` expressions, leaving anything
/// unknown exactly as written.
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
        match tokens.evaluate(name) {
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

/// A remaining percentage as a column of height. Callers only hand over percentages
/// the window actually reported, so there is no empty form here.
///
/// The level is the nearest eighth. A window with nothing left keeps the lowest
/// column instead of vanishing: a missing column would read as a window that was
/// never reported, and "empty" is an answer worth showing.
fn column(percent: f64) -> String {
    let level = (percent / 100.0 * LEVELS.len() as f64).round();
    let index = (level as i64).clamp(1, LEVELS.len() as i64) as usize - 1;
    LEVELS[index].to_string()
}

/// The window a countdown is about: the one that resets first.
fn nearest_reset(snapshot: &Snapshot) -> Option<&Window> {
    snapshot
        .windows
        .iter()
        .filter_map(|window| window.resets_at.map(|at| (at, window)))
        .min_by_key(|(at, _)| *at)
        .map(|(_, window)| window)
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
