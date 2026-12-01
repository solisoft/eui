//! Values and metres LilyPond writes that the engraver refused before
//! (score #1029): the breve and its rest, three tuplets one inside the
//! other, and staves whose bars last otherwise under `\enablePolymeter` —
//! 3/4 against 2/4, the bar lines parting and meeting again.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::arithmetic_side_effects)]

use eui_score::engrave::{bar_rest, head_name, rest_name};
use eui_score::glyphs::glyphs;
use eui_score::parse::{parse, Ev, Kind, BREVE};
use eui_score::{engrave, midi, Engraved, Layout, MidiOptions, WHOLE};

fn eng(src: &str) -> Engraved {
    engrave(src, 900.0 / 8.0, &Layout::default()).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn refusal(src: &str) -> String {
    engrave(src, 900.0 / 8.0, &Layout::default()).err().map(|e| e.message).unwrap_or_else(|| panic!("{src} was engraved"))
}

fn notes_of(src: &str) -> Vec<Ev> {
    parse(src).unwrap_or_else(|e| panic!("{src}: {e}")).staves[0].events.iter().filter(|e| matches!(e.k, Kind::Note | Kind::Rest)).cloned().collect()
}

/// Every note of a Standard MIDI File: (key, on tick, off tick), in time order.
fn played(src: &str) -> Vec<(u8, u32, u32)> {
    let bytes = midi(src, &MidiOptions::default()).unwrap_or_else(|e| panic!("{src}: {e}"));
    let mut out = Vec::new();
    let mut i = 14;
    while i + 8 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]) as usize;
        let track = &bytes[i + 8..i + 8 + len];
        i += 8 + len;
        let (mut at, mut k, mut status) = (0u32, 0usize, 0u8);
        let mut open: Vec<(u8, u32)> = Vec::new();
        while k < track.len() {
            let mut delta = 0u32;
            loop {
                let b = track[k];
                k += 1;
                delta = (delta << 7) | u32::from(b & 0x7f);
                if b & 0x80 == 0 {
                    break;
                }
            }
            at += delta;
            if track[k] & 0x80 != 0 {
                status = track[k];
                k += 1;
            }
            match status & 0xf0 {
                0x80 | 0x90 => {
                    let (key, vel) = (track[k], track[k + 1]);
                    k += 2;
                    if status & 0xf0 == 0x90 && vel > 0 {
                        open.push((key, at));
                    } else if let Some(p) = open.iter().position(|o| o.0 == key) {
                        let (key, on) = open.remove(p);
                        out.push((key, on, at));
                    }
                }
                0xa0 | 0xb0 | 0xe0 => k += 2,
                0xc0 | 0xd0 => k += 1,
                _ => {
                    if status == 0xff {
                        k += 1;
                    }
                    let mut l = 0usize;
                    loop {
                        let b = track[k];
                        k += 1;
                        l = (l << 7) | usize::from(b & 0x7f);
                        if b & 0x80 == 0 {
                            break;
                        }
                    }
                    k += l;
                }
            }
        }
    }
    out.sort_by_key(|n| (n.1, n.0));
    out
}

/// A quarter in a MIDI file's ticks.
const Q: u32 = 6720;

#[test]
fn a_breve_lasts_two_wholes_drawn_in_its_own_head_and_rest() {
    let ev = notes_of(r"{ \time 4/2 c''\breve c''\breve. r\breve c''1 }");
    assert_eq!(ev.iter().map(|e| (e.base, e.dots, e.ticks)).collect::<Vec<_>>(), vec![(BREVE, 0, 2 * WHOLE), (BREVE, 1, 3 * WHOLE), (BREVE, 0, 2 * WHOLE), (1, 0, WHOLE)]);
    assert_eq!(ev[2].k, Kind::Rest);
    // A duration written alone after it is a breve again; and in a chord.
    let ev = notes_of(r"{ \time 4/2 c''\breve d'' <c'' e''>\breve }");
    assert!(ev.iter().all(|e| e.base == BREVE && e.ticks == 2 * WHOLE));
    // Its glyphs, from Emmentaler, in the table.
    assert_eq!((head_name(BREVE), rest_name(BREVE)), ("noteheadDoubleWhole", "restDoubleWhole"));
    for name in ["noteheadDoubleWhole", "restDoubleWhole"] {
        assert!(glyphs().get(name).is_some_and(|g| !g.fill.is_empty()), "{name}");
    }
    // Drawn with no stem, a breve wider than a whole and spaced longer.
    let e = eng(r"{ \time 4/2 c''\breve | c''1 c''1 | r\breve | R\breve }");
    let bars = &e.staves[0];
    let breve = &bars[0].items[0];
    assert_eq!(breve.stem_end, bars[1].items[0].stem_end, "no stem, as a whole's");
    assert!(glyphs()["noteheadDoubleWhole"].advance > glyphs()["noteheadWhole"].advance);
    let room = |b: usize| bars[b].x1 - bars[b].items[0].x;
    assert!(room(0) > bars[1].items[1].x - bars[1].items[0].x, "a breve keeps more room than a whole");
    // A bar of two wholes rests with the breve's rest; a whole's bar with the whole's.
    let rests: Vec<&Ev> = bars[2..].iter().map(|b| &b.items[0]).collect();
    assert!(rests.iter().all(|r| r.whole_bar));
    assert!(rests.iter().all(|r| bar_rest(r) == ("restDoubleWhole", 2.0)), "{:?}", rests.iter().map(|r| bar_rest(r)).collect::<Vec<_>>());
    let e = eng(r"{ R1 }");
    assert_eq!(bar_rest(&e.staves[0][0].items[0]), ("restWhole", 1.0));
    // A note longer than its bar is cut, and a breve spells a piece of two
    // wholes and a half: tied, a breve then a half.
    let e = eng(r"{ \time 3/1 c''2 c''\breve. c''2 }");
    let cut: Vec<(i64, i64)> = e.staves[0][0].items.iter().map(|ev| (ev.base, ev.dots)).collect();
    assert_eq!(cut, vec![(2, 0), (BREVE, 0), (2, 0)]);
    // Played two wholes long.
    assert_eq!(played(r"{ \time 4/2 c'\breve d'1 }"), vec![(60, 0, 8 * Q), (62, 8 * Q, 12 * Q)]);
    // `\partial \breve`, and a breve in a triplet.
    assert!(parse(r"{ \time 4/1 \partial \breve c''\breve | c''\longa }").is_err());
    assert!(parse(r"{ \time 4/1 \partial \breve c''\breve | c''\breve c'' }").is_ok());
    let ev = notes_of(r"{ \time 2/1 \tuplet 3/2 { c''\breve c''1 } }");
    assert_eq!(ev[0].ticks, 2 * WHOLE * 2 / 3);
    // Refused, saying what is drawn: the longa and the maxima, mensural values.
    for (src, what) in [(r"{ c''\longa }", "\\longa"), (r"{ c''\maxima }", "\\maxima")] {
        let why = refusal(src);
        assert!(why.contains(what) && why.contains("\\breve"), "{why}");
    }
    assert!(refusal(r"{ c''3 }").contains("\\breve, 1, 2"));
    // Beyond what the Soli engraver reads: protocol 11.
    assert_eq!((eui_score::protocol(r"{ c''\breve }"), eui_score::protocol(r"{ c''1 }")), (Ok(11), Ok(9)));
}

/// A tuplet's number, its bracket's ends, and its side.
fn places(e: &Engraved) -> Vec<(String, f64, f64, f64, f64, bool)> {
    e.systems[0].lines[0].tuplets.iter().map(|t| (t.label.clone(), t.x0, t.x1, t.ya, t.yb, t.up)).collect()
}

#[test]
fn three_tuplets_nest_each_counted_and_each_bracketed_beyond_the_one_it_holds() {
    let src = r"{ \tuplet 3/2 { \tuplet 3/2 { \tuplet 3/2 { c'8 d' e' } f'4 g' } a'2 b' } }";
    let ev = notes_of(src);
    // Each eighth is two thirds of two thirds of two thirds of one; the bar is whole.
    assert_eq!(ev[0].ticks, WHOLE / 8 * 8 / 27);
    assert_eq!(ev.iter().map(|e| e.ticks).sum::<i64>(), WHOLE);
    let (a, b, c) = (ev[0].tuplet.unwrap(), ev[0].tuplet_outer.unwrap(), ev[0].tuplet_outmost.unwrap());
    assert!(a.id != b.id && b.id != c.id);
    assert_eq!((ev[3].tuplet.unwrap().id, ev[3].tuplet_outer.unwrap().id, ev[3].tuplet_outmost), (b.id, c.id, None), "f' is in the two around");
    assert_eq!((ev[5].tuplet.unwrap().id, ev[5].tuplet_outer), (c.id, None));
    // Three numbers, each tuplet's bracket beyond the one inside it.
    let e = eng(src);
    let p = places(&e);
    assert_eq!(p.len(), 3, "{p:?}");
    let by_width = |mut v: Vec<(String, f64, f64, f64, f64, bool)>| {
        v.sort_by(|x, y| (x.2 - x.1).total_cmp(&(y.2 - y.1)));
        v
    };
    let p = by_width(p);
    assert!(p.iter().all(|t| t.0 == "3" && t.5 == p[0].5), "{p:?}");
    let away = |t: &(String, f64, f64, f64, f64, bool)| if t.5 { -t.3.min(t.4) } else { t.3.max(t.4) };
    assert!(away(&p[1]) >= away(&p[0]) + 1.5 && away(&p[2]) >= away(&p[1]) + 1.5, "stacked: {p:?}");
    // So too where each opens on a note of its own, the inner ones later.
    let p = by_width(places(&eng(r"{ \tuplet 3/2 { e''4 \tuplet 3/2 { d''8 \tuplet 3/2 { c''16 d'' e'' } f''8 } g''4 } r2 }")));
    assert_eq!(p.len(), 3);
    assert!(p.iter().all(|t| t.5 == p[0].5), "{p:?}");
    assert!(away(&p[1]) >= away(&p[0]) + 1.5 && away(&p[2]) >= away(&p[1]) + 1.5, "stacked: {p:?}");
    // Played in their time, the last note ending on the bar's end.
    let notes = played(src);
    assert_eq!(notes.len(), 7);
    assert!(notes.windows(2).all(|w| w[0].1 < w[1].1));
    assert_eq!((notes[1].1, notes[6].2), (996, 4 * Q), "an eighth three deep: 3360 × 8/27, rounded to the file's tick");
    // A tuplet unfolded twice is two tuplets, the ones around it too.
    let e = eng(r"{ \repeat unfold 2 { \tuplet 3/2 { c''8 \tuplet 3/2 { c''16 c'' c'' } c''8 } } r2 }");
    let mut p = places(&e);
    assert_eq!(p.len(), 4, "{p:?}");
    p.sort_by(|x, y| (y.2 - y.1).total_cmp(&(x.2 - x.1)));
    assert!(p[0].2 < p[1].1 || p[1].2 < p[0].1, "the two outer ones apart: {p:?}");
    // Four deep is refused, saying how many nest.
    let why = refusal(r"{ \tuplet 3/2 { \tuplet 3/2 { \tuplet 3/2 { \tuplet 3/2 { c'32 c' c' } c'16 c' } c'8 c' } c'4 c' } }");
    assert!(why.contains("four deep") && why.contains("three"), "{why}");
}

const PARTED: &str = r"\layout { \enablePolymeter }
\new PianoStaff <<
  \new Staff \relative c'' { \time 3/4 c4 d e | f2. | g4 f e | d2. | c4 e g | c2. | b4 a g | c,2. }
  \new Staff \relative c' { \clef bass \time 2/4 c4 g | c4 e | g2 | e4 c | g'4 g | f4 e | d4 b | c2 | c4 g | c2 | e4 d | c2 }
>>";

#[test]
fn staves_whose_bars_last_otherwise_part_their_bar_lines_and_meet_again() {
    let e = engrave(PARTED, 300.0 / 8.0, &Layout::default()).unwrap();
    let lens = |s: usize| e.staves[s].iter().map(|b| b.length / (WHOLE / 4)).collect::<Vec<_>>();
    assert_eq!((lens(0), lens(1)), (vec![3; 8], vec![2; 12]));
    assert!(e.staves[1][0].changes.time || e.staves[1][0].first);
    assert_eq!((e.staves[0][0].time, e.staves[1][0].time), ((3, 4), (2, 4)));
    // A line ends only where both staves have a bar line: every six quarters.
    assert!(e.systems.len() > 1, "narrow enough to break");
    for sys in &e.systems {
        let end = |s: usize| {
            let bars = &e.staves[s];
            let last = &bars[sys.lines[s].bars.end - 1];
            last.tick0 + last.length
        };
        assert_eq!(end(0), end(1));
        assert_eq!(end(0) % (WHOLE / 4 * 6), 0);
    }
    // The shared bar lines join the staves; the others stand alone.
    let lone = |s: usize| e.staves[s].iter().map(|b| b.lone).collect::<Vec<_>>();
    assert_eq!(lone(0), vec![true, false, true, false, true, false, true, false]);
    assert!(!e.staves[1][2].lone && !e.staves[1][5].lone && e.staves[1][0].lone);
    // Notes struck together stand together; each bar line before its note.
    let e = eng(PARTED);
    let x_at = |s: usize, tick: i64| e.staves[s].iter().flat_map(|b| b.items.iter().map(move |ev| (b.tick0 + ev.start, ev.x))).find(|i| i.0 == tick).map(|i| i.1);
    let mut together = 0;
    for q in 0..24 {
        if let (Some(a), Some(b)) = (x_at(0, q * WHOLE / 4), x_at(1, q * WHOLE / 4)) {
            assert!((a - b).abs() < 1e-9, "quarter {q}: {a} {b}");
            together += 1;
        }
    }
    assert_eq!(together, 14);
    // …tightly set too: a line squeezed to the least room its notes keep.
    let tight = engrave(PARTED, 600.0 / 8.0, &Layout::default()).unwrap();
    for bars in e.staves.iter().chain(&tight.staves) {
        for w in bars.windows(2).filter(|w| w[1].x0 > w[0].x0) {
            let last = w[0].items.last().unwrap();
            assert!(last.x + 1.5 < w[0].x1 && w[0].x1 < w[1].x0 && w[1].x0 + 1.0 < w[1].items[0].x, "{} {} {} {}", last.x, w[0].x1, w[1].x0, w[1].items[0].x);
        }
    }
    // Played as written: each staff its own notes, at their times.
    let notes = played(PARTED);
    assert_eq!(notes.len(), 16 + 20);
    assert_eq!(notes.last().unwrap().2, 24 * Q);
    assert!(notes.iter().any(|n| n.1 == 2 * Q && n.2 == 3 * Q && n.0 == 60), "the bass's second bar on the third quarter");
    // A metre changed inside the parted bars is drawn there.
    let e = eng(r"\layout { \enablePolymeter } << \new Staff { \time 3/4 c''2. c''2. } \new Staff { \time 2/4 c'2 \time 1/4 c'4 c'4 \time 2/4 c'2 } >>");
    assert!(e.staves[1][1].changes.time && e.staves[1][1].time == (1, 4));
    assert!(e.staves[1][1].x0 + 1.0 < e.staves[1][1].items[0].x, "room for the 1/4");
    // Staves that end apart: the last column holds what each has left.
    let e = eng(r"\layout { \enablePolymeter } << \new Staff { \time 4/4 c''1 c''2 } \new Staff { \time 5/8 c'8 d' e' f' g' | c'8 d' e' f' g' | c'8 d' e' f' g' } >>");
    let ends: Vec<i64> = e.staves.iter().map(|bars| bars.last().map_or(0, |b| b.tick0 + b.length)).collect();
    assert_eq!(ends[1], 15 * WHOLE / 8);
    assert!(ends[0] >= 6 * WHOLE / 4, "{ends:?}");
    assert_eq!(e.systems[0].lines[1].bars.len(), 3);
    // Refused, saying why: a note sent to the other staff where the bar lines part.
    let why = refusal(r#"\layout { \enablePolymeter } \new PianoStaff << \new Staff = "up" { \time 3/4 c''2. c''2. } \new Staff = "down" { \time 2/4 c'2 \change Staff = "up" c'2 c'2 } >>"#);
    assert!(why.contains("line up") && why.contains("enablePolymeter"), "{why}");
    // Without \enablePolymeter the staves' bars are the score's, as before:
    // two metres that part them are refused.
    let why = refusal(r"<< \new Staff { \time 3/4 c''2. c''2. } \new Staff { \time 2/4 c'2 c'2 c'2 } >>");
    assert!(why.contains("every staff has the same bars"), "{why}");
}
