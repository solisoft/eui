//! A group's brace or bracket joins its staves, not the chord names,
//! figures or fret boards written inside it (score #1132): LilyPond's
//! delimiter spans the staves' lines, and a line of chord names has none.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use eui_score::{engrave, paths, Layout, Path};

/// A path's ink as `[x0, y0, x1, y1]`: an outline's points read command
/// by command (0 move and 1 line: a point; 3 curve: three; 4 close).
fn ink(p: &Path) -> [f64; 4] {
    match p {
        Path::Rect(r) => [r[0], r[1], r[0] + r[2], r[1] + r[3]],
        Path::Fill(cmds) => {
            let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
            let mut k = 0;
            while k < cmds.len() {
                let n = match cmds[k] as i64 {
                    0 | 1 => 1,
                    3 => 3,
                    _ => 0,
                };
                for j in 0..n {
                    let (x, y) = (cmds[k + 1 + 2 * j], cmds[k + 2 + 2 * j]);
                    b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
                }
                k += 1 + 2 * n;
            }
            b
        }
    }
}

/// The brace or the bracket: the ink at the system's far left, `[top, bottom]`.
fn delimiter(src: &str) -> [f64; 2] {
    let eng = engrave(src, 900.0 / 8.0, &Layout::default()).unwrap();
    let (drawn, _) = paths(&eng, 8.0, 0).unwrap();
    let boxes: Vec<[f64; 4]> = drawn.iter().map(ink).collect();
    let far = boxes.iter().map(|b| b[0]).fold(f64::INFINITY, f64::min);
    let mut span = [f64::INFINITY, f64::NEG_INFINITY];
    for b in boxes.iter().filter(|b| b[2] < far + 2.0 * 8.0) {
        span = [span[0].min(b[1]), span[1].max(b[3])];
    }
    span
}

#[test]
fn a_brace_joins_the_staves_not_the_chord_names_inside_its_group() {
    let inside = r"\new PianoStaff << \new ChordNames \chordmode { a1:m7 | c1 }
      \new Staff { f'1 | c''1 } \new Staff { \clef bass f,1 | c1 } >>";
    let outside = r"<< \new ChordNames \chordmode { a1:m7 | c1 }
      \new PianoStaff << \new Staff { f'1 | c''1 } \new Staff { \clef bass f,1 | c1 } >> >>";
    let (a, b) = (delimiter(inside), delimiter(outside));
    assert!(a[0].is_finite(), "a brace is drawn");
    assert!((a[0] - b[0]).abs() < 0.5 && (a[1] - b[1]).abs() < 0.5, "the brace reaches the chord names: {a:?} against {b:?}");
}

#[test]
fn a_bracket_leaves_out_the_figured_bass_under_its_last_staff() {
    let inside = r"\new StaffGroup << \new Staff { c''1 } \new Staff { \clef bass c1 } \new FiguredBass \figuremode { <6>1 } >>";
    let outside = r"<< \new StaffGroup << \new Staff { c''1 } \new Staff { \clef bass c1 } >> \new FiguredBass \figuremode { <6>1 } >>";
    let (a, b) = (delimiter(inside), delimiter(outside));
    assert!((a[1] - b[1]).abs() < 0.5, "the bracket reaches the figures: {a:?} against {b:?}");
}
