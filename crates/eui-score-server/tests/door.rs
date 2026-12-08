//! The JSON door answers what eui-score answers, called directly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::arithmetic_side_effects, missing_docs)]

use eui_score::{Layout, MidiOptions, Path};
use eui_score_server::answer;
use serde_json::{json, Value};

const SRC: &str = r#"\new PianoStaff << \new Staff { \time 3/4 c''4 d'' e'' | f''2. }
  \new Staff { \clef bass \time 3/4 c4 r g, | c2. } >>"#;

fn ok(request: Value) -> Value {
    let a: Value = serde_json::from_str(&answer(&request.to_string())).unwrap();
    assert!(a.get("err").is_none(), "{a}");
    a["ok"].clone()
}

fn err(request: Value) -> String {
    let a: Value = serde_json::from_str(&answer(&request.to_string())).unwrap();
    a["err"].as_str().expect("an error").to_string()
}

#[test]
fn layout_answers_the_systems_bars_and_items_of_the_engraving() {
    let eng = eui_score::engrave(SRC, 60.0, &Layout::default()).unwrap();
    let laid = ok(json!({"fn": "layout", "src": SRC, "width": 60.0, "layout": null}));
    assert_eq!(laid["height"].as_f64().unwrap(), eng.height);
    assert_eq!(laid["systems"].as_array().unwrap().len(), eng.systems.len());
    let sys = &laid["systems"][0];
    assert_eq!(sys["staves"].as_array().unwrap().len(), 2);
    let first = &sys["staves"][0]["bars"][0];
    assert_eq!(first["number"], 1);
    assert_eq!(first["items"][0]["k"], "note");
    assert_eq!(first["items"][0]["x"].as_f64().unwrap(), eng.staves[0][0].items[0].x);
    // A float stays a float in JSON, so the host reads it as one.
    assert!(laid["height"].to_string().contains('.') || laid["height"].to_string().contains('e'));
}

#[test]
fn a_refused_source_is_answered_as_an_error_in_layout_and_as_err_elsewhere() {
    let bad = "{ c'4 \\nosuchcommand }";
    let laid = ok(json!({"fn": "layout", "src": bad, "width": 60}));
    let message = laid["error"].as_str().unwrap();
    assert!(message.starts_with("score:"), "{message}");
    assert!(err(json!({"fn": "midi", "src": bad})).starts_with("score:"));
    assert!(err(json!({"fn": "pdf", "src": bad, "title": ""})).starts_with("score:"));
}

#[test]
fn bands_answer_the_paths_and_ranges_of_eui_score() {
    let eng = eui_score::engrave(SRC, 60.0, &Layout::default()).unwrap();
    let want = eui_score::bands(&eng, 8.0, 0, 0).unwrap();
    let got = ok(json!({"fn": "bands", "src": SRC, "width": 60.0, "layout": {}, "sp": 8, "page": 0, "total": 0}));
    let got = got.as_array().unwrap();
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g["y"], w.y);
        assert_eq!(g["h"], w.h);
        let paths = g["paths"].as_array().unwrap();
        assert_eq!(paths.len(), w.paths.len());
        for (p, q) in paths.iter().zip(&w.paths) {
            match q {
                Path::Rect([x, y, wd, h]) => {
                    assert_eq!(p[0], 1);
                    assert_eq!([p[1].as_f64().unwrap(), p[2].as_f64().unwrap(), p[3].as_f64().unwrap(), p[4].as_f64().unwrap()], [*x, *y, *wd, *h]);
                }
                Path::Fill(cmds) => {
                    assert_eq!(p[0], 5);
                    let flat: Vec<f64> = p.as_array().unwrap()[1..].iter().map(|v| v.as_f64().unwrap()).collect();
                    assert_eq!(&flat, cmds);
                }
            }
        }
        let ranges: Vec<(usize, usize, usize)> =
            g["ranges"].as_array().unwrap().iter().map(|r| (r[0].as_u64().unwrap() as usize, r[1].as_u64().unwrap() as usize, r[2].as_u64().unwrap() as usize)).collect();
        let want_ranges: Vec<(usize, usize, usize)> = w.ranges.iter().map(|(i, r)| (*i, r.start, r.end)).collect();
        assert_eq!(ranges, want_ranges);
    }
}

#[test]
fn midi_and_pdf_are_eui_score_s_files_byte_for_byte() {
    let want = eui_score::midi(SRC, &MidiOptions { bpm: 90.0, ..MidiOptions::default() }).unwrap();
    let got: Vec<u8> = ok(json!({"fn": "midi", "src": SRC, "bpm": 90})).as_array().unwrap().iter().map(|b| b.as_u64().unwrap() as u8).collect();
    assert_eq!(got, want);
    assert_eq!(ok(json!({"fn": "pdf", "src": SRC, "title": "T"})).as_str().unwrap(), eui_score::pdf(SRC, "T").unwrap());
}

#[test]
fn protocol_and_picture_serve_an_older_client() {
    assert_eq!(ok(json!({"fn": "protocol", "src": SRC})).as_u64().unwrap(), u64::from(eui_score::protocol(SRC).unwrap()));
    let pic = ok(json!({"fn": "picture", "src": SRC, "a4": false, "width": 600, "sp": 8}));
    assert!(pic["height"].as_i64().unwrap() > 0);
    assert!(!pic["bands"].as_array().unwrap().is_empty());
    let a4 = ok(json!({"fn": "picture", "src": SRC, "a4": true, "width": 595}));
    assert!(a4["height"].as_i64().unwrap() > 800);
}

#[test]
fn an_unknown_function_or_a_request_that_is_not_json_is_an_error() {
    assert!(err(json!({"fn": "nope"})).contains("no function"));
    let a: Value = serde_json::from_str(&answer("not json")).unwrap();
    assert!(a["err"].as_str().unwrap().contains("not JSON"));
}

#[test]
fn the_module_says_which_door_it_speaks() {
    assert_eq!(eui_score_server::eui_abi(), eui_score_server::ABI);
    assert_eq!(eui_score_server::ABI, 1);
}

#[test]
fn parse_answers_what_an_editor_reads_back_into_its_model() {
    let src = r#"\header { title = "Round" }
\relative c'' { \clef bass \key d \major \time 3/4 \tempo "Lento" 4 = 60
  c4\p\< d8( e) fis4-.\! | \tuplet 3/2 { g8 a b } c2~ | c2.\fermata \break R2.*2 \bar "|." }"#;
    let read = ok(json!({"fn": "parse", "src": src}));
    assert_eq!(read["header"]["title"], "Round");
    let evs = read["events"].as_array().unwrap();
    assert_eq!(read["staves"][0]["events"].as_array().unwrap(), evs, "events is the first staff's");
    let first = |k: &str| evs.iter().find(|e| e["k"] == k).expect(k);
    assert_eq!(first("clef")["v"], "bass");
    assert_eq!(first("key")["fifths"], 2);
    assert_eq!((first("time")["n"].clone(), first("time")["d"].clone()), (json!(3), json!(4)));
    assert_eq!((first("tempo")["text"].clone(), first("tempo")["base"].clone(), first("tempo")["bpm"].clone()), (json!("Lento"), json!(4), json!(60)));
    assert_eq!(first("break")["page"], false);
    assert_eq!(first("bar")["v"], "|.");
    let notes: Vec<&Value> = evs.iter().filter(|e| e["k"] == "note").collect();
    let c = notes[0];
    assert_eq!(c["pitches"], json!([{"d": 14, "alter": 0}]), "c'' is 14 steps up from c,");
    assert_eq!((c["base"].clone(), c["dots"].clone(), c["dyn"].clone(), c["hairpin"].clone()), (json!(4), json!(0), json!("p"), json!("<")));
    assert_eq!((notes[1]["slur_on"].clone(), notes[2]["slur_off"].clone()), (json!(true), json!(true)));
    assert_eq!(notes[3]["scripts"], json!([{"name": "staccato", "dir": 0}]));
    assert_eq!(notes[3]["hairpin_end"], true);
    assert_eq!(notes[3]["pitches"][0]["alter"], 1, "fis");
    assert_eq!((notes[4]["tuplet"]["n"].clone(), notes[4]["tuplet"]["d"].clone()), (json!(3), json!(2)));
    assert_eq!(notes[7]["tie"], true);
    assert!(notes[8]["scripts"].as_array().unwrap().iter().any(|s| s["name"] == "fermata"));
    assert!(notes.iter().all(|n| n.get("voice").is_none() && n.get("texts").is_none()), "absent when there is none");
    let rest = evs.iter().find(|e| e["k"] == "rest").unwrap();
    assert_eq!(rest["count"], 2, "R2.*2");
}

#[test]
fn parse_reads_voices_staves_lyrics_and_groups() {
    let two = ok(json!({"fn": "parse", "src": r"\relative c'' { << { c4 d e f } \\ { a,2 s2 } >> }"}));
    let evs = two["events"].as_array().unwrap();
    assert!(evs.iter().any(|e| e["k"] == "voices") && evs.iter().any(|e| e["k"] == "voice_next"));
    assert!(evs.iter().any(|e| e["voice"] == 2), "{evs:?}");
    assert!(evs.iter().any(|e| e["k"] == "rest" && e["spacer"] == true), "s is a spacer");

    let read = ok(json!({"fn": "parse", "src": SRC}));
    assert_eq!(read["staves"].as_array().unwrap().len(), 2);
    let uneven = ok(json!({"fn": "parse", "src": r"<< \new Staff { c'1 d'1 } \new Staff { e'1 } >>"}));
    let short = uneven["staves"][1]["events"].as_array().unwrap();
    assert_eq!(short.iter().filter(|e| e["k"] == "rest" || e["k"] == "note").count(), 1, "no spacer the source does not hold: {short:?}");
    assert_eq!(read["groups"][0]["kind"], "brace");
    let named = ok(json!({"fn": "parse", "src": r#"\new Staff \with { instrumentName = "Flûte" midiInstrument = "flute" } { c'4 d' e' f' } \addlyrics { Frè -- re Jac -- ques }"#}));
    assert_eq!(named["staves"][0]["props"], json!({"instrumentName": "Flûte", "midiInstrument": "flute"}));
    let sylls = named["staves"][0]["lyrics"].as_array().unwrap();
    assert_eq!((sylls[0]["text"].clone(), sylls[0]["hyphen"].clone()), (json!("Frè"), json!(true)));
}

#[test]
fn parse_refuses_what_the_engraver_refuses_as_layout_does() {
    let read = ok(json!({"fn": "parse", "src": r"{ c'4 d'4"}));
    assert!(read["error"].as_str().is_some_and(|e| e.starts_with("score: ")), "{read}");
    let read = ok(json!({"fn": "parse", "src": r"{ c'4 \nonsense }"}));
    assert!(read["error"].as_str().is_some_and(|e| e.contains("nonsense")), "{read}");
}

/// lang #1267: a view of the A4 pages lays the score out as the PDF prints
/// it, set smaller when that saves a page, and draws those pages.
#[test]
fn a_fitted_layout_has_the_pdfs_pages_and_its_sheet() {
    let long = format!("\\relative c'' {{ {} }}", "c8 d e f g a b c | c b a g f e d c | ".repeat(120));
    let long = long.as_str();
    let (eng, paper) = eui_score::engrave_fitted(long).unwrap();
    let a4 = eui_score::Paper::a4();
    let greedy = ok(json!({"fn": "layout", "src": long, "width": a4.line_w(),
        "layout": {"page_h": a4.h, "top": a4.top, "bottom": a4.bottom, "left": a4.left, "indent": a4.indent, "gap": 12.0}}));
    let fitted = ok(json!({"fn": "layout", "src": long, "layout": {"fit": true}}));
    assert_eq!(fitted["pages"].as_array().unwrap().len(), eng.pages.len());
    assert!(eng.pages.len() < greedy["pages"].as_array().unwrap().len(), "fitted {} pages, greedy {}", eng.pages.len(), greedy["pages"].as_array().unwrap().len());
    assert_eq!(fitted["sheet"]["w"].as_f64().unwrap(), paper.w);
    assert_eq!(fitted["sheet"]["h"].as_f64().unwrap(), paper.h);
    assert!(greedy.get("sheet").is_none());
    let last = eng.pages.len() - 1;
    let bands = ok(json!({"fn": "bands", "src": long, "layout": {"fit": true}, "sp": 2.0, "page": last, "total": 0}));
    assert!(!bands.as_array().unwrap().is_empty());
}

#[test]
fn math_answers_a_formula_and_refuses_one_outside_the_subset() {
    let f = ok(json!({ "fn": "math", "src": "\\frac{a}{b}", "display": true, "size": 20.0 }));
    assert!(f["width"].as_f64().unwrap() > 0.0);
    assert!(f["height"].as_f64().unwrap() > 0.0);
    let paths = f["paths"].as_array().unwrap();
    assert!(paths.iter().any(|p| p[0] == 1), "the bar: {paths:?}");
    assert!(paths.iter().any(|p| p[0] == 5), "the letters: {paths:?}");
    assert!(f["svg"].as_str().unwrap().starts_with("<svg"));
    let e = ok(json!({ "fn": "math", "src": "\\foo" }));
    assert_eq!(e["error"], "math: unknown command \\foo (at character 0)");
}
