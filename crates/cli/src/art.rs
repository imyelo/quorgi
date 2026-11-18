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

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

/// The drawing, two pixel rows per line.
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

const RUST: Color = Color::Rgb(0xb6, 0x41, 0x19);
const COAT: Color = Color::Rgb(0xfc, 0x80, 0x3b);
const CREAM: Color = Color::Rgb(0xfb, 0xe6, 0xd5);
const DARK: Color = Color::Rgb(0x50, 0x25, 0x17);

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
    if rows < ROWS + 1 + LEDGER_ROWS {
        return None;
    }

    banner(columns)
}

/// The drawing alone, for a surface that has the room and its own rules about
/// height: the pane measures its popup in cells and pays for the banner itself.
pub fn banner(columns: u16) -> Option<Vec<Line<'static>>> {
    if columns < COLUMNS {
        return None;
    }

    Some((0..ROWS as usize).map(painted).collect())
}

/// One line of the drawing: each cell carries the pixel above it and the pixel
/// below it, which half blocks render as one glyph in two colours.
fn painted(band: usize) -> Line<'static> {
    let above = ART[band * 2];
    let below = ART[band * 2 + 1];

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

    #[test]
    fn every_row_is_as_wide_as_the_mascot_claims() {
        for row in ART {
            assert_eq!(
                row.chars().count(),
                COLUMNS as usize,
                "the row is not the mascot's width: {row:?}"
            );
        }
        assert_eq!(ART.len() as u16 % 2, 0, "pixels pair into lines");
    }

    #[test]
    fn the_mascot_takes_the_rows_it_claims() {
        assert_eq!(ART.len() as u16 / 2, ROWS);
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
    fn the_lines_decode_back_into_the_grid_they_came_from() {
        let drawn = lines(COLUMNS, ROWS + 1 + LEDGER_ROWS).expect("room");
        assert_eq!(drawn.len(), ROWS as usize);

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

            // Trailing gaps draw no cell, so the decoded rows are a prefix of the
            // grid's own: every visible half block has to agree with the pixel it
            // came from, in the character and in the colour.
            let width = top.chars().count();
            assert!(
                width <= COLUMNS as usize,
                "band {band} is wider than the mascot: {width}"
            );
            assert!(width > 0, "band {band} drew nothing");
            assert_eq!(top, ART[band * 2][..width], "the pixel row above");
            assert_eq!(bottom, ART[band * 2 + 1][..width], "the pixel row below");
        }
    }
}
