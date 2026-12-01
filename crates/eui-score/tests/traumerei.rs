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

/// Words over the staff go over a long slur's arch under them: only the
/// curve's ends and control points were looked at, so "ritard." in the
/// middle of a phrase's slur was drawn through it (bar 16).
#[test]
fn words_over_the_staff_clear_a_long_slur() {
    let src = r#"{ \time 4/4 d''8( a'' d'' e'' f''4. e''8 | d''4. a'8 a'4^"ritard." g'4) }"#;
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let line = &eng.systems[0].lines[0];
    let words = line.texts.iter().find(|t| t.text == "ritard.").expect("the words");
    let mut seen = false;
    for curve in &line.curves {
        if let Some((high, _)) = eui_score::marks::curve_span(curve, words.x0, words.x1) {
            assert!(words.bottom <= high, "\"ritard.\" reaches {} under the slur's top {high}", words.bottom);
            seen = true;
        }
    }
    assert!(seen, "the slur passes under the words");
}

/// Grace notes stand before the whole column, other voices' rests and
/// accidentals included, as LilyPond spaces them: bar 17's acciaccatura
/// touched the second voice's rest.
#[test]
fn a_grace_note_stands_clear_of_another_voice_rest() {
    let src = r"\new Staff << \key f \major \time 4/4
      \new Voice { \voiceOne \acciaccatura c'8 f'2 g'2 }
      \new Voice { \voiceTwo r4 <f c'>2. } >>";
    let gap = |src: &str| {
        let eng = engrave(src, 120.0, &Layout::default()).unwrap();
        let items = &eng.staves[0][0].items;
        let note = items.iter().find(|ev| !ev.graces.is_empty()).unwrap();
        let rest = items.iter().find(|ev| ev.k == eui_score::parse::Kind::Rest).unwrap();
        let grace = &note.graces[0];
        // The grace's head (and its slash and flag, a head wide past it) against the rest's start.
        rest.x - (note.x + grace.x + 2.0 * grace.head_w.unwrap_or(0.9))
    };
    assert!(gap(src) >= 0.4, "the grace note runs into the rest: {}", gap(src));
}

/// Where two voices a step apart make the first stand a head to the right,
/// its accidentals stay left of the whole column — moved with its head, a
/// natural stood on the second voice's head (bar 16, the bass's C natural).
#[test]
fn a_shifted_voice_keeps_its_accidental_left_of_the_column() {
    let src = r"\new Staff << \clef bass \key f \major \time 4/4
      \new Voice { \voiceOne cis'4 d' c'8 r8 r4 }
      \new Voice { \voiceTwo a4 a bes8 c r4 } >>";
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let items = &eng.staves[0][0].items;
    let natural = items.iter().find(|ev| ev.heads.iter().any(|h| h.acc == Some(0))).expect("the C natural");
    assert!(natural.shift.is_some(), "the C stands a head to the right of the B flat");
    let flat = items.iter().find(|ev| ev.voice == Some(2) && (ev.x - (natural.x - natural.shift.unwrap())).abs() < 1e-6).expect("the B flat under it");
    let acc_x = natural.x + natural.heads.iter().find(|h| h.acc == Some(0)).unwrap().acc_x.unwrap();
    let sign_w = eui_score::glyphs::glyph("accidentalNatural").advance;
    assert!(acc_x + sign_w <= flat.x + 0.01, "the natural ({acc_x}..{}) stands on the B flat's head at {}", acc_x + sign_w, flat.x);
}

/// In a system of several staves, a voice standing a head to the right
/// takes its room from where it stands, and the column after it waits for
/// its flag: the shared columns counted the note's room from the column,
/// and only when the bar's next item, of any voice, came after it — bar
/// 16's shifted C eighth ran into the rest after it.
#[test]
fn a_shifted_eighth_flag_clears_what_follows_in_a_piano_staff() {
    let src = r"\new PianoStaff <<
      \new Staff { \time 4/4 c''1 }
      \new Staff << \clef bass \time 4/4
        \new Voice { \voiceOne cis'4 d' c'8 r8 r4 }
        \new Voice { \voiceTwo a4 a bes8 c r4 } >> >>";
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let items = &eng.staves[1][0].items;
    let c = items.iter().find(|ev| ev.shift.is_some() && ev.base == 8).expect("the shifted C eighth");
    let next = items.iter().filter(|ev| ev.start > c.start).map(|ev| ev.x).fold(f64::INFINITY, f64::min);
    assert!(c.x + c.right <= next, "the C's flag reaches {} past the next column at {next}", c.x + c.right);
}

/// A third voice, standing a head to the right of the first two, keeps its
/// accidentals left of the whole column too: the F sharp come down from the
/// upper staff (bars 10 and 14) had its sharp on the bass's D half note.
#[test]
fn a_third_voice_keeps_its_accidental_left_of_the_column() {
    let src = r"\new Staff << \clef bass \key f \major \time 4/4
      \new Voice { \voiceOne r4 d'2. }
      \new Voice { \voiceTwo c4 d2. }
      \new Voice { \voiceThree s4 fis8 a s2 } >>";
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let items = &eng.staves[0][0].items;
    let fis = items.iter().find(|ev| ev.heads.iter().any(|h| h.acc == Some(1))).expect("the F sharp");
    assert!(fis.shift.is_some_and(|s| s > 0.0), "the third voice stands to the right");
    let d = items.iter().find(|ev| ev.voice == Some(2) && ev.start == fis.start).expect("the D under it");
    let acc_x = fis.x + fis.heads.iter().find(|h| h.acc == Some(1)).unwrap().acc_x.unwrap();
    let sign_w = eui_score::glyphs::glyph("accidentalSharp").advance;
    assert!(acc_x + sign_w <= d.x + 0.01, "the sharp ({acc_x}..{}) stands on the D's head at {}", acc_x + sign_w, d.x);
}

/// A slur from one staff down to the other keeps the side written for it —
/// `\slurDown` in bar 15 set it under its notes, and it was drawn over
/// them, high over the staff, then down through it.
#[test]
fn a_slur_across_the_staves_keeps_its_written_side() {
    let src = r#"\new PianoStaff <<
      \new Staff = "up" { \time 4/4 \slurDown \stemDown f'8( g' a' bes' \change Staff = "down" d'2) }
      \new Staff = "down" { \clef bass \time 4/4 s1 } >>"#;
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let sys = &eng.systems[0];
    let slur = sys.cross.iter().find(|c| c.len() > 8).expect("the slur across the staves");
    // Its highest point: under the slurred notes' heads (F4 is the upper staff's bottom space, y 3.5).
    let mut top = f64::INFINITY;
    let mut i = 0;
    while i < slur.len() {
        let n = match slur[i] as i64 {
            0 | 1 => 2,
            3 => 6,
            _ => 0,
        };
        for k in (0..n).step_by(2) {
            top = top.min(slur[i + 2 + k]);
        }
        i += 1 + n as usize;
        if n == 0 {
            break;
        }
    }
    assert!(top > sys.offsets[0] + 3.5, "the slur reaches {top}, over the F at {}", sys.offsets[0] + 3.5);
}

/// The highest point of a drawn path: its commands are a move or a line
/// (one point) or a cubic (three).
fn top_of(path: &[f64]) -> f64 {
    let mut top = f64::INFINITY;
    let mut i = 0;
    while i < path.len() {
        let n = match path[i] as i64 {
            0 | 1 => 2,
            3 => 6,
            _ => 0,
        };
        if n == 0 {
            break;
        }
        for k in (0..n).step_by(2) {
            top = top.min(path[i + 2 + k]);
        }
        i += 1 + n;
    }
    top
}

/// Bars 11–12: an inner voice goes down from the upper staff to the bass
/// under a `\slurUp` still in force from bar 10. Over its notes the slur
/// climbed into the upper staff, through the melody, and fell across it;
/// a side set by a switch yields to the other when that one runs through
/// fewer notes of other voices, and the slur goes under, between the
/// staves. A side written on the slur's own note (`^(`) is kept.
#[test]
fn a_slur_down_to_the_bass_leaves_a_switch_side_that_runs_through_the_melody() {
    let src = |open: &str| {
        format!(
            r#"\new PianoStaff <<
      \new Staff = "up" << \time 4/4
        \new Voice {{ \voiceOne bes'8 d'' g' a' bes'4. a'8 | g'4. d'8 ~ d'4 r8 f'8 }}
        \new Voice {{ \voiceThree \slurUp \stemDown s4. ees'8{open} d' g' bes c' | \change Staff = "down" \stemUp bes8 d' g ) a ~ a g g, a, }} >>
      \new Staff = "down" {{ \clef bass \time 4/4 g,4. <c, fis,>8 <d, g,>4. ees,8 | d,4. d,8 ~ d,8 g,8 g,,8 a,,8 }} >>"#
        )
    };
    let top = |open: &str| {
        let eng = engrave(&src(open), 120.0, &Layout::default()).unwrap();
        let sys = &eng.systems[0];
        let slur = sys.cross.iter().filter(|c| c.len() > 8).map(|c| top_of(c)).fold(f64::INFINITY, f64::min);
        (slur, sys.offsets[0] + 4.0)
    };
    let (slur, bottom_line) = top("(");
    assert!(slur > bottom_line, "the slur reaches {slur}, into the upper staff (its bottom line at {bottom_line})");
    let (slur, bottom_line) = top("^(");
    assert!(slur < bottom_line, "a slur written over (^() went under: its top at {slur}");
}

/// Bars 15–16 written with no side for the slur that takes the inner voice
/// down to the bass: over its notes it had to arch far over the system to
/// go round them, then fall to the bass. A side left to the notes yields to
/// the other when that one arches far less, and the slur goes under.
#[test]
fn a_slur_down_to_the_bass_with_no_side_does_not_arch_over_the_system() {
    let src = r#"\new PianoStaff <<
      \new Staff = "up" << \key f \major \time 4/4
        \new Voice { \voiceOne f''8 a'' d'' e'' f''4. e''8 | d''4. a'8 ~ a'4 g' }
        \new Voice { \voiceTwo d''4. s8 s2 | s4. g'8 f'4 e' }
        \new Voice { \voiceThree s4. bes'8( a' d'') f'( g' | f' a' \change Staff = "down" d') <cis' e'> s4 s8 s8 } >>
      \new Staff = "down" { \clef bass \key f \major \time 4/4 d4. <g, cis>8 <a, d>4. bes,8 | a,2 ~ a,8 bes, ~ bes, c, } >>"#;
    let eng = engrave(src, 120.0, &Layout::default()).unwrap();
    let sys = &eng.systems[0];
    let top = sys.cross.iter().filter(|c| c.len() > 8).map(|c| top_of(c)).fold(f64::INFINITY, f64::min);
    assert!(top > sys.offsets[0], "the slur arches to {top}, over the upper staff's top line at {}", sys.offsets[0]);
}

/// Bar 15 written with no side for its slurs: the inner voice, slurred over
/// its notes as a third voice is, cut through the melody's long slur. Two
/// voices' slurs are kept apart: the short one, whose side no one set, goes
/// under its notes; the melody's stays over. A side that is set stays.
#[test]
fn an_inner_voice_slur_does_not_cross_the_melody_slur() {
    let src = |inner: &str| {
        format!(
            r#"\new Staff << \key f \major \time 4/4
        \new Voice {{ \voiceOne f''8 bes'' bes''2( a''8 g'' | f''8 a'' d'' e'' f''4. e''8 | d''4. a'8 ~ a'4 g') }}
        \new Voice {{ \voiceTwo f''4 e''2 e''4 | d''4. s8 s2 | s4. g'8 f'4 e' }}
        \new Voice {{ \voiceThree s1 | s4. bes'8{inner} a' d'') f'( g' | f' a' d') s8 s2 }} >>"#
        )
    };
    let slurs = |inner: &str| -> Vec<(f64, bool)> {
        let eng = engrave(&src(inner), 120.0, &Layout::default()).unwrap();
        let line = &eng.systems[0].lines[0];
        line.curve_places.iter().filter(|c| c.kind == eui_score::marks::CurveKind::Slur).map(|c| (c.points[3].0 - c.points[0].0, c.up)).collect()
    };
    let drawn = slurs("(");
    assert_eq!(drawn.len(), 3);
    let long = drawn.iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    assert!(long.1, "the melody's slur left its side");
    assert_eq!(drawn.iter().filter(|s| !s.1).count(), 2, "an inner voice's slur stayed over its notes, through the melody's: {drawn:?}");
    let set = slurs("^(");
    assert!(set.iter().filter(|s| s.1).count() >= 2, "a slur written over (^() went under: {set:?}");
}

/// A note's voice, its place and how far it stands aside.
type Placed = (u8, f64, f64);

/// Bar 12: the inner voice, a third voice gone down into the bass staff,
/// plays the bass's own notes. With no first voice beside it, it meets the
/// second as a first voice would: they share each unison head, as
/// LilyPond's note collision merges them; it stood a head to the right of
/// the bass on the same notes. Beside a first voice, a third still stands
/// to its right.
#[test]
fn a_third_voice_shares_a_unison_with_the_second_when_no_first_sounds() {
    let xs = |src: &str| -> Vec<Placed> {
        let eng = engrave(src, 120.0, &Layout::default()).unwrap();
        eng.staves[0][0].items.iter().filter(|e| e.k == eui_score::parse::Kind::Note).map(|e| (e.voice.unwrap_or(1), e.x, e.shift.unwrap_or(0.0))).collect()
    };
    let shared = xs(r#"\new Staff << \clef bass \time 2/4
      \new Voice { \voiceOne s2 }
      \new Voice { \voiceThree g8 g, a, a, }
      \new Voice { \voiceTwo g8 g, a, a, } >>"#);
    let threes: Vec<&Placed> = shared.iter().filter(|n| n.0 == 3).collect();
    let twos: Vec<&Placed> = shared.iter().filter(|n| n.0 == 2).collect();
    assert_eq!((threes.len(), twos.len()), (4, 4));
    for k in 0..4 {
        let (three, two) = (threes[k], twos[k]);
        assert!((three.1 + three.2 - two.1 - two.2).abs() < 1e-6, "unison {k}: the third voice stands {} off the second", three.1 + three.2 - two.1 - two.2);
    }
    let beside = xs(r#"\new Staff << \clef bass \time 2/4
      \new Voice { \voiceOne c'4 c' }
      \new Voice { \voiceThree g4 g }
      \new Voice { \voiceTwo e4 e } >>"#);
    let three = beside.iter().find(|n| n.0 == 3).unwrap();
    assert!(three.2 > 0.0, "beside a first voice, a third stands to its right");
}

/// Two voices' ties that face each other keep apart: the upper voice's tie
/// over a low F and the lower voice's under the C just above it arched a
/// space each into a gap of a space and a third, and crossed (bar 1's bass,
/// score #1115). A long tie alone still arches its full height.
#[test]
fn ties_of_two_voices_facing_each_other_keep_apart() {
    // The middle of a curve: where its middle line is farthest out.
    let apex = |p: &[(f64, f64); 4]| (p[0].1 + 3.0 * p[1].1 + 3.0 * p[2].1 + p[3].1) / 8.0;
    let ties = |src: &str| {
        let eng = engrave(src, 120.0, &Layout::default()).unwrap();
        let line = &eng.systems[0].lines[1.min(eng.systems[0].lines.len() - 1)];
        line.curve_places.iter().filter(|c| c.kind == eui_score::marks::CurveKind::Tie).map(|c| (c.up, c.points)).collect::<Vec<_>>()
    };
    let both = ties(
        r#"\new PianoStaff << \new Staff { \time 4/4 f'1 | f'1 }
          \new Staff << \clef bass \time 4/4
            \new Voice { \voiceOne f,1 ~ | f,4 d'2 c'8 bes }
            \new Voice { \voiceTwo f,4 <c a>2. ~ | <c a>4 f2. } >> >>"#,
    );
    let (_, over) = both.iter().find(|(up, _)| *up).expect("the F's tie, over it");
    let under = both.iter().filter(|(up, _)| !*up).map(|(_, p)| p).max_by(|a, b| apex(a).total_cmp(&apex(b))).expect("the C's tie, under it");
    // Middle lines apart by more than the two curves' thickness (0.2 each at the middle).
    let gap = apex(over) - apex(under);
    assert!(gap > 0.2 + 0.2, "the facing ties touch or cross: {gap} between their middle lines");
    let alone = ties(r#"\new PianoStaff << \new Staff { \time 4/4 f'1 | f'1 } \new Staff { \clef bass \time 4/4 f,1 ~ | f,4 r2. } >>"#);
    let (_, p) = alone.first().expect("the tie");
    let rise = (p[0].1 + p[3].1) / 2.0 - apex(p);
    assert!(rise.abs() > 0.7, "a long tie alone lost its height: {rise}");
}
