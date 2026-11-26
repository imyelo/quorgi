//! `quorgi pane`: the detail view — every account, every window, drawn in a terminal.
//!
//! Two halves, deliberately apart:
//!
//! - [`render`] is a pure function. It takes the entries (accounts in configuration
//!   order with their stored snapshots), the `[display]` settings, one clock reading,
//!   and a width and height; it returns the lines of one frame. It reads no file,
//!   opens no socket and draws no cursor, so a test can assert the exact characters
//!   and colours of every state without a terminal. At eighty columns and wider one
//!   ruled ledger holds every account: a gutter for the name, then the window, the
//!   bar, the percentage and the countdown in fixed columns, so five accounts can be
//!   read line by line. Narrower than that the table stops being a table and each
//!   account gets a card with its own border.
//! - [`run`] is the event loop. It loads the snapshots, draws the first frame from
//!   what is on disk, asks the coordinator to refresh anything stale, and redraws when
//!   that finishes. The pane itself never writes a snapshot: the coordinator does,
//!   exactly as it does for the other commands.
//!
//! The first frame comes from the cache on purpose — opening the pane is not a reason
//! to wait for a socket. The refresh it then asks for is implicit, like `get` and the
//! tab bar: fresh data costs no request, and stale data still waits for the interval
//! and any backoff. A pane left open keeps asking on the tab bar's own cadence: an
//! account the tab bar is configured not to show is polled by no other surface, and a
//! popup must not be the one place it can rot. Opening the pane is not a person
//! overriding freshness; pressing `r` is, and that one is explicit. While the interval
//! holds the footer drops the `r refresh` hint: the pane offers a key only while it
//! would work, and a press it would refuse is ignored without a word.
//!
//! The popup cannot grow at runtime, but its launch size is ours to choose: `quorgi
//! open`, the action Herdr's keybinding invokes, measures the stored accounts and asks
//! Herdr for the height that holds the whole table — pinned chrome, every block, the air
//! row and the footer, plus the popup's border. Herdr clamps it to the terminal, so a
//! frame shorter than the list still scrolls rather than dropping accounts: `j` and `k`
//! move the fold one account at a time between pinned chrome, and the row held back for
//! the count names what is on screen (`3-5 of 6 accounts`). The frame keeps one blank
//! row between the table and the footer, so the bottom rule never sits against it. A
//! key is offered only while it would move, exactly like `r`.
//!
//! [`draw`] puts the mascot above the frame when the popup has the room: the same
//! drawing `get` prints, in the ledger's own column. It costs the accounts exactly
//! its own rows, which is why the height measured at launch pays for them — the
//! corgi is a signature, and a signature never pushes a row of data off the screen.
//!
//! When stdout is not a terminal there is nothing to draw on, so the command degrades
//! to the same text `get` prints and exits 0: a pipe gets bytes, not escape codes.
//!
//! Every state the pane can be in is drawn. A configuration that cannot load, a
//! missing configuration and a configuration with no account in it are frames of
//! their own: one card with the reason, the details and the command that fixes it,
//! over a footer that offers `q close · r retry`. The retry asks again without
//! closing the popup, because the person who opened it is the one who can fix it,
//! and a frame that says nothing is a frame a person cannot act on. A frame that
//! could not be drawn at all says so on stdout in plain words: a popup shows stdout
//! and nothing else, so words are what a person gets.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use jiff::Timestamp;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::style::{Color, Modifier, Style};

use crate::art;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};

#[cfg(test)]
use ratatui::backend::TestBackend;

use quorgi::{App, StartupProblem};
use quorgi_core::config::{DisplayConfig, PaneSize};
use quorgi_core::coordinator::{Trigger, explicit_allowed};
use quorgi_core::domain::{
    Account, Balance, ResetCards, Snapshot, Status, Unit, Window, WindowKind,
};
use quorgi_core::freshness::Freshness;
use quorgi_core::normalise::{self, format_age, format_countdown, format_percent, status_marker};
use quorgi_core::redact::redact;
use quorgi_core::state::CoordinationState;
use quorgi_providers::http::ReqwestClient;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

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
/// Blank cells between the two edges of the ledger and its ruled frame.
const LEDGER_INSET: usize = 2;
/// The ledger's width in cells, inset included. A wider terminal centres it and
/// leaves the extra cells blank: a fixed frame is what lets five accounts be
/// compared down a column, and a longer bar would not add an answer.
const LEDGER_CELLS: usize = 80;
/// The account gutter: the title, and under it the plan and the state. Twenty-one
/// cells hold `magpie / zai · magpie`, the longest title the providers produce, with
/// nothing to spare — the label keeps its text and the provider is the part that is
/// cut when the two do not fit.
const LEDGER_ACCOUNT_CELLS: usize = 21;
/// The countdown column, right aligned under the header's `resets in`. Thirteen
/// cells: `18h59m` and `6d23h` are the longest a countdown prints.
const LEDGER_COUNTDOWN_CELLS: usize = 13;
/// The data region: one blank cell after the name, then the bar, the percentage, the
/// word `left` and the countdown. The blank after the name is the ledger's own — a
/// card puts the bar right against a cut name because it has no gutter to separate
/// the two — so [`CARD_VALUE_CELLS`] stays as the card's measure.
const LEDGER_NAME_GAP: usize = 1;
const LEDGER_BAR_AT: usize = CARD_NAME_CELLS + LEDGER_NAME_GAP;
const LEDGER_PERCENT_AT: usize = LEDGER_BAR_AT + CARD_BAR_CELLS + CARD_BAR_GAP;
const LEDGER_COUNTDOWN_AT: usize = LEDGER_PERCENT_AT + PERCENT_CELLS + LEFT_CELLS;
const LEDGER_DATA_CELLS: usize = LEDGER_COUNTDOWN_AT + LEDGER_COUNTDOWN_CELLS;
/// Where the rule's junctions sit, measured from the ledger's left edge: under the
/// left border, under the gutter's divider and under the right border. The rule
/// between them is the frame's own width, so the three agree with every row above.
const LEDGER_RULE_JUNCTIONS: [usize; 3] = [
    LEDGER_INSET,
    LEDGER_INSET + 2 + LEDGER_ACCOUNT_CELLS + 1,
    LEDGER_CELLS - LEDGER_INSET - 1,
];
/// `│ ` and ` │`: what a card spends on its border.
const CARD_BORDER_CELLS: usize = 4;
/// The ledger's pinned rows: the top rule, the header, the underline and the bottom
/// rule. They frame the accounts at every offset, so scrolling moves the blocks and
/// never the table itself — a person reads the same columns at row three whatever the
/// fold is doing.
const LEDGER_CHROME_ROWS: usize = 4;

/// The rows the mascot costs inside the frame: the drawing, and the air above
/// it that the corgi pops up into. Nothing below it: the corgi sits on the
/// table's rule.
const MASCOT_ROWS: usize = art::ROWS as usize;

/// The smallest frame that earns the mascot: the banner, the ledger's chrome and
/// the footer's row. A popup shorter than this keeps every row for the accounts.
const MASCOT_MIN_INNER: usize = MASCOT_ROWS + LEDGER_CHROME_ROWS + 2;
/// Narrower than this and there is no card left to draw.
const CARD_MIN_WIDTH: usize = 8;

/// How often the loop wakes up with no input, to move countdowns along and to turn
/// the spinner. The spinner follows this clock and not the keypresses, so a held key
/// cannot spin it faster than a person can read.
const TICK: Duration = Duration::from_millis(250);
/// How often a pane left open re-asks the coordinator about what it draws.
///
/// The tab bar runs on this cadence too, and for the same reason: an account the tab
/// bar is configured not to show is polled by no other surface. Waiting bounds how
/// late a row that went stale is noticed; it does not bound requests, because the
/// coordinator compares each account's TTL, interval and backoff before it opens a
/// socket. A pane showing current numbers asks nothing at all.
const RECHECK: Duration = Duration::from_secs(30);
/// The frames of the running spinner, in order.
///
/// Every glyph is one cell wide, so the key group cannot shift the rest of the footer
/// as it turns; [`next_frame`] relies on the length, not on the glyphs.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Add a wait to the spinner's own clock and say whether a whole [`TICK`] has
/// passed, carrying the leftover. A wake-up that came early — because the
/// mascot changed pose — must not turn the spinner, and a clock that is close
/// to a tick still gets its tick from a short wait.
fn ticked(since_tick: &mut Duration, waited: Duration) -> bool {
    *since_tick += waited;
    if *since_tick >= TICK {
        *since_tick -= TICK;
        true
    } else {
        false
    }
}

// --- the line vocabulary ------------------------------------------------------

/// The glyphs every line in the pane is drawn from.
///
/// One set for the whole pane: the ledger's rules, the divider between its gutter
/// and its data, and the borders of the cards. They are the terminal's own light
/// box-drawing characters, and they are what a terminal draws best — a continuous
/// hairline where a row of hyphens leaves a gap between every stroke, and a
/// junction that joins where a plus sign crosses. The pane's lines then look like
/// the popup's own border, one cell further out.
///
/// The table's corners are square and the card's are round. A table and a panel
/// are different things, and the corner says which one is on screen.
struct Glyph;

impl Glyph {
    /// A rule's hairline.
    const RULE: &'static str = "─";
    /// A divider's upright, and the card's two sides.
    const LINE: &'static str = "│";
    /// The table's top-left corner.
    const TOP_LEFT: &'static str = "┌";
    /// The table's top-right corner.
    const TOP_RIGHT: &'static str = "┐";
    /// Where a rule inside the table meets its left edge.
    const MIDDLE_LEFT: &'static str = "├";
    /// Where a rule inside the table meets its right edge.
    const MIDDLE_RIGHT: &'static str = "┤";
    /// The table's bottom-left corner.
    const BOTTOM_LEFT: &'static str = "└";
    /// The table's bottom-right corner.
    const BOTTOM_RIGHT: &'static str = "┘";
    /// Where the divider crosses a rule.
    const CROSS: &'static str = "┼";
    /// Where the divider starts under a rule.
    const TEE_DOWN: &'static str = "┬";
    /// Where the divider ends above a rule.
    const TEE_UP: &'static str = "┴";
    /// The card's top-left corner: round, because a card is a panel.
    const CARD_TOP_LEFT: &'static str = "╭";
    /// The card's top-right corner.
    const CARD_TOP_RIGHT: &'static str = "╮";
    /// The card's bottom-left corner.
    const CARD_BOTTOM_LEFT: &'static str = "╰";
    /// The card's bottom-right corner.
    const CARD_BOTTOM_RIGHT: &'static str = "╯";
}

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
    /// The index of the first account drawn, in drawn order. The loop owns the number
    /// and the renderer clamps it to what the frame can hold: a resize may leave it
    /// past the end, and every frame must still draw.
    pub scroll: usize,
    /// What the mascot is doing in this frame. The pane derives it from its
    /// own age — [`art::Life::pose_after`] — so the corgi comes over the edge
    /// when the popup opens and then lives there, blinking, perking an ear,
    /// stepping a paw; every pose takes the banner's full height, so nothing
    /// below it ever moves.
    pub pose: art::Pose,
}

/// The whole frame: one ledger from the top, the footer on the last line.
///
/// Nothing is read here and nothing is written; the output depends only on the
/// argument values, which is what makes every case below assertable.
///
/// The frame is laid out once, before a cell is drawn: the width picks a mode. At
/// [`LEDGER_CELLS`] and wider the accounts share one ruled table, centred on the
/// terminal; narrower, the single-column card is laid out to the longest time in the
/// frame, which decides whether a window can carry its countdown on the same row.
///
/// The scroll, and the clamp that keeps it inside the list, come from [`scroll_plan`]
/// — the same helper the event loop asks before it moves anything.
pub fn render(view: &View<'_>, width: u16, height: u16) -> Vec<Line<'static>> {
    let cells = width as usize;
    let lines = height as usize;

    if lines == 0 {
        return Vec::new();
    }

    if cells < CARD_MIN_WIDTH {
        return fit(Vec::new(), footer(view, width, false), lines);
    }

    let plan = scroll_plan(view, cells, lines);
    let footer_line = footer(view, width, plan.scrolls());

    if cells >= LEDGER_CELLS {
        return ledger(view, cells, lines, &plan);
    }

    let frame = frame(view, cells);

    // Too short for a whole card: the account at the fold, its title and as much of it
    // as fits, without a border. A box cut down to one line says nothing a title does
    // not.
    if lines < 5 {
        let style = CardStyle::plain(cells, &frame.geometry);
        let first: Vec<Line<'static>> = frame
            .prepared
            .get(plan.first)
            .map(|item| card_lines(item, &style, view.display))
            .unwrap_or_default();
        return fit(
            first.into_iter().take(lines - 1).collect(),
            footer_line,
            lines,
        );
    }

    let mut content: Vec<Line<'static>> = Vec::new();
    let mut room = plan.budget;

    for at in plan.first..(plan.first + plan.visible) {
        let card = &frame.cards[at];

        if card.len() <= room {
            content.extend(card.iter().cloned());
            room -= card.len();
            continue;
        }

        // Only the card the fold stopped on can be taller than the whole budget, and
        // it is cut rather than skipped: it is the account a person scrolled to, and
        // its cap says how many rows the cut cost.
        content.extend(cut_card(card, &frame.styles[at], room));
        break;
    }

    if plan.held {
        content.push(dim_line(0, &scroll_note(&plan, frame.cards.len()), width));
    }

    fit(content, footer_line, lines)
}

// --- scrolling ------------------------------------------------------------------

/// One frame's scroll arithmetic: where the accounts start, how many the frame holds,
/// how far the list can go, and the rows the accounts may fill.
///
/// The arithmetic lives here and nowhere else, because two callers need the same
/// answer: [`render`] asks where to start drawing, and the event loop asks whether a
/// `j` or `k` press would move anything. A hint and a key handler that each worked out
/// their own budget would disagree at the edges, and the edges are exactly where a
/// person is looking.
///
/// The budget is a function of the data and the frame size, never of the scroll, so
/// the layout does not shift as a person scrolls: one row is kept as air between the
/// last content row and the footer, and the row held back for the count is held back
/// at every offset. Both are decided from the data and the frame size, which keeps the
/// number of visible accounts the same from the first frame to the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScrollPlan {
    /// The clamped index of the first account drawn.
    first: usize,
    /// How many accounts the frame draws from `first`; one of them may be cut.
    visible: usize,
    /// The furthest index the list can start at; 0 when nothing is below the fold.
    max: usize,
    /// The rows the accounts may fill, the air row and the held-back count already
    /// taken.
    budget: usize,
    /// Whether a row is held back for the count of visible accounts.
    held: bool,
}

impl ScrollPlan {
    /// A frame with nothing to scroll: too narrow for a card, or too short for the
    /// ledger's chrome. Nothing that is not drawn can be scrolled.
    fn still() -> Self {
        Self {
            first: 0,
            visible: 0,
            max: 0,
            budget: 0,
            held: false,
        }
    }

    /// Whether a press of `j` would move the frame. The footer offers the keys on this
    /// and only this: at the furthest offset every account is already on screen, and a
    /// hint that would do nothing is a promise the pane never makes.
    fn scrolls(&self) -> bool {
        self.first < self.max
    }
}

fn scroll_plan(view: &View<'_>, cells: usize, lines: usize) -> ScrollPlan {
    let Some((heights, separator, space)) = scroll_measure(view, cells, lines) else {
        return ScrollPlan::still();
    };

    // A frame with less than three rows for its accounts has no room for a count and
    // no room to keep the air row either: it draws what it can, as it always has.
    let (held, budget) = if space < 3 {
        (false, space)
    } else {
        // One row is air, outside the accounts' budget: the table's bottom rule must
        // never sit on the row above the footer. Taking the row from the budget instead
        // would let a block eat it and bring the flush frame back.
        let whole = needed(&heights, separator) < space;
        // A single account cannot scroll, so it is not made to pay for its own count:
        // the cut row, or the card's cap, already says what is missing, and a line
        // reading `1 of 1 account` would cost a row to say nothing.
        let held = !whole && heights.len() > 1;
        (held, space - 1 - usize::from(held))
    };

    // Without a row for an account there is nothing to start at, and a scroll that
    // moved would change a frame that draws no account at all.
    let max = if budget == 0 {
        0
    } else {
        furthest(&heights, separator, budget)
    };
    let first = view.scroll.min(max);

    ScrollPlan {
        first,
        visible: fitting(&heights, separator, budget, first),
        max,
        budget,
        held,
    }
}

/// One frame's measured rows: every account's height in drawn order, the row a
/// separator costs between two of them, and the rows the pinned chrome spends.
struct Measure {
    heights: Vec<usize>,
    separator: usize,
    chrome: usize,
}

/// What scrolling and the launch size both need to know about one frame.
///
/// The heights come from the same functions that draw the frame, so a change to a
/// block or a card cannot silently change what "one account" costs. Measuring is pure
/// and cheap, and it is worth doing twice to keep one measurement rather than two
/// copies of the same arithmetic.
fn measure(view: &View<'_>, cells: usize) -> Option<Measure> {
    if cells >= LEDGER_CELLS {
        let inset = (cells - LEDGER_CELLS) / 2;
        let heights = groups(view.entries)
            .into_iter()
            .flatten()
            .map(|entry| ledger_block(&prepare(entry, view.now), view.display, inset).len())
            .collect();
        // A ledger block is closed by a rule, and that same rule separates it from the
        // block before it; a card carries its own border and needs no row between.
        return Some(Measure {
            heights,
            separator: 1,
            chrome: LEDGER_CHROME_ROWS,
        });
    }

    if cells < CARD_MIN_WIDTH {
        return None;
    }

    let frame = frame(view, cells);
    Some(Measure {
        heights: frame.cards.iter().map(Vec::len).collect(),
        separator: 0,
        chrome: 0,
    })
}

/// What scrolling needs to know about one frame: the accounts' heights in drawn order,
/// the row a separator costs between two of them, and the rows left for accounts once
/// the footer and the pinned rows are taken.
fn scroll_measure(
    view: &View<'_>,
    cells: usize,
    lines: usize,
) -> Option<(Vec<usize>, usize, usize)> {
    let measure = measure(view, cells)?;
    // The footer keeps the last row at every offset; the accounts never take it.
    let room = lines.saturating_sub(1);
    let space = room.checked_sub(measure.chrome)?;
    Some((measure.heights, measure.separator, space))
}

/// The popup height the data asks for: the pinned chrome, every block with its
/// separator, one air row and the footer, inside the popup's two border rows.
///
/// `None` when there is no account to measure — the no-config and no-accounts frames
/// keep the manifest's default height — or the width is too narrow to draw.
fn popup_height_for(view: &View<'_>, cells: usize, colour: bool) -> Option<usize> {
    let measure = measure(view, cells)?;
    if measure.heights.is_empty() {
        return None;
    }

    let frame = measure.chrome + needed(&measure.heights, measure.separator) + 1 + 1;
    // The popup is asked for the height the frame needs *with* the banner, so the
    // corgi never costs a row the accounts were measured for.
    let banner = mascot(cells, frame, colour);
    Some(frame + banner + 2)
}

/// The outer popup height the stored data needs, for `quorgi open`.
///
/// The entries are built exactly as [`interactive`] builds them — enabled accounts,
/// their stored snapshots, the TTL each is judged by — so the size asked for at launch
/// is the size the frame drawn a moment later needs.
pub fn popup_height(environment: &App, colour: bool) -> Option<usize> {
    let accounts: Vec<Account> = environment
        .config
        .accounts
        .iter()
        .filter(|account| account.enabled)
        .cloned()
        .collect();
    let snapshots = environment.snapshots(&accounts.iter().collect::<Vec<_>>());
    let entries = entries_for(environment, &accounts, &snapshots, false);

    let view = View {
        entries: &entries,
        display: &environment.config.display,
        now: Timestamp::now(),
        refreshing: false,
        refresh_ready: true,
        spinner_frame: 0,
        notice: None,
        scroll: 0,
        pose: art::Pose::Idle(art::Idle::Rest),
    };

    let cells = match environment.config.pane.width.as_ref() {
        // The popup's border takes two cells; the rest is what the pane draws in.
        Some(PaneSize::Cells(outer)) => usize::from(*outer).saturating_sub(2),
        // A percentage has no width until Herdr opens it. The ledger's row heights do
        // not change above LEDGER_CELLS, so that is the width to measure at.
        _ => LEDGER_CELLS,
    };
    popup_height_for(&view, cells, colour)
}

/// One render entry per account: the shared join, plus the pane's own "being asked"
/// flag. Assembly lives here once, so the height measured at launch and the frame
/// drawn a moment later cannot disagree about what an account holds.
fn entries_for<'a>(
    environment: &App,
    accounts: &'a [Account],
    snapshots: &'a [Option<Snapshot>],
    refreshing: bool,
) -> Vec<Entry<'a>> {
    environment
        .entries(&accounts.iter().collect::<Vec<_>>(), snapshots)
        .into_iter()
        .map(|entry| Entry {
            label: &entry.account.label,
            provider: entry.account.provider.as_str(),
            snapshot: entry.snapshot,
            ttl_secs: entry.ttl_secs,
            refreshing,
        })
        .collect()
}

/// The rows every account needs, drawn whole and separated.
fn needed(heights: &[usize], separator: usize) -> usize {
    heights.iter().sum::<usize>() + separator * heights.len().saturating_sub(1)
}

/// The smallest index whose tail fits `budget`.
///
/// The walk starts at the last account rather than looking for a fit that may not
/// exist: an account taller than the frame is still reachable, because the frame can
/// cut it and say so, and refusing to scroll to it would leave it unreadable.
fn furthest(heights: &[usize], separator: usize, budget: usize) -> usize {
    let Some(last) = heights.last() else {
        return 0;
    };

    let mut used = *last;
    let mut at = heights.len() - 1;
    while at > 0 && used + heights[at - 1] + separator <= budget {
        used += heights[at - 1] + separator;
        at -= 1;
    }

    at
}

/// How many accounts are drawn from `first`. One taller than the whole budget still
/// counts as visible: it is cut, not skipped, because it is what the fold stopped on.
fn fitting(heights: &[usize], separator: usize, budget: usize, first: usize) -> usize {
    if budget == 0 || first >= heights.len() {
        return 0;
    }

    let mut used = 0;
    let mut count = 0;
    for (offset, height) in heights[first..].iter().enumerate() {
        let need = height + if offset == 0 { 0 } else { separator };

        if used + need > budget {
            return count.max(1);
        }

        used += need;
        count += 1;
    }

    count
}

/// `3-5 of 6 accounts`: which accounts the frame shows and how many there are, in
/// drawn order. A lone visible account is named alone; a frame that holds the whole
/// list draws no count at all, because the whole list is its own answer.
fn scroll_note(plan: &ScrollPlan, total: usize) -> String {
    let first = plan.first + 1;

    if plan.visible > 1 {
        format!(
            "{first}-{} of {}",
            plan.first + plan.visible,
            plural(total, "account")
        )
    } else {
        format!("{first} of {}", plural(total, "account"))
    }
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

    let styles: Vec<CardStyle> = vec![CardStyle::card(width, &geometry); prepared.len()];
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

/// Draws one frame: the mascot above it when the popup has the room, then the
/// ledger in the rows that are left.
///
/// The banner is composed here rather than inside [`render`] so the frame keeps
/// being a pure function of its size, and so the rows the mascot takes are simply
/// rows the ledger is not asked to fill.
pub fn draw(frame: &mut Frame<'_>, view: &View<'_>) {
    let area = frame.area();
    let lines = compose(view, area.width, area.height, crate::colour());
    frame.render_widget(Paragraph::new(lines), area);
}

/// One frame as the pane shows it, colour or not: the banner the popup earns, then
/// the ledger in the rows that are left.
fn compose(view: &View<'_>, width: u16, height: u16, colour: bool) -> Vec<Line<'static>> {
    let rows = mascot(width as usize, height as usize, colour);
    let mut lines = banner(width as usize, rows, view.pose);
    lines.extend(render(view, width, drawn_height(width, height, colour)));
    lines
}

/// The rows left for the ledger once the banner has taken its own.
///
/// Both the drawing and the key handler ask this, and they have to get the same
/// answer: a `j` measured against the terminal's full height would promise rows
/// the frame never draws, and the key would look dead while it silently pushed the
/// scroll past the end.
fn drawn_height(width: u16, height: u16, colour: bool) -> u16 {
    height - mascot(width as usize, height as usize, colour) as u16
}

/// The furthest the list can start at this frame, as the key handler asks it.
fn scroll_limit(view: &View<'_>, width: u16, height: u16, colour: bool) -> usize {
    scroll_plan(
        view,
        width as usize,
        drawn_height(width, height, colour) as usize,
    )
    .max
}

/// How many rows the mascot takes, given the frame it shares: none when the
/// terminal says no to colour, the popup is narrower than the drawing, or the
/// frame would be too short to read with the banner on top of it.
fn mascot(width: usize, height: usize, colour: bool) -> usize {
    if colour && width >= art::COLUMNS as usize && height >= MASCOT_MIN_INNER {
        MASCOT_ROWS
    } else {
        0
    }
}

/// The banner itself: the drawing in the ledger's own column, in the pose it is
/// in. Empty when [`mascot`] said the frame has no room. Entrance and idle
/// alike take the banner's full height, so the ledger under it never moves
/// while the corgi arrives or fidgets.
fn banner(width: usize, rows: usize, pose: art::Pose) -> Vec<Line<'static>> {
    if rows == 0 {
        return Vec::new();
    }

    // Centred in the frame, which is the column the ledger or the cards are
    // centred on: the corgi sits over the middle of the table, not over its names.
    let inset = width.saturating_sub(art::COLUMNS as usize) / 2;
    let Some(drawn) = art::banner_at(width as u16, pose) else {
        return Vec::new();
    };

    drawn
        .into_iter()
        .map(|line| indented(line, inset))
        .collect()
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

/// One window as the card and the ledger draw it.
struct Row {
    /// Already redacted; cut to the label column when it is drawn.
    name: String,
    percent: Option<f64>,
    /// The card's time cell: when it resets behind the words that name it, or the
    /// span an allowance covers; empty when there is neither.
    time: String,
    /// The same time without those words: the ledger's header already says
    /// `resets in`, so the column holds only the countdown.
    countdown: String,
    /// The colour the countdown earns while its reset is near; `None` keeps it
    /// secondary text.
    tone: Option<Color>,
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
                .map(|window| {
                    let countdown = countdown_text(window, now);
                    Row {
                        name: redact(&window.name).trim().to_string(),
                        percent: window.remaining_percent,
                        time: timed(window, &countdown),
                        countdown,
                        tone: countdown_tier(window, now),
                    }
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
/// The decisions are made once, from the frame width and the longest time in it, so
/// the cards of one frame never disagree about where the bar, the percentage and the
/// time sit. A card is a fixed frame: it fills the terminal's width, never a longer
/// bar, and nothing inside a card is re-measured per row.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    /// Whether a window row has room for the ten-cell bar.
    bar: bool,
    /// Whether the time hangs under the numbers instead of sitting beside them.
    tall: bool,
    /// Whether the time is drawn at all.
    time: bool,
}

impl Geometry {
    fn measure(width: usize, time_cells: usize) -> Self {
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

        Self { bar, tall, time }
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
}

impl CardStyle {
    /// A card with its border, filling the terminal's width.
    fn card(width: usize, geometry: &Geometry) -> Self {
        Self::new(width, geometry, true)
    }

    /// The first account's rows without a border, for a frame too short for a card.
    fn plain(width: usize, geometry: &Geometry) -> Self {
        Self::new(width, geometry, false)
    }

    fn new(width: usize, geometry: &Geometry, bordered: bool) -> Self {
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
    let title = Title::of(item.entry).text();
    let plan = plan_of(item.entry);
    let mut lines: Vec<Line<'static>> = Vec::new();

    if style.bordered {
        // The title rides on the top border: one column has no second card to fill,
        // and the row it saves is a row of numbers.
        lines.push(titled_border(&title, &plan, style));
    } else {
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
                        value_spans(&row.name, row.percent, &row.time, row.tone, style),
                    ));
                    if style.tall && style.time && !row.time.is_empty() {
                        lines.push(framed(style, time_spans(&row.time, row.tone, style)));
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

/// One account's title, `label · provider`: the label a person gave it first, then
/// the provider it belongs to.
///
/// Both renderers build the title here — the ledger gutter draws the parts at two
/// weights, the narrow card fits the whole string into its top border — so the order
/// and the "print it once" rule cannot drift apart.
struct Title {
    label: String,
    provider: String,
}

impl Title {
    fn of(entry: &Entry<'_>) -> Self {
        Self {
            label: redact(entry.label).trim().to_string(),
            provider: provider_name(entry.provider).to_string(),
        }
    }

    /// Whether the provider's display name already says the label. Compared whole and
    /// before either is cut: `magpie` and `magpie / zai` are two different titles even
    /// though one starts with the other.
    fn merged(&self) -> bool {
        self.provider == self.label
    }

    /// The title as one string in reading order, for a renderer that fits it whole.
    fn text(&self) -> String {
        if self.merged() {
            self.label.clone()
        } else {
            format!("{} · {}", self.label, self.provider)
        }
    }

    /// The title filling exactly `cells` cells of the ledger gutter: the label bold,
    /// then a secondary ` · ` and the secondary provider.
    ///
    /// The label is the word a person looks for, so it keeps its text; the provider
    /// takes what is left — `cells` minus the label minus the three cells of ` · ` —
    /// and is cut with an ellipsis when it is longer. With not one cell left for it,
    /// the separator goes too and the label alone is cut to the cell. Padding is
    /// unstyled, so a bold title does not smear into the blanks after it.
    fn gutter(&self, cells: usize) -> Vec<Span<'static>> {
        if self.merged() {
            return filled(
                vec![Span::styled(fit_cells(&self.label, cells), bold())],
                cells,
            );
        }

        let room = cells.saturating_sub(width_of(&self.label) + 3);
        if room >= 1 {
            return filled(
                vec![
                    Span::styled(self.label.clone(), bold()),
                    Span::styled(" · ", dim()),
                    Span::styled(fit_cells(&self.provider, room), dim()),
                ],
                cells,
            );
        }

        filled(
            vec![Span::styled(fit_cells(&self.label, cells), bold())],
            cells,
        )
    }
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

    let mut spans = vec![Span::styled(title, bold())];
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

/// `╭─ title ... plan ─╮`: a single-column card carries its title on the top border
/// and saves the row the title would have taken.
fn titled_border(title: &str, plan: &str, style: &CardStyle) -> Line<'static> {
    let inner = style.width.saturating_sub(6);
    let mut spans = vec![Span::styled(format!("{}─ ", Glyph::CARD_TOP_LEFT), dim())];
    spans.extend(title_spans(title, plan, inner));
    spans.push(Span::styled(format!(" ─{}", Glyph::CARD_TOP_RIGHT), dim()));
    Line::from(spans)
}

/// `╰────────╯`: the card's bottom edge, closing it.
fn border(style: &CardStyle) -> Line<'static> {
    Line::from(Span::styled(
        format!(
            "{}{}{}",
            Glyph::CARD_BOTTOM_LEFT,
            Glyph::RULE.repeat(style.width.saturating_sub(2)),
            Glyph::CARD_BOTTOM_RIGHT
        ),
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
    let mut spans = vec![Span::styled(format!("{} ", Glyph::LINE), dim())];
    spans.extend(content);
    if used < style.content {
        spans.push(Span::raw(" ".repeat(style.content - used)));
    }
    spans.push(Span::styled(format!(" {}", Glyph::LINE), dim()));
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
            Span::styled(fitted, bold())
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
    tone: Option<Color>,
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

    let percent_tone = Style::default().fg(tier(percent).unwrap_or(Color::Reset));
    match format_percent(percent) {
        Some(text) => {
            spans.push(Span::styled(
                format!("{text:>PERCENT_CELLS$}"),
                percent_tone,
            ));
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
            spans.extend(time_cell(time, tone, room));
        }
    }

    spans
}

/// A time cell in two weights: the words that name the countdown stay secondary while
/// the number carries the tone, as the percentage does beside `left`. Cut to `room`
/// first, so a tone colours what is left of the countdown and not what did not fit.
fn time_cell(text: &str, tone: Option<Color>, room: usize) -> Vec<Span<'static>> {
    let fitted = fit_cells(text, room);
    match (tone, fitted.rsplit_once(' ')) {
        (Some(colour), Some((words, countdown))) => vec![
            Span::styled(format!("{words} "), dim()),
            Span::styled(countdown.to_string(), Style::default().fg(colour)),
        ],
        (Some(colour), None) => vec![Span::styled(fitted, Style::default().fg(colour))],
        (None, _) => vec![Span::styled(fitted, dim())],
    }
}

/// The time under a window's numbers, starting where the bar starts.
fn time_spans(time: &str, tone: Option<Color>, style: &CardStyle) -> Vec<Span<'static>> {
    let room = style.content.saturating_sub(style.name_cells);
    let mut spans = vec![Span::raw(" ".repeat(style.name_cells))];
    spans.extend(time_cell(time, tone, room));
    spans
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

/// The subject's own weight: the one thing a frame is about.
pub(crate) fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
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

/// The countdown's tone: the same three tiers as the percentage, measured on the
/// share of the window's own span that is still ahead of it. A reset that is near
/// reads red, then yellow, so `resets in 20m` on a five-hour window is not mistaken
/// for the same thing on a monthly one.
///
/// Anything further off, an allowance, and a window whose span is unknown all earn
/// no tone: a distant reset is a fact, not a warning, and stays secondary text.
pub(crate) fn countdown_tier(window: &Window, now: Timestamp) -> Option<Color> {
    tier(normalise::reset_share_left(window, now)).filter(|colour| *colour != Color::Green)
}

/// A countdown's style: the tier's colour when the reset is near, secondary text
/// otherwise. A tinted countdown is not dimmed — the percentage beside it is not
/// either, and dim red reads as brown on more than one theme.
fn countdown_style(tone: Option<Color>) -> Style {
    match tone {
        Some(colour) => Style::default().fg(colour),
        None => dim(),
    }
}

/// When a window resets, or the span an allowance covers.
///
/// The ledger prints this bare under a header that already says `resets in`; the card
/// has no such header, so [`timed`] puts the words back in front of it.
fn countdown_text(window: &Window, now: Timestamp) -> String {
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
        Some(resets_at) => format_countdown(resets_at.as_second() - now.as_second()),
        None => String::new(),
    }
}

/// The card's time cell: the countdown named, unless it is an allowance span or there
/// is nothing to name.
fn timed(window: &Window, countdown: &str) -> String {
    if window.kind == WindowKind::Allowance || countdown.is_empty() {
        countdown.to_string()
    } else {
        format!("resets in {countdown}")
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
    let balances = normalise::visible_balances(&snapshot.balances);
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
                value_spans("balance", Some(share), "", None, style),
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

/// `resets  3 cards · 12-22`, one line: how many resets are held and when they lapse.
/// The details are read-only (D5), so a card list that is missing only ever costs the
/// dates, never the count; a count of zero costs no row at all.
fn reset_card_lines(snapshot: &Snapshot, style: &CardStyle) -> Vec<Line<'static>> {
    let Some(cards) = snapshot.reset_cards.as_ref() else {
        return Vec::new();
    };
    if cards.count == 0 {
        return Vec::new();
    }

    let room = style.content.saturating_sub(style.name_cells);
    vec![framed(
        style,
        labelled("resets", &reset_cards_in(cards, room), style),
    )]
}

/// `3 cards · 12-22`: the count, and the days the cards lapse on, in one value, cut to
/// `cells`.
///
/// The count says how many cards there are, so cards that lapse on the same day say
/// that day once — three weekly cards of one account are the usual case. Days that
/// differ are listed in the order the provider sent them. A count with no detail list,
/// or with no dated card, stands alone.
///
/// The label column already says `resets`, so the dates need no word in front of them.
/// That buys the width a third date needs; past that the list keeps whole days and
/// says `+N` for the ones it left out, so a date is never cut in half and the row
/// never has to wrap onto one the frame cannot spare (ticket 42).
pub(crate) fn reset_cards_in(cards: &ResetCards, cells: usize) -> String {
    let count = plural(cards.count as usize, "card");
    let days = expiry_days(cards);
    if days.is_empty() {
        return count;
    }

    for shown in (0..=days.len()).rev() {
        let text = cards_value(&count, &days, shown);
        if width_of(&text) <= cells {
            return text;
        }
    }

    count
}

/// The count with the first `shown` days, then `+N` for the days left out.
fn cards_value(count: &str, days: &[String], shown: usize) -> String {
    let mut text = format!("{count} ·");
    if shown > 0 {
        text.push(' ');
        text.push_str(&days[..shown].join(", "));
    }
    let hidden = days.len() - shown;
    if hidden > 0 {
        text.push_str(&format!(" +{hidden}"));
    }
    text
}

/// The days the cards lapse on, `mm-dd`, each day once and first seen first.
fn expiry_days(cards: &ResetCards) -> Vec<String> {
    let mut days: Vec<String> = Vec::new();

    for card in cards.cards.iter().flatten() {
        let Some(at) = card.expires_at else {
            continue;
        };
        let day = at.strftime("%m-%d").to_string();
        if !days.contains(&day) {
            days.push(day);
        }
    }

    days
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

// --- the ledger ---------------------------------------------------------------

/// The ledger: one centred, ruled table for every account.
///
/// The frame is a fixed [`LEDGER_CELLS`] wide, so a wider terminal buys blank cells
/// on each side rather than a longer bar: five accounts read the same way at 80, 110
/// and 200 columns. The width is spent once, in the constants, and every row below
/// is built to the parts they spell out.
///
/// Rows are whole or absent. A rule closes every account, so a block that does not fit
/// is not started — except the block the fold stopped on, which is cut and says how
/// many rows that cost. The pattern is the same at every offset: the top rule, the
/// header and its underline stay pinned, the first visible block needs no rule above
/// it, and the bottom rule closes the visible table even when the last account in it
/// is not the last account there is. The count of what the frame is showing follows
/// the closed table as its last content line, and one blank row is kept between that
/// line and the footer: the table never sits flush against it.
fn ledger(view: &View<'_>, cells: usize, lines: usize, plan: &ScrollPlan) -> Vec<Line<'static>> {
    let inset = (cells - LEDGER_CELLS) / 2;
    // The footer belongs to the frame, not to the terminal's edge: it starts under the
    // left border and its age ends under the right one, at every width.
    let footer = indented(
        footer(
            view,
            (LEDGER_CELLS - 2 * LEDGER_INSET) as u16,
            plan.scrolls(),
        ),
        inset + LEDGER_INSET,
    );

    let items: Vec<Prepared<'_>> = groups(view.entries)
        .into_iter()
        .flatten()
        .map(|entry| prepare(entry, view.now))
        .collect();
    let blocks: Vec<Vec<Line<'static>>> = items
        .iter()
        .map(|item| ledger_block(item, view.display, inset))
        .collect();

    // The footer takes the last row; the rest is the table.
    let room = lines - 1;
    let mut content = vec![rule_line(inset, Rule::Top)];
    if room >= 2 {
        content.push(ledger_header(inset));
    }
    if room >= 3 {
        // A frame too short for a whole account has no rule under the header but this
        // one, and then it closes the table instead of dividing it.
        content.push(rule_line(
            inset,
            if room < LEDGER_CHROME_ROWS {
                Rule::Bottom
            } else {
                Rule::Middle
            },
        ));
    }
    if room < LEDGER_CHROME_ROWS {
        // Not even a header and a bottom border: the rules are all there is room for.
        return fit(content, footer, lines);
    }

    // The visible blocks and the rule between them. The first one has no rule above
    // it: the header's underline is that divider, which is why the table looks the
    // same at every offset.
    let mut used = 0;
    for (offset, at) in (plan.first..plan.first + plan.visible).enumerate() {
        let block = &blocks[at];

        if offset > 0 {
            content.push(rule_line(inset, Rule::Middle));
            used += 1;
        }

        if used + block.len() <= plan.budget {
            content.extend(block.iter().cloned());
            used += block.len();
        } else {
            content.extend(cut_block(block, plan.budget.saturating_sub(used), inset));
            break;
        }
    }

    content.push(rule_line(inset, Rule::Bottom));

    if plan.held {
        content.push(dim_line(
            inset + LEDGER_INSET,
            &scroll_note(plan, blocks.len()),
            cells as u16,
        ));
    }

    fit(content, footer, lines)
}

/// Puts a line inside the frame, `inset` blank cells from the terminal's edge.
fn indented(line: Line<'static>, inset: usize) -> Line<'static> {
    let mut spans = vec![Span::raw(" ".repeat(inset))];
    spans.extend(line.spans);
    Line::from(spans)
}

/// Which rule is being drawn: the three places a rule can sit in the table.
///
/// The kind decides the junctions and nothing else. A rule that opens the table
/// has the divider start under it, a rule that divides the table has the divider
/// cross it, and a rule that closes the table has the divider end above it.
#[derive(Clone, Copy)]
enum Rule {
    /// The table's top edge.
    Top,
    /// A rule inside the table: the header's underline, or the boundary between two
    /// accounts.
    Middle,
    /// The table's bottom edge, which closes it.
    Bottom,
}

impl Rule {
    /// The glyph the table's left edge takes where this rule sits.
    fn left(self) -> &'static str {
        match self {
            Rule::Top => Glyph::TOP_LEFT,
            Rule::Middle => Glyph::MIDDLE_LEFT,
            Rule::Bottom => Glyph::BOTTOM_LEFT,
        }
    }

    /// The glyph where the divider meets this rule.
    fn middle(self) -> &'static str {
        match self {
            Rule::Top => Glyph::TEE_DOWN,
            Rule::Middle => Glyph::CROSS,
            Rule::Bottom => Glyph::TEE_UP,
        }
    }

    /// The glyph the table's right edge takes where this rule sits.
    fn right(self) -> &'static str {
        match self {
            Rule::Top => Glyph::TOP_RIGHT,
            Rule::Middle => Glyph::MIDDLE_RIGHT,
            Rule::Bottom => Glyph::BOTTOM_RIGHT,
        }
    }
}

/// The one rule: a hairline from the table's left edge to its right, with the
/// divider's junction in the middle — at x = 2, 26 and 77, 23 cells of rule
/// between the first two and 50 between the last two. The top border, the header
/// underline, every account boundary and the bottom border are this same line, dim;
/// only the junctions change with the rule's place in the table.
fn rule(inset: usize, kind: Rule) -> String {
    let [left, middle, right] = LEDGER_RULE_JUNCTIONS;
    format!(
        "{inset}{corner}{first}{cross}{second}{end}{tail}",
        inset = " ".repeat(inset + left),
        corner = kind.left(),
        first = Glyph::RULE.repeat(middle - left - 1),
        cross = kind.middle(),
        second = Glyph::RULE.repeat(right - middle - 1),
        end = kind.right(),
        tail = " ".repeat(LEDGER_CELLS - right - 1),
    )
}

fn rule_line(inset: usize, kind: Rule) -> Line<'static> {
    Line::from(Span::styled(rule(inset, kind), dim()))
}

/// `account` over the gutter, then each column's name over its cells.
///
/// The whole row is secondary text: the header labels the columns, and a label that
/// competes with the numbers under it makes the table harder to read, not easier.
fn ledger_header(inset: usize) -> Line<'static> {
    let text = format!(
        "{inset}{line} {account} {line} {data} {line}",
        inset = " ".repeat(inset + LEDGER_INSET),
        line = Glyph::LINE,
        account = pad("account".to_string(), LEDGER_ACCOUNT_CELLS),
        data = ledger_header_data(),
    );
    Line::from(Span::styled(text, dim()))
}

/// The header's data cells. Each word sits over the column it names, and the last two
/// end where their numbers end, so `resets in` lines up with the countdowns.
fn ledger_header_data() -> String {
    let mut text = String::from("window");
    place_at(&mut text, LEDGER_BAR_AT, "remaining");
    place_ending(&mut text, LEDGER_COUNTDOWN_AT, "% left");
    place_ending(&mut text, LEDGER_DATA_CELLS, "resets in");
    text
}

/// Adds `word` at cell `column`, filling the cells in front of it with blanks.
fn place_at(text: &mut String, column: usize, word: &str) {
    text.push_str(&" ".repeat(column.saturating_sub(width_of(text))));
    text.push_str(word);
}

/// Adds `word` so that it ends at cell `column`, filling in front of it.
fn place_ending(text: &mut String, column: usize, word: &str) {
    let start = column.saturating_sub(width_of(word));
    text.push_str(&" ".repeat(start.saturating_sub(width_of(text))));
    text.push_str(word);
}

/// One account: the gutter and the data region row by row, so the plan sits under the
/// title and the second window stays level with it.
fn ledger_block(item: &Prepared<'_>, display: &DisplayConfig, inset: usize) -> Vec<Line<'static>> {
    let gutter = ledger_gutter(item);
    let data = ledger_data(item, display);
    let height = gutter.len().max(data.len());

    (0..height)
        .map(|row| {
            let mut spans = vec![
                Span::raw(" ".repeat(inset + LEDGER_INSET)),
                Span::styled(format!("{} ", Glyph::LINE), dim()),
            ];
            match gutter.get(row) {
                Some(cell) => spans.extend(cell.iter().cloned()),
                None => spans.push(Span::raw(" ".repeat(LEDGER_ACCOUNT_CELLS))),
            }
            spans.push(Span::styled(format!(" {} ", Glyph::LINE), dim()));
            match data.get(row) {
                Some(cell) => spans.extend(cell.iter().cloned()),
                None => spans.push(Span::raw(" ".repeat(LEDGER_DATA_CELLS))),
            }
            spans.push(Span::styled(format!(" {}", Glyph::LINE), dim()));
            Line::from(spans)
        })
        .collect()
}

/// The account's own column: the title, the plan under it, then the state.
///
/// A card sets the plan against the right edge of its title row; a ledger has no
/// such row to spare, and a fixed gutter puts every account's plan in one place.
fn ledger_gutter(item: &Prepared<'_>) -> Vec<Vec<Span<'static>>> {
    let mut rows = vec![ledger_title(item.entry)];

    let plan = plan_of(item.entry);
    if !plan.is_empty() {
        rows.push(filled(
            vec![Span::styled(fit_cells(&plan, LEDGER_ACCOUNT_CELLS), dim())],
            LEDGER_ACCOUNT_CELLS,
        ));
    }

    if !item.marks.is_empty() {
        rows.push(ledger_state(item));
    }

    rows
}

/// The account cell: [`Title::gutter`] in the gutter's own width, so the label leads,
/// bold, and the provider follows it dim — or stands alone when the two are the same.
fn ledger_title(entry: &Entry<'_>) -> Vec<Span<'static>> {
    Title::of(entry).gutter(LEDGER_ACCOUNT_CELLS)
}

/// `state auth! ~12m` in the gutter: the label secondary, the marker at normal weight,
/// so a failed account catches the eye without the row shouting.
fn ledger_state(item: &Prepared<'_>) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled("state", dim())];
    let mut used = width_of("state");

    for mark in &item.marks {
        let text = fit_cells(
            &format!(" {}", mark.text),
            LEDGER_ACCOUNT_CELLS.saturating_sub(used),
        );
        if text.is_empty() {
            break;
        }
        used += width_of(&text);
        spans.push(if mark.status {
            Span::styled(text, bold())
        } else {
            Span::styled(text, dim())
        });
    }

    filled(spans, LEDGER_ACCOUNT_CELLS)
}

/// The data region, one row per window, balance, reset count or note.
fn ledger_data(item: &Prepared<'_>, display: &DisplayConfig) -> Vec<Vec<Span<'static>>> {
    let mut rows = Vec::new();

    match item.snapshot {
        None => rows.push(ledger_note("not refreshed yet")),
        Some(snapshot) => {
            if item.rows.is_empty() {
                rows.extend(ledger_balance_rows(snapshot, display));
                rows.push(ledger_note(&empty_note(snapshot)));
            } else {
                rows.extend(item.rows.iter().map(|row| {
                    ledger_window_row(&row.name, row.percent, &row.countdown, row.tone)
                }));
                rows.extend(ledger_balance_rows(snapshot, display));
            }
            rows.extend(ledger_reset_rows(snapshot));
        }
    }

    rows
}

/// One window: name, bar, percentage, and the countdown under the header's `resets in`.
fn ledger_window_row(
    name: &str,
    percent: Option<f64>,
    countdown: &str,
    tone: Option<Color>,
) -> Vec<Span<'static>> {
    let mut spans = vec![
        Span::raw(pad(fit_cells(name, CARD_NAME_CELLS), CARD_NAME_CELLS)),
        Span::raw(" ".repeat(LEDGER_NAME_GAP)),
    ];

    match percent.filter(|value| value.is_finite()) {
        Some(value) => spans.extend(bar_spans(value, CARD_BAR_CELLS)),
        // An unknown value keeps the slot empty: a drawn bar would claim a number the
        // snapshot does not have.
        None => spans.push(Span::raw(" ".repeat(CARD_BAR_CELLS))),
    }
    spans.push(Span::raw(" ".repeat(CARD_BAR_GAP)));

    let percent_tone = Style::default().fg(tier(percent).unwrap_or(Color::Reset));
    match format_percent(percent) {
        Some(text) => {
            spans.push(Span::styled(
                format!("{text:>PERCENT_CELLS$}"),
                percent_tone,
            ));
            spans.push(Span::styled(" left", dim()));
        }
        None => {
            // The word `left` keeps its cells even here, so the countdown behind it
            // stays in its column instead of sliding left on one row.
            spans.push(Span::styled(format!("{:>PERCENT_CELLS$}", "--"), dim()));
            spans.push(Span::raw(" ".repeat(LEFT_CELLS)));
        }
    }

    spans.push(Span::styled(
        right_aligned(countdown, LEDGER_COUNTDOWN_CELLS),
        countdown_style(tone),
    ));
    filled(spans, LEDGER_DATA_CELLS)
}

/// A dim sentence in the data region, from the first cell: `no windows reported`.
fn ledger_note(text: &str) -> Vec<Span<'static>> {
    filled(
        vec![Span::styled(fit_cells(text, LEDGER_DATA_CELLS), dim())],
        LEDGER_DATA_CELLS,
    )
}

/// `balance      $64.99`: the label in the name column, the value in the cells the
/// bar and the numbers would have used.
fn ledger_labelled_row(label: &str, value: &str) -> Vec<Span<'static>> {
    filled(
        vec![
            Span::raw(pad(fit_cells(label, CARD_NAME_CELLS), CARD_NAME_CELLS)),
            Span::raw(" ".repeat(LEDGER_NAME_GAP)),
            Span::styled(fit_cells(value, LEDGER_DATA_CELLS - LEDGER_BAR_AT), dim()),
        ],
        LEDGER_DATA_CELLS,
    )
}

/// The line under a labelled row, aligned with the label's value.
fn ledger_continuation(value: &str) -> Vec<Span<'static>> {
    ledger_labelled_row("", value)
}

/// The same rules as a card's balance rows: an uncapped account still says so, a
/// balance that can be totalled with a spend gets the window bar, and balances of
/// different currencies never share a row.
fn ledger_balance_rows(snapshot: &Snapshot, display: &DisplayConfig) -> Vec<Vec<Span<'static>>> {
    let balances = normalise::visible_balances(&snapshot.balances);
    if balances.is_empty() {
        return if snapshot.unlimited {
            vec![ledger_labelled_row("balance", "unlimited")]
        } else {
            Vec::new()
        };
    }

    let texts: Vec<String> = balances
        .iter()
        .map(|balance| balance_text(balance, display))
        .collect();

    match balance_share(snapshot).filter(|share| share.is_finite()) {
        Some(share) => {
            let mut rows = vec![ledger_window_row("balance", Some(share), "", None)];
            rows.extend(texts.iter().map(|text| ledger_continuation(text)));
            rows
        }
        None => texts
            .iter()
            .enumerate()
            .map(|(index, text)| {
                if index == 0 {
                    ledger_labelled_row("balance", text)
                } else {
                    ledger_continuation(text)
                }
            })
            .collect(),
    }
}

/// `resets 3 cards · 12-22`, as a card writes them, in one row.
fn ledger_reset_rows(snapshot: &Snapshot) -> Vec<Vec<Span<'static>>> {
    let Some(cards) = snapshot.reset_cards.as_ref() else {
        return Vec::new();
    };
    if cards.count == 0 {
        return Vec::new();
    }

    vec![ledger_labelled_row(
        "resets",
        &reset_cards_in(cards, LEDGER_DATA_CELLS - LEDGER_BAR_AT),
    )]
}

/// Closes a composed cell with the blanks that make it exactly `cells` wide.
fn filled(mut spans: Vec<Span<'static>>, cells: usize) -> Vec<Span<'static>> {
    let used: usize = spans.iter().map(|span| width_of(&span.content)).sum();
    if used < cells {
        spans.push(Span::raw(" ".repeat(cells - used)));
    }
    spans
}

/// `text` pushed to the right of a `cells`-wide column. A text too long for the
/// column is cut with an ellipsis instead of pushing the frame out.
fn right_aligned(text: &str, cells: usize) -> String {
    let used = width_of(text);
    if used <= cells {
        format!("{}{text}", " ".repeat(cells - used))
    } else {
        fit_cells(text, cells)
    }
}

/// `text` in chunks of at most `cells` columns, broken between words so a date or a
/// currency is never cut in half. A word wider than the column gets its own chunk.
pub(crate) fn wrap(text: &str, cells: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut used = 0;

    for word in text.split_whitespace() {
        let width = width_of(word);
        if !current.is_empty() && used + 1 + width > cells {
            chunks.push(std::mem::take(&mut current));
            used = 0;
        }
        if !current.is_empty() {
            current.push(' ');
            used += 1;
        }
        current.push_str(&fit_cells(word, cells));
        used += width;
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }

    chunks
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

/// `╰─… 5 rows hidden ─────────────────────────╯`: the card's bottom edge, cut open
/// to say what the frame could not hold.
fn cap(width: usize, hidden: usize) -> Line<'static> {
    let head = format!(
        "{}─… {} hidden ",
        Glyph::CARD_BOTTOM_LEFT,
        plural(hidden, "row")
    );
    let rule = width.saturating_sub(width_of(&head) + 1);
    Line::from(Span::styled(
        format!(
            "{head}{}{}",
            Glyph::RULE.repeat(rule),
            Glyph::CARD_BOTTOM_RIGHT
        ),
        dim(),
    ))
}

/// A ledger block cut to the rows that are left, closed by the row that counts what
/// was lost. The rules around it are the promise that a block is whole, and a cut
/// block must not keep that promise by silence — so the last row it does draw says
/// how many it does not.
fn cut_block(lines: &[Line<'static>], rows: usize, inset: usize) -> Vec<Line<'static>> {
    if rows == 0 || lines.len() <= rows {
        return lines.to_vec();
    }

    let keep = rows - 1;
    let mut cut: Vec<Line<'static>> = lines[..keep].to_vec();
    cut.push(ledger_cut_row(lines.len() - keep, inset));
    cut
}

/// `│              │ … 3 rows hidden                               │`: the count of the
/// rows a cut block lost, in the column where its own rows would have been.
fn ledger_cut_row(hidden: usize, inset: usize) -> Line<'static> {
    let text = format!("\u{2026} {} hidden", plural(hidden, "row"));
    let mut spans = vec![
        Span::raw(" ".repeat(inset + LEDGER_INSET)),
        Span::styled(format!("{} ", Glyph::LINE), dim()),
        Span::raw(" ".repeat(LEDGER_ACCOUNT_CELLS)),
        Span::styled(format!(" {} ", Glyph::LINE), dim()),
    ];
    spans.extend(filled(
        vec![Span::styled(fit_cells(&text, LEDGER_DATA_CELLS), dim())],
        LEDGER_DATA_CELLS,
    ));
    spans.push(Span::styled(format!(" {}", Glyph::LINE), dim()));

    Line::from(spans)
}

/// The keys on the left, the age of the data on the right.
///
/// The key group has three states, and a hint the pane cannot honour is worse than no
/// hint at all: `r refresh` is offered only while a refresh would reach a provider,
/// `⠋ refreshing` says one is in flight, and while the interval blocks the request the
/// hint is simply gone. `j k scroll` joins them only while an account waits below the
/// fold, and for the same reason. All of them live in the left group so a narrow
/// terminal drops the age rather than the state.
fn footer(view: &View<'_>, width: u16, scrolls: bool) -> Line<'static> {
    let left = keys(view, scrolls, width as usize);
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

/// The key group in its states.
///
/// Every word here is dim, like the rest of the footer: a strip of hints carries one
/// weight, and a word that shines louder than its neighbours takes the frame away
/// from the numbers it describes. The states differ by their words instead — `r
/// refresh` is a key that acts, `refreshing` is what is happening, and a request the
/// interval blocks says nothing at all.
///
/// The group shrinks when a hint is gone, so `q close` moves left by the width of the
/// missing word. That happens once per provider interval, or once per scroll to the
/// end, not once per frame, and a hole held open in the footer would say less than the
/// keys that move. A frame too narrow for the whole group drops the same segments in
/// the same order — `r refresh` and its spinner first, then `j k scroll` — because the
/// age is on the right and is the first thing lost, and `q close` is never lost.
fn keys(view: &View<'_>, scrolls: bool, room: usize) -> Vec<Span<'static>> {
    let mut parts: Vec<Vec<Span<'static>>> = Vec::new();

    if view.refreshing {
        parts.push(vec![
            Span::styled(spin(view.spinner_frame), dim()),
            Span::styled(" refreshing", dim()),
        ]);
    } else if view.refresh_ready {
        parts.push(vec![Span::styled("r refresh", dim())]);
    }

    if scrolls {
        parts.push(vec![Span::styled("j k scroll", dim())]);
    }

    // `q` is never gated, so it stays dim in every state and is never dropped.
    parts.push(vec![Span::styled("q close", dim())]);

    while group_width(&parts, "   ") > room && parts.len() > 1 {
        parts.remove(0);
    }

    key_group(parts, "   ")
}

/// The key group as one line: the parts in order, separated by `separator`.
///
/// The separator is three spaces in the pane's own footer and a middot in the
/// frame a blocked pane draws: the two are different surfaces, and each says its
/// keys the way its own line does.
fn key_group(parts: Vec<Vec<Span<'static>>>, separator: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(separator.to_string()));
        }
        spans.extend(part);
    }

    spans
}

/// The cells a group of key segments takes, the separators between them included.
fn group_width(parts: &[Vec<Span<'static>>], separator: &str) -> usize {
    let words: usize = parts
        .iter()
        .flatten()
        .map(|span| width_of(span.content.as_ref()))
        .sum();

    words + width_of(separator) * parts.len().saturating_sub(1)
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
        "antigravity" => "Antigravity",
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

// --- the blocked frames ---------------------------------------------------------

/// Why the pane has no accounts to draw.
///
/// The two are different in kind, and they end differently: a configuration that
/// cannot load is a failure, and an install with nothing in it is not. They are
/// drawn the same way — one card with the reason, the details and the command —
/// because a person looking at the popup needs the same thing in both cases: what
/// happened, and what to run.
enum Blocker {
    /// A configuration that could not be loaded.
    Broken(StartupProblem),
    /// A configuration that loaded and holds no enabled account.
    Empty(StartupProblem),
}

impl Blocker {
    /// The problem behind the state: the reason, the details and the command.
    fn problem(&self) -> &StartupProblem {
        match self {
            Blocker::Broken(problem) | Blocker::Empty(problem) => problem,
        }
    }

    /// The text a pipe gets.
    ///
    /// A broken configuration gets the whole message: it is a failure, and the
    /// details are the reason for it. An empty install gets one line — the same one
    /// the tab bar shows — because there is nothing to report and a line is all a
    /// pipe carries.
    fn lines(&self) -> Vec<String> {
        match self {
            Blocker::Broken(problem) => problem.lines(),
            Blocker::Empty(problem) => vec![problem.line()],
        }
    }

    /// The exit a pipe gets: 2 for a failure, 0 for an install with nothing in it.
    ///
    /// C22 keeps 1 for an account that failed; a command that answered stays at 0.
    fn code(&self) -> ExitCode {
        match self {
            Blocker::Broken(_) => ExitCode::from(2),
            Blocker::Empty(_) => ExitCode::SUCCESS,
        }
    }
}

/// The state the environment is in when it has no account to show.
///
/// A missing configuration file is not an error — a fresh install has none — but it
/// is not an account either, and a surface that shows nothing has to say which of
/// the two it is in. A configuration that is there and holds no enabled account is
/// the same kind of state with a different command.
fn blocker(environment: &App) -> Option<Blocker> {
    if !environment.config_present {
        return Some(Blocker::Empty(StartupProblem::no_config(
            &environment.config_path,
        )));
    }

    if !environment
        .config
        .accounts
        .iter()
        .any(|account| account.enabled)
    {
        return Some(Blocker::Empty(StartupProblem::no_accounts(
            &environment.config_path,
        )));
    }

    None
}

/// The decision one attempt at starting makes.
///
/// The decision lives here and not in the event loop because it is the same
/// decision twice: the first attempt says whether the pane opens at all, and the
/// retry after `r` says whether it opens now. One function, one answer — and a
/// test that can hold both to the same rule.
///
/// The environment is the answer when there is something to draw, and the frame
/// that says why there is not is the failure.
fn next(attempt: Result<App, StartupProblem>) -> Result<App, Blocker> {
    match attempt {
        Ok(environment) => match blocker(&environment) {
            None => Ok(environment),
            Some(state) => Err(state),
        },
        Err(problem) => Err(Blocker::Broken(problem)),
    }
}

/// The frame the pane draws when it has no accounts to show.
///
/// One card — the pane's frame for a single subject — with the reason on its top
/// border, the details under it and the command that fixes it on a row of its own.
/// The card is as wide as the ledger and centred the same way, so a wide terminal
/// buys the same blank margin the table gets, and a narrow one gets the card the
/// pane's own accounts get.
///
/// The frame is a pure function of the problem and the size: it reads no file and
/// takes no clock reading, so every state it draws is assertable without a
/// terminal.
pub fn render_blocked(problem: &StartupProblem, width: u16, height: u16) -> Vec<Line<'static>> {
    let cells = width as usize;
    let lines = height as usize;

    if lines == 0 {
        return Vec::new();
    }

    let footer = blocked_footer(width);

    if cells < CARD_MIN_WIDTH {
        return fit(Vec::new(), footer, lines);
    }

    let inset = if cells >= LEDGER_CELLS {
        (cells - LEDGER_CELLS) / 2 + LEDGER_INSET
    } else {
        0
    };
    let card_cells = if cells >= LEDGER_CELLS {
        LEDGER_CELLS - 2 * LEDGER_INSET
    } else {
        cells
    };

    // The footer keeps the last row and the frame keeps a row of air above it, so
    // the card never sits flush against the keys.
    let budget = lines.saturating_sub(2);
    let card = blocked_card(problem, card_cells, cells - inset, budget);

    let content = card.into_iter().map(|line| indented(line, inset)).collect();
    fit(content, indented(footer, inset), lines)
}

/// The card a blocked pane draws: the reason on the border, the details under it,
/// and the command that fixes it.
///
/// A border costs three rows around the words — the top, the bottom, and the air
/// between the details and the command — so a frame too short for that drops the
/// border and says the same things without it, the way a frame too short for an
/// account's card does. The details are what a short frame gives up first: the
/// reason and the command are the two things a frame cannot do without.
fn blocked_card(
    problem: &StartupProblem,
    card_cells: usize,
    frame_cells: usize,
    budget: usize,
) -> Vec<Line<'static>> {
    let bordered = budget >= 3;
    let style = CardStyle::card(
        card_cells,
        &Geometry {
            bar: false,
            tall: false,
            time: false,
        },
    );
    // The room the words have: inside the border, or the whole frame without one.
    let room = if bordered { style.content } else { frame_cells };

    let mut details: Vec<String> = Vec::new();
    for line in problem.message().lines() {
        // The border carries the reason already; the message repeats it.
        if line.trim() == problem.short() {
            continue;
        }
        details.extend(detail_lines(line, room));
    }

    let room_for_details = if bordered {
        budget.saturating_sub(4)
    } else {
        budget.saturating_sub(2)
    };

    // A message the frame cannot hold is cut, and the last row it does draw says
    // so: a frame must never claim a whole message it did not draw.
    let cut = details.len() > room_for_details;
    details.truncate(room_for_details);
    if cut && let Some(last) = details.last_mut() {
        *last = marked(last, room);
    }

    let row = |content: Vec<Span<'static>>| {
        if bordered {
            framed(&style, content)
        } else {
            Line::from(content)
        }
    };

    let mut lines = Vec::new();

    lines.push(if bordered {
        titled_border(problem.short(), "", &style)
    } else {
        Line::from(Span::styled(fit_cells(problem.short(), room), bold()))
    });

    for detail in details {
        lines.push(row(vec![Span::styled(detail, dim())]));
    }

    // The air between the reason and the command, when there is a reason to set it
    // apart from.
    if bordered && lines.len() > 1 {
        lines.push(framed(&style, vec![Span::raw("")]));
    }

    lines.push(row(vec![Span::styled(
        fit_cells(problem.fix(), room),
        bold(),
    )]));

    if bordered {
        lines.push(border(&style));
    }

    lines
}

/// One line of the message, wrapped to the frame and keeping the message's own
/// indentation: a detail that continues keeps the indent it started with.
fn detail_lines(line: &str, room: usize) -> Vec<String> {
    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
    let body = line.trim();

    if body.is_empty() {
        return vec![String::new()];
    }

    let cells = room.saturating_sub(width_of(&indent));
    wrap(body, cells)
        .into_iter()
        .map(|chunk| format!("{indent}{chunk}"))
        .collect()
}

/// The row that says the message did not fit: the text, cut to the frame, and an
/// ellipsis so the reader knows there is more of it.
fn marked(text: &str, room: usize) -> String {
    if width_of(text) < room {
        return format!("{text}…");
    }

    fit_cells(text, room)
}

/// The keys of a frame that has no accounts: `q close · r retry`.
///
/// The separator is the one the tab bar's own lines use. The retry is the part a
/// narrow frame gives up — `q close` is never lost, exactly as in the pane's own
/// footer.
fn blocked_footer(width: u16) -> Line<'static> {
    let room = width as usize;
    let mut parts = vec![
        vec![Span::styled("q close", dim())],
        vec![Span::styled("r retry", dim())],
    ];

    while group_width(&parts, " · ") > room && parts.len() > 1 {
        parts.pop();
    }

    Line::from(key_group(parts, " · "))
}

// --- the command ---------------------------------------------------------------

/// The pane command: a terminal gets the interactive view, a pipe gets `get`'s text.
///
/// `start` is a second attempt at everything a run needs — the config read included —
/// so a person can fix a file without closing the popup. A configuration that cannot
/// load therefore has to reach this function rather than end the process: the popup
/// Herdr opens is the only place the reason can be read.
pub fn run(start: fn() -> Result<App, StartupProblem>) -> ExitCode {
    if !io::stdout().is_terminal() {
        return piped(start);
    }

    popup(start)
}

/// A pipe gets text, never escape codes.
///
/// The bytes are the ones `get` prints, or the one line that says why there is
/// nothing to print: a pipe that got nothing cannot be told apart from a pane that
/// drew nothing.
fn piped(start: fn() -> Result<App, StartupProblem>) -> ExitCode {
    let state = match next(start()) {
        Ok(environment) => return degraded(&environment),
        Err(state) => state,
    };

    for line in state.lines() {
        println!("{line}");
    }

    state.code()
}

/// The popup: the pane's own frames, and the frames it draws when it has nothing
/// to show.
///
/// A configuration that cannot load is a screen and not an exit: the person who
/// opened the popup is the one who can fix it, and `r` asks again without closing
/// the popup. When the answer is an environment with accounts in it, the pane takes
/// over the same popup.
fn popup(start: fn() -> Result<App, StartupProblem>) -> ExitCode {
    let mut screen: Option<Screen> = None;

    loop {
        let state = match next(start()) {
            Ok(environment) => {
                // There is something to draw: the pane takes over this popup.
                let screen = match screen.take() {
                    Some(screen) => screen,
                    None => match Screen::start() {
                        Ok(screen) => screen,
                        Err(error) => return cannot_draw(&error.to_string()),
                    },
                };
                return run_configured(&environment, screen);
            }
            Err(state) => state,
        };

        // The frame needs a terminal, and the popup keeps the one it has.
        if screen.is_none() {
            match Screen::start() {
                Ok(started) => screen = Some(started),
                Err(error) => return cannot_draw_state(&state, &error.to_string()),
            }
        }

        let frame = screen.as_mut().expect("the screen is there");
        match wait_for_answer(frame, state.problem()) {
            Ok(Answer::Retry) => continue,
            Ok(Answer::Close) => return ExitCode::SUCCESS,
            Err(error) => return cannot_draw(&error.to_string()),
        }
    }
}

/// What the person chose on a frame that has nothing to show.
enum Answer {
    /// `r`: ask again, in this popup.
    Retry,
    /// `q` or Esc: close the popup.
    Close,
}

/// Draws the frame of a pane that has nothing to show, and waits for the answer.
///
/// The wait is a read and not a poll: nothing in this frame moves, so there is
/// nothing to redraw until a key arrives — except a resize, which draws the frame
/// again in its new size.
fn wait_for_answer(screen: &mut Screen, problem: &StartupProblem) -> io::Result<Answer> {
    draw_blocked(&mut screen.terminal, problem)?;

    loop {
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                KeyCode::Char('r') => return Ok(Answer::Retry),
                KeyCode::Char('q') | KeyCode::Esc => return Ok(Answer::Close),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(Answer::Close);
                }
                _ => {}
            },
            Event::Resize(_, _) => draw_blocked(&mut screen.terminal, problem)?,
            _ => {}
        }
    }
}

/// Draws the frame of a pane that has nothing to show.
fn draw_blocked<B: Backend>(
    terminal: &mut Terminal<B>,
    problem: &StartupProblem,
) -> io::Result<()> {
    terminal
        .draw(|frame| {
            let area = frame.area();
            let lines = render_blocked(problem, area.width, area.height);
            frame.render_widget(Paragraph::new(lines), area);
        })
        .map(|_| ())
}

/// One run of a configuration that loaded.
fn run_configured(environment: &App, screen: Screen) -> ExitCode {
    match interactive(environment, screen) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => cannot_draw(&error.to_string()),
    }
}

/// A frame that could not be drawn.
///
/// The words go to stdout: it is the only stream a popup shows, and a person
/// looking at an empty box learns nothing from an exit code. The exit is 2 because
/// nothing was drawn.
fn cannot_draw(reason: &str) -> ExitCode {
    println!("quorgi: cannot draw the pane: {reason}");
    ExitCode::from(2)
}

/// The same, after the state has said what it would have drawn.
fn cannot_draw_state(state: &Blocker, reason: &str) -> ExitCode {
    for line in state.lines() {
        println!("{line}");
    }

    cannot_draw(reason)
}

/// The same bytes `get` prints, produced by the same gather with the same trigger.
///
/// Nothing is drawn and no key is read; a consumer that pipes the pane gets the text
/// shape the product already documents, and every account failure is in it as a
/// status rather than as an exit code (C22 keeps 0 for a command that answered).
fn degraded(environment: &App) -> ExitCode {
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

    let (reports, _) = match environment.query(
        &accounts,
        Some(&client),
        Trigger::Implicit,
        false,
        &mut |_report, _lines| {},
    ) {
        Ok(result) => result,
        Err(error) => return crate::fail(&error.to_string()),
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
    environment: &App,
    now: Timestamp,
) -> bool {
    accounts.iter().any(|account| {
        environment
            .policy(account)
            .is_some_and(|policy| explicit_allowed(state, account, policy, now))
    })
}

/// Whether the pane should ask the coordinator again.
///
/// The opening sweep is unconditional: the pane has not asked yet, and the coordinator
/// turns a fresh cache into a no-op. After that the loop waits out [`RECHECK`] and asks
/// only when something it draws has stopped being fresh. A never-observed account is
/// not *stale* — it has no age to compare — but it is not fresh either, and this sweep
/// is what gives it its first snapshot.
fn sweep_due(entries: &[Entry<'_>], now: Timestamp, since_last: Option<Duration>) -> bool {
    match since_last {
        None => true,
        Some(elapsed) => {
            elapsed >= RECHECK && entries.iter().any(|entry| !fresh_account(entry, now))
        }
    }
}

/// Whether one drawn account may still answer without a request.
///
/// An account without a policy is skipped: the worker skips it too, so it can neither
/// make the pane ask nor be refreshed by the answer.
fn fresh_account(entry: &Entry<'_>, now: Timestamp) -> bool {
    let Some(ttl_secs) = entry.ttl_secs else {
        return true;
    };
    let observed_at = entry.snapshot.and_then(|snapshot| snapshot.observed_at);
    Freshness::measure(observed_at, now, Some(ttl_secs)).is_fresh()
}

/// The interactive half: cache first, one refresh behind it, then keep drawing.
fn interactive(environment: &App, mut screen: Screen) -> io::Result<()> {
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
    // When the loop last asked the coordinator to refresh anything stale. `None` until
    // the opening sweep, which is why that first ask is unconditional.
    let mut last_check: Option<Instant> = None;
    let mut notice: Option<String> = None;
    // The first account drawn. The loop owns it and nothing else moves it: a refresh,
    // its completion and a resize all leave it where the person put it, and the
    // renderer clamps it to whatever the new frame can hold.
    let mut scroll = 0usize;
    // The clock the mascot counts from: when the popup opens, the entrance
    // plays and then its own idle life runs — the same drawings the streamed
    // report plays, but with the dog's own timing rather than a fixed script.
    let started = Instant::now();
    let mut life = art::Life::new();
    // What the spinner has waited towards its next turn, so a wake-up for a
    // pose boundary does not count as a full tick.
    let mut since_tick = Duration::ZERO;

    loop {
        let now = Timestamp::now();
        let (pose, left) = life.pose_after(started.elapsed());
        let snapshots = environment.snapshots(&accounts.iter().collect::<Vec<_>>());
        let entries = entries_for(environment, &accounts, &snapshots, false);

        let view = View {
            entries: &entries,
            display: &environment.config.display,
            now,
            refreshing,
            refresh_ready: refresh_ready(&environment.state.load(), &accounts, environment, now),
            spinner_frame,
            notice: notice.as_deref(),
            scroll,
            pose,
        };

        screen.terminal.draw(|frame| draw(frame, &view))?;

        // The furthest the list can start at this frame size, so a key can only ask
        // for something the next drawing would show. It is measured here, once per
        // frame, because the event handling below outlives the view — reloading a
        // notice would fight a live borrow of it — and a few measured rows cost less
        // than a key handler that guessed.
        let size = screen.terminal.size()?;
        // Measured at the height the frame is drawn at: the banner is rows the
        // accounts cannot use, and a limit that ignored them would let a key ask
        // for a frame the drawing never shows.
        let scroll_limit = scroll_limit(&view, size.width, size.height, crate::colour());

        // Opening the pane asks only for what the cache cannot answer: one implicit
        // refresh starts behind the first frame, so fresh data costs no request and
        // stale data opens the socket after the cache is on screen. A pane left open
        // asks again on [`RECHECK`], so a row that ages while a person watches it is
        // refreshed without a keypress. The worker takes the account lock and the
        // coordinator's gates decide the rest.
        let since_last = last_check.map(|at| at.elapsed());
        if !refreshing && sweep_due(&entries, now, since_last) {
            last_check = Some(Instant::now());
            refreshing = true;
            worker.start(sender.clone(), Trigger::Implicit);
        }

        // A refresh that finished while we were drawing is picked up here, before the
        // next frame: the snapshots are read from disk at the top of the loop.
        while let Ok(result) = receiver.try_recv() {
            refreshing = false;
            notice = result;
        }

        // The loop wakes when the mascot changes pose, or on the spinner's
        // quarter-second tick if that comes first, so every hold — even a
        // 40 ms entrance frame — lands as its own drawing.
        let wait = TICK.min(left);
        if event::poll(wait)? {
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
                                environment,
                                Timestamp::now(),
                            ) =>
                    {
                        notice = None;
                        refreshing = true;
                        worker.start(sender.clone(), Trigger::Explicit);
                    }
                    // Scrolling moves the accounts, not the table: one press, one
                    // account, and a press that would not move the frame is ignored
                    // rather than held, like a blocked `r`. The limit is the frame's
                    // own, so a key cannot ask for something the drawing would not
                    // show; a resize may have left the index past the end, so it is
                    // clamped before it moves.
                    KeyCode::Char('j') | KeyCode::Down | KeyCode::Char('k') | KeyCode::Up => {
                        scroll = scroll.min(scroll_limit);

                        match key.code {
                            KeyCode::Char('j') | KeyCode::Down if scroll < scroll_limit => {
                                scroll += 1
                            }
                            KeyCode::Char('k') | KeyCode::Up if scroll > 0 => scroll -= 1,
                            _ => {}
                        }
                    }
                    _ => {}
                },
                // A resize is a "draw again" the loop already does; a tick has no
                // input and only the spinner moves. Neither is a keypress, so a held
                // key cannot spin the glyph faster than the clock does.
                _ => {}
            }
        } else if ticked(&mut since_tick, wait) {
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
    environment: App,
    accounts: Vec<Account>,
}

impl Worker {
    fn new(environment: &App, accounts: Vec<Account>) -> Self {
        Self {
            environment: environment.clone(),
            accounts,
        }
    }

    /// Starts one background refresh. Its result travels back through `sender`; the
    /// thread is detached, and the pane's store is the only thing it leaves behind.
    /// The trigger is the caller's: opening the pane is implicit, `r` is explicit.
    fn start(&self, sender: mpsc::Sender<Option<String>>, trigger: Trigger) {
        let job = Job {
            environment: self.environment.clone(),
            accounts: self.accounts.clone(),
        };

        std::thread::spawn(move || {
            let result = job.run(trigger).map_err(|error| error.to_string());
            let _ = sender.send(result.err());
        });
    }
}

/// The owned half a thread needs; everything here is a clone of the environment.
struct Job {
    environment: App,
    accounts: Vec<Account>,
}

impl Job {
    fn run(self, trigger: Trigger) -> io::Result<()> {
        let client = ReqwestClient::new().map_err(io::Error::other)?;
        let accounts: Vec<&Account> = self.accounts.iter().collect();

        self.environment
            .query(
                &accounts,
                Some(&client),
                trigger,
                false,
                &mut |_report, _lines| {},
            )
            .map(|_| ())
            .map_err(|error| io::Error::other(error.to_string()))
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
    use std::path::PathBuf;

    use quorgi_core::config::Config;
    use quorgi_core::domain::{AccountId, Amount, ErrorInfo, ProviderId, ResetCard, ResetCards};
    use quorgi_core::state::StateStore;
    use quorgi_core::store::SnapshotStore;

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
            scroll: 0,
            pose: art::Pose::Idle(art::Idle::Rest),
        }
    }

    /// The same view with the mascot in another frame of its life.
    fn posed_pane<'a>(
        entries: &'a [Entry<'a>],
        display: &'a DisplayConfig,
        pose: art::Pose,
    ) -> View<'a> {
        View {
            pose,
            ..pane(entries, display)
        }
    }

    /// The frame as the cells a person would see — colours included.
    fn drawn(view: &View<'_>, width: u16, height: u16) -> ratatui::buffer::Buffer {
        drawn_at(view, width, height, false)
    }

    /// The same frame with the mascot the terminal would give it.
    fn drawn_at(view: &View<'_>, width: u16, height: u16, colour: bool) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal
            .draw(|f| {
                let area = f.area();
                let lines = compose(view, area.width, area.height, colour);
                f.render_widget(Paragraph::new(lines), area);
            })
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    /// A view at an offset, so a frame can be drawn where a person scrolled to
    /// without a terminal to press keys in.
    fn scrolled<'a>(
        entries: &'a [Entry<'a>],
        display: &'a DisplayConfig,
        scroll: usize,
    ) -> View<'a> {
        View {
            scroll,
            ..pane(entries, display)
        }
    }

    /// Every row of a frame with the mascot on top, padded to the frame's width.
    fn bannered(view: &View<'_>, width: u16, height: u16) -> Vec<String> {
        rows_of(&drawn_at(view, width, height, true), width, height)
    }

    /// Every row of the frame, padded to the frame's width.
    fn grid(view: &View<'_>, width: u16, height: u16) -> Vec<String> {
        rows_of(&drawn(view, width, height), width, height)
    }

    fn rows_of(buffer: &ratatui::buffer::Buffer, width: u16, height: u16) -> Vec<String> {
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
        trimmed(view, width, height).join("\n")
    }

    /// The frame as lines with their trailing blanks removed, which is how the mockup
    /// records a frame: the width is asserted once, separately, instead of on every
    /// line.
    fn trimmed(view: &View<'_>, width: u16, height: u16) -> Vec<String> {
        grid(view, width, height)
            .iter()
            .map(|row| row.trim_end().to_string())
            .collect()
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

    /// The C2 mockup at 110 × 40, copied from its own frame: every line here is a line
    /// the pane draws, trailing blanks aside.
    const LEDGER_AT_110: [&str; 40] = [
        "                 ┌───────────────────────┬──────────────────────────────────────────────────┐",
        "                 │ account               │ window       remaining       % left    resets in │",
        "                 ├───────────────────────┼──────────────────────────────────────────────────┤",
        "                 │ OpenCode Go           │ rolling      ██████████    99% left        4h25m │",
        "                 │                       │ weekly       █████░░░░░    50% left        7h25m │",
        "                 │                       │ monthly      █████░░░░░    48% left       18h59m │",
        "                 ├───────────────────────┼──────────────────────────────────────────────────┤",
        "                 │ GLM · Z.ai            │ 5h           ██████░░░░    63% left         2h3m │",
        "                 │ lite                  │ 7d           ██████░░░░    55% left        2d19h │",
        "                 ├───────────────────────┼──────────────────────────────────────────────────┤",
        "                 │ MiniMax               │ general · 5h ████░░░░░░    42% left        4h25m │",
        "                 │                       │ general · 7d █████████░    94% left        6d23h │",
        "                 ├───────────────────────┼──────────────────────────────────────────────────┤",
        "                 │ RelaySample · NewAPI  │ balance      $64.99                              │",
        "                 │                       │ no windows reported                              │",
        "                 ├───────────────────────┼──────────────────────────────────────────────────┤",
        "                 │ magpie / zai · magpie │ 5 hours      ██████░░░░    63% left         2h3m │",
        "                 │ lite                  │ 7 days       ██████░░░░    55% left        2d19h │",
        "                 └───────────────────────┴──────────────────────────────────────────────────┘",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "                 r refresh   q close                                          updated 16s ago",
    ];

    /// The same frame at 80 × 25, where the ledger fills the terminal.
    const LEDGER_AT_80: [&str; 25] = [
        "  ┌───────────────────────┬──────────────────────────────────────────────────┐",
        "  │ account               │ window       remaining       % left    resets in │",
        "  ├───────────────────────┼──────────────────────────────────────────────────┤",
        "  │ OpenCode Go           │ rolling      ██████████    99% left        4h25m │",
        "  │                       │ weekly       █████░░░░░    50% left        7h25m │",
        "  │                       │ monthly      █████░░░░░    48% left       18h59m │",
        "  ├───────────────────────┼──────────────────────────────────────────────────┤",
        "  │ GLM · Z.ai            │ 5h           ██████░░░░    63% left         2h3m │",
        "  │ lite                  │ 7d           ██████░░░░    55% left        2d19h │",
        "  ├───────────────────────┼──────────────────────────────────────────────────┤",
        "  │ MiniMax               │ general · 5h ████░░░░░░    42% left        4h25m │",
        "  │                       │ general · 7d █████████░    94% left        6d23h │",
        "  ├───────────────────────┼──────────────────────────────────────────────────┤",
        "  │ RelaySample · NewAPI  │ balance      $64.99                              │",
        "  │                       │ no windows reported                              │",
        "  ├───────────────────────┼──────────────────────────────────────────────────┤",
        "  │ magpie / zai · magpie │ 5 hours      ██████░░░░    63% left         2h3m │",
        "  │ lite                  │ 7 days       ██████░░░░    55% left        2d19h │",
        "  └───────────────────────┴──────────────────────────────────────────────────┘",
        "",
        "",
        "",
        "",
        "",
        "  r refresh   q close                                          updated 16s ago",
    ];

    /// One account of the mockup: the label, the provider id, and what its snapshot
    /// says.
    struct Fixture {
        label: &'static str,
        provider: &'static str,
        snapshot: Snapshot,
    }

    /// A window of the mockup: a name, what is left of it, and how long until it resets.
    fn ledger_window(name: &str, left: f64, resets_in: i64) -> Window {
        Window {
            resets_at: Some(now() + jiff::SignedDuration::from_secs(resets_in)),
            ..window(name, left)
        }
    }

    /// The five accounts of the mockup, in their order, with their real countdowns:
    /// the frames above are this data, so a change to either is a change to a fixture.
    fn ledger_accounts() -> Vec<Fixture> {
        let observed = now() - jiff::SignedDuration::from_secs(16);
        let account = |id: &str, provider: &str| Snapshot {
            account: AccountId::new(id),
            provider: ProviderId::new(provider),
            status: Status::Ok,
            plan: None,
            windows: Vec::new(),
            balances: Vec::new(),
            unlimited: false,
            reset_cards: None,
            observed_at: Some(observed),
            source_time: None,
            error: None,
        };

        vec![
            Fixture {
                label: "OpenCode Go",
                provider: "opencode-go",
                snapshot: Snapshot {
                    windows: vec![
                        ledger_window("rolling", 99.0, 15_900),
                        ledger_window("weekly", 50.0, 26_700),
                        ledger_window("monthly", 48.0, 68_340),
                    ],
                    ..account("opencode-go", "opencode-go")
                },
            },
            Fixture {
                label: "GLM",
                provider: "zai",
                snapshot: Snapshot {
                    plan: Some("lite".to_string()),
                    windows: vec![
                        ledger_window("5h", 63.0, 7_380),
                        ledger_window("7d", 55.0, 241_200),
                    ],
                    ..account("glm-work", "zai")
                },
            },
            Fixture {
                label: "MiniMax",
                provider: "minimax",
                snapshot: Snapshot {
                    windows: vec![
                        ledger_window("general · 5h", 42.0, 15_900),
                        ledger_window("general · 7d", 94.0, 601_200),
                    ],
                    ..account("minimax", "minimax")
                },
            },
            Fixture {
                label: "RelaySample",
                provider: "newapi",
                snapshot: Snapshot {
                    balances: vec![Balance {
                        value: 64.99,
                        unit: Unit::Usd {
                            currency: "USD".to_string(),
                        },
                    }],
                    ..account("happy", "newapi")
                },
            },
            Fixture {
                label: "magpie / zai",
                provider: "magpie",
                snapshot: Snapshot {
                    plan: Some("lite".to_string()),
                    windows: vec![
                        ledger_window("5 hours", 63.0, 7_380),
                        ledger_window("7 days", 55.0, 241_200),
                    ],
                    ..account("magpie-zai", "magpie")
                },
            },
        ]
    }

    /// The mockup's five accounts and one more: a frame that cannot hold them all has
    /// an account past the fold at its first offset, so the count reads `1-5 of 6`
    /// rather than naming a single block.
    fn six_accounts() -> Vec<Fixture> {
        let observed = now() - jiff::SignedDuration::from_secs(16);
        let mut fixtures = ledger_accounts();
        fixtures.push(Fixture {
            label: "main",
            provider: "codex",
            snapshot: Snapshot {
                account: AccountId::new("codex-main"),
                provider: ProviderId::new("codex"),
                status: Status::Ok,
                plan: None,
                windows: vec![
                    ledger_window("5h", 71.0, 7_200),
                    ledger_window("7d", 33.0, 302_400),
                ],
                balances: Vec::new(),
                unlimited: false,
                reset_cards: None,
                observed_at: Some(observed),
                source_time: None,
                error: None,
            },
        });
        fixtures
    }

    /// The fixtures as the renderer takes them, borrowing the snapshots they own.
    fn entries_of(fixtures: &[Fixture]) -> Vec<Entry<'_>> {
        fixtures
            .iter()
            .map(|fixture| Entry {
                label: fixture.label,
                provider: fixture.provider,
                snapshot: Some(&fixture.snapshot),
                ttl_secs: Some(300),
                refreshing: false,
            })
            .collect()
    }

    /// The gutter divider is a space, the `│`, and one more: whatever the title cell
    /// holds, the data region starts in the same cell.
    fn assert_divider(row: &str, inset: usize) {
        assert_eq!(at(row, inset + 25), ' ');
        assert_eq!(at(row, inset + 26), '│', "the divider moved: {row}");
        assert_eq!(at(row, inset + 27), ' ');
    }

    /// The ledger's three rules, as the cells a person would see them: the top rule
    /// opens the table, a middle rule divides it, and the bottom rule closes it.
    /// The ledger is 80 cells wide, so only the margin moves with the frame.
    fn rules(inset: usize) -> (String, String, String) {
        let margin = " ".repeat(inset + 2);
        let gutter = "─".repeat(23);
        let data = "─".repeat(50);
        (
            format!("{margin}┌{gutter}┬{data}┐"),
            format!("{margin}├{gutter}┼{data}┤"),
            format!("{margin}└{gutter}┴{data}┘"),
        )
    }

    #[test]
    fn the_ledger_reproduces_the_mockup_at_a_hundred_and_ten_by_forty() {
        let fixtures = ledger_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        assert_eq!(trimmed(&pane(&entries, &display), 110, 40), LEDGER_AT_110);
    }

    #[test]
    fn the_ledger_reproduces_the_mockup_at_eighty_by_twenty_five() {
        let fixtures = ledger_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        assert_eq!(trimmed(&pane(&entries, &display), 80, 25), LEDGER_AT_80);
    }

    /// The line vocabulary, in one place: the rules, the divider and the card's
    /// borders are the terminal's own light box-drawing characters, and nothing
    /// else. The ASCII that drew them rough is gone for good.
    #[test]
    fn the_lines_are_drawn_from_the_panes_own_glyphs() {
        let fixtures = ledger_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        // The table's rules: a hairline, the table's corners and the divider's
        // junctions, and not one cell of anything else.
        let ledger = grid(&view, 80, 25);
        for row in [0usize, 2, 6, 18] {
            assert!(
                ledger[row]
                    .chars()
                    .all(|cell| cell == ' ' || "─┌┐└┘├┤┬┴┼".contains(cell)),
                "a rule is a hairline and its junctions: {:?}",
                ledger[row]
            );
        }

        // The table's rows: the two sides and the divider, three uprights to a row.
        for row in [1usize, 3, 4] {
            assert!(
                !ledger[row].contains('|'),
                "the upright is the terminal's own: {:?}",
                ledger[row]
            );
            assert_eq!(
                ledger[row].matches('│').count(),
                3,
                "three uprights: {:?}",
                ledger[row]
            );
        }

        // The card: round corners around the same hairline, and the same upright.
        let card = grid(&view, 60, 22);
        assert!(card[0].starts_with('╭'), "{}", card[0]);
        assert!(card[0].trim_end().ends_with('╮'), "{}", card[0]);
        assert!(card[4].starts_with('╰'), "{}", card[4]);
        assert!(card[4].trim_end().ends_with('╯'), "{}", card[4]);
        assert!(
            !card.join("\n").contains('|'),
            "the card has no ASCII border: {card:#?}"
        );
    }

    #[test]
    fn the_ledger_tints_a_countdown_that_is_near_its_reset() {
        // The fixture's span is five hours, so thirty minutes left is a tenth of it
        // and three hours is more than half.
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.windows = vec![
            Window {
                resets_at: Some(now() + jiff::SignedDuration::from_secs(30 * 60)),
                ..window("near", 90.0)
            },
            Window {
                resets_at: Some(now() + jiff::SignedDuration::from_secs(3 * 3_600)),
                ..window("far", 90.0)
            },
        ];
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let view = pane(&entries, &display);
        let rows = grid(&view, 80, 12);
        let buffer = drawn(&view, 80, 12);
        let at = |row: usize, needle: &str| {
            let column = cell_of(&rows[row], needle) as u16;
            buffer.cell((column, row as u16)).map(|cell| cell.fg)
        };

        assert_eq!(at(3, "30m0s"), Some(Color::Red));
        assert_eq!(at(4, "3h0m"), Some(Color::Reset));
    }

    #[test]
    fn one_account_fills_a_card_with_its_identity_plan_windows_and_times() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 52, 8);
        let border = format!("╰{}╯", "─".repeat(50));

        assert!(rows[0].starts_with("╭─ main · Codex"), "{}", rows[0]);
        assert!(rows[0].ends_with("plus ─╮"), "{}", rows[0]);
        assert!(
            rows[1].contains("5-hour") && rows[1].contains("43% left"),
            "{}",
            rows[1]
        );
        assert_eq!(
            cell_of(&rows[1], "█"),
            14,
            "the bar starts after the label column: {}",
            rows[1]
        );
        assert_eq!(
            cell_of(&rows[2], "resets in 2h14m"),
            14,
            "the time starts where the bar starts: {}",
            rows[2]
        );
        assert!(
            rows[3].contains("weekly") && rows[3].contains("12%"),
            "{}",
            rows[3]
        );
        assert_eq!(rows[5].trim_end(), border);
        assert!(rows[7].contains("r refresh   q close"), "{}", rows[7]);
        assert!(rows[7].contains("updated 0s ago"), "{}", rows[7]);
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

        let positions: Vec<usize> = ["main · Codex", "old · Codex", "work · Z.ai"]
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
        assert_eq!(text.matches("· Codex").count(), 2, "{text}");
    }

    #[test]
    fn a_card_puts_the_title_into_the_top_border() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 64, 5);

        assert!(rows[0].starts_with("╭─ main · Codex"), "{}", rows[0]);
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
    fn the_title_puts_the_plan_against_the_right_edge_in_secondary_text() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let view = pane(&entries, &display);
        let rows = grid(&view, 64, 5);
        let buffer = drawn(&view, 64, 5);

        assert!(rows[0].starts_with("╭─ main · Codex"), "{}", rows[0]);
        assert!(rows[0].trim_end().ends_with("plus ─╮"), "{}", rows[0]);
        assert!(
            modifier_at(&buffer, 0, cell_of(&rows[0], "main")).contains(Modifier::BOLD),
            "the title is the card's own weight: {}",
            rows[0]
        );
        assert!(
            modifier_at(&buffer, 0, cell_of(&rows[0], "plus")).contains(Modifier::DIM),
            "the plan reads as secondary text: {}",
            rows[0]
        );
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

        assert_eq!(bars(72), 10, "a card keeps one ten-cell bar");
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

        let rows = grid(&pane(&entries, &display), 64, 6);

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

        let rows = grid(&pane(&entries, &display), 64, 6);

        assert!(rows[2].contains("--"), "{}", rows[2]);
        assert!(
            !rows[2].contains('█') && !rows[2].contains('░'),
            "an unknown percentage claims no bar: {}",
            rows[2]
        );
        assert_eq!(
            cell_of(&rows[2], "--"),
            cell_of(&rows[1], "%") - 1,
            "the dashes end where the number ends:\n{}",
            rows.join("\n")
        );
        assert_eq!(
            cell_of(&rows[2], "resets"),
            cell_of(&rows[1], "resets"),
            "the time keeps its column:\n{}",
            rows.join("\n")
        );

        // Under the numbers the `left` slot stays open even when there is no number to
        // put in it, so the time does not slide left on one row.
        let tall = grid(&pane(&entries, &display), 52, 8);
        assert_eq!(
            cell_of(&tall[4], "resets"),
            cell_of(&tall[2], "resets"),
            "{}",
            tall.join("\n")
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

        let rows = grid(&pane(&entries, &display), 64, 6);

        assert_eq!(
            rows[1].matches('░').count(),
            10,
            "a zero percent still has a bar: {}",
            rows[1]
        );
        assert_eq!(rows[1].matches('█').count(), 0, "{}", rows[1]);
        assert!(rows[1].contains("0%"), "{}", rows[1]);
        assert_eq!(
            rows[2].matches(['█', '░']).count(),
            0,
            "an unknown value has no bar: {}",
            rows[2]
        );
        assert!(rows[2].contains("--"), "{}", rows[2]);
    }

    #[test]
    fn the_bar_is_filled_by_what_is_left_and_coloured_in_three_tiers() {
        let values = [5.0, 14.9, 15.0, 39.9, 40.0, 100.0];
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.windows = values.iter().map(|left| window("window", *left)).collect();
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let view = pane(&entries, &display);
        let rows = grid(&view, 64, 10);
        let buffer = drawn(&view, 64, 10);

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
            let row = 1 + index as u16;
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
    fn a_countdown_carries_the_tier_of_the_span_it_has_left_and_a_distant_one_stays_secondary() {
        // A five-hour window: half an hour left is a tenth of the span, an hour and a
        // half is three tenths, and three hours is more than half.
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.windows = [30 * 60, 90 * 60, 3 * 3_600]
            .iter()
            .enumerate()
            .map(|(index, ahead)| Window {
                resets_at: Some(now() + jiff::SignedDuration::from_secs(*ahead)),
                ..window(&format!("w{index}"), 90.0)
            })
            .collect();
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let view = pane(&entries, &display);
        let rows = grid(&view, 64, 10);
        let buffer = drawn(&view, 64, 10);

        let cell = |row: usize, needle: &str| {
            let column = cell_of(&rows[row], needle) as u16;
            (
                buffer.cell((column, row as u16)).map(|cell| cell.fg),
                buffer.cell((column, row as u16)).map(|cell| cell.modifier),
            )
        };

        assert_eq!(cell(1, "30m0s").0, Some(Color::Red));
        assert_eq!(cell(2, "1h30m").0, Some(Color::Yellow));

        // Far from its reset the countdown is secondary text: the theme's own ink,
        // dimmed, and the words that name it are dimmed on every row alike.
        let (far, far_modifier) = cell(3, "3h0m");
        assert_eq!(far, Some(Color::Reset));
        assert!(far_modifier.expect("style").contains(Modifier::DIM));
        let (_, words) = cell(1, "resets in");
        assert!(words.expect("style").contains(Modifier::DIM));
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

        let buffer = drawn(&pane(&entries, &display), 64, 12);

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

        assert!(text.contains("main · Codex"), "{text}");
        assert!(text.contains("not refreshed yet"), "{text}");
    }

    #[test]
    fn every_status_that_is_not_ok_has_its_marker_in_the_state_row_and_a_placeholder() {
        let cases = [
            (Status::Unauthenticated, "auth!"),
            (Status::RateLimited, "⏳"),
            (Status::Unavailable, "!"),
            (Status::Misconfigured, "cfg!"),
            (Status::Held, "hold!"),
        ];

        for (status, marker) in cases {
            let mut snapshot = snapshot("codex-main", "codex", status);
            snapshot.windows.clear();
            snapshot.error = Some(ErrorInfo::new("provider rejected the credential"));
            let entries = [entry("main", "codex", &snapshot)];
            let display = DisplayConfig::default();

            let view = pane(&entries, &display);
            let rows = grid(&view, 64, 7);
            let buffer = drawn(&view, 64, 7);
            let text = text(&view, 64, 7);

            assert!(
                rows[1].contains("state"),
                "{status:?} has its own state row: {text}"
            );
            assert!(
                rows[1].contains(marker),
                "{status:?} lost its marker: {text}"
            );

            // The label is secondary, the marker is not: one abnormal window may not
            // dim or redden the row that reports it.
            let label = buffer.cell((2, 1)).expect("the state label");
            assert!(
                label.modifier.contains(Modifier::DIM),
                "{status:?} keeps its label dim"
            );
            let mark = buffer
                .cell((cell_of(&rows[1], marker) as u16, 1))
                .expect("the marker cell");
            assert!(
                mark.modifier.contains(Modifier::BOLD) && !mark.modifier.contains(Modifier::DIM),
                "{status:?} draws its marker at normal brightness: {text}"
            );
            assert_eq!(mark.fg, Color::Reset, "{status:?} does not tint the marker");
            assert!(
                rows[2].contains("no data"),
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

        let rows = grid(&pane(&entries, &display), 64, 9);

        assert!(rows[1].contains("state"), "{}", rows[1]);
        assert!(rows[1].contains("~12m"), "{}", rows[1]);
        assert!(
            rows[2].contains("5-hour"),
            "the data is still there: {}",
            rows[2]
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

        let rows = grid(&pane(&entries, &display), 64, 7);
        let text = rows.join("\n");

        assert!(rows[2].contains("→"), "{text}");
        assert!(!text.contains("resets in"), "{text}");
        assert!(rows[1].contains("70%"), "{text}");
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

        let rows = grid(&pane(&entries, &display), 64, 6);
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
                value: 3.5,
                unit: Unit::Usd {
                    currency: "CNY".to_string(),
                },
            },
        ];
        let entries = [entry("router", "newapi", &snapshot)];
        let display = DisplayConfig::default();

        let view = pane(&entries, &display);
        let rows = grid(&view, 64, 8);
        let text = text(&view, 64, 8);

        assert!(
            rows[1].contains("balance") && rows[1].contains("$12.40"),
            "{text}"
        );
        assert_eq!(
            cell_of(&rows[2], "¥3.50"),
            14,
            "the second currency gets its own row: {text}"
        );
        assert!(!text.contains("CNY)"), "nothing was converted: {text}");
    }

    #[test]
    fn a_zero_balance_beside_money_is_not_a_second_row() {
        // DeepSeek answers one row per currency, and an account that never bought
        // dollars still gets `USD 0.00` back. Beside the yuan it holds, that zero is
        // not a second wallet: it draws no row, so the account reads as one balance.
        let mut snapshot = snapshot("deepseek", "deepseek", Status::Ok);
        snapshot.windows.clear();
        snapshot.balances = vec![
            Balance {
                value: 0.0,
                unit: Unit::Usd {
                    currency: "USD".to_string(),
                },
            },
            Balance {
                value: 16.78,
                unit: Unit::Usd {
                    currency: "CNY".to_string(),
                },
            },
        ];
        let entries = [entry("deepseek", "deepseek", &snapshot)];
        let display = DisplayConfig::default();

        let view = pane(&entries, &display);
        let text = text(&view, 64, 8);

        assert!(text.contains("¥16.78"), "{text}");
        assert!(
            !text.contains("$0.00"),
            "the empty currency stays out: {text}"
        );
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

        let text = text(&pane(&entries, &display), 64, 6);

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

        let text = text(&pane(&entries, &display), 64, 6);

        assert!(text.contains("$12.40 (no USD→CNY rate"), "{text}");
    }

    #[test]
    fn an_unlimited_account_with_no_balance_still_gets_a_balance_row() {
        let mut snapshot = snapshot("anyrouter", "newapi", Status::Ok);
        snapshot.windows.clear();
        snapshot.unlimited = true;
        let entries = [entry("router", "newapi", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 64, 7);
        let text = rows.join("\n");

        assert!(
            rows[1].contains("balance") && rows[1].contains("unlimited"),
            "{text}"
        );
        assert!(
            rows[2].contains("no windows reported"),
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
        let rows = grid(&view, 64, 10);
        let buffer = drawn(&view, 64, 10);

        // The balance bar starts where the window bar starts, and the money moves to
        // its own row so a long conversion cannot squeeze the bar.
        assert_eq!(cell_of(&rows[1], "█"), 14, "{}", rows[1]);
        assert_eq!(cell_of(&rows[2], "█"), 14, "{}", rows[2]);
        assert!(rows[2].contains("balance"), "{}", rows[2]);
        assert_eq!(
            buffer.cell((14, 2)).map(|cell| cell.fg),
            Some(Color::Yellow),
            "29% of the total is caution"
        );
        assert_eq!(
            cell_of(&rows[3], "$12.40"),
            14,
            "the amount hangs under the bar: {}",
            rows[3]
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
    fn reset_cards_count_and_days_read_on_one_row() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.reset_cards = Some(reset_cards(2, Some(&[Some(86_400), Some(7 * 86_400)])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 64, 10);
        let card_rows = |needle: &str| rows.iter().filter(|row| row.contains(needle)).count();

        // `resets in` names the countdown column, so only the card row counts here.
        assert_eq!(card_rows("cards ·"), 1, "{rows:#?}");
        assert!(
            rows[3].contains("resets      2 cards · 11-14, 11-20"),
            "{}",
            rows[3]
        );
    }

    #[test]
    fn three_days_print_whole_in_the_ledger_row() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.reset_cards = Some(reset_cards(
            3,
            Some(&[Some(86_400), Some(2 * 86_400), Some(3 * 86_400)]),
        ));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 80, 12);
        let card_rows: Vec<&String> = rows.iter().filter(|row| row.contains("cards ·")).collect();

        assert_eq!(card_rows.len(), 1, "{rows:#?}");
        assert!(
            card_rows[0].contains("3 cards · 11-14, 11-15, 11-16"),
            "{}",
            card_rows[0]
        );
        assert!(!card_rows[0].contains('…'), "{}", card_rows[0]);
    }

    #[test]
    fn a_date_list_too_long_keeps_whole_days_and_says_how_many_it_left_out() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.reset_cards = Some(reset_cards(
            5,
            Some(&[
                Some(86_400),
                Some(2 * 86_400),
                Some(3 * 86_400),
                Some(4 * 86_400),
                Some(5 * 86_400),
            ]),
        ));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 80, 12);
        let card_rows: Vec<&String> = rows.iter().filter(|row| row.contains("cards ·")).collect();

        assert_eq!(card_rows.len(), 1, "{rows:#?}");
        assert!(
            card_rows[0].contains("5 cards · 11-14, 11-15, 11-16 +2"),
            "{}",
            card_rows[0]
        );
        assert!(!card_rows[0].contains('…'), "{}", card_rows[0]);
    }

    #[test]
    fn a_long_date_list_costs_no_extra_row() {
        let long_days = [86_400, 2 * 86_400, 3 * 86_400, 4 * 86_400, 5 * 86_400].map(Some);
        let short_days = [86_400, 2 * 86_400].map(Some);

        let mut long = snapshot("codex-main", "codex", Status::Ok);
        long.reset_cards = Some(reset_cards(5, Some(&long_days)));
        let mut short = snapshot("codex-main", "codex", Status::Ok);
        short.reset_cards = Some(reset_cards(2, Some(&short_days)));

        let long_entries = [entry("main", "codex", &long)];
        let short_entries = [entry("main", "codex", &short)];
        let display = DisplayConfig::default();

        let long_rows = grid(&pane(&long_entries, &display), 80, 12);
        let short_rows = grid(&pane(&short_entries, &display), 80, 12);

        assert_eq!(long_rows.len(), short_rows.len(), "{long_rows:#?}");
    }

    #[test]
    fn cards_that_lapse_on_the_same_day_are_dated_once() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.reset_cards = Some(reset_cards(3, Some(&[Some(7 * 86_400); 3])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 64, 10);

        assert!(
            rows[3].contains("resets      3 cards · 11-20"),
            "{}",
            rows[3]
        );
        assert_eq!(rows[3].matches("11-20").count(), 1, "{}", rows[3]);
    }

    #[test]
    fn a_count_with_no_day_to_show_keeps_its_row_and_drops_the_dates() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.reset_cards = Some(reset_cards(2, None));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 64, 10);

        assert!(rows[3].contains("resets      2 cards"), "{}", rows[3]);
        assert!(!rows[3].contains('·'), "{}", rows[3]);
    }

    #[test]
    fn a_count_of_zero_costs_no_row() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.reset_cards = Some(reset_cards(0, Some(&[])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let text = text(&pane(&entries, &display), 64, 10);

        // `resets in` still names the countdown column; no card row is drawn.
        assert!(!text.contains("cards"), "{text}");
    }

    #[test]
    fn the_ledger_writes_the_cards_on_one_row() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.reset_cards = Some(reset_cards(3, Some(&[Some(7 * 86_400); 3])));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 110, 12);
        let card_rows: Vec<&String> = rows.iter().filter(|row| row.contains("cards ·")).collect();

        assert_eq!(card_rows.len(), 1, "{rows:#?}");
        assert!(card_rows[0].contains("3 cards · 11-20"), "{}", card_rows[0]);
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

        let ready = grid(&pane(&entries, &display), 64, 8);
        assert!(ready[7].contains("r refresh   q close"), "{}", ready[7]);

        let mut blocked = pane(&entries, &display);
        blocked.refresh_ready = false;
        let rows = grid(&blocked, 64, 8);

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
                keys(&view, false, LEDGER_CELLS - 2 * LEDGER_INSET)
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
        let app = environment(config.clone(), true);
        let accounts = &config.accounts;
        let inside = now() - jiff::SignedDuration::from_secs(59);
        let past = now() - jiff::SignedDuration::from_secs(60);

        // Both attempted a minute-inclusive interval ago, one of them short of it.
        let mut state = CoordinationState::default();
        state.entry(&accounts[0].id).record_success(past);
        state.entry(&accounts[1].id).record_success(inside);
        assert!(
            refresh_ready(&state, accounts, &app, now()),
            "one reachable account is enough for a key that refreshes all of them"
        );

        let mut state = CoordinationState::default();
        state.entry(&accounts[0].id).record_success(inside);
        state.entry(&accounts[1].id).record_success(inside);
        assert!(
            !refresh_ready(&state, accounts, &app, now()),
            "every account inside its interval means the request would be refused"
        );
    }

    #[test]
    fn a_failed_attempt_or_a_missing_record_leaves_the_key_ready() {
        let config = config_with("[[accounts]]\nid = \"codex-one\"\nprovider = \"codex\"\n");
        let app = environment(config.clone(), true);
        let accounts = &config.accounts;

        assert!(
            refresh_ready(&CoordinationState::default(), accounts, &app, now()),
            "nothing was ever attempted, so nothing is holding the key"
        );

        let mut state = CoordinationState::default();
        state
            .entry(&accounts[0].id)
            .record_failure(now() - jiff::SignedDuration::from_secs(1));
        assert!(
            refresh_ready(&state, accounts, &app, now()),
            "a person retrying after a failure is asking whether the fix worked"
        );
    }

    #[test]
    fn the_opening_sweep_asks_before_it_has_waited() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];

        assert!(
            sweep_due(&entries, now(), None),
            "the first ask is unconditional; the coordinator turns a fresh cache into a no-op"
        );
    }

    #[test]
    fn current_numbers_do_not_make_a_waiting_pane_ask() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];

        assert!(
            !sweep_due(&entries, now(), Some(RECHECK)),
            "a frame inside every TTL has nothing for a sweep to find"
        );
    }

    #[test]
    fn a_row_becomes_due_once_the_wait_has_passed_and_its_ttl_has_lapsed() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.observed_at = Some(now() - jiff::SignedDuration::from_secs(301));
        let entries = [entry("main", "codex", &snapshot)];

        assert!(
            !sweep_due(&entries, now(), Some(RECHECK - Duration::from_secs(1))),
            "a stale row still waits out the pane's own cadence"
        );
        assert!(
            sweep_due(&entries, now(), Some(RECHECK)),
            "one wait later, the account its TTL gave up on is asked about"
        );
    }

    #[test]
    fn an_account_never_observed_is_what_the_sweep_looks_for() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.observed_at = None;
        let entries = [entry("main", "codex", &snapshot)];

        assert!(
            sweep_due(&entries, now(), Some(RECHECK)),
            "not stale, but not fresh either: this sweep gives it its first snapshot"
        );
    }

    #[test]
    fn an_account_without_a_policy_cannot_make_the_pane_ask() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [Entry {
            ttl_secs: None,
            ..entry("main", "codex", &snapshot)
        }];

        assert!(
            !sweep_due(&entries, now(), Some(RECHECK)),
            "the worker skips it, so asking for it would reach no provider"
        );
    }

    #[test]
    fn a_frame_shorter_than_a_card_keeps_the_title_and_the_footer() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let one = text(&pane(&entries, &display), 64, 1);
        assert!(one.contains("r refresh"), "{one}");
        assert!(!one.contains("Codex"), "one line is the footer: {one}");

        let two = grid(&pane(&entries, &display), 64, 2);
        assert!(two[0].contains("main · Codex"), "{:?}", two);
        assert!(two[1].contains("r refresh"), "{:?}", two);

        let four = grid(&pane(&entries, &display), 64, 4);
        assert!(four[0].contains("main · Codex"), "{:?}", four);
        assert!(four[1].contains("5-hour"), "{:?}", four);
        assert!(four[3].contains("r refresh"), "{:?}", four);
        assert!(
            !four.join("\n").contains('│'),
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

        let rows = grid(&pane(&entries, &display), 64, 6);

        // Five rows of card, four of them available: three kept, two counted.
        assert!(rows[3].starts_with("╰─… "), "{}", rows[3]);
        assert!(rows[3].contains("2 rows hidden"), "{}", rows[3]);
        assert_eq!(
            width_of(rows[3].trim_end()),
            64,
            "the cap closes the card: {}",
            rows[3]
        );
        assert!(rows[5].contains("r refresh"), "{}", rows[5]);
    }

    #[test]
    fn accounts_beyond_the_fold_are_named_on_one_held_back_line() {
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

        let rows = grid(&pane(&entries, &display), 64, 12);

        // Two of five cards fit, and the row held back for the count says which two.
        assert!(rows[8].starts_with("1-2 of 5 accounts"), "{}", rows[8]);
        assert!(
            rows[11].contains("j k scroll"),
            "an account waits below the fold: {}",
            rows[11]
        );
    }

    #[test]
    fn a_ledger_too_short_for_every_account_keeps_whole_blocks_and_counts_the_rest() {
        let fixtures = ledger_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 80, 10);
        let (top, middle, bottom) = rules(0);

        // Nine rows for the table: the header, the one account that fits whole, the
        // bottom border and the count of the accounts the frame is showing. The count
        // is the last content line, so the footer keeps the last row.
        assert_eq!(rows[0].trim_end(), top, "the table opens with its top rule");
        assert_eq!(rows[2].trim_end(), middle, "the underline under the header");
        assert!(rows[3].contains("rolling"), "{}", rows[3]);
        assert!(rows[4].contains("weekly"), "{}", rows[4]);
        assert!(rows[5].contains("monthly"), "{}", rows[5]);
        assert_eq!(
            rows[6].trim_end(),
            bottom,
            "the bottom border closes the account"
        );
        assert!(
            rows[7].starts_with("  1 of 5 accounts"),
            "the count sits under the closed table: {}",
            rows[7]
        );
        assert_eq!(rows[8].trim(), "", "the blanks are left before the footer");
        assert!(
            rows[9].contains("r refresh   j k scroll   q close"),
            "the footer keeps the last row: {}",
            rows[9]
        );
        assert!(
            !rows.join("\n").contains("Z.ai"),
            "no account is half-drawn: {}",
            rows.join("\n")
        );
    }

    #[test]
    fn every_ledger_line_keeps_the_frame_width_and_the_content_centred() {
        let fixtures = ledger_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        for width in [80u16, 100, 200] {
            let inset = (width as usize - LEDGER_CELLS) / 2;
            let rows = grid(&view, width, 25);

            // The frame is 80 cells at every width: the extra cells are blank, and
            // nothing inside grows.
            assert_eq!(at(&rows[0], inset), ' ');
            assert_eq!(at(&rows[0], inset + 1), ' ');
            assert_eq!(at(&rows[0], inset + 2), '┌', "{width} columns");
            assert_eq!(at(&rows[0], inset + 26), '┬');
            assert_eq!(at(&rows[0], inset + 77), '┐');
            assert_eq!(at(&rows[0], inset + 78), ' ');
            assert_eq!(
                at(&rows[3], inset + 26),
                '│',
                "the divider never moves: {}",
                rows[3]
            );
            assert_eq!(
                cell_of(&rows[3], "OpenCode Go"),
                inset + 4,
                "the title starts in the gutter: {}",
                rows[3]
            );
            assert_eq!(
                cell_of(&rows[3], "4h25m") + width_of("4h25m"),
                inset + 76,
                "the countdown ends under the right border: {}",
                rows[3]
            );
            assert_eq!(
                cell_of(&rows[24], "r refresh"),
                inset + 2,
                "the footer starts under the left border: {}",
                rows[24]
            );

            // Nothing spills: a line wider than the frame would wrap and break the
            // table, so the pure renderer is held to the width it was given.
            for line in render(&view, width, 25) {
                let used: usize = line.spans.iter().map(|span| width_of(&span.content)).sum();
                assert!(used <= width as usize, "{width} columns: {line:?}");
            }
        }
    }

    #[test]
    fn a_title_whose_provider_is_its_label_prints_the_label_once() {
        let fixtures = ledger_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);
        let rows = grid(&view, 80, 25);
        let buffer = drawn(&view, 80, 25);

        // OpenCode Go and MiniMax: the provider's name already says the label.
        for (row, title) in [(3usize, "OpenCode Go"), (10, "MiniMax")] {
            assert_eq!(cell_of(&rows[row], title), 4, "{}", rows[row]);
            assert_eq!(
                rows[row].matches(title).count(),
                1,
                "{title} is printed once: {}",
                rows[row]
            );
            assert!(
                modifier_at(&buffer, row as u16, 4).contains(Modifier::BOLD),
                "{title} is the account's own weight: {}",
                rows[row]
            );
            assert!(
                !rows[row].contains(&format!("· {title}")),
                "{title} needs no provider after it: {}",
                rows[row]
            );
        }

        // GLM · Z.ai and RelaySample · NewAPI: the bold label, then the dim provider.
        for (row, label, provider) in [(7usize, "GLM", "Z.ai"), (13, "RelaySample", "NewAPI")] {
            assert_eq!(cell_of(&rows[row], label), 4, "{}", rows[row]);
            assert!(
                modifier_at(&buffer, row as u16, 4).contains(Modifier::BOLD),
                "the label leads at the account's own weight: {}",
                rows[row]
            );
            let provider_at = cell_of(&rows[row], provider);
            assert!(
                modifier_at(&buffer, row as u16, provider_at).contains(Modifier::DIM),
                "the provider trails as secondary text: {}",
                rows[row]
            );
            assert!(
                !modifier_at(&buffer, row as u16, 4).contains(Modifier::DIM),
                "the label does not inherit the provider's weight: {}",
                rows[row]
            );
        }

        // magpie differs from magpie / zai, so the provider is kept after the separator.
        assert_eq!(cell_of(&rows[16], "magpie / zai"), 4, "{}", rows[16]);
        assert_eq!(
            cell_of(&rows[16], "· magpie"),
            17,
            "the provider names the service: {}",
            rows[16]
        );
    }

    #[test]
    fn a_label_with_no_room_for_a_provider_drops_the_provider() {
        let snapshot = snapshot("minimax-lens", "minimax", Status::Ok);
        let entries = [entry("a label of twenty-one", "minimax", &snapshot)];
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);
        let rows = grid(&view, 80, 9);
        let buffer = drawn(&view, 80, 9);

        // Twenty-one cells of label leave nothing for ` · MiniMax`.
        assert!(!rows[3].contains('·'), "{}", rows[3]);
        assert!(
            modifier_at(&buffer, 3, 4).contains(Modifier::BOLD),
            "the label is still the account's own weight: {}",
            rows[3]
        );
        assert_divider(&rows[3], 0);
    }

    #[test]
    fn a_composed_title_cell_is_always_twenty_one_cells() {
        let snapshot = snapshot("any", "some-very-long-provider", Status::Ok);

        for label in [
            "main",
            "рования",
            "a label of twenty-one",
            "twenty-two cells long!!",
        ] {
            let entries = [entry(label, "some-very-long-provider", &snapshot)];
            let display = DisplayConfig::default();
            let rows = grid(&pane(&entries, &display), 80, 7);

            assert_divider(&rows[3], 0);
            let cell: usize = ledger_title(&entries[0])
                .iter()
                .map(|span| width_of(&span.content))
                .sum();
            assert_eq!(
                cell, LEDGER_ACCOUNT_CELLS,
                "{label} fills the gutter and not one cell more: {}",
                rows[3]
            );
            assert_eq!(
                cell_of(&rows[3], "43%") + width_of("43%"),
                58,
                "the percentage ends in its column: {}",
                rows[3]
            );
        }

        // A provider longer than its budget is cut with an ellipsis, after the label.
        let entries = [entry("main", "some-very-long-provider", &snapshot)];
        let display = DisplayConfig::default();
        let rows = grid(&pane(&entries, &display), 80, 7);
        assert!(rows[3].contains('…'), "{}", rows[3]);
        assert!(rows[3].contains("main"), "{}", rows[3]);

        // The label is measured in cells, not bytes: seven Cyrillic characters are
        // fourteen bytes but seven cells, so they hold cells 4 to 10 and the provider
        // gets the eleven cells that follow the separator.
        let entries = [entry("рования", "some-very-long-provider", &snapshot)];
        let display = DisplayConfig::default();
        let rows = grid(&pane(&entries, &display), 80, 7);
        assert_eq!(cell_of(&rows[3], "·"), 12, "{}", rows[3]);
        assert_eq!(cell_of(&rows[3], "рования"), 4, "{}", rows[3]);
    }

    #[test]
    fn the_header_underline_closes_the_header_and_every_account_boundary() {
        let fixtures = ledger_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 80, 25);
        let (top, middle, bottom) = rules(0);

        // Every rule is the same dim hairline; only the junctions say which rule it
        // is: the top rule opens the table, the ones inside divide it, and the bottom
        // rule closes it.
        assert_eq!(rows[0].trim_end(), top, "the table opens with its top rule");
        for row in [2usize, 6, 9, 12, 15] {
            assert_eq!(rows[row].trim_end(), middle, "row {row} divides the table");
        }
        assert_eq!(
            rows[18].trim_end(),
            bottom,
            "the table closes with its bottom rule"
        );
        assert_eq!(at(&rows[1], 26), '│', "the divider under the header");
        assert_eq!(at(&rows[0], 26), '┬');
        assert_eq!(at(&rows[19], 2), ' ', "the ledger ends at its border");
    }

    #[test]
    fn a_ledger_account_states_its_trouble_in_the_gutter_and_its_money_in_the_data_column() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Unauthenticated);
        snapshot.windows.clear();
        snapshot.reset_cards = Some(ResetCards {
            count: 2,
            cards: None,
        });
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);
        let rows = grid(&view, 80, 9);
        let buffer = drawn(&view, 80, 9);

        // The gutter carries the account's own facts, the data column its numbers:
        // title, plan, state on the left; the note and the reset count on the right.
        assert_eq!(cell_of(&rows[3], "main · Codex"), 4, "{}", rows[3]);
        assert!(rows[3].contains("no data: unauthenticated"), "{}", rows[3]);
        assert!(rows[4].contains("plus"), "{}", rows[4]);
        assert!(
            rows[4].contains("resets") && rows[4].contains("2 cards"),
            "{}",
            rows[4]
        );
        assert!(rows[5].contains("state"), "{}", rows[5]);
        assert!(rows[5].contains("auth!"), "{}", rows[5]);

        for row in &rows[3..6] {
            assert_divider(row, 0);
        }

        // The marker is the one word that may not be secondary.
        let mark = modifier_at(&buffer, 5, cell_of(&rows[5], "auth!"));
        assert!(mark.contains(Modifier::BOLD) && !mark.contains(Modifier::DIM));
    }

    #[test]
    fn the_ledger_footer_keeps_its_ticket_33_behaviour_on_the_last_row() {
        let fixtures = ledger_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        let mut blocked = pane(&entries, &display);
        blocked.refresh_ready = false;
        let mut running = pane(&entries, &display);
        running.refreshing = true;

        for width in [80u16, 110] {
            let inset = (width as usize - LEDGER_CELLS) / 2;
            let last = 24usize;

            // A key the interval blocks leaves no hint behind, and the age still has
            // the frame's right border to end under.
            let rows = grid(&blocked, width, 25);
            assert_eq!(cell_of(&rows[last], "q close"), inset + 2, "{}", rows[last]);
            assert!(!rows[last].contains("r refresh"), "{}", rows[last]);
            assert_eq!(
                cell_of(&rows[last], "updated 16s ago") + width_of("updated 16s ago"),
                inset + 78,
                "the age ends under the right border: {}",
                rows[last]
            );

            let rows = grid(&running, width, 25);
            assert!(
                rows[last].contains("⠋ refreshing   q close"),
                "{}",
                rows[last]
            );
            assert!(!rows[last].contains("r refresh"), "{}", rows[last]);
        }

        let buffer = drawn(&running, 80, 25);
        let rows = grid(&running, 80, 25);
        assert_eq!(
            modifier_at(&buffer, 24, cell_of(&rows[24], "refreshing")),
            modifier_at(&buffer, 24, cell_of(&rows[24], "q close")),
            "the state word weighs the same as q close: {}",
            rows[24]
        );
    }

    #[test]
    fn a_frame_that_holds_every_account_offers_no_scroll_keys_and_no_count() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        // The default popup's pane, 84 × 27: every account, the air row and the footer.
        let rows = grid(&pane(&entries, &display), 84, 27);
        let (_, _, bottom_rule) = rules(2);

        assert!(!rows[26].contains("j k scroll"), "{}", rows[26]);
        assert!(rows[26].contains("r refresh   q close"), "{}", rows[26]);
        assert!(
            !rows.iter().any(|row| row.contains("of 6 accounts")),
            "a frame that holds the list does not count it: {rows:#?}"
        );
        assert!(
            rows[19].contains("main · Codex"),
            "the last account is drawn whole: {}",
            rows[19]
        );
        assert_eq!(
            rows[21].trim_end(),
            bottom_rule,
            "the bottom rule closes the last account"
        );
        assert!(
            rows[25].trim().is_empty(),
            "the frame keeps a blank row above the footer: {rows:#?}"
        );
    }

    #[test]
    fn the_measured_height_is_the_smallest_frame_that_holds_every_account() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        let outer = popup_height_for(&view, 84, true).expect("six accounts measure");
        let inner = outer - 2;
        let rows = bannered(&view, 84, inner as u16);

        assert!(
            rows.join("\n").contains("main · Codex"),
            "the measured frame holds the last account: {rows:#?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("of 6 accounts")),
            "a frame that holds the list does not count it: {rows:#?}"
        );
        assert!(
            rows[inner - 2].trim().is_empty(),
            "the frame keeps a blank row above the footer: {rows:#?}"
        );

        let shorter = bannered(&view, 84, (inner - 1) as u16);
        assert!(
            shorter.iter().any(|row| row.contains("of 6 accounts")),
            "one row less must show the count: {shorter:#?}"
        );
    }

    #[test]
    fn the_measured_card_height_is_the_smallest_frame_that_holds_every_account() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        let outer = popup_height_for(&view, 76, true).expect("six accounts measure");
        let inner = outer - 2;
        let rows = bannered(&view, 76, inner as u16);

        assert!(
            rows.join("\n").contains("main · Codex"),
            "the measured frame holds the last card: {rows:#?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("of 6 accounts")),
            "a frame that holds the cards does not count them: {rows:#?}"
        );
        assert!(
            rows[inner - 2].trim().is_empty(),
            "the frame keeps a blank row above the footer: {rows:#?}"
        );

        let shorter = bannered(&view, 76, (inner - 1) as u16);
        assert!(
            shorter.iter().any(|row| row.contains("of 6 accounts")),
            "one row less must show the count: {shorter:#?}"
        );
    }

    #[test]
    fn the_banner_sits_above_the_ledger_and_costs_only_its_own_rows() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        let (width, height) = (110u16, 40u16);
        let rows = bannered(&view, width, height);

        assert!(
            rows[0].trim().is_empty(),
            "the air above the corgi is blank: {rows:#?}"
        );
        assert!(
            rows[1].contains('▀') || rows[1].contains('▄'),
            "the corgi peeks over the ledger: {rows:#?}"
        );
        assert!(
            rows[MASCOT_ROWS - 1].contains('▀') || rows[MASCOT_ROWS - 1].contains('▄'),
            "the corgi sits on the rule: {rows:#?}"
        );
        assert!(
            rows[MASCOT_ROWS].contains('┌'),
            "the ledger starts under the banner: {rows:#?}"
        );
        assert!(
            rows[height as usize - 1].contains("q close"),
            "the footer keeps the last row: {rows:#?}"
        );

        // The ledger loses exactly the banner's rows and not one more: the frame
        // one banner shorter holds what this one holds, minus those rows.
        let bare = grid(&view, width, height - MASCOT_ROWS as u16);
        assert_eq!(
            rows[MASCOT_ROWS..].join("\n"),
            bare.join("\n"),
            "the ledger under the banner is the frame without it"
        );
    }

    /// The corgi sits on the table: the drawing's last line is the line right
    /// above the ledger's rule, with nothing between them.
    #[test]
    fn the_drawing_sits_on_the_ledger() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        let poses = art::ENTRANCE
            .iter()
            .map(|(pose, _)| *pose)
            .chain(std::iter::once(art::Pose::Idle(art::Idle::Rest)));
        for pose in poses {
            let rows = bannered(&posed_pane(&entries, &display, pose), 110, 40);

            assert!(
                rows[MASCOT_ROWS - 1].contains('▀') || rows[MASCOT_ROWS - 1].contains('▄'),
                "{pose:?}: the corgi's last line is drawn: {rows:#?}"
            );
            assert!(
                rows[MASCOT_ROWS].contains('┌'),
                "{pose:?}: the ledger follows the drawing: {rows:#?}"
            );
        }
    }

    #[test]
    fn the_banner_enters_in_place_over_the_ledger() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        let (width, height) = (110u16, 40u16);
        let full = bannered(&pane(&entries, &display), width, height);
        assert_eq!(full.len(), height as usize);

        // The drawing's own lines, centred where the banner puts them.
        let centred = |pose: art::Pose| -> Vec<String> {
            let inset = width as usize / 2 - art::COLUMNS as usize / 2;
            art::banner_at(art::COLUMNS, pose)
                .expect("the drawing at this pose")
                .iter()
                .map(|line| {
                    let text: String = line
                        .spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect();
                    format!("{}{}", " ".repeat(inset), text)
                        .trim_end()
                        .to_string()
                })
                .collect()
        };

        for pose in art::ENTRANCE
            .iter()
            .map(|(pose, _)| *pose)
            .chain(std::iter::once(art::Pose::Idle(art::Idle::Rest)))
        {
            let part = bannered(&posed_pane(&entries, &display, pose), width, height);

            assert_eq!(
                part.len(),
                height as usize,
                "{pose:?} keeps the frame height"
            );
            assert_eq!(
                part[MASCOT_ROWS..].join("\n"),
                full[MASCOT_ROWS..].join("\n"),
                "{pose:?}: the ledger never moves under the mascot"
            );

            let banner: Vec<String> = part[..MASCOT_ROWS]
                .iter()
                .map(|row| row.trim_end().to_string())
                .collect();
            assert_eq!(
                banner.join("\n"),
                centred(pose).join("\n"),
                "{pose:?}: the banner is the drawing itself, centred"
            );
        }
    }

    #[test]
    fn the_banner_fidgets_in_place_over_the_ledger() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        let (width, height) = (110u16, 40u16);
        let rest = bannered(&pane(&entries, &display), width, height);

        let actions = [
            art::Idle::Blink,
            art::Idle::Ear(art::Side::Left),
            art::Idle::Ear(art::Side::Right),
            art::Idle::Paw(art::Side::Left),
            art::Idle::Paw(art::Side::Right),
        ];
        for action in actions {
            let pose = art::Pose::Idle(action);
            let part = bannered(&posed_pane(&entries, &display, pose), width, height);

            assert_eq!(
                part.len(),
                height as usize,
                "{action:?} keeps the frame height"
            );
            assert_eq!(
                part[MASCOT_ROWS..].join("\n"),
                rest[MASCOT_ROWS..].join("\n"),
                "{action:?}: the ledger never moves under a fidgeting mascot"
            );
            assert!(
                part[..MASCOT_ROWS] != rest[..MASCOT_ROWS],
                "{action:?} is visible in the banner"
            );
        }
    }

    #[test]
    fn the_spinner_waits_for_a_whole_tick() {
        let mut since = Duration::ZERO;

        assert!(!ticked(&mut since, Duration::from_millis(60)));
        assert!(!ticked(&mut since, Duration::from_millis(70)));
        assert!(!ticked(&mut since, Duration::from_millis(80)));

        assert!(ticked(&mut since, Duration::from_millis(80)));
        assert_eq!(
            since,
            Duration::from_millis(40),
            "the spinner keeps its leftover"
        );

        assert!(
            ticked(&mut since, Duration::from_millis(250)),
            "a full tick always turns it"
        );
    }

    #[test]
    fn the_banner_is_centred_over_the_ledger_it_crowns() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        // The ledger is centred in the frame, so its own middle is the column the
        // corgi has to stand on; the rule line says where the table's edges are.
        for width in [LEDGER_CELLS, 110, 140] {
            let rows = bannered(&view, width as u16, 40);
            let rule = &rows[MASCOT_ROWS];

            // Columns, not bytes: a half block is three bytes wide in UTF-8.
            let rule_cells: Vec<char> = rule.chars().collect();
            let first = rule_cells
                .iter()
                .position(|cell| *cell == '┌')
                .expect("left edge");
            let last = rule_cells
                .iter()
                .rposition(|cell| *cell == '┐')
                .expect("right edge");
            let table = (first + last).div_ceil(2);

            // The corgi's first drawn line: the air above it is blank.
            let drawn: Vec<char> = rows
                .iter()
                .find(|row| row.contains('▀') || row.contains('▄') || row.contains('█'))
                .expect("the corgi's first drawn line")
                .chars()
                .collect();
            let left = drawn
                .iter()
                .position(|cell| matches!(cell, '▀' | '▄' | '█'))
                .expect("the corgi's first drawn column");
            // Only the banner's own rows: the ledger below draws bars of the same
            // characters, far to the right of the drawing.
            let right = rows[..MASCOT_ROWS]
                .iter()
                .filter_map(|row| {
                    let cells: Vec<char> = row.chars().collect();
                    cells
                        .iter()
                        .rposition(|cell| matches!(cell, '▀' | '▄' | '█'))
                })
                .max()
                .expect("the corgi's last drawn column");

            // How far into its own grid the drawing's first ink sits, taken from the
            // drawing itself rather than from a number written down here.
            let own: String = art::banner_at(width as u16, art::Pose::Idle(art::Idle::Rest))
                .expect("room for the drawing")
                .into_iter()
                .find(|line| {
                    line.spans
                        .iter()
                        .any(|span| !span.content.trim().is_empty())
                })
                .expect("the drawing's first drawn line")
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            let first_ink = own.chars().count() - own.trim_start().chars().count();

            let grid = left - first_ink;
            assert_eq!(
                grid + art::COLUMNS as usize / 2,
                table,
                "at {width} columns the mascot stands over the table's middle: {drawn:?}"
            );
            assert!(
                right < grid + art::COLUMNS as usize,
                "the drawing fits inside its own width at {width}: {drawn:?}"
            );
        }
    }

    #[test]
    fn every_press_of_j_moves_the_frame_the_banner_grew() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let (width, height) = (84u16, 20u16);

        let view = scrolled(&entries, &display, 0);
        let limit = scroll_limit(&view, width, height, true);
        assert!(limit > 0, "six accounts do not fit twenty rows");

        let mut previous: Option<String> = None;
        for scroll in 0..=limit {
            let frame = bannered(&scrolled(&entries, &display, scroll), width, height).join("\n");

            if let Some(before) = &previous {
                assert_ne!(
                    frame, *before,
                    "pressing j at scroll {scroll} drew the frame above it"
                );
            }
            previous = Some(frame);
        }
        assert!(
            previous.expect("a last frame").contains("main · Codex"),
            "the last press shows the last account"
        );

        // Measuring the terminal's full height instead of the frame's promises
        // fewer steps than the frame has, which is how the key went dead before the
        // last accounts came into view.
        let full = scroll_plan(&view, width as usize, height as usize).max;
        assert!(
            full < limit,
            "the full height promises {full} steps; the frame allows {limit}"
        );
    }

    #[test]
    fn a_narrow_or_shorter_popup_spends_every_row_on_the_accounts() {
        assert_eq!(mascot(art::COLUMNS as usize, 40, true), MASCOT_ROWS);
        assert_eq!(
            mascot(art::COLUMNS as usize - 1, 40, true),
            0,
            "too narrow for the drawing"
        );
        assert_eq!(mascot(80, 40, false), 0, "a terminal without colour");
        assert_eq!(
            mascot(80, MASCOT_MIN_INNER - 1, true),
            0,
            "no room for a frame under it"
        );
    }

    #[test]
    fn the_popup_is_asked_for_the_height_the_banner_will_take() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        let plain = popup_height_for(&view, LEDGER_CELLS, false).expect("measured");
        let painted = popup_height_for(&view, LEDGER_CELLS, true).expect("measured");

        assert_eq!(
            painted - plain,
            MASCOT_ROWS,
            "the popup grows by the banner and only by it"
        );
    }

    #[test]
    fn an_empty_list_asks_for_no_popup_height() {
        let entries: Vec<Entry<'_>> = Vec::new();
        let display = DisplayConfig::default();

        assert_eq!(popup_height_for(&pane(&entries, &display), 84, true), None);
    }

    #[test]
    fn a_frame_one_row_short_of_the_list_counts_what_it_shows() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        // The fixture's six accounts need 18 table rows, so 84 × 24 is the last frame
        // that holds them all. One row shorter, and the count row appears directly
        // under the closed table while the footer offers the scroll keys.
        let rows = grid(&pane(&entries, &display), 84, 23);

        assert!(rows[19].contains("1-5 of 6 accounts"), "{}", rows[19]);
        assert!(rows[22].contains("j k scroll"), "{}", rows[22]);
        assert!(
            !rows.join("\n").contains("main · Codex"),
            "the sixth account is below the fold: {rows:#?}"
        );
    }

    #[test]
    fn a_clipped_ledger_names_what_it_shows_between_its_pinned_rules() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let rows = grid(&pane(&entries, &display), 84, 22);
        let (top, middle, bottom) = rules(2);

        // The top rule, the header and its underline stay pinned; the first visible
        // block needs no rule above it, and the bottom rule closes the table even
        // though the last account in it is not the last account there is.
        assert_eq!(rows[0].trim_end(), top, "the table opens with its top rule");
        assert_eq!(rows[2].trim_end(), middle, "the header keeps its underline");
        assert!(rows[1].contains("account"), "{}", rows[1]);
        assert!(
            rows[3].contains("OpenCode Go"),
            "the first block starts under the underline: {}",
            rows[3]
        );
        assert_eq!(
            rows[18].trim_end(),
            bottom,
            "the bottom rule closes the visible table"
        );
        assert!(rows[19].contains("1-5 of 6 accounts"), "{}", rows[19]);
        assert!(rows[21].contains("j k scroll"), "{}", rows[21]);
        assert!(
            !rows.join("\n").contains("main · Codex"),
            "the sixth account is below the fold: {rows:#?}"
        );
    }

    #[test]
    fn one_account_at_the_fold_is_named_alone() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        // Three rows for accounts: one two-row block, the air row and the count.
        let rows = grid(&scrolled(&entries, &display, 2), 84, 9);
        let (_, _, bottom) = rules(2);

        assert!(rows[3].contains("MiniMax"), "{}", rows[3]);
        assert_eq!(
            rows[5].trim_end(),
            bottom,
            "the bottom rule still closes the table"
        );
        assert!(rows[6].contains("3 of 6 accounts"), "{}", rows[6]);
    }

    #[test]
    fn the_last_account_is_reachable_from_the_furthest_offset() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        let far = scrolled(&entries, &display, 2);
        assert_eq!(
            scroll_plan(&far, 84, 18).max,
            2,
            "two accounts are below the fold at the first offset"
        );

        let rows = grid(&far, 84, 18);
        let (_, _, bottom) = rules(2);
        assert!(rows[12].contains("main · Codex"), "{}", rows[12]);
        assert_eq!(
            rows[14].trim_end(),
            bottom,
            "the bottom rule closes the last account"
        );
        assert!(rows[15].contains("3-6 of 6 accounts"), "{}", rows[15]);
    }

    #[test]
    fn a_scroll_past_the_end_draws_the_frame_at_the_furthest_offset() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        // A resize can leave the index past the end of the list; the drawing clamps
        // it instead of trusting it.
        let far = scrolled(&entries, &display, 99);
        let last = scrolled(&entries, &display, 2);

        assert_eq!(scroll_plan(&far, 84, 18).first, 2);
        assert_eq!(trimmed(&far, 84, 18), trimmed(&last, 84, 18));
    }

    #[test]
    fn the_footer_offers_the_scroll_keys_only_while_an_account_waits_below() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        let whole = grid(&pane(&entries, &display), 84, 27);
        assert!(!whole[26].contains("j k scroll"), "{}", whole[26]);

        let clipped = grid(&pane(&entries, &display), 84, 22);
        assert!(
            clipped[21].contains("r refresh   j k scroll   q close"),
            "{}",
            clipped[21]
        );

        // A blocked refresh takes only its own hint away: the two keys are gated
        // separately, and one of them still works.
        let mut blocked = pane(&entries, &display);
        blocked.refresh_ready = false;
        let rows = grid(&blocked, 84, 22);
        assert_eq!(cell_of(&rows[21], "j k scroll"), 4, "{}", rows[21]);
        assert!(!rows[21].contains("r refresh"), "{}", rows[21]);

        // At the last offset every card is on screen, so the key goes: a hint that
        // would do nothing is a promise the pane does not make.
        let end = grid(&scrolled(&entries, &display, 2), 84, 18);
        assert!(!end[17].contains("j k scroll"), "{}", end[17]);
        assert!(end[17].contains("q close"), "{}", end[17]);
    }

    #[test]
    fn the_table_never_sits_flush_against_the_footer() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        // The ledger at its default and at every smaller frame, and the card fallback:
        // whatever the fold is doing, one row is kept blank above the footer.
        for (width, height) in [(84, 27), (84, 26), (84, 24), (84, 22), (84, 18), (76, 24)] {
            let rows = grid(&view, width, height);
            let above = &rows[usize::from(height) - 2];
            assert!(
                above.trim().is_empty(),
                "the row above the footer is not blank at {width} x {height}: {rows:#?}"
            );
        }

        // At 84 × 24 the fixture fills the frame, so the air row is the only row
        // between the bottom rule and the footer.
        let full = grid(&view, 84, 24);
        let (_, _, bottom) = rules(2);
        assert_eq!(
            full[21].trim_end(),
            bottom,
            "the bottom rule closes the table"
        );
        assert!(full[22].trim().is_empty(), "{full:#?}");
        assert!(full[23].contains("q close"), "{}", full[23]);
    }

    #[test]
    fn a_narrow_footer_drops_the_refresh_key_before_the_scroll_key() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        // 28 cells hold the scroll key and the close key, not the refresh key.
        let rows = grid(&pane(&entries, &display), 28, 7);
        assert!(rows[6].contains("j k scroll   q close"), "{}", rows[6]);
        assert!(!rows[6].contains("r refresh"), "{}", rows[6]);
    }

    #[test]
    fn a_ledger_block_taller_than_the_content_is_cut_and_counts_its_lost_rows() {
        // Six windows in one account: a block of six rows in a three-row budget.
        let mut tall = snapshot("codex-main", "codex", Status::Ok);
        tall.windows = (0..6)
            .map(|index| window(&format!("w{index}"), 50.0))
            .collect();
        let other = snapshot("glm-work", "zai", Status::Ok);
        let entries = [entry("main", "codex", &tall), entry("work", "zai", &other)];
        let display = DisplayConfig::default();

        let rows = grid(&pane(&entries, &display), 80, 10);
        let (_, _, bottom) = rules(0);

        // Rows 3 and 4 are the block's, row 5 counts the four it lost, and the table
        // still closes: the block after it is never started.
        assert!(rows[3].contains("w0"), "{}", rows[3]);
        assert!(rows[4].contains("w1"), "{}", rows[4]);
        assert!(rows[5].contains("… 4 rows hidden"), "{}", rows[5]);
        assert_eq!(
            rows[6].trim_end(),
            bottom,
            "the bottom rule closes the cut block"
        );
        assert!(rows[7].contains("1 of 2 accounts"), "{}", rows[7]);
        assert!(
            !rows.join("\n").contains("Z.ai"),
            "nothing is drawn after a cut block: {rows:#?}"
        );
    }

    #[test]
    fn cards_scroll_one_account_at_a_time() {
        let fixtures = six_accounts();
        let entries = entries_of(&fixtures);
        let display = DisplayConfig::default();

        // Five whole cards, then the count on the held-back row.
        let first = grid(&pane(&entries, &display), 76, 24);
        assert!(first[0].starts_with("╭─ OpenCode Go"), "{}", first[0]);
        assert!(first[21].contains("1-5 of 6 accounts"), "{}", first[21]);
        assert!(first[23].contains("j k scroll"), "{}", first[23]);

        // One press moves the fold by a card, not by a row.
        let next = grid(&scrolled(&entries, &display, 1), 76, 24);
        assert!(next[0].starts_with("╭─ GLM · Z.ai"), "{}", next[0]);
        assert!(next[20].contains("2-6 of 6 accounts"), "{}", next[20]);
        assert!(!next[23].contains("j k scroll"), "{}", next[23]);
        assert!(
            !next.iter().any(|row| row.contains("OpenCode Go")),
            "the card above the fold is not drawn: {next:#?}"
        );
    }

    #[test]
    fn the_plan_never_offers_a_move_that_would_not_change_the_frame() {
        let heights = [3, 2, 2, 2, 2, 2];

        assert_eq!(
            furthest(&heights, 1, 18),
            0,
            "everything fits, so there is nowhere to go"
        );
        assert_eq!(furthest(&heights, 1, 16), 1);
        assert_eq!(furthest(&heights, 1, 12), 2);
        assert_eq!(fitting(&heights, 1, 16, 0), 5);
        assert_eq!(fitting(&heights, 1, 12, 2), 4);

        // An account taller than the budget is still one the fold can land on: it is
        // cut and counted, not refused.
        assert_eq!(furthest(&[9, 9], 1, 4), 1);
        assert_eq!(fitting(&[9, 9], 1, 4, 0), 1);
    }

    #[test]
    fn every_frame_fits_its_box_at_the_breakpoints() {
        let codex = snapshot("codex-main", "codex", Status::Ok);
        let zai = snapshot("glm-work", "zai", Status::Ok);
        let entries = [entry("main", "codex", &codex), entry("work", "zai", &zai)];
        let display = DisplayConfig::default();
        let view = pane(&entries, &display);

        let cases = [
            (28u16, 7u16),
            (40, 3),
            (60, 10),
            (64, 22),
            (64, 4),
            (64, 2),
            (64, 1),
            (79, 24),
            (80, 25),
            (80, 4),
            (80, 1),
            (110, 40),
            (120, 23),
            (200, 24),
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
                rows[height as usize - 1].contains("q close"),
                "{width}x{height} lost its footer: {:?}",
                rows
            );
        }

        let ledger = grid(&view, 80, 25);
        assert_eq!(at(&ledger[0], 2), '┌', "the one frame at 80");
        assert_eq!(at(&ledger[0], 26), '┬');
        assert_eq!(at(&ledger[0], 77), '┐');

        let single = grid(&view, 64, 22);
        assert!(single[0].starts_with("╭─ "), "{}", single[0]);

        let narrow = grid(&view, 28, 7).join("\n");
        assert!(narrow.contains("43%"), "{narrow}");
        assert!(
            !narrow.contains('█') && !narrow.contains('░'),
            "no bar at 28 columns: {narrow}"
        );
        assert!(!narrow.contains("resets in"), "{narrow}");
    }

    // --- the blocked frames -----------------------------------------------------

    /// A configuration that cannot load, with the shape the parser gives it.
    fn invalid_config() -> StartupProblem {
        StartupProblem::new(
            "invalid config",
            "invalid config\n  \
             path: /home/u/.config/quorgi/config.toml\n  \
             line: 3\n  \
             field: providers.codex.ttl_secs\n  \
             detail: expected a positive integer",
            "quorgi doctor",
        )
    }

    /// A configuration that is not there at all.
    fn no_config() -> StartupProblem {
        StartupProblem::no_config(std::path::Path::new("/home/u/.config/quorgi/config.toml"))
    }

    /// A configuration that is there and holds no account.
    fn no_accounts() -> StartupProblem {
        StartupProblem::no_accounts(std::path::Path::new("/home/u/.config/quorgi/config.toml"))
    }

    /// The blocked frame as the cells a person would see.
    fn grid_blocked(problem: &StartupProblem, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        draw_blocked(&mut terminal, problem).expect("draw");
        let buffer = terminal.backend().buffer().clone();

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

    /// The blocked frame as lines with their trailing blanks removed.
    fn rows_blocked(problem: &StartupProblem, width: u16, height: u16) -> Vec<String> {
        grid_blocked(problem, width, height)
            .iter()
            .map(|row| row.trim_end().to_string())
            .collect()
    }

    #[test]
    fn a_configuration_that_cannot_load_is_a_card_with_the_reason_and_the_command() {
        let problem = invalid_config();
        let rows = rows_blocked(&problem, 84, 27);

        // The reason is the card's title, the details are its rows, and the command
        // is the one line a person acts on.
        assert!(rows[0].starts_with("    ╭─ invalid config"), "{}", rows[0]);
        assert!(
            rows[1].contains("path: /home/u/.config/quorgi/config.toml"),
            "{}",
            rows[1]
        );
        assert!(rows[2].contains("line: 3"), "{}", rows[2]);
        assert!(
            rows[3].contains("field: providers.codex.ttl_secs"),
            "{}",
            rows[3]
        );
        assert!(
            rows[4].contains("detail: expected a positive integer"),
            "{}",
            rows[4]
        );
        assert!(rows[5].trim_end().ends_with('│'), "{}", rows[5]);
        assert!(rows[6].contains("quorgi doctor"), "{}", rows[6]);
        assert!(rows[7].trim_end().ends_with('╯'), "{}", rows[7]);

        // The frame keeps a row of air above the footer, and the footer offers the
        // retry.
        assert_eq!(rows[25].trim(), "", "{rows:#?}");
        assert!(rows[26].contains("q close · r retry"), "{}", rows[26]);
    }

    #[test]
    fn the_reason_is_the_card_s_title_and_the_message_does_not_repeat_it() {
        let rows = rows_blocked(&invalid_config(), 84, 27);

        assert_eq!(
            rows.iter()
                .filter(|row| row.contains("invalid config"))
                .count(),
            1,
            "the reason is said once: {rows:#?}"
        );
    }

    #[test]
    fn the_card_is_as_wide_as_the_ledger_and_centred_the_same_way() {
        let rows = grid_blocked(&invalid_config(), 84, 27);

        // Four cells of margin, like the ledger's own frame, and the card ends
        // where the ledger's table ends.
        assert_eq!(at(&rows[0], 4), '╭', "{}", rows[0]);
        assert_eq!(at(&rows[0], 79), '╮', "{}", rows[0]);
        assert_eq!(width_of(rows[0].trim_end()), 80, "{}", rows[0]);
        assert_eq!(cell_of(&rows[26], "q close"), 4, "{}", rows[26]);
    }

    #[test]
    fn a_missing_configuration_names_the_path_and_the_command_that_makes_one() {
        let rows = rows_blocked(&no_config(), 84, 27);

        assert!(rows[0].contains("╭─ no config"), "{}", rows[0]);
        assert!(
            rows[1].contains("no config file at /home/u/.config/quorgi/config.toml"),
            "{}",
            rows[1]
        );
        assert!(rows[3].contains("quorgi setup"), "{}", rows[3]);
        assert!(rows[26].contains("q close · r retry"), "{}", rows[26]);
    }

    #[test]
    fn a_configuration_with_no_account_names_the_path_and_the_command_that_adds_one() {
        let rows = rows_blocked(&no_accounts(), 84, 27);

        assert!(rows[0].contains("╭─ no accounts"), "{}", rows[0]);
        assert!(
            rows[1].contains("no enabled account in /home/u/.config/quorgi/config.toml"),
            "{}",
            rows[1]
        );
        assert!(rows[3].contains("quorgi accounts add"), "{}", rows[3]);
    }

    #[test]
    fn the_reason_and_the_command_carry_the_weight_the_details_do_not() {
        let mut terminal = Terminal::new(TestBackend::new(84, 27)).expect("test terminal");
        draw_blocked(&mut terminal, &invalid_config()).expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let rows = grid_blocked(&invalid_config(), 84, 27);

        assert!(
            modifier_at(&buffer, 0, cell_of(&rows[0], "invalid config")).contains(Modifier::BOLD),
            "the reason is the card's own weight: {}",
            rows[0]
        );
        assert!(
            modifier_at(&buffer, 1, cell_of(&rows[1], "path:")).contains(Modifier::DIM),
            "the details are secondary: {}",
            rows[1]
        );
        assert!(
            modifier_at(&buffer, 6, cell_of(&rows[6], "quorgi doctor")).contains(Modifier::BOLD),
            "the command is the one line a person acts on: {}",
            rows[6]
        );
    }

    #[test]
    fn a_long_detail_is_wrapped_and_never_cut_in_the_middle_of_a_word() {
        let problem = StartupProblem::new(
            "invalid config",
            "invalid config\n  detail: unknown provider id \"nope\"; known providers: codex, \
             zai, minimax, newapi, opencode-go, magpie, qianwen",
            "quorgi doctor",
        );
        let rows = rows_blocked(&problem, 84, 27);

        // The detail is one long line; it takes two rows, and neither of them is cut
        // in the middle of a word.
        assert!(
            rows[1].contains("detail: unknown provider id"),
            "{}",
            rows[1]
        );
        assert!(
            rows[1].contains("known providers: codex, zai,"),
            "{}",
            rows[1]
        );
        assert!(
            rows[2].contains("minimax, newapi, opencode-go,"),
            "{}",
            rows[2]
        );
        assert!(rows[2].contains("magpie, qianwen"), "{}", rows[2]);
        assert!(!rows[1].contains('…'), "nothing was cut: {}", rows[1]);
        assert!(!rows[2].contains('…'), "nothing was cut: {}", rows[2]);
    }

    #[test]
    fn a_message_the_frame_cannot_hold_is_cut_and_the_cut_is_said() {
        let problem = invalid_config();

        // Seven rows for the card: the border, three details, the air, the command
        // and the border that closes it. The fourth detail does not fit, so the last
        // row that is drawn says so.
        let rows = rows_blocked(&problem, 84, 9);

        assert!(rows[0].contains("╭─ invalid config"), "{}", rows[0]);
        assert!(rows[1].contains("path:"), "{}", rows[1]);
        assert!(rows[2].contains("line: 3"), "{}", rows[2]);
        assert!(rows[3].contains("field:"), "{}", rows[3]);
        assert!(rows[3].contains('…'), "{}", rows[3]);
        assert!(rows[5].contains("quorgi doctor"), "{}", rows[5]);
        assert!(rows[6].trim_end().ends_with('╯'), "{}", rows[6]);
        assert!(rows[8].contains("q close · r retry"), "{}", rows[8]);
    }

    #[test]
    fn a_frame_too_short_for_the_card_drops_the_border_and_says_the_same_things() {
        let rows = rows_blocked(&invalid_config(), 84, 4);

        // Four rows are too few for a border, the air and the command, so the frame
        // says the reason and the command and nothing else.
        assert!(rows[0].contains("invalid config"), "{rows:#?}");
        assert!(!rows[0].contains('╭'), "no half-drawn border: {rows:#?}");
        assert!(rows[1].contains("quorgi doctor"), "{rows:#?}");
        assert!(rows[3].contains("q close · r retry"), "{rows:#?}");
    }

    #[test]
    fn a_narrow_frame_keeps_the_close_key_and_gives_up_the_retry() {
        let rows = rows_blocked(&invalid_config(), 12, 8);

        assert!(rows[7].contains("q close"), "{}", rows[7]);
        assert!(!rows[7].contains("r retry"), "{}", rows[7]);
    }

    #[test]
    fn a_narrow_frame_keeps_the_card_closed() {
        // The words are cut to the frame, never past it: a card whose right border
        // is gone is not a card.
        for width in [8u16, 12, 20, 40, 84] {
            let rows = grid_blocked(&invalid_config(), width, 12);
            let last = width as usize - 1;

            for row in &rows {
                if row.starts_with('╭') {
                    assert_eq!(at(row, last), '╮', "{width} columns: {row:?}");
                }
                if row.starts_with('╰') {
                    assert_eq!(at(row, last), '╯', "{width} columns: {row:?}");
                }
                assert!(
                    width_of(row.trim_end()) <= width as usize,
                    "{width} columns drew a row outside its box: {row:?}"
                );
            }
        }
    }

    #[test]
    fn every_frame_keeps_its_footer_and_never_claims_more_cells_than_it_has() {
        for (width, height) in [
            (84u16, 27u16),
            (84, 6),
            (84, 4),
            (84, 2),
            (84, 1),
            (40, 9),
            (28, 7),
            (12, 5),
        ] {
            let rows = grid_blocked(&invalid_config(), width, height);

            assert_eq!(rows.len(), height as usize, "{width}x{height}");
            for row in &rows {
                assert_eq!(
                    width_of(row),
                    width as usize,
                    "{width}x{height} drew a row outside its box: {row:?}"
                );
            }
            assert!(
                rows[height as usize - 1].contains("q close"),
                "{width}x{height} lost its footer: {rows:#?}"
            );
        }
    }

    #[test]
    fn a_frame_too_narrow_for_a_card_keeps_the_footer_alone() {
        let rows = rows_blocked(&invalid_config(), 4, 6);

        // Four cells cannot hold the close key in full, and the frame cuts it the
        // way the pane's own footer is cut — but the key is there.
        assert!(rows[5].starts_with('q'), "{rows:#?}");
        assert_eq!(rows[0].trim(), "", "{rows:#?}");
    }

    #[test]
    fn a_broken_configuration_says_the_whole_message_and_an_empty_one_says_one_line() {
        assert_eq!(
            Blocker::Broken(invalid_config()).lines(),
            vec![
                "invalid config",
                "  path: /home/u/.config/quorgi/config.toml",
                "  line: 3",
                "  field: providers.codex.ttl_secs",
                "  detail: expected a positive integer",
                "hint: run quorgi doctor",
            ]
        );
        assert_eq!(
            Blocker::Empty(no_config()).lines(),
            vec!["quorgi: no config · setup"]
        );
        assert_eq!(
            Blocker::Empty(no_accounts()).lines(),
            vec!["quorgi: no accounts · add"]
        );
    }

    /// An environment with the given configuration and config file, for the decision
    /// the retry makes.
    fn environment(config: Config, present: bool) -> App {
        let home = std::env::temp_dir().join("quorgi-pane-decision");
        App {
            config,
            config_present: present,
            config_path: PathBuf::from("/home/u/.config/quorgi/config.toml"),
            store: SnapshotStore::new(home.join("snapshots")),
            state: StateStore::new(home.join("state.json")),
            locks: home.join("locks"),
            secrets: home.join("secrets"),
        }
    }

    #[test]
    fn the_answer_decides_whether_the_pane_opens_or_a_frame_explains_why_not() {
        // A configuration with an account: the pane takes over.
        let ready = environment(
            config_with("[[accounts]]\nid = \"codex-main\"\nprovider = \"codex\"\n"),
            true,
        );
        assert!(next(Ok(ready)).is_ok());

        // A configuration with no account in it: the frame says so.
        let empty = environment(Config::default(), true);
        let Err(state) = next(Ok(empty)) else {
            panic!("an empty configuration is a frame, not a pane");
        };
        assert_eq!(state.lines(), vec!["quorgi: no accounts · add"]);

        // No configuration file at all: the frame says that instead.
        let missing = environment(Config::default(), false);
        let Err(state) = next(Ok(missing)) else {
            panic!("a missing configuration is a frame, not a pane");
        };
        assert_eq!(state.lines(), vec!["quorgi: no config · setup"]);

        // A configuration that cannot load: the frame says why.
        let Err(state) = next(Err(invalid_config())) else {
            panic!("a broken configuration is a frame, not a pane");
        };
        assert_eq!(state.lines()[0], "invalid config", "{:?}", state.lines());
    }

    #[test]
    fn a_disabled_account_is_no_account_at_all() {
        let config = config_with(
            "[[accounts]]\nid = \"codex-main\"\nprovider = \"codex\"\nenabled = false\n",
        );
        let disabled = environment(config, true);

        let Err(state) = next(Ok(disabled)) else {
            panic!("a disabled account is no account");
        };
        assert_eq!(state.lines(), vec!["quorgi: no accounts · add"]);
    }
}
