//! `quorgi pane`: the detail view — every account, every window, drawn in a terminal.
//!
//! Two halves, deliberately apart:
//!
//! - [`render`] is a pure function. It takes the entries (accounts in configuration
//!   order with their stored snapshots), the `[display]` settings, one clock reading,
//!   and a width and height; it returns the lines of one frame. It reads no file,
//!   opens no socket and draws no cursor, so a test can assert the exact characters
//!   and colours of every state without a terminal.
//! - [`run`] is the event loop. It loads the snapshots, draws the first frame from
//!   what is on disk, starts one refresh through the same coordinator `refresh` uses,
//!   and redraws when that finishes. The pane itself never writes a snapshot: the
//!   coordinator does, exactly as it does for the other commands.
//!
//! The first frame comes from the cache on purpose — opening the pane is not a reason
//! to wait for a socket. The refresh it then asks for is explicit, because a person
//! opened the pane: it may run inside the TTL, but it still takes the account lock and
//! still respects the coordinator's gates.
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
use quorgi_core::coordinator::{Coordinator, Trigger};
use quorgi_core::domain::{Account, Balance, Snapshot, Status, Unit, Window, WindowKind};
use quorgi_core::freshness::Freshness;
use quorgi_core::normalise::{self, format_age, format_countdown, format_percent, status_marker};
use quorgi_core::redact::redact;
use quorgi_core::state::StateStore;
use quorgi_core::store::SnapshotStore;
use quorgi_providers::http::ReqwestClient;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::Environment;

/// The window-name column, in cells. A longer name is cut with an ellipsis.
const NAME_CELLS: usize = 10;
/// A bar narrower than this says less than the percentage next to it.
const BAR_MIN: usize = 6;
/// A wider bar is decoration; the percentage already answers the question.
const BAR_MAX: usize = 24;
/// `"  43%"` or `"43.5%"`, right aligned so the column does not wobble.
const PERCENT_CELLS: usize = 5;
/// Indent, name column, two separators, percentage and `" left"`.
const ROW_FIXED_CELLS: usize = 2 + NAME_CELLS + 2 + 2 + PERCENT_CELLS + 5;
/// How often the loop wakes up with no input, to move countdowns along.
const TICK: Duration = Duration::from_millis(250);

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
}

/// Everything one frame is built from, gathered so the renderer has one input.
pub struct View<'a> {
    pub entries: &'a [Entry<'a>],
    pub display: &'a DisplayConfig,
    pub now: Timestamp,
    /// True while a refresh is running; the footer says so and the pane keeps drawing.
    pub refreshing: bool,
    /// What the last refresh said when it could not finish, if anything.
    pub notice: Option<&'a str>,
}

/// The whole frame: content from the top, footer on the last line.
///
/// Nothing is read here and nothing is written; the output depends only on the
/// argument values, which is what makes every case below assertable.
pub fn render(view: &View<'_>, width: u16, height: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();

    for group in groups(view.entries) {
        for entry in group {
            lines.push(header(entry, width));

            match entry.snapshot {
                None => lines.push(dim_line(2, "not refreshed yet", width)),
                Some(snapshot) => {
                    if snapshot.windows.is_empty() {
                        lines.push(empty_row(entry, snapshot, view.now, width));
                    } else {
                        let markers = markers(entry, snapshot, view.now);
                        for window in &snapshot.windows {
                            lines.push(window_row(window, &markers, view.now, width));
                        }
                    }

                    // Balances and reset cards belong to the account, not to a
                    // window: NewAPI reports a balance and no window at all.
                    if let Some(line) = balance_row(snapshot, view.display) {
                        lines.push(line);
                    }
                    if let Some(line) = reset_cards_row(snapshot, width) {
                        lines.push(line);
                    }
                }
            }
        }
    }

    fit(lines, footer(view, width), height)
}

/// Draws one frame. The only thing this adds to [`render`] is the area ratatui
/// already knows, so the event loop never computes layout twice.
pub fn draw(frame: &mut Frame<'_>, view: &View<'_>) {
    let area = frame.area();
    let lines = render(view, area.width, area.height);
    frame.render_widget(Paragraph::new(lines), area);
}

/// Accounts of one provider, in the order that provider first appears.
///
/// Configuration order is the base order; grouping only moves two accounts of the
/// same provider together, so a provider's accounts stay in the order they were
/// written and providers stay in the order a person wrote them.
fn groups<'a>(entries: &'a [Entry<'a>]) -> Vec<Vec<&'a Entry<'a>>> {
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

/// `Codex · main` on the left, the plan on the right when there is room.
fn header(entry: &Entry<'_>, width: u16) -> Line<'static> {
    let title = format!(
        "{} · {}",
        provider_name(entry.provider),
        redact(entry.label).trim()
    );
    let plan = entry
        .snapshot
        .and_then(|snapshot| snapshot.plan.as_deref())
        .map(redact)
        .unwrap_or_default();

    let mut spans = vec![Span::styled(
        title.clone(),
        Style::default().add_modifier(Modifier::BOLD),
    )];

    // One space between the two is the minimum; less than that is no plan at all.
    let room = (width as usize).saturating_sub(width_of(&title));
    let plan_width = width_of(&plan);
    if !plan.is_empty() && room >= plan_width + 2 {
        spans.push(Span::raw(" ".repeat(room - plan_width)));
        spans.push(Span::styled(plan, Style::default().fg(Color::DarkGray)));
    }

    Line::from(spans)
}

/// One window: name, a bar filled by what is **left**, the percentage left, when it
/// resets, and whatever the snapshot has to say about itself.
fn window_row(window: &Window, markers: &str, now: Timestamp, width: u16) -> Line<'static> {
    let line = row(window, markers, now, width, false);
    if line.width() <= width as usize {
        return line;
    }

    // The narrow case: keep the percentage and the status, drop the word "left" and
    // the column padding. Losing the marker to arithmetic would hide a failure.
    row(window, markers, now, width, true)
}

fn row(window: &Window, markers: &str, now: Timestamp, width: u16, compact: bool) -> Line<'static> {
    let name = fit_cells(&redact(&window.name), NAME_CELLS);
    let percent = format_percent(window.remaining_percent);
    let detail = detail(window, now);

    let available = (width as usize).saturating_sub(ROW_FIXED_CELLS);
    let marker_cells = if markers.is_empty() {
        0
    } else {
        width_of(markers) + 2
    };
    let detail_cells = width_of(&detail) + 2;

    let with_detail = available.saturating_sub(marker_cells + detail_cells);
    let (bar_cells, show_detail) = if with_detail >= BAR_MIN {
        (with_detail.min(BAR_MAX), !detail.is_empty())
    } else {
        (available.saturating_sub(marker_cells).min(BAR_MAX), false)
    };
    let bar_cells = if bar_cells < BAR_MIN { 0 } else { bar_cells };

    let mut spans = vec![Span::raw(format!("  {name}  "))];

    if bar_cells > 0 {
        spans.extend(bar(window.remaining_percent, bar_cells));
    }

    let percent_text = match (&percent, compact) {
        (Some(percent), false) => format!("{percent:>width$} left", width = PERCENT_CELLS),
        (Some(percent), true) => percent.clone(),
        (None, _) => "--".to_string(),
    };
    let percent_style = Style::default().fg(tier(window.remaining_percent).unwrap_or(Color::Reset));
    spans.push(Span::styled(percent_text, percent_style));

    if show_detail {
        spans.push(Span::styled(
            format!("  {detail}"),
            Style::default().fg(Color::DarkGray),
        ));
    }
    if !markers.is_empty() {
        spans.push(Span::styled(format!("  {markers}"), Style::default()));
    }

    Line::from(spans)
}

/// The bar, filled from the left by the remaining share, coloured in three tiers.
///
/// An unknown percentage draws no bar at all: an empty bar and a full one both claim
/// a number the snapshot does not have.
fn bar(remaining: Option<f64>, cells: usize) -> Vec<Span<'static>> {
    let Some(remaining) = remaining.filter(|value| value.is_finite()) else {
        return Vec::new();
    };
    let filled = ((remaining.clamp(0.0, 100.0) / 100.0) * cells as f64).round() as usize;
    let filled = filled.min(cells);
    let colour = tier(Some(remaining)).unwrap_or(Color::Reset);

    vec![
        Span::styled("█".repeat(filled), Style::default().fg(colour)),
        Span::styled(
            "░".repeat(cells - filled),
            Style::default().fg(Color::DarkGray),
        ),
        Span::raw("  "),
    ]
}

/// Three tiers, and only inside the pane: remaining below 15% is dangerous, below
/// 40% wants attention, and the rest is safe. A terminal without colour still reads
/// the percentage, which is the same answer.
fn tier(remaining: Option<f64>) -> Option<Color> {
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

/// The status marker and the stale mark, in the same words `get` uses.
fn markers(entry: &Entry<'_>, snapshot: &Snapshot, now: Timestamp) -> String {
    let mut parts: Vec<String> = status_marker(snapshot.status)
        .map(str::to_string)
        .into_iter()
        .collect();

    let freshness = Freshness::measure(snapshot.observed_at, now, entry.ttl_secs);
    if freshness.stale
        && let Some(age) = freshness.age_secs
    {
        parts.push(format!("~{}", format_age(age as i64)));
    }

    parts.join(" ")
}

/// The line for an account whose snapshot carries no window at all.
///
/// The status is the only fact there is; printing nothing would hide the failure.
fn empty_row(entry: &Entry<'_>, snapshot: &Snapshot, now: Timestamp, width: u16) -> Line<'static> {
    let markers = markers(entry, snapshot, now);
    let state = if snapshot.status == Status::Ok {
        "no windows reported".to_string()
    } else {
        format!("no data: {}", snapshot.status.as_str())
    };
    let text = if markers.is_empty() {
        state
    } else {
        format!("{state}  {markers}")
    };

    dim_line(2, &text, width)
}

/// Balances in the currency the provider stated, or converted when `[display]` says
/// how. A conversion that is configured but has no rate is left alone and says why.
/// An uncapped account has no amount, but the statement is still a row: without one,
/// the account would show only "no windows reported" and read as a failed refresh.
fn balance_row(snapshot: &Snapshot, display: &DisplayConfig) -> Option<Line<'static>> {
    let balances: Vec<&Balance> = snapshot
        .balances
        .iter()
        .filter(|balance| balance.value.is_finite())
        .collect();
    if balances.is_empty() {
        if !snapshot.unlimited {
            return None;
        }

        return Some(Line::from(vec![
            Span::raw("  balance  "),
            Span::styled("unlimited", Style::default().fg(Color::DarkGray)),
        ]));
    }

    let text = balances
        .iter()
        .map(|balance| balance_text(balance, display))
        .collect::<Vec<_>>()
        .join("   ");

    Some(Line::from(vec![
        Span::raw("  balance  "),
        Span::styled(text, Style::default().fg(Color::DarkGray)),
    ]))
}

fn balance_text(balance: &Balance, display: &DisplayConfig) -> String {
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

/// `resets  2 cards               expires 11-06, 11-13`; the details are read-only (D5),
/// so a card list that is missing only ever costs the dates, never the count.
fn reset_cards_row(snapshot: &Snapshot, width: u16) -> Option<Line<'static>> {
    let cards = snapshot.reset_cards.as_ref()?;
    if cards.count == 0 {
        return None;
    }

    let count = plural(cards.count, "card");
    let expires: Vec<String> = cards
        .cards
        .iter()
        .flatten()
        .filter_map(|card| card.expires_at)
        .map(|at| at.strftime("%m-%d").to_string())
        .collect();

    let text = if expires.is_empty() {
        format!("  resets   {count}")
    } else {
        // The dates sit in their own column, as far right as the width allows.
        let expires = format!("expires {}", expires.join(", "));
        let padding = (width as usize)
            .saturating_sub(2 + "resets   ".len() + width_of(&count) + width_of(&expires))
            .clamp(1, 24);
        format!("  resets   {count}{}{expires}", " ".repeat(padding))
    };

    Some(Line::from(Span::styled(
        text,
        Style::default().fg(Color::DarkGray),
    )))
}

fn plural(count: u32, noun: &str) -> String {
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
    Line::from(Span::styled(
        format!("{}{text}", " ".repeat(indent)),
        Style::default().fg(Color::DarkGray),
    ))
}

/// `r refresh   q close` on the left, when the data was read on the right.
fn footer(view: &View<'_>, width: u16) -> Line<'static> {
    let left = "r refresh   q close";
    let right = if view.refreshing {
        "refreshing…".to_string()
    } else if let Some(notice) = view.notice {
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

    let room = (width as usize).saturating_sub(width_of(left));
    let right = if room >= width_of(&right) + 2 {
        right
    } else {
        String::new()
    };

    let mut spans = vec![Span::styled(left, Style::default().fg(Color::DarkGray))];
    if !right.is_empty() {
        spans.push(Span::raw(" ".repeat(
            (width as usize).saturating_sub(width_of(left) + width_of(&right)),
        )));
        spans.push(Span::styled(right, Style::default().fg(Color::DarkGray)));
    }

    Line::from(spans)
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
fn fit(mut content: Vec<Line<'static>>, footer: Line<'static>, height: u16) -> Vec<Line<'static>> {
    let height = height as usize;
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

fn provider_name(id: &str) -> &str {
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

/// A string cut to at most `cells` display columns, with an ellipsis when it was cut.
fn fit_cells(text: &str, cells: usize) -> String {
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
fn width_of(text: &str) -> usize {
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

    crate::print(&reports, false);
    ExitCode::SUCCESS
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
    let mut opened = false;
    let mut notice: Option<String> = None;
    let mut screen = Screen::start()?;

    loop {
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
            })
            .collect();

        let view = View {
            entries: &entries,
            display: &environment.config.display,
            now: Timestamp::now(),
            refreshing,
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
                    KeyCode::Char('r') if !refreshing => {
                        notice = None;
                        refreshing = true;
                        worker.start(sender.clone());
                    }
                    _ => {}
                },
                // A resize and a tick are both "draw again": the loop already does.
                _ => {}
            }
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
    use quorgi_core::domain::{AccountId, ErrorInfo, ProviderId, ResetCard, ResetCards};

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
        }
    }

    fn view<'a>(entries: &'a [Entry<'a>], display: &'a DisplayConfig) -> View<'a> {
        View {
            entries,
            display,
            now: now(),
            refreshing: false,
            notice: None,
        }
    }

    /// One frame through ratatui's test backend, as lines of text.
    fn frame(view: &View<'_>, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal.draw(|f| draw(f, view)).expect("draw");
        let buffer = terminal.backend().buffer();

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
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn one_account_draws_a_header_per_provider_group_and_one_row_per_window() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 72, 8);

        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("Codex · main"), "{text}");
        assert!(lines[0].trim_end().ends_with("plus"), "{text}");
        assert!(
            lines[1].contains("5-hour") && lines[1].contains("43%") && lines[1].contains("left"),
            "{text}"
        );
        assert!(lines[1].contains("resets in 2h14m"), "{text}");
        assert!(
            lines[2].contains("weekly") && lines[2].contains("12%"),
            "{text}"
        );
        assert!(lines.last().unwrap().contains("r refresh"), "{text}");
        assert!(lines.last().unwrap().contains("updated 0s ago"), "{text}");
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

        let text = frame(&view(&entries, &display), 72, 16);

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
    fn a_narrow_frame_drops_the_bar_and_the_countdown_but_keeps_the_percentage() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 28, 6);

        assert!(text.contains("43%"), "{text}");
        assert!(!text.contains('█'), "no room for a bar: {text}");
        assert!(
            !text.contains("resets in"),
            "no room for the countdown: {text}"
        );
        for line in text.lines() {
            assert!(
                line.chars().count() <= 28,
                "line wider than the frame: {line}"
            );
        }
    }

    #[test]
    fn the_header_puts_the_plan_in_the_last_columns_of_the_frame() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 72, 4);
        let header = text.lines().next().expect("a header");

        assert_eq!(width_of(header), 72, "{header}");
        assert!(header.ends_with("plus"), "{header}");
    }

    #[test]
    fn the_bar_grows_with_the_panel_and_stops_at_its_cap() {
        let cells = |width: u16| {
            let line = window_row(&window("5-hour", 43.0), "", now(), width);
            line.spans
                .iter()
                .map(|span| span.content.matches('█').count() + span.content.matches('░').count())
                .sum::<usize>()
        };

        let narrow = cells(60);
        let wide = cells(100);

        assert!(narrow >= BAR_MIN, "a sixty-column frame keeps a bar");
        assert!(wide > narrow, "a wider panel has a wider bar");
        assert_eq!(cells(200), BAR_MAX, "the bar never grows past its cap");
    }

    #[test]
    fn an_account_that_was_never_refreshed_says_so_instead_of_going_blank() {
        let entries = [Entry {
            label: "main",
            provider: "codex",
            snapshot: None,
            ttl_secs: Some(300),
        }];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 60, 4);

        assert!(text.contains("Codex · main"), "{text}");
        assert!(text.contains("not refreshed yet"), "{text}");
    }

    #[test]
    fn every_failure_status_has_its_marker_and_a_placeholder_row() {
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

            let text = frame(&view(&entries, &display), 60, 4);

            assert!(text.contains(marker), "{status:?} lost its marker: {text}");
            assert!(
                text.contains("no data"),
                "{status:?} lost its placeholder: {text}"
            );
            assert!(
                !text.contains("provider rejected"),
                "the error message is not a row: {text}"
            );
        }
    }

    #[test]
    fn a_stale_snapshot_carries_its_age() {
        let mut snapshot = snapshot("codex-main", "codex", Status::Ok);
        snapshot.observed_at = Some(Timestamp::from_second(NOW - 720).expect("timestamp"));
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 72, 4);

        assert!(text.contains("~12m"), "{text}");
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

        let text = frame(&view(&entries, &display), 80, 4);

        assert!(text.contains("→"), "{text}");
        assert!(!text.contains("resets in"), "{text}");
        assert!(text.contains("70%"), "{text}");
    }

    #[test]
    fn the_bar_is_filled_by_what_is_left_and_coloured_in_three_tiers() {
        let line = window_row(&window("5-hour", 43.0), "", now(), 72);
        let filled: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(filled.contains('█') && filled.contains('░'), "{filled}");

        let safe = line
            .spans
            .iter()
            .find(|span| span.content.contains('█'))
            .expect("filled bar");
        assert_eq!(safe.style.fg, Some(Color::Green), "43% left is safe");

        let caution = window_row(&window("5-hour", 30.0), "", now(), 72);
        let caution = caution
            .spans
            .iter()
            .find(|span| span.content.contains('█'))
            .expect("filled bar");
        assert_eq!(caution.style.fg, Some(Color::Yellow), "30% left is caution");

        let thin = window_row(&window("5-hour", 5.0), "", now(), 72);
        let dangerous = thin
            .spans
            .iter()
            .find(|span| span.content.contains('█'))
            .expect("filled bar");
        assert_eq!(dangerous.style.fg, Some(Color::Red), "5% left is dangerous");
    }

    #[test]
    fn an_unknown_percentage_shows_dashes_and_no_bar() {
        let mut window = window("5-hour", 0.0);
        window.remaining_percent = None;
        window.used_percent = None;

        let line = window_row(&window, "", now(), 72);
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();

        assert!(text.contains("--"), "{text}");
        assert!(!text.contains('█') && !text.contains('░'), "{text}");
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
        let entries = [entry("AnyRouter", "newapi", &snapshot)];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 72, 4);

        assert!(text.contains("balance  $12.40   ¥0.00"), "{text}");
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
        let entries = [entry("AnyRouter", "newapi", &snapshot)];
        let mut display = DisplayConfig {
            currency: Some("CNY".to_string()),
            ..DisplayConfig::default()
        };
        display.rate.insert("USD".to_string(), 7.1);

        let text = frame(&view(&entries, &display), 80, 4);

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
        let entries = [entry("AnyRouter", "newapi", &snapshot)];
        let display = DisplayConfig {
            currency: Some("CNY".to_string()),
            ..DisplayConfig::default()
        };

        let text = frame(&view(&entries, &display), 80, 4);

        assert!(text.contains("$12.40 (no USD→CNY rate"), "{text}");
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
        let entries = [entry("AnyRouter", "newapi", &snapshot)];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 72, 4);

        // No start to print, so the expiry stands alone instead of behind an arrow.
        assert!(text.contains("01-15 08:00"), "{text}");
        assert!(!text.contains("→"), "{text}");
    }

    #[test]
    fn an_unlimited_account_with_no_balance_still_gets_a_balance_row() {
        let mut snapshot = snapshot("anyrouter", "newapi", Status::Ok);
        snapshot.windows.clear();
        snapshot.unlimited = true;
        let entries = [entry("AnyRouter", "newapi", &snapshot)];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 72, 4);

        assert!(text.contains("balance  unlimited"), "{text}");
        assert!(
            text.contains("no windows reported"),
            "the window row still states that the provider sent none: {text}"
        );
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

        let text = frame(&view(&entries, &display), 80, 6);

        assert!(text.contains("2 cards"), "{text}");
        assert!(text.contains("expires"), "{text}");
    }

    #[test]
    fn a_frame_with_no_accounts_still_draws_the_footer() {
        let entries: [Entry<'_>; 0] = [];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 40, 3);

        assert!(text.contains("r refresh   q close"), "{text}");
        assert!(text.contains("no data yet"), "{text}");
    }

    #[test]
    fn a_refresh_in_progress_is_visible_without_hiding_the_data() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();
        let mut view = view(&entries, &display);
        view.refreshing = true;

        let text = frame(&view, 72, 6);

        assert!(text.contains("5-hour") && text.contains("43%"), "{text}");
        assert!(text.contains("refreshing…"), "{text}");
        assert!(!text.contains("updated"), "{text}");
    }

    #[test]
    fn a_frame_shorter_than_the_content_keeps_the_beginning_and_the_footer() {
        let snapshot = snapshot("codex-main", "codex", Status::Ok);
        let entries = [entry("main", "codex", &snapshot)];
        let display = DisplayConfig::default();

        let text = frame(&view(&entries, &display), 72, 2);

        assert!(
            text.lines().next().unwrap().contains("Codex · main"),
            "{text}"
        );
        assert!(
            text.lines().next_back().unwrap().contains("r refresh"),
            "{text}"
        );
    }
}
