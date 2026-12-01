//! The fonts (score #1028): a PDF that carries its fonts — the music's
//! glyphs and the words' letters, as Type 3 fonts made of the outlines the
//! screen draws — and the words set in the family a source asks for, as
//! LilyPond asks for its roman font.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::arithmetic_side_effects)]

use std::collections::HashMap;

use eui_score::glyphs::{glyph, letters_of, Family, Weight};
use eui_score::text::text_width;
use eui_score::{engrave_a4, paths, pdf, pdf_outlines, warnings, Path};

/// A titled tune with words under it, its `\paper` saying `paper`.
fn song(paper: &str) -> String {
    format!(
        "\\header {{ title = \"Le Ménétrier\" composer = \"A. Composer\" }}\n\\paper {{ {paper} }}\n\
         \\new Staff {{ \\time 3/4 c'4\\p^\"dolce\" d' e' | f'2. \\times 2/3 {{ g'8 a' b' }} c''2 }}\n\
         \\addlyrics {{ Voi -- ci la chan -- son qui }}"
    )
}

/// Each object's body, by its number.
fn objects(doc: &str) -> HashMap<usize, &str> {
    let mut out = HashMap::new();
    for part in doc.split("endobj\n") {
        if let Some((head, body)) = part.rsplit_once(" 0 obj\n") {
            if let Ok(n) = head.rsplit('\n').next().unwrap_or(head).parse() {
                out.insert(n, body);
            }
        }
    }
    out
}

/// The names of the fonts a PDF's descriptors give, without their subset tag.
fn font_names(doc: &str) -> Vec<String> {
    let mut names: Vec<String> = doc.split("/FontName /").skip(1).map(|rest| rest.split(' ').next().unwrap().split_once('+').map_or(String::new(), |(_, n)| n.to_string())).collect();
    names.sort();
    names
}

/// The page's paths of `src` engraved on A4, at 5 px a staff space.
fn drawn(src: &str) -> Vec<Path> {
    paths(&engrave_a4(src).unwrap(), 5.0, 0).unwrap().0
}

#[test]
fn every_font_of_the_pdf_is_in_the_file() {
    let doc = pdf(&song(""), "").unwrap();
    assert!(doc.is_ascii());
    let objects = objects(&doc);
    let fonts: Vec<&&str> = objects.values().filter(|b| b.starts_with("<< /Type /Font /")).collect();
    assert!(fonts.len() >= 3, "the music's, the regular and the bold letters, the italic: {}", fonts.len());
    for font in &fonts {
        // A Type 3 font: its glyphs are procedures in the file, none is looked for elsewhere.
        assert!(font.contains("/Subtype /Type3"), "{font}");
        assert!(!font.contains("/BaseFont"), "{font}");
        let procs = font.split("/CharProcs << ").nth(1).unwrap().split(" >>").next().unwrap();
        let refs: Vec<usize> = procs.split(" 0 R").filter_map(|p| p.split_whitespace().last()?.parse().ok()).collect();
        let last: usize = font.split("/LastChar ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        assert_eq!(refs.len(), last + 1, "a procedure for every code, from 0");
        for r in refs {
            assert!(objects[&r].contains(" d1"), "glyph {r}: {}", objects[&r]);
        }
        // A subset: six capitals before its name.
        let descriptor: usize = font.split("/FontDescriptor ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        let name = objects[&descriptor].split("/FontName /").nth(1).unwrap().split(' ').next().unwrap();
        let (tag, _) = name.split_once('+').expect("a subset's tag");
        assert!(tag.len() == 6 && tag.chars().all(|c| c.is_ascii_uppercase()), "{name}");
    }
    assert_eq!(font_names(&doc), ["EUIMusic", "EUISchola-Bold", "EUISchola-Italic", "EUISchola-Regular"]);
    // Neither Emmentaler's reserved name nor TeX Gyre's: the fonts are the outlines, re-encoded.
    assert!(!doc.contains("Emmentaler") && !doc.contains("TeXGyre"));
}

#[test]
fn the_music_is_set_in_its_font_and_the_drawing_is_smaller() {
    let src = song("");
    let doc = pdf(&src, "").unwrap();
    let outlines = pdf_outlines(&src, "").unwrap();
    assert!(doc.starts_with("%PDF-1.5") && outlines.starts_with("%PDF-1.4"));
    assert!(doc.len() < outlines.len(), "{} against {}", doc.len(), outlines.len());
    // The black note head: a glyph of the music's font, its outline the engraver's.
    let objects = objects(&doc);
    let head = glyph("noteheadBlack");
    let font = objects.values().find(|b| b.contains("/Subtype /Type3") && b.contains("/noteheadBlack ")).expect("the head is in a font");
    let at: usize = font.split("/noteheadBlack ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    let proc = objects[&at];
    let first = proc.lines().nth(3).unwrap();
    let (x, y) = (head.fill[1] * 1000.0, -head.fill[2] * 1000.0);
    let want = format!("{} {} m", (x * 100.0).round() / 100.0, (y * 100.0).round() / 100.0);
    assert_eq!(first, want, "{proc}");
    // Marked as no text: a reader copies the words, not the heads.
    assert!(doc.contains("/Span << /ActualText () >> BDC"));
}

#[test]
fn the_words_are_black_and_the_footer_grey_as_the_outlines_were() {
    let doc = pdf(&song(""), "").unwrap();
    let stream = doc.split("stream\n").nth(1).unwrap().split("endstream").next().unwrap();
    let text = stream.split("\nBT\n").nth(1).expect("the words are text");
    // The colour each run is set in, from the start of the text.
    let mut colour = "";
    let mut runs: Vec<(&str, &str)> = Vec::new();
    for line in text.lines() {
        if line.ends_with(" g") {
            colour = line;
        } else if line.ends_with("Tj") {
            runs.push((colour, line));
        }
    }
    assert!(text.starts_with("0 g"), "black first: the drawing before ends grey");
    // The title, in bold, black; the footer's "1 / 1", grey.
    let title = runs.iter().find(|(_, l)| l.starts_with("/T1 ")).unwrap();
    assert_eq!(title.0, "0 g", "{title:?}");
    assert!(runs.iter().any(|(c, _)| *c == "0.4 g"), "the footer is grey");
    assert!(runs.iter().filter(|(c, _)| *c == "0 g").count() > runs.len() / 2);
}

#[test]
fn the_words_are_set_in_the_family_the_source_asks_for() {
    let plain = drawn(&song(""));
    // LilyPond 2.24's way, and the two before it.
    for paper in [
        r#"property-defaults.fonts.serif = "TeX Gyre Pagella""#,
        r#"#(define fonts (set-global-fonts #:roman "TeX Gyre Pagella" #:sans "Nimbus Sans" #:factor (/ staff-height pt 20)))"#,
        r#"#(define fonts (make-pango-font-tree "Palatino" "Nimbus Sans" "Luxi Mono" (/ staff-height pt 20)))"#,
        r#"property-defaults.fonts.serif = "tex gyre pagella""#,
    ] {
        let src = song(paper);
        assert!(warnings(&src).unwrap().is_empty(), "{paper}: {:?}", warnings(&src).unwrap());
        assert_eq!(engrave_a4(&src).unwrap().family, Family::Pagella, "{paper}");
        assert_ne!(drawn(&src), plain, "{paper}: the words are drawn otherwise");
        assert_eq!(font_names(&pdf(&src, "").unwrap()), ["EUIMusic", "EUIPagella-Bold", "EUIPagella-Italic", "EUIPagella-Regular"], "{paper}");
    }
    let times = song(r#"property-defaults.fonts.serif = "Times New Roman""#);
    assert_eq!(engrave_a4(&times).unwrap().family, Family::Termes);
    assert!(font_names(&pdf(&times, "").unwrap()).contains(&"EUITermes-Regular".to_string()));
    // Schola named is Schola: the drawing of the default, to the pixel.
    assert_eq!(drawn(&song(r#"property-defaults.fonts.serif = "TeX Gyre Schola""#)), plain);
    // The music itself does not move with the words' family: only the words do.
    let notes = "{ c'4 d' e' f' }";
    assert_eq!(drawn(&format!("\\paper {{ property-defaults.fonts.serif = \"TeX Gyre Termes\" }}\n{notes}")), drawn(notes));
}

#[test]
fn a_font_the_engraver_has_not_got_is_warned_of_and_the_words_stay_in_schola() {
    let plain = drawn(&song(""));
    let src = song(r#"property-defaults.fonts.serif = "Comic Sans MS""#);
    let said = warnings(&src).unwrap();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].message.contains("\"Comic Sans MS\" is not one the engraver has: the words stay in TeX Gyre Schola"), "{}", said[0].message);
    assert!(said[0].message.contains("TeX Gyre Pagella") && said[0].message.contains("TeX Gyre Termes"));
    // Where the name is, in characters.
    assert_eq!(src.chars().skip(said[0].at).take(6).collect::<String>(), "\"Comic");
    assert_eq!(engrave_a4(&src).unwrap().family, Family::Schola);
    assert_eq!(drawn(&src), plain);
    assert!(font_names(&pdf(&src, "").unwrap()).contains(&"EUISchola-Regular".to_string()));
    // The sans font is not one the engraver sets words in: said, and nothing changes.
    let sans = song(r#"property-defaults.fonts.sans = "TeX Gyre Heros""#);
    assert!(warnings(&sans).unwrap().iter().any(|w| w.message.contains("property-defaults.fonts.sans is not read")));
    assert_eq!(drawn(&sans), plain);
}

#[test]
fn every_family_has_every_letter_schola_has() {
    let schola = letters_of(Family::Schola);
    for family in Family::ALL {
        let letters = letters_of(family);
        for weight in [Weight::Regular, Weight::Bold, Weight::Italic] {
            for ch in schola.face(weight).keys() {
                assert!(letters.face(weight).contains_key(ch), "{family:?} {weight:?} lacks {ch:?}");
            }
            // The accidentals are the music font's, the same in every family.
            assert_eq!(letters.face(weight)[&'♭'].f, schola.face(weight)[&'♭'].f);
        }
        assert_eq!(Family::named(family.name()), Some(family));
        assert_eq!(Family::named(&family.name().to_uppercase().replace(' ', "-")), Some(family));
    }
    assert_eq!(Family::named("Bravura"), None);
    assert_eq!(Family::named(""), None);
    // The families are not the same letters: a word is wider in one than another.
    let widths: Vec<f64> = Family::ALL.iter().map(|f| eui_score::glyphs::with_family(*f, || text_width("Allegro moderato", Weight::Regular, 2.2))).collect();
    assert!(widths[0] != widths[1] && widths[1] != widths[2] && widths[0] != widths[2], "{widths:?}");
    // …and the family is set back after.
    assert_eq!(eui_score::glyphs::family(), Family::Schola);
}
