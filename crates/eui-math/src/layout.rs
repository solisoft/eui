//! Typesetting: TeX's rules (The TeXbook, appendix G) with the font's
//! `MATH` constants in place of TeX's parameters, as MathML Core sets them.
//! Every length is in ems of the formula's size, y up, the baseline at 0.

use crate::font::{font, Construction, Font, K};
use crate::parse::{Class, Matrix, Node, Size};
use crate::MathError;

/// The most glyphs a formula may draw (§1.5.4).
pub const MAX_GLYPHS: usize = 4096;

/// TeX's four styles, cramped or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Style {
    level: u8,
    cramped: bool,
}

impl Style {
    pub(crate) const DISPLAY: Style = Style { level: 0, cramped: false };
    pub(crate) const TEXT: Style = Style { level: 1, cramped: false };

    fn display(self) -> bool {
        self.level == 0
    }

    fn script_level(self) -> bool {
        self.level >= 2
    }

    fn scale(self) -> f64 {
        let f = font();
        match self.level {
            0 | 1 => 1.0,
            2 => f.k(K::ScriptPercentScaleDown) / 100.0,
            _ => f.k(K::ScriptScriptPercentScaleDown) / 100.0,
        }
    }

    fn sup(self) -> Style {
        Style { level: if self.level < 2 { 2 } else { 3 }, cramped: self.cramped }
    }

    fn sub(self) -> Style {
        Style { level: if self.level < 2 { 2 } else { 3 }, cramped: true }
    }

    fn num(self) -> Style {
        Style { level: (self.level + 1).min(3), cramped: self.cramped }
    }

    fn den(self) -> Style {
        Style { cramped: true, ..self.num() }
    }

    fn cramp(self) -> Style {
        Style { cramped: true, ..self }
    }
}

/// What a box holds.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Item {
    /// A glyph at `x`, its baseline at `y`, drawn `scale` times its size.
    Glyph { gid: u16, x: f64, y: f64, scale: f64 },
    /// A rectangle: its left, its bottom, its width and height.
    Rule { x: f64, y: f64, w: f64, h: f64 },
}

/// A laid-out piece.
#[derive(Debug, Clone, Default)]
pub(crate) struct MBox {
    pub(crate) w: f64,
    pub(crate) h: f64,
    pub(crate) d: f64,
    pub(crate) items: Vec<Item>,
    /// The italic correction of a lone glyph.
    italic: f64,
    /// Where an accent over it goes, for a lone glyph.
    accent: Option<f64>,
    /// A lone glyph: scripts hang from the glyph, not the box.
    glyph: bool,
}

impl MBox {
    fn shift(&mut self, dx: f64, dy: f64) {
        for it in &mut self.items {
            match it {
                Item::Glyph { x, y, .. } | Item::Rule { x, y, .. } => {
                    *x += dx;
                    *y += dy;
                }
            }
        }
    }

    /// Puts `other` in this box at `(dx, dy)`, growing its height and depth.
    fn put(&mut self, mut other: MBox, dx: f64, dy: f64) {
        self.h = self.h.max(other.h + dy);
        self.d = self.d.max(other.d - dy);
        other.shift(dx, dy);
        self.items.append(&mut other.items);
    }

    fn rule(x: f64, y: f64, w: f64, h: f64) -> Item {
        Item::Rule { x, y, w, h }
    }

    fn kern(w: f64) -> MBox {
        MBox { w, ..MBox::default() }
    }
}

struct Ctx<'a> {
    f: &'a Font,
    glyphs: usize,
}

fn missing(ch: char) -> MathError {
    MathError { message: format!("no glyph for {ch}"), at: 0 }
}

impl Ctx<'_> {
    fn glyph_box(&mut self, gid: u16, scale: f64) -> Result<MBox, MathError> {
        self.glyphs += 1;
        if self.glyphs > MAX_GLYPHS {
            return Err(MathError { message: format!("the formula draws more than {MAX_GLYPHS} glyphs"), at: 0 });
        }
        let g = self.f.glyph(gid).ok_or(MathError { message: format!("no glyph {gid}"), at: 0 })?;
        Ok(MBox {
            w: g.advance * scale,
            h: (g.bbox[3] * scale).max(0.0),
            d: (-g.bbox[1] * scale).max(0.0),
            items: vec![Item::Glyph { gid, x: 0.0, y: 0.0, scale }],
            italic: g.italic * scale,
            accent: Some(g.accent.unwrap_or((g.bbox[0] + g.bbox[2]) / 2.0) * scale),
            glyph: true,
        })
    }

    fn char_box(&mut self, ch: char, scale: f64) -> Result<MBox, MathError> {
        let gid = self.f.gid(ch).ok_or_else(|| missing(ch))?;
        self.glyph_box(gid, scale)
    }

    /// A glyph grown vertically to at least `target`: a larger variant,
    /// else an assembly of parts, else the largest variant there is.
    fn stretch(&mut self, ch: char, target: f64, scale: f64) -> Result<MBox, MathError> {
        let gid = self.f.gid(ch).ok_or_else(|| missing(ch))?;
        let Some(con) = self.f.vertical(gid).cloned() else { return self.glyph_box(gid, scale) };
        let own = self.f.glyph(gid).map_or(0.0, |g| (g.bbox[3] - g.bbox[1]) * scale);
        if own >= target {
            return self.glyph_box(gid, scale);
        }
        for &(v, adv) in &con.variants {
            if adv * scale >= target {
                return self.glyph_box(v, scale);
            }
        }
        if con.assembly.is_some() {
            return self.assemble(&con, target, scale);
        }
        match con.variants.last() {
            Some(&(v, _)) => self.glyph_box(v, scale),
            None => self.glyph_box(gid, scale),
        }
    }

    fn assemble(&mut self, con: &Construction, target: f64, scale: f64) -> Result<MBox, MathError> {
        let Some((italic, parts)) = &con.assembly else { return Ok(MBox::default()) };
        let overlap_min = self.f.k(K::MinConnectorOverlap) * scale;
        let mut list = Vec::new();
        for reps in 0..=64usize {
            list = parts.iter().flat_map(|p| std::iter::repeat_n(p, if p.extender { reps } else { 1 })).collect::<Vec<_>>();
            let n = list.len() as f64;
            let longest: f64 = list.iter().map(|p| p.full * scale).sum::<f64>() - overlap_min * (n - 1.0).max(0.0);
            if longest >= target {
                break;
            }
        }
        let n = list.len();
        let full: f64 = list.iter().map(|p| p.full * scale).sum();
        // The overlap that makes the whole exactly `target`, within what
        // each joint's connectors allow.
        let allowed = list.windows(2).map(|w| w[0].end.min(w[1].start) * scale).fold(f64::INFINITY, f64::min);
        let overlap = if n > 1 { ((full - target) / (n - 1) as f64).clamp(overlap_min, allowed.max(overlap_min)) } else { 0.0 };
        let mut out = MBox { glyph: false, italic: italic * scale, ..MBox::default() };
        let mut y = 0.0;
        let mut first = true;
        for p in list {
            let g = self.glyph_box(p.gid, scale)?;
            out.w = out.w.max(g.w);
            if first {
                out.h = g.h;
                out.d = g.d;
                first = false;
            }
            out.put(g, 0.0, y);
            y += p.full * scale - overlap;
        }
        Ok(out)
    }

    /// A delimiter centred on the axis, at least `target` tall.
    fn delim(&mut self, ch: Option<char>, target: f64, scale: f64) -> Result<MBox, MathError> {
        let Some(ch) = ch else { return Ok(MBox::kern(0.12 * scale)) };
        let mut b = self.stretch(ch, target, scale)?;
        let axis = self.f.k(K::AxisHeight) * scale;
        let dy = axis - (b.h - b.d) / 2.0;
        b.shift(0.0, dy);
        b.h += dy;
        b.d -= dy;
        b.glyph = false;
        Ok(b)
    }

    fn list(&mut self, nodes: &[Node], st: Style) -> Result<MBox, MathError> {
        let s = st.scale();
        let mut classes: Vec<Option<Class>> = nodes.iter().map(|n| if matches!(n, Node::Space(_)) { None } else { Some(n.class()) }).collect();
        // A binary operator with nothing to bind on one side is ordinary.
        let mut prev: Option<Class> = None;
        let mut prev_at: Option<usize> = None;
        for i in 0..classes.len() {
            let Some(c) = classes[i] else { continue };
            if c == Class::Bin && matches!(prev, None | Some(Class::Bin | Class::Op | Class::Rel | Class::Open | Class::Punct)) {
                classes[i] = Some(Class::Ord);
            }
            if matches!(c, Class::Rel | Class::Close | Class::Punct) && prev == Some(Class::Bin) {
                if let Some(p) = prev_at {
                    classes[p] = Some(Class::Ord);
                }
            }
            prev = classes[i];
            prev_at = Some(i);
        }
        if let (Some(p), Some(Class::Bin)) = (prev_at, prev) {
            classes[p] = Some(Class::Ord);
        }
        let mut out = MBox::default();
        let mut x = 0.0;
        let mut last: Option<Class> = None;
        let mut count = 0;
        let mut lone = MBox::default();
        for (node, class) in nodes.iter().zip(&classes) {
            if let (Some(a), Some(b)) = (last, class) {
                x += space(a, *b, st) * s;
            }
            let b = self.node(node, st)?;
            let w = b.w;
            if class.is_some() {
                count += 1;
                lone = b.clone();
                last = *class;
            }
            out.put(b, x, 0.0);
            x += w;
        }
        out.w = x;
        if count == 1 && nodes.len() == 1 {
            out.italic = lone.italic;
            out.accent = lone.accent;
            out.glyph = lone.glyph;
        }
        Ok(out)
    }

    fn node(&mut self, node: &Node, st: Style) -> Result<MBox, MathError> {
        let s = st.scale();
        match node {
            Node::Sym(ch, class) => {
                let mut b = self.char_box(*ch, s)?;
                // Italic correction is added to a letter with no script after it.
                if *class == Class::Ord {
                    b.w += b.italic;
                }
                Ok(b)
            }
            Node::Group(list) => {
                let mut b = self.list(list, st)?;
                if !(list.len() == 1 && matches!(list.first(), Some(Node::Sym(..)))) {
                    b.glyph = false;
                }
                Ok(b)
            }
            Node::Space(em) => Ok(MBox::kern(em * s)),
            Node::Text(text) => self.text(text, s),
            Node::Op { ch, name, limits, big } => self.op(*ch, name, *limits, *big, st).map(|(b, _)| b),
            Node::Scripts { base, sub, sup } => self.scripts(base, sub.as_deref(), sup.as_deref(), st),
            Node::Frac { num, den, rule, size, delims } => self.frac(num, den, *rule, *size, *delims, st),
            Node::Sqrt { index, body } => self.sqrt(index.as_deref(), body, st),
            Node::Accent(ch, body) => self.accent(*ch, body, st),
            Node::Over(body) => {
                let f = self.f;
                let mut b = self.list(body, st.cramp())?;
                let (gap, t, extra) = (f.k(K::OverbarVerticalGap) * s, f.k(K::OverbarRuleThickness) * s, f.k(K::OverbarExtraAscender) * s);
                b.items.push(MBox::rule(0.0, b.h + gap, b.w, t));
                b.h += gap + t + extra;
                b.glyph = false;
                Ok(b)
            }
            Node::Under(body) => {
                let f = self.f;
                let mut b = self.list(body, st)?;
                let (gap, t, extra) = (f.k(K::UnderbarVerticalGap) * s, f.k(K::UnderbarRuleThickness) * s, f.k(K::UnderbarExtraDescender) * s);
                b.items.push(MBox::rule(0.0, -(b.d + gap + t), b.w, t));
                b.d += gap + t + extra;
                b.glyph = false;
                Ok(b)
            }
            Node::Fenced(l, body, r) => {
                let inner = self.list(body, st)?;
                self.fence(*l, inner, *r, st)
            }
            Node::Matrix(kind, rows) => self.matrix(*kind, rows, st),
        }
    }

    /// Words in upright letters.
    fn text(&mut self, text: &str, s: f64) -> Result<MBox, MathError> {
        let mut out = MBox::default();
        let mut x = 0.0;
        for ch in text.chars() {
            let ch = if ch == '\u{a0}' { ' ' } else { ch };
            let b = self.char_box(ch, s)?;
            let w = b.w;
            out.put(b, x, 0.0);
            x += w;
        }
        out.w = x;
        Ok(out)
    }

    /// A big operator (grown in display style) or a function name; answers
    /// the box and whether its scripts go above and below.
    fn op(&mut self, ch: Option<char>, name: &str, limits: Option<bool>, big: bool, st: Style) -> Result<(MBox, bool), MathError> {
        let s = st.scale();
        let above = limits.unwrap_or(st.display());
        if !big {
            let mut b = self.text(name, s)?;
            b.glyph = false;
            return Ok((b, above && limits != Some(false)));
        }
        let ch = ch.unwrap_or('∑');
        let mut b = if st.display() { self.stretch(ch, self.f.k(K::DisplayOperatorMinHeight) * s, s)? } else { self.char_box(ch, s)? };
        let axis = self.f.k(K::AxisHeight) * s;
        let dy = axis - (b.h - b.d) / 2.0;
        b.shift(0.0, dy);
        b.h += dy;
        b.d -= dy;
        Ok((b, above))
    }

    fn scripts(&mut self, base: &Node, sub: Option<&[Node]>, sup: Option<&[Node]>, st: Style) -> Result<MBox, MathError> {
        if let Node::Op { ch, name, limits, big } = base {
            let (b, above) = self.op(*ch, name, *limits, *big, st)?;
            if above {
                return self.limits(b, sub, sup, st);
            }
            // A big operator's scripts hang from its box, as TeX's do once
            // the operator is set (The TeXbook, rule 13): below its foot and
            // above its top, not at a letter's shifts.
            let b = MBox { glyph: !*big, ..b };
            return self.attach(b, true, sub, sup, st);
        }
        let mut b = self.node(base, st)?;
        // The italic correction goes between the base and its superscript.
        if let Node::Sym(_, Class::Ord) = base {
            b.w -= b.italic;
        }
        self.attach(b, false, sub, sup, st)
    }

    fn attach(&mut self, b: MBox, op: bool, sub: Option<&[Node]>, sup: Option<&[Node]>, st: Style) -> Result<MBox, MathError> {
        let s = st.scale();
        let f = self.f;
        let sub_box = sub.map(|n| self.list(n, st.sub())).transpose()?;
        let sup_box = sup.map(|n| self.list(n, st.sup())).transpose()?;
        let k = |c: K| f.k(c) * s;
        let mut sub_shift = 0.0;
        let mut sup_shift = 0.0;
        if let Some(sb) = &sub_box {
            sub_shift = k(K::SubscriptShiftDown).max(sb.h - k(K::SubscriptTopMax));
            if !b.glyph {
                sub_shift = sub_shift.max(b.d + k(K::SubscriptBaselineDropMin));
            }
        }
        if let Some(sp) = &sup_box {
            let up = if st.cramped { k(K::SuperscriptShiftUpCramped) } else { k(K::SuperscriptShiftUp) };
            sup_shift = up.max(sp.d + k(K::SuperscriptBottomMin));
            if !b.glyph {
                sup_shift = sup_shift.max(b.h - k(K::SuperscriptBaselineDropMax));
            }
        }
        if let (Some(sb), Some(sp)) = (&sub_box, &sup_box) {
            let gap = (sup_shift - sp.d) - (sb.h - sub_shift);
            if gap < k(K::SubSuperscriptGapMin) {
                sub_shift += k(K::SubSuperscriptGapMin) - gap;
                let lift = k(K::SuperscriptBottomMaxWithSubscript) - (sup_shift - sp.d);
                if lift > 0.0 {
                    sup_shift += lift;
                    sub_shift -= lift;
                }
            }
        }
        let italic = b.italic;
        let bw = b.w;
        let mut out = MBox { w: 0.0, ..MBox::default() };
        out.h = b.h;
        out.d = b.d;
        out.put(b, 0.0, 0.0);
        let mut right = bw;
        if let Some(sp) = sup_box {
            let x = bw + if op { 0.0 } else { italic };
            right = right.max(x + sp.w);
            out.put(sp, x, sup_shift);
        }
        if let Some(sb) = sub_box {
            let x = bw - if op { italic } else { 0.0 };
            right = right.max(x + sb.w);
            out.put(sb, x, -sub_shift);
        }
        out.w = right + k(K::SpaceAfterScript);
        Ok(out)
    }

    fn limits(&mut self, b: MBox, sub: Option<&[Node]>, sup: Option<&[Node]>, st: Style) -> Result<MBox, MathError> {
        let s = st.scale();
        let f = self.f;
        let k = |c: K| f.k(c) * s;
        let upper = sup.map(|n| self.list(n, st.sup())).transpose()?;
        let lower = sub.map(|n| self.list(n, st.sub())).transpose()?;
        let w = b.w.max(upper.as_ref().map_or(0.0, |u| u.w)).max(lower.as_ref().map_or(0.0, |l| l.w));
        let italic = b.italic;
        let (bh, bd, bw) = (b.h, b.d, b.w);
        let mut out = MBox { w, h: bh, d: bd, ..MBox::default() };
        out.put(b, (w - bw) / 2.0, 0.0);
        if let Some(u) = upper {
            let y = bh + (k(K::UpperLimitGapMin) + u.d).max(k(K::UpperLimitBaselineRiseMin));
            let x = (w - u.w) / 2.0 + italic / 2.0;
            out.put(u, x, y);
        }
        if let Some(l) = lower {
            let y = bd + (k(K::LowerLimitGapMin) + l.h).max(k(K::LowerLimitBaselineDropMin));
            let x = (w - l.w) / 2.0 - italic / 2.0;
            out.put(l, x, -y);
        }
        Ok(out)
    }

    fn frac(&mut self, num: &[Node], den: &[Node], rule: bool, size: Size, delims: Option<(char, char)>, st: Style) -> Result<MBox, MathError> {
        let st = match size {
            Size::Auto => st,
            Size::Display => Style::DISPLAY,
            Size::Text => Style::TEXT,
        };
        let s = st.scale();
        let f = self.f;
        let k = |c: K| f.k(c) * s;
        let d = st.display();
        let n = self.list(num, st.num())?;
        let m = self.list(den, st.den())?;
        let axis = k(K::AxisHeight);
        let (mut up, mut down);
        let mut out = MBox::default();
        let pad = 0.12 * s;
        let w = n.w.max(m.w);
        if rule {
            let t = k(K::FractionRuleThickness);
            up = if d { k(K::FractionNumeratorDisplayStyleShiftUp) } else { k(K::FractionNumeratorShiftUp) };
            down = if d { k(K::FractionDenominatorDisplayStyleShiftDown) } else { k(K::FractionDenominatorShiftDown) };
            let gn = if d { k(K::FractionNumDisplayStyleGapMin) } else { k(K::FractionNumeratorGapMin) };
            let gd = if d { k(K::FractionDenomDisplayStyleGapMin) } else { k(K::FractionDenominatorGapMin) };
            up = up.max(axis + t / 2.0 + gn + n.d);
            down = down.max(m.h + gd - (axis - t / 2.0));
            out.items.push(MBox::rule(pad, axis - t / 2.0, w, t));
            out.h = axis + t / 2.0;
            out.d = -(axis - t / 2.0);
        } else {
            up = if d { k(K::StackTopDisplayStyleShiftUp) } else { k(K::StackTopShiftUp) };
            down = if d { k(K::StackBottomDisplayStyleShiftDown) } else { k(K::StackBottomShiftDown) };
            let gap = if d { k(K::StackDisplayStyleGapMin) } else { k(K::StackGapMin) };
            let have = (up - n.d) - (m.h - down);
            if have < gap {
                up += (gap - have) / 2.0;
                down += (gap - have) / 2.0;
            }
        }
        let (nw, mw) = (n.w, m.w);
        out.put(n, pad + (w - nw) / 2.0, up);
        out.put(m, pad + (w - mw) / 2.0, -down);
        out.w = w + 2.0 * pad;
        match delims {
            Some((l, r)) => self.fence(Some(l), out, Some(r), st),
            None => Ok(out),
        }
    }

    /// A body between two delimiters as tall as it needs.
    fn fence(&mut self, l: Option<char>, inner: MBox, r: Option<char>, st: Style) -> Result<MBox, MathError> {
        let s = st.scale();
        let axis = self.f.k(K::AxisHeight) * s;
        let reach = (inner.h - axis).max(inner.d + axis);
        let target = (reach * 2.0 * 0.901).max(reach * 2.0 - 0.5 * s);
        let lb = self.delim(l, target, s)?;
        let rb = self.delim(r, target, s)?;
        let mut out = MBox::default();
        let (lw, iw) = (lb.w, inner.w);
        out.put(lb, 0.0, 0.0);
        out.put(inner, lw, 0.0);
        let rw = rb.w;
        out.put(rb, lw + iw, 0.0);
        out.w = lw + iw + rw;
        Ok(out)
    }

    fn sqrt(&mut self, index: Option<&[Node]>, body: &[Node], st: Style) -> Result<MBox, MathError> {
        let s = st.scale();
        let f = self.f;
        let k = |c: K| f.k(c) * s;
        let b = self.list(body, st.cramp())?;
        let mut gap = if st.display() { k(K::RadicalDisplayStyleVerticalGap) } else { k(K::RadicalVerticalGap) };
        let t = k(K::RadicalRuleThickness);
        let target = b.h + b.d + gap + t;
        let mut rad = self.stretch('√', target, s)?;
        rad.glyph = false;
        let total = rad.h + rad.d;
        if total > target {
            gap += (total - target) / 2.0;
        }
        let top = b.h + gap + t;
        let dy = top - rad.h;
        let (rw, bw) = (rad.w, b.w);
        let mut out = MBox::default();
        let mut x0 = 0.0;
        if let Some(index) = index {
            let ib = self.list(index, Style { level: 3, cramped: false })?;
            let raise = f.k(K::RadicalDegreeBottomRaisePercent) / 100.0 * total;
            let before = k(K::RadicalKernBeforeDegree);
            let after = k(K::RadicalKernAfterDegree);
            let iw = ib.w;
            out.put(ib, before, dy - rad.d + raise);
            x0 = (before + iw + after).max(0.0);
        }
        out.put(rad, x0, dy);
        out.items.push(MBox::rule(x0 + rw, top - t, bw, t));
        out.put(b, x0 + rw, 0.0);
        out.h = out.h.max(top + k(K::RadicalExtraAscender));
        out.w = x0 + rw + bw;
        Ok(out)
    }

    fn accent(&mut self, ch: char, body: &[Node], st: Style) -> Result<MBox, MathError> {
        let s = st.scale();
        let f = self.f;
        let b = self.list(body, st.cramp())?;
        let a = self.char_box(ch, s)?;
        let attach = if b.glyph { b.accent.unwrap_or(b.w / 2.0) } else { b.w / 2.0 };
        let a_attach = a.accent.unwrap_or(a.w / 2.0);
        let base_h = f.k(K::AccentBaseHeight) * s;
        let lift = b.h - b.h.min(base_h);
        let (w, italic, glyph_acc) = (b.w, b.italic, b.accent);
        let mut out = MBox { w, h: b.h, d: b.d, italic, ..MBox::default() };
        let glyph = b.glyph;
        out.put(b, 0.0, 0.0);
        out.put(a, attach - a_attach, lift);
        out.glyph = glyph;
        out.accent = glyph_acc;
        Ok(out)
    }

    fn matrix(&mut self, kind: Matrix, rows: &[Vec<Vec<Node>>], st: Style) -> Result<MBox, MathError> {
        let cell_style = if st.script_level() { st } else { Style::TEXT };
        let s = st.scale();
        let ncols = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mut cells: Vec<Vec<MBox>> = Vec::new();
        for row in rows {
            let mut boxes = Vec::new();
            for cell in row {
                boxes.push(self.list(cell, cell_style)?);
            }
            cells.push(boxes);
        }
        let mut widths = vec![0.0f64; ncols];
        for row in &cells {
            for (i, c) in row.iter().enumerate() {
                if let Some(w) = widths.get_mut(i) {
                    *w = w.max(c.w);
                }
            }
        }
        let (strut_h, strut_d) = (0.84 * s, 0.36 * s);
        let sep = 1.0 * s;
        let left = kind == Matrix::Cases;
        let mut out = MBox::default();
        let mut y = 0.0;
        for row in cells {
            let h = row.iter().map(|c| c.h).fold(strut_h, f64::max);
            let d = row.iter().map(|c| c.d).fold(strut_d, f64::max);
            y -= h;
            let mut x = 0.0;
            for (i, c) in row.into_iter().enumerate() {
                let cw = widths.get(i).copied().unwrap_or(0.0);
                let dx = if left { 0.0 } else { (cw - c.w) / 2.0 };
                out.put(c, x + dx, y);
                x += cw + sep;
            }
            y -= d;
        }
        let total = -y;
        let axis = self.f.k(K::AxisHeight) * s;
        let lift = total / 2.0 + axis;
        out.shift(0.0, lift);
        out.h = lift;
        out.d = total - lift;
        out.w = widths.iter().sum::<f64>() + sep * (ncols.saturating_sub(1)) as f64;
        let (l, r) = match kind {
            Matrix::Plain => return Ok(out),
            Matrix::Paren => ('(', ')'),
            Matrix::Bracket => ('[', ']'),
            Matrix::Brace => ('{', '}'),
            Matrix::Bar => ('|', '|'),
            Matrix::DoubleBar => ('‖', '‖'),
            Matrix::Cases => {
                return self.fence(Some('{'), out, None, st);
            }
        };
        self.fence(Some(l), out, Some(r), st)
    }
}

/// TeX's space between two atoms (The TeXbook, chapter 18): none, or a
/// thin, medium or thick space — 3, 4 or 5 mu, 18 mu to the em — the ones
/// marked negative only in display and text styles.
const SPACES: [[i8; 8]; 8] = [
    // Ord Op Bin Rel Open Close Punct Inner
    [0, 1, -2, -3, 0, 0, 0, -1],
    [1, 1, 0, -3, 0, 0, 0, -1],
    [-2, -2, 0, 0, -2, 0, 0, -2],
    [-3, -3, 0, 0, -3, 0, 0, -3],
    [0, 0, 0, 0, 0, 0, 0, 0],
    [0, 1, -2, -3, 0, 0, 0, -1],
    [-1, -1, 0, -1, -1, -1, -1, -1],
    [-1, 1, -2, -3, -1, 0, -1, -1],
];

fn space(a: Class, b: Class, st: Style) -> f64 {
    let n = SPACES[a as usize][b as usize];
    if n < 0 && st.script_level() {
        return 0.0;
    }
    match n.unsigned_abs() {
        1 => 3.0 / 18.0,
        2 => 4.0 / 18.0,
        3 => 5.0 / 18.0,
        _ => 0.0,
    }
}

/// The formula laid out in `style`.
pub(crate) fn typeset(nodes: &[Node], style: Style) -> Result<MBox, MathError> {
    let mut ctx = Ctx { f: font(), glyphs: 0 };
    ctx.list(nodes, style)
}
