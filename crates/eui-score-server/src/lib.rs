//! eui-score for Soli's server, as a WebAssembly module.
//!
//! The browser engraves with `eui_score_web_bg.wasm`; the server used the
//! same engraver compiled into the Soli binary, so a fix to the engraver
//! waited for a Soli release (#1090). This module is that engraver at the
//! app's own pin: Soli loads it (`soli.toml`, `[eui] score_wasm`) and its
//! `eui_score_*` builtins call it, so a fix ships with the app.
//!
//! The door is one function and plain bytes, no bindings: the host writes a
//! JSON request into memory it took with `eui_alloc`, calls `eui_call`, and
//! reads the JSON answer at the pointer and length it returns, then gives
//! both back with `eui_free`. A request names its function in `"fn"`; the
//! answer is `{"ok": …}`, or `{"err": message}` when the engraver refused
//! — "score: … (at character N)", as it says it.
//!
//! | `fn` | request | `ok` |
//! |---|---|---|
//! | `layout` | `src`, `width` (staff spaces), `layout` | what `eui_score_layout` reads: systems, pages, height, width, left, paper, and with `"fit": true` in `layout` the `sheet`; or `{"error": …}` |
//! | `bands` | `src`, `width`, `layout`, `sp`, `page`, `total` | `[{y, h, paths, ranges}]`, a path `[1, x, y, w, h]` or `[5, cmd, args…]` |
//! | `midi` | `src`, `bpm`, `beat`, `program` | the file's bytes |
//! | `pdf` | `src`, `title` | the A4 PDF |
//! | `protocol` | `src` | the EUI protocol a client needs for it, or null |
//! | `picture` | `src`, `a4`, `width` (px), `sp`, `page_h`, `page_index` | `{height, bands}`: the score drawn for a client too old to engrave it |
//! | `parse` | `src` | what the source says, for an editor to read back: `{header, staves, groups, events}`, or `{"error": …}` |
//! | `math` | `src`, `display`, `size` | a formula typeset by eui-math (spec 03 §1.5): `{width, height, depth, paths, svg}` in the unit of `size`, its baseline `height` from the top; or `{"error": …}` |
//!
//! `"fit": true` in a `layout` lays the score out as `pdf` prints it, on the
//! paper its source asks for, a little smaller when that saves a page
//! (`eui_score::fit_pages`): `width` and the rest of `layout` are then not
//! read, and `layout` answers the `sheet` it is laid on, in staff spaces —
//! `{w, h, left, right, top, bottom, indent, foot}` — for a view that
//! shows the PDF's pages. `bands` with the same `layout` draws them.
//!
//! `eui_abi` says which version of this door a module speaks.

// The indices are the engraver's own (a system's staves, a line's bars, an
// outline's commands), as in eui-score; a request is JSON, read with `get`.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use eui_score::parse::{Clef, Ev, GroupKind, Kind, Sign, Staff};
use eui_score::{Engraved, Layout, MidiOptions, Path};
use serde_json::{json, Map, Value};

/// The version of the door: raised when a request or an answer changes.
pub const ABI: u32 = 1;

/// The last engravings made, by source and layout: a page asks for an
/// engraving's layout, then for its bands.
const KEPT: usize = 16;

struct Kept {
    order: VecDeque<String>,
    map: HashMap<String, (Arc<Engraved>, Option<eui_score::Paper>)>,
}

fn kept() -> &'static Mutex<Kept> {
    static KEPT_ENGRAVINGS: OnceLock<Mutex<Kept>> = OnceLock::new();
    KEPT_ENGRAVINGS.get_or_init(|| Mutex::new(Kept { order: VecDeque::new(), map: HashMap::new() }))
}

fn num(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
}

fn layout_of(v: Option<&Value>) -> Layout {
    let n = |k: &str| num(v.and_then(|v| v.get(k)));
    Layout {
        page_h: n("page_h"),
        top: n("top"),
        bottom: n("bottom"),
        left: n("left"),
        indent: n("indent"),
        gap: n("gap"),
        even_pages: v.and_then(|v| v.get("even_pages")).and_then(Value::as_bool).unwrap_or(false),
        systems_per_page: n("systems_per_page").filter(|s| *s >= 1.0).map(|s| s as usize),
        head_room: n("head_room").unwrap_or(0.0),
    }
}

fn key_of(src: &str, width: f64, l: &Layout) -> String {
    format!("{width}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{:?}|{}|{src}", l.page_h, l.top, l.bottom, l.left, l.indent, l.gap, l.even_pages, l.systems_per_page, l.head_room)
}

/// `"fit": true` in a request's `layout`.
fn fits(v: Option<&Value>) -> bool {
    v.and_then(|v| v.get("fit")).and_then(Value::as_bool).unwrap_or(false)
}

fn engraving(src: &str, width: f64, layout: &Layout) -> Result<Arc<Engraved>, String> {
    kept_or(key_of(src, width, layout), || Ok((eui_score::engrave(src, width, layout).map_err(|e| e.message)?, None))).map(|(eng, _)| eng)
}

/// The score as `pdf` prints it, with its sheet (`"fit": true`).
fn fitted(src: &str) -> Result<(Arc<Engraved>, Option<eui_score::Paper>), String> {
    kept_or(format!("fit|{src}"), || {
        let (eng, paper) = eui_score::engrave_fitted(src).map_err(|e| e.message)?;
        Ok((eng, Some(paper)))
    })
}

fn kept_or(key: String, make: impl FnOnce() -> Result<(Engraved, Option<eui_score::Paper>), String>) -> Result<(Arc<Engraved>, Option<eui_score::Paper>), String> {
    if let Ok(k) = kept().lock() {
        if let Some(hit) = k.map.get(&key) {
            return Ok(hit.clone());
        }
    }
    let (eng, paper) = make()?;
    let eng = (Arc::new(eng), paper);
    if let Ok(mut k) = kept().lock() {
        if !k.map.contains_key(&key) {
            k.order.push_back(key.clone());
            if k.order.len() > KEPT {
                if let Some(gone) = k.order.pop_front() {
                    k.map.remove(&gone);
                }
            }
        }
        k.map.insert(key, eng.clone());
    }
    Ok(eng)
}

fn text<'a>(req: &'a Value, key: &str) -> Result<&'a str, String> {
    req.get(key).and_then(Value::as_str).ok_or_else(|| format!("eui-score-server: \"{key}\" is a string"))
}

fn bars_json(bars: &[eui_score::measure::Bar], range: std::ops::Range<usize>) -> Value {
    Value::Array(
        bars[range]
            .iter()
            .map(|bar| {
                let items: Vec<Value> = bar
                    .items
                    .iter()
                    .map(|ev| {
                        let note = ev.k == eui_score::parse::Kind::Note;
                        json!({
                            "i": ev.i,
                            "k": if note { "note" } else { "rest" },
                            "x": ev.x,
                            "head_w": ev.head_w,
                            "heads": ev.heads.iter().map(|h| json!({"pos": h.pos})).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                json!({"number": bar.number, "x0": bar.x0, "x1": bar.x1, "items": items})
            })
            .collect(),
    )
}

/// What `eui_score_layout` answers, but for its `native`, `src`,
/// `width_ss` and `layout`, which the host adds from the request.
fn layout(req: &Value) -> Result<Value, String> {
    let src = text(req, "src")?;
    let made = if fits(req.get("layout")) {
        fitted(src)
    } else {
        let width = num(req.get("width")).ok_or("eui-score-server: layout needs a width")?;
        engraving(src, width, &layout_of(req.get("layout"))).map(|eng| (eng, None))
    };
    let (eng, sheet) = match made {
        Ok(made) => made,
        Err(message) => return Ok(json!({ "error": message })),
    };
    let systems: Vec<Value> = eng
        .systems
        .iter()
        .map(|sys| {
            let mut m = Map::new();
            m.insert("page".into(), json!(sys.page));
            m.insert("top".into(), json!(sys.top));
            m.insert("bottom".into(), json!(sys.bottom));
            m.insert("reach_hi".into(), json!(sys.reach_hi));
            m.insert("left".into(), json!(sys.left));
            m.insert("right".into(), json!(sys.right));
            if sys.multi {
                m.insert("offsets".into(), json!(sys.offsets));
                let staves: Vec<Value> = sys.lines.iter().enumerate().map(|(s, line)| json!({ "bars": bars_json(&eng.staves[s], line.bars.clone()) })).collect();
                m.insert("staves".into(), Value::Array(staves));
            } else if let Some(line) = sys.lines.first() {
                m.insert("bars".into(), bars_json(&eng.staves[0], line.bars.clone()));
            }
            Value::Object(m)
        })
        .collect();
    let pages: Vec<Value> = eng.pages.iter().map(|pg| json!({ "index": pg.index })).collect();
    let mut answer = json!({
        "systems": systems,
        "pages": pages,
        "height": eng.height,
        "width": eng.width,
        "left": eng.left,
        "paper": eng.paper,
    });
    if let (Some(sheet), Some(m)) = (sheet, answer.as_object_mut()) {
        m.insert("sheet".into(), json!({"w": sheet.w, "h": sheet.h, "left": sheet.left, "right": sheet.right, "top": sheet.top, "bottom": sheet.bottom, "indent": sheet.indent, "foot": sheet.foot()}));
    }
    Ok(answer)
}

/// A path as the host's canvases take it, without its ink, which the host
/// puts second: `[1, x, y, w, h]`, or `[5, cmd, args…]`.
fn path_json(p: &Path) -> Value {
    match p {
        Path::Rect([x, y, w, h]) => json!([1, x, y, w, h]),
        Path::Fill(cmds) => {
            let mut out = Vec::with_capacity(cmds.len() + 1);
            out.push(json!(5));
            let mut k = 0;
            while k < cmds.len() {
                let c = cmds[k];
                out.push(json!(c as i64));
                let args = match c as i64 {
                    0 | 1 => 2,
                    2 => 4,
                    3 => 6,
                    _ => 0,
                };
                for v in cmds.iter().skip(k + 1).take(args) {
                    out.push(json!(v));
                }
                k += 1 + args;
            }
            Value::Array(out)
        }
    }
}

fn bands_json(bands: &[eui_score::Band]) -> Value {
    Value::Array(
        bands
            .iter()
            .map(|bd| {
                json!({
                    "y": bd.y,
                    "h": bd.h,
                    "paths": bd.paths.iter().map(path_json).collect::<Vec<_>>(),
                    "ranges": bd.ranges.iter().map(|(item, r)| json!([item, r.start, r.end])).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

fn bands(req: &Value) -> Result<Value, String> {
    let src = text(req, "src")?;
    let width = num(req.get("width")).unwrap_or(75.0);
    let l = layout_of(req.get("layout"));
    let sp = num(req.get("sp")).ok_or("eui-score-server: bands needs px a staff space")?;
    let page = num(req.get("page")).unwrap_or(0.0).max(0.0) as usize;
    let total = num(req.get("total")).unwrap_or(0.0) as i64;
    let eng = if fits(req.get("layout")) { fitted(src)?.0 } else { engraving(src, width, &l)? };
    Ok(bands_json(&eui_score::bands(&eng, sp, page, total).map_err(|e| e.message)?))
}

fn midi(req: &Value) -> Result<Value, String> {
    let src = text(req, "src")?;
    let d = MidiOptions::default();
    let o = MidiOptions { bpm: num(req.get("bpm")).unwrap_or(d.bpm), beat: num(req.get("beat")).map_or(d.beat, |b| b as i64), program: num(req.get("program")).map_or(d.program, |p| p as i64) };
    Ok(json!(eui_score::midi(src, &o).map_err(|e| e.message)?))
}

fn pdf(req: &Value) -> Result<Value, String> {
    let src = text(req, "src")?;
    let title = req.get("title").and_then(Value::as_str).unwrap_or("");
    Ok(json!(eui_score::pdf(src, title).map_err(|e| e.message)?))
}

fn protocol(req: &Value) -> Result<Value, String> {
    Ok(eui_score::protocol(text(req, "src")?).map_or(Value::Null, |p| json!(p)))
}

/// The score drawn as bands for an EUI client too old to engrave it: on A4
/// when `a4`, else at `sp` px a staff space, cut into pages `page_h` px high
/// when it is given; `height` is the drawing's, in px.
fn picture(req: &Value) -> Result<Value, String> {
    let src = text(req, "src")?;
    let width = num(req.get("width")).unwrap_or(600.0);
    let page_index = num(req.get("page_index")).unwrap_or(0.0).max(0.0) as usize;
    let a4 = req.get("a4").and_then(Value::as_bool).unwrap_or(false);
    let (eng, sp, height) = if a4 {
        let paper = eui_score::Paper::a4();
        let eng = eui_score::engrave_a4(src).map_err(|e| e.message)?;
        let sp = width / paper.w;
        (eng, sp, (paper.h * sp).floor() as i64)
    } else {
        let sp = num(req.get("sp")).filter(|v| *v > 0.0).unwrap_or(8.0);
        let page_h = num(req.get("page_h")).filter(|v| *v > 0.0);
        let layout = Layout { page_h: page_h.map(|h| h / sp), ..Layout::default() };
        let eng = eui_score::engrave(src, width / sp, &layout).map_err(|e| e.message)?;
        let h = if page_h.is_some() {
            let page = page_index.min(eng.pages.len().saturating_sub(1));
            let bottom = eng.systems.iter().filter(|s| s.page == page).map(|s| s.bottom).fold(0.0_f64, f64::max);
            ((bottom + 3.0) * sp).floor() as i64
        } else {
            (eng.height * sp).ceil() as i64
        };
        (eng, sp, h)
    };
    let page = page_index.min(eng.pages.len().saturating_sub(1));
    let bands = eui_score::bands(&eng, sp, page, height).map_err(|e| e.message)?;
    Ok(json!({ "height": height, "bands": bands_json(&bands) }))
}

/// What a source says, for an editor that reads it back into its model: its
/// header, its staves — each one's events, `props` and `lyrics` — its
/// groups, and the first staff's events again as `events`. An event is
/// `{k, at}` and what its kind carries, under the names the catalogue's
/// own reader gave them: a note's `pitches` (`d`, `alter`), `base`, `dots`,
/// `tie`, `slur_on`, `slur_off`, `count`, and when there is one its
/// `voice`, `spacer`, `dyn`, `hairpin`, `hairpin_end`, `scripts`, `texts`
/// and `tuplet`; a clef's `v`, a key's `fifths`, a time's `n` and `d`, a bar
/// line's `v`, a tempo's `text`, `base` and `bpm`, a break's `page`. The
/// source is engraved first, so what the engraver would refuse — a note
/// past its bar line — is refused here, as `layout` refuses it.
fn parse(req: &Value) -> Result<Value, String> {
    let src = text(req, "src")?;
    if let Err(e) = eui_score::engrave(src, 100.0, &Layout::default()) {
        return Ok(json!({ "error": e.message }));
    }
    let parsed = match eui_score::parse::parse(src) {
        Ok(p) => p,
        Err(e) => return Ok(json!({ "error": e.message })),
    };
    let staves: Vec<Value> = parsed.staves.iter().map(staff_json).collect();
    let events = staves.first().and_then(|s| s.get("events")).cloned().unwrap_or_else(|| json!([]));
    let groups: Vec<Value> = parsed
        .groups
        .iter()
        .map(|g| {
            let kind = match g.kind {
                GroupKind::None => "none",
                GroupKind::Brace => "brace",
                GroupKind::Bracket => "bracket",
                GroupKind::Choir => "choir",
            };
            json!({ "kind": kind, "first": g.first, "last": g.last, "name": g.name, "short": g.short })
        })
        .collect();
    let header: Map<String, Value> = parsed.header.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    Ok(json!({ "header": header, "staves": staves, "groups": groups, "events": events }))
}

fn staff_json(stf: &Staff) -> Value {
    let p = &stf.props;
    let mut props = Map::new();
    let mut put = |k: &str, v: Value| {
        props.insert(k.into(), v);
    };
    if let Some(v) = &p.instrument_name {
        put("instrumentName", json!(v));
    }
    if let Some(v) = &p.short_instrument_name {
        put("shortInstrumentName", json!(v));
    }
    if let Some(v) = &p.midi_instrument {
        put("midiInstrument", json!(v));
    }
    if let Some(v) = p.midi_maximum_volume {
        put("midiMaximumVolume", json!(v));
    }
    if let Some(v) = p.midi_pan_position {
        put("midiPanPosition", json!(v));
    }
    let lyrics = stf.lyrics.as_ref().map_or(Value::Null, |sylls| Value::Array(sylls.iter().map(|sy| json!({ "text": sy.text, "hyphen": sy.hyphen, "extend": sy.extend })).collect()));
    // A staff shorter than the others is evened out with a spacer the
    // source does not hold (`i` usize::MAX): not read back.
    let events: Vec<Value> = stf.events.iter().filter(|ev| ev.i != usize::MAX).map(event_json).collect();
    json!({ "events": events, "props": props, "lyrics": lyrics })
}

/// A kind by the catalogue reader's name for it.
fn kind_name(k: &Kind) -> &'static str {
    match k {
        Kind::Note => "note",
        Kind::Rest => "rest",
        Kind::Clef => "clef",
        Kind::Key => "key",
        Kind::Time => "time",
        Kind::Bar => "bar",
        Kind::Tempo => "tempo",
        Kind::Break => "break",
        Kind::RepeatStart => "repeat_start",
        Kind::RepeatEnd => "repeat_end",
        Kind::VoltaStart => "volta_start",
        Kind::VoltaEnd => "volta_end",
        Kind::Compress => "compress",
        Kind::Voices => "voices",
        Kind::VoiceNext => "voice_next",
        Kind::VoicesEnd => "voices_end",
        Kind::Col => "col",
        Kind::Partial => "partial",
        Kind::CadenzaOn => "cadenza_on",
        Kind::CadenzaOff => "cadenza_off",
        Kind::Ottava => "ottava",
        Kind::Mark => "mark",
        Kind::Movement => "movement",
    }
}

/// A clef by its LilyPond name: the one `\clef` would be given for it.
fn clef_name(c: Clef) -> String {
    let base = match (c.sign, c.line) {
        (Sign::G, -4) => "french",
        (Sign::G, _) => "treble",
        (Sign::C, -4) => "soprano",
        (Sign::C, -2) => "mezzosoprano",
        (Sign::C, 2) => "tenor",
        (Sign::C, 4) => "baritone",
        (Sign::C, _) => "alto",
        (Sign::F, 0) => "varbaritone",
        (Sign::F, 4) => "subbass",
        (Sign::F, _) => "bass",
        (Sign::Percussion, _) => "percussion",
        (Sign::Tab, _) => "tab",
        (Sign::Rhythmic, _) => "percussion",
    };
    match c.octave {
        0 => base.to_owned(),
        o if o < 0 => format!("{base}_{}", if o == -1 { 8 } else { 15 }),
        o => format!("{base}^{}", if o == 1 { 8 } else { 15 }),
    }
}

fn event_json(ev: &Ev) -> Value {
    let mut m = Map::new();
    m.insert("k".into(), json!(kind_name(&ev.k)));
    m.insert("at".into(), json!(ev.at));
    match ev.k {
        Kind::Clef => {
            m.insert("v".into(), json!(clef_name(ev.clef)));
        }
        Kind::Key => {
            m.insert("fifths".into(), json!(ev.fifths));
        }
        Kind::Time => {
            m.insert("n".into(), json!(ev.time.0));
            m.insert("d".into(), json!(ev.time.1));
        }
        Kind::Bar => {
            m.insert("v".into(), json!(ev.v));
        }
        Kind::Tempo => {
            let t = ev.tempo.clone().unwrap_or_default();
            m.insert("text".into(), json!(t.text));
            m.insert("base".into(), json!(t.base));
            m.insert("bpm".into(), json!(t.bpm));
        }
        Kind::Break | Kind::Movement => {
            m.insert("page".into(), json!(ev.page));
        }
        Kind::Note | Kind::Rest => {
            m.insert("pitches".into(), Value::Array(ev.pitches.iter().map(|p| json!({ "d": p.d, "alter": p.alter })).collect()));
            m.insert("base".into(), json!(ev.base));
            m.insert("dots".into(), json!(ev.dots));
            m.insert("tie".into(), json!(ev.tie));
            m.insert("slur_on".into(), json!(ev.slur_on));
            m.insert("slur_off".into(), json!(ev.slur_off));
            m.insert("count".into(), json!(ev.count.max(1)));
            if let Some(v) = ev.voice {
                m.insert("voice".into(), json!(v));
            }
            if ev.spacer {
                m.insert("spacer".into(), json!(true));
            }
            if let Some(d) = &ev.dynamic {
                m.insert("dyn".into(), json!(d));
            }
            if let Some(h) = ev.hairpin {
                m.insert("hairpin".into(), json!(h.to_string()));
            }
            if ev.hairpin_end {
                m.insert("hairpin_end".into(), json!(true));
            }
            if !ev.scripts.is_empty() {
                m.insert("scripts".into(), Value::Array(ev.scripts.iter().map(|sc| json!({ "name": sc.name, "dir": sc.dir })).collect()));
            }
            if !ev.texts.is_empty() {
                m.insert("texts".into(), Value::Array(ev.texts.iter().map(|w| json!({ "text": w.text, "dir": w.dir })).collect()));
            }
            if let Some(t) = ev.tuplet {
                m.insert("tuplet".into(), json!({ "id": t.id, "n": t.n, "d": t.d }));
            }
        }
        _ => {}
    }
    Value::Object(m)
}

/// A formula (lang #1261): its box, its paths as the canvases take them,
/// and the same as SVG for a PDF. A refusal is an answer, not an `err`: the
/// catalogue throws it as `score()` throws a source it cannot read.
fn math(req: &Value) -> Result<Value, String> {
    let src = text(req, "src")?;
    let opts = eui_math::Options { display: req.get("display").and_then(Value::as_bool).unwrap_or(false), size: num(req.get("size")).unwrap_or(16.0) };
    let f = match eui_math::typeset(src, &opts) {
        Ok(f) => f,
        Err(e) => return Ok(json!({ "error": e.to_string() })),
    };
    let paths: Vec<Value> = f
        .paths
        .iter()
        .map(|p| match p {
            eui_math::Path::Rect(r) => path_json(&Path::Rect(*r)),
            eui_math::Path::Fill(c) => path_json(&Path::Fill(c.clone())),
        })
        .collect();
    Ok(json!({ "width": f.width, "height": f.height, "depth": f.depth, "paths": paths, "svg": eui_math::svg(&f) }))
}

/// One request, answered: `{"ok": …}` or `{"err": message}`.
pub fn answer(request: &str) -> String {
    let req: Value = match serde_json::from_str(request) {
        Ok(v) => v,
        Err(e) => return json!({ "err": format!("eui-score-server: the request is not JSON: {e}") }).to_string(),
    };
    let done = match req.get("fn").and_then(Value::as_str) {
        Some("layout") => layout(&req),
        Some("bands") => bands(&req),
        Some("midi") => midi(&req),
        Some("pdf") => pdf(&req),
        Some("protocol") => protocol(&req),
        Some("picture") => picture(&req),
        Some("parse") => parse(&req),
        Some("math") => math(&req),
        other => Err(format!("eui-score-server: no function {other:?}")),
    };
    match done {
        Ok(v) => json!({ "ok": v }).to_string(),
        Err(message) => json!({ "err": message }).to_string(),
    }
}

/// The version of the door this module speaks.
#[no_mangle]
pub extern "C" fn eui_abi() -> u32 {
    ABI
}

/// `len` bytes for the host to write a request into.
#[no_mangle]
pub extern "C" fn eui_alloc(len: u32) -> *mut u8 {
    Box::into_raw(vec![0u8; len as usize].into_boxed_slice()).cast::<u8>()
}

/// Gives back what `eui_alloc` or `eui_call` handed out.
///
/// # Safety
/// `ptr` and `len` are exactly what one of them gave, given back once.
#[no_mangle]
pub unsafe extern "C" fn eui_free(ptr: *mut u8, len: u32) {
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len as usize)));
}

/// Answers the JSON request at `ptr` (`len` bytes): the answer's pointer in
/// the high 32 bits, its length in the low ones, to be read then freed.
///
/// # Safety
/// `ptr` holds `len` bytes the host wrote, from `eui_alloc`.
#[no_mangle]
pub unsafe extern "C" fn eui_call(ptr: *const u8, len: u32) -> u64 {
    let request = std::str::from_utf8(std::slice::from_raw_parts(ptr, len as usize)).unwrap_or("");
    let out = answer(request).into_bytes().into_boxed_slice();
    let n = out.len();
    let p = Box::into_raw(out).cast::<u8>();
    ((p as usize as u64) << 32) | n as u64
}
