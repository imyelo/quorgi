//! The mascot: the corgi from the logo, peeking over the ledger.
//!
//! The logo puts a corgi behind a compact desk display, its paws on the frame.
//! A terminal cannot hold that portrait, so the drawing keeps the pose instead:
//! two ears, a forehead, the eyes, and the paws resting on the table edge, cut
//! off where the ledger's header begins.
//!
//! Each character of [`ART`] is half a terminal cell: two rows pair into one
//! line, drawn with `▀`, `▄` and `█`, so the drawing's ten rows take five
//! lines. Above them is a line of air: the corgi pops up into it, its ears
//! reach for it when it lands, and it is blank the moment it is still. Every
//! pixel wears the colour the logo gives it.
//!
//! The drawing is colour art: without colour its half blocks are noise, not a
//! face, so a terminal that says no to colour gets the ledger alone. The eyes
//! and the nose are [`DARK`] pixels rather than holes in the grid, so the face
//! still has its ink on a light background.
//!
//! The corgi can also arrive. It comes over the edge the way a dog comes over a
//! table: the paws hook over first, the left a beat before the right, and stay
//! there; then the head comes up between them in one go, a whole line above
//! the edge, with the ears still folded flat because they have not caught up
//! with it; the head drops onto the edge and the ears whip up past their
//! resting height. The paws are in front, so where a paw overlaps the head the
//! paw is what you see. [`ENTRANCE`] is that arrival frame by frame, every
//! frame drawn at the banner's full height so the ledger below never moves.
//!
//! Once it is up it sits still for minutes at a time: every half a minute to
//! a minute and a half [`Life`] has it do one thing — a blink, an ear perked,
//! a paw stepped — quick as a real one and over in a fraction of a second, so
//! whoever catches it finds out that the signature is alive.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The grid a pose draws: the drawing's ten rows, and the two rows of air
/// above them.
type Grid = [&'static str; 12];

/// The resting drawing, two pixel rows per line.
///
/// `r` is the rust of the outline, `o` the coat, `c` the cream of the ears and
/// the muzzle, `d` the dark of the eyes and the nose. `.` is the terminal's own
/// background and draws nothing. The two rows of air above the corgi are the
/// room it comes up into.
const ART: [&str; 12] = [
    "......................",
    "......................",
    "....rr................",
    "...rccr.........rrr...",
    "...rcccr.......rcccr..",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roocdoccocdoor....",
    "...roooddoccoddooor...",
    ".ccc.roccccccccor.ccc.",
    "rcccr.ccccddcccc.rcccr",
    ".c.cc..cccccccc..cc.c.",
];

/// The blink: the eyes close to a flat lid, the dark pixels of the row below
/// standing alone for the moment the row above them wears plain coat.
const BLINK: [&str; 12] = [
    "......................",
    "......................",
    "....rr................",
    "...rccr.........rrr...",
    "...rcccr.......rcccr..",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roooooccooooor....",
    "...roooddoccoddooor...",
    ".ccc.roccccccccor.ccc.",
    "rcccr.ccccddcccc.rcccr",
    ".c.cc..cccccccc..cc.c.",
];

/// The left ear: the ear leans out, tip and all, one column to the side.
const LEFT_EAR: [&str; 12] = [
    "......................",
    "......................",
    "...rr.................",
    "..rccr..........rrr...",
    "...rcccr.......rcccr..",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roocdoccocdoor....",
    "...roooddoccoddooor...",
    ".ccc.roccccccccor.ccc.",
    "rcccr.ccccddcccc.rcccr",
    ".c.cc..cccccccc..cc.c.",
];

/// The right ear: the same lean on the other side, one row lower because the
/// right ear's tip sits one row lower in the drawing.
const RIGHT_EAR: [&str; 12] = [
    "......................",
    "......................",
    "....rr................",
    "...rccr..........rrr..",
    "...rcccr........rcccr.",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roocdoccocdoor....",
    "...roooddoccoddooor...",
    ".ccc.roccccccccor.ccc.",
    "rcccr.ccccddcccc.rcccr",
    ".c.cc..cccccccc..cc.c.",
];

/// The left paw: the whole paw lifts a row off the table, toes and all.
const LEFT_PAW: [&str; 12] = [
    "......................",
    "......................",
    "....rr................",
    "...rccr.........rrr...",
    "...rcccr.......rcccr..",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roocdoccocdoor....",
    ".ccroooddoccoddooor...",
    "rcccrroccccccccor.ccc.",
    ".c.cc.ccccddcccc.rcccr",
    ".......cccccccc..cc.c.",
];

/// The right paw: the left paw's move, mirrored.
const RIGHT_PAW: [&str; 12] = [
    "......................",
    "......................",
    "....rr................",
    "...rccr.........rrr...",
    "...rcccr.......rcccr..",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roocdoccocdoor....",
    "...roooddoccoddooorcc.",
    ".ccc.roccccccccorrcccr",
    "rcccr.ccccddcccc.cc.c.",
    ".c.cc..cccccccc.......",
];

/// The first entrance frame: the tips of both paws appear over the edge.
const TIPS: [&str; 12] = [
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    ".ccc..............ccc.",
];

/// The second entrance frame: the left paw lands on the table while the right
/// is still coming over.
const LEFT_LANDED: [&str; 12] = [
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    ".ccc..................",
    "rcccr.................",
    ".c.cc.............ccc.",
];

/// The third entrance frame: both paws are hooked over the edge.
const BOTH_PAWS: [&str; 12] = [
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    "......................",
    ".ccc..............ccc.",
    "rcccr............rcccr",
    ".c.cc............cc.c.",
];

/// The fourth entrance frame: the head comes up in one go, a whole line above
/// the edge, with the ears still folded flat.
const POP: [&str; 12] = [
    "......................",
    "...rccr...............",
    "...rcccr.......rcccr..",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roocdoccocdoor....",
    "...roooddoccoddooor...",
    ".....roccccccccor.....",
    "......ccccddcccc......",
    ".ccc...cccccccc...ccc.",
    "rcccr............rcccr",
    ".c.cc............cc.c.",
];

/// The fifth entrance frame: the head drops onto the edge and the ears whip up
/// a pixel row past their resting height.
const SETTLE: [&str; 12] = [
    "......................",
    "....rr................",
    "...rccr.........rrr...",
    "...rcccr.......rcccr..",
    "...rcccr.......rcccr..",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roocdoccocdoor....",
    "...roooddoccoddooor...",
    ".ccc.roccccccccor.ccc.",
    "rcccr.ccccddcccc.rcccr",
    ".c.cc..cccccccc..cc.c.",
];

const RUST: Color = Color::Rgb(0xb6, 0x41, 0x19);
const COAT: Color = Color::Rgb(0xfc, 0x80, 0x3b);
const CREAM: Color = Color::Rgb(0xfb, 0xe6, 0xd5);
const DARK: Color = Color::Rgb(0x50, 0x25, 0x17);

/// One frame of the entrance: the part of the corgi that has arrived.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// Only the tips of both paws, over the edge.
    Tips,
    /// The left paw has landed; the right is still coming over.
    LeftPaw,
    /// The right paw joins it and both are hooked over the edge.
    BothPaws,
    /// The head comes up between the paws, in one go, its ears still folded
    /// flat.
    Pop,
    /// The head drops onto the edge and the ears whip up past their rest.
    Settle,
}

/// What the mascot is doing in this frame.
///
/// A frame is a pure function of its pose, and a pose comes either from the
/// entrance or from the idle life, so the same drawing can arrive and then
/// misbehave without any surface keeping state of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pose {
    /// One frame of [`ENTRANCE`].
    Entering(Step),
    /// The corgi is up and being a dog about it.
    Idle(Idle),
}

/// The idle actions, one drawing each.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Idle {
    /// The resting drawing, [`ART`] itself.
    Rest,
    /// The eyes close to a lid line.
    Blink,
    /// An ear perks out to one side.
    Ear(Side),
    /// A paw steps up off the table.
    Paw(Side),
}

/// Which side of the corgi a pose moves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left,
    Right,
}

/// The entrance frame by frame: what to draw and how long to hold it.
///
/// The paws come over the edge first and stay put, the left a beat before the
/// right; then the head comes up in one go, a whole line above the edge, with
/// the ears still folded flat; the head drops onto the edge and the ears whip
/// up past their resting height. After [`Step::Settle`] the corgi is up and
/// the idle takes over.
///
/// The holds are uneven on purpose. The paws land in a hurry, the corgi hangs
/// on the edge for a moment, and then it is suddenly there.
pub const ENTRANCE: [(Pose, Duration); 5] = [
    (Pose::Entering(Step::Tips), Duration::from_millis(40)),
    (Pose::Entering(Step::LeftPaw), Duration::from_millis(50)),
    (Pose::Entering(Step::BothPaws), Duration::from_millis(110)),
    (Pose::Entering(Step::Pop), Duration::from_millis(40)),
    (Pose::Entering(Step::Settle), Duration::from_millis(60)),
];

/// How long the whole entrance takes: under a third of a second.
const ENTRANCE_TOTAL: Duration = Duration::from_millis(300);

/// The idle's timing, in milliseconds: every hold is drawn uniformly between
/// its two ends. The corgi is still for most of its life and quick when it is
/// not — a twitch held for half a second reads as a pose, and one every few
/// seconds reads as a loop.
///
/// The rest after the entrance is short, because a dog that has just arrived
/// looks around; [`REST`] is the stillness between two actions after that.
const ARRIVAL_REST: (u64, u64) = (300, 500);
/// Long enough that a move is something you catch, not something you watch.
const REST: (u64, u64) = (30_000, 90_000);
const BLINK_HELD: (u64, u64) = (110, 170);
/// The eyes open again this long between the two blinks of a double.
const DOUBLE_OPEN: (u64, u64) = (100, 150);
const EAR_HELD: (u64, u64) = (180, 300);
const PAW_HELD: (u64, u64) = (240, 380);

/// The grid a pose draws.
fn grid_of(pose: Pose) -> &'static Grid {
    match pose {
        Pose::Entering(Step::Tips) => &TIPS,
        Pose::Entering(Step::LeftPaw) => &LEFT_LANDED,
        Pose::Entering(Step::BothPaws) => &BOTH_PAWS,
        Pose::Entering(Step::Pop) => &POP,
        Pose::Entering(Step::Settle) => &SETTLE,
        Pose::Idle(Idle::Rest) => &ART,
        Pose::Idle(Idle::Blink) => &BLINK,
        Pose::Idle(Idle::Ear(Side::Left)) => &LEFT_EAR,
        Pose::Idle(Idle::Ear(Side::Right)) => &RIGHT_EAR,
        Pose::Idle(Idle::Paw(Side::Left)) => &LEFT_PAW,
        Pose::Idle(Idle::Paw(Side::Right)) => &RIGHT_PAW,
    }
}

/// A tiny splitmix64: enough to draw a side, a hold, or a double blink, and
/// small enough to keep in the same file as the dog it moves.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    /// A number from `0` up to `bound` (exclusive).
    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    /// A number in `low..=high`, uniformly.
    fn between(&mut self, low: u64, high: u64) -> u64 {
        low + self.below(high - low + 1)
    }

    /// A hold drawn from one of the idle's ranges.
    fn hold(&mut self, range: (u64, u64)) -> Duration {
        Duration::from_millis(self.between(range.0, range.1))
    }

    fn coin(&mut self) -> Side {
        if self.next() & 1 == 0 {
            Side::Left
        } else {
            Side::Right
        }
    }
}

/// A life of its own: the entrance by the clock, then a long stillness broken
/// now and then by a blink, an ear or a paw.
///
/// The idle is generated as it goes and fast-forwarded: [`Life::pose_after`]
/// answers with the pose at the time it is asked about, so a caller may ask on
/// a fine tick or once after an hour and see the same dog. The same seed and
/// the same clock give the same answer every time.
pub struct Life {
    rng: Rng,
    /// When the hold at the front of `upcoming` begins.
    at: Duration,
    /// When the last hold generated so far ends.
    planned: Duration,
    /// The holds still to be shown, generated only as far as the clock asks.
    upcoming: VecDeque<(Pose, Duration)>,
    /// The short rest after the entrance, and the first blink, are still due.
    opening: bool,
}

impl Life {
    /// Seeded from the clock: a life of its own.
    pub fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos() as u64)
            .unwrap_or(0);
        Self::seeded(nanos ^ (std::process::id() as u64).rotate_left(32))
    }

    /// The same life every time, for a test.
    pub fn seeded(seed: u64) -> Self {
        Self {
            rng: Rng::new(seed),
            at: ENTRANCE_TOTAL,
            planned: ENTRANCE_TOTAL,
            upcoming: VecDeque::with_capacity(4),
            opening: true,
        }
    }

    /// The pose at `elapsed` since the surface opened, and how much longer it
    /// lasts. While the entrance is playing it answers that frame; afterwards
    /// the idle, one hold at a time.
    pub fn pose_after(&mut self, elapsed: Duration) -> (Pose, Duration) {
        if elapsed < ENTRANCE_TOTAL {
            let mut at = Duration::ZERO;
            for (pose, hold) in ENTRANCE {
                let ends = at + hold;
                if elapsed < ends {
                    return (pose, ends - elapsed);
                }
                at = ends;
            }
        }

        self.fill(elapsed);
        loop {
            let (_, hold) = *self.upcoming.front().expect("an idle hold is due");
            if elapsed < self.at + hold {
                break;
            }
            self.at += hold;
            self.upcoming.pop_front();
            self.fill(elapsed);
        }

        let (pose, hold) = *self.upcoming.front().expect("an idle hold is due");
        (pose, self.at + hold - elapsed)
    }

    /// Generate holds until one reaches past `elapsed`.
    fn fill(&mut self, elapsed: Duration) {
        while self.upcoming.is_empty() || self.planned <= elapsed {
            self.generate();
        }
    }

    /// Draw the next rest and the action after it.
    fn generate(&mut self) {
        if self.opening {
            self.opening = false;
            let rest = self.rng.hold(ARRIVAL_REST);
            self.push(Pose::Idle(Idle::Rest), rest);
            self.push_blink();
            return;
        }

        let rest = self.rng.hold(REST);
        self.push(Pose::Idle(Idle::Rest), rest);

        match self.rng.below(100) {
            0..50 => self.push_blink(),
            50..75 => {
                let held = self.rng.hold(EAR_HELD);
                let side = self.rng.coin();
                self.push(Pose::Idle(Idle::Ear(side)), held);
            }
            _ => {
                let held = self.rng.hold(PAW_HELD);
                let side = self.rng.coin();
                self.push(Pose::Idle(Idle::Paw(side)), held);
            }
        }
    }

    /// Push a blink, one in four of them doubled.
    fn push_blink(&mut self) {
        let first = self.rng.hold(BLINK_HELD);
        self.push(Pose::Idle(Idle::Blink), first);

        if self.rng.below(4) == 0 {
            let open = self.rng.hold(DOUBLE_OPEN);
            self.push(Pose::Idle(Idle::Rest), open);
            let second = self.rng.hold(BLINK_HELD);
            self.push(Pose::Idle(Idle::Blink), second);
        }
    }

    fn push(&mut self, pose: Pose, hold: Duration) {
        self.upcoming.push_back((pose, hold));
        self.planned += hold;
    }
}

/// The columns the drawing needs.
pub const COLUMNS: u16 = 22;

/// The lines the banner takes: the air above the drawing and the drawing.
pub const ROWS: u16 = ART.len() as u16 / 2;

/// The lines the ledger needs at its smallest: a header, a rule, one account, a
/// blank line and the age of the newest snapshot.
const LEDGER_ROWS: u16 = 6;

/// The mascot as the lines a terminal draws, or nothing when the terminal has
/// no room for it.
///
/// The room is the drawing's own width, and the drawing plus the smallest
/// ledger a person can read. A terminal that cannot show all three shows the
/// ledger alone: the numbers are the answer, and the corgi is the signature
/// above them.
pub fn lines(columns: u16, rows: u16) -> Option<Vec<Line<'static>>> {
    lines_at(columns, rows, Pose::Idle(Idle::Rest))
}

/// The mascot in the pose it is in, or nothing for the same reasons [`lines`]
/// has none.
///
/// Every pose is the whole drawing at the banner's full height: the entrance
/// frames keep the room for the head even before it shows, so the ledger below
/// never moves.
pub fn lines_at(columns: u16, rows: u16, pose: Pose) -> Option<Vec<Line<'static>>> {
    if rows < ROWS + LEDGER_ROWS {
        return None;
    }

    banner_at(columns, pose)
}

/// The drawing alone, for a surface that has the room and its own rules about
/// height: the pane measures its popup in cells and pays for the banner itself.
/// Every pose takes the banner's full height, so whatever the pose, the surface
/// below never moves.
pub fn banner_at(columns: u16, pose: Pose) -> Option<Vec<Line<'static>>> {
    if columns < COLUMNS {
        return None;
    }

    let grid = grid_of(pose);
    Some((0..ROWS as usize).map(|band| painted(grid, band)).collect())
}

/// One line of the drawing: each cell carries the pixel above it and the pixel
/// below it, which half blocks render as one glyph in two colours.
fn painted(grid: &Grid, band: usize) -> Line<'static> {
    let above = grid[band * 2];
    let below = grid[band * 2 + 1];

    let cells: Vec<(char, Style)> = (0..COLUMNS as usize)
        .map(|column| {
            let top = pixel(above, column);
            let bottom = pixel(below, column);
            cell(top, bottom)
        })
        .collect();

    // Trailing gaps are not drawn: a line that ends in the background would
    // paint it, and the ledger below starts at the left edge anyway.
    let width = cells
        .iter()
        .rposition(|(glyph, _)| *glyph != ' ')
        .map_or(0, |last| last + 1);

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    let mut style = Style::default();

    for (glyph, next) in cells.into_iter().take(width) {
        if next != style && !run.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut run), style));
        }
        style = next;
        run.push(glyph);
    }

    if !run.is_empty() {
        spans.push(Span::styled(run, style));
    }

    Line::from(spans)
}

/// The glyph and style for one cell, from the pixel above it and the pixel below.
fn cell(top: Option<Color>, bottom: Option<Color>) -> (char, Style) {
    match (top, bottom) {
        (None, None) => (' ', Style::default()),
        (Some(above), None) => ('▀', Style::default().fg(above)),
        (None, Some(below)) => ('▄', Style::default().fg(below)),
        (Some(above), Some(below)) if above == below => ('█', Style::default().fg(above)),
        (Some(above), Some(below)) => ('▀', Style::default().fg(above).bg(below)),
    }
}

/// The colour one character of a pixel row wears, or nothing when it draws none.
fn pixel(row: &str, column: usize) -> Option<Color> {
    match row.as_bytes().get(column).copied() {
        Some(b'r') => Some(RUST),
        Some(b'o') => Some(COAT),
        Some(b'c') => Some(CREAM),
        Some(b'd') => Some(DARK),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pose the program can draw, with a name for a failed assertion.
    fn every_pose() -> Vec<(String, Pose)> {
        let mut poses = vec![
            ("rest".to_string(), Pose::Idle(Idle::Rest)),
            ("blink".to_string(), Pose::Idle(Idle::Blink)),
            ("left ear".to_string(), Pose::Idle(Idle::Ear(Side::Left))),
            ("right ear".to_string(), Pose::Idle(Idle::Ear(Side::Right))),
            ("left paw".to_string(), Pose::Idle(Idle::Paw(Side::Left))),
            ("right paw".to_string(), Pose::Idle(Idle::Paw(Side::Right))),
        ];
        for (pose, _) in ENTRANCE {
            poses.push((format!("{pose:?}"), pose));
        }
        poses
    }

    /// The paws' own rows and columns: the head is everything else.
    fn is_paw(row: usize, column: usize) -> bool {
        row >= 9 && (column <= 4 || column >= 17)
    }

    /// The head's own ink: every pixel that is not a paw.
    fn head_ink(grid: &Grid) -> Vec<(usize, usize)> {
        (0..12)
            .flat_map(|row| (0..COLUMNS as usize).map(move |column| (row, column)))
            .filter(|&(row, column)| !is_paw(row, column) && grid[row].as_bytes()[column] != b'.')
            .collect()
    }

    /// The topmost row the head reaches, if it is there at all.
    fn head_top(grid: &Grid) -> Option<usize> {
        head_ink(grid).iter().map(|(row, _)| *row).min()
    }

    /// The ears' own ink: the head's four topmost rows, in the columns the
    /// ears live in.
    fn ears(grid: &Grid) -> Vec<String> {
        (0..4)
            .map(|row| {
                let mut line = grid[row].to_string();
                // The blaze and the face between the ears are not ears.
                for column in 9..=16 {
                    line.replace_range(column..=column, ".");
                }
                line
            })
            .collect()
    }

    /// Whether the banner's first line — the air above the drawing — is
    /// painted at all.
    fn air_is_painted(pose: Pose) -> bool {
        banner_at(COLUMNS, pose).expect("room")[0]
            .spans
            .iter()
            .any(|span| !span.content.trim().is_empty())
    }

    #[test]
    fn every_row_of_every_pose_is_as_wide_as_the_mascot_claims() {
        for (name, pose) in every_pose() {
            let grid = grid_of(pose);
            for row in grid {
                assert_eq!(
                    row.chars().count(),
                    COLUMNS as usize,
                    "{name}: the row is not the mascot's width: {row:?}"
                );
            }
            assert!(
                (grid.len() as u16).is_multiple_of(2),
                "{name}: pixels pair into lines"
            );
        }
        assert_eq!(ART.len() as u16 / 2, ROWS);
    }

    /// Which part of the resting drawing an idle action is allowed to move.
    type Part = (Idle, fn(usize, usize) -> bool);

    /// Every idle action changes its own body part and nothing else: a pose
    /// that touched rows outside its part would be a different dog.
    #[test]
    fn every_idle_moves_one_part_of_the_resting_drawing() {
        let parts: [Part; 5] = [
            (Idle::Blink, |row, _| row == 7),
            (Idle::Ear(Side::Left), |row, _| row <= 3),
            (Idle::Ear(Side::Right), |row, _| (3..=4).contains(&row)),
            (Idle::Paw(Side::Left), |row, column| row >= 8 && column <= 4),
            (Idle::Paw(Side::Right), |row, column| {
                row >= 8 && column >= 17
            }),
        ];

        for (idle, inside) in parts {
            let grid = grid_of(Pose::Idle(idle));
            let mut moved = false;
            for row in 0..12 {
                for column in 0..COLUMNS as usize {
                    let differs = grid[row].as_bytes()[column] != ART[row].as_bytes()[column];
                    if differs {
                        assert!(
                            inside(row, column),
                            "{idle:?}: row {row} column {column} moved outside its part"
                        );
                        moved = true;
                    }
                }
            }
            assert!(moved, "{idle:?} changes nothing");

            let other = match idle {
                Idle::Ear(Side::Left) => Idle::Ear(Side::Right),
                Idle::Ear(Side::Right) => Idle::Ear(Side::Left),
                Idle::Paw(Side::Left) => Idle::Paw(Side::Right),
                Idle::Paw(Side::Right) => Idle::Paw(Side::Left),
                Idle::Blink | Idle::Rest => continue,
            };
            assert_ne!(grid, grid_of(Pose::Idle(other)), "{idle:?} is its mirror");
            assert_ne!(grid, &ART, "{idle:?} is not the rest");
        }
    }

    #[test]
    fn the_blink_keeps_a_lid_and_the_nose_keeps_its_ink() {
        // The lid is the row below the eyes going flat above it: the dark the
        // blink keeps has to include the nose, and the face never loses its
        // ink entirely.
        let idles = [
            Idle::Rest,
            Idle::Blink,
            Idle::Ear(Side::Left),
            Idle::Ear(Side::Right),
            Idle::Paw(Side::Left),
            Idle::Paw(Side::Right),
        ];
        for idle in idles {
            let grid = grid_of(Pose::Idle(idle));
            let dark = grid
                .iter()
                .flat_map(|row| row.chars())
                .filter(|&c| c == 'd')
                .count();
            assert!(dark >= 3, "{idle:?}: the face keeps its ink");
        }
        assert_eq!(BLINK[7], ART[6], "the blink's face goes flat above the lid");
    }

    /// The entrance in order: paws first and still, the head then coming up
    /// between them in one go.
    #[test]
    fn the_entrance_puts_the_paws_down_before_the_head_shows() {
        let frames: Vec<Grid> = ENTRANCE.iter().map(|(pose, _)| *grid_of(*pose)).collect();
        let ink = |grid: &Grid| -> Vec<(usize, usize)> {
            (0..12)
                .flat_map(|row| (0..COLUMNS as usize).map(move |column| (row, column)))
                .filter(|&(row, column)| grid[row].as_bytes()[column] != b'.')
                .collect()
        };

        // The first frame is only the paws' tops, over the edge.
        assert_eq!(
            ink(&frames[0]),
            vec![(11, 1), (11, 2), (11, 3), (11, 18), (11, 19), (11, 20)],
            "the tips of both paws, and nothing else"
        );

        let paw = |grid: &Grid, left: bool| -> Vec<String> {
            (9..12)
                .map(|row| {
                    let columns: Vec<usize> = if left {
                        (0..=4).collect()
                    } else {
                        (17..=21).collect()
                    };
                    columns
                        .into_iter()
                        .map(|column| grid[row].as_bytes()[column] as char)
                        .collect()
                })
                .collect()
        };
        for frame in &frames[1..] {
            assert_eq!(
                paw(frame, true),
                paw(&frames[1], true),
                "the left paw moves after it has landed"
            );
        }
        for frame in &frames[2..] {
            assert_eq!(
                paw(frame, false),
                paw(&frames[2], false),
                "the right paw moves after it has landed"
            );
        }

        // The head is whatever is not a paw, and it shows only once both paws
        // are down.
        for frame in &frames[..3] {
            assert_eq!(
                head_ink(frame).len(),
                0,
                "the head shows before both paws are down"
            );
        }
        for pair in frames[2..].windows(2) {
            assert!(
                head_ink(&pair[0]).len() < head_ink(&pair[1]).len(),
                "the head shrinks or stands still: {} then {}",
                head_ink(&pair[0]).len(),
                head_ink(&pair[1]).len()
            );
        }

        assert_ne!(
            frames[4],
            *grid_of(Pose::Idle(Idle::Rest)),
            "the ears are still to come down"
        );
        for (pose, _) in ENTRANCE {
            assert_eq!(
                banner_at(COLUMNS, pose).expect("room").len(),
                ROWS as usize,
                "{pose:?} takes the banner's height"
            );
        }
    }

    #[test]
    fn the_entrance_is_five_frames_in_the_order_of_its_steps() {
        assert_eq!(ENTRANCE.len(), 5);

        let holds = [40, 50, 110, 40, 60];
        let steps = [
            Step::Tips,
            Step::LeftPaw,
            Step::BothPaws,
            Step::Pop,
            Step::Settle,
        ];
        for ((pose, hold), (step, millis)) in ENTRANCE.iter().zip(steps.into_iter().zip(holds)) {
            assert_eq!(*pose, Pose::Entering(step));
            assert_eq!(*hold, Duration::from_millis(millis));
        }
        assert_eq!(
            ENTRANCE.iter().map(|(_, hold)| *hold).sum::<Duration>(),
            ENTRANCE_TOTAL
        );

        for (index, (pose, _)) in ENTRANCE.iter().enumerate() {
            for (other, _) in ENTRANCE.iter().skip(index + 1) {
                assert_ne!(
                    grid_of(*pose),
                    grid_of(*other),
                    "{pose:?} and {other:?} are the same drawing"
                );
            }
        }
    }

    /// The entrance is not a metronome: the holds are uneven, none of them is
    /// too short to be seen, and the longest one is the stillness right before
    /// the head shows.
    #[test]
    fn the_entrance_holds_are_not_even() {
        let holds: Vec<u64> = ENTRANCE
            .iter()
            .map(|(_, hold)| hold.as_millis() as u64)
            .collect();
        let longest = *holds.iter().max().expect("a hold");
        let shortest = *holds.iter().min().expect("a hold");

        assert!(longest >= 2 * shortest, "the holds are even: {holds:?}");
        assert!(shortest >= 40, "a frame is too short to be seen: {holds:?}");
        assert!(
            ENTRANCE_TOTAL <= Duration::from_millis(575),
            "the entrance takes too long"
        );

        let index = holds
            .iter()
            .position(|hold| *hold == longest)
            .expect("the longest hold");
        assert!(
            index + 1 < ENTRANCE.len(),
            "the longest hold is the last one"
        );
        assert!(
            head_ink(grid_of(ENTRANCE[index].0)).is_empty(),
            "the head is already there when it waits"
        );
        assert!(
            !head_ink(grid_of(ENTRANCE[index + 1].0)).is_empty(),
            "the head does not show after the wait"
        );
    }

    /// The head comes up in one go, and it comes up above the edge it rests
    /// on.
    #[test]
    fn the_head_comes_up_in_one_go_and_above_its_rest() {
        let rest = grid_of(Pose::Idle(Idle::Rest));
        let showing: Vec<usize> = ENTRANCE
            .iter()
            .enumerate()
            .filter(|(_, (pose, _))| !head_ink(grid_of(*pose)).is_empty())
            .map(|(index, _)| index)
            .collect();

        assert_eq!(showing.first().copied(), Some(3), "the head shows too late");

        let highest = showing
            .iter()
            .map(|&index| head_top(grid_of(ENTRANCE[index].0)).expect("a head"))
            .min()
            .expect("a head");
        assert!(
            highest < head_top(rest).expect("a head"),
            "the head never rises above the edge it rests on"
        );

        // And it gets there in at most two steps.
        let first = showing[0];
        let peak = showing
            .iter()
            .find(|&&index| head_top(grid_of(ENTRANCE[index].0)) == Some(highest))
            .expect("the highest frame");
        assert!(peak - first <= 1, "the head takes too many steps to rise");
    }

    /// The ears take part: they are flat while the head comes up, a row above
    /// their rest when it lands, and back at rest afterwards.
    #[test]
    fn the_ears_take_three_states_across_the_entrance() {
        let flat = grid_of(Pose::Entering(Step::Pop));
        let tall = grid_of(Pose::Entering(Step::Settle));
        let rest = grid_of(Pose::Idle(Idle::Rest));

        assert_ne!(
            ears(flat),
            ears(tall),
            "the ears are the same in both frames"
        );
        assert_ne!(ears(tall), ears(rest), "the ears land as they rest");
        assert_ne!(ears(flat), ears(rest), "the flat ears are the resting ears");

        // The landing puts the ears a row above their resting height.
        assert!(
            head_top(tall).expect("a head") < head_top(rest).expect("a head"),
            "the ears do not land above their rest"
        );

        // Flat means the point is gone: the top row of the ear shows the cream
        // inside it, and the point is back when it lands.
        assert!(
            ears(flat)[1].contains('c'),
            "the ears are not flat while the head comes up"
        );
        assert!(
            !ears(tall)[1].contains('c'),
            "the ear's point is not back when it lands"
        );
    }

    /// The air above the drawing belongs to the entrance: it is blank while
    /// the corgi is still, and only the entrance reaches into it.
    #[test]
    fn the_air_above_the_drawing_is_blank_while_the_corgi_is_still() {
        for (name, pose) in every_pose() {
            if matches!(pose, Pose::Entering(_)) {
                continue;
            }
            assert!(
                !air_is_painted(pose),
                "{name}: the air above the drawing is not blank"
            );
        }

        assert!(
            ENTRANCE.iter().any(|(pose, _)| air_is_painted(*pose)),
            "the corgi never reaches into the air"
        );
    }

    #[test]
    fn the_life_keeps_its_entrance_and_then_its_own_clock() {
        let mut life = Life::seeded(7);
        let (pose, left) = life.pose_after(Duration::from_millis(299));
        assert_eq!(pose, Pose::Entering(Step::Settle));
        assert_eq!(left, Duration::from_millis(1));

        let mut life = Life::seeded(7);
        let (pose, rest) = life.pose_after(ENTRANCE_TOTAL);
        assert_eq!(pose, Pose::Idle(Idle::Rest), "the corgi is up");
        assert!(
            (300..=500).contains(&rest.as_millis()),
            "the first rest is short: {rest:?}"
        );

        let (pose, _) = life.pose_after(ENTRANCE_TOTAL + rest);
        assert_eq!(
            pose,
            Pose::Idle(Idle::Blink),
            "the first action is always a blink"
        );
    }

    /// A life is the same dog whether it is asked every tick or once: the same
    /// seed and the same instant always give the same answer.
    #[test]
    fn a_life_is_the_same_whether_asked_every_tick_or_once() {
        let hour = Duration::from_secs(3600);
        let tick = Duration::from_millis(100);

        for seed in [7, 42, 2024] {
            let mut stepped = Life::seeded(seed);
            let mut at = Duration::ZERO;
            while at <= hour {
                let (pose, hold) = stepped.pose_after(at);
                assert!(hold > Duration::ZERO, "seed {seed} at {at:?}: no zero hold");
                if at >= ENTRANCE_TOTAL {
                    assert!(
                        !matches!(pose, Pose::Entering(_)),
                        "seed {seed} at {at:?}: the entrance is over"
                    );
                }

                let (fresh, fresh_hold) = Life::seeded(seed).pose_after(at);
                assert_eq!(pose, fresh, "seed {seed} at {at:?}: a different dog");
                assert!(fresh_hold > Duration::ZERO, "seed {seed} at {at:?}");

                at += tick;
            }
        }
    }

    /// Every hold falls in its own range; all five actions appear; blinks
    /// outnumber ear perks; and one in four blinks is a double.
    #[test]
    fn the_idle_keeps_to_its_ranges_and_its_habits() {
        let seed = 2024;
        let mut life = Life::seeded(seed);
        let mut at = Duration::ZERO;
        let mut holds: Vec<(Pose, Duration)> = Vec::new();
        while at < Duration::from_secs(3600) {
            let (pose, hold) = life.pose_after(at);
            holds.push((pose, hold));
            at += hold;
        }
        let idle = &holds[ENTRANCE.len()..];
        assert!(!idle.is_empty(), "an hour of life");

        let millis = |hold: Duration| hold.as_millis() as u64;
        let mut blinks = 0usize;
        let mut ears = 0usize;
        let mut seen = [false; 5];
        let mut double = false;

        for (index, &(pose, hold)) in idle.iter().enumerate() {
            match pose {
                Pose::Idle(Idle::Blink) => {
                    blinks += 1;
                    seen[0] = true;
                    assert!(
                        (110..=170).contains(&millis(hold)),
                        "a blink is held {} ms",
                        millis(hold)
                    );
                }
                Pose::Idle(Idle::Ear(Side::Left)) => {
                    ears += 1;
                    seen[1] = true;
                    assert!((180..=300).contains(&millis(hold)), "the left ear");
                }
                Pose::Idle(Idle::Ear(Side::Right)) => {
                    ears += 1;
                    seen[2] = true;
                    assert!((180..=300).contains(&millis(hold)), "the right ear");
                }
                Pose::Idle(Idle::Paw(Side::Left)) => {
                    seen[3] = true;
                    assert!((240..=380).contains(&millis(hold)), "the left paw");
                }
                Pose::Idle(Idle::Paw(Side::Right)) => {
                    seen[4] = true;
                    assert!((240..=380).contains(&millis(hold)), "the right paw");
                }
                Pose::Idle(Idle::Rest) => {
                    let between_blinks = index > 0
                        && matches!(idle[index - 1].0, Pose::Idle(Idle::Blink))
                        && idle
                            .get(index + 1)
                            .is_some_and(|(next, _)| matches!(next, Pose::Idle(Idle::Blink)));
                    if index == 0 {
                        assert!(
                            (300..=500).contains(&millis(hold)),
                            "the first rest is short: {} ms",
                            millis(hold)
                        );
                    } else if between_blinks && (100..=150).contains(&millis(hold)) {
                        double = true;
                    } else {
                        assert!(
                            (30_000..=90_000).contains(&millis(hold)),
                            "the rest between two actions is held {} ms",
                            millis(hold)
                        );
                    }
                }
                Pose::Entering(_) => panic!("the entrance is over"),
            }
        }

        assert!(
            seen.iter().all(|seen| *seen),
            "all five actions appear: {seen:?}"
        );
        assert!(
            blinks > ears,
            "blinks outnumber ear perks: {blinks} vs {ears}"
        );
        assert!(double, "a double blink turns up in an hour");
    }

    #[test]
    fn every_pose_takes_the_banners_height_and_only_its_own() {
        let rest = banner_at(COLUMNS, Pose::Idle(Idle::Rest)).expect("room");
        for (name, pose) in every_pose() {
            let drawn = banner_at(COLUMNS, pose).expect("room");
            assert_eq!(drawn.len(), rest.len(), "{name} keeps the banner height");
            if pose != Pose::Idle(Idle::Rest) {
                assert_ne!(drawn, rest, "{name} is a pose, not the rest");
            }
        }
    }

    #[test]
    fn a_pose_still_needs_the_room_the_drawing_needs() {
        assert!(
            lines_at(COLUMNS - 1, 40, Pose::Entering(Step::Tips)).is_none(),
            "too narrow"
        );
        assert!(
            lines_at(COLUMNS, ROWS + LEDGER_ROWS - 1, Pose::Entering(Step::Tips)).is_none(),
            "no room for the ledger below"
        );
        assert!(lines_at(COLUMNS, ROWS + LEDGER_ROWS, Pose::Entering(Step::Tips)).is_some());
    }

    #[test]
    fn a_terminal_without_room_gets_no_mascot() {
        assert!(lines(COLUMNS - 1, 40).is_none(), "too narrow");
        assert!(
            lines(COLUMNS, ROWS + LEDGER_ROWS - 1).is_none(),
            "no room for the ledger below"
        );
        assert!(lines(COLUMNS, ROWS + LEDGER_ROWS).is_some());
    }

    #[test]
    fn half_blocks_carry_the_pixel_above_and_the_pixel_below() {
        let (glyph, style) = cell(Some(CREAM), Some(RUST));
        assert_eq!(glyph, '▀', "the top pixel owns the glyph");
        assert_eq!(style.fg, Some(CREAM));
        assert_eq!(style.bg, Some(RUST));

        assert_eq!(cell(Some(CREAM), Some(CREAM)).0, '█');
        assert_eq!(cell(Some(CREAM), None).0, '▀');
        assert_eq!(cell(None, Some(CREAM)).0, '▄');
        assert_eq!(cell(None, None).0, ' ');
    }

    #[test]
    fn the_face_keeps_its_eyes_and_nose_whatever_the_background() {
        let drawn = lines(COLUMNS, ROWS + LEDGER_ROWS).expect("room");
        let dark = drawn
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.style.fg == Some(DARK) || span.style.bg == Some(DARK));

        // Eyes, nose and the ear rims: the drawing must never leave the face's
        // ink to the terminal's own background.
        assert!(dark.count() >= 3, "the face has eyes and a nose");
    }

    #[test]
    fn even_a_blinking_face_keeps_its_nose() {
        let drawn = banner_at(COLUMNS, Pose::Idle(Idle::Blink)).expect("room");
        let dark = drawn
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.style.fg == Some(DARK) || span.style.bg == Some(DARK));
        assert!(dark.count() >= 1, "the nose outlives the blink");
    }

    /// The character of the grid a colour came from, or `.` for nothing.
    fn character_of(colour: Option<Color>) -> char {
        match colour {
            Some(RUST) => 'r',
            Some(COAT) => 'o',
            Some(CREAM) => 'c',
            Some(DARK) => 'd',
            _ => '.',
        }
    }

    #[test]
    fn the_lines_of_every_pose_decode_back_into_the_grid_they_came_from() {
        for (name, pose) in every_pose() {
            let grid = grid_of(pose);
            let drawn = banner_at(COLUMNS, pose).expect("room");
            assert_eq!(drawn.len(), ROWS as usize, "{name}: the banner's height");

            for (band, line) in drawn.iter().enumerate() {
                let mut top = String::new();
                let mut bottom = String::new();

                for span in &line.spans {
                    let (fg, bg) = (span.style.fg, span.style.bg);
                    for glyph in span.content.chars() {
                        let (above, below) = match glyph {
                            '█' => (fg, fg),
                            '▀' => (fg, bg),
                            '▄' => (None, fg),
                            _ => (None, None),
                        };
                        top.push(character_of(above));
                        bottom.push(character_of(below));
                    }
                }

                // Trailing gaps draw no cell, so the decoded rows are a prefix
                // of the grid's own: every visible half block has to agree
                // with the pixel it came from, in the character and in the
                // colour.
                let width = top.chars().count();
                assert!(
                    width <= COLUMNS as usize,
                    "{name}: band {band} is wider than the mascot: {width}"
                );
                // The air above the drawing draws nothing, and so does the
                // entrance before the corgi is there.
                assert!(
                    width > 0 || band == 0 || matches!(pose, Pose::Entering(_)),
                    "{name}: band {band} drew nothing"
                );
                assert_eq!(top, grid[band * 2][..width], "{name}: the pixel row above");
                assert_eq!(
                    bottom,
                    grid[band * 2 + 1][..width],
                    "{name}: the pixel row below"
                );
            }
        }
    }
}
