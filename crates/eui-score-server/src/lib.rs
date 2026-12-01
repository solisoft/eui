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
//! | `layout` | `src`, `width` (staff spaces), `layout` | what `eui_score_layout` reads: systems, pages, height, width, left, paper; or `{"error": …}` |
//! | `bands` | `src`, `width`, `layout`, `sp`, `page`, `total` | `[{y, h, paths, ranges}]`, a path `[1, x, y, w, h]` or `[5, cmd, args…]` |
//! | `midi` | `src`, `bpm`, `beat`, `program` | the file's bytes |
//! | `pdf` | `src`, `title` | the A4 PDF |
//! | `protocol` | `src` | the EUI protocol a client needs for it, or null |
//! | `picture` | `src`, `a4`, `width` (px), `sp`, `page_h`, `page_index` | `{height, bands}`: the score drawn for a client too old to engrave it |
//!
//! `eui_abi` says which version of this door a module speaks.

// The indices are the engraver's own (a system's staves, a line's bars, an
// outline's commands), as in eui-score; a request is JSON, read with `get`.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use eui_score::{Engraved, Layout, MidiOptions, Path};
use serde_json::{json, Map, Value};

/// The version of the door: raised when a request or an answer changes.
pub const ABI: u32 = 1;

/// The last engravings made, by source and layout: a page asks for an
/// engraving's layout, then for its bands.
const KEPT: usize = 16;

struct Kept {
    order: VecDeque<String>,
    map: HashMap<String, Arc<Engraved>>,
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

fn engraving(src: &str, width: f64, layout: &Layout) -> Result<Arc<Engraved>, String> {
    let key = key_of(src, width, layout);
    if let Ok(k) = kept().lock() {
        if let Some(hit) = k.map.get(&key) {
            return Ok(hit.clone());
        }
    }
    let eng = Arc::new(eui_score::engrave(src, width, layout).map_err(|e| e.message)?);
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
    let width = num(req.get("width")).ok_or("eui-score-server: layout needs a width")?;
    let l = layout_of(req.get("layout"));
    let eng = match engraving(src, width, &l) {
        Ok(eng) => eng,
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
    Ok(json!({
        "systems": systems,
        "pages": pages,
        "height": eng.height,
        "width": eng.width,
        "left": eng.left,
        "paper": eng.paper,
    }))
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
    let eng = engraving(src, width, &l)?;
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
