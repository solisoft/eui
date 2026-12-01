//! The pages as a PDF (`eui_builders_score.sl`, "PDF"): the paths the
//! screen draws, as vector paths at five points a staff space — LilyPond's
//! 20-point staff — so nothing is scaled, and on every page a footer in
//! grey: the title, and the page's number out of how many, or the footer
//! and the header `\paper` asks for; the copyright at the foot of the first
//! page. ASCII from end to end.
//!
//! The glyphs — the music's and the words' letters — are set in fonts the
//! file carries (score #1028): Type 3 fonts made of the very outlines the
//! screen draws, each with the glyphs the score uses and no other, so a page
//! looks the same in any reader with no font installed, and is smaller than
//! the outlines drawn one by one. The words are text in them: a reader
//! selects, copies and searches the title, the lyrics and the marks, a
//! ToUnicode map saying which character each letter is; the music's glyphs
//! are marked as no text at all (an empty `/ActualText`). The fonts carry
//! names of their own — `EUIMusic`, `EUISchola-Regular`… — as Emmentaler's
//! licence reserves its name and the GUST Font License asks of a modified
//! TeX Gyre font. ASCII from end to end.

use std::collections::HashMap;

use crate::draw::{cut_to, foot_paths, in_grey, print_paths, said, typeset, words_paths, GlyphKey, Path, Placed, Said};
use crate::engrave::Engraved;
use crate::glyphs::{glyph, letters, Family, Weight};
use crate::parse::{PageCond, PageLine, PagePart, PaperSpec};
use crate::text::{em, text_width};
use crate::Paper;

/// What a page's headers and footers are made from.
pub(crate) struct Pages<'a> {
    /// The header's fields.
    pub header: &'a HashMap<String, String>,
    /// What `\paper` says of the headers and footers.
    pub spec: &'a PaperSpec,
    /// What each book part after the first says of its own
    /// (`Parsed::part_papers`).
    pub parts: &'a [PaperSpec],
    /// The glyphs set in fonts and the words as text; false: everything
    /// drawn as outlines, byte for byte what the Soli engraver writes.
    pub text: bool,
}

/// The file, from an engraving laid out on `paper` (`Paper::layout`).
pub(crate) fn pdf(eng: &Engraved, title: &str, paper: &Paper, pages: &Pages) -> String {
    let sp = paper.pt;
    let page_w = paper.w * sp;
    let page_h = paper.h * sp;
    let count = eng.pages.len();
    // Each page's drawing, the words on it and the glyphs set on it.
    let mut drawn: Vec<(String, Vec<Said>, Vec<Placed>)> = Vec::new();
    for pg in &eng.pages {
        let k = pg.index;
        let page_of = || page_ink(eng, sp, k, count, title, paper, pages);
        let (((ink, grey), words), placed) = if pages.text { typeset(|| said(page_of)) } else { (said(page_of), Vec::new()) };
        let data = format!("0 g\n{}\n0.4 g\n{}", page(&ink, page_h), page(&grey, page_h));
        drawn.push((data, if pages.text { words } else { Vec::new() }, placed));
    }
    let mut fonts = Fonts::new(crate::glyphs::family());
    let layers: Vec<String> = drawn.iter().map(|(_, words, placed)| fonts.layer(words, placed, page_h)).collect();
    let mut bodies: Vec<String> = Vec::new();
    bodies.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    let kids: Vec<String> = (0..count).map(|k| format!("{} 0 R", 4 + 2 * k)).collect();
    bodies.push(format!("<< /Type /Pages /Kids [{}] /Count {count} >>", kids.join(" ")));
    bodies.push(format!("<< /Title {} /Producer (EUI score) >>", text(title)));
    // The fonts' objects come after the pages'.
    let first_font = 4 + 2 * count;
    let resources = fonts.resources(first_font);
    for (k, ((data, _, _), layer)) in drawn.iter().zip(&layers).enumerate() {
        let data = if layer.is_empty() { data.clone() } else { format!("{data}\n{layer}") };
        bodies.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Contents {} 0 R /Resources {resources} >>", num(page_w), num(page_h), 5 + 2 * k));
        bodies.push(format!("<< /Length {} >>\nstream\n{data}\nendstream", data.len()));
    }
    bodies.extend(fonts.objects(first_font));
    // Marked content (the music's empty /ActualText) and Type 3 fonts with
    // descriptors are PDF 1.5's.
    let mut out = String::from(if fonts.fonts.is_empty() { "%PDF-1.4\n" } else { "%PDF-1.5\n" });
    let mut offsets = Vec::new();
    for (k, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", k + 1));
    }
    let at = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1));
    for off in offsets {
        out.push_str(&format!("{off:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{at}\n%%EOF\n", bodies.len() + 1));
    out
}

/// Page `k`'s paths in black — its titles, its music, the copyright — and in
/// grey: its header and its footer.
fn page_ink(eng: &Engraved, sp: f64, k: usize, count: usize, title: &str, paper: &Paper, pages: &Pages) -> (Vec<Path>, Vec<Path>) {
    let mut ink = print_paths(eng, sp, k);
    let mut grey = Vec::new();
    // The page's book part's own `\paper`, where it has one (score #1025):
    // its headers and footers, its top margin, its page numbers — counted
    // from its first page where it says its own `first-page-number`.
    let part = eng.pages.get(k).map_or(0, |p| p.part);
    let own = part.checked_sub(1).and_then(|p| pages.parts.get(p));
    let spec = own.unwrap_or(pages.spec);
    let paper = &match own {
        Some(own) => Paper { pt: paper.pt, ..Paper::of(&PaperSpec { staff_size: pages.spec.staff_size, size: pages.spec.size.clone(), ..own.clone() }) },
        None => *paper,
    };
    let e = em(-2.0);
    let foot_y = paper.h - paper.foot();
    let mut at = page_at(eng, spec, k, count);
    if let Some(first) = own.and_then(|o| o.first_page_number).filter(|n| Some(*n) != pages.spec.first_page_number) {
        let start = eng.pages.iter().position(|p| p.part == part).unwrap_or(k);
        at.number = first + (k - start) as i64;
    }
    // Odd or even by the number the page carries, as LilyPond tells them:
    // after `first-page-number = 2` the first page is an even one.
    let odd = at.number.rem_euclid(2) == 1;
    let say = |parts: &[PagePart]| words_of(parts, pages.header, title, &at);
    let footer = if odd { spec.odd_footer.as_ref() } else { spec.even_footer.as_ref().or(spec.odd_footer.as_ref()) };
    match footer {
        Some(line) => grey.extend(in_grey(|| line_paths(eng, sp, line, foot_y, e, &say))),
        None => grey.extend(in_grey(|| foot_paths(eng, sp, k, count, title, foot_y))),
    }
    let header = if odd { spec.odd_header.as_ref() } else { spec.even_header.as_ref().or(spec.odd_header.as_ref()) };
    if let Some(line) = header {
        // Under the top margin, where a screen's pages carry their number.
        let y = paper.top - paper.head_room + 0.72 * e;
        grey.extend(in_grey(|| line_paths(eng, sp, line, y, e, &say)));
    }
    // The copyright at the foot of the first page, over the footer, centred
    // (LilyPond's `oddFooterMarkup` on its first page) — unless the footer
    // already says it.
    let copyright = pages.header.get("copyright").map_or("", |c| c.trim());
    let in_footer = footer.is_some_and(|line| [&line.left, &line.centre, &line.right].iter().any(|parts| names_field(parts, "copyright")));
    if k == 0 && !copyright.is_empty() && !in_footer {
        let words = cut_to(copyright, eng.width, e);
        let w = text_width(&words, Weight::Regular, e);
        ink.extend(words_paths(sp, &words, eng.left + (eng.width - w) / 2.0, foot_y - 1.1 * e, e));
    }
    (ink, grey)
}

/// Whether `parts` name the header's field `name`.
fn names_field(parts: &[PagePart], name: &str) -> bool {
    parts.iter().any(|p| match p {
        PagePart::Field(f) => f == name,
        PagePart::Only(_, inner) => names_field(inner, name),
        _ => false,
    })
}

/// A page as its header sees it (score #1025).
pub(crate) struct PageAt {
    /// From 0.
    k: usize,
    /// How many the score has.
    count: usize,
    /// Its number: `first-page-number` and the pages before.
    number: i64,
    /// A book part starts on it.
    part_first: bool,
    /// A book part ends on it.
    part_last: bool,
    /// Its number is printed: `print-page-number`, and on a part's first
    /// page `print-first-page-number`.
    shown: bool,
    /// `print-page-number`.
    printed: bool,
}

/// Page `k` of `count` of `eng`, with what its book part's `\paper` says
/// (`spec`): its number, and whether a book part starts or ends on it.
pub(crate) fn page_at(eng: &Engraved, spec: &PaperSpec, k: usize, count: usize) -> PageAt {
    let opens = |k: usize| k == 0 || eng.pages.get(k).is_some_and(|p| p.part_first);
    let part_first = opens(k);
    let printed = spec.print_page_number.unwrap_or(true);
    PageAt {
        k,
        count,
        number: spec.first_page_number.unwrap_or(1) + k as i64,
        part_first,
        part_last: k + 1 >= count || opens(k + 1),
        shown: printed && (!part_first || spec.print_first_page_number.unwrap_or(false)),
        printed,
    }
}

/// What `parts` say on a page: a field of the header (the title the PDF is
/// given where the header has none), the page's number, the words.
pub(crate) fn words_of(parts: &[PagePart], header: &HashMap<String, String>, title: &str, at: &PageAt) -> String {
    let (k, count) = (at.k, at.count);
    let mut out = String::new();
    for p in parts {
        match p {
            PagePart::Text(t) => out.push_str(t),
            PagePart::Field(f) => match header.get(f) {
                Some(v) => out.push_str(v),
                None if f == "title" => out.push_str(title),
                None => {}
            },
            PagePart::Page => out.push_str(&at.number.to_string()),
            PagePart::Only(cond, inner) => {
                let on = match cond {
                    PageCond::First => k == 0,
                    PageCond::NotFirst => k > 0,
                    PageCond::Last => k + 1 == count,
                    PageCond::NotLast => k + 1 < count,
                    PageCond::PartFirst => at.part_first,
                    PageCond::NotPartFirst => !at.part_first,
                    PageCond::PartLast => at.part_last,
                    PageCond::NotPartLast => !at.part_last,
                    PageCond::NumberShown => at.shown,
                    PageCond::NumberHidden => !at.shown,
                    PageCond::NumberPrinted => at.printed,
                    PageCond::Single => count == 1,
                    PageCond::NotSingle => count > 1,
                };
                if on {
                    out.push_str(&words_of(inner, header, title, at));
                }
            }
        }
    }
    out
}

/// A header's or a footer's line on the baseline `y`: its left words at the
/// staves' left, its middle ones centred, its right ones ending where the
/// staves end.
fn line_paths(eng: &Engraved, sp: f64, line: &PageLine, y: f64, e: f64, say: &dyn Fn(&[PagePart]) -> String) -> Vec<Path> {
    let mut paths = Vec::new();
    let left = say(&line.left);
    let centre = say(&line.centre);
    let right = say(&line.right);
    let (left, centre, right) = (left.trim(), centre.trim(), right.trim());
    if !left.is_empty() {
        paths.extend(words_paths(sp, left, eng.left, y, e));
    }
    if !centre.is_empty() {
        let w = text_width(centre, Weight::Regular, e);
        paths.extend(words_paths(sp, centre, eng.left + (eng.width - w) / 2.0, y, e));
    }
    if !right.is_empty() {
        let w = text_width(right, Weight::Regular, e);
        paths.extend(words_paths(sp, right, eng.left + eng.width - w, y, e));
    }
    paths
}

/// What a Type 3 font of the file holds: the music's glyphs, or one face's
/// letters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Music,
    Text(Weight),
}

/// A Type 3 font of the file: its glyphs, the first coded 1, at most 255.
struct Type3 {
    kind: Kind,
    keys: Vec<GlyphKey>,
}

/// The fonts a PDF sets its glyphs in (score #1028): the music's glyphs in
/// one, each face's letters in one — another after each 255 glyphs.
struct Fonts {
    family: Family,
    fonts: Vec<Type3>,
    codes: HashMap<GlyphKey, (usize, u8)>,
}

/// A thousand glyph units a staff space or an em: the fonts' matrix. The
/// glyphs are written y up, as a font's are, so that a reader measures
/// their words as any others.
const FONT_MATRIX: &str = "[0.001 0 0 0.001 0 0]";

impl Fonts {
    fn new(family: Family) -> Self {
        Fonts { family, fonts: Vec::new(), codes: HashMap::new() }
    }

    /// The font and the code of `key`, given one the first time.
    fn code(&mut self, key: GlyphKey) -> (usize, u8) {
        if let Some(c) = self.codes.get(&key) {
            return *c;
        }
        let kind = match key {
            GlyphKey::Music(_) => Kind::Music,
            GlyphKey::Letter(w, _) => Kind::Text(w),
        };
        let open = self.fonts.iter().rposition(|f| f.kind == kind && f.keys.len() < 255);
        let at = open.unwrap_or_else(|| {
            self.fonts.push(Type3 { kind, keys: Vec::new() });
            self.fonts.len() - 1
        });
        self.fonts[at].keys.push(key);
        let c = (at, self.fonts[at].keys.len() as u8);
        self.codes.insert(key, c);
        c
    }

    /// The width of `key` in glyph units: a letter's advance (a quarter em
    /// for one the face has not got), a music glyph's.
    fn width(key: GlyphKey) -> f64 {
        match key {
            GlyphKey::Music(name) => glyph(name).advance * 1000.0,
            GlyphKey::Letter(w, ch) => letters().face(w).get(&ch).map_or(250.0, |l| l.a),
        }
    }

    /// The outline of `key`, in glyph units, y up.
    fn outline(key: GlyphKey) -> Vec<f64> {
        let mut f = Fonts::outline_down(key);
        let mut i = 0;
        while i < f.len() {
            let args = crate::text::args_of(f[i]);
            for v in f.iter_mut().skip(i + 2).take(args).step_by(2) {
                *v = -*v;
            }
            i += 1 + args;
        }
        f
    }

    /// The outline of `key`, in glyph units, y down as the engraver has it.
    fn outline_down(key: GlyphKey) -> Vec<f64> {
        match key {
            GlyphKey::Music(name) => {
                let mut f = glyph(name).fill.clone();
                let mut i = 0;
                while i < f.len() {
                    let args = crate::text::args_of(f[i]);
                    for v in f.iter_mut().skip(i + 1).take(args) {
                        *v *= 1000.0;
                    }
                    i += 1 + args;
                }
                f
            }
            GlyphKey::Letter(w, ch) => letters().face(w).get(&ch).map(|l| l.f.clone()).unwrap_or_default(),
        }
    }

    /// A page's words and glyphs, set: the words a run a font, where their
    /// outlines would have been, the music's glyphs marked as no text.
    fn layer(&mut self, words: &[Said], placed: &[Placed], page_h: f64) -> String {
        if words.is_empty() && placed.is_empty() {
            return String::new();
        }
        // Black to begin with: the drawing before ends in the footer's grey.
        let mut out = String::from("BT\n0 g");
        let mut grey = false;
        let mut shade = |out: &mut String, g: bool| {
            if g != grey {
                out.push_str(if g { "\n0.4 g" } else { "\n0 g" });
                grey = g;
            }
        };
        for w in words {
            shade(&mut out, w.grey);
            // A run of letters a font, each run from where the last ended.
            let mut x = w.x;
            let mut run: Option<(usize, f64, String)> = None;
            for ch in w.text.chars() {
                let key = GlyphKey::Letter(w.weight, ch);
                let (font, code) = self.code(key);
                if run.as_ref().is_some_and(|r| r.0 != font) {
                    if let Some((f, at, hex)) = run.take() {
                        out.push_str(&format!("\n/T{} {} Tf 1 0 0 1 {} {} Tm <{hex}> Tj", f + 1, num4(w.size), num(at), num(page_h - w.y)));
                    }
                }
                run.get_or_insert_with(|| (font, x, String::new())).2.push_str(&format!("{code:02X}"));
                x += Fonts::width(key) * w.size / 1000.0;
            }
            if let Some((f, at, hex)) = run {
                out.push_str(&format!("\n/T{} {} Tf 1 0 0 1 {} {} Tm <{hex}> Tj", f + 1, num4(w.size), num(at), num(page_h - w.y)));
            }
        }
        let (letters, music): (Vec<&Placed>, Vec<&Placed>) = placed.iter().partition(|p| matches!(p.key, GlyphKey::Letter(..)));
        for p in letters {
            shade(&mut out, p.grey);
            let (font, code) = self.code(p.key);
            out.push_str(&format!("\n/T{} {} Tf 1 0 0 1 {} {} Tm <{code:02X}> Tj", font + 1, num4(p.size), num(p.x), num(page_h - p.y)));
        }
        if !music.is_empty() {
            out.push_str("\n/Span << /ActualText () >> BDC");
            for p in music {
                shade(&mut out, p.grey);
                let (font, code) = self.code(p.key);
                out.push_str(&format!("\n/T{} {} Tf 1 0 0 1 {} {} Tm <{code:02X}> Tj", font + 1, num4(p.size), num(p.x), num(page_h - p.y)));
            }
            out.push_str("\nEMC");
        }
        out.push_str("\nET");
        out
    }

    /// The object number of font `k`, the first font's being `first`: each
    /// font is its dictionary, its descriptor, its ToUnicode map, then its
    /// glyphs from code 0.
    fn font_object(&self, first: usize, k: usize) -> usize {
        first + self.fonts[..k].iter().map(|f| 4 + f.keys.len()).sum::<usize>()
    }

    /// A page's `/Resources`: `/T1`, `/T2`… every font of the file.
    fn resources(&self, first: usize) -> String {
        if self.fonts.is_empty() {
            return "<< >>".into();
        }
        let named: Vec<String> = (0..self.fonts.len()).map(|k| format!("/T{} {} 0 R", k + 1, self.font_object(first, k))).collect();
        format!("<< /Font << {} >> >>", named.join(" "))
    }

    /// The name a font goes by in the file.
    fn font_name(&self, k: usize) -> String {
        let f = &self.fonts[k];
        let base = match f.kind {
            Kind::Music => "EUIMusic".to_string(),
            Kind::Text(w) => format!("EUI{}", self.family.face_name(w).trim_start_matches("TeXGyre")),
        };
        // A second font of a kind, past its first 255 glyphs.
        let nth = self.fonts[..k].iter().filter(|o| o.kind == f.kind).count();
        let base = if nth == 0 { base } else { format!("{base}-{}", nth + 1) };
        // A subset's tag: six capitals, a font's own.
        let tag = |n: usize| char::from(b'A' + (n % 26) as u8);
        format!("EUIS{}{}+{base}", tag(k / 26), tag(k))
    }

    /// Every font's objects, from `first`.
    fn objects(&self, first: usize) -> Vec<String> {
        let mut out = Vec::new();
        for (k, font) in self.fonts.iter().enumerate() {
            let at = self.font_object(first, k);
            let name = self.font_name(k);
            let (mut x0, mut y0, mut x1, mut y1) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            let mut procs = Vec::new();
            let mut widths = Vec::new();
            let mut names = Vec::new();
            for (j, key) in font.keys.iter().enumerate() {
                let f = Fonts::outline(*key);
                let w = Fonts::width(*key);
                let (bx0, by0, bx1, by1) = if f.is_empty() { (0.0, 0.0, 0.0, 0.0) } else { crate::draw::cmds_box(&f) };
                (x0, y0, x1, y1) = (x0.min(bx0), y0.min(by0), x1.max(bx1), y1.max(by1));
                let ops = glyph_ops(&f);
                let body = format!("{} 0 {} {} {} {} d1\n{ops}", num(w), num(bx0.floor()), num(by0.floor()), num(bx1.ceil()), num(by1.ceil()));
                procs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
                widths.push(num(w));
                names.push(format!("/{}", glyph_name(*key, j + 1)));
            }
            let bbox = format!("[{} {} {} {}]", num(x0.floor()), num(y0.floor()), num(x1.ceil()), num(y1.ceil()));
            let mut charprocs: Vec<String> = names.iter().enumerate().map(|(j, n)| format!("{n} {} 0 R", at + 4 + j)).collect();
            // Code 0, never set: an empty glyph half an em wide. A reader that
            // guesses a Type 3 font's size from its first glyph's width
            // (Poppler: half an em is what it takes a glyph's width to be)
            // takes the size the words were set at, and finds their spaces.
            charprocs.insert(0, format!("/g0 {} 0 R", at + 3));
            let unicode = if font.kind == Kind::Music { String::new() } else { format!(" /ToUnicode {} 0 R", at + 2) };
            out.push(format!(
                "<< /Type /Font /Subtype /Type3 /Name /T{} /FontBBox {bbox} /FontMatrix {FONT_MATRIX} /CharProcs << {} >> /Encoding << /Type /Encoding /Differences [0 /g0 {}] >> /FirstChar 0 /LastChar {} /Widths [500 {}] /FontDescriptor {} 0 R{unicode} /Resources << >> >>",
                k + 1,
                charprocs.join(" "),
                names.join(" "),
                font.keys.len(),
                widths.join(" "),
                at + 1
            ));
            // Symbolic (4), and italic (64) for the italic face; serif (2) for the words.
            let (flags, angle) = match font.kind {
                Kind::Music => (4, 0),
                Kind::Text(Weight::Italic) => (98, -12),
                Kind::Text(_) => (34, 0),
            };
            out.push(format!("<< /Type /FontDescriptor /FontName /{name} /Flags {flags} /FontBBox {bbox} /ItalicAngle {angle} /Ascent 900 /Descent -300 /CapHeight 700 /StemV 80 >>"));
            out.push(if font.kind == Kind::Music { "<< >>".into() } else { to_unicode(&font.keys) });
            out.push("<< /Length 16 >>\nstream\n500 0 0 0 0 0 d1\nendstream".into());
            out.extend(procs);
        }
        out
    }
}

/// A glyph's name in its font: a letter's its character's code point,
/// `uni0041`; a music glyph's its SMuFL name.
fn glyph_name(key: GlyphKey, k: usize) -> String {
    match key {
        GlyphKey::Letter(_, ch) => format!("uni{:04X}", u32::from(ch)),
        GlyphKey::Music(name) if name.chars().all(|c| c.is_ascii_alphanumeric()) => name.into(),
        GlyphKey::Music(_) => format!("g{k}"),
    }
}

/// The ToUnicode CMap of a face's font: each code to its character.
fn to_unicode(keys: &[GlyphKey]) -> String {
    let mut map = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n");
    map.push_str("/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n");
    map.push_str("1 begincodespacerange\n<00> <FF>\nendcodespacerange\n");
    for (block, chunk) in keys.chunks(100).enumerate() {
        map.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (k, key) in chunk.iter().enumerate() {
            let GlyphKey::Letter(_, ch) = key else { continue };
            let mut units = String::new();
            for u in ch.encode_utf16(&mut [0; 2]) {
                units.push_str(&format!("{u:04X}"));
            }
            map.push_str(&format!("<{:02X}> <{units}>\n", block * 100 + k + 1));
        }
        map.push_str("endbfchar\n");
    }
    map.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend");
    format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len())
}

/// A glyph's outline as a glyph procedure's operators, in glyph units, y
/// up, filled by the non-zero rule.
fn glyph_ops(cmds: &[f64]) -> String {
    if cmds.is_empty() {
        return String::new();
    }
    let mut ops: Vec<String> = Vec::new();
    let at = |k: usize| cmds.get(k).copied().unwrap_or(0.0);
    let (mut cx, mut cy) = (0.0, 0.0);
    let mut k = 0;
    while k < cmds.len() {
        match cmds[k] as i64 {
            c @ (0 | 1) => {
                (cx, cy) = (at(k + 1), at(k + 2));
                ops.push(format!("{} {} {}", num(cx), num(cy), if c == 0 { "m" } else { "l" }));
                k += 3;
            }
            2 => {
                let (qx, qy, ex, ey) = (at(k + 1), at(k + 2), at(k + 3), at(k + 4));
                let pts = [cx + (qx - cx) * 2.0 / 3.0, cy + (qy - cy) * 2.0 / 3.0, ex + (qx - ex) * 2.0 / 3.0, ey + (qy - ey) * 2.0 / 3.0, ex, ey];
                ops.push(format!("{} c", pts.iter().map(|v| num(*v)).collect::<Vec<_>>().join(" ")));
                (cx, cy) = (ex, ey);
                k += 5;
            }
            3 => {
                ops.push(format!("{} c", (1..7).map(|j| num(at(k + j))).collect::<Vec<_>>().join(" ")));
                (cx, cy) = (at(k + 5), at(k + 6));
                k += 7;
            }
            _ => {
                ops.push("h".into());
                k += 1;
            }
        }
    }
    ops.push("f".into());
    ops.join("\n")
}

/// A number to four decimals at most: a font's size.
fn num4(v: f64) -> String {
    let r = (v * 10000.0).round() / 10000.0;
    if r == r.floor() {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}

/// Paths as content-stream operators: each filled in the current colour
/// by the non-zero rule, y turned up as PDF has it.
fn page(paths: &[Path], page_h: f64) -> String {
    let mut ops: Vec<String> = Vec::new();
    for pa in paths {
        let pa = match pa {
            Path::Rect([x, y, w, h]) => {
                ops.push(format!("{} {} {} {} re f", num(*x), num(page_h - y - h), num(*w), num(*h)));
                continue;
            }
            Path::Fill(cmds) => cmds,
        };
        let at = |k: usize| pa.get(k).copied().unwrap_or(0.0);
        let (mut cx, mut cy, mut sx, mut sy) = (0.0, 0.0, 0.0, 0.0);
        let mut k = 0;
        while k < pa.len() {
            let c = pa[k] as i64;
            match c {
                0 | 1 => {
                    cx = at(k + 1);
                    cy = at(k + 2);
                    if c == 0 {
                        sx = cx;
                        sy = cy;
                    }
                    ops.push(format!("{} {} {}", num(cx), num(page_h - cy), if c == 0 { "m" } else { "l" }));
                    k += 3;
                }
                2 => {
                    let (qx, qy, ex, ey) = (at(k + 1), at(k + 2), at(k + 3), at(k + 4));
                    let pts = [cx + (qx - cx) * 2.0 / 3.0, cy + (qy - cy) * 2.0 / 3.0, ex + (qx - ex) * 2.0 / 3.0, ey + (qy - ey) * 2.0 / 3.0, ex, ey];
                    let parts: Vec<String> = (0..3).map(|j| format!("{} {}", num(pts[2 * j]), num(page_h - pts[2 * j + 1]))).collect();
                    ops.push(format!("{} c", parts.join(" ")));
                    cx = ex;
                    cy = ey;
                    k += 5;
                }
                3 => {
                    let parts: Vec<String> = (0..3).map(|j| format!("{} {}", num(at(k + 1 + 2 * j)), num(page_h - at(k + 2 + 2 * j)))).collect();
                    ops.push(format!("{} c", parts.join(" ")));
                    cx = at(k + 5);
                    cy = at(k + 6);
                    k += 7;
                }
                _ => {
                    ops.push("h".into());
                    cx = sx;
                    cy = sy;
                    k += 1;
                }
            }
        }
        ops.push("f".into());
    }
    ops.join("\n")
}

/// A number as PDF writes one: two decimals at most.
fn num(v: f64) -> String {
    let r = (v * 100.0 + 0.5).floor() / 100.0;
    if r == r.floor() {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}

/// Text for the document's information: UTF-16, as a hex string.
fn text(words: &str) -> String {
    let mut out = String::from("<FEFF");
    for u in words.encode_utf16() {
        out.push_str(&format!("{u:04X}"));
    }
    out.push('>');
    out
}
