//! `quorgi pane`: the detail view — every account, every window, drawn in a terminal.
//!
//! Two halves, deliberately apart:
//!
//! - [`render`] is a pure function. It takes the entries (accounts in configuration
//!   order with their stored snapshots), the `[display]` settings, one clock reading,
//!   and a width and height; it returns the lines of one frame. It reads no file,
//!   opens no socket and draws no cursor, so a test can assert the exact characters
//!   and colours of every state without a terminal. Each account gets a card: a border
//!   with the title, the windows, the money and the reset cards inside it, two cards
//!   side by side on a wide terminal and one on a narrow one.
//! - [`run`] is the event loop. It loads the snapshots, draws the first frame from
//!   what is on disk, starts one refresh through the same coordinator `refresh` uses,
//!   and redraws when that finishes. The pane itself never writes a snapshot: the
//!   coordinator does, exactly as it does for the other commands.
//!
//! The first frame comes from the cache on purpose — opening the pane is not a reason
//! to wait for a socket. The refresh it then asks for is explicit, because a person
//! opened the pane: it may run inside the TTL, but it still takes the account lock and
//! still respects the coordinator's gates. One of those gates is the minimum interval,
//! and while it holds the footer drops the `r refresh` hint: the pane offers a key
//! only while it would work, and a press it would refuse is ignored without a word.
//!
//! When stdout is not a terminal there is nothing to draw on, so the command degrades
//! to the same text `get` prints and exits 0: a pipe gets bytes, not escape codes.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use jiff::Timestamp;
use ratatui::backend::CrosstermBackend;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};

#[cfg(test)]
use ratatui::backend::TestBackend;

use quorgi_core::clock::SystemClock;
use quorgi_core::config::{Config, DisplayConfig};
use quorgi_core::coordinator::{Coordinator, Trigger, explicit_allowed};
use quorgi_core::domain::{Account, Balance, Snapshot, Status, Unit, Window, WindowKind};
use quorgi_core::freshness::Freshness;
use quorgi_core::normalise::{self, format_age, format_countdown, format_percent, status_marker};
use quorgi_core::redact::redact;
use quorgi_core::state::{CoordinationState, StateStore};
use quorgi_core::store::SnapshotStore;
use quorgi_providers::http::ReqwestClient;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::Environment;

// --- the frame ---------------------------------------------------------------

/// The label column inside a card, in cells. Window names, `balance`, `state` and
/// the times under them all start here; a longer name is cut with an ellipsis.
const CARD_NAME_CELLS: usize = 12;
/// Every card draws the same ten-cell bar. A card is a fixed frame, so a wider
/// terminal buys more columns rather than a longer bar.
const CARD_BAR_CELLS: usize = 10;
/// The bar answers "how much", the percentage answers "how much, exactly"; two cells
/// keep the two from reading as one number.
const CARD_BAR_GAP: usize = 2;
/// `"  43%"` or `"43.5%"`, right aligned so the column does not wobble.
const PERCENT_CELLS: usize = 5;
/// `" left"`, held open for an unknown value too so the time behind it keeps its cell.
const LEFT_CELLS: usize = 5;
/// Name, bar, gap, percentage, `left`: what one window row spends before its time.
const CARD_VALUE_CELLS: usize =
    CARD_NAME_CELLS + CARD_BAR_CELLS + CARD_BAR_GAP + PERCENT_CELLS + LEFT_CELLS;
/// Blank cells between the two cards of a wide frame.
const COLUMN_GAP: usize = 2;
/// Narrower than this and two cards stop being two readable cards.
const TWO_COLUMN_MIN_WIDTH: usize = 94;
/// `| ` and ` |`: what a card spends on its border.
const CARD_BORDER_CELLS: usize = 4;
/// Narrower than this and there is no card left to draw.
const CARD_MIN_WIDTH: usize = 8;
/// How often the loop wakes up with no input, to move countdowns along and to turn
/// the spinner. The spinner follows this clock and not the keypresses, so a held key
/// cannot spin it faster than a person can read.
const TICK: Duration = Duration::from_millis(250);
/// The frames of the running spinner, in order.
///
/// Every glyph is one cell wide, so the key group cannot shift the rest of the footer
/// as it turns; [`next_frame`] relies on the length, not on the glyphs.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// One account as the renderer sees it: the caller has already chosen the accounts
/// and their order, and read their snapshots.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    /// The account label, not the id: the pane is for reading.
    pub label: &'a str,
    pub provider: &'a str,
    /// `None` when nothing was ever stored for the account.
    pub snapshot: Option<&'a Snapshot>,
    /// The TTL the account is judged against, for the stale mark.
    pub ttl_secs: Option<u64>,
    /// A refresh for this account is running now. The pane says so once in its
    /// footer; the streamed ledger says it per account, in the row itself.
    pub refreshing: bool,
}

/// Everything one frame is built from, gathered so the renderer has one input.
pub struct View<'a> {
    pub entries: &'a [Entry<'a>],
    pub display: &'a DisplayConfig,
    pub now: Timestamp,
    /// True while a refresh is running; the footer says so and the pane keeps drawing.
    pub refreshing: bool,
    /// Whether `r` would reach a provider now — the coordinator's own explicit rule,
    /// asked before the key is offered. False only when no enabled account can be
    /// reached; one blocked account must not disable a key that refreshes all of them.
    /// A false value hides the hint rather than naming a reason, and the loop drops
    /// the press.
    pub refresh_ready: bool,
    /// Which spinner glyph the running state draws.
    pub spinner_frame: u8,
    /// What the last refresh said when it could not finish, if anything.
    pub notice: Option<&'a str>,
}

/// The whole frame: one card per account from the top, the footer on the last line.
///
/// Nothing is read here and nothing is written; the output depends only on the
/// argument values, which is what makes every case below assertable.
///
/// The frame is laid out once, before a cell is drawn: the width picks a mode (two
/// columns, one column with the time beside the numbers, or one column cut down to
/// names and percentages), the longest time in the frame decides whether a window
/// can carry its countdown on the same row, and every card is then built to that one
/// measurement. Cards are paired in configuration order, aligned on their top border,
/// and the next pair starts below the taller of the two.
pub fn render(view: &View<'_>, width: u16, height: u16) -> Vec<Line<'static>> {
    let cells = width as usize;
    let lines = height as usize;

    if lines == 0 {
        return Vec::new();
    }

    let footer_line = footer(view, width);

    if cells < CARD_MIN_WIDTH {
        return fit(Vec::new(), footer_line, lines);
    }

    let frame = frame(view, cells);

    // Too short for a whole card: the first account's title and as much of it as
    // fits, without a border. A box cut down to one line says nothing a title does not.
    if lines < 5 {
        let style = CardStyle::plain(cells, &frame.geometry);
        let first: Vec<Line<'static>> = frame
            .prepared
            .first()
            .map(|item| card_lines(item, &style, view.display))
            .unwrap_or_default();
        return fit(
            first.into_iter().take(lines - 1).collect(),
            footer_line,
            lines,
        );
    }

    let mut content: Vec<Line<'static>> = Vec::new();
    let mut room = lines - 1;
    let mut at = 0;
    let mut counted = false;

    while at < frame.cards.len() {
        let end = (at + frame.geometry.columns).min(frame.cards.len());
        let pair = frame.cards[at..end].iter().map(Vec::len).max().unwrap_or(0);
        // One spare line is what tells a person that more accounts exist, so a pair
        // that would swallow it is not placed at all.
        let reserve = usize::from(end < frame.cards.len());

        if pair + reserve <= room {
            content.extend(stack(&frame.cards[at..end], &frame.geometry));
            room -= pair;
            at = end;
            continue;
        }

        // Taller than what is left. A card that starts the frame is cut and says so;
        // one that would come after other cards is not started at all.
        if content.is_empty() {
            let cut: Vec<Vec<Line<'static>>> = (at..end)
                .map(|index| cut_card(&frame.cards[index], &frame.styles[index], room))
                .collect();
            content.extend(stack(&cut, &frame.geometry));
            room = 0;
            counted = true;
        }
        break;
    }

    if !counted && at < frame.cards.len() && room > 0 {
        content.push(dim_line(
            0,
            &format!(
                "\u{2026} {} hidden",
                plural(frame.cards.len() - at, "account")
            ),
            width,
        ));
    }

    fit(content, footer_line, lines)
}

/// One frame's cards before they are placed (named for the cards, not the ratatui
/// [`Frame`] that draws them): the accounts in the order they will be
/// read, the geometry the width picked, and one card's lines and style per account.
struct FrameCards<'a> {
    prepared: Vec<Prepared<'a>>,
    geometry: Geometry,
    styles: Vec<CardStyle>,
    cards: Vec<Vec<Line<'static>>>,
}

/// Builds every account's card to one frame-wide measurement. The width picks the
/// geometry once — so the cards of one frame never disagree about where the bar, the
/// percentage and the time sit — and every card is laid out before a line is placed.
fn frame<'a>(view: &View<'a>, width: usize) -> FrameCards<'a> {
    let prepared: Vec<Prepared<'_>> = groups(view.entries)
        .into_iter()
        .flatten()
        .map(|entry| prepare(entry, view.now))
        .collect();

    let time_cells = prepared
        .iter()
        .flat_map(|item| item.rows.iter())
        .map(|row| width_of(&row.time))
        .max()
        .unwrap_or(0);
    let geometry = Geometry::measure(width, time_cells);

    let styles: Vec<CardStyle> = (0..prepared.len())
        .map(|index| CardStyle::card(geometry.width_for(index), &geometry))
        .collect();
    let cards: Vec<Vec<Line<'static>>> = prepared
        .iter()
        .zip(&styles)
        .map(|(item, style)| card_lines(item, style, view.display))
        .collect();

    FrameCards {
        prepared,
        geometry,
        styles,
        cards,
    }
}

/// Draws one frame. The only thing this adds to [`render`] is the area ratatui
/// already knows, so the event loop never computes layout twice.
pub fn draw(frame: &mut Frame<'_>, view: &View<'_>) {
    let area = frame.area();
    let lines = render(view, area.width, area.height);
    frame.render_widget(Paragraph::new(lines), area);
}

/// One account's rows with the variable text already resolved: the marks that belong
/// to the account, and one row per window.
struct Prepared<'a> {
    entry: &'a Entry<'a>,
    snapshot: Option<&'a Snapshot>,
    /// The status marker and the stale age, in the order they are shown.
    marks: Vec<Mark>,
    /// Empty when the snapshot carries no window.
    rows: Vec<Row>,
}

/// One window as the card draws it.
struct Row {
    /// Already redacted; cut to the label column when it is drawn.
    name: String,
    percent: Option<f64>,
    /// When it resets, or the span an allowance covers; empty when there is neither.
    time: String,
}

/// A word in the status row. The marker is the account's state; the age is how old
/// the state is, and reads as secondary.
struct Mark {
    text: String,
    status: bool,
}

fn prepare<'a>(entry: &'a Entry<'a>, now: Timestamp) -> Prepared<'a> {
    let snapshot = entry.snapshot;

    let mut marks = Vec::new();
    if let Some(snapshot) = snapshot {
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
    }

    let rows = snapshot
        .map(|snapshot| {
            snapshot
                .windows
                .iter()
                .map(|window| Row {
                    name: redact(&window.name).trim().to_string(),
                    percent: window.remaining_percent,
                    time: detail(window, now),
                })
                .collect()
        })
        .unwrap_or_default();

    Prepared {
        entry,
        snapshot,
        marks,
        rows,
    }
}

/// Accounts of one provider, in the order that provider first appears.
///
/// Configuration order is the base order; grouping only moves two accounts of the
/// same provider together, so a provider's accounts stay in the order they were
/// written and providers stay in the order a person wrote them.
pub(crate) fn groups<'a>(entries: &'a [Entry<'a>]) -> Vec<Vec<&'a Entry<'a>>> {
    let mut index: BTreeMap<&str, usize> = BTreeMap::new();
    let mut groups: Vec<Vec<&Entry<'_>>> = Vec::new();

    for entry in entries {
        match index.get(entry.provider) {
            Some(&at) => groups[at].push(entry),
            None => {
                index.insert(entry.provider, groups.len());
                groups.push(vec![entry]);
            }
        }
    }

    groups
}

/// What one frame's width decides for every card in it.
///
/// The mode is chosen once, from the frame width and the longest time in it, so the
/// cards of one frame never disagree about where the bar, the percentage and the time
/// sit. A card is a fixed frame: a wider terminal buys more columns, never a longer
/// bar, and nothing inside a card is re-measured per row.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    /// One or two cards side by side.
    columns: usize,
    /// Blank cells between the cards; zero when there is one column.
    gap: usize,
    /// The left card's width, and the right card's. They differ by one cell in an odd
    /// frame, and the odd cell goes to the right card.
    left: usize,
    right: usize,
    /// Whether a window row has room for the ten-cell bar.
    bar: bool,
    /// Whether the time hangs under the numbers instead of sitting beside them.
    tall: bool,
    /// Whether the time is drawn at all.
    time: bool,
}

impl Geometry {
    fn measure(width: usize, time_cells: usize) -> Self {
        if width >= TWO_COLUMN_MIN_WIDTH {
            let left = (width - COLUMN_GAP) / 2;
            let right = width - COLUMN_GAP - left;
            let content = left.saturating_sub(CARD_BORDER_CELLS);
            return Self {
                columns: 2,
                gap: COLUMN_GAP,
                left,
                right,
                bar: content >= CARD_VALUE_CELLS,
                tall: true,
                time: content >= CARD_NAME_CELLS + time_cells,
            };
        }

        let content = width.saturating_sub(CARD_BORDER_CELLS);
        let bar = content >= CARD_VALUE_CELLS;
        // One column keeps the time beside the numbers while it fits. Narrower, the
        // time moves to its own row; narrower again, the bar goes first, because the
        // percentage still answers the question the bar only illustrates.
        let (tall, time) = if !bar {
            (false, false)
        } else if content >= CARD_VALUE_CELLS + CARD_BAR_GAP + time_cells {
            (false, true)
        } else if content >= CARD_NAME_CELLS + time_cells {
            (true, true)
        } else {
            (false, false)
        };

        Self {
            columns: 1,
            gap: 0,
            left: width,
            right: width,
            bar,
            tall,
            time,
        }
    }

    /// The width of the card in one column of a row.
    fn width_for(&self, column: usize) -> usize {
        if column.is_multiple_of(2) {
            self.left
        } else {
            self.right
        }
    }
}

/// One card's own measurements: its width, the cells inside its border, and which of
/// the frame's decisions apply to it.
#[derive(Debug, Clone, Copy)]
struct CardStyle {
    width: usize,
    content: usize,
    /// The label column; narrower than [`CARD_NAME_CELLS`] only in a squeezed card.
    name_cells: usize,
    bar: bool,
    tall: bool,
    time: bool,
    bordered: bool,
    /// One column saves a row by writing the title into the top border.
    title_in_border: bool,
}

impl CardStyle {
    /// A card with its border, placed in the frame.
    fn card(width: usize, geometry: &Geometry) -> Self {
        Self::new(width, geometry, true, geometry.columns == 1)
    }

    /// The first account's rows without a border, for a frame too short for a card.
    fn plain(width: usize, geometry: &Geometry) -> Self {
        Self::new(width, geometry, false, false)
    }

    fn new(width: usize, geometry: &Geometry, bordered: bool, title_in_border: bool) -> Self {
        let inset = if bordered { CARD_BORDER_CELLS } else { 0 };
        let content = width.saturating_sub(inset);
        Self {
            width,
            content,
            name_cells: CARD_NAME_CELLS.min(content.saturating_sub(PERCENT_CELLS + LEFT_CELLS)),
            bar: geometry.bar,
            tall: geometry.tall,
            time: geometry.time,
            bordered,
            title_in_border,
        }
    }
}

/// Every line of one card, top border first.
///
/// The order inside the border is the account's: who it is, what state it is in, what
/// each window costs, what is left to spend, and when the resets expire. A balance
/// comes before the "no windows reported" note, so an account that reports only money
/// reads as one block rather than as a failure with a number under it.
fn card_lines(
    item: &Prepared<'_>,
    style: &CardStyle,
    display: &DisplayConfig,
) -> Vec<Line<'static>> {
    let title = title_of(item.entry);
    let plan = plan_of(item.entry);
    let mut lines: Vec<Line<'static>> = Vec::new();

    if style.title_in_border {
        lines.push(titled_border(&title, &plan, style));
    } else {
        if style.bordered {
            lines.push(border(style));
        }
        lines.push(framed(style, title_spans(&title, &plan, style.content)));
    }

    if !item.marks.is_empty() {
        lines.push(framed(style, mark_spans(item, style)));
    }

    match item.snapshot {
        None => lines.push(framed(style, vec![note("not refreshed yet", style)])),
        Some(snapshot) => {
            if item.rows.is_empty() {
                lines.extend(balance_lines(snapshot, display, style));
                lines.push(framed(style, vec![note(&empty_note(snapshot), style)]));
            } else {
                for row in &item.rows {
                    lines.push(framed(
                        style,
                        value_spans(&row.name, row.percent, &row.time, style),
                    ));
                    if style.tall && style.time && !row.time.is_empty() {
                        lines.push(framed(style, time_spans(&row.time, style)));
                    }
                }
                lines.extend(balance_lines(snapshot, display, style));
            }
            lines.extend(reset_card_lines(snapshot, style));
        }
    }

    if style.bordered {
        lines.push(border(style));
    }

    lines
}

/// `Codex · main`: the provider a person configured, and the label they gave it.
fn title_of(entry: &Entry<'_>) -> String {
    format!(
        "{} · {}",
        provider_name(entry.provider),
        redact(entry.label).trim()
    )
}

fn plan_of(entry: &Entry<'_>) -> String {
    entry
        .snapshot
        .and_then(|snapshot| snapshot.plan.as_deref())
        .map(redact)
        .unwrap_or_default()
}

/// The title in bold, the plan dim against the right edge when it fits beside it.
fn title_spans(title: &str, plan: &str, room: usize) -> Vec<Span<'static>> {
    let title = fit_cells(title, room);
    let title_cells = width_of(&title);
    let plan_cells = width_of(plan);
    // One space between the two is the minimum; less than that is no plan at all.
    let show_plan = !plan.is_empty() && title_cells + plan_cells + 2 <= room;

    let mut spans = vec![Span::styled(
        title,
        Style::default().add_modifier(Modifier::BOLD),
    )];
    let padding = if show_plan {
        room - title_cells - plan_cells
    } else {
        room - title_cells
    };
    spans.push(Span::raw(" ".repeat(padding)));
    if show_plan {
        spans.push(Span::styled(plan.to_string(), dim()));
    }
    spans
}

/// `+- title ... plan -+`: a single-column card carries its title on the top border
/// and saves the row the title would have taken.
fn titled_border(title: &str, plan: &str, style: &CardStyle) -> Line<'static> {
    let inner = style.width.saturating_sub(6);
    let mut spans = vec![Span::styled("+- ", dim())];
    spans.extend(title_spans(title, plan, inner));
    spans.push(Span::styled(" -+", dim()));
    Line::from(spans)
}

fn border(style: &CardStyle) -> Line<'static> {
    Line::from(Span::styled(
        format!("+{}+", "-".repeat(style.width.saturating_sub(2))),
        dim(),
    ))
}

/// One row inside the border: the two border cells, the content, and the blanks that
/// make every row of a card the same width.
fn framed(style: &CardStyle, content: Vec<Span<'static>>) -> Line<'static> {
    if !style.bordered {
        return Line::from(content);
    }

    let used: usize = content.iter().map(|span| width_of(&span.content)).sum();
    let mut spans = vec![Span::styled("| ", dim())];
    spans.extend(content);
    if used < style.content {
        spans.push(Span::raw(" ".repeat(style.content - used)));
    }
    spans.push(Span::styled(" |", dim()));
    Line::from(spans)
}

/// The status row: the marker is the account's state and stays at normal brightness,
/// the age is secondary. The border does not change with either.
fn mark_spans(item: &Prepared<'_>, style: &CardStyle) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(
        pad("state".to_string(), style.name_cells),
        dim(),
    )];
    let mut room = style.content.saturating_sub(style.name_cells);

    for (index, mark) in item.marks.iter().enumerate() {
        let text = if index == 0 {
            mark.text.clone()
        } else {
            format!(" {}", mark.text)
        };
        let wanted = width_of(&text);
        let fitted = fit_cells(&text, room);
        if fitted.is_empty() {
            break;
        }
        let used = width_of(&fitted);
        spans.push(if mark.status {
            Span::styled(fitted, Style::default().add_modifier(Modifier::BOLD))
        } else {
            Span::styled(fitted, dim())
        });
        if used < wanted {
            break;
        }
        room -= used;
    }

    spans
}

/// One window's numbers: name, bar, percentage. The time joins them here only in a
/// single-column card that is wide enough; otherwise it gets its own row.
fn value_spans(
    name: &str,
    percent: Option<f64>,
    time: &str,
    style: &CardStyle,
) -> Vec<Span<'static>> {
    let mut spans = vec![Span::raw(pad(
        fit_cells(name, style.name_cells),
        style.name_cells,
    ))];

    if style.bar {
        match percent.filter(|value| value.is_finite()) {
            Some(value) => spans.extend(bar_spans(value, CARD_BAR_CELLS)),
            // An unknown value keeps the slot empty: a drawn bar would claim a number
            // the snapshot does not have.
            None => spans.push(Span::raw(" ".repeat(CARD_BAR_CELLS))),
        }
        spans.push(Span::raw(" ".repeat(CARD_BAR_GAP)));
    }

    let tone = Style::default().fg(tier(percent).unwrap_or(Color::Reset));
    match format_percent(percent) {
        Some(text) => {
            spans.push(Span::styled(format!("{text:>PERCENT_CELLS$}"), tone));
            spans.push(Span::styled(" left", dim()));
        }
        None => {
            // The word `left` keeps its cells even here, so the time behind it stays
            // in its column instead of sliding left on one row.
            spans.push(Span::styled(format!("{:>PERCENT_CELLS$}", "--"), dim()));
            spans.push(Span::raw(" ".repeat(LEFT_CELLS)));
        }
    }

    if !style.tall && style.time && !time.is_empty() {
        let room = style
            .content
            .saturating_sub(CARD_VALUE_CELLS + CARD_BAR_GAP);
        if room > 0 {
            spans.push(Span::raw(" ".repeat(CARD_BAR_GAP)));
            spans.push(Span::styled(fit_cells(time, room), dim()));
        }
    }

    spans
}

/// The time under a window's numbers, starting where the bar starts.
fn time_spans(time: &str, style: &CardStyle) -> Vec<Span<'static>> {
    let room = style.content.saturating_sub(style.name_cells);
    vec![
        Span::raw(" ".repeat(style.name_cells)),
        Span::styled(fit_cells(time, room), dim()),
    ]
}

/// A dim sentence in the card, from the first cell: `no windows reported`.
fn note(text: &str, style: &CardStyle) -> Span<'static> {
    Span::styled(fit_cells(text, style.content), dim())
}

/// `label` in the label column, the value beside it.
fn labelled(label: &str, value: &str, style: &CardStyle) -> Vec<Span<'static>> {
    let room = style.content.saturating_sub(style.name_cells);
    vec![
        Span::styled(
            pad(fit_cells(label, style.name_cells), style.name_cells),
            dim(),
        ),
        Span::styled(fit_cells(value, room), dim()),
    ]
}

/// The line under a labelled row, aligned with the label's value.
fn continuation(value: &str, style: &CardStyle) -> Vec<Span<'static>> {
    labelled("", value, style)
}

/// The bar, filled from the left by the remaining share, coloured in three tiers.
///
/// An unknown percentage draws no bar at all: an empty bar and a full one both claim
/// a number the snapshot does not have.
fn bar_spans(remaining: f64, cells: usize) -> Vec<Span<'static>> {
    let filled = ((remaining.clamp(0.0, 100.0) / 100.0) * cells as f64).round() as usize;
    let filled = filled.min(cells);
    let colour = tier(Some(remaining)).unwrap_or(Color::Reset);

    vec![
        Span::styled("█".repeat(filled), Style::default().fg(colour)),
        Span::styled("░".repeat(cells - filled), dim()),
    ]
}

/// Secondary text: the terminal's own foreground, dimmed.
///
/// A palette index such as dark gray is a guess about the background — under a Herdr
/// theme that index can land close enough to the pane's background for the words to
/// disappear. `Reset` keeps the theme's own ink (light on a dark theme, dark on a
/// light one) and `DIM` only backs off its intensity, so it reads everywhere.
pub(crate) fn dim() -> Style {
    Style::default()
        .fg(Color::Reset)
        .add_modifier(Modifier::DIM)
}

/// Three tiers, and only inside the pane: remaining below 15% is dangerous, below
/// 40% wants attention, and the rest is safe. A terminal without colour still reads
/// the percentage, which is the same answer.
pub(crate) fn tier(remaining: Option<f64>) -> Option<Color> {
    let remaining = remaining?;
    Some(if remaining < 15.0 {
        Color::Red
    } else if remaining < 40.0 {
        Color::Yellow
    } else {
        Color::Green
    })
}

/// When a window resets, or the span an allowance covers.
fn detail(window: &Window, now: Timestamp) -> String {
    if window.kind == WindowKind::Allowance {
        // A granted quota usually names an expiry and no start, so the single end it
        // has is printed alone rather than behind an arrow with nothing before it.
        return match (window.starts_at, window.expires_at) {
            (Some(start), Some(end)) => {
                format!("{start} → {end}", start = stamp(start), end = stamp(end))
            }
            (Some(at), None) | (None, Some(at)) => stamp(at),
            (None, None) => String::new(),
        };
    }

    match window.resets_at {
        Some(resets_at) => format!(
            "resets in {}",
            format_countdown(resets_at.as_second() - now.as_second())
        ),
        None => String::new(),
    }
}

fn stamp(at: Timestamp) -> String {
    at.strftime("%m-%d %H:%M").to_string()
}

/// What a card says when the provider sent no window at all: three different states,
/// never one blank row.
pub(crate) fn empty_note(snapshot: &Snapshot) -> String {
    if snapshot.status == Status::Ok {
        "no windows reported".to_string()
    } else {
        format!("no data: {}", snapshot.status.as_str())
    }
}

/// Balances in the currency the provider stated, or converted when `[display]` says
/// how. A conversion that is configured but has no rate is left alone and says why.
/// An uncapped account has no amount, but the statement is still a row: without one,
/// the account would show only "no windows reported" and read as a failed refresh.
///
/// When a window's spend can be totalled with a balance, the share gets the same bar
/// in the same column the window bars use, and the amount moves to its own row: a
/// long conversion then cannot squeeze the bar, and the share cannot be mistaken for
/// a window's quota. Balances of different currencies never share a ratio, so they
/// never share a row.
fn balance_lines(
    snapshot: &Snapshot,
    display: &DisplayConfig,
    style: &CardStyle,
) -> Vec<Line<'static>> {
    let balances: Vec<&Balance> = snapshot
        .balances
        .iter()
        .filter(|balance| balance.value.is_finite())
        .collect();
    if balances.is_empty() {
        return if snapshot.unlimited {
            vec![framed(style, labelled("balance", "unlimited", style))]
        } else {
            Vec::new()
        };
    }

    let texts: Vec<String> = balances
        .iter()
        .map(|balance| balance_text(balance, display))
        .collect();

    let share = balance_share(snapshot).filter(|share| share.is_finite());
    match share.filter(|_| style.bar) {
        Some(share) => {
            let mut lines = vec![framed(
                style,
                value_spans("balance", Some(share), "", style),
            )];
            lines.extend(
                texts
                    .iter()
                    .map(|text| framed(style, continuation(text, style))),
            );
            lines
        }
        None => texts
            .iter()
            .enumerate()
            .map(|(index, text)| {
                framed(
                    style,
                    if index == 0 {
                        labelled("balance", text, style)
                    } else {
                        continuation(text, style)
                    },
                )
            })
            .collect(),
    }
}

/// The balance as a percentage of what the account may still spend: what the
/// shortest window with a used amount has spent, plus the balance itself, is the
/// total.
///
/// The shortest window is the closest thing the snapshot has to "the current rate";
/// a weekly figure would understate a busy afternoon. The spend and the balance must
/// carry the same unit — money cannot be totalled with credits — and a total of zero
/// has no share to draw.
fn balance_share(snapshot: &Snapshot) -> Option<f64> {
    let balances: Vec<&Balance> = snapshot
        .balances
        .iter()
        .filter(|balance| balance.value.is_finite())
        .collect();

    let shortest = |window: &Window| {
        (
            window.duration_secs.unwrap_or(u64::MAX),
            window
                .resets_at
                .map(|at| at.as_second())
                .unwrap_or(i64::MAX),
        )
    };
    let spend = snapshot
        .windows
        .iter()
        .enumerate()
        .filter_map(|(index, window)| {
            let used = window
                .used
                .as_ref()
                .filter(|used| used.value.is_finite() && used.value >= 0.0)?;
            balances
                .iter()
                .any(|balance| balance.unit == used.unit)
                .then_some((shortest(window), index, used))
        });
    let (_, _, used) = spend.min_by_key(|(span, index, _)| (*span, *index))?;
    let balance = balances.iter().find(|balance| balance.unit == used.unit)?;

    let total = used.value + balance.value;
    (total > 0.0).then_some(balance.value / total * 100.0)
}

pub(crate) fn balance_text(balance: &Balance, display: &DisplayConfig) -> String {
    let original = normalise::format_amount(balance.value, &balance.unit);

    let Unit::Usd { currency } = &balance.unit else {
        return original;
    };
    let Some(target) = display.currency.as_deref() else {
        return original;
    };
    if target == currency {
        return original;
    }

    match display.conversion(currency) {
        Some((target, rate)) => {
            let converted = normalise::format_amount(
                balance.value * rate,
                &Unit::Usd {
                    currency: target.to_string(),
                },
            );
            format!("{original} → {converted} ({target})")
        }
        None => format!("{original} (no {currency}→{target} rate)"),
    }
}

/// `resets  2 cards` and, below it, `expires 11-06, 11-13`. The details are read-only
/// (D5), so a card list that is missing only ever costs the dates, never the count;
/// a count of zero costs no row at all.
fn reset_card_lines(snapshot: &Snapshot, style: &CardStyle) -> Vec<Line<'static>> {
    let Some(cards) = snapshot.reset_cards.as_ref() else {
        return Vec::new();
    };
    if cards.count == 0 {
        return Vec::new();
    }

    let mut lines = vec![framed(
        style,
        labelled("resets", &plural(cards.count as usize, "card"), style),
    )];

    let expires: Vec<String> = cards
        .cards
        .iter()
        .flatten()
        .filter_map(|card| card.expires_at)
        .map(|at| at.strftime("%m-%d").to_string())
        .collect();
    if !expires.is_empty() {
        lines.push(framed(
            style,
            labelled("expires", &expires.join(", "), style),
        ));
    }

    lines
}

pub(crate) fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// A one-line note, indented, in the terminal's dim colour.
fn dim_line(indent: usize, text: &str, width: u16) -> Line<'static> {
    let room = (width as usize).saturating_sub(indent);
    let text = fit_cells(text, room);
    Line::from(Span::styled(format!("{}{text}", " ".repeat(indent)), dim()))
}

/// Lays cards side by side, one row of each at a time. A shorter card leaves blanks
/// beside the taller one: the pair is one piece of reading, not a waterfall.
fn stack(cards: &[Vec<Line<'static>>], geometry: &Geometry) -> Vec<Line<'static>> {
    let height = cards.iter().map(Vec::len).max().unwrap_or(0);

    (0..height)
        .map(|row| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (column, lines) in cards.iter().enumerate() {
                if column > 0 {
                    spans.push(Span::raw(" ".repeat(geometry.gap)));
                }
                match lines.get(row) {
                    Some(line) => spans.extend(line.spans.iter().cloned()),
                    None => spans.push(Span::raw(" ".repeat(geometry.width_for(column)))),
                }
            }
            Line::from(spans)
        })
        .collect()
}

/// A card cut to the rows that are left, closed by a border that counts what is
/// missing. The border is the promise that the card is whole; a cut card must not
/// keep it.
fn cut_card(lines: &[Line<'static>], style: &CardStyle, rows: usize) -> Vec<Line<'static>> {
    if rows == 0 || lines.len() <= rows {
        return lines.to_vec();
    }

    let keep = rows - 1;
    let mut cut: Vec<Line<'static>> = lines[..keep].to_vec();
    cut.push(cap(style.width, lines.len() - keep));
    cut
}

/// `+... 5 rows hidden ...........................+`.
fn cap(width: usize, hidden: usize) -> Line<'static> {
    let head = format!("+... {} hidden ", plural(hidden, "row"));
    let dots = width.saturating_sub(width_of(&head) + 1);
    Line::from(Span::styled(format!("{head}{}+", ".".repeat(dots)), dim()))
}

/// The keys on the left, the age of the data on the right.
///
/// The key group has three states, and a hint the pane cannot honour is worse than no
/// hint at all: `r refresh` is offered only while a refresh would reach a provider,
/// `⠋ refreshing` says one is in flight, and while the interval blocks the request the
/// hint is simply gone. All three live in the left group so a narrow terminal drops
/// the age rather than the state.
fn footer(view: &View<'_>, width: u16) -> Line<'static> {
    let left = keys(view);
    let left_cells: usize = left
        .iter()
        .map(|span| width_of(span.content.as_ref()))
        .sum();
    let right = if let Some(notice) = view.notice {
        notice.to_string()
    } else {
        match newest(view.entries) {
            Some(at) => {
                let age = view.now.as_second().saturating_sub(at.as_second()).max(0);
                format!("updated {} ago", format_age(age))
            }
            None => "no data yet".to_string(),
        }
    };

    let room = (width as usize).saturating_sub(left_cells);
    let right = if room >= width_of(&right) + 2 {
        right
    } else {
        String::new()
    };

    let mut spans = left;
    if !right.is_empty() {
        spans.push(Span::raw(" ".repeat(
            (width as usize).saturating_sub(left_cells + width_of(&right)),
        )));
        spans.push(Span::styled(right, dim()));
    }

    Line::from(spans)
}

/// The key group in its three states.
///
/// Every word here is dim, like the rest of the footer: a strip of hints carries one
/// weight, and a word that shines louder than its neighbours takes the frame away
/// from the numbers it describes. The states differ by their words instead — `r
/// refresh` is a key that acts, `refreshing` is what is happening, and a request the
/// interval blocks says nothing at all.
///
/// The group shrinks when the hint is gone, so `q close` moves left by the width of
/// the missing word. That happens once per provider interval, not once per frame, and
/// a hole held open in the footer would say less than the keys that move.
fn keys(view: &View<'_>) -> Vec<Span<'static>> {
    let mut spans = if view.refreshing {
        vec![
            Span::styled(spin(view.spinner_frame), dim()),
            Span::styled(" refreshing", dim()),
        ]
    } else if view.refresh_ready {
        vec![Span::styled("r refresh", dim())]
    } else {
        // The interval holds the request, so the pane offers no key at all. A word
        // standing in for the missing one would be a promise it cannot keep.
        Vec::new()
    };

    if !spans.is_empty() {
        spans.push(Span::raw("   "));
    }
    // `q` is never gated, so it stays dim in every state.
    spans.push(Span::styled("q close", dim()));
    spans
}

/// The spinner glyph for one frame; a large frame wraps rather than panics.
fn spin(frame: u8) -> &'static str {
    SPINNER[usize::from(frame) % SPINNER.len()]
}

/// The frame after `frame`. Ten glyphs, so the loop comes back to the first.
fn next_frame(frame: u8) -> u8 {
    ((usize::from(frame) + 1) % SPINNER.len()) as u8
}

fn newest(entries: &[Entry<'_>]) -> Option<Timestamp> {
    entries
        .iter()
        .filter_map(|entry| entry.snapshot?.observed_at)
        .max()
}

/// Fits the content and the footer into the space, footer last.
///
/// A frame shorter than the content keeps the beginning and the footer: the footer
/// says how old the data is, which is the sentence a cut-off view still needs.
fn fit(
    mut content: Vec<Line<'static>>,
    footer: Line<'static>,
    height: usize,
) -> Vec<Line<'static>> {
    if height == 0 {
        return Vec::new();
    }

    content.truncate(height - 1);
    while content.len() < height - 1 {
        content.push(Line::raw(""));
    }
    content.push(footer);
    content
}

pub(crate) fn provider_name(id: &str) -> &str {
    match id {
        "codex" => "Codex",
        "zai" => "Z.ai",
        "opencode-go" => "OpenCode Go",
        "minimax" => "MiniMax",
        "newapi" => "NewAPI",
        "magpie" => "magpie",
        other => other,
    }
}

/// `text` padded to `cells` display columns; never cut.
fn pad(text: String, cells: usize) -> String {
    let used = width_of(&text);
    if used >= cells {
        return text;
    }

    let mut padded = text;
    padded.push_str(&" ".repeat(cells - used));
    padded
}

/// A string cut to at most `cells` display columns, with an ellipsis when it was cut.
pub(crate) fn fit_cells(text: &str, cells: usize) -> String {
    if width_of(text) <= cells {
        return text.trim_end().to_string();
    }
    if cells == 0 {
        return String::new();
    }

    let mut kept = String::new();
    let mut used = 0;
    for character in text.chars() {
        let width = character.width().unwrap_or(0);
        if used + width + 1 > cells {
            break;
        }
        kept.push(character);
        used += width;
    }

    format!("{}…", kept.trim_end())
}

/// Display columns, the same unit ratatui lays cells out in.
pub(crate) fn width_of(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

// --- the command ---------------------------------------------------------------

/// The pane command: a terminal gets the interactive view, a pipe gets `get`'s text.
pub fn run(environment: &Environment) -> ExitCode {
    if !io::stdout().is_terminal() {
        return degraded(environment);
    }

    match interactive(environment) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

/// The same bytes `get` prints, produced by the same gather with the same trigger.
///
/// Nothing is drawn and no key is read; a consumer that pipes the pane gets the text
/// shape the product already documents, and every account failure is in it as a
/// status rather than as an exit code (C22 keeps 0 for a command that answered).
fn degraded(environment: &Environment) -> ExitCode {
    let accounts: Vec<&Account> = environment
        .config
        .accounts
        .iter()
        .filter(|account| account.enabled)
        .collect();

    let client = match ReqwestClient::new() {
        Ok(client) => client,
        Err(error) => {
            return crate::fail(&format!("cannot prepare the HTTP client: {error}"));
        }
    };

    let parsed = crate::Parsed::default();
    let (reports, _) = match crate::gather(
        environment,
        &parsed,
        &environment.config,
        accounts,
        Some(&client),
        Trigger::Implicit,
    ) {
        Ok(result) => result,
        Err(code) => return code,
    };

    crate::print(&reports, false, &environment.config.display);
    ExitCode::SUCCESS
}

/// Whether pressing `r` would reach a provider now.
///
/// The rule itself is [`explicit_allowed`] — the same predicate the coordinator's
/// explicit gate calls — so the label cannot promise a request the gate would refuse.
/// The key is global: one account inside its interval must not disable a press that
/// would refresh the others, so any reachable account makes it live.
///
/// An account without a policy is skipped, exactly as the worker skips it: nothing
/// would be requested for it, so it cannot make the key honest.
fn refresh_ready(
    state: &CoordinationState,
    accounts: &[Account],
    config: &Config,
    now: Timestamp,
) -> bool {
    accounts.iter().any(|account| {
        crate::policy(config, account)
            .is_some_and(|policy| explicit_allowed(state, account, policy, now))
    })
}

/// The interactive half: cache first, one refresh behind it, then keep drawing.
fn interactive(environment: &Environment) -> io::Result<()> {
    let accounts: Vec<Account> = environment
        .config
        .accounts
        .iter()
        .filter(|account| account.enabled)
        .cloned()
        .collect();

    let (sender, receiver) = mpsc::channel::<Option<String>>();
    let worker = Worker::new(environment, accounts.clone());

    let mut refreshing = false;
    let mut spinner_frame = 0u8;
    let mut opened = false;
    let mut notice: Option<String> = None;
    let mut screen = Screen::start()?;

    loop {
        let now = Timestamp::now();
        let snapshots: Vec<Option<Snapshot>> = accounts
            .iter()
            .map(|account| environment.store.load(&account.id))
            .collect();
        let entries: Vec<Entry<'_>> = accounts
            .iter()
            .zip(&snapshots)
            .map(|(account, snapshot)| Entry {
                label: &account.label,
                provider: account.provider.as_str(),
                snapshot: snapshot.as_ref(),
                ttl_secs: crate::policy(&environment.config, account).map(|policy| policy.ttl_secs),
                refreshing: false,
            })
            .collect();

        let view = View {
            entries: &entries,
            display: &environment.config.display,
            now,
            refreshing,
            refresh_ready: refresh_ready(
                &environment.state.load(),
                &accounts,
                &environment.config,
                now,
            ),
            spinner_frame,
            notice: notice.as_deref(),
        };

        screen.terminal.draw(|frame| draw(frame, &view))?;

        // Opening the pane is a person asking: one refresh starts behind the first
        // frame, so the cache is on screen before the socket is opened. The worker
        // takes the account lock and the coordinator's gates decide the rest.
        if !opened {
            opened = true;
            if !refreshing {
                refreshing = true;
                worker.start(sender.clone());
            }
        }

        // A refresh that finished while we were drawing is picked up here, before the
        // next frame: the snapshots are read from disk at the top of the loop.
        while let Ok(result) = receiver.try_recv() {
            refreshing = false;
            notice = result;
        }

        if event::poll(TICK)? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                    // A second `r` while one refresh is running would only queue a
                    // duplicate; the lock would serialise it, but nothing would change.
                    // A press the interval blocks is a disabled key: the footer hides
                    // the hint and the press does nothing at all. The gate is asked
                    // here rather than taken from the frame, because the last worker's
                    // bookkeeping may have landed after that frame was drawn.
                    KeyCode::Char('r')
                        if !refreshing
                            && refresh_ready(
                                &environment.state.load(),
                                &accounts,
                                &environment.config,
                                Timestamp::now(),
                            ) =>
                    {
                        notice = None;
                        refreshing = true;
                        worker.start(sender.clone());
                    }
                    _ => {}
                },
                // A resize is a "draw again" the loop already does; a tick has no
                // input and only the spinner moves. Neither is a keypress, so a held
                // key cannot spin the glyph faster than the clock does.
                _ => {}
            }
        } else {
            spinner_frame = next_frame(spinner_frame);
        }
    }

    Ok(())
}

/// The account lock, the interval and the backoff live in the coordinator; this only
/// hands it one attempt per account, in the same order the pane lists them.
///
/// One worker runs at a time: the pane's `refreshing` flag is the in-process gate, and
/// the account lock is the cross-process one, so two panes cannot double the load.
struct Worker {
    config: Config,
    accounts: Vec<Account>,
    store: SnapshotStore,
    state: StateStore,
    locks: PathBuf,
    secrets: PathBuf,
}

impl Worker {
    fn new(environment: &Environment, accounts: Vec<Account>) -> Self {
        Self {
            config: environment.config.clone(),
            accounts,
            store: environment.store.clone(),
            state: environment.state.clone(),
            locks: environment.locks.clone(),
            secrets: environment.secrets.clone(),
        }
    }

    /// Starts one background refresh. Its result travels back through `sender`; the
    /// thread is detached, and the pane's store is the only thing it leaves behind.
    fn start(&self, sender: mpsc::Sender<Option<String>>) {
        let job = Job {
            config: self.config.clone(),
            accounts: self.accounts.clone(),
            store: self.store.clone(),
            state: self.state.clone(),
            locks: self.locks.clone(),
            secrets: self.secrets.clone(),
        };

        std::thread::spawn(move || {
            let result = job.run().map_err(|error| error.to_string());
            let _ = sender.send(result.err());
        });
    }
}

/// The owned half a thread needs; everything here is a clone of the environment.
struct Job {
    config: Config,
    accounts: Vec<Account>,
    store: SnapshotStore,
    state: StateStore,
    locks: PathBuf,
    secrets: PathBuf,
}

impl Job {
    fn run(self) -> io::Result<()> {
        let client = ReqwestClient::new().map_err(io::Error::other)?;
        let clock = SystemClock;
        let coordinator = Coordinator::new(&self.store, &self.state, &self.locks, &clock);

        for account in &self.accounts {
            let Some(policy) = crate::policy(&self.config, account) else {
                continue;
            };
            coordinator.run(account, Trigger::Explicit, policy, |now| {
                crate::attempt(account, &client, &self.secrets, now)
            })?;
        }

        Ok(())
    }
}

/// The terminal, restored when it goes out of scope — including on an early return
/// from a draw error, which is the one path that would otherwise leave raw mode on.
struct Screen {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
}

impl Screen {
    fn start() -> io::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = crossterm::execute!(stdout, EnterAlternateScreen) {
            let _ = crossterm::terminal::disable_raw_mode();
            return Err(error);
        }

        match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(error) => {
                let _ = crossterm::terminal::disable_raw_mode();
                let _ = crossterm::execute!(io::stdout(), LeaveAlternateScreen);
                Err(error)
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quorgi_core::domain::{AccountId, Amount, ErrorInfo, ProviderId, ResetCard, ResetCards};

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

    fn snapshot(account: &str, provider: &str, status: Status) -> Snapshot {
        Snapshot {
            account: AccountId::new(account),
            provider: ProviderId::new(provider),
            status,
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

    /// A parsed config, so each account carries the interval its provider declares
    /// instead of a number invented here.
    fn config_with(text: &str) -> Config {
        quorgi_core::config::parse(
            text,
            std::path::Path::new("config.toml"),
            quorgi_providers::PROVIDER_IDS,
        )
        .expect("the test config parses")
    }

    fn pane<'a>(entries: &'a [Entry<'a>], display: &'a DisplayConfig) -> View<'a> {
        View {
            entries,
            display,
            now: now(),
            refreshing: false,
            refresh_ready: true,
            spinner_frame: 0,
            notice: None,
        }
    }

    /// The frame as the cells a person would see — colours included.
    fn drawn(view: &View<'_>, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal.draw(|f| draw(f, view)).expect("draw");
        terminal.backend().buffer().clone()
    }

    /// Every row of the frame, padded to the frame's width.
    fn grid(view: &View<'_>, width: u16, height: u16) -> Vec<String> {
        let buffer = drawn(view, width, height);

        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| {
                        buffer
                            .cell((x, y))
                            .map_or(" ", |cell| cell.symbol())
                            .to_string()
                    })
                    .collect::<String>()
            })
            .collect()
    }

    /// The same frame as one string, trailing blanks removed.
    fn text(view: &View<'_>, width: u16, height: u16) -> String {
        grid(view, width, height)
            .iter()
            .map(|row| row.trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The cell a piece of text starts in, counted in display columns.
    fn cell_of(row: &str, needle: &str) -> usize {
        let mut cells = 0;
        for (byte, character) in row.char_indices() {
            if row[byte..].starts_with(needle) {
                return cells;
            }
            cells += character.width().unwrap_or(0);
        }
        panic!("{needle:?} is not in {row:?}");
    }

    /// The character in one cell of a row, counted the way a terminal counts.
    fn at(row: &str, column: usize) -> char {
        let mut cells = 0;
        for character in row.chars() {
            if cells == column {
                return character;
            }
            cells += character.width().unwrap_or(0);
        }
        ' '
    }

    /// The modifier of the cell a piece of text starts in, so two words of one row
    /// can be weighed against each other.
    fn modifier_at(buffer: &ratatui::buffer::Buffer, row: u16, column: usize) -> Modifier {
        buffer
            .cell((column as u16, row))
            .map(|cell| cell.modifier)
            .unwrap_or_else(Modifier::empty)
    }

    #[test]
    fn one_account_fills_a_card_with_its_identity_plan_windows_and_times() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 8);
        let border = format!("+{}+", "-".repeat(45));

        assert_eq!(rows[0].trim_end(), border, "a card 47 cells wide");
        assert!(rows[1].starts_with("| Codex · main"), "{}", rows[1]);
        assert!(rows[1].trim_end().ends_with("plus |"), "{}", rows[1]);
        assert!(rows[2].contains("5-hour"), "{}", rows[2]);
        assert!(
            rows[2].contains("43%") && rows[2].contains("left"),
            "{}",
            rows[2]
        );
        assert_eq!(
            cell_of(&rows[2], "█"),
            14,
            "the bar starts after the label column: {}",
            rows[2]
        );
        assert_eq!(
            cell_of(&rows[3], "resets in 2h14m"),
            14,
            "the time starts where the bar starts: {}",
            rows[3]
        );
        assert!(
            rows[4].contains("weekly") && rows[4].contains("12%"),
            "{}",
            rows[4]
        );
        assert_eq!(rows[6].trim_end(), border);
        assert!(rows[7].contains("r refresh   q close"), "{}", rows[7]);
        assert!(rows[7].contains("updated 0s ago"), "{}", rows[7]);
    }

    #[test]
    fn the_two_cards_of_a_wide_frame_start_at_the_first_and_fiftieth_cell() {
        let codex = snapshot("codex-main", "codex", Status::Ok);
        let zai = snapshot("glm-work", "zai", Status::Ok);
        let entries = [entry("main", "codex", &codex), entry("work", "zai", &zai)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 8);

        assert_eq!(at(&rows[0], 0), '+');
        assert_eq!(at(&rows[0], 46), '+', "the left card ends at the 47th cell");
        assert_eq!(at(&rows[0], 47), ' ', "two blank cells between the cards");
        assert_eq!(at(&rows[0], 48), ' ');
        assert_eq!(
            at(&rows[0], 49),
            '+',
            "the right card starts at the 50th cell"
        );
        assert_eq!(at(&rows[0], 95), '+');
        assert_eq!(cell_of(&rows[1], "Codex · main"), 2);
        assert_eq!(cell_of(&rows[1], "Z.ai · work"), 51);
    }

    #[test]
    fn cards_are_paired_top_aligned_and_the_next_pair_clears_the_taller_one() {
        let mut codex = snapshot("codex-main", "codex", Status::Ok);
        codex.windows.push(window("monthly", 51.0));
        let mut zai = snapshot("glm-work", "zai", Status::Ok);
        zai.windows.truncate(1);
        let mut first = snapshot("magpie-a", "magpie", Status::Ok);
        let mut second = snapshot("magpie-b", "magpie", Status::Ok);
        first.windows.truncate(1);
        second.windows.truncate(1);

        let entries = [
            entry("main", "codex", &codex),
            entry("work", "zai", &zai),
            entry("a", "magpie", &first),
            entry("b", "magpie", &second),
        ];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 16);

        // Three windows make the left card nine rows; the right one closes at four.
        assert_eq!(at(&rows[4], 0), '|', "{}", rows[4]);
        assert_eq!(at(&rows[4], 49), '+', "the shorter card's bottom border");
        assert_eq!(at(&rows[5], 49), ' ', "blank beside the taller card");
        assert_eq!(at(&rows[8], 0), '+', "the first pair ends here");
        assert_eq!(at(&rows[9], 0), '+', "the second pair starts below it");
        assert_eq!(at(&rows[9], 49), '+');
    }

    #[test]
    fn three_accounts_group_two_of_one_provider_together_after_the_first() {
        let codex_main = snapshot("codex-main", "codex", Status::Ok);
        let codex_old = snapshot("codex-old", "codex", Status::Ok);
        let glm_work = snapshot("glm-work", "zai", Status::Ok);

        let entries = [
            entry("main", "codex", &codex_main),
            entry("work", "zai", &glm_work),
            entry("old", "codex", &codex_old),
        ];
        let display = DisplayConfig::default();

        let text = text(&pane(&entries, &display), 64, 16);

        let positions: Vec<usize> = ["Codex · main", "Codex · old", "Z.ai · work"]
            .iter()
            .map(|title| {
                text.find(title)
                    .unwrap_or_else(|| panic!("{title} missing in {text}"))
            })
            .collect();
        assert!(
            positions[0] < positions[1],
            "the two Codex accounts are one group: {text}"
        );
        assert!(
            positions[2] > positions[1],
            "Z.ai keeps the order its first account appeared in: {text}"
        );
        assert_eq!(text.matches("Codex ·").count(), 2, "{text}");
    }

    #[test]
    fn a_single_column_puts_the_title_into_the_top_border() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 64, 5);

        assert!(rows[0].starts_with("+- Codex · main"), "{}", rows[0]);
        assert_eq!(width_of(rows[0].trim_end()), 64, "{}", rows[0]);
        assert_eq!(
            at(&rows[0], 60),
            's',
            "the plan ends four cells before the border: {}",
            rows[0]
        );
        assert!(rows[4].contains("r refresh"), "{}", rows[4]);
    }

    #[test]
    fn the_title_puts_the_plan_in_the_last_cell_of_the_card() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 8);

        assert!(rows[1].contains("Codex · main"), "{}", rows[1]);
        assert_eq!(
            at(&rows[1], 41),
            'p',
            "the plan starts in the card's last four cells: {}",
            rows[1]
        );
        assert!(rows[1].trim_end().ends_with("plus |"), "{}", rows[1]);
    }

    #[test]
    fn the_bar_is_ten_cells_in_every_card_and_gone_when_the_card_cannot_hold_it() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let bars = |width: u16| {
            grid(&pane(&entries, &display), width, 9)
                .iter()
                .map(|row| row.matches(['█', '░']).count())
                .max()
                .unwrap_or(0)
        };

        assert_eq!(bars(96), 10, "a card keeps one ten-cell bar");
        assert_eq!(bars(64), 10, "the single column keeps the same bar");
        assert_eq!(bars(28), 0, "no room for a bar at the narrow extreme");
    }

    #[test]
    fn the_window_columns_line_up_inside_one_card() {
        // Two countdowns of different lengths: the rows must still agree on the bar,
        // the percentage and the start of the time.
        let mut weekly = window("weekly", 12.0);
        weekly.resets_at = Some(now() + jiff::SignedDuration::from_secs(5 * 86_400 + 3_600));
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.windows = vec![window("5-hour", 43.0), weekly];
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 64, 5);

        assert_eq!(
            cell_of(&rows[1], "█"),
            cell_of(&rows[2], "█"),
            "the bars start in one column:\n{}",
            rows.join("\n")
        );
        assert_eq!(
            cell_of(&rows[1], "%"),
            cell_of(&rows[2], "%"),
            "the percentages end in one column:\n{}",
            rows.join("\n")
        );
        assert_eq!(
            cell_of(&rows[1], "resets"),
            cell_of(&rows[2], "resets"),
            "the times start in one column:\n{}",
            rows.join("\n")
        );
    }

    #[test]
    fn a_row_without_a_percentage_holds_its_slot_and_leaves_the_bar_empty() {
        let mut unknown = window("monthly", 50.0);
        unknown.remaining_percent = None;
        unknown.used_percent = None;
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.windows = vec![window("5-hour", 43.0), unknown];
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 9);

        assert!(rows[4].contains("--"), "{}", rows[4]);
        assert!(
            !rows[4].contains('█') && !rows[4].contains('░'),
            "an unknown percentage claims no bar: {}",
            rows[4]
        );
        assert_eq!(
            cell_of(&rows[4], "--"),
            cell_of(&rows[2], "%") - 1,
            "the dashes end where the number ends:\n{}",
            rows.join("\n")
        );
        assert_eq!(
            cell_of(&rows[5], "resets"),
            cell_of(&rows[3], "resets"),
            "the time keeps its column:\n{}",
            rows.join("\n")
        );

        // Beside the numbers the time still keeps its column: the `left` slot stays
        // open even when there is no number to put in it.
        let narrow = grid(&pane(&entries, &display), 64, 5);
        assert_eq!(
            cell_of(&narrow[1], "resets"),
            cell_of(&narrow[2], "resets"),
            "{}",
            narrow.join("\n")
        );
    }

    #[test]
    fn a_zero_percent_bar_is_empty_but_present_next_to_an_unknown_one() {
        let mut unknown = window("monthly", 50.0);
        unknown.remaining_percent = None;
        unknown.used_percent = None;
        let mut snapshot = snapshot("minimax-lens", "minimax", Status::Ok);
        snapshot.windows = vec![window("general", 0.0), unknown];
        let entries = [entry("lens", "minimax", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 9);

        assert_eq!(
            rows[2].matches('░').count(),
            10,
            "a zero percent still has a bar: {}",
            rows[2]
        );
        assert_eq!(rows[2].matches('█').count(), 0, "{}", rows[2]);
        assert!(rows[2].contains("0%"), "{}", rows[2]);
        assert_eq!(
            rows[4].matches(['█', '░']).count(),
            0,
            "an unknown value has no bar: {}",
            rows[4]
        );
        assert!(rows[4].contains("--"), "{}", rows[4]);
    }

    #[test]
    fn the_bar_is_filled_by_what_is_left_and_coloured_in_three_tiers() {
        let values = [5.0, 14.9, 15.0, 39.9, 40.0, 100.0];
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.windows = values.iter().map(|left| window("window", *left)).collect();
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let view = pane(&entries, &display);
        let rows = grid(&view, 96, 16);
        let buffer = drawn(&view, 96, 16);

        // The percentage ends in one column whatever its digits, and the bar starts
        // in one column whatever its fill; both carry the tier.
        let tone = |row: u16, column: u16| buffer.cell((column, row)).map(|cell| cell.fg);
        let expected = [
            (1usize, Color::Red),
            (1, Color::Red),
            (2, Color::Yellow),
            (4, Color::Yellow),
            (4, Color::Green),
            (10, Color::Green),
        ];

        for (index, (filled, colour)) in expected.iter().enumerate() {
            let row = 2 + index as u16 * 2;
            assert_eq!(
                rows[row as usize].matches('█').count(),
                *filled,
                "{}",
                rows[row as usize]
            );
            assert_eq!(tone(row, 14), Some(*colour), "the bar at row {row}");
            assert_eq!(tone(row, 30), Some(*colour), "the number at row {row}");
        }
    }

    #[test]
    fn secondary_text_uses_the_terminal_palette_dimmed_never_a_washed_out_gray() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.balances = vec![Balance {
            value: 12.4,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }];
        snapshot.reset_cards = Some(ResetCards {
            count: 2,
            cards: None,
        });
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let buffer = drawn(&pane(&entries, &display), 96, 12);

        let mut dimmed = 0;
        for cell in buffer.content() {
            assert!(
                matches!(
                    cell.fg,
                    Color::Reset | Color::Red | Color::Yellow | Color::Green
                ),
                "the theme's own ink or one of the three tiers, nothing else: {:?}",
                cell.fg
            );
            assert_eq!(cell.bg, Color::Reset, "no background colour is set");
            if cell.modifier.contains(Modifier::DIM) {
                dimmed += 1;
            }
        }
        assert!(dimmed > 0, "secondary text is the theme's own ink, dimmed");

        let corner = buffer.cell((0, 0)).expect("the top-left border cell");
        assert_eq!(corner.fg, Color::Reset);
        assert!(
            corner.modifier.contains(Modifier::DIM),
            "the border is dim, not coloured"
        );
    }

    #[test]
    fn an_account_that_was_never_refreshed_keeps_its_card_and_says_so() {
        let entries = [Entry {
            label: "main",
            provider: "codex",
            snapshot: None,
            ttl_secs: Some(300),
            refreshing: false,
        }];
        let display = DisplayConfig::default();

        let text = text(&pane(&entries, &display), 60, 6);

        assert!(text.contains("Codex · main"), "{text}");
        assert!(text.contains("not refreshed yet"), "{text}");
    }

    #[test]
    fn every_failure_status_has_its_marker_in_the_state_row_and_a_placeholder() {
        let cases = [
            (Status::Unauthenticated, "auth!"),
            (Status::RateLimited, "⏳"),
            (Status::Unavailable, "!"),
            (Status::Misconfigured, "cfg!"),
        ];

        for (status, marker) in cases {
            let mut snapshot = snapshot("codex-main", "codex", status);
            snapshot.windows.clear();
            snapshot.error = Some(ErrorInfo::new("provider rejected the credential"));
            let entries = [entry("main", "codex", &snapshot)];
            let display = DisplayConfig::default();

            let view = pane(&entries, &display);
            let rows = grid(&view, 96, 7);
            let buffer = drawn(&view, 96, 7);
            let text = text(&view, 96, 7);

            assert!(
                rows[2].contains("state"),
                "{status:?} has its own state row: {text}"
            );
            assert!(
                rows[2].contains(marker),
                "{status:?} lost its marker: {text}"
            );

            // The label is secondary, the marker is not: one abnormal window may not
            // dim or redden the row that reports it.
            let label = buffer.cell((2, 2)).expect("the state label");
            assert!(
                label.modifier.contains(Modifier::DIM),
                "{status:?} keeps its label dim"
            );
            let mark = buffer
                .cell((cell_of(&rows[2], marker) as u16, 2))
                .expect("the marker cell");
            assert!(
                mark.modifier.contains(Modifier::BOLD) && !mark.modifier.contains(Modifier::DIM),
                "{status:?} draws its marker at normal brightness: {text}"
            );
            assert_eq!(mark.fg, Color::Reset, "{status:?} does not tint the marker");
            assert!(
                rows[3].contains("no data"),
                "{status:?} lost its placeholder: {text}"
            );
            assert!(
                !text.contains("provider rejected"),
                "the error message is not a row: {text}"
            );
        }
    }

    #[test]
    fn a_stale_snapshot_carries_its_age_in_the_state_row() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.observed_at = Some(Timestamp::from_second(NOW - 720).expect("timestamp"));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 9);

        assert!(rows[2].contains("state"), "{}", rows[2]);
        assert!(rows[2].contains("~12m"), "{}", rows[2]);
        assert!(
            rows[3].contains("5-hour"),
            "the data is still there: {}",
            rows[3]
        );
    }

    #[test]
    fn an_allowance_shows_its_span_instead_of_a_countdown() {
        let mut snapshot = snapshot("zcode", "zai", Status::Ok);
        snapshot.windows = vec![Window {
            kind: WindowKind::Allowance,
            name: "allowance".to_string(),
            id: "allowance".to_string(),
            starts_at: Some(now() - jiff::SignedDuration::from_secs(3_600)),
            expires_at: Some(now() + jiff::SignedDuration::from_secs(9 * 3_600)),
            resets_at: None,
            remaining_percent: Some(70.0),
            used_percent: Some(30.0),
            ..window("allowance", 70.0)
        }];
        let entries = [entry("starter", "zai", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 7);
        let text = rows.join("\n");

        assert!(rows[3].contains("→"), "{text}");
        assert!(!text.contains("resets in"), "{text}");
        assert!(rows[2].contains("70%"), "{text}");
    }

    #[test]
    fn an_allowance_names_the_one_end_it_has() {
        let mut key = window("key", 75.0);
        key.kind = WindowKind::Allowance;
        key.duration_secs = None;
        key.resets_at = None;
        key.expires_at = Some("2027-01-15T08:00:00Z".parse().expect("timestamp"));

        let mut snapshot = snapshot("anyrouter", "newapi", Status::Ok);
        snapshot.windows = vec![key];
        let entries = [entry("router", "newapi", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 6);
        let text = rows.join("\n");

        // No start to print, so the expiry stands alone instead of behind an arrow.
        assert!(text.contains("01-15 08:00"), "{text}");
        assert!(!text.contains("→"), "{text}");
    }

    #[test]
    fn balances_stay_in_their_own_currency_without_a_display_section() {
        let mut snapshot = snapshot("anyrouter", "newapi", Status::Ok);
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
        let display = DisplayConfig::default();

        let view = pane(&entries, &display);
        let rows = grid(&view, 96, 8);
        let text = text(&view, 96, 8);

        assert!(
            rows[2].contains("balance") && rows[2].contains("$12.40"),
            "{text}"
        );
        assert_eq!(
            cell_of(&rows[3], "¥0.00"),
            14,
            "the second currency gets its own row: {text}"
        );
        assert!(!text.contains("CNY)"), "nothing was converted: {text}");
    }

    #[test]
    fn a_configured_rate_converts_and_names_the_target_currency() {
        let mut snapshot = snapshot("anyrouter", "newapi", Status::Ok);
        snapshot.windows.clear();
        snapshot.balances = vec![Balance {
            value: 12.4,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }];
        let entries = [entry("router", "newapi", &snapshot)];
        let mut display = DisplayConfig {
            currency: Some("CNY".to_string()),
            ..DisplayConfig::default()
        };
        display.rate.insert("USD".to_string(), 7.1);

        let text = text(&pane(&entries, &display), 96, 6);

        assert!(text.contains("$12.40 → ¥88.04 (CNY)"), "{text}");
    }

    #[test]
    fn a_missing_rate_leaves_the_balance_alone_and_says_why() {
        let mut snapshot = snapshot("anyrouter", "newapi", Status::Ok);
        snapshot.windows.clear();
        snapshot.balances = vec![Balance {
            value: 12.4,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }];
        let entries = [entry("router", "newapi", &snapshot)];
        let display = DisplayConfig {
            currency: Some("CNY".to_string()),
            ..DisplayConfig::default()
        };

        let text = text(&pane(&entries, &display), 96, 6);

        assert!(text.contains("$12.40 (no USD→CNY rate"), "{text}");
    }

    #[test]
    fn an_unlimited_account_with_no_balance_still_gets_a_balance_row() {
        let mut snapshot = snapshot("anyrouter", "newapi", Status::Ok);
        snapshot.windows.clear();
        snapshot.unlimited = true;
        let entries = [entry("router", "newapi", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 7);
        let text = rows.join("\n");

        assert!(
            rows[2].contains("balance") && rows[2].contains("unlimited"),
            "{text}"
        );
        assert!(
            rows[3].contains("no windows reported"),
            "the window row still states that the provider sent none: {text}"
        );
    }

    #[test]
    fn the_balance_bar_uses_the_shortest_window_and_the_balance_as_its_total() {
        let key = Window {
            kind: WindowKind::Allowance,
            used: Some(Amount {
                value: 30.0,
                unit: Unit::Usd {
                    currency: "USD".to_string(),
                },
            }),
            expires_at: Some("2027-01-15T08:00:00Z".parse().expect("timestamp")),
            ..window("key", 29.0)
        };
        let mut snapshot = snapshot("router", "newapi", Status::Ok);
        snapshot.windows = vec![key.clone()];
        snapshot.balances = vec![Balance {
            value: 12.4,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }];

        // 12.4 of (30.0 + 12.4) is just under thirty percent left: caution.
        let share = balance_share(&snapshot).expect("a share");
        assert!((share - 29.245).abs() < 0.001, "{share}");

        let entries = [entry("router", "newapi", &snapshot)];
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);
        let rows = grid(&view, 96, 9);
        let buffer = drawn(&view, 96, 9);

        // The balance bar starts where the window bar starts, and the money moves to
        // its own row so a long conversion cannot squeeze the bar.
        assert_eq!(cell_of(&rows[2], "█"), 14, "{}", rows[2]);
        assert_eq!(cell_of(&rows[4], "█"), 14, "{}", rows[4]);
        assert!(rows[4].contains("balance"), "{}", rows[4]);
        assert_eq!(
            buffer.cell((14, 4)).map(|cell| cell.fg),
            Some(Color::Yellow),
            "29% of the total is caution"
        );
        assert_eq!(
            cell_of(&rows[5], "$12.40"),
            14,
            "the amount hangs under the bar: {}",
            rows[5]
        );

        // A spend the balance cannot be totalled with — credits against money —
        // draws no bar rather than a made-up ratio.
        let mut credits = key.clone();
        credits.used = Some(Amount {
            value: 30.0,
            unit: Unit::Credits,
        });
        snapshot.windows = vec![credits];
        assert_eq!(balance_share(&snapshot), None);

        // A total of nothing has no share to show either.
        snapshot.windows = vec![Window {
            used: Some(Amount {
                value: 0.0,
                unit: Unit::Usd {
                    currency: "USD".to_string(),
                },
            }),
            ..key
        }];
        snapshot.balances = vec![Balance {
            value: 0.0,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }];
        assert_eq!(balance_share(&snapshot), None);
    }

    #[test]
    fn reset_cards_are_read_only_and_show_their_expiry_dates() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.reset_cards = Some(ResetCards {
            count: 2,
            cards: Some(vec![
                ResetCard {
                    expires_at: Timestamp::from_second(NOW + 86_400).ok(),
                    status: "available".to_string(),
                },
                ResetCard {
                    expires_at: Timestamp::from_second(NOW + 7 * 86_400).ok(),
                    status: "available".to_string(),
                },
            ]),
        });
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 10);

        assert!(
            rows[6].contains("resets") && rows[6].contains("2 cards"),
            "{}",
            rows[6]
        );
        assert!(
            rows[7].contains("expires") && rows[7].contains("11-14") && rows[7].contains("11-20"),
            "{}",
            rows[7]
        );
    }

    #[test]
    fn a_frame_with_no_accounts_still_draws_the_footer() {
        let entries: [Entry<'_>; 0] = [];
        let display = DisplayConfig::default();

        let text = text(&pane(&entries, &display), 40, 3);

        assert!(text.contains("r refresh   q close"), "{text}");
        assert!(text.contains("no data yet"), "{text}");
    }

    #[test]
    fn a_refresh_in_progress_is_visible_without_hiding_the_data() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();
        let mut view = pane(&entries, &display);
        view.refreshing = true;

        let text = text(&view, 96, 8);
        let rows = grid(&view, 96, 8);
        let buffer = drawn(&view, 96, 8);

        assert!(text.contains("5-hour") && text.contains("43%"), "{text}");
        assert!(rows[7].contains("⠋ refreshing   q close"), "{}", rows[7]);
        assert!(
            text.contains("updated 0s ago"),
            "the age stays while the refresh runs: {text}"
        );
        assert!(!text.contains("refreshing…"), "{text}");

        // The state is one line of secondary text: it says what is happening, but it
        // does not outshine the keys around it.
        assert_eq!(
            modifier_at(&buffer, 7, cell_of(&rows[7], "refreshing")),
            modifier_at(&buffer, 7, cell_of(&rows[7], "q close")),
            "the state word weighs the same as q close: {}",
            rows[7]
        );
        assert!(
            !modifier_at(&buffer, 7, cell_of(&rows[7], "refreshing")).contains(Modifier::BOLD),
            "the state word is not bold: {}",
            rows[7]
        );
    }

    #[test]
    fn a_key_the_interval_blocks_is_hidden_rather_than_explained() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let ready = grid(&pane(&entries, &display), 96, 8);
        assert!(ready[7].contains("r refresh   q close"), "{}", ready[7]);

        let mut blocked = pane(&entries, &display);
        blocked.refresh_ready = false;
        let rows = grid(&blocked, 96, 8);

        // Nothing stands in for the key: a word the pane cannot act on is a promise
        // it cannot keep, so the hint leaves and the press is ignored.
        assert!(rows[7].starts_with("q close"), "{}", rows[7]);
        assert!(!rows[7].contains("r refresh"), "{}", rows[7]);
        assert!(!rows[7].contains("too soon"), "{}", rows[7]);
        assert!(
            rows[7].contains("updated 0s ago"),
            "the age must not be pushed out: {}",
            rows[7]
        );
    }

    #[test]
    fn a_running_refresh_says_so_even_when_the_interval_would_block_a_new_one() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();
        let mut view = pane(&entries, &display);
        view.refresh_ready = false;
        view.refreshing = true;

        let rows = grid(&view, 96, 8);
        let buffer = drawn(&view, 96, 8);

        assert!(rows[7].contains("⠋ refreshing   q close"), "{}", rows[7]);
        assert!(
            !rows[7].contains("r refresh"),
            "no key while one is already running: {}",
            rows[7]
        );

        // Running wins over blocked, because a refresh in flight is what the pane is
        // doing now — and it says so at the same weight as everything else.
        assert_eq!(
            modifier_at(&buffer, 7, cell_of(&rows[7], "refreshing")),
            modifier_at(&buffer, 7, cell_of(&rows[7], "q close")),
            "the state word weighs the same as q close: {}",
            rows[7]
        );
    }

    #[test]
    fn the_spinner_glyph_follows_the_frame_and_every_glyph_is_one_cell() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();
        let mut view = pane(&entries, &display);
        view.refreshing = true;

        let mut widths = Vec::new();
        for frame in 0..SPINNER.len() as u8 {
            view.spinner_frame = frame;
            let rows = grid(&view, 96, 8);
            let buffer = drawn(&view, 96, 8);
            let row = &rows[7];
            let glyph = SPINNER[usize::from(frame)];

            assert!(
                row.contains(&format!("{glyph} refreshing   q close")),
                "{row}"
            );
            // The group turns, but its weight does not: the word is one dim line like
            // every other, and the glyph does not outshine it.
            assert_eq!(
                modifier_at(&buffer, 7, cell_of(row, "refreshing")),
                modifier_at(&buffer, 7, cell_of(row, "q close")),
                "the state word weighs the same as q close: {row}"
            );
            assert_eq!(
                modifier_at(&buffer, 7, cell_of(row, glyph)),
                modifier_at(&buffer, 7, cell_of(row, "q close")),
                "the glyph weighs the same as q close: {row}"
            );
            // The group's own width, not the padded row: this is what could push the
            // age out of a narrow terminal as the glyph changes.
            widths.push(
                keys(&view)
                    .iter()
                    .map(|span| width_of(span.content.as_ref()))
                    .sum::<usize>(),
            );
        }

        assert!(
            widths.windows(2).all(|pair| pair[0] == pair[1]),
            "the footer must not wobble as the spinner turns: {widths:?}"
        );
        for glyph in SPINNER {
            assert_eq!(width_of(glyph), 1, "{glyph:?} is not one cell wide");
        }
    }

    #[test]
    fn the_spinner_wraps_after_ten_ticks() {
        let mut frame = 0u8;
        let mut seen = Vec::new();
        for _ in 0..SPINNER.len() {
            seen.push(spin(frame));
            frame = next_frame(frame);
        }

        assert_eq!(seen, SPINNER, "one tick, one glyph, in order");
        assert_eq!(frame, 0, "ten ticks come back to the first glyph");
        assert_eq!(
            spin(10),
            SPINNER[0],
            "a frame past the end wraps when drawn"
        );
    }

    #[test]
    fn the_key_is_blocked_only_while_no_account_is_reachable() {
        let config = config_with(
            "[[accounts]]\nid = \"codex-one\"\nprovider = \"codex\"\n\n\
             [[accounts]]\nid = \"codex-two\"\nprovider = \"codex\"\n",
        );
        let accounts = &config.accounts;
        let inside = now() - jiff::SignedDuration::from_secs(59);
        let past = now() - jiff::SignedDuration::from_secs(60);

        // Both attempted a minute-inclusive interval ago, one of them short of it.
        let mut state = CoordinationState::default();
        state.entry(&accounts[0].id).record_success(past);
        state.entry(&accounts[1].id).record_success(inside);
        assert!(
            refresh_ready(&state, accounts, &config, now()),
            "one reachable account is enough for a key that refreshes all of them"
        );

        let mut state = CoordinationState::default();
        state.entry(&accounts[0].id).record_success(inside);
        state.entry(&accounts[1].id).record_success(inside);
        assert!(
            !refresh_ready(&state, accounts, &config, now()),
            "every account inside its interval means the request would be refused"
        );
    }

    #[test]
    fn a_failed_attempt_or_a_missing_record_leaves_the_key_ready() {
        let config = config_with("[[accounts]]\nid = \"codex-one\"\nprovider = \"codex\"\n");
        let accounts = &config.accounts;

        assert!(
            refresh_ready(&CoordinationState::default(), accounts, &config, now()),
            "nothing was ever attempted, so nothing is holding the key"
        );

        let mut state = CoordinationState::default();
        state
            .entry(&accounts[0].id)
            .record_failure(now() - jiff::SignedDuration::from_secs(1));
        assert!(
            refresh_ready(&state, accounts, &config, now()),
            "a person retrying after a failure is asking whether the fix worked"
        );
    }

    #[test]
    fn a_frame_shorter_than_a_card_keeps_the_title_and_the_footer() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let one = text(&pane(&entries, &display), 96, 1);
        assert!(one.contains("r refresh"), "{one}");
        assert!(!one.contains("Codex"), "one line is the footer: {one}");

        let two = grid(&pane(&entries, &display), 96, 2);
        assert!(two[0].contains("Codex · main"), "{:?}", two);
        assert!(two[1].contains("r refresh"), "{:?}", two);

        let four = grid(&pane(&entries, &display), 96, 4);
        assert!(four[0].contains("Codex · main"), "{:?}", four);
        assert!(four[1].contains("5-hour"), "{:?}", four);
        assert!(four[3].contains("r refresh"), "{:?}", four);
        assert!(
            !four.join("\n").contains('|'),
            "a half-drawn border is not a summary: {:?}",
            four
        );
    }

    #[test]
    fn a_card_taller_than_the_frame_closes_with_a_count_of_hidden_rows() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.windows.push(window("monthly", 51.0));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 96, 6);

        // Nine rows of card, five of them available: four kept, five counted.
        assert!(rows[4].starts_with("+... "), "{}", rows[4]);
        assert!(rows[4].contains("5 rows hidden"), "{}", rows[4]);
        assert_eq!(
            width_of(rows[4].trim_end()),
            47,
            "the cap closes the card: {}",
            rows[4]
        );
        assert!(rows[5].contains("r refresh"), "{}", rows[5]);
    }

    #[test]
    fn accounts_that_do_not_fit_are_counted_in_one_line() {
        let one = snapshot("one", "codex", Status::Ok);
        let two = snapshot("two", "zai", Status::Ok);
        let three = snapshot("three", "opencode-go", Status::Ok);
        let four = snapshot("four", "minimax", Status::Ok);
        let five = snapshot("five", "newapi", Status::Ok);

        let entries = [
            entry("one", "codex", &one),
            entry("two", "zai", &two),
            entry("three", "opencode-go", &three),
            entry("four", "minimax", &four),
            entry("five", "newapi", &five),
        ];
        let display = DisplayConfig::default();

        let text = text(&pane(&entries, &display), 96, 12);

        assert!(text.contains("… 3 accounts hidden"), "{text}");
    }

    #[test]
    fn every_frame_fits_its_box_at_the_breakpoints() {
        let codex = snapshot("codex-main", "codex", Status::Ok);
        let zai = snapshot("glm-work", "zai", Status::Ok);
        let entries = [entry("main", "codex", &codex), entry("work", "zai", &zai)];
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        let cases = [
            (64u16, 22u16),
            (64, 4),
            (64, 2),
            (96, 24),
            (96, 4),
            (96, 1),
            (28, 7),
            (60, 10),
            (120, 23),
        ];

        for (width, height) in cases {
            let rows = grid(&view, width, height);
            assert_eq!(rows.len(), height as usize, "{width}x{height}");
            for row in &rows {
                assert_eq!(
                    width_of(row),
                    width as usize,
                    "{width}x{height} drew a row outside its box: {row:?}"
                );
            }
            assert!(
                rows[height as usize - 1].contains("r refresh   q close"),
                "{width}x{height} lost its footer: {:?}",
                rows
            );
        }

        let wide = grid(&view, 96, 24);
        assert_eq!(at(&wide[0], 46), '+', "two columns at 96");
        assert_eq!(at(&wide[0], 49), '+');

        let single = grid(&view, 64, 22);
        assert!(single[0].starts_with("+- "), "{}", single[0]);

        let narrow = grid(&view, 28, 7).join("\n");
        assert!(narrow.contains("43%"), "{narrow}");
        assert!(
            !narrow.contains('█') && !narrow.contains('░'),
            "no bar at 28 columns: {narrow}"
        );
        assert!(!narrow.contains("resets in"), "{narrow}");
    }
}
