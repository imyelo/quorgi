//! The mascot: the corgi from the logo, peeking over the ledger.
//!
//! The logo puts a corgi behind a compact desk display, its paws on the frame.
//! A terminal cannot hold that portrait, so the drawing keeps the pose instead:
//! two ears, a forehead, the eyes, and the paws resting on the table edge, cut
//! off where the ledger's header begins.
//!
//! Each character of [`ART`] is half a terminal cell: two rows pair into one
//! line, drawn with `▀`, `▄` and `█`, so five lines hold ten rows of drawing.
//! Every pixel wears the colour the logo gives it.
//!
//! The drawing is colour art: without colour its half blocks are noise, not a
//! face, so a terminal that says no to colour gets the ledger alone. The eyes
//! and the nose are [`DARK`] pixels rather than holes in the grid, so the face
//! still has its ink on a light background.
//!
//! The drawing can also arrive: [`lines_at`] shows it partway through rising
//! from behind the ledger, the pose coming up over the edge the way a dog comes
//! up over a table — ears first, head next, paws landing last.
//!
//! And once it has arrived it is a dog about it: [`Pose::Idle`] picks between
//! a blink, an ear that perks, and a paw that steps, on the fixed script
//! [`pose_after`] keeps, so a surface that stays open shows a mascot that
//! lives there without ever disturbing the ledger below.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use std::time::Duration;

/// The resting drawing, two pixel rows per line.
///
/// `r` is the rust of the outline, `o` the coat, `c` the cream of the ears and
/// the muzzle, `d` the dark of the eyes and the nose. `.` is the terminal's own
/// background and draws nothing.
const ART: [&str; 10] = [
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
const BLINK: [&str; 10] = [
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

/// The ear: the left ear leans out, tip and all, one column to the side.
const EAR: [&str; 10] = [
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

/// The paw: the left paw lifts a row off the table, its toes tucked under it.
const PAW: [&str; 10] = [
    "....rr................",
    "...rccr.........rrr...",
    "...rcccr.......rcccr..",
    "...rcccor.ooo.rcccr...",
    "....roooooccooooor....",
    "....roocdoccocdoor....",
    ".c.roooddoccoddooor...",
    "rccr.roccccccccor.ccc.",
    ".c.c..ccccddcccc.rcccr",
    ".......cccccccc..cc.c.",
];

const RUST: Color = Color::Rgb(0xb6, 0x41, 0x19);
const COAT: Color = Color::Rgb(0xfc, 0x80, 0x3b);
const CREAM: Color = Color::Rgb(0xfb, 0xe6, 0xd5);
const DARK: Color = Color::Rgb(0x50, 0x25, 0x17);

/// The pause between two steps of the mascot's rise, shared by every surface
/// that draws it: close enough that the bands read as one motion, far enough
/// that the face can be read on the way up. Four pauses put the whole entrance
/// under half a second.
pub const RISE_STEP: Duration = Duration::from_millis(100);

/// What the mascot is doing in this frame.
///
/// A frame is a pure function of its pose, and a pose comes either from the
/// entrance or from the idle script, so the same drawing can rise, rest and
/// misbehave without any surface keeping state of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pose {
    /// That many bands of the resting drawing have cleared the ledger's edge.
    Rising(u16),
    /// The drawing is up and the corgi is being a dog about it.
    Idle(Idle),
}

/// The idle actions, one drawing each.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Idle {
    /// The resting drawing, [`ART`] itself.
    Rest,
    /// The eyes close to a lid line.
    Blink,
    /// The right ear perks.
    Ear,
    /// The left paw steps.
    Paw,
}

/// The idle script: what the corgi does, in what order, for how long, once it
/// has risen. A blink comes often (dogs blink), the ear and the paw come once
/// a cycle each, and every hold is at least half a second — the pane draws on a
/// quarter-second tick, so a shorter action could fall between two frames and
/// never be seen.
const SCRIPT: [(Duration, Idle); 8] = [
    (Duration::from_millis(1000), Idle::Rest),
    (Duration::from_millis(500), Idle::Blink),
    (Duration::from_millis(1000), Idle::Rest),
    (Duration::from_millis(500), Idle::Ear),
    (Duration::from_millis(1500), Idle::Rest),
    (Duration::from_millis(500), Idle::Blink),
    (Duration::from_millis(500), Idle::Paw),
    (Duration::from_millis(1000), Idle::Rest),
];

/// One full turn of the idle script.
const SCRIPT_PERIOD: Duration = Duration::from_millis(6500);

/// The pose to draw after `elapsed`: the rise first, one band per
/// [`RISE_STEP`], then the idle script around and around. Pure in the clock,
/// so a surface can ask every frame and stay stateless; a dog that has been up
/// for an hour is idling, not rising again.
pub fn pose_after(elapsed: Duration) -> Pose {
    let rise = RISE_STEP.as_millis() * u128::from(ROWS - 1);
    if elapsed.as_millis() < rise {
        return Pose::Rising((1 + elapsed.as_millis() / RISE_STEP.as_millis()) as u16);
    }

    let mut into = (elapsed.as_millis() - rise) % SCRIPT_PERIOD.as_millis();
    for (held, idle) in SCRIPT {
        if into < held.as_millis() {
            return Pose::Idle(idle);
        }
        into -= held.as_millis();
    }
    Pose::Idle(Idle::Rest)
}

/// The columns the drawing needs.
pub const COLUMNS: u16 = 22;

/// The lines the drawing takes.
pub const ROWS: u16 = ART.len() as u16 / 2;

/// The lines the ledger needs at its smallest: a header, a rule, one account, a
/// blank line and the age of the newest snapshot.
const LEDGER_ROWS: u16 = 6;

/// The mascot as the lines a terminal draws, or nothing when the terminal has
/// no room for it.
///
/// The room is the drawing's own width, and the drawing plus a blank line plus
/// the smallest ledger a person can read. A terminal that cannot show all three
/// shows the ledger alone: the numbers are the answer, and the corgi is the
/// signature above them.
pub fn lines(columns: u16, rows: u16) -> Option<Vec<Line<'static>>> {
    lines_at(columns, rows, Pose::Idle(Idle::Rest))
}

/// The mascot in the pose it is in, or nothing for the same reasons [`lines`]
/// has none.
///
/// A rising pose shows the resting drawing's own top bands — the ears before
/// the eyes, the eyes before the paws — resting on the rows just above where
/// the ledger begins. An idle pose shows the whole drawing in that pose.
pub fn lines_at(columns: u16, rows: u16, pose: Pose) -> Option<Vec<Line<'static>>> {
    if rows < ROWS + 1 + LEDGER_ROWS {
        return None;
    }

    banner_at(columns, pose)
}

/// The drawing alone, for a surface that has the room and its own rules about
/// height: the pane measures its popup in cells and pays for the banner itself.
/// Every step of the rise takes the banner's full height, so whatever the pose,
/// the surface below never moves.
pub fn banner_at(columns: u16, pose: Pose) -> Option<Vec<Line<'static>>> {
    if columns < COLUMNS {
        return None;
    }

    let (grid, risen) = match pose {
        Pose::Rising(risen) => (&ART, (risen as usize).min(ROWS as usize)),
        Pose::Idle(Idle::Rest) => (&ART, ROWS as usize),
        Pose::Idle(Idle::Blink) => (&BLINK, ROWS as usize),
        Pose::Idle(Idle::Ear) => (&EAR, ROWS as usize),
        Pose::Idle(Idle::Paw) => (&PAW, ROWS as usize),
    };

    let blank = (0..ROWS as usize - risen).map(|_| Line::raw(""));
    let drawn = (0..risen).map(|band| painted(grid, band));
    Some(blank.chain(drawn).collect())
}

/// One line of the drawing: each cell carries the pixel above it and the pixel
/// below it, which half blocks render as one glyph in two colours.
fn painted(grid: &[&str; 10], band: usize) -> Line<'static> {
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

    fn grids() -> [(&'static str, [&'static str; 10]); 4] {
        [("rest", ART), ("blink", BLINK), ("ear", EAR), ("paw", PAW)]
    }

    #[test]
    fn every_row_of_every_pose_is_as_wide_as_the_mascot_claims() {
        for (name, grid) in grids() {
            for row in grid {
                assert_eq!(
                    row.chars().count(),
                    COLUMNS as usize,
                    "{name}: the row is not the mascot's width: {row:?}"
                );
            }
            assert_eq!(grid.len() as u16 % 2, 0, "{name}: pixels pair into lines");
        }
        assert_eq!(ART.len() as u16 / 2, ROWS);
    }

    /// Every pose is the resting drawing with one body part moved: a pose that
    /// touched rows outside its own would be a different dog.
    #[test]
    fn every_idle_moves_one_part_of_the_resting_drawing() {
        let touched = |grid: [&str; 10], rows: std::ops::Range<usize>| {
            for row in 0..10 {
                let differs = grid[row] != ART[row];
                assert_eq!(
                    differs,
                    rows.contains(&row),
                    "row {row} {} outside its part",
                    if differs { "moved" } else { "stayed" }
                );
            }
        };
        touched(BLINK, 5..6); // the eyes' row alone
        touched(EAR, 0..2); // the left ear's tip
        touched(PAW, 6..10); // the left paw, from lift to toes
    }

    #[test]
    fn the_blink_keeps_a_lid_and_the_nose_keeps_its_ink() {
        // The lid is the row below the eyes going flat above it: the dark the
        // blink keeps has to include the nose, and the face never loses its
        // ink entirely.
        for (name, grid) in grids() {
            let dark = grid
                .iter()
                .flat_map(|row| row.chars())
                .filter(|&c| c == 'd')
                .count();
            assert!(dark >= 3, "{name}: the face keeps its ink");
        }
        assert_eq!(BLINK[5], ART[4], "the blink's face goes flat above the lid");
    }

    #[test]
    fn the_rise_shows_the_drawings_own_top_bands_at_its_full_height() {
        let full = banner_at(COLUMNS, Pose::Idle(Idle::Rest)).expect("room");

        for risen in 0..=ROWS {
            let part = banner_at(COLUMNS, Pose::Rising(risen)).expect("room");
            assert_eq!(
                part.len(),
                ROWS as usize,
                "a rising banner never changes height"
            );

            let gap = ROWS as usize - risen as usize;
            for line in &part[..gap] {
                let drawn: String = line.spans.iter().map(|s| s.content.to_string()).collect();
                assert!(
                    drawn.trim().is_empty(),
                    "only blanks above the rise: {drawn:?}"
                );
            }

            assert_eq!(&part[gap..], &full[..risen as usize], "the risen bands");
        }
    }

    #[test]
    fn a_rise_past_the_top_is_the_drawing_itself() {
        assert_eq!(
            banner_at(COLUMNS, Pose::Rising(ROWS + 3)),
            banner_at(COLUMNS, Pose::Idle(Idle::Rest))
        );
    }

    #[test]
    fn every_pose_takes_the_banners_height_and_only_its_own() {
        let rest = banner_at(COLUMNS, Pose::Idle(Idle::Rest)).expect("room");
        for idle in [Idle::Blink, Idle::Ear, Idle::Paw] {
            let drawn = banner_at(COLUMNS, Pose::Idle(idle)).expect("room");
            assert_eq!(drawn.len(), rest.len(), "{idle:?} keeps the banner height");
            assert_ne!(drawn, rest, "{idle:?} is a pose, not the rest");
        }
    }

    #[test]
    fn the_pose_keeps_the_shared_pace() {
        assert_eq!(
            pose_after(Duration::from_millis(0)),
            Pose::Rising(1),
            "the first band at once"
        );
        assert_eq!(pose_after(Duration::from_millis(99)), Pose::Rising(1));
        assert_eq!(pose_after(Duration::from_millis(100)), Pose::Rising(2));
        assert_eq!(pose_after(Duration::from_millis(399)), Pose::Rising(4));
        assert_eq!(
            pose_after(Duration::from_millis(400)),
            Pose::Idle(Idle::Rest),
            "the top, straight into the script"
        );
    }

    #[test]
    fn the_idle_script_is_what_it_claims_to_be() {
        let sum: Duration = SCRIPT.iter().map(|(held, _)| *held).sum();
        assert_eq!(sum, SCRIPT_PERIOD, "the period is the script's own sum");

        // Every hold is at least half a second: the pane draws on a
        // quarter-second tick, and a shorter action could fall between frames.
        for (held, _) in SCRIPT {
            assert!(
                held >= Duration::from_millis(500),
                "a hold the tick can catch"
            );
        }
    }

    #[test]
    fn the_idle_script_plays_its_actions_and_repeats() {
        let at = |into: Duration| pose_after(Duration::from_millis(400) + into);

        assert_eq!(at(Duration::from_millis(999)), Pose::Idle(Idle::Rest));
        assert_eq!(at(Duration::from_millis(1000)), Pose::Idle(Idle::Blink));
        assert_eq!(at(Duration::from_millis(1499)), Pose::Idle(Idle::Blink));
        assert_eq!(at(Duration::from_millis(2500)), Pose::Idle(Idle::Ear));
        assert_eq!(at(Duration::from_millis(4500)), Pose::Idle(Idle::Blink));
        assert_eq!(at(Duration::from_millis(5000)), Pose::Idle(Idle::Paw));
        assert_eq!(at(Duration::from_millis(5999)), Pose::Idle(Idle::Rest));

        // A dog that has been up for an hour is idling, not rising again.
        let hour = Duration::from_secs(3600);
        assert_eq!(pose_after(hour), pose_after(hour - SCRIPT_PERIOD));
        assert!(
            !matches!(pose_after(hour), Pose::Rising(_)),
            "an hour open is not a second rise"
        );
    }

    #[test]
    fn a_rise_still_needs_the_room_the_drawing_needs() {
        assert!(
            lines_at(COLUMNS - 1, 40, Pose::Rising(1)).is_none(),
            "too narrow"
        );
        assert!(
            lines_at(COLUMNS, ROWS + LEDGER_ROWS, Pose::Rising(1)).is_none(),
            "no room for the ledger below"
        );
        assert!(lines_at(COLUMNS, ROWS + 1 + LEDGER_ROWS, Pose::Rising(1)).is_some());
    }

    #[test]
    fn a_terminal_without_room_gets_no_mascot() {
        assert!(lines(COLUMNS - 1, 40).is_none(), "too narrow");
        assert!(
            lines(COLUMNS, ROWS + LEDGER_ROWS).is_none(),
            "no room for the ledger below"
        );
        assert!(lines(COLUMNS, ROWS + 1 + LEDGER_ROWS).is_some());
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
        let drawn = lines(COLUMNS, ROWS + 1 + LEDGER_ROWS).expect("room");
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
        for (name, grid) in grids() {
            let drawn = banner_at(
                COLUMNS,
                match name {
                    "blink" => Pose::Idle(Idle::Blink),
                    "ear" => Pose::Idle(Idle::Ear),
                    "paw" => Pose::Idle(Idle::Paw),
                    _ => Pose::Idle(Idle::Rest),
                },
            )
            .expect("room");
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
                assert!(width > 0, "{name}: band {band} drew nothing");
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
