//! Laying a score out: beams, spacing, lines, places, stems, staves and
//! pages (`eui_builders_score.sl`, "Stems and beams" to "Placing" and
//! "Several staves"). Function for function the Soli engraver's, under
//! the same names without their `score_` prefix.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;

use crate::breaking::{line_starts, Hang, Opts, Widths};
use crate::glyphs::{glyph, Weight};
use crate::marks::{self, curves, reach, DynEl, HairpinPiece, MarkPlace, OttavaPlace, ScriptPlace, SpanPlace, TempoMark, TextPlace, TupletPlace, Volta};
use crate::measure::{measures, measures_keeping, Bar, Beam, Changes, Opening};
use crate::parse::{refuse, Clef, Ev, Group, GroupKind, Kind, Parsed, Sign, StaffKind, Syllable, TabMark, Tempo, GUITAR};
use crate::text::{em, header_lines, text_width, HeadBlock};
use crate::vertical::{Skyline, Spec, Spring};
use crate::{Layout, ScoreError, RULE, WHOLE};

/// What a line ends with when the next one opens with a new key or metre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Courtesy {
    /// One staff's next opening.
    Single(Opening),
    /// Each staff's, for a shared bar.
    Multi(Vec<Opening>),
}

/// One staff's line of music.
#[derive(Debug, Clone, Default)]
pub struct Line {
    /// Its bars, by index into its staff's bars.
    pub bars: Range<usize>,
    /// Where the staff starts.
    pub left: f64,
    /// Where the music starts, after the clef, key and time.
    pub prefix: f64,
    /// Where the staff ends.
    pub right: f64,
    /// Where the last bar line ends.
    pub bar_end: f64,
    /// The stretch.
    pub k: f64,
    /// Room for the next line's opening, announced at this one's end.
    pub courtesy: f64,
    /// That opening.
    pub courtesy_bar: Option<Courtesy>,
    /// The staff's top line, from the page's top.
    pub top: f64,
    /// Where the ink ends.
    pub bottom: f64,
    /// How far the ink reaches above the top line.
    pub reach_hi: f64,
    /// Its page.
    pub page: usize,
    /// Ties and slurs, as fill commands in staff spaces.
    pub curves: Vec<Vec<f64>>,
    /// Each of `curves`, by its index: what it is, the note it starts on
    /// and the control points of its middle line.
    pub curve_places: Vec<marks::CurvePlace>,
    /// Tempo marks.
    pub marks: Vec<TempoMark>,
    /// Endings' brackets.
    pub voltas: Vec<Volta>,
    /// Tuplets' numbers and brackets.
    pub tuplets: Vec<TupletPlace>,
    /// Articulations.
    pub scripts: Vec<ScriptPlace>,
    /// Dynamics and hairpins.
    pub dynamics: Vec<DynEl>,
    /// Words.
    pub texts: Vec<TextPlace>,
    /// The baseline its syllables stand on, when it has any.
    pub lyric_y: Option<f64>,
    /// How many lines of lyrics it holds: its verses, one under another.
    pub lyric_lines: usize,
    /// Hairpins, before they are placed.
    pub hairpins: Vec<HairpinPiece>,
    /// In a score of several staves, which.
    pub staff_index: Option<usize>,
    /// The widest clef of the line's staves.
    pub clef_w: Option<f64>,
    /// The widest key.
    pub key_w: Option<f64>,
    /// How far its bar lines run on down to the next staff.
    pub connect_down: f64,
    /// Glissandi: from `(x, y)` to `(x, y)`.
    pub glissandi: Vec<[f64; 4]>,
    /// `\ottava`'s brackets.
    pub ottavas: Vec<OttavaPlace>,
    /// Rehearsal marks, segni and codas.
    pub rehearsal: Vec<MarkPlace>,
    /// What kind of staff it is.
    pub kind: StaffKind,
    /// Text spanners, `\startTextSpan` … `\stopTextSpan`.
    pub spans: Vec<SpanPlace>,
    /// The sostenuto pedal's brackets on this line, after its "Sost. Ped."
    /// (score #1026).
    pub pedal_brackets: Vec<crate::marks::PedalBracket>,
    /// Left out of its system: an empty staff `\RemoveEmptyStaves` removes.
    pub hidden: bool,
    /// The title over it when a movement starts with it: `piece`, `opus`.
    pub title: Option<(String, String)>,
    /// Where they start: the piece's left, the opus's right.
    pub title_x: (f64, f64),
    /// Their baseline, once placed.
    pub title_y: Option<f64>,
    /// A staff drawn smaller or larger (`StaffSymbol.staff-space`,
    /// `\magnifyStaff`, score #407): laid out as a staff of the usual size,
    /// and drawn at this scale from its top line, each note shrunk about
    /// its own place so that the columns stay the system's. None at 1.
    pub scale: Option<f64>,
}

/// How far a line's ink reaches above its top line and below it, on the
/// page: a smaller staff's reaches less.
pub(crate) fn line_reach(bars: &[Bar], line: &Line) -> (f64, f64) {
    let (hi, lo) = reach(bars, line);
    let s = line.scale.unwrap_or(1.0);
    (hi * s, lo * s)
}

/// How tall a staff of a kind is, from its top line to its bottom one.
pub(crate) fn staff_height(kind: StaffKind) -> f64 {
    match kind {
        StaffKind::Tab => 7.5,
        StaffKind::TabStrings(n) => 1.5 * (f64::from(n) - 1.0),
        _ => 4.0,
    }
}

/// The size of a chord's name: LilyPond's `font-size` 1.5.
pub(crate) fn chord_em() -> f64 {
    em(1.5)
}

/// The baseline chord names stand on, in their line's frame.
pub(crate) const CHORD_BASE: f64 = 3.0;

/// The size of a figured bass's figures.
pub(crate) fn figure_em() -> f64 {
    em(-1.0)
}

/// A figure's first baseline in its line's frame, and how far each line of
/// it is under the one above.
pub(crate) fn figure_line(k: usize) -> f64 {
    let step = crate::draw::digit_height(figure_em()) * 1.25;
    step + 0.2 + step * k as f64
}

/// A figure's width: its widest line.
pub(crate) fn figure_width(ev: &Ev) -> f64 {
    ev.figures.iter().map(|line| marks::runs_width(line, figure_em())).fold(0.0, f64::max)
}

/// The size of a tablature's frets, which LilyPond sets in bold.
pub(crate) fn fret_em() -> f64 {
    em(-1.5)
}

/// Each head of a tablature's note on a string, with its fret: the string
/// written (`\\5`), or the highest string the note reaches with a fret
/// of 0 or more not taken by another head of the chord, the highest note
/// first. And how each fret is drawn (score #1026): a cross for a dead
/// note, angle brackets for a harmonic, nothing for a head that `tied`
/// (the keys a tie from the note before reaches) holds on.
pub(crate) fn tab_frets(ev: &mut Ev, tuning: &[i64], tied: &[i64]) {
    let tuning = if tuning.is_empty() { &GUITAR[..] } else { tuning };
    let open = |s: i64| tuning.get((s - 1) as usize).copied();
    let style = ev.look.sym("NoteHead.style").map(str::to_owned);
    let mut used: Vec<i64> = Vec::new();
    let mut out = Vec::new();
    let mut marks = Vec::new();
    for h in ev.heads.iter().rev() {
        let key = crate::parse::semitones(h.d, h.alter) + 48;
        // A string that cannot sound the note is not the one it is played on.
        let written = ev.strings.iter().find(|s| s.0 == h.d).map(|s| s.1).filter(|&s| !used.contains(&s) && open(s).is_some_and(|o| key >= o));
        let string = written.or_else(|| (1..=tuning.len() as i64).find(|&s| !used.contains(&s) && open(s).is_some_and(|o| key >= o)));
        let Some(s) = string else { continue };
        used.push(s);
        out.push((s, key - open(s).unwrap_or(key)));
        marks.push(if tied.contains(&key) {
            TabMark::Tied
        } else if style.as_deref() == Some("cross") {
            TabMark::Dead
        } else if ev.harmonics.contains(&h.d) || style.as_deref().is_some_and(|s| s.starts_with("harmonic")) {
            TabMark::Harmonic
        } else {
            TabMark::Fret
        });
    }
    ev.tab = out;
    ev.tab_marks = marks;
}

/// What a tablature's `k`th fret of `ev` is drawn as, LilyPond's
/// `TabNoteHead`: its number; `X` for a dead note (drawn as the cross
/// head); `<12>` for a harmonic; for a tied note nothing, or `(12)` when
/// it starts a line (`line_start`).
pub fn tab_label(ev: &Ev, k: usize, line_start: bool) -> Option<String> {
    let &(_, fret) = ev.tab.get(k)?;
    match ev.tab_marks.get(k).copied().unwrap_or_default() {
        TabMark::Fret => Some(fret.to_string()),
        TabMark::Dead => Some("X".to_string()),
        TabMark::Harmonic => Some(format!("<{fret}>")),
        TabMark::Tied => line_start.then(|| format!("({fret})")),
    }
}

/// How wide a fret is drawn at size `e`.
pub(crate) fn tab_label_width(label: &str, e: f64) -> f64 {
    if label == "X" {
        glyph("noteheadXBlack").advance * e / fret_em()
    } else {
        text_width(label, Weight::Bold, e)
    }
}

/// The size of a grace note's frets: LilyPond's `TabNoteHead.font-size`
/// -4 under `graceSettings`, against its -2.
pub(crate) fn grace_fret_em() -> f64 {
    em(-4.0)
}

/// A tablature note's grace notes, each its frets small, left of the note
/// and apart from one another as their widest fret; the note's room on the
/// left grows by them.
fn tab_graces(ev: &mut Ev, tuning: &[i64]) {
    if ev.graces.is_empty() {
        return;
    }
    let e = grace_fret_em();
    let mut widths = Vec::with_capacity(ev.graces.len());
    for g in &mut ev.graces {
        tab_frets(g, tuning, &[]);
        widths.push((0..g.tab.len()).filter_map(|k| tab_label(g, k, false)).map(|l| tab_label_width(&l, e)).fold(0.3, f64::max));
    }
    let gap = 0.45;
    let mut x = -ev.left - gap;
    for (g, w) in ev.graces.iter_mut().zip(widths).rev() {
        // `x` is where its fret's right edge goes; its centre is drawn on
        // the head's middle, so the head starts half a head left of that.
        g.head_w = Some(0.0);
        g.x = x - w / 2.0;
        x -= w + gap;
    }
    ev.left = -x - gap + 0.1;
}

/// A system: one line, or one line of each staff.
#[derive(Debug, Clone, Default)]
pub struct System {
    /// Its lines, one a staff.
    pub lines: Vec<Line>,
    /// Several staves.
    pub multi: bool,
    /// Each staff's top line from the first's.
    pub offsets: Vec<f64>,
    /// The ink's reach, above the first staff and below the last.
    pub reach: Option<(f64, f64)>,
    /// The names printed left of each staff.
    pub names: Vec<String>,
    /// The first system.
    pub first_line: bool,
    /// Where its staves start.
    pub left: f64,
    /// Where they end.
    pub right: f64,
    /// Its first staff's top line, from the page's top.
    pub top: f64,
    /// Where its ink ends.
    pub bottom: f64,
    /// How far its ink reaches above it.
    pub reach_hi: f64,
    /// Its page.
    pub page: usize,
    /// What crosses between its staves — kneed beams and their stems,
    /// curves from one staff to the other, a voice's staff-switch line — as
    /// fill commands in its frame: y down from its first staff's top line.
    pub cross: Vec<Vec<f64>>,
    /// Its kneed beams, placed.
    pub kneed: Vec<crate::cross::KneedBeam>,
}

/// A page and its systems.
#[derive(Debug, Clone, Default)]
pub struct Page {
    /// From 0.
    pub index: usize,
    /// Its systems, by index; none on a page of words alone, a title page.
    pub systems: Vec<usize>,
    /// The book part it is a page of, from 0 (`\bookpart`; score #1025).
    pub part: usize,
    /// A book part starts on it.
    pub part_first: bool,
}

/// A score laid out.
#[derive(Debug, Clone, Default)]
pub struct Engraved {
    /// Each staff's bars.
    pub staves: Vec<Vec<Bar>>,
    /// The systems.
    pub systems: Vec<System>,
    /// How tall it is on a screen.
    pub height: f64,
    /// The line width.
    pub width: f64,
    /// Where the staves start.
    pub left: f64,
    /// The titles.
    pub header: HeadBlock,
    /// The page the titles are on: the first, unless title pages of words
    /// alone come before the book part they title (score #1025).
    pub head_page: usize,
    /// The pages.
    pub pages: Vec<Page>,
    /// The paper's height, on paper.
    pub paper: Option<f64>,
    /// Its pages are numbered: on paper, which has margins. A screen cut
    /// into pages (`page_h` alone) has a pager saying which page it is.
    pub numbered: bool,
    /// The staves' groups.
    pub groups: Vec<Group>,
    /// The room a page's header takes over the titles (`Layout::head_room`).
    pub head_room: f64,
    /// The words written outside the music — before the first score,
    /// between two, after the last (score #1031, #1025) — each piece of one
    /// face where it is set, from the top of the first page down.
    pub after: Vec<AfterWords>,
    /// The family its words are set in (score #1028): what draws it sets
    /// them in again.
    pub family: crate::glyphs::Family,
}

/// Words written outside the music, of one face and one size, where they
/// are set.
#[derive(Debug, Clone, PartialEq)]
pub struct AfterWords {
    /// The words.
    pub text: String,
    /// Their face.
    pub weight: Weight,
    /// Their em.
    pub em: f64,
    /// Where they start.
    pub x: f64,
    /// Their baseline, from the top of their page.
    pub y: f64,
    /// The page they are on.
    pub page: usize,
}

/// From the top of a block of words to its first baseline when it starts
/// a page, as far as a line is from the next: LilyPond's `baseline-skip`.
const AFTER_STEP: f64 = crate::markup::BASELINE_SKIP;

/// The blocks of words the page stacker sets among the systems (score
/// #1025): each `\markup` written outside the music, laid out on the
/// line's width and cut into rows.
pub(crate) struct Flow<'a> {
    /// Each block, and its rows.
    blocks: Vec<(&'a crate::markup::Block, Vec<crate::markup::Row>)>,
    /// How many of them the titles follow.
    head_after: usize,
    /// The first score starts a book part.
    first_part: bool,
    /// Where a line starts.
    left: f64,
    /// Each book part's top and bottom margins, over the layout's.
    margins: Vec<(f64, f64)>,
}

impl<'a> Flow<'a> {
    /// The words of `parsed` on lines `width` wide starting at `left`.
    fn of(parsed: &'a Parsed, width: f64, left: f64, layout: &Layout) -> Self {
        let blocks = parsed.blocks.iter().map(|b| (b, crate::markup::rows(&b.markup, width, &parsed.header))).collect();
        // A book part's own margins, on paper: how far from the file's.
        let mut margins = vec![(0.0, 0.0)];
        let whole = crate::Paper::of(&parsed.paper);
        for spec in &parsed.part_papers {
            let own = crate::Paper::of(&crate::parse::PaperSpec { staff_size: parsed.paper.staff_size, size: parsed.paper.size.clone(), ..spec.clone() });
            margins.push(if layout.page_h.is_some() && layout.top.is_some() { (own.top - whole.top, own.bottom - whole.bottom) } else { (0.0, 0.0) });
        }
        Flow { blocks, head_after: parsed.head_after, first_part: parsed.first_part, left, margins }
    }
}

/// What the page stacker sets: a system, or a row of a block of words.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Item {
    System(usize),
    /// The block, and its row.
    Row(usize, usize),
}

/// The pages, and the words on them.
struct Stacked {
    pages: Vec<Page>,
    words: Vec<AfterWords>,
    /// The page the titles are on.
    head_page: usize,
    /// Where the words' ink ends, on a screen.
    bottom: f64,
}

impl Stacked {
    /// Into `eng`, whose systems it placed.
    fn into(self, eng: &mut Engraved, layout: &Layout) {
        eng.pages = self.pages;
        eng.after = self.words;
        eng.head_page = self.head_page;
        if layout.page_h.is_none() && !eng.after.is_empty() {
            // On a screen the score is as tall as its words.
            eng.height = eng.height.max(self.bottom - crate::text::DESCENT * em(0.0) + 1.5);
        }
    }
}

pub(crate) fn y_of(pos: i64) -> f64 {
    2.0 - pos as f64 / 2.0
}

// ---- Stems and beams --------------------------------------------------

/// The beams a beamed note has: its flags, or under `\repeat tremolo` the
/// written notes' (score #1026).
pub(crate) fn beam_levels(ev: &Ev) -> i64 {
    if ev.trem_beams > 0 {
        ev.trem_beams
    } else {
        flags(ev.base)
    }
}

pub(crate) fn flags(base: i64) -> i64 {
    match base {
        8 => 1,
        16 => 2,
        32 => 3,
        64 => 4,
        128 => 5,
        _ => 0,
    }
}

fn stem_up(ev: &Ev) -> bool {
    let top = ev.heads.last().map_or(0, |h| h.pos);
    let low = ev.heads.first().map_or(0, |h| h.pos);
    low + top < 0
}

/// The windows a bar's beams follow: its metre's — and where it shows
/// another over bars of the same length (`timeSignatureFraction` with
/// `\scaleDurations`), the shown metre's, shrunk or stretched to the bar:
/// 9/8 over 3/4 beams its scaled eighths three by three.
pub(crate) fn bar_windows(bar: &Bar) -> (i64, i64) {
    let Some(real) = bar.beats else { return beam_windows(bar.time) };
    let (a, b) = beam_windows(bar.time);
    let (real_len, shown_len) = (real.0 * WHOLE / real.1, bar.time.0 * WHOLE / bar.time.1);
    if shown_len == 0 || (a * real_len) % shown_len != 0 || (b * real_len) % shown_len != 0 {
        return beam_windows(real);
    }
    (a * real_len / shown_len, b * real_len / shown_len)
}

pub(crate) fn beam_windows(time: (i64, i64)) -> (i64, i64) {
    let (num, den) = time;
    let beat = WHOLE / den;
    if den == 8 && num % 3 == 0 {
        return (WHOLE * 3 / 8, WHOLE * 3 / 8);
    }
    if num == 4 && den == 4 {
        return (WHOLE / 2, WHOLE / 4);
    }
    if den == 4 && (num == 2 || num == 3) {
        return (num * beat, WHOLE / 4);
    }
    if num == 2 && den == 2 {
        return (WHOLE / 2, WHOLE / 4);
    }
    (beat, beat)
}

/// A bar's notes and rests a voice at a time, by index: everything but the
/// second voice, then the second — one list for a bar of one voice.
pub(crate) fn voice_lists(bar: &Bar) -> Vec<Vec<usize>> {
    let all = 0..bar.items.len();
    if !bar.poly {
        return vec![all.collect()];
    }
    // One list a voice, in their order; a note outside the voices goes with the first.
    let mut lists: Vec<Vec<usize>> = Vec::new();
    for v in 1u8..=4 {
        let list: Vec<usize> = all.clone().filter(|&j| bar.items[j].voice.unwrap_or(1) == v).collect();
        if !list.is_empty() {
            lists.push(list);
        }
    }
    lists
}

/// Whether a staff of a kind beams its notes: a tablature shows no rhythm,
/// and chord names have no stems.
fn beamed(kind: StaffKind) -> bool {
    matches!(kind, StaffKind::Notes | StaffKind::Drums | StaffKind::Ossia | StaffKind::Rhythmic)
}

pub(crate) fn beams(bars: &mut [Bar]) -> Result<(), ScoreError> {
    for bar in bars.iter_mut() {
        let wins = bar_windows(bar);
        // `\set Timing.beatStructure`, `baseMoment`, `beamExceptions`: the
        // groups the beams end at, the bar's first note's settings say.
        let groups = bar.items.first().and_then(|ev| crate::look::beam_groups(&ev.look, bar.metre()));
        let mut all: Vec<Vec<usize>> = Vec::new();
        for list in voice_lists(bar) {
            all.extend(beam_voice(bar, &list, wins, groups.as_deref())?);
        }
        // In the order of their first notes, as the drawing meets them.
        all.sort_by_key(|g| g[0]);
        // Each beam's side, where `\stemUp` or `\stemDown` told it.
        let mut told: Vec<Option<bool>> = Vec::new();
        for g in all {
            let mut lowest = 0;
            let mut highest = 0;
            for &j in &g {
                let ev = &bar.items[j];
                if let Some(h) = ev.heads.first() {
                    if h.pos < lowest {
                        lowest = h.pos;
                    }
                }
                if let Some(h) = ev.heads.last() {
                    if h.pos > highest {
                        highest = h.pos;
                    }
                }
            }
            let mut up = -lowest > highest;
            // A note moved to a staff that plays nothing with it stems by its place.
            if let Some(v) = bar.items[g[0]].voice.filter(|_| !bar.items[g[0]].free) {
                up = v % 2 == 1;
            }
            // `Beam.positions` set and no direction: the stems go to the beam.
            if let Some((l, r)) = bar.items[g[0]].look.pair("Beam.positions").filter(|_| bar.items[g[0]].voice.is_none()) {
                let mid = f64::from((lowest + highest) as i32) / 4.0;
                up = (l + r) / 2.0 > mid;
            }
            // `\stemUp`, `\stemDown`: over the voice's direction too.
            if bar.items[g[0]].stem_dir != 0 {
                up = bar.items[g[0]].stem_dir > 0;
            }
            let gi = bar.beams.len();
            told.push((bar.items[g[0]].stem_dir != 0).then_some(up));
            for &j in &g {
                bar.items[j].beam = Some(gi);
                bar.items[j].up = up;
            }
            bar.beams.push(Beam { notes: g, up, ..Beam::default() });
        }
        for ev in &mut bar.items {
            if ev.k != Kind::Note {
                continue;
            }
            match ev.voice.filter(|_| !ev.free) {
                Some(v) => ev.up = v % 2 == 1,
                None if ev.beam.is_none() => ev.up = stem_up(ev),
                None => {}
            }
            if ev.stem_dir != 0 && ev.beam.is_none() {
                ev.up = ev.stem_dir > 0;
            }
            // Under a beam told its side (`\stemDown` in a first voice):
            // the stems go to the beam.
            if let Some(&up) = ev.beam.and_then(|gi| told.get(gi)).and_then(Option::as_ref) {
                ev.up = up;
            }
        }
    }
    Ok(())
}

/// One voice's beam groups in a bar, by the metre's windows, `[ ]` first:
/// the groups of two notes or more, by index into the bar's items. A beam
/// stops where the voice is silent between two notes — a second voice's
/// spacer (`s`) is no item, and two eighths either side of one are not
/// neighbours.
pub(crate) fn beam_voice(bar: &Bar, list: &[usize], wins: (i64, i64), bounds: Option<&[i64]>) -> Result<Vec<Vec<usize>>, ScoreError> {
    let window = |pos: i64| match bounds {
        Some(g) => crate::look::window_in(g, pos),
        None => pos / wins.0,
    };
    {
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut cur: Vec<usize> = Vec::new();
        let mut manual = false;
        let mut win = -1;
        let mut last_end = -1;
        for &j in list {
            let ev = &bar.items[j];
            let gap = last_end >= 0 && ev.start != last_end;
            last_end = ev.start + ev.ticks;
            // `\repeat tremolo`'s two notes: a beam of their own.
            if ev.k == Kind::Note && ev.trem_beams > 0 && !ev.xbeam {
                let pair = !ev.trem_first && cur.len() == 1 && cur.first().is_some_and(|&f| bar.items[f].trem_first);
                if pair {
                    cur.push(j);
                    groups.push(std::mem::take(&mut cur));
                } else {
                    if !cur.is_empty() {
                        groups.push(std::mem::take(&mut cur));
                    }
                    if ev.trem_first {
                        cur.push(j);
                    }
                }
                manual = false;
                win = -1;
                continue;
            }
            // A note under a beam that crosses the staves is the system's to beam.
            let fl = if ev.k == Kind::Note && !ev.xbeam { flags(ev.base) } else { 0 };
            if manual {
                if fl == 0 && ev.k == Kind::Note {
                    return refuse("a beam over a note that has no flag", ev.at);
                }
                if ev.k == Kind::Note {
                    cur.push(j);
                }
                if ev.beam_off {
                    groups.push(std::mem::take(&mut cur));
                    manual = false;
                }
                continue;
            }
            if ev.beam_on && fl > 0 {
                if !cur.is_empty() {
                    groups.push(std::mem::take(&mut cur));
                }
                cur = vec![j];
                manual = true;
                continue;
            }
            // A cadenza has no beats to beam by, and `\autoBeamOff` beams by
            // none: only `[ ]` beams there.
            let fl = if bar.cadenza || ev.no_autobeam { 0 } else { fl };
            let w = window(ev.start + bar.offset);
            if (fl == 0 || w != win || gap) && !cur.is_empty() {
                groups.push(std::mem::take(&mut cur));
            }
            if fl > 0 {
                cur.push(j);
                win = w;
            }
        }
        if !cur.is_empty() {
            groups.push(cur);
        }
        let mut by_beat: Vec<Vec<usize>> = Vec::new();
        for g in groups {
            let short = g.iter().any(|&j| flags(bar.items[j].base) > 1 || bar.items[j].tuplet.is_some()) && bar.items[g[0]].trem_beams == 0;
            if g.len() > 1 && short && !bar.items[g[0]].beam_on {
                let mut part: Vec<usize> = Vec::new();
                let mut pw = -1;
                let mut pt: Option<i64> = None;
                for &j in &g {
                    let ev = &bar.items[j];
                    let w = if bounds.is_some() { window(ev.start + bar.offset) } else { (ev.start + bar.offset) / wins.1 };
                    let tid = ev.tuplet.map(|t| t.id);
                    if (w != pw || tid != pt) && !part.is_empty() {
                        by_beat.push(std::mem::take(&mut part));
                    }
                    part.push(j);
                    pw = w;
                    pt = tid;
                }
                by_beat.push(part);
            } else {
                by_beat.push(g);
            }
        }
        Ok(by_beat.into_iter().filter(|g| g.len() >= 2).collect())
    }
}

// ---- Columns -----------------------------------------------------------

/// The room a duration of `t` ticks wants, the commonest shortest being
/// `shortest`: LilyPond's `get_duration_space`, `spacing-increment` a
/// doubling and `shortest-duration-space` the shortest's, in increments.
pub(crate) fn duration_space(t: i64, shortest: i64) -> f64 {
    let d = crate::breaking::durations();
    let ratio = t as f64 / shortest as f64;
    if ratio < 1.0 {
        return d.incr * (d.k - 1.0 + ratio) + 0.1;
    }
    d.incr * (d.k + log2(ratio)) + 0.1
}

pub(crate) fn log2(v: f64) -> f64 {
    v.ln() / 2.0_f64.ln()
}

pub(crate) fn shortest<'a>(bars: impl Iterator<Item = &'a Bar>) -> i64 {
    let mut counts: Vec<(i64, i64)> = Vec::new();
    for bar in bars {
        let mut least = 0;
        for ev in &bar.items {
            let t = space_ticks(ev);
            if least == 0 || t < least {
                least = t;
            }
        }
        if least > 0 {
            match counts.iter_mut().find(|(k, _)| *k == least) {
                Some(c) => c.1 += 1,
                None => counts.push((least, 1)),
            }
        }
    }
    let mut best = WHOLE / 4;
    let mut most = 0;
    for (t, c) in counts {
        if c > most || (c == most && t < best) {
            best = t;
            most = c;
        }
    }
    best.min(crate::breaking::durations().base)
}

fn space_ticks(ev: &Ev) -> i64 {
    // A two-note tremolo's notes are drawn twice as long as they sound:
    // spaced as they sound.
    if ev.trem_beams > 0 {
        return ev.ticks.max(1);
    }
    let mut t = crate::parse::value_ticks(ev.base);
    for tp in [ev.tuplet, ev.tuplet_outer, ev.tuplet_outmost].into_iter().flatten() {
        t = t * tp.d / tp.n;
    }
    t
}

/// A value's note head: a breve's, a whole's, a half's, or black.
pub fn head_name(base: i64) -> &'static str {
    match base {
        crate::parse::BREVE => "noteheadDoubleWhole",
        1 => "noteheadWhole",
        2 => "noteheadHalf",
        _ => "noteheadBlack",
    }
}

/// A bar's rest, and how far down the staff it stands: the whole rest
/// hung from the fourth line — a breve's standing on the middle one in a
/// bar of two wholes or more (`\time 4/2`, score #1029), as LilyPond's.
pub fn bar_rest(ev: &Ev) -> (&'static str, f64) {
    if ev.ticks >= 2 * WHOLE {
        ("restDoubleWhole", 2.0)
    } else {
        ("restWhole", 1.0)
    }
}

/// A value's rest, the breve's to the 128th's.
pub fn rest_name(base: i64) -> &'static str {
    match base {
        crate::parse::BREVE => "restDoubleWhole",
        1 => "restWhole",
        2 => "restHalf",
        4 => "restQuarter",
        8 => "rest8th",
        16 => "rest16th",
        32 => "rest32nd",
        64 => "rest64th",
        _ => "rest128th",
    }
}

pub(crate) fn acc_name(alter: i64) -> &'static str {
    match alter {
        -2 => "accidentalDoubleFlat",
        -1 => "accidentalFlat",
        0 => "accidentalNatural",
        1 => "accidentalSharp",
        _ => "accidentalDoubleSharp",
    }
}

pub(crate) fn flag_name(base: i64, up: bool) -> String {
    let stem = match base {
        8 => "8th",
        16 => "16th",
        32 => "32nd",
        64 => "64th",
        _ => "128th",
    };
    format!("flag{stem}{}", if up { "Up" } else { "Down" })
}

/// Grace notes' size against a note's: LilyPond's `font-size` -3.
pub(crate) const GRACE_K: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// Where a note's grace notes go: left of it and of everything it has
/// there, each at its x from the note's, stems up (down in a second voice),
/// beamed when every one has a flag, the stems of a beam ending together.
/// The note's room on the left grows by theirs.
fn grace_layout(ev: &mut Ev) {
    if ev.graces.is_empty() {
        return;
    }
    let k = GRACE_K;
    let beamed = ev.graces.len() > 1 && ev.graces.iter().all(|g| flags(g.base) > 0);
    let mut x = 0.0;
    let mut xs = Vec::with_capacity(ev.graces.len());
    for g in &ev.graces {
        let acc_w = g.heads.iter().filter_map(|h| h.acc).map(|a| glyph(acc_name(a)).advance).fold(0.0, f64::max) * k;
        if acc_w > 0.0 {
            x += acc_w + 0.15;
        }
        xs.push(x);
        x += glyph(head_name(g.base)).advance * k;
        if !beamed && flags(g.base) > 0 && g.up {
            x += (glyph(&flag_name(g.base, true)).advance - RULE.stem) * k;
        }
        x += 0.3;
    }
    let room = x + 0.2;
    let before = ev.left;
    let len = 3.0 * k;
    let top = |g: &Ev| y_of(g.heads.last().map_or(0, |h| h.pos));
    let low = |g: &Ev| y_of(g.heads.first().map_or(0, |h| h.pos));
    let up = ev.graces[0].up;
    let tip = if up { ev.graces.iter().map(|g| top(g) - len).fold(f64::INFINITY, f64::min) } else { ev.graces.iter().map(|g| low(g) + len).fold(f64::NEG_INFINITY, f64::max) };
    for (g, gx) in ev.graces.iter_mut().zip(xs) {
        g.x = gx - before - room;
        g.head_w = Some(glyph(head_name(g.base)).advance * k);
        g.stem_end = if beamed {
            tip
        } else if up {
            top(g) - len
        } else {
            low(g) + len
        };
        g.beam = beamed.then_some(0);
    }
    ev.left += room;
}

/// Where `\afterGrace`'s notes go: right of the note and all it has
/// there, a little apart, laid out as grace notes before a note are; the
/// note's room on the right grows by theirs. The drawing moves them up to
/// the next note when the spacing leaves more room (`draw::after_shift`).
fn after_layout(ev: &mut Ev) {
    if ev.after_graces.is_empty() {
        return;
    }
    let k = GRACE_K;
    let beamed = ev.after_graces.len() > 1 && ev.after_graces.iter().all(|g| flags(g.base) > 0);
    let start = ev.right + 0.5;
    let mut x = 0.0;
    let mut xs = Vec::with_capacity(ev.after_graces.len());
    for g in &ev.after_graces {
        let acc_w = g.heads.iter().filter_map(|h| h.acc).map(|a| glyph(acc_name(a)).advance).fold(0.0, f64::max) * k;
        if acc_w > 0.0 {
            x += acc_w + 0.15;
        }
        xs.push(x);
        x += glyph(head_name(g.base)).advance * k;
        if !beamed && flags(g.base) > 0 && g.up {
            x += (glyph(&flag_name(g.base, true)).advance - RULE.stem) * k;
        }
        x += 0.3;
    }
    let len = 3.0 * k;
    let top = |g: &Ev| y_of(g.heads.last().map_or(0, |h| h.pos));
    let low = |g: &Ev| y_of(g.heads.first().map_or(0, |h| h.pos));
    let up = ev.after_graces[0].up;
    let tip = if up { ev.after_graces.iter().map(|g| top(g) - len).fold(f64::INFINITY, f64::min) } else { ev.after_graces.iter().map(|g| low(g) + len).fold(f64::NEG_INFINITY, f64::max) };
    for (g, gx) in ev.after_graces.iter_mut().zip(xs) {
        g.x = start + gx;
        g.head_w = Some(glyph(head_name(g.base)).advance * k);
        g.stem_end = if beamed {
            tip
        } else if up {
            top(g) - len
        } else {
            low(g) + len
        };
        g.beam = beamed.then_some(0);
    }
    ev.right = start + x;
}

fn columns(bars: &mut [Bar], shortest: i64, kind: StaffKind, tuning: &[i64]) {
    // On a tablature, each voice's keys a tie from its last note holds on.
    let mut held: HashMap<Option<u8>, Vec<i64>> = HashMap::new();
    for bar in bars.iter_mut() {
        for ev in &mut bar.items {
            let t = space_ticks(ev);
            ev.ideal = duration_space(t, shortest);
            if kind == StaffKind::Figures {
                // A figure, centred on its note: the room it is wide.
                let (hw, w) = (glyph("noteheadBlack").advance, figure_width(ev));
                ev.head_w = Some(hw);
                ev.left = if w > 0.0 { ((w - hw) / 2.0).max(0.0) + 0.2 } else { 0.0 };
                ev.right = if w > 0.0 { hw + ((w - hw) / 2.0).max(0.0) + 0.2 } else { 0.0 };
                continue;
            }
            if matches!(kind, StaffKind::ChordNames | StaffKind::FretBoards) {
                // A name takes the room it is wide.
                ev.left = 0.0;
                ev.right = if ev.chord_name.is_empty() { 0.0 } else { marks::runs_width(&ev.chord_name, chord_em()) + 0.6 };
                ev.head_w = Some(glyph("noteheadBlack").advance);
                continue;
            }
            if kind.strings().is_some() && ev.k == Kind::Note {
                let keys = |ev: &Ev| ev.heads.iter().map(|h| crate::parse::semitones(h.d, h.alter) + 48).collect::<Vec<i64>>();
                let tied = held.remove(&ev.voice).unwrap_or_default();
                tab_frets(ev, tuning, &tied);
                if ev.tie {
                    held.insert(ev.voice, keys(ev));
                }
                let hw = glyph("noteheadBlack").advance;
                // A tied fret's room is its parentheses', for where a line starts with it.
                let w = (0..ev.tab.len()).filter_map(|k| tab_label(ev, k, true)).map(|l| tab_label_width(&l, fret_em())).fold(0.0, f64::max);
                ev.head_w = Some(hw);
                ev.left = (w - hw).max(0.0) / 2.0 + 0.2;
                ev.right = hw + (w - hw).max(0.0) / 2.0 + 0.2;
                tab_graces(ev, tuning);
                continue;
            }
            if kind.strings().is_some() && ev.k == Kind::Rest && !ev.spacer {
                held.remove(&ev.voice);
            }
            if kind.strings().is_some() {
                ev.left = 0.0;
                ev.right = 0.0;
                continue;
            }
            if ev.k == Kind::Rest {
                if let Some(mm) = ev.mm {
                    ev.ideal = if mm <= 10 { 3.0 + church_width(mm) } else { 7.0 + log2(mm as f64) };
                    ev.left = 0.0;
                    ev.right = if mm <= 10 { church_width(mm) + 1.0 } else { 4.0 };
                    continue;
                }
                let g = glyph(rest_name(ev.base));
                let k = mag(ev);
                ev.left = 0.0;
                ev.right = (g.advance + if ev.dots > 0 { 0.3 + 0.6 * ev.dots as f64 } else { 0.0 }) * k;
                breath_room(ev);
                grace_layout(ev);
                change_room(ev);
                continue;
            }
            let k = mag(ev);
            // `\override NoteHead.style`: its head's own width; a shape
            // note's, its widest head's.
            let shaped = ev.heads.iter().filter_map(|h| crate::look::shape_head(ev, h.d, true)).map(|n| glyph(n).advance).fold(None, |a: Option<f64>, w| Some(a.map_or(w, |a| a.max(w))));
            let hw = shaped.unwrap_or_else(|| glyph(crate::look::head_of(ev).unwrap_or(head_name(ev.base))).advance) * k;
            ev.head_w = Some(hw);
            displace(ev);
            let mut right = hw;
            if ev.heads.iter().any(|h| h.side == 1) {
                right += hw - RULE.stem;
            }
            if ev.dots > 0 {
                right += (0.3 + 0.6 * ev.dots as f64) * k;
            }
            if ev.up && ev.beam.is_none() && !ev.xbeam && !ev.span_stem && flags(ev.base) > 0 {
                right += glyph(&flag_name(ev.base, true)).advance * k - RULE.stem;
            }
            ev.right = right;
            // Room for the beams between two whole notes of `\repeat
            // tremolo`: 0.4 space either side of two spaces of beam.
            if ev.trem_first && ev.base <= 1 {
                ev.right = ev.right.max(hw + 2.8);
            }
            if ev.lv {
                ev.right = ev.right.max(hw + 0.15 + marks::SHORT_TIE + 0.2);
            }
            breath_room(ev);
            after_layout(ev);
            let shifted = ev.heads.iter().any(|h| h.side == -1);
            let lefts = if shifted { hw - RULE.stem } else { 0.0 };
            ev.left = lefts + place_accidentals(ev);
            if ev.repeat_tie {
                ev.left += marks::SHORT_TIE + 0.3;
            }
            if ev.arpeggio {
                // The wavy line before the chord and its accidentals.
                let w = crate::draw::arpeggio_width(ev);
                ev.left += 0.3 + w;
                ev.arp_x = Some(-ev.left);
            }
            grace_layout(ev);
            change_room(ev);
            lyric_room(ev);
        }
        script_room(bar);
        if beamed(kind) {
            let lists = voice_lists(bar);
            crate::breaking::optical(bar, &lists);
        }
        if bar.poly {
            rest_collisions(bar);
            poly_cols(bar, shortest);
        }
    }
}

// ---- Lyrics -----------------------------------------------------------------
//
// `\addlyrics { … }` after a staff's music, as LilyPond sets it: a syllable
// a note of the first voice, centred on the note's head, on one line under
// the staff and all its marks; `--` a hyphen centred between a word's
// syllables, `__` a line under the notes a syllable is held over. The
// notes make room for their syllables, as LilyPond's spacing does.

/// The syllables onto the notes. A note tied from the one before, or under
/// a slur or a beam written by hand after its first, holds the syllable before — a melisma — and
/// takes none; rests take none; syllables past the last note are dropped,
/// as LilyPond drops them.
fn lyrics_assign(bars: &mut [Bar], sylls: Option<&[Syllable]>, voice: u8) {
    verse_assign(bars, sylls, voice, 0);
}

/// Verse `verse` (0 the first) onto the notes, as [`lyrics_assign`] does.
fn verse_assign(bars: &mut [Bar], sylls: Option<&[Syllable]>, voice: u8, verse: usize) {
    let Some(sylls) = sylls else { return };
    let mut k = 0;
    let mut tied = false;
    let mut slurred = false;
    // Under a beam written by hand, `c8[ d]`, as under a slur: LilyPond's
    // `beamMelismaBusy` (score #1036).
    let mut beamed = false;
    for bar in bars.iter_mut() {
        for ev in &mut bar.items {
            if marks::voice_of(ev) != voice || ev.k != Kind::Note || ev.percent.is_some() {
                continue;
            }
            if tied || slurred || beamed {
                ev.lyric_held = true;
            } else if let Some(s) = sylls.get(k) {
                if verse == 0 {
                    ev.lyric = Some(s.clone());
                } else {
                    if ev.verses.len() < verse {
                        ev.verses.resize(verse, None);
                    }
                    ev.verses[verse - 1] = Some(s.clone());
                }
                k += 1;
            }
            tied = ev.tie;
            slurred = (slurred || ev.slur_on) && !ev.slur_off;
            beamed = (beamed || ev.beam_on) && !ev.beam_off;
        }
    }
}

/// A syllable's room: half its width either side of the head's middle and
/// LilyPond's 0.35 of word space beyond, more after it when a hyphen
/// follows.
fn lyric_room(ev: &mut Ev) {
    // The widest syllable of every verse sung on the note.
    let sung: Vec<Syllable> = ev.lyric.iter().chain(ev.verses.iter().flatten()).filter(|l| !l.text.is_empty() || !l.runs.is_empty()).cloned().collect();
    for lyr in sung {
        let w = crate::draw::syllable_width(&lyr, em(0.0));
        let c = ev.head_w.unwrap_or(0.0) / 2.0;
        let after = if lyr.hyphen { 0.9 } else { 0.35 };
        ev.right = ev.right.max(c + w / 2.0 + after);
        ev.left = ev.left.max(w / 2.0 - c + 0.35);
    }
}

/// Room for scripts wider than their notes' heads on neighbouring notes of
/// a voice (score #1026): each centred on its head, as `marks::scripts`
/// sets it, with 0.15 space beyond it — so the two keep 0.3 apart, as
/// LilyPond keeps \prallmordent \upprall from running into each other. A
/// script no wider than its head, or a wide one with no wide neighbour,
/// takes no room: spacing is as it was.
fn script_room(bar: &mut Bar) {
    let wide = |ev: &Ev| -> Option<f64> {
        let w = ev.scripts.iter().map(|sc| marks::script_width(&sc.name)).fold(0.0, f64::max);
        (ev.k == Kind::Note && w > ev.head_w.unwrap_or(0.0)).then_some(w)
    };
    for list in voice_lists(bar) {
        for pair in list.windows(2) {
            let (Some(&a), Some(&b)) = (pair.first(), pair.last()) else { continue };
            let (Some(wa), Some(wb)) = (wide(&bar.items[a]), wide(&bar.items[b])) else { continue };
            let ea = &mut bar.items[a];
            let c = ea.head_w.unwrap_or(0.0) / 2.0;
            ea.right = ea.right.max(c + wa / 2.0 + 0.15);
            let eb = &mut bar.items[b];
            let c = eb.head_w.unwrap_or(0.0) / 2.0;
            eb.left = eb.left.max(wb / 2.0 - c + 0.15);
        }
    }
}

/// Rests of two voices clear of the other voice's notes, as LilyPond's
/// rest collision moves them: a first voice's rest stands two spaces up,
/// higher by whole spaces while a note of the second sounding with it
/// reaches it — a high C under a sixteenth rest drew on top of it — and a
/// second voice's two spaces down, lower the same way.
fn rest_collisions(bar: &mut Bar) {
    let notes: Vec<(u8, i64, i64, f64, f64)> = bar
        .items
        .iter()
        .filter(|e| e.k == Kind::Note && !e.heads.is_empty())
        .map(|e| {
            let top = y_of(e.heads.last().map_or(0, |h| h.pos)) - 0.5;
            let bottom = y_of(e.heads.first().map_or(0, |h| h.pos)) + 0.5;
            (marks::voice_of(e), e.start, e.start + e.ticks, top, bottom)
        })
        .collect();
    for ev in bar.items.iter_mut().filter(|e| e.k == Kind::Rest && !e.full && e.voice.is_some()) {
        let voice = marks::voice_of(ev);
        let (a, b) = (ev.start, ev.start + ev.ticks);
        let others = notes.iter().filter(|n| n.0 != voice && n.1 < b && n.2 > a);
        // The rest's ink, as its extent counts it, is 1 to 3 spaces down
        // from the top line, moved by its lift; half a space more is clear.
        if voice == 1 {
            let top = others.map(|n| n.3).fold(f64::MAX, f64::min);
            if top < f64::MAX {
                ev.rest_y = Some((-2.0_f64).min((top - 3.5).floor()));
            }
        } else {
            let bottom = others.map(|n| n.4).fold(f64::MIN, f64::max);
            if bottom > f64::MIN {
                ev.rest_y = Some(2.0_f64.max((bottom - 0.5).ceil()));
            }
        }
    }
}

/// What a bar is spaced by: its notes and rests, or, with two voices, its
/// columns.
pub(crate) fn spacers(bar: &Bar) -> &[Ev] {
    if bar.cols.is_empty() {
        &bar.items
    } else {
        &bar.cols
    }
}

/// A bar of two voices in columns, each voice read on its own for what
/// follows a note; where the voices' heads meet — a unison, a second, or
/// voices that cross — the first voice's note stands a head to the right.
fn poly_cols(bar: &mut Bar, shortest: i64) {
    let mut starts: Vec<i64> = Vec::new();
    for ev in &bar.items {
        if !starts.contains(&ev.start) {
            starts.push(ev.start);
        }
    }
    starts.sort_unstable();
    let length = bar.length;
    let voices = voice_lists(bar);
    let mut cols = Vec::new();
    for (ci, &at) in starts.iter().enumerate() {
        let upto = starts.get(ci + 1).copied().unwrap_or(length);
        let mut col = Ev { k: Kind::Col, start: at, ticks: upto - at, ..Ev::default() };
        let mut ideal: Option<f64> = None;
        for list in &voices {
            for (jj, &j) in list.iter().enumerate() {
                let ev = &bar.items[j];
                if ev.start != at {
                    continue;
                }
                col.members.push((0, j));
                let want = if ev.ticks <= upto - at { ev.ideal } else { duration_space(upto - at, shortest) };
                ideal = Some(ideal.map_or(want, |v| v.min(want)));
                col.left = col.left.max(ev.left);
                col.pre = col.pre.max(ev.pre);
                let after = list.get(jj + 1).map_or(length, |&n| bar.items[n].start);
                if after == upto {
                    col.right = col.right.max(ev.right);
                }
            }
        }
        col.ideal = ideal.unwrap_or(0.0);
        // Grace notes go before the whole column, as LilyPond's grace
        // spacing does: past another voice's accidentals there, and a little
        // further from its rest, whose sign leans left — bar 17's
        // acciaccatura touched the second voice's rest (score #1071).
        for m in col.members.clone() {
            if bar.items[m.1].graces.is_empty() {
                continue;
            }
            let mine = bar.items[m.1].voice;
            let others = col.members.iter().map(|o| o.1).filter(|&o| o != m.1 && bar.items[o].voice != mine);
            let (mut reach, mut rest) = (0.0_f64, false);
            for o in others {
                reach = reach.max(bar.items[o].left);
                rest |= bar.items[o].k == Kind::Rest && !bar.items[o].spacer;
            }
            let extra = reach + if rest { 0.5 } else { 0.0 };
            if extra > 0.0 {
                let ev = &mut bar.items[m.1];
                for g in &mut ev.graces {
                    g.x -= extra;
                }
                ev.left += extra;
                col.left = col.left.max(ev.left);
            }
        }
        // The stem-up voices (first, third) against the stem-down (second, fourth).
        let note = |j: usize, two: bool| bar.items[j].k == Kind::Note && (bar.items[j].voice.is_some_and(|v| v % 2 == 0)) == two;
        let ones: Vec<usize> = col.members.iter().map(|m| m.1).filter(|&j| note(j, false)).collect();
        let twos: Vec<usize> = col.members.iter().map(|m| m.1).filter(|&j| note(j, true)).collect();
        // They meet when the first voice's lowest head comes within a step
        // of the second's highest: a second, a unison, or voices that cross,
        // the stem-up one under the stem-down one — their stems would run
        // through each other's heads.
        let low = |j: usize| bar.items[j].heads.first().map_or(0, |h| h.pos);
        let high = |j: usize| bar.items[j].heads.last().map_or(0, |h| h.pos);
        // Unless they meet only on a unison LilyPond's note collision merges:
        // one head each there, alike (both black, or both the same open
        // head) and dotted alike — then the two voices share that head, the
        // stems either side of it (score #1071).
        let filled = |j: usize| bar.items[j].base >= 4;
        let alike = |a: usize, b: usize| (filled(a) && filled(b) || bar.items[a].base == bar.items[b].base) && bar.items[a].dots == bar.items[b].dots;
        let lone = |j: usize, pos: i64| bar.items[j].heads.iter().all(|h| h.pos == pos || (h.pos - pos).abs() >= 2) && bar.items[j].heads.iter().filter(|h| h.pos == pos).count() == 1;
        let merges = |a: usize, b: usize| low(a) == high(b) && alike(a, b) && lone(a, low(a)) && lone(b, high(b));
        let meet = ones.iter().any(|&a| twos.iter().any(|&b| low(a) - high(b) <= 1 && !merges(a, b)));
        if meet {
            for &a in &ones {
                let ev = &mut bar.items[a];
                let hw = ev.head_w.unwrap_or(0.0);
                ev.shift = Some(hw);
                col.right = col.right.max(ev.right + hw);
            }
        }
        // A third voice stands a head to the right of the first where they
        // sound together, a fourth to the right of the second, as LilyPond's
        // \voiceThree and \voiceFour do: its note collision shifts a column
        // only past another whose stems go its way. A third voice with no
        // first beside it meets the second as a first would, and shares a
        // unison with it — Träumerei's inner voice in the bass, bar 12, stood
        // a head off the bass on the same notes (score #1071).
        let sounds = |odd: bool| col.members.iter().any(|m| bar.items[m.1].k == Kind::Note && bar.items[m.1].voice.is_none_or(|v| v <= 2 && (v % 2 == 1) == odd));
        let (first, second) = (sounds(true), sounds(false));
        for m in col.members.clone() {
            let ev = &mut bar.items[m.1];
            let beside = ev.voice.is_some_and(|v| v >= 3 && if v % 2 == 1 { first } else { second });
            if ev.k == Kind::Note && beside {
                let hw = ev.head_w.unwrap_or(1.2);
                let at = ev.shift.unwrap_or(0.0) + hw;
                ev.shift = Some(at);
                col.right = col.right.max(ev.right + at);
            }
        }
        // A voice standing to the right keeps its accidentals left of the
        // whole column, as LilyPond's AccidentalPlacement sets a column's
        // together: moved with its head, a natural or a sharp stood on the
        // head of a voice a step or a third under it (score #1071).
        let unshifted = col.members.iter().map(|m| m.1).filter(|&j| bar.items[j].shift.is_none_or(|s| s <= 0.0)).map(|j| bar.items[j].left).fold(0.0_f64, f64::max);
        for m in col.members.clone() {
            let ev = &mut bar.items[m.1];
            let shift = ev.shift.unwrap_or(0.0);
            if shift <= 0.0 || !ev.heads.iter().any(|h| h.acc_x.is_some()) {
                continue;
            }
            for h in ev.heads.iter_mut() {
                if let Some(x) = h.acc_x.as_mut() {
                    *x -= shift + unshifted;
                }
            }
            ev.left += shift + unshifted;
            col.left = col.left.max(ev.left - shift);
        }
        cols.push(col);
    }
    bar.cols = cols;
}

fn displace(ev: &mut Ev) {
    let up = ev.up;
    let n = ev.heads.len();
    let order: Vec<usize> = if up { (0..n).collect() } else { (0..n).rev().collect() };
    let mut prev: Option<usize> = None;
    for k in order {
        ev.heads[k].side = 0;
        if let Some(p) = prev {
            if (ev.heads[k].pos - ev.heads[p].pos).abs() == 1 && ev.heads[p].side == 0 {
                ev.heads[k].side = if up { 1 } else { -1 };
            }
        }
        prev = Some(k);
    }
}

/// An eighth of a staff space: the height of a band of an accidental's
/// profile. A head's place is a multiple of four of them.
const ACC_BANDS: f64 = 8.0;
/// LilyPond's `AccidentalPlacement.padding`: the white between an
/// accidental and what stands right of it.
const ACC_PADDING: f64 = 0.2;

/// An accidental's ink, band by band down from its origin: `(band, left,
/// right)`. Read from its outline, so that a flat's open corner over its
/// bowl and a natural's two open corners are open; the right side stops at
/// the advance, which is where the sign has always been held from its head.
/// A reminder's (`cis?`) is the box of the sign and its parentheses.
fn acc_profile(acc: i64, paren: bool) -> &'static [(i64, f64, f64)] {
    static PROFILES: OnceLock<Vec<Vec<(i64, f64, f64)>>> = OnceLock::new();
    let all = PROFILES.get_or_init(|| {
        let mut out = Vec::with_capacity(10);
        for paren in [false, true] {
            for alter in -2..=2 {
                let g = glyph(acc_name(alter));
                if paren {
                    let side = glyph("accidentalParensLeft");
                    let (top, low) = (g.bbox[1].min(side.bbox[1]), g.bbox[3].max(side.bbox[3]));
                    let (first, last) = ((top * ACC_BANDS + 1e-6).floor() as i64, (low * ACC_BANDS - 1e-6).floor() as i64);
                    out.push((first..=last).map(|band| (band, 0.0, paren_width(alter))).collect());
                } else {
                    out.push(outline_bands(&g.fill, g.advance));
                }
            }
        }
        out
    });
    let slot = (acc.clamp(-2, 2) + 2) as usize + if paren { 5 } else { 0 };
    all.get(slot).map_or(&[], Vec::as_slice)
}

/// The bands an outline's ink is in, its right side no further than `cap`.
fn outline_bands(fill: &[f64], cap: f64) -> Vec<(i64, f64, f64)> {
    let mut bands: std::collections::BTreeMap<i64, (f64, f64)> = std::collections::BTreeMap::new();
    let mut seen = |x: f64, y: f64| {
        // A point on a band's edge is the ink's edge: in neither band.
        let at = y * ACC_BANDS;
        if (at - at.round()).abs() < 1e-6 {
            return;
        }
        let e = bands.entry(at.floor() as i64).or_insert((x, x));
        *e = (e.0.min(x), e.1.max(x));
    };
    let num = |i: usize| fill.get(i).copied().unwrap_or(0.0);
    let (mut i, mut at) = (0, (0.0, 0.0));
    while i < fill.len() {
        let args = crate::text::args_of(num(i));
        let to = if args >= 2 { (num(i + args - 1), num(i + args)) } else { at };
        // The curve's control points: a line's are its ends.
        let (c1, c2) = match args {
            6 => ((num(i + 1), num(i + 2)), (num(i + 3), num(i + 4))),
            4 => {
                let q = (num(i + 1), num(i + 2));
                ((at.0 + 2.0 * (q.0 - at.0) / 3.0, at.1 + 2.0 * (q.1 - at.1) / 3.0), (to.0 + 2.0 * (q.0 - to.0) / 3.0, to.1 + 2.0 * (q.1 - to.1) / 3.0))
            }
            _ => (at, to),
        };
        if num(i) as i64 != 0 && args > 0 {
            // Steps no further apart than a fifth of a band.
            let reach = (c1.1 - at.1).abs() + (c2.1 - c1.1).abs() + (to.1 - c2.1).abs();
            let steps = ((reach * ACC_BANDS * 5.0).ceil() as usize).clamp(1, 400);
            for s in 0..=steps {
                let t = s as f64 / steps as f64;
                let u = 1.0 - t;
                let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                seen(w[0] * at.0 + w[1] * c1.0 + w[2] * c2.0 + w[3] * to.0, w[0] * at.1 + w[1] * c1.1 + w[2] * c2.1 + w[3] * to.1);
            }
        }
        at = to;
        i += 1 + args;
    }
    bands.into_iter().map(|(band, (left, right))| (band, left, right.min(cap))).collect()
}

/// A chord's accidentals, as LilyPond's `Accidental_placement` puts them
/// (score #1019): the notes an octave apart share a column — but one whose
/// sign may stand at its own head stays there when the other has to stand
/// further out, as Gould has it, rather than leave a gap; the columns are
/// placed the top one first, then the bottom one, then the second from the
/// top, the second from the bottom … (the zig-zag of the engraving books),
/// each as near the heads as the ink already there lets it — the heads, a
/// head moved left of a stem down, the accidentals placed before it —
/// `ACC_PADDING` clear of it band by band, so that a flat goes under the
/// sharp over it. Returns the room they take left of the note.
fn place_accidentals(ev: &mut Ev) -> f64 {
    let shifted = ev.heads.iter().any(|h| h.side == -1);
    let hw = ev.head_w.unwrap_or(0.0);
    let aside = if shifted { -(hw - RULE.stem) } else { 0.0 };
    // The columns, the one with the highest note first (the heads go up).
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for hk in (0..ev.heads.len()).rev() {
        let Some(pos) = ev.heads.get(hk).filter(|h| h.acc.is_some()).map(|h| h.pos) else { continue };
        let octave = groups.iter_mut().find(|g| g.first().and_then(|&k| ev.heads.get(k)).is_some_and(|h| (h.pos - pos) % 7 == 0));
        match octave {
            Some(g) => g.push(hk),
            None => groups.push(vec![hk]),
        }
    }
    if groups.is_empty() {
        return -aside;
    }
    // What an accidental is held from: the left edge of the ink in each
    // band, the heads' first.
    let band_of = |pos: i64| 4 * (4 - pos);
    let mut skyline: HashMap<i64, f64> = HashMap::new();
    for h in &ev.heads {
        let left = if h.side == -1 { aside } else { 0.0 };
        for band in band_of(h.pos) - 4..band_of(h.pos) + 4 {
            let e = skyline.entry(band).or_insert(left);
            *e = e.min(left);
        }
    }
    let mut rim: f64 = aside;
    let (mut top, mut bottom) = (0, groups.len());
    let mut from_top = true;
    while top < bottom {
        let gi = if from_top {
            top += 1;
            top - 1
        } else {
            bottom -= 1;
            bottom
        };
        from_top = !from_top;
        let Some(group) = groups.get(gi) else { break };
        // A note of the octave whose sign nothing keeps from its head keeps
        // it there, when the others have to stand further out: one column
        // for an octave only where it leaves no gap before a head.
        let alone: Vec<usize> = group.iter().copied().filter(|&hk| acc_edge(ev, &skyline, &[hk], aside).is_some_and(|(edge, near)| edge >= near - 1e-9)).collect();
        if alone.len() == group.len() {
            rim = rim.min(settle_accidentals(ev, &mut skyline, group, aside));
            continue;
        }
        for &hk in &alone {
            rim = rim.min(settle_accidentals(ev, &mut skyline, &[hk], aside));
        }
        let rest: Vec<usize> = group.iter().copied().filter(|hk| !alone.contains(hk)).collect();
        rim = rim.min(settle_accidentals(ev, &mut skyline, &rest, aside));
    }
    -rim
}

/// A sign's advance, a reminder's with its parentheses.
fn acc_width(acc: i64, paren: bool) -> f64 {
    if paren {
        paren_width(acc)
    } else {
        glyph(acc_name(acc)).advance
    }
}

/// Where the column of the accidentals of `heads` may stand, against the
/// ink in `skyline`: its right edge, and the nearest that edge could be to
/// the heads with nothing else in the way. None without an accidental.
fn acc_edge(ev: &Ev, skyline: &HashMap<i64, f64>, heads: &[usize], aside: f64) -> Option<(f64, f64)> {
    let signs = || heads.iter().filter_map(|&hk| ev.heads.get(hk)).filter_map(|h| h.acc.map(|acc| (h, acc)));
    let w = signs().map(|(h, acc)| acc_width(acc, h.paren)).fold(0.0, f64::max);
    let mut near = f64::INFINITY;
    let mut edge = f64::INFINITY;
    for (h, acc) in signs() {
        near = near.min(if h.side == -1 { aside } else { 0.0 } - ACC_PADDING);
        for &(band, _, right) in acc_profile(acc, h.paren) {
            if let Some(&left) = skyline.get(&(band + 4 * (4 - h.pos))) {
                edge = edge.min(left - ACC_PADDING - (right - w));
            }
        }
    }
    near.is_finite().then(|| (edge.min(near), near))
}

/// Puts the accidentals of `heads` in one column, as near the heads as the
/// ink in `skyline` lets it, and adds theirs to it; the column's x.
fn settle_accidentals(ev: &mut Ev, skyline: &mut HashMap<i64, f64>, heads: &[usize], aside: f64) -> f64 {
    let Some((edge, _)) = acc_edge(ev, skyline, heads, aside) else { return 0.0 };
    let w = heads.iter().filter_map(|&hk| ev.heads.get(hk)).filter_map(|h| h.acc.map(|acc| acc_width(acc, h.paren))).fold(0.0, f64::max);
    let x = edge - w;
    for &hk in heads {
        let Some(h) = ev.heads.get_mut(hk) else { continue };
        let Some(acc) = h.acc else { continue };
        h.acc_x = Some(x);
        for &(band, left, _) in acc_profile(acc, h.paren) {
            let e = skyline.entry(band + 4 * (4 - h.pos)).or_insert(x + left);
            *e = e.min(x + left);
        }
    }
    x
}

/// A reminder accidental's width, `cis?`: the sign between parentheses, as
/// LilyPond's `accidentals.leftparen` and `rightparen` hold it — the left
/// one reaching back from the sign's origin, the right one on from its
/// edge.
pub(crate) fn paren_width(acc: i64) -> f64 {
    PAREN_LEFT + glyph(acc_name(acc)).advance + PAREN_RIGHT
}

/// How far a reminder's left parenthesis reaches before its sign.
pub(crate) const PAREN_LEFT: f64 = 0.6;
/// … and its right one past the sign's advance.
pub(crate) const PAREN_RIGHT: f64 = 0.5;

pub(crate) fn church_width(count: i64) -> f64 {
    let mut left_bars = count;
    let mut w = 0.0;
    let mut parts = 0;
    while left_bars > 0 {
        if left_bars >= 4 {
            w += 0.5;
            left_bars -= 4;
        } else if left_bars >= 2 {
            w += 0.5;
            left_bars -= 2;
        } else {
            w += glyph("restWhole").advance;
            left_bars -= 1;
        }
        parts += 1;
    }
    w + 0.6 * (parts - 1) as f64
}

// ---- Systems ------------------------------------------------------------

pub(crate) fn key_width(fifths: i64) -> f64 {
    if fifths == 0 {
        return 0.0;
    }
    let g = glyph(if fifths > 0 { "accidentalSharp" } else { "accidentalFlat" });
    fifths.abs() as f64 * (g.advance + 0.1)
}

/// The room a metre takes in an opening, `gap` after it: none when it is
/// not drawn (`\omit Staff.TimeSignature`).
fn time_room(o: &Opening, gap: f64) -> f64 {
    if o.time_parts[3] == crate::look::TIME_OMITTED {
        return 0.0;
    }
    time_width(o.time, o.time_parts) + gap
}

/// An additive metre's own parts, without the style a setting keeps in
/// the last slot (`look::TIME_NUMBERED` and its kin).
fn own_parts(parts: [u8; 4]) -> [u8; 4] {
    let mut out = parts;
    if out[3] > 99 {
        out[3] = 0;
    }
    out
}

pub(crate) fn time_glyph(time: (i64, i64), parts: [u8; 4]) -> Option<&'static str> {
    // `\numericTimeSignature`: the figures, a 4/4 too.
    if parts[3] == crate::look::TIME_NUMBERED || parts[3] == crate::look::TIME_SINGLE {
        return None;
    }
    let parts = own_parts(parts);
    if parts[1] != 0 {
        return None;
    }
    if time == (4, 4) {
        return Some("timeSigCommon");
    }
    if time == (2, 2) {
        return Some("timeSigCutCommon");
    }
    None
}

pub(crate) fn digits(v: i64) -> Vec<String> {
    v.to_string().chars().map(|ch| format!("timeSig{ch}")).collect()
}

/// A metre's numerator, as glyphs: its figure, or an additive metre's
/// parts with a + between them.
pub(crate) fn numerator(time: (i64, i64), parts: [u8; 4]) -> Vec<String> {
    let parts = own_parts(parts);
    if parts[1] == 0 {
        return digits(time.0);
    }
    let mut out = Vec::new();
    for (k, p) in parts.iter().filter(|p| **p > 0).enumerate() {
        if k > 0 {
            out.push("timeSigPlus".to_owned());
        }
        out.extend(digits(i64::from(*p)));
    }
    out
}

pub(crate) fn time_width(time: (i64, i64), parts: [u8; 4]) -> f64 {
    if let Some(one) = time_glyph(time, parts) {
        return glyph(one).advance;
    }
    if parts[3] == crate::look::TIME_SINGLE {
        return numerator(time, parts).iter().fold(0.0, |acc, nm| acc + glyph(nm).advance);
    }
    let mut wide: f64 = 0.0;
    for names in [numerator(time, parts), digits(time.1)] {
        let w = names.iter().fold(0.0, |acc, nm| acc + glyph(nm).advance);
        if w > wide {
            wide = w;
        }
    }
    wide
}

/// A clef changed in the middle of a bar: the sign smaller, as LilyPond's
/// `clefs.G_change` and its kin.
pub(crate) fn clef_change_glyph(clef: Clef) -> &'static str {
    match clef.sign {
        Sign::G => "gClefChange",
        Sign::F => "fClefChange",
        Sign::C => "cClefChange",
        _ => clef_glyph(clef),
    }
}

/// The room a clef, a key or a metre changed in the middle of a bar takes
/// before its note: the clef, then the naturals that cancel the old key and
/// the new one, then the metre.
pub(crate) fn mid_change_width(clef: Option<Clef>, key: Option<(i64, i64)>, time: Option<((i64, i64), [u8; 4])>) -> f64 {
    let mut w = 0.0;
    if let Some(c) = clef {
        w += glyph(clef_change_glyph(c)).advance + 0.6;
    }
    if let Some((from, to)) = key {
        let skip = key_cancel(from, to);
        if skip >= 0 {
            w += (from.abs() - skip) as f64 * (glyph("accidentalNatural").advance + 0.1) + 0.5;
        }
        if to != 0 {
            w += key_width(to) + 0.8;
        }
    }
    if let Some((t, parts)) = time {
        w += time_width(t, parts) + 0.6;
    }
    w
}

/// A breath or a caesura after a note: half a space after its ink, and the
/// note's room on the right as far as the sign's.
fn breath_room(ev: &mut Ev) {
    if let Some(name) = ev.breath {
        ev.breath_x = ev.right + 0.5;
        ev.right = ev.breath_x + glyph(name).advance + 0.2;
    }
}

/// A note's room on the left grows by a change drawn before it — half a
/// space clear of what comes before, three tenths of what follows — and the
/// change starts there.
fn change_room(ev: &mut Ev) {
    let w = mid_change_width(ev.clef_change, ev.key_change, ev.time_change);
    if w > 0.0 {
        ev.left += 0.5 + w + 0.3;
        ev.change_x = Some(0.5 - ev.left);
        ev.pre = 0.5 + w + 0.3;
    }
}

pub(crate) fn clef_glyph(clef: Clef) -> &'static str {
    match clef.sign {
        Sign::G => "gClef",
        Sign::F => "fClef",
        Sign::C => "cClef",
        Sign::Percussion => "unpitchedPercussionClef1",
        Sign::Tab => "6stringTabClef",
        // Never drawn ([`clef_advance`]).
        Sign::Rhythmic => "gClef",
    }
}

/// How much room a clef's sign takes at a line's start: its glyph's
/// advance; a rhythmic staff's none, the space after it too (score #1026).
pub(crate) fn clef_advance(clef: Clef) -> f64 {
    if clef.sign == Sign::Rhythmic {
        return -1.0;
    }
    glyph(clef_glyph(clef)).advance
}

/// A rhythmic staff's bars (score #1026), as LilyPond's
/// `Pitch_squash_engraver` and its RhythmicStaff draw them: every head on
/// the line (its pitch kept, to be played), no accidental, no clef nor key
/// at all; a stem with nothing to say which way, up (`Stem.neutral-direction`).
fn rhythmic(bars: &mut [Bar]) {
    let none = Clef { sign: Sign::Rhythmic, line: 0, octave: 0 };
    for bar in bars {
        bar.clef = none;
        bar.fifths = 0;
        bar.changes.clef = false;
        bar.changes.key = false;
        bar.changes.key_from = 0;
        bar.inline.clear();
        for ev in &mut bar.items {
            ev.clef_change = None;
            ev.key_change = None;
            for hd in &mut ev.heads {
                hd.pos = 0;
                hd.acc = None;
            }
            if ev.k == Kind::Note && ev.voice.is_none() && ev.stem_dir == 0 {
                ev.stem_dir = 1;
            }
        }
    }
}

fn prefix_width_of(o: &Opening, first: bool) -> f64 {
    let mut w = 0.8 + clef_advance(o.clef) + 1.0;
    if o.fifths != 0 {
        w += key_width(o.fifths) + 0.8;
    }
    if first || o.changes.time {
        w += time_room(o, 1.0);
    }
    w
}

fn prefix_width(bar: &Bar, first: bool) -> f64 {
    if !bar.staff_openings.is_empty() {
        return bar.staff_openings.iter().map(|o| prefix_width_of(o, first)).fold(0.0, f64::max);
    }
    prefix_width_of(&bar.opening(), first)
}

/// Which of the old key's accidentals a change cancels, or -1.
pub(crate) fn key_cancel(old_key: i64, new_key: i64) -> i64 {
    if old_key == 0 {
        return -1;
    }
    if new_key == 0 || (old_key > 0) != (new_key > 0) {
        return 0;
    }
    let had = old_key.abs();
    let has = new_key.abs();
    if has < had {
        has
    } else {
        -1
    }
}

fn change_width_of(o: &Opening) -> f64 {
    let mut w = 0.0;
    let ch = o.changes;
    if ch.clef {
        w += glyph(clef_glyph(o.clef)).advance + 0.8;
    }
    if ch.key {
        let skip = key_cancel(ch.key_from, o.fifths);
        if skip >= 0 {
            let cancelled = ch.key_from.abs() - skip;
            w += cancelled as f64 * (glyph("accidentalNatural").advance + 0.1) + 0.5;
        }
        if o.fifths != 0 {
            w += key_width(o.fifths) + 0.8;
        }
    }
    if ch.time {
        w += time_room(o, 1.0);
    }
    w
}

fn change_width(bar: &Bar) -> f64 {
    if !bar.staff_openings.is_empty() {
        return bar.staff_openings.iter().map(change_width_of).fold(0.0, f64::max);
    }
    change_width_of(&bar.opening())
}

fn gaps(bar: &Bar, k: f64) -> Vec<f64> {
    let items = spacers(bar);
    if items.is_empty() {
        return vec![(6.0 * k).max(4.0)];
    }
    let mut out = vec![1.2 + items[0].left];
    for i in 0..items.len() {
        let ev = &items[i];
        if let Some(nxt) = items.get(i + 1) {
            out.push((ev.ideal * k + nxt.pre).max(ev.right + 0.6 + nxt.left).max(dynamics_apart(ev, nxt)));
        } else {
            out.push((ev.ideal * k).max(ev.right + 0.8));
        }
    }
    out
}

/// Two dynamics on notes side by side — `\\fff` then `\\pp` — each
/// centred on its note: the notes stand far enough apart that the letters
/// do not run into one word, as LilyPond's spacing keeps them. Nothing
/// moves where there are not two.
fn dynamics_apart(ev: &Ev, nxt: &Ev) -> f64 {
    let (Some(a), Some(b)) = (&ev.dynamic, &nxt.dynamic) else { return 0.0 };
    let width = |d: &str| marks::dyn_letters(d).iter().fold(0.0, |acc, nm| acc + glyph(nm).advance);
    width(a) / 2.0 + width(b) / 2.0 + 0.6
}

fn bar_springs(bar: &Bar) -> f64 {
    let spacers = spacers(bar);
    if spacers.is_empty() {
        return 6.0;
    }
    spacers.iter().fold(0.0, |acc, ev| acc + ev.ideal)
}

pub(crate) fn courtesy_of(bar: &Bar) -> Courtesy {
    if !bar.staff_openings.is_empty() {
        return Courtesy::Multi(bar.staff_openings.iter().map(courtesy_opening).collect());
    }
    Courtesy::Single(courtesy_opening(&bar.opening()))
}

fn courtesy_opening(o: &Opening) -> Opening {
    Opening { clef: o.clef, fifths: o.fifths, time: o.time, time_parts: o.time_parts, changes: Changes { clef: false, key: o.changes.key, key_from: o.changes.key_from, time: o.changes.time } }
}

fn courtesy_width_of(o: &Opening) -> f64 {
    let ch = o.changes;
    let mut cw = 0.0;
    if ch.key {
        let skip = key_cancel(ch.key_from, o.fifths);
        if skip >= 0 {
            cw += (ch.key_from.abs() - skip) as f64 * (glyph("accidentalNatural").advance + 0.1) + 0.5;
        }
        if o.fifths != 0 {
            cw += key_width(o.fifths) + 0.5;
        }
    }
    if ch.time {
        cw += time_room(o, 0.5);
    }
    if cw > 0.0 {
        cw + 0.6
    } else {
        0.0
    }
}

pub(crate) fn courtesy_width(c: &Courtesy) -> f64 {
    match c {
        Courtesy::Single(o) => courtesy_width_of(o),
        Courtesy::Multi(all) => all.iter().map(courtesy_width_of).fold(0.0, f64::max),
    }
}

fn bar_width(bar: &Bar, k: f64, opening: bool) -> f64 {
    let mut total = gaps(bar, k).iter().fold(0.0, |acc, g| acc + g);
    if !opening {
        total += change_width(bar);
    }
    if opening && bar.open_repeat.is_some() {
        total += barline_width(".|:") + 0.4;
    }
    total + barline_width(bar.drawn())
}

pub(crate) fn barline_parts(kind: &str) -> &'static [&'static str] {
    match kind {
        "" => &[],
        "||" => &["thin", "thin"],
        "|." => &["thin", "thick"],
        ".|:" => &["thick", "thin", "dots"],
        ":|." => &["dots", "thin", "thick"],
        ":|.|:" => &["dots", "thin", "thick", "thin", "dots"],
        _ => &["thin"],
    }
}

pub(crate) fn part_width(part: &str) -> f64 {
    match part {
        "thin" => RULE.thin,
        "thick" => RULE.thick,
        _ => glyph("augmentationDot").advance,
    }
}

pub(crate) fn barline_width(kind: &str) -> f64 {
    let parts = barline_parts(kind);
    if parts.is_empty() {
        return 0.0;
    }
    parts.iter().fold(0.0, |acc, p| acc + part_width(p)) + RULE.kern * (parts.len() as f64 - 1.0)
}

fn system_width(bars: &[Bar], k: f64) -> f64 {
    let mut total = prefix_width(&bars[0], bars[0].first);
    for (i, b) in bars.iter().enumerate() {
        total += bar_width(b, k, i == 0);
    }
    total
}

/// The tempo mark over each bar of a score, when it has one: the tick of
/// the note it stands over and how wide it is — the widest, when two staves
/// say one.
fn tempo_marks(staves: &[Vec<Bar>], blocks: &[Vec<Range<usize>>]) -> Vec<Option<(i64, f64)>> {
    blocks
        .iter()
        .map(|spans| {
            let offs = block_offsets(staves, spans);
            staves
                .iter()
                .zip(offs)
                .flat_map(|(bars, list)| list.into_iter().flat_map(move |(k, off)| bars[k].items.iter().map(move |ev| (off, ev))))
                .filter_map(|(off, ev)| ev.tempo.as_ref().map(|t| (off + ev.start, marks::mark_width(t))))
                .fold(None, |best: Option<(i64, f64)>, m| if best.is_none_or(|b| m.1 > b.1) { Some(m) } else { best })
        })
        .collect()
}

/// What the line breaker knows of a tempo mark `w` wide over the note at
/// `tick` of a bar: the room the bar leaves it after that note.
fn hang_of(bar: &Bar, tick: i64, w: f64) -> Option<Hang> {
    let items = spacers(bar);
    let idx = items.iter().position(|ev| ev.start == tick)?;
    let after_w = gaps(bar, 1.0).iter().skip(idx + 1).fold(0.0, |acc, g| acc + g) + barline_width(bar.drawn());
    let after_spring = items.iter().skip(idx).fold(0.0, |acc, ev| acc + ev.ideal);
    // Where `marks::marks` starts the mark of a line's first note: after the clef.
    let lead = (idx == 0).then(|| 0.8 + clef_advance(bar.clef) + 1.0);
    Some(Hang { w, after_w, after_spring, lead })
}

/// The lines of `bars`; `tempos` the tempo mark over each
/// ([`tempo_marks`]), which the cuts leave their room.
fn break_bars(bars: &mut [Bar], width: f64, indent: f64, rest: f64, tempos: &[Option<(i64, f64)>], opts: &Opts) -> Vec<Line> {
    bars[0].first = true;
    if bars[0].open_bar {
        bars[0].open_repeat = Some(".|:".into());
    }
    let count = bars.len();
    // A movement's first bar opens a line, indented, with its metre, and the
    // line before it announces nothing.
    let widths = Widths {
        opening_w: bars.iter().map(|b| bar_width(b, 1.0, true)).collect(),
        inner_w: bars.iter().map(|b| bar_width(b, 1.0, false)).collect(),
        opening_min: bars.iter().map(|b| bar_width(b, 0.0, true)).collect(),
        inner_min: bars.iter().map(|b| bar_width(b, 0.0, false)).collect(),
        springs: bars.iter().map(bar_springs).collect(),
        courtesy_w: bars.iter().map(|b| if b.fresh { 0.0 } else { courtesy_width(&courtesy_of(b)) }).collect(),
        prefix_w: (0..count).map(|t| prefix_width(&bars[t], t == 0 || bars[t].first)).collect(),
        forced: bars.iter().map(|b| b.brk.is_some()).collect(),
        keep: bars.iter().map(|b| b.no_break).collect(),
        fresh: bars.iter().map(|b| b.fresh).collect(),
        hang: bars.iter().enumerate().map(|(b, bar)| tempos.get(b).copied().flatten().and_then(|(tick, w)| hang_of(bar, tick, w))).collect(),
    };
    let cuts = line_starts(&widths, |i| if i == 0 || bars[i].fresh { width - indent } else { width - rest }, opts);
    break_lines(bars, width, indent, &cuts, rest, opts)
}

fn break_lines(bars: &mut [Bar], width: f64, indent: f64, starts: &[usize], rest: f64, opts: &Opts) -> Vec<Line> {
    let count = bars.len();
    let mut lines: Vec<Line> = Vec::new();
    for (si, &start) in starts.iter().enumerate() {
        let stop = starts.get(si + 1).copied().unwrap_or(count);
        lines.push(Line { bars: start..stop, ..Line::default() });
    }
    let n = lines.len();
    for si in 0..n {
        if si + 1 >= n {
            continue;
        }
        let tail = lines[si].bars.end - 1;
        let kind = bars[tail].bar.clone();
        if kind == ".|:" || kind == ":|.|:" {
            bars[tail].bar_drawn = Some(if kind == ".|:" { "|".into() } else { ":|.".into() });
            let next_first = lines[si + 1].bars.start;
            bars[next_first].open_repeat = Some(".|:".into());
        }
    }
    for si in 0..n {
        let opens = si == 0 || bars[lines[si].bars.start].fresh;
        let mut room = if opens { width - indent } else { width - rest };
        lines[si].courtesy = 0.0;
        if si + 1 < n && !bars[lines[si + 1].bars.start].fresh {
            let next_first = lines[si + 1].bars.start;
            let c = courtesy_of(&bars[next_first]);
            lines[si].courtesy = courtesy_width(&c);
            lines[si].courtesy_bar = Some(c);
            room -= lines[si].courtesy;
        }
        let range = lines[si].bars.clone();
        let natural = system_width(&bars[range.clone()], 1.0);
        // Filled to the margin, unless ragged: the last line of a score too,
        // as LilyPond's `ragged-last` is false; a score of one line is not.
        let last_of_score = si == n - 1 || bars[lines[si + 1].bars.start].fresh;
        let mut k = 1.0;
        if natural > room {
            k = fit(&bars[range], room, 0.0, 1.0);
        } else if !opts.ragged(opens, last_of_score) {
            k = fit(&bars[range], room, 1.0, 100.0);
        }
        lines[si].k = k;
    }
    lines
}

fn line_terms(bars: &[Bar]) -> (f64, Vec<f64>, Vec<f64>) {
    let mut base = prefix_width(&bars[0], bars[0].first);
    let mut ideals = Vec::new();
    let mut leasts = Vec::new();
    for (i, bar) in bars.iter().enumerate() {
        let items = spacers(bar);
        if items.is_empty() {
            ideals.push(6.0);
            leasts.push(4.0);
        } else {
            base += 1.2 + items[0].left;
            for j in 0..items.len() {
                let ev = &items[j];
                ideals.push(ev.ideal);
                leasts.push(match items.get(j + 1) {
                    Some(nxt) => ev.right + 0.6 + nxt.left,
                    None => ev.right + 0.8,
                });
            }
        }
        if i != 0 {
            base += change_width(bar);
        }
        if i == 0 && bar.open_repeat.is_some() {
            base += barline_width(".|:") + 0.4;
        }
        base += barline_width(bar.drawn());
    }
    (base, ideals, leasts)
}

fn fit(bars: &[Bar], width: f64, mut lo: f64, mut hi: f64) -> f64 {
    let (base, ideals, leasts) = line_terms(bars);
    for _ in 0..30 {
        let mid = (lo + hi) / 2.0;
        let mut total = base;
        for j in 0..ideals.len() {
            total += (ideals[j] * mid).max(leasts[j]);
        }
        if total > width {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    lo
}

// ---- Placing ---------------------------------------------------------------

fn place(bars: &mut [Bar], lines: &mut [Line], left: f64, indent: f64, rest: f64) {
    for (si, line) in lines.iter_mut().enumerate() {
        let range = line.bars.clone();
        line.left = left + if si == 0 || bars[range.start].fresh { indent } else { rest };
        // A movement's title: the piece at the margin, the opus at the right.
        line.title = bars[range.start].title.clone();
        let first = &bars[range.start];
        let mut x = line.left + prefix_width(first, first.first);
        line.prefix = x;
        line.right = 0.0;
        for (bi, b) in range.clone().enumerate() {
            let k = line.k;
            let bar = &mut bars[b];
            bar.x0 = x;
            if bi != 0 {
                x += change_width(bar);
            }
            if bi == 0 && bar.open_repeat.is_some() {
                x += barline_width(".|:");
                bar.open_repeat_x = Some(x);
                x += 0.4;
            }
            let gs = gaps(bar, k);
            let length = bar.length;
            // A rest filling its bar is drawn as the bar's rest — but not in a
            // pickup: there `r4` is a quarter's rest, as LilyPond draws it.
            let whole = bar.items.len() == 1 && bar.items[0].k == Kind::Rest && !bar.items[0].spacer && (bar.items[0].full || (bar.items[0].ticks == length && bar.offset == 0));
            if whole {
                let span = gs.iter().fold(0.0, |acc, g| acc + g);
                let it = &mut bar.items[0];
                it.x = x + span / 2.0 - glyph(bar_rest(it).0).advance / 2.0;
                it.whole_bar = true;
                it.span0 = x;
                it.span1 = x + span;
                x += span;
            } else if !bar.cols.is_empty() {
                // Two voices: a column's notes, both voices', at its place.
                x += gs[0];
                for i in 0..bar.cols.len() {
                    bar.cols[i].x = x;
                    for m in 0..bar.cols[i].members.len() {
                        let j = bar.cols[i].members[m].1;
                        let shift = bar.items[j].shift.unwrap_or(0.0);
                        bar.items[j].x = x + shift;
                    }
                    x += gs[i + 1];
                }
            } else {
                x += gs[0];
                for (i, ev) in bar.items.iter_mut().enumerate() {
                    ev.x = x;
                    x += gs[i + 1];
                }
            }
            bar.x1 = x;
            x += barline_width(bar.drawn());
        }
        line.bar_end = x;
        line.right = x + line.courtesy;
        if let Some((_, opus)) = &line.title {
            line.title_x = (left, line.right - text_width(opus, Weight::Regular, em(0.0)));
        }
        stems_beams(&mut bars[range]);
    }
}

pub(crate) fn stems_beams(bars: &mut [Bar]) {
    for bar in bars.iter_mut() {
        for ev in &mut bar.items {
            if ev.k == Kind::Note && ev.beam.is_none() {
                stem(ev);
            }
        }
        // Each beam past the heads, the accidentals, the stems and the clefs
        // under it; then, where a bar has several, each again, seeing the
        // others where the first pass left them — the later ones where the
        // second has put the earlier.
        let mut placed = vec![false; bar.beams.len()];
        for gi in 0..bar.beams.len() {
            beam(bar, gi, &placed);
        }
        if bar.poly && bar.beams.len() > 1 {
            placed.fill(true);
            for gi in 0..bar.beams.len() {
                beam(bar, gi, &placed);
            }
        }
    }
}

/// As far as a stem goes, to a beam that is kept from it: on and on.
const STEM_WAY: f64 = 1000.0;
/// How much a beam coming near another beam's stem matters, against a head's 1.
const BEAMED_STEM_WEIGHT: f64 = 0.2;

/// What beam `gi` keeps clear of ([`crate::beam_placement::Keepout`]):
/// between its ends, the heads, accidentals, stems and flags of the notes
/// that are not its own, a clef, a key or a metre changed in the middle of
/// the bar, and the other beams `placed`, with their stems — as boxes, y up
/// from the middle line.
fn beam_keepouts(bar: &Bar, gi: usize, placed: &[bool]) -> Vec<crate::beam_placement::Keepout> {
    use crate::beam_placement::Keepout;
    let mut out: Vec<Keepout> = Vec::new();
    let Some(own) = bar.beams.get(gi) else { return out };
    let (Some(first), Some(last)) = (own.notes.first().and_then(|&j| bar.items.get(j)), own.notes.last().and_then(|&j| bar.items.get(j))) else { return out };
    let (xa, xb) = (stem_x(first), stem_x(last));
    // A box, y down in the staff's frame, kept when it is under the beam.
    let mut add = |x0: f64, x1: f64, top: f64, bottom: f64, weight: f64| {
        if x1 > xa + 1e-6 && x0 < xb - 1e-6 {
            out.push(Keepout { x0, x1, y0: 2.0 - bottom.max(top), y1: 2.0 - top.min(bottom), weight });
        }
    };
    for (j, ev) in bar.items.iter().enumerate() {
        // A clef, a key, a metre before a note, the beam's own too.
        if let Some(cx) = ev.change_x {
            let mut x = ev.x + cx;
            if let Some(c) = ev.clef_change {
                let g = glyph(clef_change_glyph(c));
                let y = y_of(c.line);
                add(x + g.bbox[0], x + g.bbox[2], y + g.bbox[1], y + g.bbox[3], 1.0);
                x += g.advance + 0.6;
            }
            // The signs of a key and the figures of a metre: the staff's height.
            let rest = mid_change_width(None, ev.key_change, ev.time_change);
            if rest > 0.0 {
                add(x, x + rest - 0.6, -1.0, 5.0, 1.0);
            }
        }
        if ev.k != Kind::Note || ev.spacer || ev.percent.is_some() || own.notes.contains(&j) {
            continue;
        }
        let hw = ev.head_w.unwrap_or(0.0);
        for hd in &ev.heads {
            let (x, y) = (ev.x + hd.side as f64 * (hw - RULE.stem), y_of(hd.pos));
            add(x, x + hw, y - 0.5, y + 0.5, 1.0);
            if let Some(acc) = hd.acc {
                let g = glyph(acc_name(acc));
                let ax = ev.x + hd.acc_x.unwrap_or(0.0);
                let right = if hd.paren { paren_width(acc) } else { g.bbox[2] };
                add(ax + g.bbox[0].min(0.0), ax + right, y + g.bbox[1], y + g.bbox[3], 1.0);
            }
        }
        // Its stem: from the chord's far head on and on the stem's way, so
        // that a beam is drawn to a stem's foot side or not at all past it —
        // never over its tip. A stem that has a beam of its own is a soft
        // keepout: the eye forgives a beam across a beamed stem.
        let beamed = ev.beam.is_some();
        if ev.base < 2 || ev.xbeam || ev.span_stem {
            continue;
        }
        let far = if ev.up { ev.heads.first() } else { ev.heads.last() }.map_or(0, |h| h.pos);
        let sx = stem_x(ev) - if ev.up { RULE.stem } else { 0.0 };
        add(sx, sx + RULE.stem, y_of(far), if ev.up { -STEM_WAY } else { STEM_WAY }, if beamed { BEAMED_STEM_WEIGHT } else { 1.0 });
        if !beamed && flags(ev.base) > 0 {
            let g = glyph(&flag_name(ev.base, ev.up));
            let k = mag(ev);
            add(sx, sx + g.advance * k, ev.stem_end + g.bbox[1] * k, ev.stem_end + g.bbox[3] * k, 1.0);
        }
    }
    // The other beams: a box between each two of its stems.
    for (other, g) in bar.beams.iter().enumerate() {
        if other == gi || !placed.get(other).copied().unwrap_or(false) {
            continue;
        }
        let k = g.notes.first().and_then(|&j| bar.items.get(j)).map_or(1.0, mag);
        let deep = (RULE.beam + (g.n - 1) as f64 * RULE.beam_step) * k * if g.up { 1.0 } else { -1.0 };
        let xs: Vec<f64> = g.notes.iter().filter_map(|&j| bar.items.get(j)).map(stem_x).collect();
        for pair in xs.windows(2) {
            let (Some(&x0), Some(&x1)) = (pair.first(), pair.last()) else { continue };
            let (y0, y1) = (beam_y(g, x0), beam_y(g, x1));
            add(x0, x1, y0.min(y1).min(y0.min(y1) + deep), y0.max(y1).max(y0.max(y1) + deep), 1.0);
        }
    }
    out
}

/// How large a note is drawn: LilyPond's magnification, 2^(size/6).
pub(crate) fn mag(ev: &Ev) -> f64 {
    2f64.powf(f64::from(ev.size) / 6.0)
}

fn stem(ev: &mut Ev) {
    let hi = ev.heads.last().map_or(0, |h| h.pos);
    let lo = ev.heads.first().map_or(0, |h| h.pos);
    if ev.base <= 1 {
        ev.stem_end = y_of(hi);
        return;
    }
    // Each flag past the second needs room on the stem: a 64th's and a
    // 128th's are a space and two spaces taller than a 32nd's.
    let len =
        (3.5 + match ev.base {
            32 => 0.75,
            64 => 1.75,
            128 => 2.75,
            _ => 0.0,
        }) * mag(ev);
    // A small note's stem keeps its length: it is not drawn to the middle line.
    if ev.size < 0 {
        ev.stem_end = if ev.up { y_of(hi) - len } else { y_of(lo) + len };
        return;
    }
    if ev.up {
        ev.stem_end = (y_of(hi) - len).min(2.0);
    } else {
        ev.stem_end = (y_of(lo) + len).max(2.0);
    }
}

pub(crate) fn stem_x(ev: &Ev) -> f64 {
    if ev.up {
        ev.x + ev.head_w.unwrap_or(0.0)
    } else {
        ev.x
    }
}

/// A beam's place ([`crate::beam_placement`], `docs/beams.md`): its outer
/// edge at its first and last stems.
fn beam(bar: &mut Bar, gi: usize, placed: &[bool]) {
    let notes = bar.beams[gi].notes.clone();
    let up = bar.beams[gi].up;
    let n_beams = notes.iter().fold(0, |acc, &j| acc.max(beam_levels(&bar.items[j]))).max(1);
    let k = notes.first().map_or(1.0, |&j| mag(&bar.items[j]));
    let thick = RULE.beam * k;
    let step = RULE.beam_step * k;
    let dir = if up { 1.0 } else { -1.0 };
    // The staff's frame y up from its middle line, a whole space a line.
    let stems: Vec<crate::beam_placement::BeamStem> = notes
        .iter()
        .map(|&j| {
            let ev = &bar.items[j];
            let near = if up { ev.heads.last() } else { ev.heads.first() }.map_or(0, |h| h.pos);
            crate::beam_placement::BeamStem { x: stem_x(ev), head: 2.0 - y_of(near), dir, stack: thick / 2.0 + (n_beams - 1) as f64 * step }
        })
        .collect();
    let look = notes.first().map(|&j| bar.items[j].look.clone()).unwrap_or_default();
    let keepouts = beam_keepouts(bar, gi, placed);
    let edge = |j: usize| beam_levels(&bar.items[j]).max(1);
    let spec = crate::beam_placement::BeamShape {
        count: n_beams,
        edge_counts: (edge(notes[0]), edge(notes[notes.len() - 1])),
        thick,
        step,
        line: RULE.staff,
        scale: k,
        // `\override Beam.damping`: the slope that much flatter, flat at +inf.0.
        damping: look.num("Beam.damping").filter(|d| *d > 0.0).unwrap_or(1.0),
        origin: 0.0,
        lines: &[-2.0, -1.0, 0.0, 1.0, 2.0],
        staff: Some((0.0, -2.0, 2.0)),
        keepouts: &keepouts,
    };
    let (yl, yr) = crate::beam_placement::place_beam(&stems, &spec);
    // Back to the staff's frame, y down, at the outer edge.
    let outer = |y: f64| 2.0 - y - dir * thick / 2.0;
    let (mut q_left, mut q_right) = (outer(yl), outer(yr));
    // `\override Beam.positions = #'(l . r)`: its ends where it says, in
    // spaces up from the middle line, to the middle of the outer beam.
    if let Some((l, r)) = look.pair("Beam.positions") {
        q_left = outer(l);
        q_right = outer(r);
    }
    // Between two whole notes of `\repeat tremolo`, which have no stems,
    // the beams stand between the heads, their stack centred on the line
    // from one chord's middle to the other's (score #1026).
    if let [a, b] = notes[..] {
        let (ea, eb) = (&bar.items[a], &bar.items[b]);
        if ea.trem_beams > 0 && ea.base <= 1 && eb.base <= 1 {
            let middle = |ev: &Ev| (y_of(ev.heads.first().map_or(0, |h| h.pos)) + y_of(ev.heads.last().map_or(0, |h| h.pos))) / 2.0;
            let half = (thick + (n_beams - 1) as f64 * step) / 2.0;
            q_left = middle(ea) - dir * half;
            q_right = middle(eb) - dir * half;
        }
    }
    let x0 = stem_x(&bar.items[notes[0]]);
    let x1 = stem_x(&bar.items[notes[notes.len() - 1]]);
    let g = &mut bar.beams[gi];
    g.x0 = x0;
    g.x1 = x1;
    g.y0 = q_left;
    g.y1 = q_right;
    g.n = n_beams;
    let g = g.clone();
    for &j in &notes {
        let sx = stem_x(&bar.items[j]);
        bar.items[j].stem_end = beam_y(&g, sx);
    }
}

pub(crate) fn beam_y(g: &Beam, x: f64) -> f64 {
    let span = g.x1 - g.x0;
    if span <= 0.0 {
        return g.y0;
    }
    g.y0 + (g.y1 - g.y0) * (x - g.x0) / span
}

// ---- Vertical spacing -----------------------------------------------------

/// How much further than other ink a mark over the staff keeps from the
/// system above, in staff spaces.
const MARK_ROOM: f64 = 1.5;

/// The skyline of staff `s`'s line on a system: its ink, column by column.
fn skyline_of(staves: &[Vec<Bar>], sys: &System, s: usize) -> Skyline {
    let sp = 10.0;
    let line = &sys.lines[s];
    let mut sky = Skyline::of(&crate::draw::line_paths(&staves[s], line, sp), sp);
    // Lyrics keep further from the staff under them than notes do
    // (LilyPond's `nonstaff-unrelatedstaff-spacing`, padding 1.5).
    if let Some(y) = line.lyric_y {
        sky.lower_from(y - 1.0, 0.5);
    }
    // A mark over the staff — a letter, a coda, a section's name — belongs
    // to the music under it: it keeps further from the system above than
    // other ink does, so it is not read as that system's (score #939).
    for mk in &line.rehearsal {
        sky.raise_between(mk.x, mk.x + crate::marks::runs_width(&mk.runs, crate::marks::mark_em()), MARK_ROOM);
    }
    sky
}

/// How far apart two things' reference points must be for their ink to
/// keep `spec`'s padding apart: by their reaches (`boxed`, the whole width
/// at once) where that is under the least distance anyway, else by their
/// skylines — column by column, as LilyPond keeps them apart.
fn ink_need(spec: &Spec, boxed: f64, skylines: impl FnOnce() -> Option<f64>) -> f64 {
    if boxed <= spec.min + 1e-9 {
        return boxed;
    }
    skylines().map_or(0.0, |d| d + spec.padding)
}

/// The page stacker: the systems and the blocks of words (`flow`), one
/// under the other in the order they are written, cut into pages.
fn stack(systems: &mut [System], staves: &[Vec<Bar>], layout: &Layout, head: &HeadBlock, opts: &Opts, inner: &[Vec<Spring>], flow: &Flow) -> Stacked {
    let page_h = layout.page_h;
    let titled = !head.lines.is_empty();
    let first_bar = |sys: &System| staves[0].get(sys.lines[0].bars.start);
    let last_bar = |sys: &System| staves[0].get(sys.lines[0].bars.end - 1);
    // A movement starts with it: the room between two scores.
    let fresh: Vec<bool> = systems.iter().map(|sys| first_bar(sys).is_some_and(|b| b.fresh)).collect();
    // What is stacked: each block of words before the score it is written
    // before, row by row; those after the last score at the end.
    let mut items: Vec<Item> = Vec::new();
    {
        let mut next = 0;
        let mut rows_before = |score: Option<usize>, items: &mut Vec<Item>| {
            while let Some((_, rows)) = flow.blocks.get(next).filter(|(b, _)| score.is_none_or(|m| b.before <= m)) {
                items.extend((0..rows.len()).map(|r| Item::Row(next, r)));
                next += 1;
            }
        };
        let mut score = 0;
        for (k, is_fresh) in fresh.iter().enumerate() {
            if k > 0 && *is_fresh {
                score += 1;
            }
            if k == 0 || *is_fresh {
                rows_before(Some(score), &mut items);
            }
            items.push(Item::System(k));
        }
        rows_before(None, &mut items);
    }
    let n = items.len();
    let row = |i: usize| match items[i] {
        Item::Row(b, r) => flow.blocks.get(b).and_then(|(block, rows)| rows.get(r).map(|row| (*block, row, r + 1 == rows.len()))),
        Item::System(_) => None,
    };
    let system = |i: usize| match items[i] {
        Item::System(k) => Some(k),
        Item::Row(..) => None,
    };
    // Each item's ink above its top — a system's first staff's top line, a
    // row's own — and below it.
    let reaches: Vec<(f64, f64)> = (0..n)
        .map(|i| match (system(i), row(i)) {
            (Some(k), _) => system_reach(&systems[k], staves),
            (_, Some((_, row, _))) => (0.0, row.bottom - row.top),
            _ => (0.0, 0.0),
        })
        .collect();
    // A \pageBreak after an item — at the end of a system, or written
    // between the scores and the words: the next starts a page; a
    // \noPageBreak: it does not.
    let starts_page = |i: usize| matches!(items[i], Item::Row(_, 0)) && row(i).is_some_and(|(block, _, _)| block.page);
    let forced: Vec<bool> = (0..n)
        .map(|i| {
            let own = match (system(i), row(i)) {
                (Some(k), _) => last_bar(&systems[k]).is_some_and(|b| b.brk.as_deref() == Some("page")),
                (_, Some((block, _, last))) => last && block.then_page,
                _ => false,
            };
            own || (i + 1 < n && starts_page(i + 1))
        })
        .collect();
    let keep: Vec<bool> = (0..n).map(|i| system(i).is_some_and(|k| last_bar(&systems[k]).is_some_and(|b| b.no_page_break))).collect();
    // The book part each item is in: one starts with a block of words, or
    // with a score.
    let part_first: Vec<bool> = (0..n)
        .map(|i| match (system(i), row(i)) {
            (Some(0), _) => flow.first_part,
            (Some(k), _) => first_bar(&systems[k]).is_some_and(|b| b.fresh && b.part),
            (_, Some((block, _, _))) => block.part && matches!(items[i], Item::Row(_, 0)),
            _ => false,
        })
        .collect();
    let mut part_of: Vec<usize> = Vec::with_capacity(n);
    for first in &part_first {
        part_of.push(part_of.last().copied().unwrap_or(0) + usize::from(*first));
    }
    // The page's margins: its book part's.
    let own = |i: usize| part_of.get(i).and_then(|p| flow.margins.get(*p)).copied().unwrap_or((0.0, 0.0));
    let margin = |i: usize| layout.top.unwrap_or(0.0) + own(i).0;
    let floor_y = |i: usize| page_h.map_or(0.0, |h| h - layout.bottom.unwrap_or(0.0) - own(i).1);
    // The item the titles stand over: the first, unless title pages come
    // before the book part they title. On a screen, which has one page,
    // the first.
    let head_item = if page_h.is_some() { (0..n).find(|&i| !matches!(items[i], Item::Row(b, _) if b < flow.head_after)).unwrap_or(0) } else { 0 };
    // Each system's last staff from its first, at the staves' natural
    // distances, and its ink under that staff's top line: LilyPond measures
    // the room between two systems from the middle line of the one's last
    // staff to the middle line of the other's first.
    let last_off: Vec<f64> = (0..n).map(|i| system(i).map_or(0.0, |k| systems[k].offsets.last().copied().unwrap_or(0.0))).collect();
    let below: Vec<f64> = (0..n).map(|i| reaches[i].1 - last_off[i]).collect();
    let no_springs: Vec<Spring> = Vec::new();
    let inner_of = |i: usize| system(i).and_then(|k| inner.get(k)).unwrap_or(&no_springs);
    let inner_nat: Vec<f64> = (0..n).map(|i| inner_of(i).iter().map(|s| s.natural).sum()).collect();
    let inner_min: Vec<f64> = (0..n).map(|i| inner_of(i).iter().map(|s| s.min).sum()).collect();
    // Where a page's music may start: under the titles, on a later page
    // under its number; and where its words start, when it starts with
    // words: half a space under the titles' ink (`markup-markup-spacing`'s
    // padding), else as `top-markup-spacing` says.
    let head_y = |i: usize| {
        let under_titles = titled && i == head_item;
        if system(i).is_none() {
            if under_titles {
                margin(i) + head.bottom - crate::text::TITLE_PAD + opts.markup_markup.padding
            } else {
                margin(i) + AFTER_STEP - crate::text::ASCENT * em(0.0) + opts.top_markup_drop()
            }
        } else if under_titles {
            margin(i) + head.bottom + if page_h.is_none() { 1.0 } else { 0.0 }
        } else if i > 0 {
            margin(i) + 3.5
        } else {
            margin(i) - 0.5
        }
    };
    // The springs: from where a page's music starts to its first system's
    // top line (`markup-system-spacing` under the titles, `top-system-spacing`
    // else, both measured to the middle line); from a system's last staff's
    // top line to the bottom margin (`last-bottom-spacing`); between two
    // systems (`system-system-spacing`, `score-system-spacing` where a
    // movement starts) — never shorter than their ink and padding allow.
    // Words are measured from their top: a row starts where the page does
    // and ends where its ink does, the room under it the page's to stretch.
    let to_top_line = |s: Spec, by: f64| Spec { basic: s.basic + by, min: s.min + by, ..s };
    let tops: Vec<Spring> = (0..n)
        .map(|i| {
            if system(i).is_none() {
                return Spring::rigid(0.0);
            }
            let spec = if i == head_item && titled { opts.markup } else { opts.top };
            to_top_line(spec, -2.0).spring(spec.padding - reaches[i].0)
        })
        .collect();
    let bottoms: Vec<Spring> = (0..n)
        .map(|i| if system(i).is_some() { to_top_line(opts.bottom, 2.0).spring(below[i] + opts.bottom.padding) } else { Spring { stretch: opts.bottom.stretch.max(0.0), ..Spring::rigid(below[i]) } })
        .collect();
    let first_drawn = |sys: &System| (0..sys.lines.len()).find(|&s| !sys.lines[s].hidden).unwrap_or(0);
    let last_drawn = |sys: &System| (0..sys.lines.len()).rev().find(|&s| !sys.lines[s].hidden).unwrap_or(0);
    // Each system's skylines, drawn once when a distance needs them: its
    // first staff's and its last's.
    let mut skies: Vec<[Option<std::rc::Rc<Skyline>>; 2]> = vec![[None, None]; systems.len()];
    let mut sky = |k: usize, last: bool| -> std::rc::Rc<Skyline> {
        let sys = &systems[k];
        let s = if last { last_drawn(sys) } else { first_drawn(sys) };
        let other = if last { first_drawn(sys) } else { last_drawn(sys) };
        if let Some(have) = &skies[k][usize::from(last)] {
            return have.clone();
        }
        let made = match &skies[k][usize::from(!last)] {
            Some(have) if s == other => have.clone(),
            _ => std::rc::Rc::new(skyline_of(staves, sys, s)),
        };
        skies[k][usize::from(last)] = Some(made.clone());
        made
    };
    // From an item's top (a system's last staff's top line) to the next's.
    // Words: `score-markup-spacing` from a system's middle line to their
    // top; `markup-system-spacing` from a block's top to the next system's
    // middle line; `markup-markup-spacing` from a block's top to the
    // next's; a block's rows where it has them.
    let mut gaps: Vec<Spring> = Vec::with_capacity(n);
    for i in 0..n {
        if i == 0 {
            gaps.push(Spring::rigid(0.0));
            continue;
        }
        let gap = match (items[i - 1], items[i]) {
            (Item::System(a), Item::System(k)) => {
                let spec = if fresh[k] { opts.score } else { opts.system };
                let boxed = below[i - 1] + spec.padding - reaches[i].0;
                spec.spring(ink_need(&spec, boxed, || sky(a, true).clear_of(&sky(k, false))))
            }
            (Item::System(_), Item::Row(..)) => to_top_line(opts.score_markup, 2.0).spring(below[i - 1] + opts.score_markup.padding),
            (Item::Row(a, _), _) => {
                // The row before's top, from its block's.
                let down = row(i - 1).map_or(0.0, |(_, row, _)| row.top);
                match items[i] {
                    Item::Row(b, _) if a == b => Spring::rigid(row(i).map_or(0.0, |(_, row, _)| row.top) - down),
                    Item::Row(..) => to_top_line(opts.markup_markup, -down).spring(below[i - 1] + opts.markup_markup.padding),
                    Item::System(_) => to_top_line(opts.markup, -2.0 - down).spring(below[i - 1] + opts.markup.padding - reaches[i].0),
                }
            }
        };
        gaps.push(gap);
    }
    // `systems-per-page`, `max-systems-per-page`: a page holds no more, and
    // a system that would not fit still starts the next one.
    let per_page = layout.systems_per_page.into_iter().chain(opts.max_per_page).min().unwrap_or(usize::MAX).max(1);
    let mut systems_to: Vec<usize> = vec![0];
    for i in 0..n {
        systems_to.push(systems_to[i] + usize::from(system(i).is_some()));
    }
    // A page of items i..=j: the room its springs have, and their lengths
    // natural and least.
    let room = |i: usize| floor_y(i) - head_y(i);
    let sums = |i: usize, j: usize| {
        let mut natural = tops[i].natural + bottoms[j].natural;
        let mut least = tops[i].min + bottoms[j].min;
        for k in i..=j {
            natural += inner_nat[k];
            least += inner_min[k];
            if k > i {
                natural += gaps[k].natural;
                least += gaps[k].min;
            }
        }
        (natural, least)
    };
    let starts = match page_h {
        Some(_) => {
            // How badly items i..=j fill a page: none where they do not go
            // on one, even squeezed; else how empty it is left, or how far
            // its springs are squeezed towards their least.
            let fits = |i: usize, j: usize| -> Option<f64> {
                if systems_to[j + 1] - systems_to[i] > per_page {
                    return None;
                }
                let (natural, least) = sums(i, j);
                let r = room(i);
                if least > r + 1e-9 {
                    // One system taller than a page has a page to itself.
                    return (i == j).then_some(1.0);
                }
                Some(if natural <= r { ((r - natural) / r.max(1.0)).max(0.0) } else { (natural - r) / (natural - least).max(1e-9) })
            };
            let counted = opts.page_count.and_then(|count| crate::breaking::counted_pages(n, count, fits, |j| !keep[j], |j| forced[j]));
            match counted {
                Some(starts) => starts,
                None if layout.even_pages => page_starts(n, &forced, &keep, fits),
                None => filled_starts(n, &forced, &keep, per_page, !opts.minimal, |i, j| fits(i, j).is_some(), |i| system(i).is_some()),
            }
        }
        None => vec![0],
    };
    let mut pages: Vec<Page> = Vec::new();
    let mut words: Vec<AfterWords> = Vec::new();
    let (mut head_page, mut words_bottom) = (0, 0.0_f64);
    for (pi, &i) in starts.iter().enumerate() {
        let j = starts.get(pi + 1).map_or(n, |&next| next).max(i + 1).min(n) - 1;
        if i >= n {
            break;
        }
        // The page's springs and the force that fills it: squeezed where
        // its systems need it, stretched down the page unless it is ragged
        // (`ragged-bottom`; the last page's — a book part's last too, as
        // LilyPond's — unless `ragged-last-bottom = ##f`).
        let last_page = j + 1 == n || part_first[j + 1];
        let stretch = page_h.is_some() && !opts.ragged_bottom && (!last_page || opts.fill_last);
        let force = if page_h.is_some() {
            let mut chain: Vec<Spring> = vec![tops[i], bottoms[j]];
            chain.extend_from_slice(&gaps[i + 1..=j]);
            for k in i..=j {
                chain.extend_from_slice(inner_of(k));
            }
            crate::vertical::solve(&chain, room(i), stretch)
        } else {
            0.0
        };
        let mut y = head_y(i) + tops[i].at(force);
        let mut page = Page { index: pages.len(), systems: Vec::new(), part: part_of[i], part_first: pages.is_empty() || part_first[i] };
        if (i..=j).contains(&head_item) {
            head_page = page.index;
        }
        // The item before's last staff's top line, from its top.
        let mut offset = 0.0;
        for it in i..=j {
            if it > i {
                y += offset + gaps[it].at(force);
            }
            offset = 0.0;
            if let Some((_, row, _)) = row(it) {
                for p in &row.pieces {
                    words.push(AfterWords { text: p.text.clone(), weight: p.weight, em: p.em, x: flow.left + p.x, y: y + p.y - row.top, page: page.index });
                }
                words_bottom = words_bottom.max(y + below[it]);
            }
            let Some(k) = system(it) else { continue };
            let sys = &mut systems[k];
            if let Some(springs) = inner.get(k).filter(|v| !v.is_empty()) {
                let mut offsets = Vec::with_capacity(springs.len() + 1);
                offsets.push(0.0);
                for s in springs {
                    offsets.push(offsets[offsets.len() - 1] + s.at(force));
                }
                sys.offsets = offsets;
                sys.reach = Some((reaches[it].0, last_offset(sys) + below[it]));
            }
            sys.top = y;
            sys.bottom = y + last_offset(sys) + below[it];
            sys.reach_hi = reaches[it].0;
            sys.page = page.index;
            offset = last_offset(sys);
            page.systems.push(k);
        }
        pages.push(page);
    }
    if pages.is_empty() {
        pages.push(Page { index: 0, part_first: true, ..Page::default() });
    }
    for sys in systems.iter_mut() {
        if !sys.multi {
            let (top, bottom, reach_hi, page) = (sys.top, sys.bottom, sys.reach_hi, sys.page);
            let line = &mut sys.lines[0];
            line.top = top;
            line.bottom = bottom;
            line.reach_hi = reach_hi;
            line.page = page;
        }
    }
    Stacked { pages, words, head_page, bottom: words_bottom }
}

/// A system's last staff's top line, from its first's.
fn last_offset(sys: &System) -> f64 {
    sys.offsets.last().copied().unwrap_or(0.0)
}

/// The systems that start a page when each is filled in turn: a system goes
/// on the page it fits on — squeezed, if need be — else starts the next —
/// unless a `\noPageBreak` keeps it with the one before, and the page is cut
/// where it may be, earlier. A last page left with one system takes the one
/// before it too, when the page before keeps two or more and the last has
/// the room. `fits(i, j)`: systems i..=j go on one page. The words among
/// them (`is_system` says which are not) are cut like them, row by row, but
/// are no system of `per_page`, nor a lone one to keep company.
fn filled_starts(n: usize, forced: &[bool], keep: &[bool], per_page: usize, no_lone: bool, fits: impl Fn(usize, usize) -> bool, is_system: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut starts = vec![0];
    let mut si = 1;
    while si < n {
        let page = starts.last().copied().unwrap_or(0);
        // Words go on a page that has its systems; a system past them does not.
        let full = is_system(si) && (page..si).filter(|&k| is_system(k)).count() >= per_page;
        if forced[si - 1] || full || !fits(page, si) {
            // Cut where a page may end: here, or the nearest earlier.
            let at = (page + 1..=si).rev().find(|&k| forced[k - 1] || !keep[k - 1]).unwrap_or(si);
            starts.push(at);
            si = at;
        }
        si += 1;
    }
    // Not a lone system on the last page, where the one before can join it.
    if let [.., before, last] = starts[..] {
        if no_lone && n - last == 1 && last - before >= 3 && !forced[last - 1] && !keep[last - 2] && per_page >= 2 && is_system(n - 1) && is_system(last - 1) && fits(last - 1, n - 1) {
            if let Some(l) = starts.last_mut() {
                *l = last - 1;
            }
        }
    }
    starts
}

/// The systems that start a page, the first included: as few pages as the
/// systems need, and among those ways to cut them, the one whose pages are
/// most evenly full — the last one too, so that it is not left with a line
/// on it — and least squeezed. A system starts a page after a \pageBreak,
/// never after a \noPageBreak; one taller than a page has a page to itself.
/// `fits(i, j)`: how badly systems i..=j fill a page, none where they do
/// not go on one.
fn page_starts(n: usize, forced: &[bool], keep: &[bool], fits: impl Fn(usize, usize) -> Option<f64>) -> Vec<usize> {
    if n == 0 {
        return vec![0];
    }
    // best[j]: the least (pages, unevenness) for systems 0..j, and where its last page starts.
    let mut best: Vec<Option<(usize, f64, usize)>> = vec![None; n + 1];
    best[0] = Some((0, 0.0, 0));
    for i in 0..n {
        let Some((pages, cost, _)) = best[i] else { continue };
        for j in i..n {
            let bad = match fits(i, j) {
                Some(b) => b,
                None if j == i => 0.0,
                None => break,
            };
            if j + 1 < n && keep[j] && !forced[j] {
                continue;
            }
            let candidate = (pages + 1, cost + bad * bad, i);
            let better = match best[j + 1] {
                None => true,
                Some((p, c, _)) => candidate.0 < p || (candidate.0 == p && candidate.1 < c - 1e-9),
            };
            if better {
                best[j + 1] = Some(candidate);
            }
            if forced[j] {
                break;
            }
        }
    }
    let mut starts = Vec::new();
    let mut j = n;
    while j > 0 {
        let Some((_, _, i)) = best[j] else { break };
        starts.push(i);
        j = i;
    }
    starts.reverse();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    starts
}

fn system_reach(sys: &System, staves: &[Vec<Bar>]) -> (f64, f64) {
    if let Some(r) = sys.reach {
        return r;
    }
    line_reach(&staves[0], &sys.lines[0])
}

// ---- The whole --------------------------------------------------------------

pub(crate) fn engrave_parsed(parsed: &Parsed, width: f64, layout: &Layout) -> Result<Engraved, ScoreError> {
    // Every word measured in the family the source asks for (score #1028).
    let family = parsed.paper.family();
    let mut eng = crate::glyphs::with_family(family, || engrave_in_family(parsed, width, layout))?;
    eng.family = family;
    Ok(eng)
}

fn engrave_in_family(parsed: &Parsed, width: f64, layout: &Layout) -> Result<Engraved, ScoreError> {
    let opts = Opts::of(layout, &parsed.paper);
    crate::breaking::with_durations(&parsed.spacing, || {
        // A lone staff with a name beside it — `instrumentName`, in its
        // `\with` or `\set` in its music (score #1037) — is laid out as the
        // staves of a score are: they are the ones that keep room for names.
        let named = parsed.staves.first().is_some_and(|s| {
            let says = |n: &Option<String>| n.as_ref().is_some_and(|n| !n.trim().is_empty());
            says(&s.props.instrument_name)
                || says(&s.props.short_instrument_name)
                || [crate::look::INSTRUMENT_NAME, crate::look::SHORT_INSTRUMENT_NAME]
                    .iter()
                    .any(|key| crate::look::changes(&s.events, key).iter().any(|c| matches!(&c.1, crate::look::Val::Sym(n) if !n.trim().is_empty())))
        });
        if parsed.staves.len() > 1 || named {
            return engrave_many(parsed, width, layout, &opts);
        }
        engrave_one(parsed, width, layout, &opts)
    })
}

fn engrave_one(parsed: &Parsed, mut width: f64, layout: &Layout, opts: &Opts) -> Result<Engraved, ScoreError> {
    let kind = parsed.staves[0].kind;
    if let Some(ev) = parsed.staves[0].events.iter().find(|ev| ev.cross.is_some()) {
        return refuse("\\change Staff wants a second staff to go to", ev.at);
    }
    let mut bars = measures(&parsed.staves[0].events)?;
    if kind == StaffKind::Rhythmic {
        rhythmic(&mut bars);
    }
    // `\crossStaff` with no staff to cross to: the note keeps its stem.
    for ev in bars.iter_mut().flat_map(|b| b.items.iter_mut()) {
        ev.span_stem = false;
    }
    crate::look::renumber(std::slice::from_mut(&mut bars));
    first_title(&mut bars, parsed);
    lyrics_assign(&mut bars, parsed.staves[0].lyrics.as_deref(), parsed.staves[0].lyrics_voice);
    for (k, verse) in parsed.staves[0].verses.iter().enumerate() {
        verse_assign(&mut bars, Some(verse), parsed.staves[0].lyrics_voice, k + 1);
    }
    if beamed(kind) {
        beams(&mut bars)?;
    }
    let sh = shortest(bars.iter());
    columns(&mut bars, sh, kind, &parsed.staves[0].props.string_tunings);
    let mut left = layout.left.unwrap_or(0.0);
    let indent = layout.indent.unwrap_or(0.0);
    let one: Vec<Vec<Range<usize>>> = (0..bars.len()).map(|k| std::iter::once(k..k + 1).collect()).collect();
    let tempos = tempo_marks(std::slice::from_ref(&bars), &one);
    let mut lines = break_bars(&mut bars, width, indent, opts.short_indent, &tempos, opts);
    if layout.left.is_none() && lines.len() > 1 {
        let last_number = bars[bars.len() - 1].number;
        left = text_width(&last_number.to_string(), Weight::Regular, em(-2.0)) + 0.2;
        width -= left;
        for bar in &mut bars {
            bar.bar_drawn = None;
            bar.open_repeat = None;
        }
        lines = break_bars(&mut bars, width, indent, opts.short_indent, &tempos, opts);
    }
    place(&mut bars, &mut lines, left, indent, opts.short_indent);
    let scale = crate::look::staff_scale(&parsed.staves[0].events);
    for line in &mut lines {
        line.kind = kind;
        line.scale = scale;
    }
    curves(&mut bars, &mut lines);
    marks::marks(&mut bars, &mut lines, left + width);
    let head = header_lines(&parsed.header, width).lowered(opts.top_markup_drop());
    let mut systems: Vec<System> = lines.into_iter().map(|line| System { left: line.left, right: line.right, lines: vec![line], ..System::default() }).collect();
    let staves = vec![bars];
    let stacked = stack(&mut systems, &staves, layout, &head, opts, &[], &Flow::of(parsed, width, left, layout));
    let bottom = systems.iter().fold(0.0, |acc: f64, s| acc.max(s.bottom));
    let mut eng = Engraved {
        staves,
        systems,
        height: bottom + 1.0,
        width,
        left,
        header: head,
        paper: layout.page_h,
        numbered: layout.page_h.is_some() && layout.top.is_some(),
        head_room: layout.head_room,
        ..Engraved::default()
    };
    stacked.into(&mut eng, layout);
    Ok(eng)
}

/// The first movement's title, `piece` and `opus` of the header, over the
/// first line (LilyPond's `scoreTitleMarkup` under the book's titles).
fn first_title(bars: &mut [Bar], parsed: &Parsed) {
    let get = |k: &str| parsed.header.get(k).cloned().unwrap_or_default();
    let (piece, opus) = (get("piece"), get("opus"));
    if let Some(b) = bars.first_mut().filter(|_| !(piece.is_empty() && opus.is_empty())) {
        b.title = Some((piece, opus));
    }
}

/// The bars of each staff one column of the system holds: bar `k` of every
/// staff, where their bar lines line up. Under `\enablePolymeter` (score
/// #1029) a staff's bars may last otherwise — 3/4 against 2/4 — and the bar
/// lines part: a column then holds each staff's bars from one bar line all
/// the staves share to the next, as LilyPond, which breaks a line only there.
fn blocks_of(all: &[Vec<Bar>], polymeter: bool) -> Result<Vec<Vec<Range<usize>>>, ScoreError> {
    let len = |b: &Bar| b.length * b.span.unwrap_or(1);
    let count = all[0].len();
    let aligned = all.iter().all(|bars| bars.len() == count && bars.iter().zip(&all[0]).all(|(a, b)| len(a) == len(b)));
    if aligned {
        return Ok((0..count).map(|k| vec![k..k + 1; all.len()]).collect());
    }
    if !polymeter {
        for (si, bars) in all.iter().enumerate() {
            if bars.len() != count {
                return refuse(format!("staff {} has {} bars and the first has {count}: every staff has the same bars", si + 1, bars.len()), 0);
            }
            if let Some(k) = (0..count).find(|&k| len(&bars[k]) != len(&all[0][k])) {
                return refuse(format!("bar {} is not as long in staff {} as in the first", k + 1, si + 1), 0);
            }
        }
    }
    // Where each staff's bars end, from the piece's start.
    let ends: Vec<Vec<i64>> = all
        .iter()
        .map(|bars| {
            let mut t = 0;
            bars.iter()
                .map(|b| {
                    t += len(b);
                    t
                })
                .collect()
        })
        .collect();
    if let Some(si) = ends.iter().position(Vec::is_empty) {
        return refuse(format!("staff {} has no bars and the first has {count}", si + 1), 0);
    }
    // A staff may end before another: the last column holds what each has
    // left, the shorter one's last bar drawn to the column's end.
    let shortest = ends.iter().filter_map(|e| e.last().copied()).min().unwrap_or(0);
    let mut out = Vec::new();
    let mut from = vec![0usize; all.len()];
    let shared = ends[0].iter().copied().filter(|t| *t < shortest && ends.iter().all(|e| e.contains(t)));
    for t in shared.chain(std::iter::once(i64::MAX)) {
        let spans = ends
            .iter()
            .enumerate()
            .map(|(s, e)| {
                let to = e.iter().position(|x| *x == t).map_or(e.len(), |p| p + 1);
                let r = from[s]..to;
                from[s] = to;
                r
            })
            .collect();
        out.push(spans);
    }
    Ok(out)
}

/// Each staff's bars in a column, with where each starts in it.
fn block_offsets(all: &[Vec<Bar>], spans: &[Range<usize>]) -> Vec<Vec<(usize, i64)>> {
    all.iter()
        .zip(spans)
        .map(|(bars, r)| {
            let mut t = 0;
            r.clone()
                .map(|k| {
                    let at = t;
                    t += bars[k].length * bars[k].span.unwrap_or(1);
                    (k, at)
                })
                .collect()
        })
        .collect()
}

/// The room a bar line inside a column keeps before a staff's note after it
/// (score #1029): as at the start of a bar — the note's own room, a space
/// and a fifth, the changes the bar starts with and the line.
fn inner_bar_room(bars: &[Bar], k: usize, left: f64) -> f64 {
    left + 1.2 + change_width_of(&bars[k].opening()) + barline_width(bars[k - 1].drawn())
}

fn master_bar(all: &[Vec<Bar>], spans: &[Range<usize>], shortest: i64) -> Bar {
    let first = &all[0][spans[0].start];
    let mut mb = first.clone();
    mb.items = Vec::new();
    mb.beams = Vec::new();
    // Spaced by its own columns, every staff's, not the first staff's voices'.
    mb.cols = Vec::new();
    mb.poly = false;
    mb.staff_openings = all.iter().zip(spans).map(|(bars, r)| bars[r.start].opening()).collect();
    // A bar line is the system's, as LilyPond's is: the first staff's that
    // is not a plain one — a chord name's line has none to say.
    if let Some(kind) = all.iter().zip(spans).map(|(bars, r)| &bars[r.end - 1].bar).find(|b| b.as_str() != "|") {
        mb.bar = kind.clone();
    }
    let offs = block_offsets(all, spans);
    let mut length = first.length * first.span.unwrap_or(1);
    if spans.iter().any(|r| r.len() > 1) {
        // Bars that part: the column ends where the last of them does, the
        // first staff's last bar saying where a line may end.
        length = all.iter().zip(&offs).filter_map(|(bars, list)| list.last().map(|&(k, at)| at + bars[k].length * bars[k].span.unwrap_or(1))).max().unwrap_or(length);
        let last = &all[0][spans[0].end - 1];
        (mb.length, mb.span) = (length, None);
        (mb.brk, mb.no_break, mb.no_page_break) = (last.brk.clone(), last.no_break, last.no_page_break);
    }
    let mut starts: Vec<i64> = Vec::new();
    for (bars, list) in all.iter().zip(&offs) {
        for &(k, off) in list {
            for ev in &bars[k].items {
                if !starts.contains(&(off + ev.start)) {
                    starts.push(off + ev.start);
                }
            }
        }
    }
    starts.sort_unstable();
    for (ci, &at) in starts.iter().enumerate() {
        let upto = starts.get(ci + 1).copied().unwrap_or(length);
        let mut col = Ev { k: Kind::Col, start: at, ticks: upto - at, ..Ev::default() };
        let mut ideal: Option<f64> = None;
        for (s, bars) in all.iter().enumerate() {
            // Its members by their place among the staff's items in the
            // column, bar after bar.
            let mut flat = 0;
            for &(k, off) in &offs[s] {
                let items = &bars[k].items;
                let bar_end = off + bars[k].length * bars[k].span.unwrap_or(1);
                let mut own_left: Option<f64> = None;
                for (j, ev) in items.iter().enumerate() {
                    if off + ev.start != at {
                        continue;
                    }
                    col.members.push((s, flat + j));
                    let own = ev.ticks * ev.mm.unwrap_or(1);
                    let want = if own <= upto - at { ev.ideal } else { duration_space(upto - at, shortest) };
                    ideal = Some(ideal.map_or(want, |v| v.min(want)));
                    // A voice standing a head to the right ([`poly_cols`]) takes
                    // its room from where it stands, as a staff's own columns
                    // do: its flag ran into the rest after it (score #1071).
                    let shift = ev.shift.unwrap_or(0.0);
                    col.left = col.left.max(ev.left - shift);
                    own_left = Some(own_left.unwrap_or(0.0).max(ev.left - shift));
                    col.pre = col.pre.max(ev.pre);
                    // What follows it in its own voice: the list holds every
                    // voice's items, and the next one may be another's, at once.
                    let after = items[j + 1..].iter().find(|n| n.voice == ev.voice && n.start > ev.start).map_or(bar_end, |n| off + n.start);
                    if after == upto {
                        col.right = col.right.max(ev.right + shift);
                    }
                }
                // A bar line of this staff inside the column, before its note.
                if let Some(left) = own_left.filter(|_| off > 0 && off == at) {
                    let room = inner_bar_room(bars, k, left);
                    col.left = col.left.max(room + 0.2);
                    col.pre = col.pre.max(room);
                }
                flat += items.len();
            }
        }
        col.ideal = ideal.unwrap_or(0.0);
        mb.items.push(col);
    }
    mb
}

fn groups_width(groups: &[Group], count: usize) -> f64 {
    let mut widest: f64 = 0.0;
    for g in groups {
        if g.kind == GroupKind::None {
            continue;
        }
        widest = widest.max((g.depth + 1) as f64 * 1.6);
    }
    widest + if count > 1 { 0.3 } else { 0.0 }
}

fn spread(master: &[Bar], staves: &mut [Vec<Bar>], range: Range<usize>, blocks: &[Vec<Range<usize>>]) {
    for b in range.clone() {
        let mb = &master[b];
        let content0 = if mb.items.is_empty() { mb.x0 } else { mb.items[0].x - 1.2 - mb.items[0].left };
        for (bars, r) in staves.iter_mut().zip(&blocks[b]) {
            for k in r.clone() {
                let sb = &mut bars[k];
                if k == r.start {
                    sb.x0 = mb.x0;
                    // The piece's first bar shows its metre on every staff, as the
                    // room the shared bar keeps for it says.
                    sb.first = mb.first;
                    sb.open_repeat = mb.open_repeat.clone();
                    sb.open_repeat_x = mb.open_repeat_x;
                } else {
                    sb.first = false;
                }
                if k + 1 == r.end {
                    sb.x1 = mb.x1;
                    sb.bar_drawn = mb.bar_drawn.clone().or_else(|| (sb.bar != mb.bar).then(|| mb.bar.clone()));
                }
            }
        }
        for col in &mb.items {
            for &(s, flat) in &col.members {
                let (mut k, mut j) = (blocks[b][s].start, flat);
                while j >= staves[s][k].items.len() {
                    j -= staves[s][k].items.len();
                    k += 1;
                }
                let shift = staves[s][k].items[j].shift.unwrap_or(0.0);
                staves[s][k].items[j].x = col.x + shift;
            }
        }
        // A staff's bar lines inside the column (score #1029): each where
        // the room its next note keeps says, the note a bar's start from it.
        for (bars, r) in staves.iter_mut().zip(&blocks[b]) {
            for k in r.start + 1..r.end {
                let firsts = bars[k].items.iter().filter(|ev| ev.start == 0);
                let left = firsts.clone().map(|ev| ev.left - ev.shift.unwrap_or(0.0)).fold(0.0, f64::max);
                let Some(x) = firsts.map(|ev| ev.x - ev.shift.unwrap_or(0.0)).reduce(f64::min) else { continue };
                let x0 = x - inner_bar_room(bars, k, left) + barline_width(bars[k - 1].drawn());
                bars[k].x0 = x0;
                bars[k - 1].x1 = x0 - barline_width(bars[k - 1].drawn());
            }
        }
        for (bars, r) in staves.iter_mut().zip(&blocks[b]) {
            for k in r.clone() {
                let start = if k == r.start { content0 } else { bars[k].x0 + change_width_of(&bars[k].opening()) };
                let sb = &mut bars[k];
                let length = sb.length;
                if sb.items.len() == 1 && sb.items[0].k == Kind::Rest && !sb.items[0].spacer && (sb.items[0].full || (sb.items[0].ticks == length && sb.offset == 0)) {
                    let x1 = sb.x1;
                    let it = &mut sb.items[0];
                    it.x = (start + x1) / 2.0 - glyph(bar_rest(it).0).advance / 2.0;
                    it.whole_bar = true;
                    it.span0 = start;
                    it.span1 = x1;
                }
            }
        }
    }
    for (bars, (a, z)) in staves.iter_mut().zip(blocks[range.start].iter().zip(&blocks[range.end - 1])) {
        stems_beams(&mut bars[a.start..z.end]);
    }
}

fn engrave_many(parsed: &Parsed, width: f64, layout: &Layout, opts: &Opts) -> Result<Engraved, ScoreError> {
    let staves_src = &parsed.staves;
    // A line of chord names or figures that says no metre takes the one the
    // music starts in, and its pickup, as LilyPond's \time and \partial,
    // which are the whole score's.
    let opening: Vec<Ev> = staves_src
        .iter()
        .find(|stf| stf.kind == StaffKind::Notes)
        .map(|stf| stf.events.iter().take_while(|ev| !matches!(ev.k, Kind::Note | Kind::Rest)).filter(|ev| matches!(ev.k, Kind::Time | Kind::Partial)).cloned().collect())
        .unwrap_or_default();
    let mut all: Vec<Vec<Bar>> = Vec::new();
    let mut sources: Vec<std::borrow::Cow<'_, [Ev]>> = Vec::new();
    // A `\time` or a `\partial` written in one staff is the score's.
    let timed = crate::measure::score_timing(staves_src, parsed.paper.polymeter);
    for (stf, timed) in staves_src.iter().zip(timed) {
        if let Some(events) = timed {
            all.push(measures(&events)?);
            sources.push(events.into());
            continue;
        }
        let words = matches!(stf.kind, StaffKind::ChordNames | StaffKind::Figures | StaffKind::FretBoards);
        if words && !stf.events.iter().any(|ev| matches!(ev.k, Kind::Time | Kind::Partial)) && !opening.is_empty() {
            let events: Vec<Ev> = opening.iter().cloned().chain(stf.events.iter().cloned()).collect();
            all.push(measures(&events)?);
            sources.push(events.into());
            continue;
        }
        all.push(measures(&stf.events)?);
        sources.push(stf.events.as_slice().into());
    }
    for (stf, bars) in staves_src.iter().zip(all.iter_mut()) {
        if stf.kind == StaffKind::Rhythmic {
            rhythmic(bars);
        }
    }
    // Bars of rest gathered in one staff and not in another: gathered only
    // where every staff rests the same bars.
    if all.iter().any(|bars| bars.iter().any(|b| b.span.is_some())) {
        let gathered = |bars: &[Bar]| -> Vec<(i64, i64)> { bars.iter().filter_map(|b| b.span.map(|n| (b.tick0, n))).collect() };
        let mut keep = gathered(&all[0]);
        for bars in &all[1..] {
            let theirs = gathered(bars);
            keep.retain(|g| theirs.contains(g));
        }
        for (si, events) in sources.iter().enumerate() {
            if gathered(&all[si]).iter().any(|g| !keep.contains(g)) {
                all[si] = measures_keeping(events, Some(&keep))?;
            }
        }
    }
    first_title(&mut all[0], parsed);
    // The bars each column of the system gathers, staff by staff.
    let blocks = blocks_of(&all, parsed.paper.polymeter)?;
    let free = blocks.iter().any(|b| b.iter().any(|r| r.len() != 1));
    if free {
        // A bar line inside a column that the staff under it does not have.
        for spans in &blocks {
            let offs = block_offsets(&all, spans);
            for s in 0..all.len() {
                for &(k, _) in &offs[s] {
                    let end = offs[s].iter().find(|o| o.0 == k + 1).map(|o| o.1);
                    if let Some(end) = end {
                        all[s][k].lone = offs.get(s + 1).is_none_or(|under| !under.iter().any(|o| o.1 == end));
                    }
                }
            }
        }
    }
    if free {
        let crossing = all.iter().flatten().flat_map(|bar| bar.items.iter()).find(|ev| ev.k == Kind::Note && (ev.cross.is_some() || ev.span_stem));
        if let Some(ev) = crossing {
            return refuse("a note drawn on another staff is not drawn where the staves' bar lines do not line up (\\enablePolymeter)", ev.at);
        }
    }
    crate::look::renumber(&mut all);
    let mut plan = crate::cross::plan(&mut all, staves_src)?;
    for (si, bars) in all.iter_mut().enumerate() {
        lyrics_assign(bars, staves_src[si].lyrics.as_deref(), staves_src[si].lyrics_voice);
        for (k, verse) in staves_src[si].verses.iter().enumerate() {
            verse_assign(bars, Some(verse), staves_src[si].lyrics_voice, k + 1);
        }
        if beamed(staves_src[si].kind) {
            beams(bars)?;
        }
    }
    crate::cross::directions(&mut all, &mut plan);
    let sh = shortest(all.iter().flatten());
    for (si, bars) in all.iter_mut().enumerate() {
        columns(bars, sh, staves_src[si].kind, &staves_src[si].props.string_tunings);
    }
    let mut master: Vec<Bar> = blocks.iter().map(|spans| master_bar(&all, spans, sh)).collect();
    let deco = groups_width(&parsed.groups, staves_src.len());
    let e = em(0.0);
    let names: Vec<String> = staves_src.iter().map(|s| s.props.instrument_name.clone().unwrap_or_default()).chain(parsed.groups.iter().map(|g| g.name.clone())).collect();
    let shorts: Vec<String> = staves_src.iter().map(|s| s.props.short_instrument_name.clone().unwrap_or_default()).chain(parsed.groups.iter().map(|g| g.short.clone())).collect();
    // The names an instrument changed in the middle of its staff brings to
    // the systems after (score #1023): room for the widest.
    let later: Vec<String> = staves_src
        .iter()
        .flat_map(|s| [crate::look::INSTRUMENT_NAME, crate::look::SHORT_INSTRUMENT_NAME].into_iter().flat_map(|key| crate::look::changes(&s.events, key)))
        .filter(|c| c.0 > 0)
        .filter_map(|c| match c.1 {
            crate::look::Val::Sym(name) => Some(name),
            _ => None,
        })
        .collect();
    let shorts: Vec<String> = shorts.into_iter().chain(later).collect();
    let name_w = names.iter().map(|nm| if nm.is_empty() { 0.0 } else { text_width(nm, Weight::Regular, e) + 1.0 }).fold(0.0, f64::max);
    let short_w = shorts.iter().map(|nm| if nm.is_empty() { 0.0 } else { text_width(nm, Weight::Regular, e) + 1.0 }).fold(0.0, f64::max);
    let left = layout.left.unwrap_or(0.0);
    let indent = layout.indent.unwrap_or(0.0).max(deco + name_w - left);
    let rest = deco.max(deco + short_w - left).max(opts.short_indent);
    let mut lines = break_bars(&mut master, width, indent, rest, &tempo_marks(&all, &blocks), opts);
    place(&mut master, &mut lines, left, indent, rest);
    let mut systems: Vec<System> = Vec::new();
    let n_lines = lines.len();
    let scales: Vec<Option<f64>> = staves_src.iter().map(|stf| crate::look::staff_scale(&stf.events)).collect();
    for si in 0..n_lines {
        let range = lines[si].bars.clone();
        spread(&master, &mut all, range.clone(), &blocks);
        let line = &lines[si];
        // Each staff's own bars on the system: the same ones, unless its
        // bar lines part from the others' (`\enablePolymeter`, score #1029).
        let own: Vec<Range<usize>> = (0..all.len()).map(|s| blocks[range.start][s].start..blocks[range.end - 1][s].end).collect();
        let mut staff_lines: Vec<Line> = Vec::new();
        for (s, bars) in all.iter().enumerate() {
            let mut ss = Line {
                kind: staves_src[s].kind,
                bars: own[s].clone(),
                // Which staff, an ossia not counted: the first staff writes the
                // bar numbers, the endings and the marks; an ossia none of them.
                staff_index: Some(if staves_src[s].kind == StaffKind::Ossia { usize::MAX } else { staves_src[..s].iter().filter(|x| x.kind != StaffKind::Ossia).count() }),
                left: line.left,
                prefix: line.prefix,
                right: line.right,
                bar_end: line.bar_end,
                k: line.k,
                courtesy: line.courtesy,
                scale: scales[s],
                ..Line::default()
            };
            if s == 0 {
                (ss.title, ss.title_x) = (line.title.clone(), line.title_x);
            }
            if si + 1 < n_lines && line.courtesy > 0.0 {
                let next_first = blocks[lines[si + 1].bars.start][s].start;
                ss.courtesy_bar = Some(courtesy_of(&bars[next_first]));
            }
            staff_lines.push(ss);
        }
        let mut clef_w: f64 = 0.0;
        let mut key_w: f64 = 0.0;
        for (s, bars) in all.iter().enumerate() {
            let first = &bars[own[s].start];
            clef_w = clef_w.max(clef_advance(first.clef));
            key_w = key_w.max(if first.fifths == 0 { 0.0 } else { key_width(first.fifths) });
        }
        for ss in &mut staff_lines {
            ss.clef_w = Some(clef_w);
            ss.key_w = Some(key_w);
        }
        // Staves whose bar lines part keep each its own: none is left out.
        if !free {
            for (ss, gone) in staff_lines.iter_mut().zip(removed(staves_src, &all, &range, si == 0)) {
                ss.hidden = gone;
            }
            top_staff_moves(&mut all, &mut staff_lines, &range);
        }
        systems.push(System { lines: staff_lines, multi: true, left: line.left, right: line.right, first_line: si == 0 || master[range.start].fresh, ..System::default() });
    }
    for (s, bars) in all.iter_mut().enumerate() {
        let mut staff_lines: Vec<Line> = systems.iter().map(|o| o.lines[s].clone()).collect();
        curves(bars, &mut staff_lines);
        marks::marks(bars, &mut staff_lines, left + width);
        for (o, l) in systems.iter_mut().zip(staff_lines) {
            o.lines[s] = l;
        }
    }
    let inner: Vec<Vec<Spring>> = systems.iter_mut().map(|o| stack_staves(o, &all, &parsed.groups, staves_src)).collect();
    let head = header_lines(&parsed.header, width).lowered(opts.top_markup_drop());
    let stacked = stack(&mut systems, &all, layout, &head, opts, &inner, &Flow::of(parsed, width, left, layout));
    // The staves where the page put them: what joins them drawn there.
    for o in &mut systems {
        connect(o, &parsed.groups);
    }
    crate::cross::ink(&mut systems, &all, &plan);
    let mut bottom: f64 = 0.0;
    for o in &mut systems {
        let (top, page) = (o.top, o.page);
        let offsets = o.offsets.clone();
        for (s, ss) in o.lines.iter_mut().enumerate() {
            ss.top = top + offsets[s];
            ss.page = page;
        }
        bottom = bottom.max(o.bottom);
    }
    let mut eng = Engraved {
        staves: all,
        systems,
        height: bottom + 1.0,
        width,
        left,
        header: head,
        paper: layout.page_h,
        numbered: layout.page_h.is_some() && layout.top.is_some(),
        groups: parsed.groups.clone(),
        head_room: layout.head_room,
        ..Engraved::default()
    };
    stacked.into(&mut eng, layout);
    Ok(eng)
}

/// The name left of a staff on the system that starts `tick` into it
/// (score #1023): the instrument's name on the first system and on one a
/// new name starts, as LilyPond's, its short name on the others — each the
/// one in force there, an instrument changed since being the new one.
fn staff_name(stf: &crate::parse::Staff, tick: i64, first_line: bool) -> String {
    use crate::look::{changes, in_force, Val, INSTRUMENT_NAME, SHORT_INSTRUMENT_NAME};
    let word = |v: Option<&Val>, own: &Option<String>| match v {
        Some(Val::Sym(s)) => s.clone(),
        _ => own.clone().unwrap_or_default(),
    };
    let long = changes(&stf.events, INSTRUMENT_NAME);
    if first_line || long.iter().any(|c| c.0 == tick && tick > 0) {
        return word(in_force(&long, tick), &stf.props.instrument_name);
    }
    word(in_force(&changes(&stf.events, SHORT_INSTRUMENT_NAME), tick), &stf.props.short_instrument_name)
}

/// The staves of a system one under the other, each at its natural
/// distance from the one above; the springs between them (one a staff after
/// the first: from the staff before it), which the page squeezes or
/// stretches.
fn stack_staves(sys: &mut System, all: &[Vec<Bar>], groups: &[Group], staves: &[crate::parse::Staff]) -> Vec<Spring> {
    let reaches: Vec<(f64, f64)> = sys.lines.iter().enumerate().map(|(s, l)| line_reach(&all[s], l)).collect();
    // An ossia with nothing in this system takes no room.
    let idle = |s: usize| sys.lines[s].kind == StaffKind::Ossia && sys.lines[s].bars.clone().all(|b| all[s][b].items.iter().all(|ev| ev.spacer));
    // Nor does a staff removed from it (`\RemoveEmptyStaves`): the next one
    // goes under the last that is drawn.
    let hidden: Vec<bool> = sys.lines.iter().map(|l| l.hidden).collect();
    let gone = |s: usize| hidden[s];
    let words = |k: StaffKind| matches!(k, StaffKind::ChordNames | StaffKind::Figures | StaffKind::FretBoards);
    let mut springs: Vec<Spring> = Vec::with_capacity(reaches.len());
    let mut skies: Vec<Option<std::rc::Rc<Skyline>>> = vec![None; reaches.len()];
    let mut sky = |s: usize| -> std::rc::Rc<Skyline> { skies[s].get_or_insert_with(|| std::rc::Rc::new(skyline_of(all, sys, s))).clone() };
    // An ossia under its staff (`alignBelowContext`, score #1036): where it
    // has nothing, the staff after it is set from the staff before it.
    let under = |s: usize| sys.lines[s].kind == StaffKind::Ossia && staves.get(s).is_some_and(|stf| stf.props.below);
    let look_of = |p: usize| all[p].get(sys.lines[p].bars.start).and_then(|b| b.items.first()).map(|ev| ev.look.clone()).unwrap_or_default();
    for s in 1..reaches.len() {
        let p = (0..s).rev().find(|&k| !gone(k) && !(under(k) && idle(k)));
        let Some(p) = p.filter(|&p| !gone(s) && !idle(p) && !(under(s) && idle(s))) else {
            springs.push(Spring::rigid(0.0));
            continue;
        };
        // Chord names sit as close over their staff as their ink lets them,
        // an ossia closer than another staff; the others as their spacing
        // alists say (`staff-staff-spacing`).
        let names = words(sys.lines[p].kind) || words(sys.lines[s].kind);
        // From top line to top line: less by what a smaller staff above
        // takes less (score #407).
        let shrink = staff_height(sys.lines[p].kind) * (1.0 - sys.lines[p].scale.unwrap_or(1.0));
        let smaller = |spec: Spec| Spec { basic: spec.basic - shrink, min: spec.min - shrink, ..spec };
        let spec = if names {
            Spec::new(0.0, 0.0, 0.6, Some(0.0))
        } else if under(p) {
            // From an ossia under its staff to the next: as from that staff.
            let main = (0..p).rev().find(|&k| !gone(k)).unwrap_or(p);
            smaller(staff_spacing(&look_of(main), groups, main, s))
        } else if sys.lines[p].kind == StaffKind::Ossia || under(s) {
            smaller(Spec::new(7.0, 6.0, 1.0, Some(0.0)))
        } else {
            smaller(staff_spacing(&look_of(p), groups, p, s))
        };
        let boxed = reaches[p].1 + spec.padding - reaches[s].0;
        let need = if names { boxed } else { ink_need(&spec, boxed, || sky(p).clear_of(&sky(s))) };
        springs.push(spec.spring(need));
    }
    // A thorough bass written in its staff stands over it, in the room the
    // staff keeps from the one above: the two are no closer for it.
    for s in 1..reaches.len().saturating_sub(1) {
        let over = sys.lines[s].kind == StaffKind::Figures && staves.get(s).is_some_and(|stf| stf.props.above);
        let Some(p) = (0..s).rev().find(|&k| !gone(k) && !(under(k) && idle(k))).filter(|&p| over && !gone(s) && !gone(s + 1) && !words(sys.lines[p].kind)) else { continue };
        let shrink = staff_height(sys.lines[p].kind) * (1.0 - sys.lines[p].scale.unwrap_or(1.0));
        let spec = staff_spacing(&look_of(p), groups, p, s + 1);
        let want = (spec.basic - shrink).max(spec.min - shrink);
        let have = springs[s - 1].natural + springs[s].natural;
        if have < want {
            springs[s - 1].natural += want - have;
        }
    }
    let mut offsets = vec![0.0];
    for sp in &springs {
        offsets.push(offsets[offsets.len() - 1] + sp.natural);
    }
    let last = (0..offsets.len()).rev().find(|&s| !gone(s) && !(under(s) && idle(s))).unwrap_or(offsets.len() - 1);
    let high = (0..reaches.len()).filter(|&s| !idle(s) && !gone(s)).map(|s| offsets[s] + reaches[s].0).fold(f64::INFINITY, f64::min);
    sys.reach = Some((if high.is_finite() { high } else { reaches[0].0 }, offsets[last] + reaches[last].1));
    sys.names = staves.iter().enumerate().map(|(s, stf)| staff_name(stf, sys.lines.get(s).and_then(|l| all.get(s)?.get(l.bars.start)).map_or(0, |b| b.tick0), sys.first_line)).collect();
    sys.offsets = offsets;
    connect(sys, groups);
    springs
}

/// The bar lines a brace or a bracket draws down from each staff to the
/// next one drawn, at the staves' distances.
fn connect(sys: &mut System, groups: &[Group]) {
    let n = sys.lines.len();
    for s in 0..n {
        let next = (s + 1..n).find(|&t| !sys.lines[t].hidden);
        let through = |t: usize| groups.iter().any(|g| (g.kind == GroupKind::Brace || g.kind == GroupKind::Bracket) && g.first <= s && t <= g.last);
        // In the staff's own spaces: a smaller staff draws its bar lines down at its scale.
        let scale = sys.lines[s].scale.unwrap_or(1.0);
        let down = match next {
            Some(t) if !sys.lines[s].hidden && through(t) => (sys.offsets[t] - sys.offsets[s]) / scale - staff_height(sys.lines[s].kind),
            _ => 0.0,
        };
        sys.lines[s].connect_down = down;
    }
}

/// The spacing from staff `p` to the next staff drawn, `s`, as LilyPond's
/// `VerticalAxisGroup.staff-staff-spacing` works it out: inside a group
/// (a staff group, a piano or a choir staff), its `StaffGrouper`'s
/// `staff-staff-spacing`; from a group's last staff to a staff outside it,
/// its `staffgroup-staff-spacing`; between staves in no group,
/// `default-staff-staff-spacing` — what the staff's settings say over each
/// (`\override VerticalAxisGroup.staff-staff-spacing = #'((basic-distance . 12))`
/// over all of them).
fn staff_spacing(look: &crate::look::Look, groups: &[Group], p: usize, s: usize) -> Spec {
    let set = |spec: Spec, key: &str| -> Spec {
        let mut spec = match look.get(key) {
            Some(crate::look::Val::List(l)) => spec.over_list(l),
            _ => spec,
        };
        for (k, name) in crate::look::SPACING_KEYS.iter().enumerate() {
            if let Some(v) = look.num(&format!("{key}.{name}")) {
                let mut one = [f64::NAN; 4];
                one[k] = v;
                spec = spec.over_list(&one);
            }
        }
        spec
    };
    let inner = groups.iter().filter(|g| g.kind != GroupKind::None && g.first <= p && p <= g.last).max_by_key(|g| g.depth);
    let spec = match inner {
        Some(g) if s <= g.last => set(Spec::new(9.0, 7.0, 1.0, Some(5.0)), "StaffGrouper.staff-staff-spacing"),
        Some(_) => set(Spec::new(10.5, 8.0, 1.0, Some(9.0)), "StaffGrouper.staffgroup-staff-spacing"),
        None => set(Spec::new(9.0, 8.0, 1.0, None), "VerticalAxisGroup.default-staff-staff-spacing"),
    };
    set(spec, "VerticalAxisGroup.staff-staff-spacing")
}

/// When the system leaves out the staff that carries what stands over the
/// score — bar numbers, rehearsal marks, jumps, tempo marks, endings — the
/// topmost staff it draws carries them on that system: their bars' marks
/// and endings, and each tempo mark onto its note there, as LilyPond puts
/// them over the top staff drawn.
fn top_staff_moves(all: &mut [Vec<Bar>], lines: &mut [Line], range: &Range<usize>) {
    let Some(z) = lines.iter().position(|l| l.kind != StaffKind::Ossia) else { return };
    if !lines[z].hidden {
        return;
    }
    let Some(top) = (0..lines.len()).find(|&s| !lines[s].hidden && lines[s].kind != StaffKind::Ossia) else { return };
    for b in range.clone() {
        let from = all[z][b].clone();
        let to = &mut all[top][b];
        if to.marks.is_empty() {
            to.marks.clone_from(&from.marks);
        }
        if to.volta_in.is_none() && from.volta_in.is_some() {
            to.volta_in.clone_from(&from.volta_in);
            to.volta_first = from.volta_first;
            to.volta_last = from.volta_last;
            to.volta_closed = from.volta_closed;
        }
        for ev in from.items.iter().filter(|ev| ev.tempo.is_some()) {
            if let Some(there) = to.items.iter_mut().find(|t| t.start == ev.start && t.tempo.is_none()) {
                there.tempo.clone_from(&ev.tempo);
            }
        }
        // The score's bar number settings, where the staff drawn has none.
        if let (Some(look), Some(first)) = (from.items.first().map(|e| e.look.clone()), to.items.first_mut()) {
            if first.look.is_empty() {
                first.look = look;
            }
        }
    }
    let mut k = 0;
    for l in lines.iter_mut() {
        if l.kind == StaffKind::Ossia {
            continue;
        }
        if l.hidden {
            l.staff_index = Some(usize::MAX);
        } else {
            l.staff_index = Some(k);
            k += 1;
        }
    }
}

/// The staves a system leaves out (`\RemoveEmptyStaves`, LilyPond's
/// `VerticalAxisGroup.remove-empty`): a staff of notes whose bars on the
/// system hold rests and spacers only — never on the first system unless
/// `remove-first` (`\RemoveAllEmptyStaves`) says, and never every staff.
fn removed(staves: &[crate::parse::Staff], all: &[Vec<Bar>], range: &Range<usize>, first: bool) -> Vec<bool> {
    let mut out: Vec<bool> = staves
        .iter()
        .enumerate()
        .map(|(s, stf)| {
            if !matches!(stf.kind, StaffKind::Notes | StaffKind::Drums | StaffKind::Tab | StaffKind::TabStrings(_) | StaffKind::Rhythmic) {
                return false;
            }
            let look = stf.events.iter().find(|ev| !ev.look.is_empty()).map(|ev| ev.look.clone()).unwrap_or_default();
            if look.flag("VerticalAxisGroup.remove-empty") != Some(true) || (first && look.flag("VerticalAxisGroup.remove-first") != Some(true)) {
                return false;
            }
            range.clone().all(|b| all[s][b].items.iter().all(|ev| ev.k != Kind::Note))
        })
        .collect();
    let kept = staves.iter().enumerate().any(|(s, stf)| !out[s] && matches!(stf.kind, StaffKind::Notes | StaffKind::Drums | StaffKind::Tab | StaffKind::TabStrings(_) | StaffKind::Rhythmic));
    if !kept {
        out = vec![false; staves.len()];
    }
    out
}

/// The tempo marks for a test's eyes: unused otherwise.
#[allow(dead_code)]
pub(crate) fn tempo_of(ev: &Ev) -> Option<&Tempo> {
    ev.tempo.as_ref()
}
