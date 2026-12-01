//! An engraving drawn as canvas paths (03 §1.1): staff lines, stems and bar
//! lines as rectangles (kind 1), everything curved as fills (kind 5), in
//! pixels at `sp` a staff space, rounded to the hundredth
//! (`eui_builders_score.sl`, "Drawing").

use std::cell::{Cell, RefCell};
use std::ops::Range;

use crate::engrave::{
    acc_name, barline_parts, barline_width, beam_levels, beam_y, church_width, clef_glyph, digits, flag_name, flags, head_name, key_cancel, part_width, rest_name, stem_x, time_glyph, time_width,
    y_of, Courtesy, Engraved, Line, System, GRACE_K,
};
use crate::glyphs::{glyph, glyphs, letters, Weight};
use crate::marks::{dyn_letters, figure_width, glyph_run_w, mark_em, ottava_em, rest_lift, run_em, verse_gap, voice_of, DynEl, MarkPlace, OttavaPlace, TempoMark, TupletPlace, Volta};
use crate::measure::{clef_mid, Bar, Beam, Opening};
use crate::parse::{modulo, ArpStyle, Clef, Ev, GraceKind, GroupKind, Kind, Run, Sign, StaffKind, Syllable};
use crate::text::{args_of, em, text_box, text_width};
use crate::RULE;

/// One canvas path, in pixels, without its colour.
#[derive(Debug, Clone, PartialEq)]
pub enum Path {
    /// Kind 1: a filled rectangle, `x y w h`.
    Rect([f64; 4]),
    /// Kind 5: a filled outline, its commands and their coordinates.
    Fill(Vec<f64>),
}

/// Where an item's paths are among a page's: its number among the notes
/// and rests of its staff's piece, and the range.
pub type Ranges = Vec<(usize, Range<usize>)>;

/// Each note head's paths: the item, the head's diatonic number, and the
/// range its glyph, accidental and dots take — what an editor colours to
/// show one note of a chord (03 §1.4).
pub type HeadRanges = Vec<(usize, i64, Range<usize>)>;

/// Each word's paths: the item it is written on, "text" (its words over or
/// under it, `^"…"`, `\markup …`, a chord diagram) or "lyric", which of them
/// (the word's index on the note, the verse), and the range — what an editor
/// hits to open a word where it is drawn (score #434).
pub type WordRanges = Vec<(usize, &'static str, usize, Range<usize>)>;

/// Each chord diagram's strings and frets, by the word it is: the item, the
/// word's index, and in the page's pixels the low E string's x, the nut's y,
/// the high E string's x and the last fret line's y, then the frets drawn and
/// the fret of the first row (score #436).
pub type FretGrids = Vec<(usize, usize, [f64; 6])>;

/// The most shapes one drawing may hold — a page's paths, a PDF's every
/// page — whatever the music: the backstop behind the reading's budget
/// (`written`), for what a weight missed. Calibrated in `tests/written.rs`.
pub const MAX_DRAWN: usize = 400_000;

/// The most coordinates those shapes may hold: what a PDF's size follows
/// (a trill's outline is a hundred, a staff line's rectangle four).
pub const MAX_DRAWN_POINTS: usize = 6_000_000;

/// What a drawing holds so far: its shapes and their coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Drawn {
    /// Paths.
    pub shapes: usize,
    /// Their coordinates.
    pub points: usize,
}

thread_local! {
    /// The drawing being made under [`drawing`]: what it holds, and whether
    /// it has gone past the backstop (none outside one).
    static DRAWN: Cell<Option<(Drawn, bool)>> = const { Cell::new(None) };
    /// What the last drawing held.
    static LAST: Cell<Drawn> = const { Cell::new(Drawn { shapes: 0, points: 0 }) };
}

/// `draw` run as one drawing, held to [`MAX_DRAWN`] and
/// [`MAX_DRAWN_POINTS`]: past them nothing more is kept — each shape is
/// counted as it is drawn, and the ones after the limit are not made — and
/// the drawing is refused.
pub(crate) fn drawing<T>(draw: impl FnOnce() -> T) -> Result<T, crate::ScoreError> {
    let outer = DRAWN.with(|d| d.replace(Some((Drawn::default(), false))));
    let out = draw();
    let (held, over) = DRAWN.with(|d| d.replace(outer)).unwrap_or_default();
    LAST.with(|l| l.set(held));
    if over {
        let what = if held.shapes > MAX_DRAWN { format!("{} shapes", crate::written::grouped(MAX_DRAWN)) } else { format!("{} points of outline", crate::written::grouped(MAX_DRAWN_POINTS)) };
        return crate::parse::refuse(format!("this music draws more than {what}; the engraver stops there"), 0);
    }
    Ok(out)
}

/// What the last drawing held: for a host's measurements and the tests.
pub fn last_drawn() -> Drawn {
    LAST.with(Cell::get)
}

/// The drawing has gone past the backstop: nothing more is made for it.
fn full() -> bool {
    DRAWN.with(|d| d.get().is_some_and(|(_, over)| over))
}

/// One shape of `points` coordinates more, if the drawing still has room.
fn room_for(points: usize) -> bool {
    DRAWN.with(|d| match d.get() {
        None => true,
        Some((_, true)) => false,
        Some((held, false)) => {
            let now = Drawn { shapes: held.shapes + 1, points: held.points.saturating_add(points) };
            let over = now.shapes > MAX_DRAWN || now.points > MAX_DRAWN_POINTS;
            d.set(Some((now, over)));
            !over
        }
    })
}

thread_local! {
    /// While `paths_words` draws: the words' ranges, as they are drawn.
    static WORDS: RefCell<Option<WordRanges>> = const { RefCell::new(None) };
    /// … and the chord diagrams' grids.
    static GRIDS: RefCell<Option<FretGrids>> = const { RefCell::new(None) };
    /// The grids drawn by the word being drawn, not yet given its item.
    static DRAWN_GRIDS: RefCell<Vec<[f64; 6]>> = const { RefCell::new(Vec::new()) };
}

/// A word drawn as `range` of the page's paths, kept while words are kept.
fn word_drawn(item: usize, kind: &'static str, index: usize, range: Range<usize>) {
    WORDS.with(|w| {
        if let Some(words) = w.borrow_mut().as_mut() {
            words.push((item, kind, index, range));
        }
    });
}

/// Page `page`'s paths as `page_paths_heads` draws them, with each word's
/// range and each chord diagram's grid.
pub fn page_paths_words(eng: &Engraved, sp: f64, page: usize, ranges: &mut Ranges, heads: &mut HeadRanges) -> (Vec<Path>, WordRanges, FretGrids) {
    WORDS.with(|w| *w.borrow_mut() = Some(Vec::new()));
    GRIDS.with(|g| *g.borrow_mut() = Some(Vec::new()));
    let paths = page_paths_heads(eng, sp, page, ranges, Some(heads));
    let words = WORDS.with(|w| w.borrow_mut().take()).unwrap_or_default();
    let grids = GRIDS.with(|g| g.borrow_mut().take()).unwrap_or_default();
    (paths, words, grids)
}

/// To the hundredth as Soli's `Float#round(2)` does it: on the shortest
/// decimal that reads back as `v`, halves away from zero — so 22.884999…
/// (written "22.884999999999998") is 22.88, where `(v * 100).round()`
/// would see 2288.5 and say 22.89.
pub(crate) fn r(v: f64) -> f64 {
    let x = v * 100.0;
    if ((x - x.trunc()).abs() - 0.5).abs() > 1e-6 || !v.is_finite() {
        return x.round() / 100.0;
    }
    let text = format!("{v}");
    let (whole, frac) = text.split_once('.').unwrap_or((&text, ""));
    if frac.len() <= 2 {
        return v;
    }
    let kept: String = format!("{whole}.{}", &frac[..2]);
    let base: f64 = kept.parse().unwrap_or(v);
    if frac.as_bytes()[2] < b'5' {
        return base;
    }
    let step = if v < 0.0 { -0.01 } else { 0.01 };
    format!("{:.2}", base + step).parse().unwrap_or(v)
}

/// A rectangle at least a px each way: a staff line or a stem drawn small
/// must not round away to nothing.
fn rect(x: f64, y: f64, w: f64, h: f64, sp: f64) -> Path {
    Path::Rect([r(x * sp), r(y * sp), r((w * sp).max(1.0)), r((h * sp).max(1.0))])
}

fn fill_k(cmds: &[f64], ox: f64, oy: f64, k: f64, sp: f64) -> Path {
    let mut out = Vec::with_capacity(cmds.len());
    let mut i = 0;
    while i < cmds.len() {
        let c = cmds[i];
        out.push(c);
        let args = args_of(c);
        for jj in 0..args {
            let v = cmds.get(i + 1 + jj).copied().unwrap_or(0.0);
            out.push(r(if jj % 2 == 0 { ox + v * k } else { oy + v * k } * sp));
        }
        i += 1 + args;
    }
    Path::Fill(out)
}

fn fill(cmds: &[f64], ox: f64, oy: f64, sp: f64) -> Path {
    fill_k(cmds, ox, oy, 1.0, sp)
}

/// Words as they were drawn, in pixels: what a PDF writes under their
/// outlines as text a reader selects, copies and searches.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Said {
    /// The words.
    pub text: String,
    /// Their face.
    pub weight: Weight,
    /// Where they start…
    pub x: f64,
    /// …on this baseline, y down.
    pub y: f64,
    /// Their em.
    pub size: f64,
    /// Drawn in grey: a page's header or footer ([`in_grey`]).
    pub grey: bool,
}

thread_local! {
    /// The words drawn while [`said`] listens; none otherwise.
    static SAID: RefCell<Option<Vec<Said>>> = const { RefCell::new(None) };
    /// What is drawn now is drawn in grey.
    static GREY: Cell<bool> = const { Cell::new(false) };
    /// The glyphs set in a font while [`typeset`] listens, and the glyphs
    /// it knows by their outlines; none otherwise.
    static TYPESET: RefCell<Option<Typeset>> = const { RefCell::new(None) };
}

/// `f`'s answer, what it draws marked grey.
pub(crate) fn in_grey<T>(f: impl FnOnce() -> T) -> T {
    let before = GREY.with(|g| g.replace(true));
    let out = f();
    GREY.with(|g| g.set(before));
    out
}

/// A glyph a font sets (score #1028): a music glyph by its SMuFL name, or a
/// letter of a face of the family the words are set in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GlyphKey {
    /// A music glyph.
    Music(&'static str),
    /// A letter.
    Letter(Weight, char),
}

/// A glyph set where its outline would have been drawn: its origin, in
/// pixels, y down, at `size` pixels a unit — a staff space for a music
/// glyph, an em for a letter.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placed {
    /// Which.
    pub key: GlyphKey,
    /// Its origin…
    pub x: f64,
    /// …on this baseline.
    pub y: f64,
    /// How large.
    pub size: f64,
    /// Drawn in grey.
    pub grey: bool,
}

/// What [`typeset`] gathers.
struct Typeset {
    /// Each glyph's and letter's outline, by where its commands are.
    known: std::collections::HashMap<usize, GlyphKey>,
    /// The glyphs set so far.
    placed: Vec<Placed>,
}

/// `f`'s answer, and every glyph it drew — the music's and the letters' —
/// set as a font sets it rather than drawn as an outline: a PDF's fonts,
/// embedded (score #1028). The words drawn are [`said`]'s, and are not
/// drawn either; what is neither (a beam, a slur, a staff line) is drawn as
/// before. Each glyph still counts what its outline would have against the
/// drawing's backstop.
pub(crate) fn typeset<T>(f: impl FnOnce() -> T) -> (T, Vec<Placed>) {
    let mut known = std::collections::HashMap::new();
    for (name, g) in glyphs() {
        if !g.fill.is_empty() {
            known.insert(g.fill.as_ptr() as usize, GlyphKey::Music(name.as_str()));
        }
    }
    let faces = letters();
    for weight in [Weight::Regular, Weight::Bold, Weight::Italic] {
        for (ch, l) in faces.face(weight) {
            if !l.f.is_empty() {
                known.insert(l.f.as_ptr() as usize, GlyphKey::Letter(weight, *ch));
            }
        }
    }
    let outer = TYPESET.with(|t| t.replace(Some(Typeset { known, placed: Vec::new() })));
    let out = f();
    let placed = TYPESET.with(|t| t.replace(outer)).map(|t| t.placed).unwrap_or_default();
    (out, placed)
}

/// Whether [`typeset`] listens.
fn typesetting() -> bool {
    TYPESET.with(|t| t.borrow().is_some())
}

/// The outline `cmds` set as a glyph at `(x, y)` px, `size` px a unit, when
/// [`typeset`] listens and knows it — or, past the backstop, not drawn at
/// all; false when it is to be drawn as an outline.
fn set_glyph(cmds: &[f64], x: f64, y: f64, size: f64) -> bool {
    TYPESET.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return false };
        let Some(key) = t.known.get(&(cmds.as_ptr() as usize)).copied() else { return false };
        if room_for(cmds.len()) {
            t.placed.push(Placed { key, x, y, size, grey: GREY.with(Cell::get) });
        }
        true
    })
}

/// `f`'s answer, and every word drawn while it ran.
pub(crate) fn said<T>(f: impl FnOnce() -> T) -> (T, Vec<Said>) {
    SAID.with(|s| *s.borrow_mut() = Some(Vec::new()));
    let out = f();
    let words = SAID.with(|s| s.borrow_mut().take()).unwrap_or_default();
    (out, words)
}

/// A staff drawn at a scale (score #407): laid out at the usual size, each
/// thing on it drawn `s` times as large — up and down from the staff's top
/// line, and across from its own place: a note's from where it stands, so
/// that it keeps the system's column; the clef, key and metre from the
/// line's start. What stands between them (bar lines, the staff's lines'
/// ends) stays where it is.
struct Scale {
    /// The staff's top line.
    top: f64,
    /// How large.
    s: f64,
    /// Where each thing's ink is across, `(from, to)`, and its place.
    spans: Vec<(f64, f64, f64)>,
}

impl Scale {
    fn x(&self, x: f64) -> f64 {
        self.spans.iter().find(|sp| x >= sp.0 && x <= sp.1).map_or(x, |sp| sp.2 + (x - sp.2) * self.s)
    }

    fn y(&self, y: f64) -> f64 {
        self.top + (y - self.top) * self.s
    }
}

/// A staff's scale, and where its notes stand, for its line `line`.
fn scale_of(bars: &[Bar], line: &Line, top: f64) -> Option<Scale> {
    let s = line.scale?;
    let mut spans = Vec::new();
    for (bi, b) in line.bars.clone().enumerate() {
        let bar = &bars[b];
        for ev in &bar.items {
            spans.push((ev.x - ev.left - 0.05, ev.x + ev.right + 0.05, ev.x));
        }
        // A clef, a key or a metre at the bar's start: from its bar line.
        if bi > 0 && bar.changes.any() {
            let music = bar.items.iter().map(|ev| ev.x - ev.left).fold(f64::INFINITY, f64::min);
            if music.is_finite() {
                spans.push((bar.x0 + 0.05, music, bar.x0));
            }
        }
    }
    spans.push((line.left, line.prefix, line.left));
    Some(Scale { top, s, spans })
}

thread_local! {
    /// Glyphs and words drawn as their boxes, not their outlines: while a
    /// skyline is made of them ([`line_paths`]).
    static BOXES: Cell<bool> = const { Cell::new(false) };
}

/// A box from `(x0, y0)` to `(x1, y1)`, in spaces, at `sp` px a space.
fn bbox_path(x0: f64, y0: f64, x1: f64, y1: f64, sp: f64) -> Path {
    Path::Rect([x0 * sp, y0 * sp, (x1 - x0) * sp, (y1 - y0) * sp])
}

struct Pen<'a> {
    paths: &'a mut Vec<Path>,
    sp: f64,
    /// Where each head was drawn, when somebody asked.
    heads: Option<&'a mut HeadRanges>,
    /// The scale of the staff being drawn, when it is not 1.
    scale: Option<Scale>,
}

impl Pen<'_> {
    fn push(&mut self, p: Path) {
        let points = match &p {
            Path::Rect(_) => 4,
            Path::Fill(cmds) => cmds.len(),
        };
        if room_for(points) {
            self.paths.push(p);
        }
    }

    /// A point of the drawing in the page's pixels, as the staff's scale puts it.
    fn point(&self, x: f64, y: f64) -> (f64, f64) {
        match &self.scale {
            Some(sc) => (sc.x(x) * self.sp, sc.y(y) * self.sp),
            None => (x * self.sp, y * self.sp),
        }
    }

    fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if full() {
            return;
        }
        let sp = self.sp;
        let (x, y, w, h) = match &self.scale {
            Some(sc) => {
                let (x0, y0, x1, y1) = (sc.x(x), sc.y(y), sc.x(x + w), sc.y(y + h));
                (x0, y0, x1 - x0, y1 - y0)
            }
            None => (x, y, w, h),
        };
        self.push(rect(x, y, w, h, sp));
    }

    fn fill(&mut self, cmds: &[f64], ox: f64, oy: f64) {
        if full() {
            return;
        }
        let sp = self.sp;
        match &self.scale {
            Some(sc) => {
                // Each point where the staff's scale puts it.
                let mut out = Vec::with_capacity(cmds.len());
                let mut i = 0;
                while i < cmds.len() {
                    let c = cmds[i];
                    out.push(c);
                    let args = args_of(c);
                    for jj in (0..args).step_by(2) {
                        let vx = cmds.get(i + 1 + jj).copied().unwrap_or(0.0);
                        let vy = cmds.get(i + 2 + jj).copied().unwrap_or(0.0);
                        out.push(r(sc.x(ox + vx) * sp));
                        out.push(r(sc.y(oy + vy) * sp));
                    }
                    i += 1 + args;
                }
                self.push(Path::Fill(out));
            }
            None => self.push(fill(cmds, ox, oy, sp)),
        }
    }

    /// An outline at `k` times its size, its origin at `(x, y)`: a glyph, a
    /// letter.
    fn outline(&mut self, cmds: &[f64], x: f64, y: f64, k: f64) {
        if full() {
            return;
        }
        let sp = self.sp;
        let (x, y, k) = match &self.scale {
            Some(sc) => (sc.x(x), sc.y(y), k * sc.s),
            None => (x, y, k),
        };
        if BOXES.with(Cell::get) {
            // For a skyline: its box, not its outline.
            let (x0, y0, x1, y1) = cmds_box(cmds);
            self.push(bbox_path(x + x0 * k, y + y0 * k, x + x1 * k, y + y1 * k, sp));
            return;
        }
        // In a PDF's font, counted as its outline would be.
        if !cmds.is_empty() && set_glyph(cmds, x * sp, y * sp, k * sp) {
            return;
        }
        self.push(fill_k(cmds, x, y, k, sp));
    }

    fn glyph(&mut self, name: &str, x: f64, y: f64) {
        self.outline(&glyph(name).fill, x, y, 1.0);
    }

    /// A glyph at `k` times its size, its origin where the full-size one's is.
    fn glyph_k(&mut self, name: &str, x: f64, y: f64, k: f64) {
        self.outline(&glyph(name).fill, x, y, k);
    }

    /// `words` on a baseline at `y` from `x`; answers where they end.
    fn text(&mut self, words: &str, weight: Weight, x: f64, y: f64, em: f64) -> f64 {
        if let Some(sc) = self.scale.take() {
            // At the staff's scale, from where its start is put.
            let (sx, sy, s) = (sc.x(x), sc.y(y), sc.s);
            let end = self.text(words, weight, sx, sy, em * s);
            self.scale = Some(sc);
            return x + (end - sx) / s;
        }
        if !words.trim().is_empty() {
            let sp = self.sp;
            SAID.with(|s| {
                if let Some(list) = s.borrow_mut().as_mut() {
                    list.push(Said { text: words.to_string(), weight, x: x * sp, y: y * sp, size: em * sp, grey: GREY.with(Cell::get) });
                }
            });
        }
        // Set in a PDF's font (score #1028): the words are said, and only
        // counted here as their outlines would be.
        let set = typesetting() && !BOXES.with(Cell::get) && SAID.with(|s| s.borrow().is_some());
        let face = letters().face(weight);
        let k = em / 1000.0;
        let mut at = x;
        for ch in words.chars() {
            match face.get(&ch) {
                Some(g) => {
                    if set {
                        if !g.f.is_empty() {
                            room_for(g.f.len());
                        }
                    } else if !g.f.is_empty() {
                        let sp = self.sp;
                        if BOXES.with(Cell::get) {
                            let (x0, y0, x1, y1) = cmds_box(&g.f);
                            self.push(bbox_path(at + x0 * k, y + y0 * k, at + x1 * k, y + y1 * k, sp));
                        } else {
                            self.push(fill_k(&g.f, at, y, k, sp));
                        }
                    }
                    at += g.a * k;
                }
                None => at += 0.25 * em,
            }
        }
        at
    }
}

/// The paths of page `page`: its titles if it is the first, its number if
/// it is not, and its systems. `ranges` gets where each item's paths are.
pub fn page_paths(eng: &Engraved, sp: f64, page: usize, ranges: &mut Ranges) -> Vec<Path> {
    page_paths_heads(eng, sp, page, ranges, None)
}

/// [`page_paths`], and where each head was drawn.
pub fn page_paths_heads(eng: &Engraved, sp: f64, page: usize, ranges: &mut Ranges, mut heads: Option<&mut HeadRanges>) -> Vec<Path> {
    let mut paths = head_paths(eng, sp, page);
    for sys in &eng.systems {
        if sys.page == page {
            draw_system_heads(&mut paths, eng, sys, sys.top, sp, ranges, heads.as_deref_mut());
        }
    }
    draw_after(&mut paths, eng, sp, page, 0.0, None);
    paths
}

/// The words written outside the music on page `page` (score #1031,
/// #1025), `up` staff spaces higher than the page has them: in a band's
/// own frame — those whose ink reaches into the band `tall` staff spaces
/// high, where one is given; a band clips what it draws to its box, so
/// words two bands share are drawn in both and meet where they were.
fn draw_after(paths: &mut Vec<Path>, eng: &Engraved, sp: f64, page: usize, up: f64, tall: Option<f64>) {
    let mut pen = Pen { paths, sp, heads: None, scale: None };
    for w in eng.after.iter().filter(|w| w.page == page) {
        let (top, bottom) = (w.y - w.em - up, w.y + 0.4 * w.em - up);
        if tall.is_none_or(|tall| bottom >= 0.0 && top <= tall) {
            pen.text(&w.text, w.weight, w.x, w.y - up, w.em);
        }
    }
}

/// One canvas of a page: the titles (or the page number), or a system.
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    /// Its top, px from the page's.
    pub y: i64,
    /// Its height, px.
    pub h: i64,
    /// Its paths, in its own frame.
    pub paths: Vec<Path>,
    /// Where each item's paths are among them.
    pub ranges: Ranges,
}

/// Page `page` cut into bands, one canvas each — the titles, then each
/// system drawn with its staff's top line a whole number of pixels down —
/// their heights adding up to `total` px (`score_bands`). A band's paths
/// depend on nothing but its own system, so an edit changes only the band
/// it is in.
pub fn bands(eng: &Engraved, sp: f64, page: usize, total: i64) -> Vec<Band> {
    let systems: Vec<&System> = eng.systems.iter().filter(|s| s.page == page).collect();
    let starts: Vec<(&System, i64, i64)> = systems
        .iter()
        .map(|sys| {
            let pad = (-sys.reach_hi * sp).ceil() as i64 + 2;
            (*sys, pad, (sys.top * sp + 0.5).floor() as i64 - pad)
        })
        .collect();
    let first_y = starts.first().map_or(total, |s| s.2.max(0));
    let mut out = vec![Band { y: 0, h: first_y, paths: head_paths(eng, sp, page), ranges: Vec::new() }];
    for (k, (sys, pad, start)) in starts.into_iter().enumerate() {
        let prev_y = out.last().map_or(0, |b| b.y);
        let y = if k == 0 { first_y } else { start.max(prev_y) };
        if let Some(last) = out.last_mut() {
            last.h = y - last.y;
        }
        if sys.multi {
            for piece in staff_bands(eng, sys, pad, sp) {
                let at = y + piece.cut;
                if piece.cut > 0 {
                    if let Some(last) = out.last_mut() {
                        last.h = at - last.y;
                    }
                }
                out.push(Band { y: at, h: 0, paths: piece.paths, ranges: piece.ranges });
            }
            continue;
        }
        let mut paths = Vec::new();
        let mut ranges = Vec::new();
        draw_system(&mut paths, eng, sys, pad as f64 / sp, sp, &mut ranges);
        out.push(Band { y, h: 0, paths, ranges });
    }
    if let Some(last) = out.last_mut() {
        last.h = (total - last.y).max(0);
    }
    // The words outside the music, in the bands they fall in.
    for band in &mut out {
        draw_after(&mut band.paths, eng, sp, page, band.y as f64 / sp, Some(band.h as f64 / sp));
    }
    out
}

/// One staff's band of a system of several: its top, px below the
/// system's, its paths and where each item's are among them.
struct Piece {
    cut: i64,
    paths: Vec<Path>,
    ranges: Ranges,
}

/// A system of several staves as a band a staff (`score_staff_bands`), so
/// that an edit on one staff resends that staff's band and no other. The
/// system is drawn once, as one band would draw it; each staff's band is
/// cut half way between its staff's lowest ink and the next one's highest,
/// and takes its staff's paths and whatever else reaches into it — the bar
/// lines a brace or a bracket draws down from the staff above, the brace,
/// the bracket, the names — moved to its own top: the canvas clips each to
/// its box, and the shares meet where they were.
fn staff_bands(eng: &Engraved, sys: &System, pad: i64, sp: f64) -> Vec<Piece> {
    let n = sys.lines.len();
    let top = pad as f64 / sp;
    let mut paths = Vec::new();
    let mut ranges: Ranges = Vec::new();
    let mut starts = Vec::with_capacity(n + 1);
    for (s, line) in sys.lines.iter().enumerate() {
        starts.push(paths.len());
        let offset = sys.offsets.get(s).copied().unwrap_or(0.0);
        if let Some(bars) = eng.staves.get(s).filter(|_| !line.hidden) {
            draw_line(&mut paths, bars, line, top + offset, sp, &mut ranges, None);
        }
    }
    starts.push(paths.len());
    let mut pen = Pen { paths: &mut paths, sp, heads: None, scale: None };
    draw_groups(&mut pen, eng, sys, top);
    for c in &sys.cross {
        pen.fill(c, 0.0, top);
    }
    let tops: Vec<f64> = (0..n).map(|s| pad as f64 + sys.offsets.get(s).copied().unwrap_or(0.0) * sp).collect();
    let reaches: Vec<(f64, f64)> = sys.lines.iter().enumerate().map(|(s, line)| eng.staves.get(s).map_or((0.0, 4.0), |bars| crate::engrave::line_reach(bars, line))).collect();
    let mut cuts: Vec<i64> = vec![0];
    for s in 1..n {
        let a = tops[s - 1] + reaches[s - 1].1 * sp;
        let b = tops[s] + reaches[s].0 * sp;
        let prev = cuts.last().copied().unwrap_or(0);
        cuts.push((prev + 1).max(((a + b) / 2.0).floor() as i64));
    }
    let mut out = Vec::with_capacity(n);
    for s in 0..n {
        let first = starts[s];
        let upto = starts[s + 1];
        let cut = cuts[s];
        let bottom = if s + 1 < n { cuts[s + 1] - cut } else { -1 };
        let mut mine: Vec<Path> = paths.get(first..upto).unwrap_or(&[]).iter().map(|pa| moved(pa, cut)).collect();
        for (j, pa) in paths.iter().enumerate() {
            if j >= first && j < upto {
                continue;
            }
            let pa = moved(pa, cut);
            if meets(&pa, bottom) {
                mine.push(pa);
            }
        }
        let own: Ranges = ranges.iter().filter(|(_, r)| r.start >= first && r.end <= upto).map(|(item, r)| (*item, (r.start - first)..(r.end - first))).collect();
        out.push(Piece { cut, paths: mine, ranges: own });
    }
    out
}

/// A path moved `dy` px up, to the hundredth as every path is.
fn moved(pa: &Path, dy: i64) -> Path {
    let dy = dy as f64;
    match pa {
        Path::Rect([x, y, w, h]) => Path::Rect([*x, r(y - dy), *w, *h]),
        Path::Fill(cmds) => {
            let mut out = Vec::with_capacity(cmds.len());
            let mut i = 0;
            while i < cmds.len() {
                let c = cmds[i];
                out.push(c);
                let args = args_of(c);
                for jj in 0..args {
                    let v = cmds.get(i + 1 + jj).copied().unwrap_or(0.0);
                    out.push(if jj % 2 == 1 { r(v - dy) } else { v });
                }
                i += 1 + args;
            }
            Path::Fill(out)
        }
    }
}

/// Whether a path reaches into a band `bottom` px tall (-1: no bottom).
fn meets(pa: &Path, bottom: i64) -> bool {
    let (lo, hi) = match pa {
        Path::Rect([_, y, _, h]) => (*y, y + h),
        Path::Fill(cmds) => {
            let mut lo = 0.0;
            let mut hi = 0.0;
            let mut first = true;
            let mut i = 0;
            while i < cmds.len() {
                let args = args_of(cmds[i]);
                for jj in 0..args {
                    if jj % 2 == 1 {
                        let v = cmds.get(i + 1 + jj).copied().unwrap_or(0.0);
                        lo = if first { v } else { f64::min(lo, v) };
                        hi = if first { v } else { f64::max(hi, v) };
                        first = false;
                    }
                }
                i += 1 + args;
            }
            (lo, hi)
        }
    };
    hi >= 0.0 && (bottom < 0 || lo <= bottom as f64)
}

/// A page's titles if it is the first, its number if it is numbered.
pub fn head_paths(eng: &Engraved, sp: f64, page: usize) -> Vec<Path> {
    let mut paths = Vec::new();
    let mut pen = Pen { paths: &mut paths, sp, heads: None, scale: None };
    let left = eng.left;
    draw_titles(&mut pen, eng, page);
    // No number over the titles, where title pages put them on a later page.
    if page > 0 && eng.numbered && (page != eng.head_page || eng.header.lines.is_empty()) {
        let number = (page + 1).to_string();
        let e = em(0.0);
        let nx = if (page + 1) % 2 == 1 { left + eng.width - text_width(&number, Weight::Regular, e) } else { left };
        pen.text(&number, Weight::Regular, nx, 2.83 + 0.72 * e, e);
    }
    paths
}

fn draw_titles(pen: &mut Pen, eng: &Engraved, page: usize) {
    if page != eng.head_page {
        return;
    }
    let margin = if !eng.pages.is_empty() && eng.paper.is_some() { 2.83 + eng.head_room } else { 1.0 };
    for line in &eng.header.lines {
        for cell in &line.cells {
            pen.text(&cell.text, cell.weight, eng.left + cell.x, margin + line.y, cell.em);
        }
    }
}

/// Page `page` as the PDF prints it: its titles if it is the first and its
/// systems, with no number at the top — the footer carries it.
pub fn print_paths(eng: &Engraved, sp: f64, page: usize) -> Vec<Path> {
    let mut paths = Vec::new();
    draw_titles(&mut Pen { paths: &mut paths, sp, heads: None, scale: None }, eng, page);
    for sys in &eng.systems {
        if sys.page == page {
            draw_system(&mut paths, eng, sys, sys.top, sp, &mut Vec::new());
        }
    }
    draw_after(&mut paths, eng, sp, page, 0.0, None);
    paths
}

/// The footer of page `page` of `count`, its baseline at `y`: `title` at the
/// left, cut short with an ellipsis where it would reach the number, and
/// `n / count` at the right, two steps smaller than the music's words.
pub fn foot_paths(eng: &Engraved, sp: f64, page: usize, count: usize, title: &str, y: f64) -> Vec<Path> {
    let mut paths = Vec::new();
    let mut pen = Pen { paths: &mut paths, sp, heads: None, scale: None };
    let e = em(-2.0);
    let number = format!("{} / {count}", page + 1);
    let number_w = text_width(&number, Weight::Regular, e);
    pen.text(&number, Weight::Regular, eng.left + eng.width - number_w, y, e);
    let room = eng.width - number_w - e;
    let mut words = title.to_string();
    if text_width(&words, Weight::Regular, e) > room {
        let mut kept: Vec<char> = title.chars().collect();
        loop {
            kept.pop();
            words = kept.iter().collect::<String>() + "\u{2026}";
            if kept.is_empty() || text_width(&words, Weight::Regular, e) <= room {
                break;
            }
        }
    }
    pen.text(&words, Weight::Regular, eng.left, y, e);
    paths
}

/// `words` from `x` on the baseline `y`, an em of `e`: a header's, a
/// footer's, the copyright's.
pub(crate) fn words_paths(sp: f64, words: &str, x: f64, y: f64, e: f64) -> Vec<Path> {
    let mut paths = Vec::new();
    Pen { paths: &mut paths, sp, heads: None, scale: None }.text(words, Weight::Regular, x, y, e);
    paths
}

/// `words` cut short with an ellipsis where they would be wider than
/// `room`, at an em of `e`.
pub(crate) fn cut_to(words: &str, room: f64, e: f64) -> String {
    if text_width(words, Weight::Regular, e) <= room {
        return words.to_string();
    }
    let mut kept: Vec<char> = words.chars().collect();
    loop {
        kept.pop();
        let cut = kept.iter().collect::<String>() + "\u{2026}";
        if kept.is_empty() || text_width(&cut, Weight::Regular, e) <= room {
            return cut;
        }
    }
}

/// One system with its first staff's top line at `top`.
pub fn draw_system(paths: &mut Vec<Path>, eng: &Engraved, sys: &System, top: f64, sp: f64, ranges: &mut Ranges) {
    draw_system_heads(paths, eng, sys, top, sp, ranges, None);
}

fn draw_system_heads(paths: &mut Vec<Path>, eng: &Engraved, sys: &System, top: f64, sp: f64, ranges: &mut Ranges, mut heads: Option<&mut HeadRanges>) {
    if sys.multi {
        for (s, line) in sys.lines.iter().enumerate() {
            if line.hidden {
                continue;
            }
            draw_line(paths, &eng.staves[s], line, top + sys.offsets[s], sp, ranges, heads.as_deref_mut());
        }
        let mut pen = Pen { paths, sp, heads: None, scale: None };
        draw_groups(&mut pen, eng, sys, top);
        for c in &sys.cross {
            pen.fill(c, 0.0, top);
        }
        return;
    }
    draw_line(paths, &eng.staves[0], &sys.lines[0], top, sp, ranges, heads);
}

/// A staff's line alone, its top line at 0, at `sp` px a space, without the
/// bar lines a group draws down to the next staff: what its skyline is
/// made of (`crate::vertical`).
pub(crate) fn line_paths(bars: &[Bar], line: &Line, sp: f64) -> Vec<Path> {
    let mut paths = Vec::new();
    let before = BOXES.with(|b| b.replace(true));
    draw_line(&mut paths, bars, line, 0.0, sp, &mut Vec::new(), None);
    BOXES.with(|b| b.set(before));
    paths
}

/// A fill's commands' box: `(x0, y0, x1, y1)`.
pub(crate) fn cmds_box(cmds: &[f64]) -> (f64, f64, f64, f64) {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut i = 0;
    while i < cmds.len() {
        let args = args_of(cmds[i]);
        let mut k = 0;
        while k + 1 < args {
            if let (Some(&x), Some(&y)) = (cmds.get(i + 1 + k), cmds.get(i + 2 + k)) {
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
            k += 2;
        }
        i += 1 + args;
    }
    if x0 > x1 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    (x0, y0, x1, y1)
}

/// A clef's origin: the line it marks — a tablature's in the middle of its
/// six strings.
fn clef_y(clef: Clef) -> f64 {
    if clef.sign == Sign::Tab {
        return crate::engrave::staff_height(StaffKind::Tab) / 2.0;
    }
    y_of(clef.line)
}

/// A head's glyph: a drum's cross or circled cross, or the value's.
fn head_glyph(base: i64, style: &str) -> &'static str {
    match (style, base) {
        ("X" | "CircleX", 1) => "noteheadXWhole",
        ("X" | "CircleX", 2) => "noteheadXHalf",
        ("X", _) => "noteheadXBlack",
        ("CircleX", _) => "noteheadCircleX",
        ("Harmonic", _) => "noteheadDiamondWhite",
        _ => head_name(base),
    }
}

/// A clef at `x`, and the 8 or 15 of one that moves the music an octave or
/// two: in italic, small, centred under its foot or over its head, as
/// LilyPond's `ClefModifier` sets it.
fn draw_clef(pen: &mut Pen, clef: Clef, x: f64, top: f64) {
    if clef.sign == Sign::Rhythmic {
        return;
    }
    draw_clef_as(pen, clef, clef_glyph(clef), x, top);
}

/// A clef in the glyph given: its own, or the smaller one of a change in
/// the middle of a bar.
fn draw_clef_as(pen: &mut Pen, clef: Clef, name: &str, x: f64, top: f64) {
    let g = glyph(name);
    let y = top + clef_y(clef);
    pen.glyph(name, x, y);
    if clef.octave == 0 {
        return;
    }
    let e = em(-4.0);
    let figure = if clef.octave.abs() == 1 { "8" } else { "15" };
    let w = text_width(figure, Weight::Italic, e);
    let fx = x + (g.bbox[0] + g.bbox[2]) / 2.0 - w / 2.0;
    let base = if clef.octave < 0 { y + g.bbox[3] + 0.1 + digit_height(e) } else { y + g.bbox[1] - 0.1 };
    pen.text(figure, Weight::Italic, fx, base, e);
}

fn draw_line(paths: &mut Vec<Path>, bars: &[Bar], line: &Line, top: f64, sp: f64, ranges: &mut Ranges, heads: Option<&mut HeadRanges>) {
    let mut pen = Pen { paths, sp, heads, scale: None };
    let right = line.right;
    let left = line.left;
    if line.kind == StaffKind::Figures {
        // The figures, each line under the one above, centred on its note.
        let e = crate::engrave::figure_em();
        for b in line.bars.clone() {
            for ev in &bars[b].items {
                let from_k = pen.paths.len();
                let mid = ev.x + ev.head_w.unwrap_or(0.0) / 2.0;
                for (k, runs) in ev.figures.iter().enumerate() {
                    let w = crate::marks::runs_width(runs, e);
                    draw_runs(&mut pen, runs, mid - w / 2.0, top + crate::engrave::figure_line(k), e);
                }
                ranges.push((ev.i, from_k..pen.paths.len()));
            }
        }
        return;
    }
    if matches!(line.kind, StaffKind::ChordNames | StaffKind::FretBoards) {
        // The chords' names, and nothing else: no lines, no bar lines.
        for b in line.bars.clone() {
            for ev in &bars[b].items {
                let from_k = pen.paths.len();
                draw_runs(&mut pen, &ev.chord_name, ev.x, top + crate::engrave::CHORD_BASE, crate::engrave::chord_em());
                ranges.push((ev.i, from_k..pen.paths.len()));
            }
        }
        return;
    }
    // A smaller (or larger) staff: everything on it at its scale.
    pen.scale = scale_of(bars, line, top);
    if line.kind == StaffKind::Ossia {
        draw_ossia(&mut pen, bars, line, top, ranges);
        return;
    }
    let tab = line.kind.strings().is_some();
    let first = &bars[line.bars.start];
    // The staff's settings where the line starts: `\omit Staff.StaffSymbol`,
    // `Clef`, `KeySignature`, `BarNumber` …
    let look = first.items.first().map(|ev| ev.look.clone()).unwrap_or_default();
    if tab {
        draw_strings(&mut pen, bars, line, top);
    } else if line.kind == StaffKind::Rhythmic && !look.omitted("StaffSymbol") {
        // One line, the middle one (score #1026).
        pen.rect(left, top + 2.0 - RULE.staff / 2.0, right - left, RULE.staff);
    } else if !look.omitted("StaffSymbol") {
        for i in 0..5 {
            pen.rect(left, top + i as f64 - RULE.staff / 2.0, right - left, RULE.staff);
        }
    }
    // Never over the piece's first bar, which has no bar line to stand on.
    if line.staff_index.unwrap_or(0) == 0 && !first.first && crate::look::bar_number_shown(&look, first.number, true, first.number <= 1) && first.number >= 1 {
        let e = em(-2.0);
        let number = first.number.to_string();
        let number_x = if line.staff_index.is_some() { left } else { left - text_width(&number, Weight::Regular, e) - 0.2 };
        pen.text(&number, Weight::Regular, number_x, top - 1.6, e);
    }
    let mut x = left + 0.8;
    if let Some(strings) = line.kind.strings().filter(|n| *n != 6 && !look.omitted("Clef")) {
        // A tablature of fewer strings: its sign in the middle of them, as
        // much smaller as they are fewer (score #1032).
        let height = crate::engrave::staff_height(line.kind);
        pen.glyph_k(clef_glyph(first.clef), x, top + height / 2.0, (strings as f64 / 6.0).clamp(0.6, 1.2));
    } else if !look.omitted("Clef") {
        draw_clef(&mut pen, first.clef, x, top);
    }
    x += line.clef_w.unwrap_or(crate::engrave::clef_advance(first.clef)) + 1.0;
    let keyed = !look.omitted("KeySignature");
    if tab {
        // A tablature's frets say what a key and a metre would.
    } else if let Some(key_w) = line.key_w {
        if first.fifths != 0 && keyed {
            draw_key(&mut pen, first.fifths, first.clef, x, top, false, 0);
        }
        if key_w > 0.0 {
            x += key_w + 0.8;
        }
    } else if first.fifths != 0 {
        x = if keyed { draw_key(&mut pen, first.fifths, first.clef, x, top, false, 0) } else { x + crate::engrave::key_width(first.fifths) } + 0.8;
    }
    if (first.first || first.changes.time) && !tab {
        draw_time(&mut pen, first.time, first.time_parts, x, top);
    }
    // A skyline's line stops at its own staff (`line_paths`).
    let connect_down = if BOXES.with(Cell::get) { 0.0 } else { line.connect_down };
    let down = connect_down + crate::engrave::staff_height(line.kind) - 4.0;
    for (bi, b) in line.bars.clone().enumerate() {
        let bar = &bars[b];
        let bar_look = bar.items.first().map(|ev| ev.look.clone()).unwrap_or_default();
        if bi > 0 && !tab {
            draw_changes(&mut pen, &bar.opening(), bar.x0, top, &bar_look);
        }
        // A bar's number in the line, where `barNumberVisibility` and
        // `BarNumber.break-visibility` show it: over its bar line.
        if bi > 0 && line.staff_index.unwrap_or(0) == 0 && crate::look::bar_number_shown(&bar_look, bar.number, false, bar.first || bar.number <= 1) && bar.number >= 1 {
            let e = em(-2.0);
            let number = bar.number.to_string();
            let bl = barline_width(bars[b - 1].drawn());
            pen.text(&number, Weight::Regular, bar.x0 - bl / 2.0 - text_width(&number, Weight::Regular, e) / 2.0, top - 1.6, e);
        }
        let no_bar_line = bar_look.omitted("BarLine");
        if tab {
            for ev in &bar.items {
                let from_k = pen.paths.len();
                draw_frets(&mut pen, ev, top, b == line.bars.start && ev.start == 0);
                ranges.push((ev.i, from_k..pen.paths.len()));
            }
            let kind = bar.drawn();
            if !no_bar_line {
                draw_bar(&mut pen, kind, bar.x1 + barline_width(kind), top, if bar.lone { down - connect_down } else { down });
            }
            continue;
        }
        for ev in &bar.items {
            if let Some(cx) = ev.change_x {
                draw_mid_change(&mut pen, ev, bar.clef_at(ev.start).0, ev.x + cx, top);
            }
            let from_k = pen.paths.len();
            if ev.percent.is_none() {
                draw_graces(&mut pen, ev, top);
                if !ev.after_graces.is_empty() {
                    draw_after_graces(&mut pen, ev, after_shift(ev, next_left(bar, ev)), top);
                }
            }
            if ev.percent.is_some() || ev.spacer {
                // Played, and drawn as nothing: a spacer, or a copy the
                // percent sign stands for.
            } else if ev.k == Kind::Rest {
                draw_rest(&mut pen, ev, top);
            } else {
                draw_note(&mut pen, ev, top);
            }
            if let Some(name) = ev.breath.filter(|_| !ev.spacer) {
                // A comma just over the top line; a caesura across it.
                let g = glyph(name);
                let y = if name == "caesura" { -(g.bbox[1] + g.bbox[3]) / 2.0 } else { -0.1 - g.bbox[3] };
                pen.glyph(name, ev.x + ev.breath_x, top + y);
            }
            ranges.push((ev.i, from_k..pen.paths.len()));
        }
        if bar.percent {
            draw_percent(&mut pen, bar, top);
        } else {
            for g in &bar.beams {
                draw_beam(&mut pen, bar, g, top);
            }
        }
        let kind = bar.drawn();
        if !no_bar_line {
            draw_bar(&mut pen, kind, bar.x1 + barline_width(kind), top, if bar.lone { down - connect_down } else { down });
        }
        if bi == 0 {
            if let Some(ox) = bar.open_repeat_x {
                draw_bar(&mut pen, ".|:", ox, top, 0.0);
            }
        }
    }
    if tab {
        return;
    }
    for c in &line.curves {
        pen.fill(c, 0.0, top);
    }
    for mk in &line.marks {
        draw_tempo(&mut pen, mk, top);
    }
    for vb in &line.voltas {
        draw_volta(&mut pen, vb, top);
    }
    for tp in &line.tuplets {
        draw_tuplet(&mut pen, tp, top);
    }
    for sc in &line.scripts {
        match &sc.figure {
            Some(figure) => {
                if sc.circled {
                    draw_ring(&mut pen, sc.x, top + sc.y, crate::marks::STRING_R, 0.1);
                }
                let w: f64 = figure.chars().map(|ch| glyph(&format!("timeSig{ch}")).advance * sc.k).sum();
                let mut x = sc.x - if sc.circled { w } else { figure_width(figure) } / 2.0;
                for ch in figure.chars() {
                    let g = glyph(&format!("timeSig{ch}"));
                    pen.outline(&g.fill, x, top + sc.y, sc.k);
                    x += g.advance * sc.k;
                }
            }
            None => pen.glyph(sc.glyph, sc.x, top + sc.y),
        }
    }
    for dy in &line.dynamics {
        draw_dynamic(&mut pen, dy, top);
    }
    for tx in &line.texts {
        let from = pen.paths.len();
        DRAWN_GRIDS.with(|d| d.borrow_mut().clear());
        draw_runs(&mut pen, &tx.runs, tx.x0, top + tx.y, tx.em);
        word_drawn(tx.item, "text", tx.index, from..pen.paths.len());
        for grid in DRAWN_GRIDS.with(|d| std::mem::take(&mut *d.borrow_mut())) {
            GRIDS.with(|g| {
                if let Some(grids) = g.borrow_mut().as_mut() {
                    grids.push((tx.item, tx.index, grid));
                }
            });
        }
    }
    for g in &line.glissandi {
        draw_line_seg(&mut pen, g[0], top + g[1], g[2], top + g[3], 0.1);
    }
    for ot in &line.ottavas {
        draw_ottava(&mut pen, ot, top);
    }
    for sp in &line.spans {
        draw_span(&mut pen, sp, top);
    }
    // The sostenuto's brackets (score #1026): a line on its words'
    // baseline, hooked up where the pedal is let go.
    for br in &line.pedal_brackets {
        let t = RULE.staff;
        pen.rect(br.x0, top + br.y - t, br.x1 - br.x0, t);
        if br.hook {
            pen.rect(br.x1 - t, top + br.y - PEDAL_HOOK, t, PEDAL_HOOK);
        }
    }
    if let (Some((piece, opus)), Some(y)) = (&line.title, line.title_y) {
        let e = em(0.0);
        pen.text(piece, Weight::Regular, line.title_x.0, top + y, e);
        pen.text(opus, Weight::Regular, line.title_x.1, top + y, e);
    }
    for mk in &line.rehearsal {
        draw_mark(&mut pen, mk, top);
    }
    if let Some(ly) = line.lyric_y {
        for verse in 0..line.lyric_lines.max(1) {
            draw_lyrics(&mut pen, bars, line, top + ly + verse_gap() * verse as f64, verse);
        }
    }
    if line.courtesy > 0.0 {
        if let Some(Courtesy::Single(o)) = &line.courtesy_bar {
            let last = bars[line.bars.end - 1].items.first().map(|ev| ev.look.clone()).unwrap_or_default();
            draw_courtesy(&mut pen, o, line.bar_end, top, &last);
        }
    }
}

/// An ossia: its staff and its notes over the bars it plays in, and only
/// there; its ties and slurs.
fn draw_ossia(pen: &mut Pen, bars: &[Bar], line: &Line, top: f64, ranges: &mut Ranges) {
    for b in line.bars.clone() {
        let bar = &bars[b];
        if bar.items.iter().all(|ev| ev.spacer) {
            continue;
        }
        let kind = bar.drawn();
        let x1 = bar.x1 + barline_width(kind);
        // Its staff lasts what its music lasts (score #1036): from the bar
        // line, or from its first note where it starts inside the bar, to
        // the bar line, or to where the staff goes on alone after its last.
        let sounding = |ev: &&Ev| !ev.spacer;
        let first = bar.items.iter().find(sounding);
        let last = bar.items.iter().rev().find(sounding);
        let from = first.filter(|ev| ev.start > 0).map_or(bar.x0, |ev| (ev.x - 1.2).max(bar.x0));
        let after = last.and_then(|l| bar.items.iter().find(|ev| ev.spacer && ev.start >= l.start + l.ticks).map(|next| (l, next)));
        let to = after.map_or(x1, |(l, next)| (next.x - 0.6).clamp(l.x + crate::marks::item_w(l) + 0.8, x1));
        for i in 0..5 {
            pen.rect(from, top + i as f64 - RULE.staff / 2.0, to - from, RULE.staff);
        }
        if from <= bar.x0 {
            draw_bar(pen, "|", bar.x0, top, 0.0);
        }
        if to >= x1 {
            draw_bar(pen, kind, x1, top, 0.0);
        }
        for ev in &bar.items {
            let from_k = pen.paths.len();
            if !ev.spacer {
                draw_graces(pen, ev, top);
                draw_after_graces(pen, ev, after_shift(ev, next_left(bar, ev)), top);
                if ev.k == Kind::Rest {
                    draw_rest(pen, ev, top);
                } else {
                    draw_note(pen, ev, top);
                }
            }
            ranges.push((ev.i, from_k..pen.paths.len()));
        }
        for g in &bar.beams {
            draw_beam(pen, bar, g, top);
        }
    }
    for c in &line.curves {
        pen.fill(c, 0.0, top);
    }
    // Its words: "Orig." over the notes it gives (score #1036).
    for tx in &line.texts {
        let from = pen.paths.len();
        draw_runs(pen, &tx.runs, tx.x0, top + tx.y, tx.em);
        word_drawn(tx.item, "text", tx.index, from..pen.paths.len());
    }
}

/// The syllables on the baseline `y`, each centred on its note's head; a
/// hyphen centred in the gap to the next syllable, 0.66 long, shorter where
/// they stand close and none where they touch, after the last syllable of a
/// line whose word goes on; an extender at the foot of the letters from a
/// held syllable's end to the last head it is held over.
fn draw_lyrics(pen: &mut Pen, bars: &[Bar], line: &Line, y: f64, verse: usize) {
    let e = em(0.0);
    // The voice they are sung to: the one whose notes hold them.
    let sung = line.bars.clone().flat_map(|b| bars[b].items.iter()).find(|ev| verse_of(ev, verse).is_some() || ev.lyric_held).map_or(1, voice_of);
    let notes: Vec<&Ev> = line.bars.clone().flat_map(|b| bars[b].items.iter()).filter(|ev| ev.k == Kind::Note && voice_of(ev) == sung).collect();
    for (k, ev) in notes.iter().enumerate() {
        let Some(lyr) = verse_of(ev, verse) else { continue };
        let w = if lyr.text.is_empty() && lyr.runs.is_empty() { 0.0 } else { syllable_width(lyr, e) };
        // Centred on its head, or as `LyricText.self-alignment-X` says.
        let align = ev.look.num("LyricText.self-alignment-X").unwrap_or(0.0).clamp(-1.0, 1.0);
        let x0 = ev.x + (ev.head_w.unwrap_or(0.0) - w) * (align + 1.0) / 2.0;
        let x1 = x0 + w;
        if w > 0.0 {
            let from = pen.paths.len();
            if lyr.runs.is_empty() {
                draw_syllable(pen, &lyr.text, x0, y, e);
            } else {
                draw_runs(pen, &lyr.runs, x0, y, e);
            }
            word_drawn(ev.i, "lyric", verse, from..pen.paths.len());
        }
        let mut nxt: Option<&Ev> = None;
        let mut held: Option<&Ev> = None;
        let mut j = k + 1;
        while j < notes.len() && nxt.is_none() {
            let other = notes[j];
            if verse_of(other, verse).is_none() {
                if other.lyric_held {
                    held = Some(other);
                }
            } else {
                nxt = Some(other);
            }
            j += 1;
        }
        if lyr.hyphen && w > 0.0 {
            let n0 = match nxt {
                Some(nx) => nx.x + nx.head_w.unwrap_or(0.0) / 2.0 - verse_of(nx, verse).map_or(0.0, |l| syllable_width(l, e)) / 2.0,
                None => line.right,
            };
            let len = 0.66_f64.min(n0 - x1 - 0.3);
            if len > 0.15 {
                let mid = if nxt.is_none() { x1 + 0.3 + len / 2.0 } else { (x1 + n0) / 2.0 };
                pen.rect(mid - len / 2.0, y - 0.51, len, 0.12);
            }
        }
        if let Some(h) = held.filter(|_| lyr.extend && w > 0.0) {
            let end_x = h.x + h.head_w.unwrap_or(0.0);
            if end_x > x1 + 0.6 {
                pen.rect(x1 + 0.2, y - 0.05, end_x - x1 - 0.2, 0.1);
            }
        }
    }
}

/// The tie of an elision in `text` (score #1026): LilyPond's
/// `ties.lyric.default`, or `ties.lyric.short` where a single letter stands
/// between two ties (`tied-lyric`'s `~[^.]~`).
fn elision_tie(text: &str) -> &'static str {
    let cs: Vec<char> = text.chars().collect();
    let short = cs.windows(3).any(|w| w[0] == '~' && w[1] != '.' && w[1] != '~' && w[2] == '~');
    if short {
        "lyricsElisionNarrow"
    } else {
        "lyricsElision"
    }
}

/// A syllable's width: its words, and for each `~` in it, as LilyPond's
/// `tied-lyric` sets it, the tie's glyph with half a word space either side.
/// A syllable's width: its markup's (score #1026), or its words'.
pub(crate) fn syllable_width(lyr: &Syllable, e: f64) -> f64 {
    if lyr.runs.is_empty() {
        lyric_width(&lyr.text, e)
    } else {
        crate::marks::runs_width(&lyr.runs, e)
    }
}

pub(crate) fn lyric_width(text: &str, e: f64) -> f64 {
    let ties = text.matches('~').count() as f64;
    let words: f64 = text.split('~').map(|part| text_width(part, Weight::Regular, e)).sum();
    if ties == 0.0 {
        return words;
    }
    let tie = glyph(elision_tie(text));
    words + ties * (tie.bbox[2] - tie.bbox[0] + text_width(" ", Weight::Regular, e))
}

/// A syllable at `x`: its words, and the tie's glyph under each `~`
/// between them.
fn draw_syllable(pen: &mut Pen, text: &str, x: f64, y: f64, e: f64) {
    let half = text_width(" ", Weight::Regular, e) / 2.0;
    let name = elision_tie(text);
    let tie = glyph(name);
    let mut at = x;
    for (k, part) in text.split('~').enumerate() {
        if k > 0 {
            pen.glyph(name, at + half - tie.bbox[0], y);
            at += half + tie.bbox[2] - tie.bbox[0] + half;
        }
        pen.text(part, Weight::Regular, at, y, e);
        at += text_width(part, Weight::Regular, e);
    }
}

/// Verse `verse`'s syllable on a note: the first verse's own, or one after it.
fn verse_of(ev: &Ev, verse: usize) -> Option<&Syllable> {
    if verse == 0 {
        ev.lyric.as_ref()
    } else {
        ev.verses.get(verse - 1).and_then(Option::as_ref)
    }
}

fn draw_tempo(pen: &mut Pen, mk: &TempoMark, top: f64) {
    let mark = &mk.mark;
    let e = em(0.0);
    let y = top + mk.y;
    let mut x = mk.x;
    if !mark.text.is_empty() {
        x = pen.text(&mark.text, Weight::Bold, x, y, e);
        if mark.bpm > 0 {
            x += 0.6;
        }
    }
    if mark.bpm == 0 {
        return;
    }
    x = pen.text("(", Weight::Regular, x, y, e) + 0.25;
    let k = 0.72;
    let head = glyph(head_name(mark.base));
    let hy = y - 0.35;
    pen.outline(&head.fill, x, hy, k);
    if mark.base > 1 {
        let sx = x + (head.advance - RULE.stem) * k;
        let tip = hy - 3.0 * k;
        pen.rect(sx, tip, RULE.stem * k, hy - 0.12 - tip);
        if mark.base >= 8 {
            let flag = glyph(&flag_name(mark.base, true));
            let ax = flag.anchors.get("stemUpNW").map_or(0.0, |a| a[0]);
            pen.outline(&flag.fill, sx - ax * k, tip, k);
        }
    }
    x += head.advance * k + 0.7;
    if mark.base >= 8 {
        x += glyph(&flag_name(mark.base, true)).advance * k * 0.8;
    }
    pen.text(&format!("= {})", mark.bpm), Weight::Regular, x, y, e);
}

pub(crate) fn digit_height(e: f64) -> f64 {
    let face = &letters().italic;
    let mut rise: f64 = 0.0;
    for ch in "0123456789".chars() {
        let Some(l) = face.get(&ch) else { continue };
        let cmds = &l.f;
        let mut ci = 0;
        while ci < cmds.len() {
            let args = args_of(cmds[ci]);
            let mut jj = 1;
            while jj < args {
                if let Some(v) = cmds.get(ci + 1 + jj) {
                    rise = rise.min(*v);
                }
                jj += 2;
            }
            ci += 1 + args;
        }
    }
    -rise * e / 1000.0
}

fn draw_tuplet(pen: &mut Pen, tp: &TupletPlace, top: f64) {
    let e = em(-2.0);
    let w = text_width(&tp.label, Weight::Italic, e);
    let xm = (tp.x0 + tp.x1) / 2.0;
    let span = (tp.x1 - tp.x0).max(0.01);
    let slope = (tp.yb - tp.ya) / span;
    // Where a slur over it takes it to be (`marks::tuplet_number_box`).
    if let Some(b) = crate::marks::tuplet_number_box(tp) {
        pen.text(&tp.label, Weight::Italic, b[0], top + b[3], e);
    }
    if !tp.bracket {
        return;
    }
    let half = 0.08;
    // No number (`\omit TupletNumber`): the bracket unbroken.
    let gap = if tp.label.is_empty() { 0.0 } else { w / 2.0 + 0.35 };
    for seg in [(tp.x0, xm - gap), (xm + gap, tp.x1)] {
        let ya = tp.ya + slope * (seg.0 - tp.x0);
        let yb = tp.ya + slope * (seg.1 - tp.x0);
        pen.fill(&[0.0, seg.0, ya - half, 1.0, seg.1, yb - half, 1.0, seg.1, yb + half, 1.0, seg.0, ya + half, 4.0], 0.0, top);
    }
    let hook = 0.7;
    for end_at in [(tp.x0, tp.ya), (tp.x1 - 2.0 * half, tp.yb)] {
        let y0 = if tp.up { end_at.1 - half } else { end_at.1 - hook };
        pen.rect(end_at.0, top + y0, 2.0 * half, hook + half);
    }
}

fn draw_dynamic(pen: &mut Pen, dy: &DynEl, top: f64) {
    if let Some(text) = &dy.text {
        let mut x = dy.x0;
        for name in dyn_letters(text) {
            pen.glyph(name, x, top + dy.y + 0.6);
            x += glyph(name).advance;
        }
        return;
    }
    if let Some(words) = &dy.words {
        // `\cresc`: "cresc." in italics, then dashes to where it ends.
        let e = em(0.0);
        let mut x = dy.x0;
        if !words.is_empty() {
            x = pen.text(words, Weight::Italic, dy.x0, top + dy.y + 0.45, e) + 0.4;
        }
        dashes(pen, x, dy.x1, top + dy.y);
        return;
    }
    let h = dy.open;
    let grows = dy.grow == '<';
    let open_a = if grows { dy.from } else { 1.0 - dy.from };
    let open_b = if grows { dy.to } else { 1.0 - dy.to };
    let half = 0.05;
    for side in [-1.0, 1.0] {
        let ya = dy.y + side * h * open_a;
        let yb = dy.y + side * h * open_b;
        pen.fill(&[0.0, dy.x0, ya - half, 1.0, dy.x1, yb - half, 1.0, dy.x1, yb + half, 1.0, dy.x0, ya + half, 4.0], 0.0, top);
    }
}

fn draw_groups(pen: &mut Pen, eng: &Engraved, sys: &System, top: f64) {
    let offsets = &sys.offsets;
    let left = sys.left;
    // The system's line joins its staves — not the chord names over them,
    // nor a staff the system leaves out.
    let staves: Vec<usize> =
        (0..sys.lines.len()).filter(|&s| !sys.lines[s].hidden && !matches!(sys.lines[s].kind, StaffKind::ChordNames | StaffKind::Figures | StaffKind::FretBoards | StaffKind::Ossia)).collect();
    if let (Some(&a), Some(&b)) = (staves.first(), staves.last()) {
        if staves.len() > 1 {
            let bottom = offsets[b] + crate::engrave::staff_height(sys.lines[b].kind) * sys.lines[b].scale.unwrap_or(1.0);
            pen.rect(left - 0.08, top + offsets[a] - 0.05, 0.16, bottom - offsets[a] + 0.1);
        }
    }
    let mut edge = left - 0.3;
    let deepest = eng.groups.iter().map(|g| g.depth).max().unwrap_or(0);
    // A group's staves the system draws: an ossia over its first stands
    // outside its bracket; a staff left out shrinks it. Chord names, figures
    // and fret boards written inside the group have no lines: the brace and
    // the bracket join its staves only, as LilyPond's do (score #1132).
    let lined = |s: usize| !matches!(sys.lines[s].kind, StaffKind::ChordNames | StaffKind::Figures | StaffKind::FretBoards | StaffKind::Ossia);
    let shown = |g: &crate::parse::Group| -> Vec<usize> { (g.first..=g.last).filter(|&s| !sys.lines[s].hidden && lined(s)).collect() };
    let hid_any = sys.lines.iter().any(|l| l.hidden);
    for g in &eng.groups {
        if g.kind == GroupKind::None {
            continue;
        }
        let members = shown(g);
        let (Some(&first), Some(&last)) = (members.first(), members.last()) else { continue };
        let last = if hid_any { last } else { (g.first..=g.last).rev().find(|&s| lined(s)).unwrap_or(g.last) };
        let first = if hid_any { first } else { (g.first..=g.last).find(|&s| lined(s)).unwrap_or(g.first) };
        let y0 = top + offsets[first];
        let y1 = top + offsets[last] + crate::engrave::staff_height(sys.lines[last].kind) * sys.lines[last].scale.unwrap_or(1.0);
        // A brace or a bracket shorter than LilyPond's `collapse-height`
        // (5 spaces) is not drawn: a group left with one staff loses it.
        let look = eng.staves.get(first).and_then(|bars| bars.iter().find_map(|b| b.items.first())).map(|ev| ev.look.clone()).unwrap_or_default();
        let grob = if g.kind == GroupKind::Brace { "SystemStartBrace" } else { "SystemStartBracket" };
        let collapse = look.num(&format!("{grob}.collapse-height")).unwrap_or(5.0);
        if y1 - y0 < collapse {
            continue;
        }
        let x = left - 0.3 - (deepest - g.depth) as f64 * 1.6;
        // `systemStartDelimiter`: the sign the group's `\with` names.
        let named = look.sym(crate::parse::SYSTEM_START).unwrap_or("");
        if named == "SystemStartBar" {
            continue;
        }
        if named == "SystemStartSquare" {
            // A square bracket: a thin line and a hook at each end.
            let (bx, thick) = (x - 0.5, 0.16);
            pen.rect(bx, y0 - thick / 2.0, thick, y1 - y0 + thick);
            pen.rect(bx, y0 - thick / 2.0, 0.9, thick);
            pen.rect(bx, y1 - thick / 2.0, 0.9, thick);
            edge = edge.min(bx - 0.3);
            continue;
        }
        if (g.kind == GroupKind::Brace && named != "SystemStartBracket") || named == "SystemStartBrace" {
            draw_brace(pen, x, y0, y1);
            edge = edge.min(x - 1.3);
        } else {
            let bx = x - 0.5;
            pen.rect(bx, y0, 0.45, y1 - y0);
            pen.glyph("bracketTop", bx, y0);
            pen.glyph("bracketBottom", bx, y1);
            edge = edge.min(bx - 0.3);
        }
    }
    let e = em(0.0);
    let label = |g: &crate::parse::Group| if sys.first_line { g.name.clone() } else { g.short.clone() };
    for (s, name) in sys.names.iter().enumerate() {
        if name.is_empty() || sys.lines[s].hidden {
            continue;
        }
        let in_group = eng.groups.iter().any(|g| g.first <= s && s <= g.last && g.kind != GroupKind::None && g.first < g.last && !label(g).is_empty() && !shown(g).is_empty());
        if in_group {
            continue;
        }
        draw_name(pen, name, edge, top + offsets[s] + 2.0 * sys.lines[s].scale.unwrap_or(1.0), e);
    }
    for g in &eng.groups {
        let l = label(g);
        let members = shown(g);
        let (Some(&first), Some(&last)) = (members.first(), members.last()) else { continue };
        if l.is_empty() {
            continue;
        }
        let (first, last) = if hid_any { (first, last) } else { (g.first, g.last) };
        draw_name(pen, &l, edge, top + (offsets[first] + offsets[last] + 4.0 * sys.lines[last].scale.unwrap_or(1.0)) / 2.0, e);
    }
}

fn draw_name(pen: &mut Pen, name: &str, right: f64, middle: f64, e: f64) {
    let bx = text_box(name, Weight::Regular, e);
    pen.text(name, Weight::Regular, right - 0.6 - text_width(name, Weight::Regular, e), middle - (bx.0 + bx.1) / 2.0, e);
}

fn draw_brace(pen: &mut Pen, x: f64, y0: f64, y1: f64) {
    let want = y1 - y0;
    let mut best: Option<&crate::glyphs::Glyph> = None;
    for n in 10..46 {
        let Some(g) = crate::glyphs::glyphs().get(&format!("brace{}", n * 10)) else { continue };
        let h = g.bbox[3] - g.bbox[1];
        if best.is_none_or(|b| (h - want).abs() < (b.bbox[3] - b.bbox[1] - want).abs()) {
            best = Some(g);
        }
    }
    let Some(best) = best else { return };
    let scale = want / (best.bbox[3] - best.bbox[1]);
    let mid = (y0 + y1) / 2.0;
    let cmds = &best.fill;
    let mut out = Vec::with_capacity(cmds.len());
    let mut ci = 0;
    while ci < cmds.len() {
        let c = cmds[ci];
        out.push(c);
        let args = args_of(c);
        for jj in 0..args {
            let v = cmds.get(ci + 1 + jj).copied().unwrap_or(0.0);
            out.push(if jj % 2 == 0 { v - best.bbox[2] } else { v * scale });
        }
        ci += 1 + args;
    }
    pen.fill(&out, x, mid);
}

fn draw_volta(pen: &mut Pen, vb: &Volta, top: f64) {
    let line = 0.16;
    let y = top + vb.y;
    let x0 = vb.x0 + 0.3;
    let x1 = vb.x1 - 0.3;
    pen.rect(x0, y - line / 2.0, x1 - x0, line);
    if vb.first {
        pen.rect(x0, y - line / 2.0, line, 1.8);
        pen.text(&vb.label, Weight::Bold, x0 + 0.5, y + 1.5, em(-2.0));
    }
    if vb.closed {
        pen.rect(x1 - line, y - line / 2.0, line, 1.8);
    }
}

fn draw_courtesy(pen: &mut Pen, o: &Opening, bar_end: f64, top: f64, look: &crate::look::Look) {
    let ch = o.changes;
    let mut x = bar_end + 0.6;
    if ch.key {
        let n = pen.paths.len();
        let skip = key_cancel(ch.key_from, o.fifths);
        if skip >= 0 {
            x = draw_key(pen, ch.key_from, o.clef, x, top, true, skip) + 0.5;
        }
        if o.fifths != 0 {
            x = draw_key(pen, o.fifths, o.clef, x, top, false, 0) + 0.5;
        }
        if look.omitted("KeySignature") {
            pen.paths.truncate(n);
        }
    }
    if ch.time {
        draw_time(pen, o.time, o.time_parts, x, top);
    }
}

fn draw_key(pen: &mut Pen, fifths: i64, clef: Clef, mut x: f64, top: f64, cancel: bool, skip: i64) -> f64 {
    // LilyPond's places (`key-signature-interface::alteration-positions`):
    // each the highest of its step's not above a ceiling that is the
    // clef's — where its middle C falls — and the accidental's.
    let c0 = modulo(7 - clef_mid(clef), 7);
    let place = |k: usize| -> i64 {
        let (step, hi) = if fifths > 0 { ([3, 0, 4, 1, 5, 2, 6][k], [4, 5, 4, 2, 3, 2, 3][c0 as usize]) } else { ([6, 2, 5, 1, 4, 0, 3][k], [2, 3, 4, 2, 1, 2, 1][c0 as usize]) };
        hi - modulo(hi - step - c0, 7)
    };
    let name = if cancel {
        "accidentalNatural"
    } else if fifths > 0 {
        "accidentalSharp"
    } else {
        "accidentalFlat"
    };
    let g = glyph(name);
    let n = fifths.abs().min(7);
    for i in skip.max(0)..n {
        let pos = place(i as usize);
        pen.glyph(name, x, top + y_of(pos));
        x += g.advance + 0.1;
    }
    x
}

fn draw_time(pen: &mut Pen, time: (i64, i64), parts: [u8; 4], x: f64, top: f64) {
    if parts[3] == crate::look::TIME_OMITTED {
        return;
    }
    if parts[3] == crate::look::TIME_SINGLE {
        // `TimeSignature.style = #'single-digit`: the numerator alone, on the middle line.
        let mut cx = x;
        for nm in crate::engrave::numerator(time, parts) {
            pen.glyph(&nm, cx, top + 2.0);
            cx += glyph(&nm).advance;
        }
        return;
    }
    if let Some(one) = time_glyph(time, parts) {
        pen.glyph(one, x, top + 2.0);
        return;
    }
    let wide = time_width(time, parts);
    for (pi, names) in [crate::engrave::numerator(time, parts), digits(time.1)].into_iter().enumerate() {
        let w = names.iter().fold(0.0, |acc, nm| acc + glyph(nm).advance);
        let mut cx = x + (wide - w) / 2.0;
        for nm in &names {
            pen.glyph(nm, cx, top + if pi == 0 { 1.0 } else { 3.0 });
            cx += glyph(nm).advance;
        }
    }
}

/// A clef, a key or a metre changed in the middle of a bar, from `x` before
/// its note: the clef smaller, the old key's naturals, the new key, the metre.
fn draw_mid_change(pen: &mut Pen, ev: &Ev, clef: Clef, mut x: f64, top: f64) {
    if let Some(c) = ev.clef_change {
        let name = crate::engrave::clef_change_glyph(c);
        draw_clef_as(pen, c, name, x, top);
        x += glyph(name).advance + 0.6;
    }
    if let Some((from, to)) = ev.key_change {
        let skip = key_cancel(from, to);
        if skip >= 0 {
            x = draw_key(pen, from, clef, x, top, true, skip) + 0.5;
        }
        if to != 0 {
            x = draw_key(pen, to, clef, x, top, false, 0) + 0.8;
        }
    }
    if let Some((time, parts)) = ev.time_change {
        draw_time(pen, time, parts, x, top);
    }
}

fn draw_changes(pen: &mut Pen, o: &Opening, x0: f64, top: f64, look: &crate::look::Look) {
    let ch = o.changes;
    let mut x = x0 + 0.6;
    if ch.clef {
        let clef = clef_glyph(o.clef);
        let n = pen.paths.len();
        draw_clef(pen, o.clef, x, top);
        if look.omitted("Clef") {
            pen.paths.truncate(n);
        }
        x += glyph(clef).advance + 0.8;
    }
    if ch.key {
        // `\omit Staff.KeySignature`: its room kept, nothing drawn in it.
        let n = pen.paths.len();
        let skip = key_cancel(ch.key_from, o.fifths);
        if skip >= 0 {
            x = draw_key(pen, ch.key_from, o.clef, x, top, true, skip) + 0.5;
        }
        if o.fifths != 0 {
            x = draw_key(pen, o.fifths, o.clef, x, top, false, 0) + 0.8;
        }
        if look.omitted("KeySignature") {
            pen.paths.truncate(n);
        }
    }
    if ch.time {
        draw_time(pen, o.time, o.time_parts, x, top);
    }
}

/// A bar line whose right edge is at `x`; `down` on to the next staff.
fn draw_bar(pen: &mut Pen, kind: &str, x: f64, top: f64, down: f64) {
    let bar_top = top - RULE.staff / 2.0;
    let bar_h = 4.0 + RULE.staff + down;
    let mut at = x - barline_width(kind);
    for part in barline_parts(kind) {
        if *part == "dots" {
            pen.glyph("augmentationDot", at, top + 1.5);
            pen.glyph("augmentationDot", at, top + 2.5);
            at += glyph("augmentationDot").advance;
        } else {
            let w = part_width(part);
            pen.rect(at, bar_top, w, bar_h);
            at += w;
        }
        at += RULE.kern;
    }
}

fn draw_rest(pen: &mut Pen, ev: &Ev, top: f64) {
    if let Some(mm) = ev.mm {
        let x0 = ev.span0 + 1.0;
        let x1 = ev.span1 - 1.0;
        if mm <= 10 {
            let mut cx = (x0 + x1) / 2.0 - church_width(mm) / 2.0;
            let mut left_bars = mm;
            while left_bars > 0 {
                if left_bars >= 4 {
                    pen.rect(cx, top + 1.0, 0.5, 2.0);
                    left_bars -= 4;
                    cx += 0.5 + 0.6;
                } else if left_bars >= 2 {
                    pen.rect(cx, top + 1.0, 0.5, 1.0);
                    left_bars -= 2;
                    cx += 0.5 + 0.6;
                } else {
                    pen.glyph("restWhole", cx, top + 1.0);
                    left_bars -= 1;
                    cx += glyph("restWhole").advance + 0.6;
                }
            }
        } else {
            pen.rect(x0, top + 1.75, x1 - x0, 0.5);
            pen.rect(x0, top + 1.0, 0.18, 2.0);
            pen.rect(x1 - 0.18, top + 1.0, 0.18, 2.0);
        }
        let names = digits(mm);
        let wide = names.iter().fold(0.0, |acc, nm| acc + glyph(nm).advance);
        let mut nx = (x0 + x1) / 2.0 - wide / 2.0;
        for nm in &names {
            pen.glyph(nm, nx, top - 1.3);
            nx += glyph(nm).advance;
        }
        return;
    }
    if ev.whole_bar {
        let (name, y) = crate::engrave::bar_rest(ev);
        pen.glyph(name, ev.x, top + y + rest_lift(ev));
        return;
    }
    let name = rest_name(ev.base);
    let k = crate::engrave::mag(ev);
    let y = if ev.base == 1 { 1.0 } else { 2.0 } + rest_lift(ev);
    pen.glyph_k(name, ev.x, top + y, k);
    if ev.dots > 0 {
        let mut dx = ev.x + (glyph(name).advance + 0.3) * k;
        for _ in 0..ev.dots {
            pen.glyph_k("augmentationDot", dx, top + 1.5 + rest_lift(ev), k);
            dx += 0.6 * k;
        }
    }
}

fn draw_note(pen: &mut Pen, ev: &Ev, top: f64) {
    let hname = head_name(ev.base);
    let k = crate::engrave::mag(ev);
    let hw = ev.head_w.unwrap_or(0.0);
    let hi = ev.heads.last().map_or(0, |h| h.pos);
    let lo = ev.heads.first().map_or(0, |h| h.pos);
    let reach_out = hw * RULE.ledger_out;
    let lt = RULE.ledger;
    // A ledger line under the heads that need it — those on it or beyond
    // it — as LilyPond draws them: a head a second moves to the other side
    // of the stem lengthens the lines it needs, and no other.
    let mut ledger = |pos: i64| {
        let (mut left, mut right) = (0.0_f64, 0.0_f64);
        for h in ev.heads.iter().filter(|h| if pos > 0 { h.pos >= pos } else { h.pos <= pos }) {
            let at = h.side as f64 * (hw - RULE.stem);
            left = left.min(at);
            right = right.max(at);
        }
        pen.rect(ev.x + left - reach_out, top + y_of(pos) - lt / 2.0, right - left + hw + 2.0 * reach_out, lt);
    };
    let mut pos = 6;
    while pos <= hi {
        ledger(pos);
        pos += 2;
    }
    pos = -6;
    while pos >= lo {
        ledger(pos);
        pos -= 2;
    }
    for hd in &ev.heads {
        let from = pen.paths.len();
        let hx = ev.x + hd.side as f64 * (hw - RULE.stem);
        let y = top + y_of(hd.pos);
        // A drum's head, a shape note's (score #1026), `NoteHead.style`'s, the value's.
        let name =
            if hd.style.is_empty() { crate::look::shape_head(ev, hd.d, ev.up).or_else(|| crate::look::head_of(ev)).unwrap_or(head_glyph(ev.base, hd.style)) } else { head_glyph(ev.base, hd.style) };
        pen.glyph_k(name, hx, y, k);
        if let Some(acc) = hd.acc {
            let ax = ev.x + hd.acc_x.unwrap_or(0.0);
            if hd.paren {
                // A reminder, `cis?`: the sign between parentheses.
                let at = ax + crate::engrave::PAREN_LEFT;
                pen.glyph_k("accidentalParensLeft", at, y, k);
                pen.glyph_k(acc_name(acc), at, y, k);
                pen.glyph_k("accidentalParensRight", at + glyph(acc_name(acc)).advance + crate::engrave::PAREN_RIGHT - glyph("accidentalParensRight").bbox[2], y, k);
            } else {
                pen.glyph_k(acc_name(acc), ax, y, k);
            }
        }
        if ev.dots > 0 {
            let dot_pos = if hd.pos % 2 == 0 { hd.pos + 1 } else { hd.pos };
            let mut dx = ev.x + dot_start(ev, dot_pos);
            for _ in 0..ev.dots {
                pen.glyph_k("augmentationDot", dx, top + y_of(dot_pos), k);
                dx += 0.6 * k;
            }
        }
        let to = pen.paths.len();
        if let Some(h) = pen.heads.as_deref_mut() {
            h.push((ev.i, hd.d, from..to));
        }
    }
    if let Some(ax) = ev.arp_x {
        let x = ev.x + ax;
        match ev.arp_style {
            ArpStyle::Wave => draw_arpeggio(pen, x, top + y_of(hi) - 0.6, top + y_of(lo) + 0.6),
            ArpStyle::ArrowUp | ArpStyle::ArrowDown => draw_arp_arrow(pen, x, top + y_of(hi) - 0.6, top + y_of(lo) + 0.6, ev.arp_style == ArpStyle::ArrowUp),
            ArpStyle::Bracket => draw_arp_bracket(pen, x, top + y_of(hi) - ARP_BRACKET_PAST, top + y_of(lo) + ARP_BRACKET_PAST),
            ArpStyle::Paren => draw_arp_paren(pen, x, top + y_of(hi) - 0.5, top + y_of(lo) + 0.5),
        }
    }
    if ev.base <= 1 {
        if ev.tremolo > 0 {
            draw_tremolo(pen, ev, top, ev.x + hw / 2.0, top + y_of(if ev.up { hi } else { lo }), ev.up);
        }
        return;
    }
    if ev.tremolo > 0 {
        let sx = stem_x(ev) - if ev.up { RULE.stem / 2.0 } else { -RULE.stem / 2.0 };
        draw_tremolo(pen, ev, top, sx, top + (ev.stem_end + y_of(if ev.up { lo } else { hi })) / 2.0, ev.up);
    }
    if ev.xbeam || ev.span_stem {
        // Its stem is the system's: to a beam between the staves, or one
        // stem with a note on the other staff (`crate::cross`).
        return;
    }
    let g = glyph(hname);
    let sx;
    let tip = top + ev.stem_end;
    // `\omit Stem` takes its flag with it, as LilyPond's flag hangs on the stem.
    let no_stem = ev.look.omitted("Stem");
    if ev.up {
        let root = top + y_of(lo) + g.anchors.get("stemUpSE").map_or(0.0, |a| a[1]) * k;
        sx = stem_x(ev) - RULE.stem;
        if !no_stem {
            pen.rect(sx, tip, RULE.stem, root - tip);
        }
    } else {
        let root = top + y_of(hi) + g.anchors.get("stemDownNW").map_or(0.0, |a| a[1]) * k;
        sx = stem_x(ev);
        if !no_stem {
            pen.rect(sx, root, RULE.stem, tip - root);
        }
    }
    if ev.beam.is_none() && flags(ev.base) > 0 && !no_stem && !ev.look.omitted("Flag") {
        let flag = flag_name(ev.base, ev.up);
        let anchor = glyph(&flag).anchors.get(if ev.up { "stemUpNW" } else { "stemDownSW" }).copied().unwrap_or([0.0, 0.0]);
        pen.glyph_k(&flag, sx - anchor[0] * k, tip - anchor[1] * k, k);
    }
}

/// Where a note's dots at `dot_pos` start, from its x: right of its head
/// (of a head moved right of the stem, in a chord stem up), past a flag
/// hanging there.
pub(crate) fn dot_start(ev: &Ev, dot_pos: i64) -> f64 {
    let hw = ev.head_w.unwrap_or(0.0);
    let mut x = hw + 0.3;
    if ev.up && ev.heads.iter().any(|h| h.side != 0) {
        x += hw - RULE.stem;
    }
    x.max(past_flag(ev, dot_pos))
}

/// Where a dot at `dot_pos` must start, from the note's x, to stand clear
/// of its stem-up flag: past the flag when the flag hangs down to the dot's
/// height (a dotted eighth on a line, its dot in the space above), else 0.
pub(crate) fn past_flag(ev: &Ev, dot_pos: i64) -> f64 {
    if !ev.up || ev.beam.is_some() || ev.base <= 1 || flags(ev.base) == 0 {
        return 0.0;
    }
    let flag = glyph(&flag_name(ev.base, true));
    let anchor = flag.anchors.get("stemUpNW").copied().unwrap_or([0.0, 0.0]);
    let (top, bottom) = (ev.stem_end - anchor[1] + flag.bbox[1], ev.stem_end - anchor[1] + flag.bbox[3]);
    let dot = glyph("augmentationDot");
    let y = y_of(dot_pos);
    if y + dot.bbox[3] + 0.1 <= top || y + dot.bbox[1] - 0.1 >= bottom {
        return 0.0;
    }
    stem_x(ev) - ev.x - RULE.stem - anchor[0] + flag.bbox[2] + 0.2
}

fn draw_beam(pen: &mut Pen, bar: &Bar, g: &Beam, top: f64) {
    let notes: Vec<&Ev> = g.notes.iter().map(|&j| &bar.items[j]).collect();
    if notes.first().is_some_and(|ev| ev.look.omitted("Beam")) {
        return;
    }
    // `\set subdivideBeams = ##t`: the inner beams broken at each step of
    // `baseMoment`, the outer ones going on over the break.
    let sub = notes.first().and_then(|ev| crate::look::subdivision(&ev.look, bar.metre()));
    let breaks = |k: usize, level: i64| sub.is_some_and(|(step, keep)| level >= keep && (notes[k].start + bar.offset) % step == 0);
    let dir = if g.up { 1.0 } else { -1.0 };
    let k = notes.first().map_or(1.0, |ev| crate::engrave::mag(ev));
    for level in 0..g.n {
        let off = level as f64 * RULE.beam_step * k * dir;
        let mut i = 0;
        while i < notes.len() {
            if beam_levels(notes[i]) <= level {
                i += 1;
                continue;
            }
            let mut jj = i;
            while jj + 1 < notes.len() && beam_levels(notes[jj + 1]) > level && !breaks(jj + 1, level) {
                jj += 1;
            }
            let mut xa = stem_x(notes[i]) - if g.up { RULE.stem } else { 0.0 };
            let mut xb = stem_x(notes[jj]) + if g.up { 0.0 } else { RULE.stem };
            if let Some((ga, gb)) = tremolo_gap(notes[i], notes[jj], level) {
                xa = ga;
                xb = gb;
            } else if i == jj {
                let stub = 1.1;
                // Of a subdivided group, a stub points into its own group.
                let group_start = sub.is_some() && breaks(i, level);
                if i == 0 || group_start {
                    xb = xa + stub;
                } else {
                    xb = xa + RULE.stem;
                    xa = xb - stub;
                }
            }
            let ya = beam_y(g, xa) + off;
            let yb = beam_y(g, xb) + off;
            let bt = RULE.beam * k;
            let cmds = if g.up { [0.0, xa, ya, 1.0, xb, yb, 1.0, xb, yb + bt, 1.0, xa, ya + bt, 4.0] } else { [0.0, xa, ya - bt, 1.0, xb, yb - bt, 1.0, xb, yb, 1.0, xa, ya, 4.0] };
            pen.fill(&cmds, 0.0, top);
            i = jj + 1;
        }
    }
}

/// Where a two-note tremolo's beam at `level` between `a` and `b` starts
/// and ends when it is not drawn to stems (score #1026): between whole
/// notes, which have none, from 0.4 space past the first head to 0.4
/// space before the second. None between notes with stems.
fn tremolo_gap(a: &Ev, b: &Ev, level: i64) -> Option<(f64, f64)> {
    const GAP: f64 = 0.4;
    if a.trem_beams == 0 || b.trem_beams == 0 || a.base > 1 || level < flags(a.base) {
        return None;
    }
    Some((a.x + a.head_w.unwrap_or(0.0) + GAP, b.x - GAP))
}

/// The percent sign of a bar `\repeat percent` copies, in the middle of
/// the bar: a slash from the fourth line to the second, a dot in the third
/// space before it and one in the second after it, LilyPond's measures.
fn draw_percent(pen: &mut Pen, bar: &Bar, top: f64) {
    let c = (bar.x0 + bar.x1) / 2.0;
    let (y0, y1) = (top + 2.94, top + 1.0);
    pen.fill(&[0.0, c - 1.28, y0, 1.0, c - 0.41, y0, 1.0, c + 1.28, y1, 1.0, c + 0.41, y1, 4.0], 0.0, 0.0);
    let dot = glyph("augmentationDot");
    let half = (dot.bbox[0] + dot.bbox[2]) / 2.0;
    pen.glyph("augmentationDot", c - 0.81 - half, top + 1.5);
    pen.glyph("augmentationDot", c + 0.84 - half, top + 2.5);
}

/// Pieces of markup from `x` on the baseline `y`, a word space before each
/// that asks for one; a music glyph stands on the baseline, a superscript
/// smaller and raised.
fn draw_runs(pen: &mut Pen, runs: &[Run], mut x: f64, y: f64, e: f64) {
    let space = text_width(" ", Weight::Regular, e);
    // Where the run before started and ended: a stacked run starts where it
    // did, and what follows both starts past the wider.
    let (mut last_start, mut last_end) = (x, x);
    for (k, r) in runs.iter().enumerate() {
        let (re, rise) = run_em(r, e);
        if r.stack {
            x = last_start;
        } else {
            x = x.max(last_end);
            if k > 0 && r.gap {
                x += space * re / e;
            }
        }
        last_start = x;
        if let Some(d) = crate::frets::from_spec(&r.text) {
            // A guitar's chord: its diagram standing on the baseline.
            let (w, h) = crate::frets::size(&d, re);
            let (left, nut, right, bottom, rows, base) = crate::frets::grid(&d, x, y - rise - h, re);
            let (x0, y0) = pen.point(left, nut);
            let (x1, y1) = pen.point(right, bottom);
            DRAWN_GRIDS.with(|g| g.borrow_mut().push([x0, y0, x1, y1, rows as f64, base as f64]));
            for shape in crate::frets::shapes(&d, x, y - rise - h, re) {
                match shape {
                    crate::frets::Shape::Rect(sx, sy, sw, sh) => pen.rect(sx, sy, sw, sh),
                    crate::frets::Shape::Fill(cmds) => pen.fill(&cmds, 0.0, 0.0),
                    crate::frets::Shape::Text(t, tx, ty, te) => {
                        pen.text(&t, Weight::Regular, tx, ty, te);
                    }
                }
            }
            x += w;
        } else if r.glyph {
            let g = glyph(&r.text);
            pen.outline(&g.fill, x - g.bbox[0] * r.size, y - rise - g.bbox[3] * r.size, r.size);
            x += glyph_run_w(r);
        } else if r.text == crate::marks::TRIANGLE {
            // An outline: the outer edge one way round, the inner the other.
            let (w, h, t) = (0.55 * re, 0.55 * re, 0.06 * re);
            let (x0, y0) = (x + 0.04 * re, y - rise);
            let (ti, wi) = (t * 1.8, t * 1.0);
            pen.fill(&[0.0, x0, y0, 1.0, x0 + w / 2.0, y0 - h, 1.0, x0 + w, y0, 4.0, 0.0, x0 + ti, y0 - wi, 1.0, x0 + w - ti, y0 - wi, 1.0, x0 + w / 2.0, y0 - h + ti * 1.2, 4.0], 0.0, 0.0);
            x += 0.62 * re;
        } else {
            x = pen.text(&r.text, r.weight, x, y - rise, re);
        }
        last_end = if r.stack { last_end.max(x) } else { x };
    }
}

/// A tablature's strings, each broken where a fret is written on it.
fn draw_strings(pen: &mut Pen, bars: &[Bar], line: &Line, top: f64) {
    let mut gaps: Vec<Vec<(f64, f64)>> = vec![Vec::new(); line.kind.strings().unwrap_or(6)];
    for b in line.bars.clone() {
        for ev in &bars[b].items {
            for (fret_x, s, w) in tab_frets_placed(ev, b == line.bars.start && ev.start == 0) {
                if let Some(g) = gaps.get_mut((s - 1) as usize) {
                    g.push((fret_x - w / 2.0 - 0.15, fret_x + w / 2.0 + 0.15));
                }
            }
        }
    }
    for (k, g) in gaps.iter_mut().enumerate() {
        g.sort_by(|a, b| a.0.total_cmp(&b.0));
        let y = top + k as f64 * 1.5 - RULE.staff / 2.0;
        let mut x = line.left;
        for &(a, b) in g.iter() {
            if a > x {
                pen.rect(x, y, a - x, RULE.staff);
            }
            x = x.max(b);
        }
        if line.right > x {
            pen.rect(x, y, line.right - x, RULE.staff);
        }
    }
}

/// Each fret a tablature's note draws, its grace notes' first: where its
/// middle is, its string and its width.
fn tab_frets_placed(ev: &Ev, line_start: bool) -> Vec<(f64, i64, f64)> {
    let mut out = Vec::new();
    let mut add = |n: &Ev, x: f64, e: f64, start: bool| {
        for (k, &(s, _)) in n.tab.iter().enumerate() {
            if let Some(label) = crate::engrave::tab_label(n, k, start) {
                out.push((x, s, crate::engrave::tab_label_width(&label, e)));
            }
        }
    };
    for g in &ev.graces {
        add(g, ev.x + g.x, crate::engrave::grace_fret_em(), false);
    }
    add(ev, ev.x + ev.head_w.unwrap_or(0.0) / 2.0, crate::engrave::fret_em(), line_start);
    out
}

/// A note's frets on its strings, centred where its head would be, its
/// grace notes' small before them (score #1026).
fn draw_frets(pen: &mut Pen, ev: &Ev, top: f64, line_start: bool) {
    for g in &ev.graces {
        draw_fret_labels(pen, g, ev.x + g.x, top, crate::engrave::grace_fret_em(), false);
    }
    draw_fret_labels(pen, ev, ev.x + ev.head_w.unwrap_or(0.0) / 2.0, top, crate::engrave::fret_em(), line_start);
}

/// `ev`'s frets centred on `xc`, at size `e`: a dead note's as a cross.
fn draw_fret_labels(pen: &mut Pen, ev: &Ev, xc: f64, top: f64, e: f64, line_start: bool) {
    for (k, &(s, _)) in ev.tab.iter().enumerate() {
        let Some(text) = crate::engrave::tab_label(ev, k, line_start) else { continue };
        let y_string = top + (s - 1) as f64 * 1.5;
        if ev.tab_marks.get(k) == Some(&crate::parse::TabMark::Dead) {
            let g = glyph("noteheadXBlack");
            let kx = e / crate::engrave::fret_em();
            pen.glyph_k("noteheadXBlack", xc - g.advance * kx / 2.0, y_string, kx);
            continue;
        }
        let w = text_width(&text, Weight::Bold, e);
        let (t, b) = text_box(&text, Weight::Bold, e);
        pen.text(&text, Weight::Bold, xc - w / 2.0, y_string - (t + b) / 2.0, e);
    }
}

/// A straight line `thick` thick from `(x0, y0)` to `(x1, y1)`.
fn draw_line_seg(pen: &mut Pen, x0: f64, y0: f64, x1: f64, y1: f64, thick: f64) {
    let h = thick / 2.0;
    pen.fill(&[0.0, x0, y0 - h, 1.0, x1, y1 - h, 1.0, x1, y1 + h, 1.0, x0, y0 + h, 4.0], 0.0, 0.0);
}

/// An arpeggio's wavy line at `x`, from `y0` down to `y1`: the wiggle's
/// segment again every 0.8 of a space, as LilyPond stacks it.
fn draw_arpeggio(pen: &mut Pen, x: f64, y0: f64, y1: f64) {
    let g = glyph("wiggleArpeggiatoUp");
    let step = g.advance;
    let mut y = y1 - g.bbox[3];
    while y + g.bbox[1] > y0 - step {
        pen.glyph("wiggleArpeggiatoUp", x, y);
        y -= step;
    }
}

/// How far `\arpeggioBracket`'s bracket reaches past the middle of the
/// chord's outer heads: half a space past their edges, as LilyPond's
/// `brew-chord-bracket` draws it over the heads and a space.
const ARP_BRACKET_PAST: f64 = 1.0;
/// How far the bracket's ends turn toward the chord: LilyPond's
/// `Arpeggio.protrusion`.
const ARP_BRACKET_PROTRUSION: f64 = 0.4;
/// The height and the slope of `\arpeggioParenthesis`'s curve, LilyPond's
/// `brew-chord-slur`: a slur's shape over the chord's heads, stood up.
const ARP_PAREN_LIMIT: f64 = 1.5;
const ARP_PAREN_RATIO: f64 = 0.33;

/// How far a chord's heads reach, in spaces: from the low edge of the
/// lowest to the high edge of the highest.
fn chord_extent(ev: &Ev) -> f64 {
    let lo = ev.heads.first().map_or(0, |h| h.pos);
    let hi = ev.heads.last().map_or(0, |h| h.pos);
    (hi - lo) as f64 / 2.0 + 1.0
}

/// How wide a chord's arpeggio is drawn, as its style says (score #1026).
pub(crate) fn arpeggio_width(ev: &Ev) -> f64 {
    match ev.arp_style {
        ArpStyle::Wave | ArpStyle::ArrowUp | ArpStyle::ArrowDown => glyph("wiggleArpeggiatoUp").advance,
        ArpStyle::Bracket => ARP_BRACKET_PROTRUSION + RULE.staff,
        ArpStyle::Paren => crate::marks::curve_height(chord_extent(ev), ARP_PAREN_LIMIT, ARP_PAREN_RATIO) + RULE.curve_mid / 2.0,
    }
}

/// `\arpeggioBracket`'s bracket at `x`, from `y0` down to `y1`: a line a
/// staff line thick, its ends turned right, toward the chord.
fn draw_arp_bracket(pen: &mut Pen, x: f64, y0: f64, y1: f64) {
    let t = RULE.staff;
    pen.rect(x, y0, t, y1 - y0);
    pen.rect(x, y0, ARP_BRACKET_PROTRUSION + t, t);
    pen.rect(x, y1 - t, ARP_BRACKET_PROTRUSION + t, t);
}

/// `\arpeggioParenthesis`'s curve at `x`, from `y0` down to `y1`: a slur's
/// outline over that height, stood up, its belly to the left at `x`.
fn draw_arp_paren(pen: &mut Pen, x: f64, y0: f64, y1: f64) {
    let hgt = crate::marks::curve_height(y1 - y0, ARP_PAREN_LIMIT, ARP_PAREN_RATIO);
    // Drawn lying along x from y0 to y1, bulging up (to −y), then turned:
    // its x is the stood curve's y, its y how far left of the ends it bulges.
    let Some(cmds) = crate::marks::arc_cmds(y0, 0.0, y1, 0.0, -1.0, hgt) else { return };
    let right = x + hgt + RULE.curve_mid / 2.0;
    let mut stood = cmds.clone();
    let mut ci = 0;
    while ci < cmds.len() {
        let args = args_of(cmds[ci]);
        for j in (0..args).step_by(2) {
            stood[ci + 1 + j] = right + cmds[ci + 2 + j];
            stood[ci + 2 + j] = cmds[ci + 1 + j];
        }
        ci += 1 + args;
    }
    pen.fill(&stood, 0.0, 0.0);
}

/// An arpeggio's wavy line with an arrow head (score #1026), as LilyPond's
/// `Arpeggio::print` with `arpeggio-direction`: the head takes its height
/// from the line's end it points to, and stands where the next segment of
/// the wiggle would — Emmentaler draws them to join.
fn draw_arp_arrow(pen: &mut Pen, x: f64, y0: f64, y1: f64, up: bool) {
    let g = glyph("wiggleArpeggiatoUp");
    let step = g.advance;
    let name = if up { "wiggleArpeggiatoUpArrow" } else { "wiggleArpeggiatoDownArrow" };
    let arrow = glyph(name);
    let head = arrow.bbox[3] - arrow.bbox[1];
    if up {
        let top = y0 + head;
        let mut y = y1 - g.bbox[3];
        loop {
            pen.glyph("wiggleArpeggiatoUp", x, y);
            if y + g.bbox[1] <= top {
                break;
            }
            y -= step;
        }
        pen.glyph(name, x, y - step);
    } else {
        // The head's point at the foot, the wiggle from a step over it.
        pen.glyph(name, x, y1);
        let mut y = y1 - step;
        loop {
            pen.glyph("wiggleArpeggiatoUp", x, y);
            if y + g.bbox[1] <= y0 {
                break;
            }
            y -= step;
        }
    }
}

/// How high the sostenuto bracket's hook rises where the pedal is let go.
const PEDAL_HOOK: f64 = 1.0;

/// How far a whole note's tremolo strokes start from its head's middle.
const TREMOLO_OFF_HEAD: f64 = 1.4;
/// How much a tremolo's stroke rises across its width.
const TREMOLO_RISE: f64 = 0.5;

/// The strokes a tremolo draws: one for each beam the repetition has that
/// the note has not, one at least.
fn tremolo_strokes(ev: &Ev) -> i64 {
    let mut strokes = 0;
    let mut v = ev.tremolo;
    while v > 4 {
        strokes += 1;
        v /= 2;
    }
    (strokes - flags(ev.base)).max(1)
}

/// How far a whole note's tremolo reaches past its head's middle — over
/// its highest head when its stem would go up, under its lowest otherwise —
/// ink and all, for what is placed around it (score #982); none for a note
/// with a stem, whose strokes stay on it.
pub(crate) fn tremolo_reach(ev: &Ev) -> Option<f64> {
    if ev.base != 1 || ev.tremolo <= 0 {
        return None;
    }
    let height = (tremolo_strokes(ev) - 1) as f64 * RULE.beam_step;
    Some(TREMOLO_OFF_HEAD + height + (TREMOLO_RISE + RULE.beam) / 2.0)
}

/// A tremolo's strokes across a stem at `x`, centred on `y` — or over a
/// whole note's head: a stroke for each beam the repetition has that the
/// note has not.
fn draw_tremolo(pen: &mut Pen, ev: &Ev, top: f64, x: f64, y: f64, up: bool) {
    let _ = top;
    let n = tremolo_strokes(ev);
    let (w, rise) = (if ev.base <= 1 { 1.4 } else { 1.1 }, TREMOLO_RISE);
    let step = RULE.beam_step;
    let height = (n - 1) as f64 * step;
    let first = if ev.base <= 1 {
        if up {
            y - TREMOLO_OFF_HEAD - height
        } else {
            y + TREMOLO_OFF_HEAD
        }
    } else {
        y - height / 2.0
    };
    for k in 0..n {
        let yc = first + k as f64 * step;
        let (xa, xb) = (x - w / 2.0, x + w / 2.0);
        let (ya, yb) = (yc + rise / 2.0, yc - rise / 2.0);
        let t = RULE.beam;
        pen.fill(&[0.0, xa, ya - t / 2.0, 1.0, xb, yb - t / 2.0, 1.0, xb, yb + t / 2.0, 1.0, xa, ya + t / 2.0, 4.0], 0.0, 0.0);
    }
}

/// `\ottava`'s bracket: its figure in bold, dashes to the end of the run,
/// and a hook back toward the staff where it ends.
fn draw_ottava(pen: &mut Pen, ot: &OttavaPlace, top: f64) {
    let e = ottava_em();
    let y = top + ot.y;
    let end_text = pen.text(&ot.text, Weight::Bold, ot.x0, y, e);
    let (t, b) = text_box(&ot.text, Weight::Bold, e);
    let mid = y + (t + b) / 2.0;
    let line_y = mid;
    let mut x = end_text + 0.3;
    let (dash, gap, thick) = (0.6, 0.4, 0.1);
    while x < ot.x1 {
        let to = (x + dash).min(ot.x1);
        pen.rect(x, line_y - thick / 2.0, to - x, thick);
        x = to + gap;
    }
    if ot.hook {
        let h = 0.8;
        if ot.up {
            pen.rect(ot.x1 - thick, line_y - thick / 2.0, thick, h);
        } else {
            pen.rect(ot.x1 - thick, line_y - h + thick / 2.0, thick, h);
        }
    }
}

/// A dashed line from `x0` to `x1` at `y`, as an ottava's or a spanner's.
fn dashes(pen: &mut Pen, mut x: f64, x1: f64, y: f64) {
    let (dash, gap, thick) = (0.6, 0.4, 0.1);
    while x < x1 {
        let to = (x + dash).min(x1);
        pen.rect(x, y - thick / 2.0, to - x, thick);
        x = to + gap;
    }
}

/// A text spanner: its words, then dashes.
fn draw_span(pen: &mut Pen, sp: &crate::marks::SpanPlace, top: f64) {
    let e = em(0.0);
    let y = top + sp.y;
    let mut x = sp.x0;
    let mid = if sp.runs.is_empty() {
        y
    } else {
        let w = crate::marks::runs_width(&sp.runs, e);
        draw_runs(pen, &sp.runs, sp.x0, y, e);
        x += w + 0.4;
        let (t, b) = crate::marks::runs_box(&sp.runs, e);
        y + (t + b) / 2.0
    };
    dashes(pen, x, sp.x1, mid);
}

/// A rehearsal mark, a segno or a coda.
fn draw_mark(pen: &mut Pen, mk: &MarkPlace, top: f64) {
    let e = mark_em();
    draw_runs(pen, &mk.runs, mk.x, top + mk.y, e);
    if mk.frame.is_empty() {
        return;
    }
    // `format-mark-box-letters` and its kin: a box or a circle round it.
    let w = crate::marks::runs_width(&mk.runs, e);
    let (t, b) = crate::marks::runs_box(&mk.runs, e);
    let pad = crate::marks::FRAME_PAD;
    let line = 0.1;
    if mk.frame == "circle" {
        let r = (w.max(b - t)) / 2.0 + pad;
        draw_ring(pen, mk.x + w / 2.0, top + mk.y + (t + b) / 2.0, r, line);
        return;
    }
    let (x0, x1, y0, y1) = (mk.x - pad, mk.x + w + pad, top + mk.y + t - pad, top + mk.y + b.max(0.0) + pad);
    pen.rect(x0, y0, x1 - x0, line);
    pen.rect(x0, y1 - line, x1 - x0, line);
    pen.rect(x0, y0, line, y1 - y0);
    pen.rect(x1 - line, y0, line, y1 - y0);
}

/// A note's grace notes, small, before it: heads, accidentals and ledger
/// lines, stems with a flag or under one beam, the slash of an
/// acciaccatura, and its slur — or an appoggiatura's — to the note.
fn draw_graces(pen: &mut Pen, ev: &Ev, top: f64) {
    draw_grace_group(pen, ev, &ev.graces, 0.0, top);
}

/// `\afterGrace`'s notes, after `ev`: where they were laid out, moved
/// right by `shift` — up to the next note, as LilyPond sets them — and with
/// no slur, which LilyPond leaves to the source.
fn draw_after_graces(pen: &mut Pen, ev: &Ev, shift: f64, top: f64) {
    draw_grace_group(pen, ev, &ev.after_graces, shift, top);
}

/// How far `ev`'s after-grace notes move right: up to half a space before
/// `next` (where the next note's ink starts, or the bar line), never left of
/// where they were laid out.
pub(crate) fn after_shift(ev: &Ev, next: f64) -> f64 {
    let Some(last) = ev.after_graces.last() else { return 0.0 };
    let end = ev.x + last.x + last.head_w.unwrap_or(0.0);
    (next - 0.6 - end).max(0.0)
}

/// Where the next note's ink starts after `ev` in its bar: the next item
/// of its voice, else the bar line.
pub(crate) fn next_left(bar: &Bar, ev: &Ev) -> f64 {
    bar.items.iter().filter(|o| o.start > ev.start && o.voice == ev.voice && !o.spacer).map(|o| o.x - o.left).fold(bar.x1, f64::min)
}

/// Grace notes, small: heads, accidentals and ledger lines, stems with a
/// flag or under one beam, the slash of an acciaccatura, and its slur — or
/// an appoggiatura's — to the note. `dx` moves them all right.
fn draw_grace_group(pen: &mut Pen, ev: &Ev, graces: &[Ev], dx: f64, top: f64) {
    let Some(first) = graces.first() else { return };
    let k = GRACE_K;
    let beamed = first.beam.is_some();
    let mut stems: Vec<f64> = Vec::new();
    for g in graces {
        let x = ev.x + g.x + dx;
        let hname = head_name(g.base);
        let hw = g.head_w.unwrap_or(0.0);
        let hi = g.heads.last().map_or(0, |h| h.pos);
        let lo = g.heads.first().map_or(0, |h| h.pos);
        let lt = RULE.ledger * k;
        let mut pos = 6;
        while pos <= hi {
            pen.rect(x - hw * 0.2, top + y_of(pos) - lt / 2.0, hw * 1.4, lt);
            pos += 2;
        }
        pos = -6;
        while pos >= lo {
            pen.rect(x - hw * 0.2, top + y_of(pos) - lt / 2.0, hw * 1.4, lt);
            pos -= 2;
        }
        for hd in &g.heads {
            let y = top + y_of(hd.pos);
            pen.outline(&glyph(hname).fill, x, y, k);
            if let Some(acc) = hd.acc {
                let a = glyph(acc_name(acc));
                pen.outline(&a.fill, x - a.advance * k - 0.15, y, k);
            }
        }
        if g.base <= 1 {
            continue;
        }
        let head = glyph(hname);
        let tip = top + g.stem_end;
        let sx = if g.up { x + hw - RULE.stem * k } else { x };
        if g.up {
            let root = top + y_of(lo) + head.anchors.get("stemUpSE").map_or(0.0, |a| a[1]) * k;
            pen.rect(sx, tip, RULE.stem * k, root - tip);
        } else {
            let root = top + y_of(hi) + head.anchors.get("stemDownNW").map_or(0.0, |a| a[1]) * k;
            pen.rect(sx, root, RULE.stem * k, tip - root);
        }
        stems.push(sx);
        if !beamed && flags(g.base) > 0 {
            let flag = flag_name(g.base, g.up);
            let anchor = glyph(&flag).anchors.get(if g.up { "stemUpNW" } else { "stemDownSW" }).copied().unwrap_or([0.0, 0.0]);
            pen.outline(&glyph(&flag).fill, sx - anchor[0] * k, tip - anchor[1] * k, k);
        }
        let slashed = matches!(g.grace, Some(GraceKind::Acciaccatura | GraceKind::Slashed));
        if slashed && (graces.len() == 1 || std::ptr::eq(g, first)) {
            let name = if g.up { "graceNoteSlashStemUp" } else { "graceNoteSlashStemDown" };
            pen.outline(&glyph(name).fill, sx, tip, k);
        }
    }
    if beamed && stems.len() > 1 {
        let up = first.up;
        let n = graces.iter().map(|g| flags(g.base)).max().unwrap_or(1);
        let y = top + first.stem_end;
        let (xa, xb) = (stems[0], stems[stems.len() - 1] + RULE.stem * k);
        let t = RULE.beam * k;
        for level in 0..n {
            let off = level as f64 * RULE.beam_step * k * if up { 1.0 } else { -1.0 };
            let y0 = if up { y + off } else { y + off - t };
            pen.rect(xa, y0, xb - xa, t);
        }
    }
    if dx == 0.0 && std::ptr::eq(graces, ev.graces.as_slice()) {
        if let Some((xa, ya, xb, yb, dir)) = crate::marks::grace_slur(ev) {
            let hgt = crate::marks::curve_height((xb - xa).max(0.1), 1.0, 0.333);
            if let Some(cmds) = crate::marks::arc_cmds(xa, ya, xb, yb, dir, hgt) {
                pen.fill(&cmds, 0.0, top);
            }
        }
    }
}

/// A ring at `(x, y)`, `r` its outer radius, `t` thick: the outer circle one
/// way round and the inner the other, so the fill leaves the middle empty.
fn draw_ring(pen: &mut Pen, x: f64, y: f64, r: f64, t: f64) {
    let circle = |r: f64, turn: f64| -> Vec<f64> {
        let c = 0.552_284_749_830_793_4 * r;
        let ry = r * turn;
        let cy = c * turn;
        vec![
            0.0,
            x + r,
            y,
            3.0,
            x + r,
            y + cy,
            x + c,
            y + ry,
            x,
            y + ry,
            3.0,
            x - c,
            y + ry,
            x - r,
            y + cy,
            x - r,
            y,
            3.0,
            x - r,
            y - cy,
            x - c,
            y - ry,
            x,
            y - ry,
            3.0,
            x + c,
            y - ry,
            x + r,
            y - cy,
            x + r,
            y,
            4.0,
        ]
    };
    let mut cmds = circle(r, 1.0);
    cmds.extend(circle(r - t, -1.0));
    pen.fill(&cmds, 0.0, 0.0);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// A dotted eighth, stem up and unbeamed: on a line its dot goes in the
    /// space above, where the flag hangs — it stands past the flag; in a
    /// space, under the flag's tip, it stays by the head.
    #[test]
    fn a_dotted_eighths_dot_stands_past_its_flag() {
        let eng = crate::engrave(r"{ \time 2/4 g'8.~ g'4 r16 | f'8.~ f'4 r16 | a'8.~ a'4 r16 }", 120.0, &crate::Layout::default()).unwrap();
        let dotted: Vec<&Ev> = eng.staves[0].iter().flat_map(|b| &b.items).filter(|e| e.dots == 1 && e.k == Kind::Note).collect();
        assert_eq!(dotted.len(), 3);
        let dot_pos = |ev: &Ev| {
            let pos = ev.heads[0].pos;
            if pos % 2 == 0 {
                pos + 1
            } else {
                pos
            }
        };
        let flag = glyph(&flag_name(8, true));
        for ev in &dotted {
            assert!(ev.up && ev.beam.is_none(), "a lone eighth, stem up");
            let flag_right = stem_x(ev) - ev.x - RULE.stem - flag.anchors["stemUpNW"][0] + flag.bbox[2];
            let moved = past_flag(ev, dot_pos(ev));
            let flag_bottom = ev.stem_end + flag.bbox[3];
            let dot_top = y_of(dot_pos(ev)) - 0.224;
            if dot_top < flag_bottom {
                // The flag reaches the dot's height: the dot starts right of it.
                assert!(moved >= flag_right + 0.1, "the dot at {moved} is under the flag ending at {flag_right}");
            } else {
                assert!(moved == 0.0, "a dot clear of the flag stays by its head");
            }
        }
        // g' is on a line (its dot under the flag), f' and a' in a space.
        assert!(past_flag(dotted[0], dot_pos(dotted[0])) > 0.0);
        assert!(past_flag(dotted[2], dot_pos(dotted[2])) == 0.0);
    }
}
