//! EUI math: a formula in a subset of LaTeX, typeset into canvas fills (03
//! §1.1, kinds `1` and `5`) and SVG — the engine behind the `math` node (spec
//! 03 §1.5, lang #1261). One font, STIX Two Math, carried as the outlines and
//! metrics the subset can reach (`data/stix-math.bin`, from `xtask
//! math-bin`); its `MATH` table gives every length the layout reads.
//!
//! ```
//! let f = eui_math::typeset(r"\frac{a}{b}", &eui_math::Options { display: true, size: 20.0 }).unwrap();
//! assert!(f.width > 0.0 && f.height > 0.0 && !f.paths.is_empty());
//! ```

// Layout arithmetic is on floats and on the lengths of lists it built itself.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

mod font;
mod layout;
mod parse;

use std::fmt;

pub use layout::MAX_GLYPHS;
pub use parse::{MAX_CELLS, MAX_DEPTH, MAX_SOURCE};

/// How to set a formula.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// As a block (`\displaystyle`), or within a line of text.
    pub display: bool,
    /// The em the formula is set in, in the unit the paths come in (px, pt).
    pub size: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options { display: false, size: 16.0 }
    }
}

/// A canvas path, without its colour.
#[derive(Debug, Clone, PartialEq)]
pub enum Path {
    /// Kind 1: a filled rectangle, `x y w h`.
    Rect([f64; 4]),
    /// Kind 5: a filled outline: commands (0 move, 1 line, 2 quad, 3 cubic,
    /// 4 close), each followed by its coordinates.
    Fill(Vec<f64>),
}

/// A typeset formula, in the unit of [`Options::size`], y down: its ink box
/// is `width` × (`height` + `depth`), its baseline `height` from the top.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    /// Width.
    pub width: f64,
    /// Above the baseline.
    pub height: f64,
    /// Below the baseline.
    pub depth: f64,
    /// What is drawn.
    pub paths: Vec<Path>,
}

/// A formula refused: what, and at which character of the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathError {
    /// What is wrong.
    pub message: String,
    /// Where, counted in characters from 0.
    pub at: usize,
}

impl fmt::Display for MathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "math: {} (at character {})", self.message, self.at)
    }
}

impl std::error::Error for MathError {}

/// Typesets `src` (without `$` delimiters).
pub fn typeset(src: &str, opts: &Options) -> Result<Formula, MathError> {
    let nodes = parse::parse(src)?;
    let style = if opts.display { layout::Style::DISPLAY } else { layout::Style::TEXT };
    let b = layout::typeset(&nodes, style)?;
    let size = if opts.size.is_finite() && opts.size > 0.0 { opts.size } else { 16.0 };
    let f = font::font();
    let mut paths = Vec::with_capacity(b.items.len());
    for it in &b.items {
        match *it {
            layout::Item::Rule { x, y, w, h } => paths.push(Path::Rect([x * size, (b.h - (y + h)) * size, w * size, h * size])),
            layout::Item::Glyph { gid, x, y, scale } => {
                let Some(g) = f.glyph(gid) else { continue };
                if g.outline.is_empty() {
                    continue;
                }
                let mut out = Vec::with_capacity(g.outline.len());
                let mut k = 0;
                while k < g.outline.len() {
                    let c = g.outline[k];
                    out.push(c);
                    let pts = match c as u8 {
                        0 | 1 => 1,
                        2 => 2,
                        3 => 3,
                        _ => 0,
                    };
                    for p in 0..pts {
                        let (px, py) = (g.outline[k + 1 + 2 * p], g.outline[k + 2 + 2 * p]);
                        out.push((x + px * scale) * size);
                        out.push((b.h - (y + py * scale)) * size);
                    }
                    k += 1 + 2 * pts;
                }
                paths.push(Path::Fill(out));
            }
        }
    }
    Ok(Formula { width: b.w * size, height: b.h * size, depth: b.d * size, paths })
}

fn num(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    let s = format!("{r}");
    if s == "-0" {
        "0".to_string()
    } else {
        s
    }
}

/// The formula as an SVG document, in the unit of its size (`pt` for a
/// PDF), filled with `currentColor`.
pub fn svg(f: &Formula) -> String {
    let (w, h) = (f.width, f.height + f.depth);
    let mut d = String::new();
    for p in &f.paths {
        match p {
            Path::Rect([x, y, rw, rh]) => {
                d.push_str(&format!("M{} {}h{}v{}h{}Z", num(*x), num(*y), num(*rw), num(*rh), num(-rw)));
            }
            Path::Fill(cmds) => {
                let mut k = 0;
                while k < cmds.len() {
                    let (letter, pts) = match cmds[k] as u8 {
                        0 => ("M", 1),
                        1 => ("L", 1),
                        2 => ("Q", 2),
                        3 => ("C", 3),
                        _ => ("Z", 0),
                    };
                    d.push_str(letter);
                    let coords: Vec<String> = cmds.iter().skip(k + 1).take(2 * pts).map(|v| num(*v)).collect();
                    d.push_str(&coords.join(" "));
                    k += 1 + 2 * pts;
                }
            }
        }
    }
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><path fill=\"currentColor\" d=\"{d}\"/></svg>", w = num(w), h = num(h), d = d)
}
