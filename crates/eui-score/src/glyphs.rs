//! The outlines the engraver draws with, read once from `data/`.
//!
//! `smufl.json` is Emmentaler — LilyPond's music font — keyed by SMuFL's
//! glyph names, in staff spaces, y down (packed by `build.rs`); `letters-schola.bin` is TeX Gyre
//! Schola, the face LilyPond sets its text in, in thousandths of an em — the
//! very numbers the Soli engraver (`eui_builders_score.sl`) reads, so the two
//! draw the same thing to the hundredth of a pixel. Written by `xtask smufl`
//! and `xtask letters-bin` from the fonts.
//!
//! A score may set its words in another family (score #1028): TeX Gyre
//! Pagella or TeX Gyre Termes, chosen as LilyPond chooses its roman font
//! (`\paper { property-defaults.fonts.serif = "TeX Gyre Pagella" }`). Each
//! family is read the first time a score asks for it; [`letters`] answers
//! the family of the score being engraved or drawn ([`with_family`]).

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

/// A music glyph: its fill commands (03 §1.1 kind 5, without the kind and
/// the colour), its advance, its box `[x0, y0, x1, y1]` and its stem anchors.
#[derive(Debug, Clone, Default)]
pub struct Glyph {
    /// Canvas fill commands in staff spaces.
    pub fill: Vec<f64>,
    /// How far the next glyph starts.
    pub advance: f64,
    /// `[x0, y0, x1, y1]`, y down.
    pub bbox: [f64; 4],
    /// Named points, `stemUpSE` and its kin.
    pub anchors: HashMap<String, [f64; 2]>,
}

/// A letter: its advance and outline, in thousandths of an em.
#[derive(Debug, Clone, Default)]
pub struct Letter {
    /// The advance.
    pub a: f64,
    /// The fill commands.
    pub f: Vec<f64>,
}

/// The three faces a score prints in.
#[derive(Debug, Default)]
pub struct Letters {
    /// Titles, words, numbers.
    pub regular: HashMap<char, Letter>,
    /// Titles and tempo marks.
    pub bold: HashMap<char, Letter>,
    /// Tuplet numbers.
    pub italic: HashMap<char, Letter>,
}

/// A text weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weight {
    /// Regular.
    Regular,
    /// Bold.
    Bold,
    /// Italic.
    Italic,
}

impl Letters {
    /// The face of a weight.
    pub fn face(&self, weight: Weight) -> &HashMap<char, Letter> {
        match weight {
            Weight::Regular => &self.regular,
            Weight::Bold => &self.bold,
            Weight::Italic => &self.italic,
        }
    }
}

/// The music glyphs, from the table `build.rs` packs `data/smufl.json` into.
fn read_glyphs() -> HashMap<String, Glyph> {
    let bytes: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/smufl.bin"));
    let mut table = Table { bytes, at: 0 };
    let mut out = HashMap::new();
    let count = table.number().unwrap_or(0);
    for _ in 0..count {
        let Some((name, g)) = table.glyph() else { break };
        out.insert(name, g);
    }
    out
}

/// A family of letters the words of a score are set in (score #1028): TeX
/// Gyre Schola, LilyPond's, unless the score asks for another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Family {
    /// TeX Gyre Schola (New Century Schoolbook): LilyPond's text font.
    #[default]
    Schola,
    /// TeX Gyre Pagella (Palatino).
    Pagella,
    /// TeX Gyre Termes (Times).
    Termes,
}

impl Family {
    /// Every family, the default first.
    pub const ALL: [Family; 3] = [Family::Schola, Family::Pagella, Family::Termes];

    /// The family's name, as a source writes it.
    pub fn name(self) -> &'static str {
        match self {
            Family::Schola => "TeX Gyre Schola",
            Family::Pagella => "TeX Gyre Pagella",
            Family::Termes => "TeX Gyre Termes",
        }
    }

    /// The PostScript name of its face of `weight`: what a PDF calls it.
    pub fn face_name(self, weight: Weight) -> String {
        let family = self.name().replace(' ', "");
        let face = match weight {
            Weight::Regular => "Regular",
            Weight::Bold => "Bold",
            Weight::Italic => "Italic",
        };
        format!("{family}-{face}")
    }

    /// The family a font's name means, whatever its case, spaces and
    /// hyphens: its own name, the font it was made after (Palatino, Times,
    /// Century Schoolbook) and that font's other free versions (URW's,
    /// Ghostscript's). None for a font the engraver has not got.
    pub fn named(name: &str) -> Option<Family> {
        let key: String = name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        // A Pango description's size or face after the name: "TeX Gyre Pagella, 12".
        let key = key.trim_end_matches(|c: char| c.is_ascii_digit());
        match key {
            "texgyreschola" | "schola" | "centuryschoolbook" | "centuryschoolbookl" | "newcenturyschoolbook" | "c059" | "serif" | "roman" => Some(Family::Schola),
            "texgyrepagella" | "pagella" | "palatino" | "palatinolinotype" | "urwpalladiol" | "palladio" | "p052" | "bookantiqua" => Some(Family::Pagella),
            "texgyretermes" | "termes" | "times" | "timesnewroman" | "timesroman" | "nimbusroman" | "nimbusromanno9l" | "liberationserif" => Some(Family::Termes),
            _ => None,
        }
    }

    fn table(self) -> &'static [u8] {
        match self {
            Family::Schola => include_bytes!("../data/letters-schola.bin"),
            Family::Pagella => include_bytes!("../data/letters-pagella.bin"),
            Family::Termes => include_bytes!("../data/letters-termes.bin"),
        }
    }
}

/// The letters' tables (`data/letters-*.bin`, written by `xtask
/// letters-bin`): "EUIL", then each face — regular, bold, italic — as its
/// count of letters and each letter: its character, its divisor (1 for
/// whole thousandths of an em, 10 for tenths), its advance, its count of
/// commands and the commands, then each point as the step from the one
/// before. Every number but the divisor and the commands is zigzag, seven
/// bits a byte. The numbers are those `letters.json` carried, to the bit.
fn read_faces(bytes: &[u8]) -> Vec<HashMap<char, Letter>> {
    let mut faces = Vec::new();
    if bytes.get(..4) != Some(b"EUIL".as_slice()) {
        return faces;
    }
    let mut table = Table { bytes, at: 4 };
    while let Some(face) = table.face() {
        faces.push(face);
    }
    faces
}

/// A letters' table being read.
struct Table<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Table<'_> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    /// A zigzag number, seven bits a byte.
    fn number(&mut self) -> Option<i64> {
        let (mut n, mut shift) = (0u64, 0);
        loop {
            let byte = self.byte()?;
            n |= u64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 || shift > 63 {
                break;
            }
        }
        Some((n >> 1) as i64 ^ -((n & 1) as i64))
    }

    /// Text up to a zero byte.
    fn name(&mut self) -> Option<String> {
        let len = self.bytes.get(self.at..)?.iter().position(|b| *b == 0)?;
        let name = std::str::from_utf8(&self.bytes[self.at..self.at + len]).ok()?.to_string();
        self.at += len + 1;
        Some(name)
    }

    /// A number of thousandths, as the number.
    fn milli(&mut self) -> Option<f64> {
        Some(self.number()? as f64 / 1000.0)
    }

    /// A music glyph and its name (`build.rs` says how it is packed).
    fn glyph(&mut self) -> Option<(String, Glyph)> {
        let name = self.name()?;
        let advance = self.milli()?;
        let mut bbox = [0.0; 4];
        let n = self.number()?;
        for k in 0..n {
            let v = self.milli()?;
            if let Some(slot) = usize::try_from(k).ok().and_then(|k| bbox.get_mut(k)) {
                *slot = v;
            }
        }
        let mut anchors = HashMap::new();
        for _ in 0..self.number()? {
            let key = self.name()?;
            anchors.insert(key, [self.milli()?, self.milli()?]);
        }
        let n = usize::try_from(self.number()?).ok()?;
        let cmds = self.bytes.get(self.at..self.at + n)?.to_vec();
        self.at += n;
        let mut fill = Vec::with_capacity(n * 7);
        let (mut x, mut y) = (0i64, 0i64);
        for c in cmds {
            fill.push(f64::from(c));
            for _ in 0..crate::text::args_of(f64::from(c)) / 2 {
                x += self.number()?;
                y += self.number()?;
                fill.push(x as f64 / 1000.0);
                fill.push(y as f64 / 1000.0);
            }
        }
        Some((name, Glyph { fill, advance, bbox, anchors }))
    }

    /// A face, or None at the table's end.
    fn face(&mut self) -> Option<HashMap<char, Letter>> {
        let count = self.number()?;
        let mut out = HashMap::new();
        for _ in 0..count {
            let ch = char::from_u32(u32::try_from(self.number()?).ok()?)?;
            let div = f64::from(self.byte()?);
            let a = self.number()? as f64 / div;
            let n = usize::try_from(self.number()?).ok()?;
            let cmds = self.bytes.get(self.at..self.at + n)?.to_vec();
            self.at += n;
            let mut f = Vec::with_capacity(n * 7);
            let (mut x, mut y) = (0i64, 0i64);
            for c in cmds {
                f.push(f64::from(c));
                for _ in 0..crate::text::args_of(f64::from(c)) / 2 {
                    x += self.number()?;
                    y += self.number()?;
                    f.push(x as f64 / div);
                    f.push(y as f64 / div);
                }
            }
            out.insert(ch, Letter { a, f });
        }
        Some(out)
    }
}

fn read_letters(family: Family) -> Letters {
    let mut faces = read_faces(family.table()).into_iter();
    let mut letters = Letters { regular: faces.next().unwrap_or_default(), bold: faces.next().unwrap_or_default(), italic: faces.next().unwrap_or_default() };
    // The accidentals, Emmentaler's own scaled to the words (a staff space
    // to 0.29 em), the flat on the baseline, the sharp and the natural
    // round the x-height: "Clarinet in B♭" in every family.
    let accidentals = read_faces(include_bytes!("../data/accidentals.bin")).into_iter().next().unwrap_or_default();
    for face in [&mut letters.regular, &mut letters.bold, &mut letters.italic] {
        for (ch, l) in &accidentals {
            face.entry(*ch).or_insert_with(|| l.clone());
        }
        if let Some(sign) = face.get(&'c').filter(|_| !face.contains_key(&'©')).map(copyright_sign) {
            face.insert('©', sign);
        }
        accented(face);
    }
    letters
}

/// The accented letters TeX Gyre Schola's outlines here lack (score #1037:
/// a tune's title lost its ò): each made of a letter's body and the accent of
/// one the face has — ò of o and à's grave — or, where the face has no such
/// accent, the bare letter; a long s is an s. A word keeps all its letters.
fn accented(face: &mut HashMap<char, Letter>) {
    // (the letter, its body's letter, the letter whose accent it takes)
    const MADE: [(char, char, char); 26] = [
        ('ì', 'î', 'à'),
        ('ò', 'o', 'à'),
        ('á', 'a', 'é'),
        ('í', 'î', 'é'),
        ('ó', 'o', 'é'),
        ('ú', 'u', 'é'),
        ('ý', 'y', 'é'),
        ('Ì', 'I', 'À'),
        ('Ò', 'O', 'À'),
        ('Á', 'A', 'É'),
        ('Í', 'I', 'É'),
        ('Ó', 'O', 'É'),
        ('Ú', 'U', 'É'),
        ('Ý', 'Y', 'É'),
        ('ñ', 'n', ' '),
        ('Ñ', 'N', ' '),
        ('ã', 'a', ' '),
        ('õ', 'o', ' '),
        ('å', 'a', ' '),
        ('Å', 'A', ' '),
        ('š', 's', ' '),
        ('č', 'c', ' '),
        ('ž', 'z', ' '),
        ('ě', 'e', ' '),
        ('ř', 'r', ' '),
        ('ſ', 's', ' '),
    ];
    // A letter's outlines above `line` (its accent) and the others (its body).
    let split = |l: &Letter, line: f64| -> (Vec<f64>, Vec<f64>) {
        let (mut over, mut body) = (Vec::new(), Vec::new());
        let mut i = 0;
        while i < l.f.len() {
            let mut j = i;
            let mut low = f64::MIN;
            loop {
                let args = crate::text::args_of(l.f.get(j).copied().unwrap_or(4.0));
                for k in (1..args).step_by(2) {
                    low = low.max(l.f.get(j + 1 + k).copied().unwrap_or(0.0));
                }
                j += 1 + args;
                if j >= l.f.len() || l.f.get(j).copied().unwrap_or(0.0) == 0.0 {
                    break;
                }
            }
            if low < line { &mut over } else { &mut body }.extend_from_slice(&l.f[i..j]);
            i = j;
        }
        (over, body)
    };
    let top = |face: &HashMap<char, Letter>, ch: char| -> f64 {
        let Some(l) = face.get(&ch) else { return 0.0 };
        let mut high: f64 = 0.0;
        let mut i = 0;
        while i < l.f.len() {
            let args = crate::text::args_of(l.f[i]);
            for k in (1..args).step_by(2) {
                high = high.min(l.f.get(i + 1 + k).copied().unwrap_or(0.0));
            }
            i += 1 + args;
        }
        high
    };
    for (ch, base, from) in MADE {
        if face.contains_key(&ch) {
            continue;
        }
        // Over the small letters' height, or the capitals'.
        let line = if ch.is_uppercase() { top(face, 'X') } else { top(face, 'x') } - 15.0;
        let Some(body_of) = face.get(&base) else { continue };
        let (_, mut f) = split(body_of, line);
        let a = body_of.a;
        if let (Some(src), Some(plain)) = (face.get(&from).filter(|_| from != ' '), face.get(&from_base(from))) {
            let (accent, _) = split(src, line);
            let dx = (a - plain.a) / 2.0;
            let mut i = 0;
            while i < accent.len() {
                let args = crate::text::args_of(accent[i]);
                f.push(accent[i]);
                for k in 0..args {
                    f.push(accent.get(i + 1 + k).copied().unwrap_or(0.0) + if k % 2 == 0 { dx } else { 0.0 });
                }
                i += 1 + args;
            }
        }
        face.insert(ch, Letter { a, f });
    }
}

/// The plain letter under an accented one the face has: à's a, É's E.
fn from_base(ch: char) -> char {
    match ch {
        'à' => 'a',
        'é' => 'e',
        'À' => 'A',
        'É' => 'E',
        other => other,
    }
}

/// A circle at (`cx`, `cy`) of radius `r`, one way round (`turn` 1) or the
/// other (-1), as fill commands.
fn circle(cx: f64, cy: f64, r: f64, turn: f64) -> Vec<f64> {
    let k = 0.552_284_749_830_793_4 * r;
    let (ry, ky) = (r * turn, k * turn);
    vec![
        0.0,
        cx + r,
        cy,
        3.0,
        cx + r,
        cy + ky,
        cx + k,
        cy + ry,
        cx,
        cy + ry,
        3.0,
        cx - k,
        cy + ry,
        cx - r,
        cy + ky,
        cx - r,
        cy,
        3.0,
        cx - r,
        cy - ky,
        cx - k,
        cy - ry,
        cx,
        cy - ry,
        3.0,
        cx + k,
        cy - ry,
        cx + r,
        cy - ky,
        cx + r,
        cy,
        4.0,
    ]
}

/// The copyright sign, which TeX Gyre Schola's outlines here lack: the
/// face's `c`, smaller, in a ring as tall as a capital — what a header's
/// `copyright = "© 2026 …"` begins with.
fn copyright_sign(c: &Letter) -> Letter {
    let (cx, cy, outer, inner) = (410.0, -350.0, 380.0, 332.0);
    let mut f = circle(cx, cy, outer, 1.0);
    f.extend(circle(cx, cy, inner, -1.0));
    // The `c`'s box, to centre it in the ring.
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    let mut i = 0;
    while i < c.f.len() {
        let args = crate::text::args_of(c.f[i]);
        for j in (0..args).step_by(2) {
            let (x, y) = (c.f.get(i + 1 + j).copied().unwrap_or(0.0), c.f.get(i + 2 + j).copied().unwrap_or(0.0));
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        }
        i += 1 + args;
    }
    let k = 0.62;
    let (dx, dy) = (cx - (x0 + x1) / 2.0 * k, cy - (y0 + y1) / 2.0 * k);
    let mut i = 0;
    while i < c.f.len() {
        let args = crate::text::args_of(c.f[i]);
        f.push(c.f[i]);
        for j in 0..args {
            let v = c.f.get(i + 1 + j).copied().unwrap_or(0.0);
            f.push(v * k + if j % 2 == 0 { dx } else { dy });
        }
        i += 1 + args;
    }
    Letter { a: 2.0 * cx, f }
}

/// Every music glyph, by its SMuFL name.
pub fn glyphs() -> &'static HashMap<String, Glyph> {
    static GLYPHS: OnceLock<HashMap<String, Glyph>> = OnceLock::new();
    GLYPHS.get_or_init(read_glyphs)
}

/// One glyph; an empty one for a name the font has not got, which draws
/// nothing rather than stopping the page.
pub fn glyph(name: &str) -> &'static Glyph {
    static EMPTY: OnceLock<Glyph> = OnceLock::new();
    glyphs().get(name).unwrap_or_else(|| EMPTY.get_or_init(Glyph::default))
}

thread_local! {
    /// The family of the score being engraved or drawn.
    static FAMILY: Cell<Family> = const { Cell::new(Family::Schola) };
}

/// `f`'s answer, the words it sets in `family`: the family it was in before
/// is the one after, whatever `f` does.
pub fn with_family<T>(family: Family, f: impl FnOnce() -> T) -> T {
    struct Restore(Family);
    impl Drop for Restore {
        fn drop(&mut self) {
            FAMILY.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(FAMILY.with(|c| c.replace(family)));
    f()
}

/// The family the words are being set in.
pub fn family() -> Family {
    FAMILY.with(Cell::get)
}

/// The letters of the family the words are being set in ([`with_family`]).
pub fn letters() -> &'static Letters {
    letters_of(family())
}

/// A family's letters, read the first time they are asked for.
pub fn letters_of(family: Family) -> &'static Letters {
    static LETTERS: [OnceLock<Letters>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let k = Family::ALL.iter().position(|f| *f == family).unwrap_or(0);
    LETTERS[k].get_or_init(|| read_letters(family))
}
