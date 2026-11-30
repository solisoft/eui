//! What Schumann's Träumerei (Kinderszenen, Op. 15 No. 7) showed wrong,
//! each held on a few bars of its own (score #1071).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use eui_score::{engrave, Layout};

/// A pickup's rest is the rest written: `r4` before the first bar line is a
/// quarter's rest, not the whole bar's rest a full bar of silence gets.
#[test]
fn a_rest_in_a_pickup_keeps_its_value() {
    let src = r#"\new PianoStaff << \new Staff { \time 4/4 \partial 4 c'4 | f'1 }
      \new Staff { \clef bass \time 4/4 \partial 4 r4 | f,1 } >>"#;
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let pickup = &eng.staves[1][0];
    assert_eq!(pickup.items.len(), 1);
    assert!(!pickup.items[0].whole_bar, "the pickup's quarter rest was drawn as a whole bar's rest");
    // A full bar of rest is still the bar's rest.
    let full = engrave(r"{ \time 4/4 c'1 | r1 }", 120.0, &Layout::default()).unwrap();
    assert!(full.staves[0][1].items[0].whole_bar);
}
