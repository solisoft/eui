//! `cargo run -p xtask -- math-bin <STIXTwoMath-Regular.otf> > crates/eui-math/data/stix-math.bin`:
//! what `eui-math` typesets with, read once from an OpenType math font
//! (lang #1261, spec 03 §1.5.1). The face itself never ships: only the
//! glyphs the subset can reach, their outlines and metrics, the `MATH`
//! table's constants and the vertical constructions that stretch a
//! delimiter, a radical or a big operator.
//!
//! The table, every number zigzag and seven bits a byte, in font units
//! (y up, as the font has them): "EUIM", the units per em, the count of
//! constants and each constant (in [`CONSTANTS`]' order), the count of
//! glyphs and each glyph — its id, advance, box (x min, y min, x max,
//! y max), italic correction, top accent attachment plus one (0: none), its
//! outline's count of commands, the commands (0 move, 1 line, 2 quad, 3
//! cubic, 4 close) and each point as the step from the one before — then
//! the character map (count, then each character and its glyph), then the
//! vertical constructions (count, then each glyph, its variants as glyph
//! and advance, a 0 or 1 for an assembly and the assembly's italic
//! correction and parts: glyph, start and end connector, full advance,
//! 1 for an extender), and last the minimum connector overlap.

use std::collections::{BTreeMap, BTreeSet};

use ttf_parser::{math, Face, GlyphId};

/// The constants `eui-math` reads, in the order the table carries them.
pub(crate) const CONSTANTS: [&str; 51] = [
    "ScriptPercentScaleDown",
    "ScriptScriptPercentScaleDown",
    "DelimitedSubFormulaMinHeight",
    "DisplayOperatorMinHeight",
    "MathLeading",
    "AxisHeight",
    "AccentBaseHeight",
    "FlattenedAccentBaseHeight",
    "SubscriptShiftDown",
    "SubscriptTopMax",
    "SubscriptBaselineDropMin",
    "SuperscriptShiftUp",
    "SuperscriptShiftUpCramped",
    "SuperscriptBottomMin",
    "SuperscriptBaselineDropMax",
    "SubSuperscriptGapMin",
    "SuperscriptBottomMaxWithSubscript",
    "SpaceAfterScript",
    "UpperLimitGapMin",
    "UpperLimitBaselineRiseMin",
    "LowerLimitGapMin",
    "LowerLimitBaselineDropMin",
    "StackTopShiftUp",
    "StackTopDisplayStyleShiftUp",
    "StackBottomShiftDown",
    "StackBottomDisplayStyleShiftDown",
    "StackGapMin",
    "StackDisplayStyleGapMin",
    "FractionNumeratorShiftUp",
    "FractionNumeratorDisplayStyleShiftUp",
    "FractionDenominatorShiftDown",
    "FractionDenominatorDisplayStyleShiftDown",
    "FractionNumeratorGapMin",
    "FractionNumDisplayStyleGapMin",
    "FractionRuleThickness",
    "FractionDenominatorGapMin",
    "FractionDenomDisplayStyleGapMin",
    "OverbarVerticalGap",
    "OverbarRuleThickness",
    "OverbarExtraAscender",
    "UnderbarVerticalGap",
    "UnderbarRuleThickness",
    "UnderbarExtraDescender",
    "RadicalVerticalGap",
    "RadicalDisplayStyleVerticalGap",
    "RadicalRuleThickness",
    "RadicalExtraAscender",
    "RadicalKernBeforeDegree",
    "RadicalKernAfterDegree",
    "RadicalDegreeBottomRaisePercent",
    "MinConnectorOverlap",
];

fn constants(c: &math::Constants, v: Option<&math::Variants>) -> Vec<i64> {
    let m = |x: math::MathValue| i64::from(x.value);
    vec![
        i64::from(c.script_percent_scale_down()),
        i64::from(c.script_script_percent_scale_down()),
        i64::from(c.delimited_sub_formula_min_height()),
        i64::from(c.display_operator_min_height()),
        m(c.math_leading()),
        m(c.axis_height()),
        m(c.accent_base_height()),
        m(c.flattened_accent_base_height()),
        m(c.subscript_shift_down()),
        m(c.subscript_top_max()),
        m(c.subscript_baseline_drop_min()),
        m(c.superscript_shift_up()),
        m(c.superscript_shift_up_cramped()),
        m(c.superscript_bottom_min()),
        m(c.superscript_baseline_drop_max()),
        m(c.sub_superscript_gap_min()),
        m(c.superscript_bottom_max_with_subscript()),
        m(c.space_after_script()),
        m(c.upper_limit_gap_min()),
        m(c.upper_limit_baseline_rise_min()),
        m(c.lower_limit_gap_min()),
        m(c.lower_limit_baseline_drop_min()),
        m(c.stack_top_shift_up()),
        m(c.stack_top_display_style_shift_up()),
        m(c.stack_bottom_shift_down()),
        m(c.stack_bottom_display_style_shift_down()),
        m(c.stack_gap_min()),
        m(c.stack_display_style_gap_min()),
        m(c.fraction_numerator_shift_up()),
        m(c.fraction_numerator_display_style_shift_up()),
        m(c.fraction_denominator_shift_down()),
        m(c.fraction_denominator_display_style_shift_down()),
        m(c.fraction_numerator_gap_min()),
        m(c.fraction_num_display_style_gap_min()),
        m(c.fraction_rule_thickness()),
        m(c.fraction_denominator_gap_min()),
        m(c.fraction_denom_display_style_gap_min()),
        m(c.overbar_vertical_gap()),
        m(c.overbar_rule_thickness()),
        m(c.overbar_extra_ascender()),
        m(c.underbar_vertical_gap()),
        m(c.underbar_rule_thickness()),
        m(c.underbar_extra_descender()),
        m(c.radical_vertical_gap()),
        m(c.radical_display_style_vertical_gap()),
        m(c.radical_rule_thickness()),
        m(c.radical_extra_ascender()),
        m(c.radical_kern_before_degree()),
        m(c.radical_kern_after_degree()),
        i64::from(c.radical_degree_bottom_raise_percent()),
        v.map_or(0, |v| i64::from(v.min_connector_overlap)),
    ]
}

/// The characters the subset can reach (spec 03 §1.5.2): Latin, Greek,
/// the mathematical alphabets the font styles name, operators, relations,
/// arrows, delimiters and the accents.
fn reachable() -> Vec<char> {
    let ranges: [(u32, u32); 22] = [
        (0x20, 0x7e),
        (0xa0, 0xff),
        (0x131, 0x131),
        (0x237, 0x237),
        (0x2c6, 0x2dc),
        (0x300, 0x30c),
        (0x391, 0x3c9),
        (0x3d1, 0x3d6),
        (0x3f0, 0x3f5),
        (0x2016, 0x2016),
        (0x2020, 0x2026),
        (0x2032, 0x2037),
        (0x20d6, 0x20e1),
        (0x2100, 0x214f),
        (0x2190, 0x21ff),
        (0x2200, 0x22ff),
        (0x2308, 0x230b),
        (0x239b, 0x23b3),
        (0x27e6, 0x27ef),
        (0x2a00, 0x2a0c),
        (0x1d400, 0x1d56b),
        (0x1d6a4, 0x1d7ff),
    ];
    ranges.iter().flat_map(|&(a, b)| (a..=b).filter_map(char::from_u32)).collect()
}

struct Outline {
    out: Vec<i64>,
}

impl Outline {
    fn pt(&mut self, x: f32, y: f32) {
        self.out.push(f64::from(x).round() as i64);
        self.out.push(f64::from(y).round() as i64);
    }
}

impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.out.push(0);
        self.pt(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.out.push(1);
        self.pt(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.out.push(2);
        self.pt(x1, y1);
        self.pt(x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.out.push(3);
        self.pt(x1, y1);
        self.pt(x2, y2);
        self.pt(x, y);
    }
    fn close(&mut self) {
        self.out.push(4);
    }
}

fn varint(n: i64, out: &mut Vec<u8>) {
    let mut z = ((n << 1) ^ (n >> 63)) as u64;
    loop {
        let byte = (z & 0x7f) as u8;
        z >>= 7;
        if z == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn glyph(face: &Face<'_>, info: Option<&math::GlyphInfo<'_>>, id: GlyphId, out: &mut Vec<u8>) {
    varint(i64::from(id.0), out);
    varint(i64::from(face.glyph_hor_advance(id).unwrap_or(0)), out);
    let b = face.glyph_bounding_box(id);
    for v in [b.map_or(0, |b| b.x_min), b.map_or(0, |b| b.y_min), b.map_or(0, |b| b.x_max), b.map_or(0, |b| b.y_max)] {
        varint(i64::from(v), out);
    }
    let italic = info.and_then(|i| i.italic_corrections).and_then(|v| v.get(id)).map_or(0, |v| i64::from(v.value));
    varint(italic, out);
    let accent = info.and_then(|i| i.top_accent_attachments).and_then(|v| v.get(id)).map_or(0, |v| i64::from(v.value) + 1);
    // A top accent attachment of -1 would read as "none": none in the face.
    varint(accent, out);
    let mut o = Outline { out: Vec::new() };
    let _ = face.outline_glyph(id, &mut o);
    let (mut cmds, mut steps) = (Vec::new(), Vec::new());
    let (mut px, mut py) = (0, 0);
    let mut i = 0;
    while let Some(&c) = o.out.get(i) {
        cmds.push(c as u8);
        let args = match c {
            0 | 1 => 2,
            2 => 4,
            3 => 6,
            _ => 0,
        };
        for k in (0..args).step_by(2) {
            let (x, y) = (o.out.get(i + 1 + k).copied().unwrap_or(0), o.out.get(i + 2 + k).copied().unwrap_or(0));
            steps.push(x - px);
            steps.push(y - py);
            (px, py) = (x, y);
        }
        i += 1 + args;
    }
    varint(cmds.len() as i64, out);
    out.extend_from_slice(&cmds);
    for s in steps {
        varint(s, out);
    }
}

pub(crate) fn math_bin(path: &str) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let face = Face::parse(&bytes, 0).map_err(|e| format!("{path}: {e}"))?;
    let table = face.tables().math.ok_or_else(|| format!("{path}: no MATH table"))?;
    let c = table.constants.ok_or_else(|| format!("{path}: no MathConstants"))?;
    let mut cmap = BTreeMap::new();
    for ch in reachable() {
        if let Some(id) = face.glyph_index(ch).filter(|id| id.0 != 0) {
            cmap.insert(u32::from(ch), id);
        }
    }
    let mut glyphs: BTreeSet<u16> = cmap.values().map(|id| id.0).collect();
    let mut constructions = Vec::new();
    if let Some(v) = table.variants {
        for &g in &glyphs.clone() {
            let Some(con) = v.vertical_constructions.get(GlyphId(g)) else { continue };
            let variants: Vec<(u16, u16)> = con.variants.into_iter().map(|x| (x.variant_glyph.0, x.advance_measurement)).collect();
            let assembly = con.assembly.map(|a| {
                let parts: Vec<(u16, u16, u16, u16, bool)> =
                    a.parts.into_iter().map(|p| (p.glyph_id.0, p.start_connector_length, p.end_connector_length, p.full_advance, p.part_flags.extender())).collect();
                (a.italics_correction.value, parts)
            });
            if variants.len() <= 1 && assembly.is_none() {
                continue;
            }
            for (id, _) in &variants {
                glyphs.insert(*id);
            }
            if let Some((_, parts)) = &assembly {
                for p in parts {
                    glyphs.insert(p.0);
                }
            }
            constructions.push((g, variants, assembly));
        }
    }
    let mut out = b"EUIM".to_vec();
    varint(i64::from(face.units_per_em()), &mut out);
    let k = constants(&c, table.variants.as_ref());
    if k.len() != CONSTANTS.len() {
        return Err(format!("{} constants read, {} named", k.len(), CONSTANTS.len()));
    }
    varint(k.len() as i64, &mut out);
    for v in k {
        varint(v, &mut out);
    }
    varint(glyphs.len() as i64, &mut out);
    for &g in &glyphs {
        glyph(&face, table.glyph_info.as_ref(), GlyphId(g), &mut out);
    }
    varint(cmap.len() as i64, &mut out);
    for (ch, id) in &cmap {
        varint(i64::from(*ch), &mut out);
        varint(i64::from(id.0), &mut out);
    }
    varint(constructions.len() as i64, &mut out);
    for (g, variants, assembly) in constructions {
        varint(i64::from(g), &mut out);
        varint(variants.len() as i64, &mut out);
        for (id, adv) in variants {
            varint(i64::from(id), &mut out);
            varint(i64::from(adv), &mut out);
        }
        match assembly {
            None => varint(0, &mut out),
            Some((italic, parts)) => {
                varint(1, &mut out);
                varint(i64::from(italic), &mut out);
                varint(parts.len() as i64, &mut out);
                for (id, start, end, full, ext) in parts {
                    for v in [i64::from(id), i64::from(start), i64::from(end), i64::from(full), i64::from(ext)] {
                        varint(v, &mut out);
                    }
                }
            }
        }
    }
    Ok(out)
}
