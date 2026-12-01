//! The page around the music (score #388): `\paper`'s headers and footers,
//! `systems-per-page`, the header's copyright at the foot of the first page,
//! and a PDF whose words are text a reader selects.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::arithmetic_side_effects)]

use std::collections::HashMap;

use eui_score::parse::{parse, PageCond, PageLine, PagePart};
use eui_score::{engrave_paper, pdf, pdf_outlines, warnings};

/// A tune of `bars` bars of quarters, under `paper`.
fn tune(paper: &str, header: &str, bars: usize) -> String {
    let music = vec!["c'4 d' e' f'"; bars].join(" | ");
    format!("\\header {{ {header} }}\n\\paper {{ {paper} }}\n{{ {music} }}")
}

/// The words of each page of `doc`, as a reader copies them: each `Tj`'s
/// characters read back through the ToUnicode map.
fn page_words(doc: &str) -> Vec<Vec<String>> {
    // Each object's body, by its number.
    let mut objects: HashMap<usize, &str> = HashMap::new();
    for part in doc.split("endobj\n") {
        if let Some((head, body)) = part.rsplit_once(" 0 obj\n") {
            if let Ok(n) = head.rsplit('\n').next().unwrap_or(head).parse() {
                objects.insert(n, body);
            }
        }
    }
    // Each font's codes, by its resource name (T1, T2…): its ToUnicode map.
    let mut maps: HashMap<String, HashMap<String, char>> = HashMap::new();
    for body in objects.values().filter(|b| b.contains("/Subtype /Type3")) {
        let name = body.split("/Name /").nth(1).unwrap().split(' ').next().unwrap().to_string();
        let Some(at) = body.split("/ToUnicode ").nth(1) else { continue };
        let cmap = objects[&at.split(' ').next().unwrap().parse::<usize>().unwrap()];
        let mut map = HashMap::new();
        for line in cmap.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() == 2 && parts[0].starts_with('<') && parts[1].starts_with('<') && parts[0] != "<00>" {
                let code = parts[0].trim_matches(|c| c == '<' || c == '>').to_string();
                let units: Vec<u16> = parts[1].trim_matches(|c| c == '<' || c == '>').as_bytes().chunks(4).map(|h| u16::from_str_radix(std::str::from_utf8(h).unwrap(), 16).unwrap()).collect();
                map.insert(code, String::from_utf16(&units).unwrap().chars().next().unwrap());
            }
        }
        maps.insert(name, map);
    }
    let mut pages = Vec::new();
    for stream in doc.split("stream\n").skip(1) {
        let body = stream.split("endstream").next().unwrap_or("");
        if !body.starts_with("0 g") {
            continue;
        }
        let mut words = Vec::new();
        for line in body.lines().filter(|l| l.ends_with("Tj")) {
            let font = line.trim_start_matches('/').split(' ').next().unwrap();
            // The music's glyphs say nothing.
            let Some(map) = maps.get(font) else { continue };
            let hex = line.rsplit('<').next().unwrap().trim_end_matches("> Tj");
            let text: String = hex.as_bytes().chunks(2).map(|h| map[std::str::from_utf8(h).unwrap()]).collect();
            words.push(text);
        }
        pages.push(words);
    }
    pages
}

#[test]
fn systems_per_page_sets_at_most_so_many_systems_on_a_page() {
    let free = tune("", "", 60);
    let two = tune("systems-per-page = 2", "", 60);
    let parsed = parse(&two).unwrap();
    assert_eq!(parsed.paper.systems_per_page, Some(2));
    assert!(parsed.warnings.is_empty(), "read, not passed over: {:?}", parsed.warnings);
    let (eng_free, _) = engrave_paper(&free).unwrap();
    let (eng_two, _) = engrave_paper(&two).unwrap();
    assert!(eng_free.pages[0].systems.len() > 2, "the free page holds more");
    assert!(eng_two.pages.iter().all(|p| p.systems.len() <= 2));
    assert!(eng_two.pages.iter().take(eng_two.pages.len() - 1).all(|p| p.systems.len() == 2), "each page but the last is full");
    assert_eq!(eng_two.pages.len(), eng_two.systems.len().div_ceil(2));
    // Spread evenly, too; and LilyPond's max-systems-per-page caps them as well.
    let (even, _) = engrave_paper(&tune("systems-per-page = 3 page-breaking = #ly:optimal-breaking", "", 60)).unwrap();
    assert!(even.pages.iter().all(|p| p.systems.len() <= 3));
    assert_eq!(parse(&tune("max-systems-per-page = 4", "", 4)).unwrap().paper.max_systems_per_page, Some(4));
    // Nothing for zero.
    assert_eq!(parse(&tune("systems-per-page = 0", "", 4)).unwrap().paper.systems_per_page, None);
}

#[test]
fn headers_and_footers_are_read_as_lilypond_writes_them() {
    let src = tune(
        r#"oddHeaderMarkup = \markup \fill-line { \fromproperty #'header:title "" \on-the-fly #print-page-number-check-first \fromproperty #'page:page-number-string }
           evenHeaderMarkup = \markup \fill-line { \fromproperty #'page:page-number-string \fromproperty #'header:composer }
           oddFooterMarkup = \markup { \fill-line { \concat { "Page " \fromproperty #'page:page-number-string } } }
           evenFooterMarkup = \markup \line { \bold "Draft" copy }"#,
        r#"title = "Sonata" composer = "A. Composer""#,
        4,
    );
    let parsed = parse(&src).unwrap();
    assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
    let p = parsed.paper;
    assert_eq!(
        p.odd_header,
        Some(PageLine { left: vec![PagePart::Field("title".into())], centre: vec![PagePart::Text(String::new())], right: vec![PagePart::Only(PageCond::NumberShown, vec![PagePart::Page])] })
    );
    assert_eq!(p.even_header, Some(PageLine { left: vec![PagePart::Page], centre: vec![], right: vec![PagePart::Field("composer".into())] }));
    assert_eq!(p.odd_footer, Some(PageLine { centre: vec![PagePart::Text("Page ".into()), PagePart::Page], ..PageLine::default() }));
    // No \fill-line: at the left; \line puts a space between its words.
    assert_eq!(p.even_footer, Some(PageLine { left: vec![PagePart::Text("Draft".into()), PagePart::Text(" ".into()), PagePart::Text("copy".into())], ..PageLine::default() }));
    // A command that is not words is passed over, said, and the rest still read.
    let odd = tune(r#"oddFooterMarkup = \markup \fill-line { "Here" \epsfile #X #10 #"a.eps" }"#, "", 2);
    let parsed = parse(&odd).unwrap();
    assert_eq!(parsed.paper.odd_footer.unwrap().left, vec![PagePart::Text("Here".into())]);
    assert_eq!(warnings(&odd).unwrap().len(), 1);
    // An unclosed \fill-line is refused with its place.
    assert!(parse(&tune(r#"oddFooterMarkup = \markup \fill-line { "a" "#, "", 2)).is_err());
}

#[test]
fn the_pdf_draws_the_headers_footers_and_copyright_and_its_words_are_text() {
    let src = tune(
        r#"systems-per-page = 2
           oddHeaderMarkup = \markup \fill-line { \fromproperty #'header:title \fromproperty #'page:page-number-string }
           evenHeaderMarkup = \markup \fill-line { \fromproperty #'page:page-number-string "Even page" }
           oddFooterMarkup = \markup \fill-line { \concat { "Page " \fromproperty #'page:page-number-string } }"#,
        r#"title = "Sonata" composer = "A. Composer" piece = "Allegro" opus = "Op. 3" copyright = "© 2026 A. Composer""#,
        60,
    );
    let doc = pdf(&src, "").unwrap();
    assert!(doc.is_ascii());
    assert!(doc.contains("/ToUnicode") && !doc.contains("3 Tr"), "visible text, in fonts with their characters' map");
    let pages = page_words(&doc);
    assert!(pages.len() >= 3);
    let first = &pages[0];
    for want in ["Sonata", "A. Composer", "Allegro", "Op. 3", "© 2026 A. Composer", "Page 1", "1"] {
        assert!(first.iter().any(|w| w == want), "page 1 says {want:?}: {first:?}");
    }
    let second = &pages[1];
    for want in ["2", "Even page", "Page 2"] {
        assert!(second.iter().any(|w| w == want), "page 2 says {want:?}: {second:?}");
    }
    // The copyright is the first page's alone; the default footer is gone.
    assert!(!second.iter().any(|w| w.contains('©')));
    assert!(!first.iter().any(|w| w.contains(" / ")), "no 'n / N' footer under a footer of the source's");
    // The third page is odd: the odd header again.
    assert!(pages[2].iter().any(|w| w == "Sonata") && pages[2].iter().any(|w| w == "3"));
}

#[test]
fn a_header_makes_room_and_nothing_said_draws_as_before() {
    let plain = tune("", r#"title = "Sonata""#, 8);
    let headed = tune(r#"oddHeaderMarkup = \markup "Proof""#, r#"title = "Sonata""#, 8);
    let (a, _) = engrave_paper(&plain).unwrap();
    let (b, _) = engrave_paper(&headed).unwrap();
    assert!(b.systems[0].top > a.systems[0].top + 2.9, "the music moves down under the header");
    // The default footer, title and "1 / 1", in text as in outline.
    let words = page_words(&pdf(&plain, "").unwrap());
    assert!(words[0].iter().any(|w| w == "1 / 1") && words[0].iter().any(|w| w == "Sonata"));
    // Without the fonts, everything is drawn: no text, no font.
    let outlines = pdf_outlines(&plain, "").unwrap();
    assert!(!outlines.contains("Tj") && !outlines.contains("/Font"));
    // No title: the footer's number is the only text, in the regular face
    // alone, and the music's glyphs in a font of their own.
    let bare = pdf("{ c'1 }", "").unwrap();
    assert_eq!(page_words(&bare), vec![vec!["1 / 1".to_string()]]);
    assert!(bare.contains("+EUISchola-Regular ") && bare.contains("+EUIMusic ") && !bare.contains("EUISchola-Bold"));
}

/// The page count and the last page's systems of `src` laid out as written.
fn laid_pages(src: &str) -> (usize, usize) {
    let (eng, _) = engrave_paper(src).unwrap();
    (eng.pages.len(), eng.pages.last().map_or(0, |p| p.systems.len()))
}

/// The page count of `src`'s PDF, fitted ([`eui_score::fit_pages`]).
fn pdf_pages(src: &str) -> usize {
    eui_score::fit_pages(&parse(src).unwrap()).unwrap().0.pages.len()
}

#[test]
fn a_last_page_of_a_few_lines_comes_back_when_a_smaller_staff_size_fits_it() {
    // A tune long enough for one or two systems on a second page at 20 pt
    // (set so explicitly: a staff size the score chooses is kept).
    let at20 = |bars: usize| tune("", "", bars).replace("\\paper {  }", "#(set-global-staff-size 20)\n\\paper { }");
    let bars = (20..400).find(|&n| matches!(laid_pages(&at20(n)), (2, 1..=2))).expect("a tune with a line or two alone on page 2");
    assert_eq!(laid_pages(&at20(bars)).0, 2, "chosen 20 pt: kept, two pages");
    let fitted = tune("", "", bars);
    assert_eq!(laid_pages(&fitted).0, 2, "laid out as written: two pages");
    assert_eq!(pdf_pages(&fitted), 1, "no size chosen: the PDF sets it smaller, one page");
    // The PDF too, its words on a single page.
    assert_eq!(page_words(&pdf(&fitted, "Tune").unwrap()).len(), 1);
    let parsed = parse(&fitted).unwrap();
    let (_, _, spec) = eui_score::fit_pages(&parsed).unwrap();
    let size = spec.staff_size.unwrap();
    assert!((eui_score::FIT_MIN_STAFF_SIZE..20.0).contains(&size), "a little smaller, within the limit: {size}");
    // The largest size that fits: half a point more runs onto a second page.
    let bigger = format!("#(set-global-staff-size {})\n{}", size + 0.5, fitted);
    assert_eq!(pdf_pages(&bigger), 2, "{} pt would not fit", size + 0.5);
}

#[test]
fn a_score_that_cannot_lose_a_page_stays_at_its_size() {
    // Two full pages: 85 % is not enough to bring them onto one.
    let at20 = |bars: usize| format!("#(set-global-staff-size 20)\n{}", tune("", "", bars));
    let bars = (20..600).find(|&n| {
        let (pages, last) = laid_pages(&at20(n));
        pages == 2 && last >= 8
    });
    let bars = bars.expect("a tune of two full pages");
    let plain = tune("", "", bars);
    assert_eq!(pdf_pages(&plain), 2, "unchanged: two pages");
    assert_eq!(eui_score::fit_pages(&parse(&plain).unwrap()).unwrap().2.staff_size, None, "left at 20 pt");
    // One page: nothing to save.
    assert_eq!(eui_score::fit_pages(&parse(&tune("", "", 4)).unwrap()).unwrap().2.staff_size, None);
}

/// What a header writes on each page of `src`, its PDF's words in the
/// header's band: the page's words that are not the music's.
fn headed(paper: &str, bars: usize) -> Vec<Vec<String>> {
    page_words(&pdf(&tune(&format!("systems-per-page = 2 {paper}"), "", bars), "").unwrap())
}

#[test]
fn page_numbers_follow_print_first_page_number_and_first_page_number() {
    let header = r#"oddHeaderMarkup = \markup \fill-line { "" \on-the-fly #print-page-number-check-first \fromproperty #'page:page-number-string }
                    evenHeaderMarkup = \markup \fill-line { \on-the-fly #print-page-number-check-first \fromproperty #'page:page-number-string "" }"#;
    let has = |pages: &[Vec<String>], k: usize, w: &str| pages[k].iter().any(|x| x == w);
    // LilyPond's default: no number on the first page.
    let plain = headed(header, 60);
    assert!(plain.len() >= 3);
    assert!(!has(&plain, 0, "1") && has(&plain, 1, "2") && has(&plain, 2, "3"), "{plain:?}");
    // `print-first-page-number = ##t`: on it too.
    let first = headed(&format!("print-first-page-number = ##t {header}"), 60);
    assert!(has(&first, 0, "1") && has(&first, 1, "2"));
    // `first-page-number = 5`: counted from 5, the first still unnumbered.
    let five = headed(&format!("first-page-number = 5 {header}"), 60);
    assert!(!has(&five, 0, "5") && has(&five, 1, "6") && has(&five, 2, "7"), "{five:?}");
    let parsed = parse(&tune("first-page-number = #5 print-first-page-number = ##t print-page-number = ##f", "", 2)).unwrap();
    assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
    assert_eq!((parsed.paper.first_page_number, parsed.paper.print_first_page_number, parsed.paper.print_page_number), (Some(5), Some(true), Some(false)));
    // `print-page-number = ##f`: none anywhere.
    let none = headed(&format!("print-page-number = ##f {header}"), 60);
    assert!((0..none.len()).all(|k| !has(&none, k, &(k + 1).to_string())), "{none:?}");
}

#[test]
fn lilypond_2_24_s_conditions_name_the_pages_they_go_on() {
    let has = |pages: &[Vec<String>], k: usize, w: &str| pages[k].iter().any(|x| x == w);
    let header = r#"oddHeaderMarkup = \markup \fill-line { \if \on-first-page "FIRST" \unless \on-first-page "LATER" \if \on-last-page "END" \if \should-print-page-number \fromproperty #'page:page-number-string }
                    evenHeaderMarkup = \markup \fill-line { \unless \on-last-page "MORE" \if \single-page "ONE" \on-the-fly #not-part-first-page "INPART" }"#;
    let pages = headed(header, 60);
    let n = pages.len();
    assert!(n >= 3);
    assert!(has(&pages, 0, "FIRST") && !has(&pages, 0, "LATER") && !has(&pages, 0, "1"), "{:?}", pages[0]);
    assert!(has(&pages, 1, "MORE") && has(&pages, 1, "INPART") && !has(&pages, 1, "ONE"), "{:?}", pages[1]);
    assert!(has(&pages, 2, "LATER") && has(&pages, 2, "3"));
    let last = n - 1;
    assert!(if last.is_multiple_of(2) { has(&pages, last, "END") } else { !has(&pages, last, "MORE") }, "{:?}", pages[last]);
    let single = headed(header, 2);
    assert_eq!(single.len(), 1);
    assert!(has(&single, 0, "FIRST") && has(&single, 0, "END"));
    assert!(warnings(&tune(header, "", 2)).unwrap().is_empty());
}

#[test]
fn a_book_part_s_first_page_is_part_first_page() {
    let has = |pages: &[Vec<String>], k: usize, w: &str| pages[k].iter().any(|x| x == w);
    let music = ["c'4 d' e' f'"; 3].join(" | ");
    let src = format!(
        r#"\paper {{ oddHeaderMarkup = \markup \fill-line {{ \on-the-fly #part-first-page "OPENS" \if \on-last-page-of-part "CLOSES" }}
                     evenHeaderMarkup = \markup \fill-line {{ \on-the-fly #part-first-page "OPENS" \if \on-last-page-of-part "CLOSES" }} }}
           \book {{ \bookpart {{ {{ {music} }} }} \bookpart {{ {{ {music} }} }} }}"#
    );
    let pages = page_words(&pdf(&src, "").unwrap());
    assert_eq!(pages.len(), 2, "a book part starts a page");
    assert!(has(&pages, 0, "OPENS") && has(&pages, 0, "CLOSES"));
    assert!(has(&pages, 1, "OPENS") && has(&pages, 1, "CLOSES"), "{pages:?}");
    assert!(warnings(&src).unwrap().iter().all(|w| !w.message.contains("on-the-fly") && !w.message.contains("\\if")), "{:?}", warnings(&src).unwrap());
}

#[test]
fn a_page_break_between_scores_starts_a_page() {
    let src = r#"\book {
      \markup \fill-line { \column { \bold "Sonata" \italic "for flute" } }
      \pageBreak
      \score { { c'4 d' e' f' } }
      \pageBreak
      \score { { g'4 a' b' c'' } }
    }"#;
    // The title page, then a page a score (the words are a page's, score #1025).
    let (eng, _) = engrave_paper(src).unwrap();
    assert_eq!(eng.pages.len(), 3, "the second score on a page of its own");
    assert_eq!((eng.pages[0].systems.len(), eng.systems[0].page, eng.systems[1].page), (0, 1, 2));
    let together = src.replacen("\\pageBreak\n      \\score { { g'4", "\\score { { g'4", 1);
    assert_eq!(engrave_paper(&together).unwrap().0.pages.len(), 2);
}

#[test]
fn a_book_part_s_own_paper_is_its_pages() {
    let has = |pages: &[Vec<String>], k: usize, w: &str| pages[k].iter().any(|x| x == w);
    let music = ["c'4 d' e' f'"; 3].join(" | ");
    let own = r#"\paper { top-margin = 40\mm bottom-margin = 50\mm first-page-number = 7 print-first-page-number = ##t
                 oddHeaderMarkup = \markup \fill-line { "SECOND" \fromproperty #'page:page-number-string }
                 evenHeaderMarkup = \markup \fill-line { "SECOND" \fromproperty #'page:page-number-string } }"#;
    let book = |own: &str| {
        format!(
            r#"\paper {{ top-margin = 10\mm oddHeaderMarkup = \markup \fill-line {{ "FIRST" }} evenHeaderMarkup = \markup \fill-line {{ "FIRST" }} }}
               \book {{ \bookpart {{ {{ {music} }} }} \bookpart {{ {own} {{ {music} }} }} \bookpart {{ {{ {music} }} }} }}"#
        )
    };
    let src = book(own);
    let parsed = parse(&src).unwrap();
    assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
    // The file's paper is as it was; the second part's is its own, the third's the file's.
    assert_eq!((parsed.paper.top, parsed.paper.bottom, parsed.paper.first_page_number), (Some(10.0), None, None));
    assert_eq!(parsed.part_papers.len(), 2);
    assert_eq!((parsed.part_papers[0].top, parsed.part_papers[0].bottom, parsed.part_papers[0].first_page_number), (Some(40.0), Some(50.0), Some(7)));
    assert_eq!((parsed.part_papers[1].top, parsed.part_papers[1].first_page_number), (Some(10.0), None));
    // Its margins: its music thirty millimetres lower than the same part without them.
    let (eng, paper) = engrave_paper(&src).unwrap();
    let (plain, _) = engrave_paper(&book("")).unwrap();
    assert_eq!(eng.pages.iter().map(|p| (p.part, p.part_first)).collect::<Vec<_>>(), [(0, true), (1, true), (2, true)]);
    let space = 25.4 * paper.pt / 72.0;
    assert!((eng.systems[1].top - plain.systems[1].top - 30.0 / space).abs() < 1e-6, "{} {}", eng.systems[1].top, plain.systems[1].top);
    assert!((eng.systems[0].top - plain.systems[0].top).abs() < 1e-6 && (eng.systems[2].top - plain.systems[2].top).abs() < 1e-6);
    // Its bottom margin: a part that fills its pages ends them higher.
    let long = ["c'4 d' e' f' \\break"; 40].join(" ");
    let tall = |own: &str| engrave_paper(&format!("\\book {{ \\bookpart {{ {{ c'1 }} }} \\bookpart {{ {own} {{ {long} }} }} }}")).unwrap().0;
    let (roomy, tight) = (tall(""), tall("\\paper { bottom-margin = 120\\mm }"));
    assert!(tight.pages.len() > roomy.pages.len());
    let floor = paper.h - 120.0 / space;
    assert!(tight.systems.iter().filter(|s| s.page > 0).all(|s| s.bottom <= floor + 1e-6));
    // Its headers and its page numbers, on its pages only.
    let pages = page_words(&pdf(&src, "").unwrap());
    assert_eq!(pages.len(), 3);
    assert!(has(&pages, 0, "FIRST") && !has(&pages, 0, "SECOND"), "{:?}", pages[0]);
    assert!(has(&pages, 1, "SECOND") && has(&pages, 1, "7") && !has(&pages, 1, "FIRST"), "{:?}", pages[1]);
    assert!(has(&pages, 2, "FIRST") && !has(&pages, 2, "SECOND"), "{:?}", pages[2]);
}
