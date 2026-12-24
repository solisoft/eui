//! Spec 03 §1.5: a formula the client typesets.
//!
//! A `math` carries its source in the LaTeX subset, and the client sets it
//! with `eui-math` — the engine the catalogue's `math()` runs on the server
//! for an older client, held to it by that crate's golden tests — so a
//! formula is one picture on every screen. This module keeps the formulas,
//! answers layout for one's box, and hands the painter its paths in their
//! colour.
//!
//! A formula is kept by what sets it — the source, the style and the size —
//! and by nothing that only redraws it: a new `colour` repaints the one kept.

#[cfg(feature = "math")]
mod imp {
    use std::collections::HashMap;
    use std::sync::Arc;

    use eui_math::{Formula, Options, Path};
    use eui_proto::Value;
    use eui_tree::MathProps;

    /// Formulas kept. A page of mathematics shows dozens; past this many the
    /// whole set is dropped and typeset again as the page asks.
    const KEEP: usize = 256;

    /// What sets a formula. The size is kept in quarter pixels, so a size that
    /// differs only in noise is the same formula.
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    struct Key {
        src: String,
        display: bool,
        size: i64,
    }

    /// The formulas this client set, and the ones it refused.
    #[derive(Debug, Default)]
    pub struct Maths {
        kept: HashMap<Key, Option<Arc<Formula>>>,
        /// Formulas typeset in this session: how a test tells a kept one from a
        /// new one.
        pub typeset: u64,
    }

    impl Maths {
        /// The formula for these props, typeset now if it is not kept. `None`
        /// for a source `eui-math` refuses (03 §1.5.3): it takes no room and
        /// draws nothing — the catalogue's `math()` throws on the server before
        /// such a source is ever sent, so only a hand-written tree reaches it.
        pub fn formula(&mut self, p: &MathProps<'_>) -> Option<Arc<Formula>> {
            let key = Key { src: p.src.to_owned(), display: p.display, size: (p.size * 4.0).round() as i64 };
            if let Some(kept) = self.kept.get(&key) {
                return kept.clone();
            }
            if self.kept.len() >= KEEP {
                self.kept.clear();
            }
            self.typeset += 1;
            let set = eui_math::typeset(p.src, &Options { display: p.display, size: f64::from(p.size) }).ok().map(Arc::new);
            self.kept.insert(key, set.clone());
            set
        }
    }

    /// A formula's box for layout: width, height above the baseline, depth
    /// below it, px.
    pub fn extent(f: &Formula) -> (f32, f32, f32) {
        (f.width as f32, f.height as f32, f.depth as f32)
    }

    /// A formula as canvas paths (03 §1.1, kinds `1` and `5`) in `ink`, from
    /// the top left of its ink box.
    pub fn paths(f: &Formula, ink: &Value) -> Vec<Value> {
        f.paths.iter().map(|p| path_value(p, ink)).collect()
    }

    fn path_value(p: &Path, ink: &Value) -> Value {
        match p {
            Path::Rect([x, y, w, h]) => Value::List(vec![Value::Int(1), ink.clone(), Value::Float(*x), Value::Float(*y), Value::Float(*w), Value::Float(*h), Value::Int(0)]),
            Path::Fill(cmds) => {
                let mut out = Vec::with_capacity(cmds.len() + 2);
                out.push(Value::Int(5));
                out.push(ink.clone());
                let mut k = 0;
                while let Some(c) = cmds.get(k) {
                    out.push(Value::Int(*c as i64));
                    let args = match *c as i64 {
                        0 | 1 => 2,
                        2 => 4,
                        3 => 6,
                        _ => 0,
                    };
                    out.extend(cmds.iter().skip(k + 1).take(args).map(|v| Value::Float(*v)));
                    k += 1 + args;
                }
                Value::List(out)
            }
        }
    }
}

#[cfg(feature = "math")]
pub use imp::{extent, paths, Maths};

#[cfg(not(feature = "math"))]
mod stub {
    use std::sync::Arc;

    use eui_proto::Value;
    use eui_tree::MathProps;

    /// Empty placeholder when the `math` feature is disabled.
    #[derive(Debug)]
    pub struct Formula;

    /// No-op formula cache when the `math` feature is disabled.
    #[derive(Debug, Default)]
    pub struct Maths {
        /// Always zero without the `math` feature.
        pub typeset: u64,
    }

    impl Maths {
        /// Always returns `None` when the `math` feature is disabled.
        pub fn formula(&mut self, _p: &MathProps<'_>) -> Option<Arc<Formula>> {
            None
        }
    }

    /// Zero extent when the `math` feature is disabled.
    pub fn extent(_f: &Formula) -> (f32, f32, f32) {
        (0.0, 0.0, 0.0)
    }

    /// Empty path list when the `math` feature is disabled.
    pub fn paths(_f: &Formula, _ink: &Value) -> Vec<Value> {
        Vec::new()
    }
}

#[cfg(not(feature = "math"))]
pub use stub::{extent, paths, Maths};
