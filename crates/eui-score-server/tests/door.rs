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
