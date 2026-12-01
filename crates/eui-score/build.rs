//! Packs `data/smufl.json` — the music glyphs, as the font tools wrote them
//! and the Soli engraver reads them — into the table `glyphs.rs` reads
//! (score #1028): no JSON reader in the engraver, and a third of the bytes.
//!
//! The table: the count of glyphs, then each glyph — its SMuFL name and a
//! zero byte, its advance, its box's count of numbers and the numbers, its
//! anchors' count and each anchor's name, a zero byte and its point, its
//! fill's count of commands, the commands, then each point as the step from
//! the one before. Every number but the commands is a whole count of
//! thousandths of a staff space (the JSON's numbers are rounded to a
//! thousandth), zigzag, seven bits a byte. The build stops on a number that
//! is not a thousandth, or that the engraver would not read back to the bit.

// A build script stops the build on data it cannot pack: a panic is its
// refusal, and the arithmetic is on the lengths of a file in the crate.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::fmt::Write as _;

use serde_json::Value;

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

/// `v` in thousandths, read back to the very number the JSON reader gives.
fn milli(v: f64, at: &str) -> i64 {
    let n = (v * 1000.0).round() as i64;
    assert!((n as f64 / 1000.0).to_bits() == v.to_bits(), "data/smufl.json: {at}: {v} is not a whole thousandth");
    n
}

fn numbers(v: Option<&Value>) -> Vec<f64> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default()
}

fn main() {
    println!("cargo:rerun-if-changed=data/smufl.json");
    println!("cargo:rerun-if-changed=build.rs");
    let text = std::fs::read_to_string("data/smufl.json").expect("data/smufl.json");
    let data: Value = serde_json::from_str(&text).expect("data/smufl.json is JSON");
    let map = data.as_object().expect("data/smufl.json is an object");
    let mut out = Vec::new();
    varint(map.len() as i64, &mut out);
    let mut names = String::new();
    for (name, g) in map {
        let _ = write!(names, "{name} ");
        assert!(!name.contains('\0'));
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        varint(milli(g.get("advance").and_then(Value::as_f64).unwrap_or(0.0), name), &mut out);
        let bbox = numbers(g.get("bbox"));
        varint(bbox.len() as i64, &mut out);
        for v in bbox {
            varint(milli(v, name), &mut out);
        }
        let anchors: Vec<(&String, Vec<f64>)> =
            g.get("anchors").and_then(Value::as_object).map(|a| a.iter().map(|(k, v)| (k, numbers(Some(v)))).filter(|(_, p)| p.len() == 2).collect()).unwrap_or_default();
        varint(anchors.len() as i64, &mut out);
        for (k, p) in anchors {
            out.extend_from_slice(k.as_bytes());
            out.push(0);
            varint(milli(p[0], name), &mut out);
            varint(milli(p[1], name), &mut out);
        }
        let fill = numbers(g.get("fill"));
        let (mut cmds, mut steps) = (Vec::new(), Vec::new());
        let (mut px, mut py) = (0, 0);
        let mut i = 0;
        while i < fill.len() {
            let c = fill[i];
            assert!(c.fract() == 0.0 && (0.0..=4.0).contains(&c), "data/smufl.json: {name}: command {c}");
            cmds.push(c as u8);
            let args = match c as i64 {
                0 | 1 => 2,
                2 => 4,
                3 => 6,
                _ => 0,
            };
            for k in (0..args).step_by(2) {
                let x = milli(fill.get(i + 1 + k).copied().unwrap_or(0.0), name);
                let y = milli(fill.get(i + 2 + k).copied().unwrap_or(0.0), name);
                steps.push(x - px);
                steps.push(y - py);
                (px, py) = (x, y);
            }
            i += 1 + args;
        }
        varint(cmds.len() as i64, &mut out);
        out.extend_from_slice(&cmds);
        for s in steps {
            varint(s, &mut out);
        }
    }
    let dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    std::fs::write(format!("{dir}/smufl.bin"), out).expect("smufl.bin written");
}
