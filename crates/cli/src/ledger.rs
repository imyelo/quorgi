//! The quota ledger: what `get` and `refresh` print on a terminal.
//!
//! One table for every account. The identity sits on the account's first row, one
//! row per window follows it, and the optional facts — state, money, reset cards,
//! plan — continue in the same columns below. The table is 64 cells wide and does
//! not follow the terminal past that: a wider window buys blank space, never a
//! different arrangement, so the same data reads the same way at 64, 100 or 200
//! columns. Below 64 columns the table stops being a table and each account stacks.
//!
//! [`lines`] is a pure function of the view and the width: it reads no file, opens
//! no socket and takes no clock reading, which is what lets the tests below assert
//! exact cells and colours. [`ansi`] and [`plain`] turn those lines into the bytes a
//! terminal gets; the second is what a terminal that says no to colour receives.

use jiff::Timestamp;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use quorgi_core::config::DisplayConfig;
use quorgi_core::domain::{Balance, ResetCards, Snapshot, Window, WindowKind};
use quorgi_core::freshness::Freshness;
use quorgi_core::normalise::{format_age, format_countdown, format_percent, status_marker};
use quorgi_core::redact::redact;

use crate::pane::{
    Entry, View, balance_text, countdown_tier, dim, empty_note, fit_cells, groups, provider_name,
    reset_cards_in, tier, width_of, wrap,
};

// --- the table ---------------------------------------------------------------

/// The width the table is built for, in cells. A terminal narrower than this gets
/// the stacked form; a wider one gets these 64 columns and blank space after them.
const TABLE_CELLS: usize = 64;

/// Where each column starts, and how many cells it owns. The gaps between them are
/// two cells, spelled out by the starts rather than added afterwards, so a column
/// can be read off one number.
const PROVIDER_AT: usize = 0;
const PROVIDER_CELLS: usize = 11;
const ACCOUNT_AT: usize = 13;
/// Twelve cells, not thirteen: a MiniMax window is named `general · 5h`, and the
/// period at its end is the part that tells two windows apart.
const ACCOUNT_CELLS: usize = 12;
const WINDOW_AT: usize = 27;
/// Wide enough for `general · 5h`; a compound name cut at ten cells kept only the
/// part every window of the account shares.
const WINDOW_CELLS: usize = 12;
const LEFT_AT: usize = 41;
const LEFT_CELLS: usize = 5;
const TIME_AT: usize = 48;
/// Thirteen cells: `resets 39m58s` is the longest the countdown prints.
const TIME_CELLS: usize = 13;
const STATE_AT: usize = 63;

/// The indent every row under a stacked account's title carries.
const STACK_INDENT: usize = 2;
/// The stacked name column: as wide as the table's window column, so the two forms
/// agree about how long a name may be.
const STACK_NAME_CELLS: usize = 12;
/// What the stacked `resets` line leaves for its value: the table's 64 cells, less
/// the account indent and the label the line opens with.
const STACK_CARDS_CELLS: usize = TABLE_CELLS - STACK_INDENT - "resets  ".len();
/// Where a stacked account's numbers start.
const STACK_VALUE_AT: usize = STACK_INDENT + STACK_NAME_CELLS + 2;

/// The report: a header, the accounts in configuration order, and the age of the
/// newest snapshot.
pub fn lines(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
    let cells = width as usize;
    let built = if cells < TABLE_CELLS {
        stacked(view, cells)
    } else {
        table(view)
    };

    // No line ever claims more than the table's columns: that is what makes the
    // structure identical at 64, 80 and 200 columns.
    let limit = cells.min(TABLE_CELLS);
    built.iter().map(|line| trim_to(line, limit)).collect()
}

fn table(view: &View<'_>) -> Vec<Line<'static>> {
    let mut lines = vec![header(), rule()];

    for entry in groups(view.entries).into_iter().flatten() {
        lines.extend(account_table(entry, view.now, view.display));
    }

    if lines.len() > 2 {
        lines.push(Line::raw(""));
    }
    lines.push(updated(view));
    lines
}

fn stacked(view: &View<'_>, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();

    for entry in groups(view.entries).into_iter().flatten() {
        lines.extend(account_stacked(entry, view.now, view.display, width));
    }

    if !lines.is_empty() {
        lines.push(Line::raw(""));
    }
    lines.push(updated(view));
    lines
}

/// `PROVIDER  ACCOUNT  WINDOW  LEFT  TIME  S`, each word in its column.
fn header() -> Line<'static> {
    let mut row = Row::new();
    row.cell(PROVIDER_AT, PROVIDER_CELLS, "PROVIDER", dim());
    row.cell(ACCOUNT_AT, ACCOUNT_CELLS, "ACCOUNT", dim());
    row.cell(WINDOW_AT, WINDOW_CELLS, "WINDOW", dim());
    row.right(LEFT_AT, LEFT_CELLS, "LEFT", dim());
    row.cell(TIME_AT, TIME_CELLS, "TIME", dim());
    row.cell(STATE_AT, 1, "S", dim());
    row.line()
}

fn rule() -> Line<'static> {
    Line::from(Span::styled("-".repeat(TABLE_CELLS), dim()))
}

/// `updated 45s ago`, or `no data yet`: the last line, below a blank one.
fn updated(view: &View<'_>) -> Line<'static> {
    let at = view
        .entries
        .iter()
        .filter_map(|entry| entry.snapshot?.observed_at)
        .max();

    match at {
        Some(at) => {
            let age = view.now.as_second().saturating_sub(at.as_second()).max(0);
            Line::from(Span::styled(
                format!("updated {} ago", format_age(age)),
                dim(),
            ))
        }
        None => Line::from(Span::styled("no data yet", dim())),
    }
}

// --- one account -------------------------------------------------------------

/// One piece of an account below the row that carries its identity.
enum Body {
    /// A recurring window or an allowance: name, remaining percentage, time.
    Window {
        name: String,
        percent: Option<f64>,
        time: String,
        /// The colour the countdown earns while its reset is near; `None` keeps it
        /// secondary text.
        tone: Option<Color>,
    },
    /// The account's money, with `balance` in the window column.
    Balance(String),
    /// A second currency's amount, on a row of its own.
    Amount(String),
    /// The identity with nothing beside it.
    Bare,
    /// `no windows reported`, `no data: <status>` or `not refreshed yet`.
    Note(String),
    /// `resets  3 cards · 12-22`: the count and the day the cards lapse on, on the
    /// one line the label already opens. The room differs between the table and the
    /// stacked form, so the value is cut where it is drawn.
    Cards(ResetCards),
}

/// A word in the state row. The marker is the account's state; the age is how old
/// the state is, and reads as secondary.
struct Mark {
    text: String,
    status: bool,
}

/// Every row of one account in the table, identity first.
fn account_table(entry: &Entry<'_>, now: Timestamp, display: &DisplayConfig) -> Vec<Line<'static>> {
    let marks = marks(entry, now);
    let bodies = bodies(entry, now, display);
    let starred = !marks.is_empty();
    let mut lines = Vec::new();

    for (index, body) in bodies.iter().enumerate() {
        let identity = index == 0;
        lines.extend(table_row(body, entry, identity, starred));

        // The state belongs to the account, not to the window that happens to be
        // first: it reads directly under the identity and is never repeated.
        if identity && starred {
            lines.push(state_row(&marks));
        }
    }

    let plan = plan_of(entry);
    if !plan.is_empty() {
        let mut row = Row::new();
        row.cell(
            ACCOUNT_AT,
            TABLE_CELLS - ACCOUNT_AT,
            &format!("plan {plan}"),
            dim(),
        );
        lines.push(row.line());
    }

    lines
}

fn table_row(body: &Body, entry: &Entry<'_>, identity: bool, starred: bool) -> Vec<Line<'static>> {
    let mut row = Row::new();
    let mut lines: Vec<Line<'static>> = Vec::new();

    match body {
        Body::Window {
            name,
            percent,
            time,
            tone,
        } => {
            if identity {
                identity_cells(&mut row, entry);
            }
            row.cell(WINDOW_AT, WINDOW_CELLS, name, Style::default());
            percent_cell(&mut row, LEFT_AT, *percent);

            if width_of(time) <= TIME_CELLS {
                time_cell(&mut row, time, *tone);
            }
            if identity && starred {
                row.cell(STATE_AT, 1, "*", Style::default());
            }
            lines.push(row.line());

            // An allowance span is longer than the time column; it continues under
            // the column it started in rather than being cut in the middle of a date.
            if width_of(time) > TIME_CELLS {
                for chunk in wrap(time, TABLE_CELLS - TIME_AT) {
                    let mut row = Row::new();
                    row.cell(TIME_AT, TABLE_CELLS - TIME_AT, &chunk, dim());
                    lines.push(row.line());
                }
            }
        }
        Body::Balance(text) => {
            if identity {
                identity_cells(&mut row, entry);
            }
            row.cell(WINDOW_AT, WINDOW_CELLS, "balance", Style::default());

            let chunks = wrap(text, TABLE_CELLS - LEFT_AT);
            let first = chunks.first().map(String::as_str).unwrap_or_default();
            row.cell(LEFT_AT, TABLE_CELLS - LEFT_AT, first, Style::default());
            if identity && starred {
                row.cell(STATE_AT, 1, "*", Style::default());
            }
            lines.push(row.line());
            lines.extend(chunks.iter().skip(1).map(|chunk| amount_row(chunk)));
        }
        Body::Amount(text) => {
            lines.extend(
                wrap(text, TABLE_CELLS - LEFT_AT)
                    .iter()
                    .map(|chunk| amount_row(chunk)),
            );
        }
        Body::Bare => {
            identity_cells(&mut row, entry);
            if identity && starred {
                row.cell(STATE_AT, 1, "*", Style::default());
            }
            lines.push(row.line());
        }
        Body::Note(text) => {
            row.cell(ACCOUNT_AT, TABLE_CELLS - ACCOUNT_AT, text, dim());
            lines.push(row.line());
        }
        Body::Cards(cards) => lines.push(note_row(
            "resets",
            &reset_cards_in(cards, TABLE_CELLS - ACCOUNT_AT),
        )),
    }

    lines
}

/// The provider and the label, bold, on the account's first row.
fn identity_cells(row: &mut Row, entry: &Entry<'_>) {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let label = redact(entry.label);

    row.cell(
        PROVIDER_AT,
        PROVIDER_CELLS,
        provider_name(entry.provider),
        bold,
    );
    row.cell(ACCOUNT_AT, ACCOUNT_CELLS, label.trim(), bold);
}

/// The remaining percentage, right aligned so the column does not wobble: red under
/// 15, yellow under 40, green for the rest. An unknown value is `--`, uncoloured.
fn percent_cell(row: &mut Row, column: usize, percent: Option<f64>) {
    match format_percent(percent) {
        Some(text) => {
            let tone = Style::default().fg(tier(percent).unwrap_or(Color::Reset));
            row.right(column, LEFT_CELLS, &text, tone);
        }
        None => row.right(column, LEFT_CELLS, "--", dim()),
    }
}

/// The time cell: the word that names the countdown stays secondary while the
/// countdown itself carries the tone its nearness earned, as the percentage does
/// beside `left`.
fn time_cell(row: &mut Row, time: &str, tone: Option<Color>) {
    match (tone, time.rsplit_once(' ')) {
        (Some(colour), Some((words, countdown))) => {
            row.cell(TIME_AT, TIME_CELLS, words, dim());
            row.write(&format!(" {countdown}"), Style::default().fg(colour));
        }
        _ => row.cell(TIME_AT, TIME_CELLS, time, dim()),
    }
}

/// `state  auth! ~12m` below the identity: the label and the age secondary, the
/// marker at normal brightness.
fn state_row(marks: &[Mark]) -> Line<'static> {
    let mut row = Row::new();
    row.pad(ACCOUNT_AT);
    row.write("state", dim());
    row.write("  ", Style::default());

    for (index, mark) in marks.iter().enumerate() {
        if index > 0 {
            row.write(" ", Style::default());
        }
        row.write(&mark.text, mark_style(mark));
    }

    row.line()
}

fn mark_style(mark: &Mark) -> Style {
    if mark.status {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        dim()
    }
}

/// `label  value` under the account, from the label column.
fn note_row(label: &str, value: &str) -> Line<'static> {
    let mut row = Row::new();
    row.pad(ACCOUNT_AT);
    row.write(&format!("{label}  {value}"), dim());
    row.line()
}

/// One wrapped chunk of an amount, from the column the amount starts in.
fn amount_row(text: &str) -> Line<'static> {
    let mut row = Row::new();
    row.cell(LEFT_AT, TABLE_CELLS - LEFT_AT, text, Style::default());
    row.line()
}

/// What an account has to say, in reading order: what each window costs, what is
/// left to spend, why a window is missing, what the resets expire, and the plan.
fn bodies(entry: &Entry<'_>, now: Timestamp, display: &DisplayConfig) -> Vec<Body> {
    let mut bodies = Vec::new();

    match entry.snapshot {
        None => {
            bodies.push(Body::Bare);
            // An account the loop has not reached yet says so while it is being
            // asked; `not refreshed yet` is what remains once the asking is over.
            bodies.push(Body::Note(
                if entry.refreshing {
                    "refreshing…"
                } else {
                    "not refreshed yet"
                }
                .to_string(),
            ));
        }
        Some(snapshot) => {
            if snapshot.windows.is_empty() {
                let mut amounts = amounts(snapshot, display).into_iter();
                match amounts.next() {
                    Some(first) => {
                        bodies.push(Body::Balance(first));
                        bodies.extend(amounts.map(Body::Amount));
                    }
                    None => bodies.push(Body::Bare),
                }
                // A balance is not a window: an account that reports only money still
                // says why no window is beside it.
                bodies.push(Body::Note(empty_note(snapshot)));
            } else {
                for window in &snapshot.windows {
                    bodies.push(Body::Window {
                        name: redact(&window.name).trim().to_string(),
                        percent: window.remaining_percent,
                        time: time_text(window, now),
                        tone: countdown_tier(window, now),
                    });
                }
                let mut amounts = amounts(snapshot, display).into_iter();
                if let Some(first) = amounts.next() {
                    bodies.push(Body::Balance(first));
                    bodies.extend(amounts.map(Body::Amount));
                }
            }

            if let Some(cards) = snapshot
                .reset_cards
                .as_ref()
                .filter(|cards| cards.count > 0)
            {
                bodies.push(Body::Cards(cards.clone()));
            }
        }
    }

    bodies
}

/// The money an account holds, one string per currency; `unlimited` stands where an
/// amount would be, because an uncapped account has no number but is still a fact.
fn amounts(snapshot: &Snapshot, display: &DisplayConfig) -> Vec<String> {
    let balances: Vec<&Balance> = snapshot
        .balances
        .iter()
        .filter(|balance| balance.value.is_finite())
        .collect();

    if balances.is_empty() {
        return if snapshot.unlimited {
            vec!["unlimited".to_string()]
        } else {
            Vec::new()
        };
    }

    balances
        .iter()
        .map(|balance| balance_text(balance, display))
        .collect()
}

fn plan_of(entry: &Entry<'_>) -> String {
    entry
        .snapshot
        .and_then(|snapshot| snapshot.plan.as_deref())
        .map(redact)
        .map(|plan| plan.trim().to_string())
        .unwrap_or_default()
}

/// When a window resets, or the span an allowance covers. The column already says
/// when, so the countdown does not repeat the word `in`.
fn time_text(window: &Window, now: Timestamp) -> String {
    if window.kind == WindowKind::Allowance {
        return match (window.starts_at, window.expires_at) {
            (Some(start), Some(end)) => format!("{} → {}", stamp(start), stamp(end)),
            (Some(at), None) | (None, Some(at)) => stamp(at),
            (None, None) => String::new(),
        };
    }

    match window.resets_at {
        Some(resets_at) => format!(
            "resets {}",
            format_countdown(resets_at.as_second() - now.as_second())
        ),
        None => String::new(),
    }
}

fn stamp(at: Timestamp) -> String {
    at.strftime("%m-%d %H:%M").to_string()
}

fn marks(entry: &Entry<'_>, now: Timestamp) -> Vec<Mark> {
    let Some(snapshot) = entry.snapshot else {
        return Vec::new();
    };

    let mut marks = Vec::new();
    if let Some(marker) = status_marker(snapshot.status) {
        marks.push(Mark {
            text: marker.to_string(),
            status: true,
        });
    }

    let freshness = Freshness::measure(snapshot.observed_at, now, entry.ttl_secs);
    if freshness.stale
        && let Some(age) = freshness.age_secs
    {
        marks.push(Mark {
            text: format!("~{}", format_age(age as i64)),
            status: false,
        });
    }

    marks
}

// --- the stacked form --------------------------------------------------------

/// One account where the table does not fit: a title, then every fact indented.
fn account_stacked(
    entry: &Entry<'_>,
    now: Timestamp,
    display: &DisplayConfig,
    width: usize,
) -> Vec<Line<'static>> {
    let marks = marks(entry, now);
    let bodies = bodies(entry, now, display);
    let plan = plan_of(entry);
    let (title, plan_placed) = title_line(entry, &plan, width);

    let mut lines = vec![title];
    if !marks.is_empty() {
        lines.push(indented_state(&marks));
    }
    for body in &bodies {
        lines.extend(stacked_row(body));
    }
    if !plan.is_empty() && !plan_placed {
        lines.push(indented(&format!("plan {plan}")));
    }

    lines
}

/// `<provider> · <label>` in bold, with the plan against the right edge when the
/// width has room for it. Returns whether the plan was placed.
fn title_line(entry: &Entry<'_>, plan: &str, width: usize) -> (Line<'static>, bool) {
    let title = format!(
        "{} · {}",
        provider_name(entry.provider),
        redact(entry.label).trim()
    );
    let title = fit_cells(&title, width);
    let used = width_of(&title);
    let plan_cells = width_of(plan);
    let placed = !plan.is_empty() && used + plan_cells + 2 <= width;

    let mut spans = vec![Span::styled(
        title,
        Style::default().add_modifier(Modifier::BOLD),
    )];
    if placed {
        spans.push(Span::raw(" ".repeat(width - used - plan_cells)));
        spans.push(Span::styled(plan.to_string(), dim()));
    }

    (Line::from(spans), placed)
}

fn stacked_row(body: &Body) -> Vec<Line<'static>> {
    match body {
        // The title is the identity: there is nothing else to say on that row.
        Body::Bare => Vec::new(),
        Body::Window { name, percent, .. } => {
            let mut row = Row::new();
            row.cell(STACK_INDENT, STACK_NAME_CELLS, name, Style::default());
            percent_cell(&mut row, STACK_VALUE_AT, *percent);
            vec![row.line()]
        }
        Body::Balance(text) => {
            let mut row = Row::new();
            row.cell(STACK_INDENT, STACK_NAME_CELLS, "balance", dim());
            row.pad(STACK_VALUE_AT);
            row.write(text, Style::default());
            vec![row.line()]
        }
        Body::Amount(text) => {
            let mut row = Row::new();
            row.pad(STACK_VALUE_AT);
            row.write(text, Style::default());
            vec![row.line()]
        }
        Body::Note(text) => vec![indented(text)],
        // One line, as in the table: the label runs into its words rather than holding
        // the name column open, which is the difference between a date list that fits
        // and one cut in half.
        Body::Cards(cards) => vec![indented(&format!(
            "resets  {}",
            reset_cards_in(cards, STACK_CARDS_CELLS)
        ))],
    }
}

fn indented_state(marks: &[Mark]) -> Line<'static> {
    let mut row = Row::new();
    row.pad(STACK_INDENT);
    row.write("state", dim());
    row.write("  ", Style::default());

    for (index, mark) in marks.iter().enumerate() {
        if index > 0 {
            row.write(" ", Style::default());
        }
        row.write(&mark.text, mark_style(mark));
    }

    row.line()
}

/// A dim sentence indented under the title.
fn indented(text: &str) -> Line<'static> {
    let mut row = Row::new();
    row.pad(STACK_INDENT);
    row.write(text, dim());
    row.line()
}

// --- measurement -------------------------------------------------------------

/// Writes cells into one line, padding up to a column and never rewinding.
struct Row {
    spans: Vec<Span<'static>>,
    cells: usize,
}

impl Row {
    fn new() -> Self {
        Self {
            spans: Vec::new(),
            cells: 0,
        }
    }

    /// `text` at `column`, cut to `cells` with an ellipsis when it is longer.
    fn cell(&mut self, column: usize, cells: usize, text: &str, style: Style) {
        self.pad(column);
        let text = fit_cells(text, cells);
        self.write(&text, style);
    }

    /// `text` ending at `column + cells`, so a number of any length keeps one edge.
    fn right(&mut self, column: usize, cells: usize, text: &str, style: Style) {
        self.pad(column);
        let text = fit_cells(text, cells);
        let padding = cells.saturating_sub(width_of(&text));
        if padding > 0 {
            self.write(&" ".repeat(padding), Style::default());
        }
        self.write(&text, style);
    }

    fn pad(&mut self, column: usize) {
        if self.cells < column {
            let padding = column - self.cells;
            self.write(&" ".repeat(padding), Style::default());
        }
    }

    fn write(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        self.cells += width_of(text);
        self.spans.push(Span::styled(text.to_string(), style));
    }

    fn line(self) -> Line<'static> {
        Line::from(self.spans)
    }
}

/// Cuts a line to `cells` display columns; a table line already is.
fn trim_to(line: &Line<'static>, cells: usize) -> Line<'static> {
    let mut used = 0;
    let mut spans: Vec<Span<'static>> = Vec::new();

    for span in &line.spans {
        let width = width_of(&span.content);
        if used + width <= cells {
            used += width;
            spans.push(span.clone());
            continue;
        }

        let room = cells - used;
        let mut kept = String::new();
        let mut at = 0;
        for character in span.content.chars() {
            let width = character.width().unwrap_or(0);
            if at + width > room {
                break;
            }
            kept.push(character);
            at += width;
        }
        if !kept.is_empty() {
            spans.push(Span::styled(kept, span.style));
        }
        break;
    }

    Line::from(spans)
}

// --- terminal bytes ----------------------------------------------------------

/// Lines as terminal bytes: every styled span as one SGR sequence, reset after it.
///
/// Only what the ledger uses is emitted — bold, dim and the three tier colours on
/// the default foreground — so the bytes stay few, and a terminal that says no to
/// colour still gets every word through [`plain`].
pub fn ansi(lines: &[Line<'static>]) -> String {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        for span in &line.spans {
            let codes = sgr(&span.style);
            if codes.is_empty() || span.content.is_empty() {
                out.push_str(&span.content);
            } else {
                out.push_str("\x1b[");
                out.push_str(&codes);
                out.push('m');
                out.push_str(&span.content);
                out.push_str("\x1b[0m");
            }
        }
    }
    out
}

/// The same lines with every style dropped: the words a `NO_COLOR` terminal gets.
pub fn plain(lines: &[Line<'static>]) -> String {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        for span in &line.spans {
            out.push_str(&span.content);
        }
    }
    out
}

/// The SGR parameters for one span's style, empty when the span is unstyled.
///
/// Only what the surfaces use is emitted — bold, dim, the three tier colours on
/// the default foreground, and the logo's own colours for the mascot — so the
/// bytes stay few, and a terminal that says no to colour still gets every word
/// through [`plain`].
fn sgr(style: &Style) -> String {
    let mut codes: Vec<String> = Vec::new();
    if style.add_modifier.contains(Modifier::BOLD) {
        codes.push("1".to_string());
    }
    if style.add_modifier.contains(Modifier::DIM) {
        codes.push("2".to_string());
    }
    match style.fg {
        Some(Color::Red) => codes.push("31".to_string()),
        Some(Color::Green) => codes.push("32".to_string()),
        Some(Color::Yellow) => codes.push("33".to_string()),
        // The mascot wears the logo's own colours, which are not among the
        // eight the ledger uses.
        Some(Color::Rgb(red, green, blue)) => codes.push(format!("38;2;{red};{green};{blue}")),
        // The default foreground only needs stating when a modifier precedes it.
        Some(Color::Reset) if !codes.is_empty() => codes.push("39".to_string()),
        _ => {}
    }
    match style.bg {
        // Half blocks put a second colour under one glyph, which only the
        // mascot needs.
        Some(Color::Rgb(red, green, blue)) => codes.push(format!("48;2;{red};{green};{blue}")),
        Some(Color::Reset) if !codes.is_empty() => codes.push("49".to_string()),
        _ => {}
    }
    codes.join(";")
}

#[cfg(test)]
mod tests {
    use super::*;
    use quorgi_core::domain::{AccountId, ProviderId, ResetCard, ResetCards, Status, Unit};

    const NOW: i64 = 1_794_528_000;

    fn now() -> Timestamp {
        Timestamp::from_second(NOW).expect("timestamp")
    }

    fn window(name: &str, left: f64) -> Window {
        Window {
            id: name.to_lowercase(),
            name: name.to_string(),
            primary: false,
            kind: WindowKind::Recurring,
            duration_secs: Some(18_000),
            anchor: None,
            starts_at: None,
            resets_at: Some(now() + jiff::SignedDuration::from_secs(2 * 3_600 + 14 * 60)),
            expires_at: None,
            used: None,
            limit: None,
            remaining: None,
            used_percent: Some(100.0 - left),
            remaining_percent: Some(left),
        }
    }

    fn snapshot(account: &str, provider: &str) -> Snapshot {
        Snapshot {
            account: AccountId::new(account),
            provider: ProviderId::new(provider),
            status: Status::Ok,
            plan: Some("plus".to_string()),
            windows: vec![window("5-hour", 43.0), window("weekly", 12.0)],
            balances: Vec::new(),
            unlimited: false,
            reset_cards: None,
            observed_at: Some(now()),
            source_time: None,
            error: None,
        }
    }

    fn entry<'a>(label: &'a str, provider: &'a str, snapshot: &'a Snapshot) -> Entry<'a> {
        Entry {
            label,
            provider,
            snapshot: Some(snapshot),
            ttl_secs: Some(300),
            refreshing: false,
        }
    }

    /// The reset cards of a snapshot: `count` cards, each lapsing that many seconds
    /// after [`NOW`], or undated. `None` is a detail list the loop never got.
    fn reset_cards(count: u32, offsets: Option<&[Option<i64>]>) -> ResetCards {
        ResetCards {
            count,
            cards: offsets.map(|offsets| {
                offsets
                    .iter()
                    .map(|offset| ResetCard {
                        expires_at: offset.and_then(|at| Timestamp::from_second(NOW + at).ok()),
                        status: "available".to_string(),
                    })
                    .collect()
            }),
        }
    }

    fn view<'a>(entries: &'a [Entry<'a>], display: &'a DisplayConfig) -> View<'a> {
        View {
            entries,
            display,
            now: now(),
            refreshing: false,
            refresh_ready: true,
            spinner_frame: 0,
            notice: None,
            scroll: 0,
            pose: crate::art::Pose::Idle(crate::art::Idle::Rest),
        }
    }

    /// The report as the lines a person reads.
    fn report(view: &View<'_>, width: u16) -> Vec<Line<'static>> {
        lines(view, width)
    }

    /// The same report as plain rows.
    fn rows(view: &View<'_>, width: u16) -> Vec<String> {
        plain(&report(view, width))
            .split('\n')
            .map(str::to_string)
            .collect()
    }

    /// The cell a piece of text starts in, counted in display columns.
    fn start(row: &str, needle: &str) -> usize {
        let mut cells = 0;
        for (byte, character) in row.char_indices() {
            if row[byte..].starts_with(needle) {
                return cells;
            }
            cells += character.width().unwrap_or(0);
        }
        panic!("{needle:?} is not in {row:?}");
    }

    /// The style of the span covering one cell of a line.
    fn style_at(line: &Line<'static>, column: usize) -> Style {
        let mut cells = 0;
        for span in &line.spans {
            let width = width_of(&span.content);
            if column < cells + width {
                return span.style;
            }
            cells += width;
        }
        panic!("no span covers column {column}");
    }

    fn display() -> DisplayConfig {
        DisplayConfig::default()
    }

    #[test]
    fn the_header_names_the_columns_and_one_rule_closes_it() {
        let display = display();
        let lines = report(&view(&[], &display), 80);
        let rows = rows(&view(&[], &display), 80);

        assert_eq!(start(&rows[0], "PROVIDER"), 0);
        assert_eq!(start(&rows[0], "ACCOUNT"), ACCOUNT_AT);
        assert_eq!(start(&rows[0], "WINDOW"), WINDOW_AT);
        assert_eq!(start(&rows[0], "LEFT"), LEFT_AT + 1);
        assert_eq!(start(&rows[0], "TIME"), TIME_AT);
        assert_eq!(start(&rows[0], "S"), STATE_AT);
        assert_eq!(rows[1], "-".repeat(TABLE_CELLS));

        for (row, line) in lines.iter().take(2).enumerate() {
            for column in [0, 13, 27, 42, 48, 63] {
                assert_eq!(
                    style_at(line, column),
                    dim(),
                    "row {row} column {column} is secondary"
                );
            }
        }
    }

    #[test]
    fn the_identity_is_written_once_and_the_rows_below_it_keep_those_cells_blank() {
        let snapshot = snapshot("codex-main", "codex");
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(start(&rows[2], "Codex"), 0);
        assert_eq!(start(&rows[2], "main"), ACCOUNT_AT);
        assert_eq!(rows[2].matches("Codex").count(), 1);
        assert_eq!(rows[2].matches("main").count(), 1);

        for row in &rows[3..4] {
            assert_eq!(
                row[..ACCOUNT_AT].trim(),
                "",
                "a continuation leaves the identity cells empty: {row:?}"
            );
        }
    }

    #[test]
    fn every_column_starts_in_its_cell_and_the_percentage_ends_in_one_edge() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows = vec![window("5-hour", 43.0), window("weekly", 9.0)];
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);

        for row in &rows[2..4] {
            assert_eq!(start(row, "resets"), TIME_AT, "{row:?}");
        }
        assert_eq!(start(&rows[2], "5-hour"), WINDOW_AT);
        assert_eq!(start(&rows[2], "43%"), LEFT_AT + 2);
        assert_eq!(start(&rows[3], "9%"), LEFT_AT + 3);
        assert_eq!(
            start(&rows[2], "43%") + 3,
            start(&rows[3], "9%") + 2,
            "both percentages end in the same cell"
        );
    }

    #[test]
    fn a_percentage_carries_its_tier_and_an_unknown_one_is_uncoloured_dashes() {
        let mut unknown = window("unknown", 50.0);
        unknown.remaining_percent = None;
        unknown.used_percent = None;
        let mut snapshot = snapshot("minimax-lens", "minimax");
        snapshot.windows = vec![
            window("empty", 0.0),
            window("danger", 13.0),
            window("caution", 30.0),
            window("safe", 92.0),
            unknown,
        ];
        let entries = [entry("lens", "minimax", &snapshot)];
        let display = display();
        let lines = report(&view(&entries, &display), 64);
        let rows = rows(&view(&entries, &display), 64);

        // 0% is still a number in the same cells; `--` is the absent one.
        assert_eq!(start(&rows[2], "0%"), LEFT_AT + 3);
        assert_eq!(style_at(&lines[2], LEFT_AT + 3).fg, Some(Color::Red));

        assert_eq!(style_at(&lines[3], LEFT_AT + 2).fg, Some(Color::Red));
        assert_eq!(style_at(&lines[4], LEFT_AT + 2).fg, Some(Color::Yellow));
        assert_eq!(style_at(&lines[5], LEFT_AT + 2).fg, Some(Color::Green));

        assert_eq!(start(&rows[6], "--"), LEFT_AT + 3);
        assert_eq!(
            style_at(&lines[6], LEFT_AT + 3),
            dim(),
            "no tier, no number"
        );
        assert!(
            style_at(&lines[6], LEFT_AT + 3)
                .add_modifier
                .contains(Modifier::DIM)
        );
    }

    #[test]
    fn a_countdown_near_its_reset_takes_the_tier_of_the_span_it_has_left() {
        // The same five-hour span as the fixture: half an hour left is a tenth of it,
        // an hour and a half is three tenths, and three hours is more than half.
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows = [30 * 60, 90 * 60, 3 * 3_600]
            .iter()
            .enumerate()
            .map(|(index, ahead)| Window {
                resets_at: Some(now() + jiff::SignedDuration::from_secs(*ahead)),
                ..window(&format!("w{index}"), 90.0)
            })
            .collect();
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let lines = report(&view(&entries, &display), 64);
        let rows = rows(&view(&entries, &display), 64);

        let at = |row: usize, text: &str| style_at(&lines[row], start(&rows[row], text));

        assert_eq!(at(2, "30m0s").fg, Some(Color::Red));
        assert_eq!(at(3, "1h30m").fg, Some(Color::Yellow));
        assert_eq!(at(4, "3h0m"), dim(), "a distant reset is secondary text");
        assert_eq!(
            at(2, "resets"),
            dim(),
            "the word that names the countdown stays secondary"
        );
    }

    #[test]
    fn a_status_marker_stars_the_identity_row_and_states_itself_underneath() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.status = Status::Unauthenticated;
        snapshot.observed_at = Some(Timestamp::from_second(NOW - 720).expect("timestamp"));
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let lines = report(&view(&entries, &display), 64);
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(start(&rows[2], "*"), STATE_AT, "the S slot is the summary");
        assert_eq!(start(&rows[3], "state"), ACCOUNT_AT);
        assert_eq!(start(&rows[3], "auth!"), ACCOUNT_AT + 7);
        assert!(rows[3].contains("~12m"), "{}", rows[3]);

        let label = style_at(&lines[3], ACCOUNT_AT);
        assert!(label.add_modifier.contains(Modifier::DIM));
        let marker = style_at(&lines[3], ACCOUNT_AT + 7);
        assert!(marker.add_modifier.contains(Modifier::BOLD));
        assert!(!marker.add_modifier.contains(Modifier::DIM));
        assert!(
            marker.fg.is_none(),
            "the state wears the terminal's own ink"
        );

        let age = style_at(&lines[3], ACCOUNT_AT + 7 + 5 + 1);
        assert!(
            age.add_modifier.contains(Modifier::DIM),
            "the age is secondary"
        );

        assert!(
            rows[4].contains("weekly"),
            "the windows still follow the state: {:?}",
            rows
        );
        assert_eq!(rows[2].matches('*').count(), 1, "one star per account");
    }

    #[test]
    fn an_allowance_keeps_one_end_in_the_time_column_and_continues_a_span() {
        let mut snapshot = snapshot("zcode", "zai");
        snapshot.windows = vec![
            Window {
                kind: WindowKind::Allowance,
                id: "key".to_string(),
                name: "key".to_string(),
                starts_at: None,
                expires_at: Some("2027-01-15T08:00:00Z".parse().expect("timestamp")),
                resets_at: None,
                remaining_percent: Some(75.0),
                used_percent: Some(25.0),
                ..window("key", 75.0)
            },
            Window {
                kind: WindowKind::Allowance,
                id: "allowance".to_string(),
                name: "allowance".to_string(),
                starts_at: Some(now() - jiff::SignedDuration::from_secs(3_600)),
                expires_at: Some(now() + jiff::SignedDuration::from_secs(9 * 3_600)),
                resets_at: None,
                remaining_percent: Some(70.0),
                used_percent: Some(30.0),
                ..window("allowance", 70.0)
            },
        ];
        let entries = [entry("starter", "zai", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);

        // One end fits the column, so no arrow and no continuation.
        assert_eq!(start(&rows[2], "01-15 08:00"), TIME_AT);
        assert!(!rows[2].contains('→'), "{:?}", rows[2]);

        // Both ends do not, so the span continues from the time column.
        assert_eq!(start(&rows[3], "allowance"), WINDOW_AT);
        assert!(!rows[3].contains('→'), "{:?}", rows[3]);
        assert_eq!(start(&rows[4], "11-12 23:00 →"), TIME_AT);
        assert_eq!(start(&rows[5], "11-13 09:00"), TIME_AT);
    }

    #[test]
    fn an_account_the_refresh_has_not_reached_says_so_until_the_asking_is_over() {
        let streaming = [Entry {
            label: "main",
            provider: "codex",
            snapshot: None,
            ttl_secs: Some(300),
            refreshing: true,
        }];
        let done = [Entry {
            refreshing: false,
            ..streaming[0]
        }];
        let display = display();

        let text = rows(&view(&streaming, &display), 64).join("\n");
        assert!(text.contains("refreshing…"), "{text}");
        assert!(!text.contains("not refreshed yet"), "{text}");

        let text = rows(&view(&done, &display), 64).join("\n");
        assert!(text.contains("not refreshed yet"), "{text}");
    }

    #[test]
    fn the_label_is_redacted_before_it_reaches_a_column() {
        let snapshot = snapshot("router", "newapi");
        let entries = [entry("lens user@example.com", "newapi", &snapshot)];
        let display = display();
        let text = rows(&view(&entries, &display), 64).join("\n");

        // Twelve account cells cut the marker mid-word; the ellipsis says so, and
        // the address itself never appears.
        assert!(text.contains("[reda"), "{text}");
        assert!(!text.contains("@example"), "{text}");
    }

    #[test]
    fn the_plan_is_the_last_row_of_its_account_below_the_label_column() {
        let snapshot = snapshot("zai-work", "zai");
        let entries = [entry("work", "zai", &snapshot)];
        let display = display();
        let lines = report(&view(&entries, &display), 64);
        let rows = rows(&view(&entries, &display), 64);

        let last = rows.len() - 3;
        assert_eq!(rows[last].trim_end(), "             plan plus");
        assert_eq!(start(&rows[last], "plan"), ACCOUNT_AT);
        assert_eq!(style_at(&lines[last], ACCOUNT_AT), dim());
    }

    #[test]
    fn a_balance_puts_its_amount_where_the_percentage_goes() {
        let mut snapshot = snapshot("anyrouter", "newapi");
        snapshot.windows.clear();
        snapshot.balances = vec![
            Balance {
                value: 12.4,
                unit: Unit::Usd {
                    currency: "USD".to_string(),
                },
            },
            Balance {
                value: 0.0,
                unit: Unit::Usd {
                    currency: "CNY".to_string(),
                },
            },
        ];
        let entries = [entry("router", "newapi", &snapshot)];
        let display = display();
        let lines = report(&view(&entries, &display), 64);
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(start(&rows[2], "balance"), WINDOW_AT);
        assert_eq!(start(&rows[2], "$12.40"), LEFT_AT);
        assert_eq!(start(&rows[3], "¥0.00"), LEFT_AT, "one row per currency");
        assert_eq!(start(&rows[4], "no windows reported"), ACCOUNT_AT);

        let amount = style_at(&lines[2], LEFT_AT);
        assert_eq!(amount, Style::default(), "money is not secondary");
        assert!(
            !rows.iter().any(|row| row.contains('█')),
            "the narrow table draws no balance bar: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains('%')),
            "and no share percentage: {rows:?}"
        );
    }

    #[test]
    fn a_balance_follows_the_windows_of_an_account_that_has_both() {
        // Z.ai is the first provider that reports windows and money together, so the
        // two must not compete for a row: the windows keep their order and the money
        // comes after them, in the same cells a window-less account uses.
        let mut snapshot = snapshot("glm", "zai");
        snapshot.balances = vec![Balance {
            value: 0.0,
            unit: Unit::Usd {
                currency: "CNY".to_string(),
            },
        }];
        let entries = [entry("GLM", "zai", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);
        let lines = report(&view(&entries, &display), 64);

        assert_eq!(start(&rows[2], "5-hour"), WINDOW_AT);
        assert_eq!(start(&rows[3], "weekly"), WINDOW_AT);
        assert_eq!(start(&rows[4], "balance"), WINDOW_AT);
        assert_eq!(start(&rows[4], "¥0.00"), LEFT_AT);
        assert_eq!(
            style_at(&lines[4], LEFT_AT),
            Style::default(),
            "money is not secondary"
        );
        assert_eq!(rows[4].matches("balance").count(), 1);
    }

    #[test]
    fn a_long_amount_continues_under_the_column_it_started_in() {
        let mut snapshot = snapshot("anyrouter", "newapi");
        snapshot.windows.clear();
        snapshot.balances = vec![Balance {
            value: 1234.56,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }];
        let entries = [entry("router", "newapi", &snapshot)];
        let display = DisplayConfig {
            currency: Some("CNY".to_string()),
            ..DisplayConfig::default()
        };
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(start(&rows[2], "$1234.56"), LEFT_AT);
        assert!(
            rows[3].contains("rate)"),
            "the tail continues from the amount column: {:?}",
            rows
        );
        assert_eq!(start(&rows[3], "rate)"), LEFT_AT);
        assert!(!rows[2].contains('…'), "nothing was cut: {:?}", rows);
    }

    #[test]
    fn an_unlimited_account_says_so_where_the_amount_would_be() {
        let mut snapshot = snapshot("anyrouter", "newapi");
        snapshot.windows.clear();
        snapshot.unlimited = true;
        let entries = [entry("router", "newapi", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(start(&rows[2], "balance"), WINDOW_AT);
        assert_eq!(start(&rows[2], "unlimited"), LEFT_AT);
        assert_eq!(start(&rows[3], "no windows reported"), ACCOUNT_AT);
    }

    #[test]
    fn an_account_without_windows_keeps_its_identity_and_states_the_reason() {
        let mut failed = snapshot("codex-main", "codex");
        failed.windows.clear();
        failed.status = Status::Unavailable;
        let failed_entry = entry("main", "codex", &failed);
        let display = display();

        let failed_rows = rows(&view(&[failed_entry], &display), 64);
        assert_eq!(start(&failed_rows[2], "Codex"), 0);
        assert!(
            failed_rows[2].trim_end().starts_with("Codex        main"),
            "{:?}",
            failed_rows[2]
        );
        assert_eq!(start(&failed_rows[4], "no data: unavailable"), ACCOUNT_AT);

        let never = Entry {
            label: "main",
            provider: "codex",
            snapshot: None,
            ttl_secs: Some(300),
            refreshing: false,
        };
        let never_rows = rows(&view(&[never], &display), 64);
        assert_eq!(never_rows[2].trim_end(), "Codex        main");
        assert_eq!(start(&never_rows[3], "not refreshed yet"), ACCOUNT_AT);
    }

    #[test]
    fn reset_cards_count_and_dates_share_one_line() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows.clear();
        snapshot.reset_cards = Some(reset_cards(2, Some(&[Some(86_400), Some(7 * 86_400)])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let lines = report(&view(&entries, &display), 64);
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(
            start(&rows[4], "resets  2 cards · 11-14, 11-20"),
            ACCOUNT_AT
        );
        assert_eq!(style_at(&lines[4], ACCOUNT_AT), dim());
        // The plan follows on the next line: the dates cost no row of their own.
        assert_eq!(start(&rows[5], "plan plus"), ACCOUNT_AT);
    }

    #[test]
    fn one_card_says_the_day_it_lapses() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows.clear();
        snapshot.reset_cards = Some(reset_cards(1, Some(&[Some(86_400)])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(start(&rows[4], "resets  1 card · 11-14"), ACCOUNT_AT);
    }

    #[test]
    fn cards_that_lapse_on_the_same_day_say_that_day_once() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows.clear();
        snapshot.reset_cards = Some(reset_cards(3, Some(&[Some(7 * 86_400); 3])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(start(&rows[4], "resets  3 cards · 11-20"), ACCOUNT_AT);
        assert_eq!(rows[4].matches("11-20").count(), 1, "{}", rows[4]);
    }

    #[test]
    fn a_count_with_no_day_to_show_stands_alone() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows.clear();
        snapshot.reset_cards = Some(reset_cards(2, Some(&[None, None])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let undated = rows(&view(&entries, &display), 64);

        assert_eq!(start(&undated[4], "resets  2 cards"), ACCOUNT_AT);
        assert!(!undated[4].contains("expires"), "{}", undated[4]);

        // A detail list the loop never got is the same line: the count is enough.
        let mut unlisted_snapshot = snapshot.clone();
        unlisted_snapshot.reset_cards = Some(reset_cards(2, None));
        let unlisted_entries = [entry("main", "codex", &unlisted_snapshot)];
        let unlisted = rows(&view(&unlisted_entries, &display), 64);

        assert_eq!(start(&unlisted[4], "resets  2 cards"), ACCOUNT_AT);
        assert!(!unlisted[4].contains("expires"), "{}", unlisted[4]);
        assert_eq!(undated.len(), unlisted.len());
    }

    #[test]
    fn a_count_of_zero_costs_no_row_at_all() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows.clear();
        snapshot.reset_cards = Some(reset_cards(0, Some(&[])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);
        let text = rows.join("\n");

        assert!(!text.contains("resets"), "{text}");
        assert!(!text.contains("expires"), "{text}");
        assert_eq!(start(&rows[4], "plan plus"), ACCOUNT_AT);
    }

    #[test]
    fn the_stacked_form_writes_the_cards_on_one_line_under_the_title() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows.clear();
        snapshot.reset_cards = Some(reset_cards(3, Some(&[Some(7 * 86_400); 3])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 40);

        assert_eq!(start(&rows[1], "no windows reported"), STACK_INDENT);
        assert_eq!(start(&rows[2], "resets  3 cards · 11-20"), STACK_INDENT);
    }

    #[test]
    fn the_report_ends_with_a_blank_line_and_the_age_of_the_newest_snapshot() {
        let snapshot = snapshot("codex-main", "codex");
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 64);

        assert_eq!(rows[rows.len() - 1], "updated 0s ago");
        assert_eq!(rows[rows.len() - 2], "");
        assert!(
            !rows.join("\n").contains("refresh"),
            "a one-shot has no keys to press: {:?}",
            rows
        );
    }

    #[test]
    fn with_no_accounts_the_ledger_is_a_header_and_no_data_yet() {
        let display = display();
        let rows = rows(&view(&[], &display), 80);

        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows[0].starts_with("PROVIDER"));
        assert_eq!(rows[2], "no data yet");
    }

    #[test]
    fn below_64_columns_every_account_stacks_without_a_time_or_state_column() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.windows = vec![window("5-hour", 43.0), window("weekly", 9.0)];
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let rows = rows(&view(&entries, &display), 40);
        let text = rows.join("\n");

        assert!(rows[0].starts_with("Codex · main"), "{text}");
        assert!(
            rows[0].ends_with("plus"),
            "the plan rides the title: {text}"
        );
        assert_eq!(start(&rows[1], "5-hour"), STACK_INDENT);
        assert_eq!(start(&rows[1], "43%"), STACK_VALUE_AT + 2);
        assert_eq!(start(&rows[2], "9%"), STACK_VALUE_AT + 3);

        assert!(!text.contains("resets"), "no time column: {text}");
        assert!(!text.contains('*'), "no state column: {text}");
        assert!(!text.contains("PROVIDER"), "no header either: {text}");
        assert_eq!(rows[rows.len() - 1], "updated 0s ago");
    }

    #[test]
    fn a_status_in_the_stacked_form_is_an_indented_line_under_the_title() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.status = Status::RateLimited;
        snapshot.observed_at = Some(Timestamp::from_second(NOW - 720).expect("timestamp"));
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();
        let lines = report(&view(&entries, &display), 40);
        let rows = rows(&view(&entries, &display), 40);

        assert_eq!(start(&rows[1], "state"), STACK_INDENT);
        assert!(rows[1].contains("⏳"), "{}", rows[1]);
        assert!(rows[1].contains("~12m"), "{}", rows[1]);
        let marker = style_at(&lines[1], start(&rows[1], "⏳"));
        assert!(marker.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn the_table_is_identical_at_64_80_and_120_columns() {
        let mut first = snapshot("codex-main", "codex");
        first.balances = vec![Balance {
            value: 12.4,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }];
        let second = snapshot("glm-work", "zai");
        let entries = [
            entry("main", "codex", &first),
            entry("work", "zai", &second),
        ];
        let display = display();
        let view = view(&entries, &display);

        let narrow = plain(&report(&view, 64));
        assert_eq!(
            narrow,
            plain(&report(&view, 80)),
            "80 columns change nothing"
        );
        assert_eq!(narrow, plain(&report(&view, 120)), "nor do 120");

        for row in narrow.split('\n') {
            assert!(width_of(row) <= TABLE_CELLS, "{row:?} stays in the table");
        }
    }

    #[test]
    fn no_cell_is_drawn_in_a_colour_outside_the_palette_or_on_a_background() {
        let mut snapshot = snapshot("codex-main", "codex");
        snapshot.status = Status::Unauthenticated;
        snapshot.balances = vec![Balance {
            value: 12.4,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }];
        let entries = [entry("main", "codex", &snapshot)];
        let display = display();

        for line in report(&view(&entries, &display), 64) {
            for span in &line.spans {
                assert!(
                    matches!(
                        span.style.fg,
                        None | Some(Color::Reset | Color::Red | Color::Yellow | Color::Green)
                    ),
                    "one of the three tiers or the terminal's own ink: {:?}",
                    span.style.fg
                );
                assert_eq!(span.style.bg, None, "no background colour is set");
            }
        }
    }

    #[test]
    fn ansi_marks_bold_dim_and_the_tiers_and_plain_carries_no_escape_byte() {
        let lines = vec![Line::from(vec![
            Span::styled("title", Style::default().add_modifier(Modifier::BOLD)),
            Span::styled("dimmed", dim()),
            Span::styled("safe", Style::default().fg(Color::Green)),
            Span::styled("raw", Style::default()),
        ])];

        assert_eq!(
            ansi(&lines),
            "\x1b[1mtitle\x1b[0m\x1b[2;39mdimmed\x1b[0m\x1b[32msafe\x1b[0mraw"
        );
        assert_eq!(plain(&lines), "titledimmedsaferaw");
        assert!(!plain(&lines).contains('\x1b'));
    }
}
