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

/// A hairpin under the first voice keeps its distance from the second
/// voice's rest: a rest's ink was taken as two spaces round its place
/// whatever its glyph, and a quarter's rest reaches further — the wedge of
/// bar 1 grazed bar 2's rest.
#[test]
fn a_hairpin_clears_the_second_voice_rest() {
    let src = r#"\new Staff << \key f \major \time 4/4
      \new Voice { \voiceOne f'2~ f'8\p e'\< f' a' | c''8 f''\! f''2 e''8 d'' }
      \new Voice { \voiceTwo r4 <f c'>2. | r4 f'2. } >>"#;
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let line = &eng.systems[0].lines[0];
    let wedge = line.dynamics.iter().find(|d| d.text.is_none()).expect("the hairpin");
    let rest = eng.staves[0][1].items.iter().find(|ev| ev.k == eui_score::parse::Kind::Rest).expect("bar 2's rest");
    assert!(rest.x >= wedge.x0 && rest.x <= wedge.x1, "the rest stands under the wedge");
    let name = if rest.base == 4 { "restQuarter" } else { "rest8th" };
    let glyph_bottom = 2.0 + rest.rest_y.unwrap_or(2.0) + eui_score::glyphs::glyph(name).bbox[3];
    // The wedge's upper line where the rest stands: open as far as it has grown there.
    let t = (rest.x - wedge.x0) / (wedge.x1 - wedge.x0);
    let mut open = wedge.from + (wedge.to - wedge.from) * t;
    if wedge.grow == '>' {
        open = 1.0 - open;
    }
    let wedge_top = wedge.y - wedge.open * open;
    // Kept apart by the padding a dynamic keeps from the notes (0.6), not grazing.
    assert!(wedge_top >= glyph_bottom + 0.5, "the wedge's top {wedge_top} grazes the rest's foot {glyph_bottom}");
}

/// Two voices on one note share its head, as LilyPond's note collision
/// merges them — bar 4's two middle Cs were drawn side by side. Heads
/// unlike (a half against a quarter) or dotted unlike still stand apart.
#[test]
fn a_unison_of_two_voices_shares_its_head() {
    let x_of = |src: &str| {
        let eng = engrave(src, 120.0, &Layout::default()).unwrap();
        let items = &eng.staves[0][0].items;
        let one = items.iter().find(|ev| ev.voice == Some(1) && ev.k == eui_score::parse::Kind::Note).unwrap();
        let two = items.iter().find(|ev| ev.voice == Some(2) && ev.k == eui_score::parse::Kind::Note).unwrap();
        (one.x, two.x)
    };
    let (one, two) = x_of(r"\new Staff << { \voiceOne c'4 d' e' f' } \\ { \voiceTwo c'4 b a g } >>");
    assert!((one - two).abs() < 1e-6, "the unison's heads stand apart: {one} and {two}");
    let (one, two) = x_of(r"\new Staff << { \voiceOne c'2 d' } \\ { \voiceTwo c'4 b a g } >>");
    assert!(one > two + 0.5, "a half and a quarter share a head: {one} and {two}");
    let (one, two) = x_of(r"\new Staff << { \voiceOne c'4. d'8 e'2 } \\ { \voiceTwo c'4 b a g } >>");
    assert!(one > two + 0.5, "a dotted and an undotted note share a head: {one} and {two}");
}

/// A hairpin over the staff (`\dynamicUp`) goes over the phrase's slur, as
/// one under the staff goes under it — it was drawn through the slur.
#[test]
fn a_hairpin_over_the_staff_clears_the_slur() {
    let src = r"{ \key f \major \time 4/4 \dynamicUp f'8\p( e'\< f' a' c'' f''\! f''4) }";
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let line = &eng.systems[0].lines[0];
    let wedge = line.dynamics.iter().find(|d| d.text.is_none()).expect("the hairpin");
    assert!(wedge.y < 0.0, "the hairpin is over the staff");
    let mut seen = false;
    for curve in &line.curves {
        if let Some((high, _)) = eui_score::marks::curve_span(curve, wedge.x0, wedge.x1) {
            assert!(wedge.y + wedge.open <= high, "the hairpin's foot {} runs into the slur at {high}", wedge.y + wedge.open);
            seen = true;
        }
    }
    assert!(seen, "the slur passes under the hairpin");
}
