//! Articulations played as a musician plays them (score #1027): each note's
//! length and how hard it is struck, in the MIDI, for a tenuto, a staccato,
//! a staccatissimo, a portato, an accent, a marcato, a sudden dynamic, a
//! breath and a caesura, a glissando and a tremolo — and a note with none
//! played as it always was.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::arithmetic_side_effects)]

use eui_score::{midi, MidiOptions};

/// Every note of a Standard MIDI File: (key, on tick, off tick, velocity), in time order.
fn notes(bytes: &[u8]) -> (u16, Vec<(u8, u32, u32, u8)>) {
    let division = u16::from_be_bytes([bytes[12], bytes[13]]);
    let mut out = Vec::new();
    let mut i = 14;
    while i + 8 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]) as usize;
        let track = &bytes[i + 8..i + 8 + len];
        i += 8 + len;
        let (mut at, mut k, mut status) = (0u32, 0usize, 0u8);
        let mut open: Vec<(u8, u32, u8)> = Vec::new();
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
                        open.push((key, at, vel));
                    } else if let Some(p) = open.iter().position(|o| o.0 == key) {
                        let (key, on, vel) = open.remove(p);
                        out.push((key, on, at, vel));
                    }
                }
                0xa0 | 0xb0 | 0xe0 => k += 2,
                0xc0 | 0xd0 => k += 1,
                _ => {
                    // Meta (FF type len) or SysEx (F0 len).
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
    (division, out)
}

/// (quarter's ticks, every note).
fn played(src: &str) -> (u32, Vec<(u8, u32, u32, u8)>) {
    let (division, all) = notes(&midi(src, &MidiOptions::default()).unwrap());
    (u32::from(division), all)
}

/// The first note's (length, velocity) in a bar of `mf` quarters where the
/// second carries `marks`: the one after it, too, to see it left alone.
fn second(marks: &str) -> ((u32, u8), (u32, u8)) {
    let (_, all) = played(&format!(r"{{ c''4\mf c''4{marks} c''4 r4 }}"));
    assert_eq!(all.len(), 3, "{marks}: {all:?}");
    ((all[1].2 - all[1].1, all[1].3), (all[2].2 - all[2].1, all[2].3))
}

const MF: u8 = 89;

#[test]
fn a_note_with_no_articulation_is_played_as_before() {
    let (q, all) = played(r"{ c''4\mf d''4 <c' e'>2 }");
    assert_eq!(all, vec![(72, 0, q, MF), (74, q, 2 * q, MF), (60, 2 * q, 4 * q, MF), (64, 2 * q, 4 * q, MF)]);
    // No dynamic written: MIDI's 90, every note its whole value.
    let (q, plain) = played(r"{ c''8 d'' e''4 }");
    assert_eq!(plain, vec![(72, 0, q / 2, 90), (74, q / 2, q, 90), (76, q, 2 * q, 90)]);
}

#[test]
fn a_tenuto_is_held_its_whole_value_with_a_little_weight() {
    let q = played("{ c''4 }").0;
    let (tenuto, after) = second("--");
    assert_eq!(tenuto, (q, MF + 8));
    assert_eq!(after, (q, MF), "the next note as it was");
    assert_eq!(second(r"\tenuto").0, (q, MF + 8));
}

#[test]
fn staccato_staccatissimo_and_portato_take_their_part_of_the_note() {
    let q = played("{ c''4 }").0;
    assert_eq!(second("-.").0, (q / 2, MF), "staccato: half");
    assert_eq!(second("-!").0, (q / 4, MF + 6), "staccatissimo: a quarter, a little harder");
    assert_eq!(second("-_").0, (3 * q / 4, MF), "portato: three quarters");
    // A tenuto and a staccato together are a portato, with the tenuto's weight.
    assert_eq!(second("-- -.").0, (3 * q / 4, MF + 8));
    assert_eq!(second("-.--").0, (3 * q / 4, MF + 8));
    for marks in ["-.", "-!", "-_"] {
        assert_eq!(second(marks).1, (q, MF), "{marks}: the next note as it was");
    }
}

#[test]
fn an_accent_is_harder_and_a_marcato_harder_and_detached() {
    let q = played("{ c''4 }").0;
    assert_eq!(second("->").0, (q, MF + 20));
    assert_eq!(second("-^").0, (3 * q / 4, MF + 30));
    // A marcato held on (a tenuto) keeps its whole value.
    assert_eq!(second("-^--").0, (q, MF + 38));
    // Struck no harder than MIDI allows.
    let (_, ff) = played(r"{ c''4\fff-^ }");
    assert_eq!(ff[0].3, 127);
}

#[test]
fn a_sforzando_strikes_its_note_only() {
    // In mf: sfz's own level, louder than mf by more than an accent.
    let (_, all) = played(r"{ c''4\mf d''\sfz e'' f''\fz }");
    assert_eq!(all.iter().map(|n| n.3).collect::<Vec<_>>(), vec![MF, 114, MF, 114]);
    // In ff, still above the music: ff and an accent.
    let (_, loud) = played(r"{ c''4\ff d''\sfz e'' }");
    assert_eq!(loud.iter().map(|n| n.3).collect::<Vec<_>>(), vec![114, 127, 114]);
    // An accent on it adds to it.
    let (_, accented) = played(r"{ c''4\p d''\sf-> e'' }");
    assert_eq!(accented.iter().map(|n| n.3).collect::<Vec<_>>(), vec![64, 127, 64]);
}

#[test]
fn forte_piano_strikes_loud_then_goes_on_soft() {
    let (_, fp) = played(r"{ c''4\mf d''\fp e'' f'' }");
    assert_eq!(fp.iter().map(|n| n.3).collect::<Vec<_>>(), vec![MF, 102, 64, 64]);
    let (_, sfp) = played(r"{ c''4\mf d''\sfp e'' }");
    assert_eq!(sfp.iter().map(|n| n.3).collect::<Vec<_>>(), vec![MF, 114, 64]);
    // A level written is kept, as before.
    let (_, f) = played(r"{ c''4\mf d''\f e'' }");
    assert_eq!(f.iter().map(|n| n.3).collect::<Vec<_>>(), vec![MF, 102, 102]);
}

#[test]
fn a_breath_takes_its_time_from_the_note_before_it() {
    let (q, all) = played(r"{ c''4\breathe d''4 r2 | e''1\breathe | f''4 }");
    // A quarter gives a quarter of itself; a whole note an eighth.
    assert_eq!((all[0].1, all[0].2), (0, 3 * q / 4));
    assert_eq!((all[1].1, all[1].2), (q, 2 * q), "the next note on time");
    assert_eq!((all[2].1, all[2].2), (4 * q, 8 * q - q / 2));
    assert_eq!(all[3].1, 8 * q);
    // A caesura half the note, a quarter at most.
    let (q, caesura) = played(r"{ c''4\caesura d''4 r2 | e''1\caesura | f''4 }");
    assert_eq!(caesura[0].2, q / 2);
    assert_eq!(caesura[2].2, 8 * q - q);
    assert_eq!(caesura[1].1, q);
}

#[test]
fn a_breath_lets_go_of_a_tie() {
    let (q, all) = played(r"{ c''2~ c''4\breathe c''4 }");
    // The tie holds the note on; the breath ends it before the last.
    assert_eq!(all.iter().map(|n| (n.1, n.2)).collect::<Vec<_>>(), vec![(0, 3 * q - q / 4), (3 * q, 4 * q)]);
}

#[test]
fn a_glissando_slides_through_every_key_to_the_next_note() {
    let (q, all) = played(r"{ c''2\glissando g''2 }");
    let keys: Vec<u8> = all.iter().map(|n| n.0).collect();
    assert_eq!(keys, vec![72, 73, 74, 75, 76, 77, 78, 79]);
    assert_eq!((all[0].1, all[0].2), (0, q), "the note held for half of it");
    // The six between share the second half, one after the other.
    for (k, n) in all[1..7].iter().enumerate() {
        assert_eq!(n.1, q + k as u32 * q / 6, "{k}");
        assert!(n.2 <= q + (k as u32 + 1) * q / 6 + 1);
        assert!(n.3 < all[0].3, "a little softer");
    }
    assert_eq!((all[7].1, all[7].2), (2 * q, 4 * q), "the next note on time");
    // Downward, and across a bar line.
    let (_, down) = played(r"{ \time 2/4 r4 e''4\glissando | c''4 r4 }");
    assert_eq!(down.iter().map(|n| n.0).collect::<Vec<_>>(), vec![76, 75, 74, 73, 72]);
}

#[test]
fn a_glissando_to_its_own_key_or_to_nothing_is_the_note_held() {
    let (q, same) = played(r"{ c''2\glissando c''2 }");
    assert_eq!(same.iter().map(|n| (n.0, n.1, n.2)).collect::<Vec<_>>(), vec![(72, 0, 2 * q), (72, 2 * q, 4 * q)]);
    let (q, last) = played(r"{ c''2\glissando r2 }");
    assert_eq!(last.iter().map(|n| (n.0, n.1, n.2)).collect::<Vec<_>>(), vec![(72, 0, 2 * q)]);
}

#[test]
fn a_glissando_stays_in_its_voice() {
    // The upper voice slides to its own next note, e'', not to the lower's g'.
    let (_, all) = played(r"<< { c''2\glissando e''2 } \\ { g'4 a' g'2 } >>");
    let upper: Vec<u8> = all.iter().filter(|n| n.0 >= 72).map(|n| n.0).collect();
    assert_eq!(upper, vec![72, 73, 74, 75, 76]);
}

#[test]
fn a_tremolo_repeats_the_note_in_its_strokes() {
    let (q, sixteenths) = played(r"{ c''4:16 }");
    assert_eq!(sixteenths.iter().map(|n| (n.1, n.2)).collect::<Vec<_>>(), (0..4).map(|k| (k * q / 4, (k + 1) * q / 4)).collect::<Vec<_>>());
    let (_, thirty_seconds) = played(r"{ c''4:32 }");
    assert_eq!(thirty_seconds.len(), 8);
}

#[test]
fn a_note_split_at_a_bar_line_breathes_at_its_end() {
    // e''1 from the third beat: a half in each bar, tied; the breath after
    // the second half.
    let (q, all) = played(r"{ c''2 e''1\breathe f''2 }");
    assert_eq!(all.iter().map(|n| (n.0, n.1, n.2)).collect::<Vec<_>>(), vec![(72, 0, 2 * q), (76, 2 * q, 6 * q - q / 2), (77, 6 * q, 8 * q)]);
}
