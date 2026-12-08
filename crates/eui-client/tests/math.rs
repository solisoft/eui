//! Spec 03 §1.5: a formula the client typesets.
//!
//! The server sends the source; the client sets it with `eui-math`, the
//! engine the catalogue's `math()` runs for an older client, draws exactly
//! what that engine draws, takes the formula's ink box, and reports its
//! baseline so a row of text and formulas lines up.
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::arithmetic_side_effects)]

use eui_client::Driver;
use eui_proto::*;

const A_SRC: u32 = 1;
const A_DISPLAY: u32 = 2;
const A_SIZE: u32 = 3;
const A_COLOUR: u32 = 4;
const A_PATHS: u32 = 5;

const W: f32 = 600.0;
const SUM: &str = "\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}";

fn atoms() -> Vec<Op> {
    vec![
        Op::DefAtom { id: A_SRC, value: "src".into() },
        Op::DefAtom { id: A_DISPLAY, value: "display".into() },
        Op::DefAtom { id: A_SIZE, value: "size".into() },
        Op::DefAtom { id: A_COLOUR, value: "colour".into() },
        Op::DefAtom { id: A_PATHS, value: "paths".into() },
    ]
}

/// A column `W` wide holding one `math` (node 2) with `props`.
fn driver(props: Vec<(u32, Value)>) -> Driver {
    let mut t = Subtree::default();
    t.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 1 });
    let n = props.len() as u32;
    t.nodes.push(FlatNode { kind: NodeKind::Math, id: 2, style: 0, key: 0, text: None, props: (0, n), handlers: (0, 0), child_count: 0 });
    t.props = props;
    let mut ops = atoms();
    ops.push(Op::DefStyle { id: 1, record: StyleRecord { display: Display::Column, align_items: AlignItems::Start, width: Dim::Px(W as u16), ..Default::default() } });
    ops.push(Op::Mount(t));
    let mut d = Driver::new(W, 900.0, 1.0, 0);
    d.handle_frame(Frame::Welcome(Welcome { version: PROTOCOL_VERSION, session: [0u8; 16], start: Start::Fresh }));
    assert_eq!(d.handle_frame(Frame::Batch(Batch { seq: 1, ops })), vec![Frame::Ack { seq: 1 }]);
    d
}

fn set(d: &mut Driver, seq: u64, atom: u32, value: Value) {
    let out = d.handle_frame(Frame::Batch(Batch { seq, ops: vec![Op::SetProp { node: 2, prop: atom, value }] }));
    assert_eq!(out, vec![Frame::Ack { seq }]);
}

fn rect(d: &Driver, id: u32) -> eui_layout::Rect {
    let ix = d.session().lookup(id).unwrap();
    d.layout().rect(ix).unwrap()
}

/// The catalogue's paths for a formula: the reference a client's drawing is
/// held to.
fn catalogue(src: &str, display: bool, size: f64) -> eui_math::Formula {
    eui_math::typeset(src, &eui_math::Options { display, size }).unwrap()
}

fn catalogue_paths(f: &eui_math::Formula) -> Vec<Value> {
    let ink = Value::Str("text.default".into());
    f.paths
        .iter()
        .map(|p| match p {
            eui_math::Path::Rect([x, y, w, h]) => Value::List(vec![Value::Int(1), ink.clone(), Value::Float(*x), Value::Float(*y), Value::Float(*w), Value::Float(*h), Value::Int(0)]),
            eui_math::Path::Fill(cmds) => {
                let mut out = vec![Value::Int(5), ink.clone()];
                let mut k = 0;
                while k < cmds.len() {
                    let c = cmds[k];
                    out.push(Value::Int(c as i64));
                    let args = match c as i64 {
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
        })
        .collect()
}

#[test]
fn the_math_kind_round_trips_as_a_leaf() {
    assert_eq!(NodeKind::from_u8(0x13).unwrap(), NodeKind::Math);
    assert_eq!(NodeKind::Math.to_u8(), 0x13);
    assert!(NodeKind::Math.is_leaf());
    assert!(!NodeKind::Math.is_inert());
    assert_eq!(PROTOCOL_VERSION, 12);
}

#[test]
fn a_formula_takes_its_ink_box_and_reports_its_baseline() {
    let mut d = driver(vec![(A_SRC, Value::Str(SUM.into())), (A_DISPLAY, Value::Bool(true)), (A_SIZE, Value::Int(20))]);
    d.paint(W as u32, 900);
    let f = catalogue(SUM, true, 20.0);
    let r = rect(&d, 2);
    assert!((r.w - f.width as f32).abs() < 0.01, "{} vs {}", r.w, f.width);
    assert!((r.h - (f.height + f.depth) as f32).abs() < 0.01, "{} vs {}", r.h, f.height + f.depth);
    let ix = d.session().lookup(2).unwrap();
    let baseline = d.layout().baseline(ix).unwrap();
    assert!((baseline - f.height as f32).abs() < 0.01, "{baseline} vs {}", f.height);
}

#[test]
fn a_formula_is_drawn_from_the_catalogues_paths() {
    // The same paths on a `canvas` the size the formula laid itself out at:
    // the two pictures must be one.
    let mut d = driver(vec![(A_SRC, Value::Str(SUM.into())), (A_DISPLAY, Value::Bool(true)), (A_SIZE, Value::Int(20))]);
    let mine = d.paint(W as u32, 900);
    let r = rect(&d, 2);

    let mut t = Subtree::default();
    t.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 1 });
    t.nodes.push(FlatNode { kind: NodeKind::Canvas, id: 2, style: 2, key: 0, text: None, props: (0, 1), handlers: (0, 0), child_count: 0 });
    t.props.push((A_PATHS, Value::List(catalogue_paths(&catalogue(SUM, true, 20.0)))));
    let mut c = Driver::new(W, 900.0, 1.0, 0);
    c.handle_frame(Frame::Welcome(Welcome { version: PROTOCOL_VERSION, session: [0u8; 16], start: Start::Fresh }));
    let mut ops = atoms();
    ops.push(Op::DefStyle { id: 1, record: StyleRecord { display: Display::Column, align_items: AlignItems::Start, width: Dim::Px(W as u16), ..Default::default() } });
    ops.push(Op::DefStyle { id: 2, record: StyleRecord { width: Dim::Px(r.w.ceil() as u16), height: Dim::Px(r.h.ceil() as u16), ..Default::default() } });
    ops.push(Op::Mount(t));
    c.handle_frame(Frame::Batch(Batch { seq: 1, ops }));
    let theirs = c.paint(W as u32, 900);
    assert!(!mine.quads.is_empty(), "the formula drew nothing");
    assert_eq!(mine.quads, theirs.quads, "a client-typeset formula draws what the catalogue draws");
}

#[test]
fn only_what_sets_the_formula_typesets_it_again() {
    let mut d = driver(vec![(A_SRC, Value::Str("x^2".into())), (A_SIZE, Value::Int(16))]);
    d.paint(W as u32, 900);
    let first = d.maths_typeset();
    assert_eq!(first, 1);
    let before = d.paint(W as u32, 900);
    set(&mut d, 2, A_COLOUR, Value::Str("accent.base".into()));
    let recoloured = d.paint(W as u32, 900);
    assert_eq!(d.maths_typeset(), first, "a new colour repaints the formula kept");
    assert_ne!(before.quads, recoloured.quads, "and the ink changed");
    set(&mut d, 3, A_SIZE, Value::Int(24));
    d.paint(W as u32, 900);
    assert_eq!(d.maths_typeset(), first + 1, "a new size sets it again");
    let w24 = rect(&d, 2).w;
    set(&mut d, 4, A_SRC, Value::Str("x^{2}+y".into()));
    d.paint(W as u32, 900);
    assert_eq!(d.maths_typeset(), first + 2, "so does a new source");
    assert!(rect(&d, 2).w > w24, "and the box follows it");
}

#[test]
fn a_formula_without_a_size_is_set_at_its_text_size() {
    // The math node's style asks for the 24 px step of the type scale: a
    // formula with no `size` of its own is set at it, not at eui-math's
    // fallback of 16.
    let mut t = Subtree::default();
    t.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 1 });
    t.nodes.push(FlatNode { kind: NodeKind::Math, id: 2, style: 2, key: 0, text: None, props: (0, 1), handlers: (0, 0), child_count: 0 });
    t.props = vec![(A_SRC, Value::Str("a+b".into()))];
    let mut ops = atoms();
    ops.push(Op::DefStyle { id: 1, record: StyleRecord { display: Display::Column, align_items: AlignItems::Start, width: Dim::Px(W as u16), ..Default::default() } });
    ops.push(Op::DefStyle { id: 2, record: StyleRecord { font_size: 5, ..Default::default() } });
    ops.push(Op::Mount(t));
    let mut d = Driver::new(W, 900.0, 1.0, 0);
    d.handle_frame(Frame::Welcome(Welcome { version: PROTOCOL_VERSION, session: [0u8; 16], start: Start::Fresh }));
    d.handle_frame(Frame::Batch(Batch { seq: 1, ops }));
    let frame = d.paint(W as u32, 900);
    let at24 = catalogue("a+b", false, 24.0);
    let r = rect(&d, 2);
    assert!((r.w - at24.width as f32).abs() < 0.01, "{} vs {} at 24 px", r.w, at24.width);
    assert!(!frame.quads.is_empty());
    assert_eq!(d.maths_typeset(), 1, "layout and paint set it once, at the same size");
}

#[test]
fn a_refused_formula_takes_no_room_and_draws_nothing() {
    let mut d = driver(vec![(A_SRC, Value::Str("x + \\foo".into())), (A_SIZE, Value::Int(20))]);
    let frame = d.paint(W as u32, 900);
    let r = rect(&d, 2);
    assert_eq!((r.w, r.h), (0.0, 0.0));
    assert!(frame.quads.is_empty(), "{} quads", frame.quads.len());
    set(&mut d, 2, A_SRC, Value::Str("x".into()));
    assert!(!d.paint(W as u32, 900).quads.is_empty(), "a source fixed is drawn");
}

#[test]
fn a_row_on_baselines_sets_a_formula_on_the_line_of_its_text() {
    // text · math · text, aligned on baselines (04 §4.5).
    let mut t = Subtree::default();
    t.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 3 });
    t.nodes.push(FlatNode { kind: NodeKind::Text, id: 3, style: 0, key: 0, text: Some(TextRef::Inline("so".into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
    t.nodes.push(FlatNode { kind: NodeKind::Math, id: 2, style: 0, key: 0, text: None, props: (0, 3), handlers: (0, 0), child_count: 0 });
    t.nodes.push(FlatNode { kind: NodeKind::Text, id: 4, style: 0, key: 0, text: Some(TextRef::Inline("holds".into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
    t.props = vec![(A_SRC, Value::Str("\\frac{a}{b}".into())), (A_DISPLAY, Value::Bool(true)), (A_SIZE, Value::Int(24))];
    let mut ops = atoms();
    ops.push(Op::DefStyle { id: 1, record: StyleRecord { display: Display::Row, align_items: AlignItems::Baseline, width: Dim::Px(W as u16), ..Default::default() } });
    ops.push(Op::Mount(t));
    let mut d = Driver::new(W, 900.0, 1.0, 0);
    d.handle_frame(Frame::Welcome(Welcome { version: PROTOCOL_VERSION, session: [0u8; 16], start: Start::Fresh }));
    d.handle_frame(Frame::Batch(Batch { seq: 1, ops }));
    d.paint(W as u32, 900);
    let line = |id: u32| {
        let ix = d.session().lookup(id).unwrap();
        d.layout().rect(ix).unwrap().y + d.layout().baseline(ix).unwrap()
    };
    let (before, formula, after) = (line(3), line(2), line(4));
    assert!((before - formula).abs() < 0.5 && (after - formula).abs() < 0.5, "{before} {formula} {after}");
    assert!(rect(&d, 2).y < rect(&d, 3).y, "the fraction stands above the text's top");
}

/// 03 §1.5.4 and 10 §1 "Formulas": the largest formula the limits allow — a
/// 16 × 16 matrix of fractions, near the 4 KiB source cap — typeset by the
/// client in under 4 ms. Timed in a release build; a debug build only
/// reports.
#[test]
fn the_largest_formula_is_typeset_inside_its_budget() {
    let row = (0..16).map(|j| format!("\\frac{{a_{j}}}{{b}}")).collect::<Vec<_>>().join("&");
    let src = format!("\\begin{{pmatrix}}{}\\end{{pmatrix}}", vec![row; 16].join("\\\\"));
    assert!(src.len() <= 4096, "{} bytes", src.len());
    let mut best = f64::MAX;
    for _ in 0..5 {
        let mut d = driver(vec![(A_SRC, Value::Str(src.clone())), (A_DISPLAY, Value::Bool(true)), (A_SIZE, Value::Int(16))]);
        let t = std::time::Instant::now();
        d.paint(W as u32, 900);
        best = best.min(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(d.maths_typeset(), 1);
        assert!(rect(&d, 2).w > 0.0, "the largest formula was refused");
    }
    let alone = {
        let mut b = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let _ = catalogue(&src, true, 16.0);
            b = b.min(t.elapsed().as_secs_f64() * 1e3);
        }
        b
    };
    eprintln!("math timing: {} bytes typeset in {alone:.2} ms; laid out and painted with the page in {best:.2} ms", src.len());
    if !cfg!(debug_assertions) {
        assert!(alone < 4.0, "{alone:.2} ms, past the 4 ms a formula may take");
    }
}
