//! The font `eui-math` typesets with: STIX Two Math, as `xtask math-bin`
//! packed it (`data/stix-math.bin`) — the glyphs the subset can reach, their
//! outlines and metrics, the `MATH` table's constants and the vertical
//! constructions. Read once; every length here is in ems, y up.

use std::collections::HashMap;
use std::sync::OnceLock;

/// A constant of the `MATH` table, in the order the table carries them.
#[derive(Debug, Clone, Copy)]
#[allow(missing_docs, dead_code)]
pub(crate) enum K {
    ScriptPercentScaleDown,
    ScriptScriptPercentScaleDown,
    DelimitedSubFormulaMinHeight,
    DisplayOperatorMinHeight,
    MathLeading,
    AxisHeight,
    AccentBaseHeight,
    FlattenedAccentBaseHeight,
    SubscriptShiftDown,
    SubscriptTopMax,
    SubscriptBaselineDropMin,
    SuperscriptShiftUp,
    SuperscriptShiftUpCramped,
    SuperscriptBottomMin,
    SuperscriptBaselineDropMax,
    SubSuperscriptGapMin,
    SuperscriptBottomMaxWithSubscript,
    SpaceAfterScript,
    UpperLimitGapMin,
    UpperLimitBaselineRiseMin,
    LowerLimitGapMin,
    LowerLimitBaselineDropMin,
    StackTopShiftUp,
    StackTopDisplayStyleShiftUp,
    StackBottomShiftDown,
    StackBottomDisplayStyleShiftDown,
    StackGapMin,
    StackDisplayStyleGapMin,
    FractionNumeratorShiftUp,
    FractionNumeratorDisplayStyleShiftUp,
    FractionDenominatorShiftDown,
    FractionDenominatorDisplayStyleShiftDown,
    FractionNumeratorGapMin,
    FractionNumDisplayStyleGapMin,
    FractionRuleThickness,
    FractionDenominatorGapMin,
    FractionDenomDisplayStyleGapMin,
    OverbarVerticalGap,
    OverbarRuleThickness,
    OverbarExtraAscender,
    UnderbarVerticalGap,
    UnderbarRuleThickness,
    UnderbarExtraDescender,
    RadicalVerticalGap,
    RadicalDisplayStyleVerticalGap,
    RadicalRuleThickness,
    RadicalExtraAscender,
    RadicalKernBeforeDegree,
    RadicalKernAfterDegree,
    RadicalDegreeBottomRaisePercent,
    MinConnectorOverlap,
}

/// One glyph, in ems.
#[derive(Debug, Clone, Default)]
pub(crate) struct Glyph {
    pub(crate) advance: f64,
    /// x min, y min, x max, y max.
    pub(crate) bbox: [f64; 4],
    pub(crate) italic: f64,
    pub(crate) accent: Option<f64>,
    /// Commands (0 move, 1 line, 2 quad, 3 cubic, 4 close) and their points.
    pub(crate) outline: Vec<f64>,
}

/// A part of a glyph assembly, bottom first.
#[derive(Debug, Clone)]
pub(crate) struct Part {
    pub(crate) gid: u16,
    pub(crate) start: f64,
    pub(crate) end: f64,
    pub(crate) full: f64,
    pub(crate) extender: bool,
}

/// How a glyph grows: its larger variants, then an assembly.
#[derive(Debug, Clone, Default)]
pub(crate) struct Construction {
    pub(crate) variants: Vec<(u16, f64)>,
    pub(crate) assembly: Option<(f64, Vec<Part>)>,
}

/// The font.
#[derive(Debug, Default)]
pub(crate) struct Font {
    consts: Vec<f64>,
    glyphs: HashMap<u16, Glyph>,
    cmap: HashMap<u32, u16>,
    vertical: HashMap<u16, Construction>,
}

impl Font {
    /// A constant: a length in ems, or a percentage as the table has it.
    pub(crate) fn k(&self, k: K) -> f64 {
        self.consts.get(k as usize).copied().unwrap_or(0.0)
    }

    pub(crate) fn gid(&self, ch: char) -> Option<u16> {
        self.cmap.get(&u32::from(ch)).copied()
    }

    pub(crate) fn glyph(&self, gid: u16) -> Option<&Glyph> {
        self.glyphs.get(&gid)
    }

    pub(crate) fn vertical(&self, gid: u16) -> Option<&Construction> {
        self.vertical.get(&gid)
    }
}

/// The font, read on first use.
pub(crate) fn font() -> &'static Font {
    static FONT: OnceLock<Font> = OnceLock::new();
    FONT.get_or_init(|| read(include_bytes!("../data/stix-math.bin")).unwrap_or_default())
}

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

    fn n(&mut self) -> Option<i64> {
        let (mut n, mut shift) = (0u64, 0);
        loop {
            let byte = self.byte()?;
            n |= u64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                break;
            }
            if shift > 63 {
                return None;
            }
        }
        Some((n >> 1) as i64 ^ -((n & 1) as i64))
    }

    fn count(&mut self) -> Option<usize> {
        usize::try_from(self.n()?).ok().filter(|n| *n < 1 << 20)
    }

    fn id(&mut self) -> Option<u16> {
        u16::try_from(self.n()?).ok()
    }
}

fn read(bytes: &[u8]) -> Option<Font> {
    if bytes.get(..4) != Some(b"EUIM".as_slice()) {
        return None;
    }
    let mut t = Table { bytes, at: 4 };
    let upm = t.n()? as f64;
    if upm <= 0.0 {
        return None;
    }
    let em = |v: i64| v as f64 / upm;
    let mut font = Font::default();
    let nk = t.count()?;
    for i in 0..nk {
        let v = t.n()?;
        // The two scale-downs and the degree's raise are percentages.
        let pct = i == K::ScriptPercentScaleDown as usize || i == K::ScriptScriptPercentScaleDown as usize || i == K::RadicalDegreeBottomRaisePercent as usize;
        font.consts.push(if pct { v as f64 } else { em(v) });
    }
    for _ in 0..t.count()? {
        let gid = t.id()?;
        let advance = em(t.n()?);
        let bbox = [em(t.n()?), em(t.n()?), em(t.n()?), em(t.n()?)];
        let italic = em(t.n()?);
        let accent = match t.n()? {
            0 => None,
            v => Some(em(v - 1)),
        };
        let ncmd = t.count()?;
        let cmds: Vec<u8> = (0..ncmd).map(|_| t.byte()).collect::<Option<_>>()?;
        let (mut x, mut y) = (0i64, 0i64);
        let mut outline = Vec::new();
        for c in cmds {
            outline.push(f64::from(c));
            let pts = match c {
                0 | 1 => 1,
                2 => 2,
                3 => 3,
                _ => 0,
            };
            for _ in 0..pts {
                x += t.n()?;
                y += t.n()?;
                outline.push(em(x));
                outline.push(em(y));
            }
        }
        font.glyphs.insert(gid, Glyph { advance, bbox, italic, accent, outline });
    }
    for _ in 0..t.count()? {
        let ch = u32::try_from(t.n()?).ok()?;
        let gid = t.id()?;
        font.cmap.insert(ch, gid);
    }
    for _ in 0..t.count()? {
        let gid = t.id()?;
        let mut con = Construction::default();
        for _ in 0..t.count()? {
            let v = t.id()?;
            con.variants.push((v, em(t.n()?)));
        }
        if t.n()? == 1 {
            let italic = em(t.n()?);
            let mut parts = Vec::new();
            for _ in 0..t.count()? {
                parts.push(Part { gid: t.id()?, start: em(t.n()?), end: em(t.n()?), full: em(t.n()?), extender: t.n()? == 1 });
            }
            con.assembly = Some((italic, parts));
        }
        font.vertical.insert(gid, con);
    }
    Some(font)
}
