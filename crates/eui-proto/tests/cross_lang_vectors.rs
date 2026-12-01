//! Canonical cross-language wire vectors for EUI protocol 11 (`spec/vectors/protocol-11.json`).
//!
//! `eui-proto` is the source of truth for the wire format. This test checks that
//! the committed vector file matches `eui-proto` byte for byte; the six server
//! SDKs in `clients/eui-{ruby,python,php,node,go,rust}` run their own decoders
//! and encoders against the exact same file.
//!
//! Regenerate after an intentional wire change with:
//! `EUI_WRITE_VECTORS=1 cargo test -p eui-proto --test cross_lang_vectors`
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::arithmetic_side_effects)]

use eui_proto::*;
use std::path::PathBuf;

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn unhex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

struct Vector {
    name: &'static str,
    protocol: u32,
    pipe_only: bool,
    frame: Frame,
}

fn build_vectors() -> Vec<Vector> {
    let vp = Viewport { width: 1280, height: 720, scale: 200, mode: ThemeMode::Dark, density: Density::Cozy, font_scale: 100 };

    let grad = Gradient::new(
        Gradient::TO_BOTTOM_RIGHT,
        &[GradientStop { color: ColorRef::role(9), at: 0 }, GradientStop { color: ColorRef::literal(1), at: 128 }, GradientStop { color: ColorRef::role(10), at: 255 }],
    )
    .unwrap();

    let style_v7 = StyleRecord {
        display: Display::Column,
        gap: 17,
        padding: [13, 14, 15, 16],
        bg: ColorRef::gradient(1),
        position: Position::AbsoluteEnd,
        animation: ANIMATION_PULSE | ANIMATION_BOUNCE,
        ..Default::default()
    };

    let score_tree = Subtree {
        nodes: vec![FlatNode { kind: NodeKind::Score, id: 1, style: 1, key: 0, text: None, props: (0, 1), handlers: (0, 4), child_count: 0 }],
        props: vec![(1, Value::Str("{ c'4 d' e' f' }".into()))],
        handlers: vec![(EventKind::Midi, Handler::Server(2)), (EventKind::ScorePick, Handler::Server(3)), (EventKind::ScoreInfo, Handler::Server(4)), (EventKind::ScoreEdit, Handler::Server(5))],
    };

    vec![
        Vector { name: "hello_v11_fresh", protocol: 11, pipe_only: false, frame: Frame::Hello(Hello { version: PROTOCOL_VERSION, viewport: vp, granted: caps::ALL, resume: None }) },
        Vector {
            name: "hello_v11_adopt",
            protocol: 5,
            pipe_only: false,
            frame: Frame::Hello(Hello { version: PROTOCOL_VERSION, viewport: vp, granted: caps::MIDI, resume: Some(Offer::Adopt([0xAB; 32])) }),
        },
        Vector { name: "welcome_v11_adopted", protocol: 5, pipe_only: false, frame: Frame::Welcome(Welcome { version: PROTOCOL_VERSION, session: [0x11; 16], start: Start::Adopted }) },
        Vector {
            name: "batch_gradient_and_style_v7",
            protocol: 7,
            pipe_only: false,
            frame: Frame::Batch(Batch { seq: 1, ops: vec![Op::DefColor { id: 1, rgba: 0x3366_99FF }, Op::DefGradient { id: 1, gradient: grad }, Op::DefStyle { id: 1, record: style_v7 }] }),
        },
        Vector { name: "batch_style_downgraded_v6", protocol: 6, pipe_only: false, frame: Frame::Batch(Batch { seq: 2, ops: vec![Op::DefStyle { id: 2, record: style_v7.for_protocol(6) }] }) },
        Vector { name: "batch_style_downgraded_v5", protocol: 5, pipe_only: false, frame: Frame::Batch(Batch { seq: 3, ops: vec![Op::DefStyle { id: 3, record: style_v7.for_protocol(5) }] }) },
        Vector {
            name: "batch_mount_score_v11",
            protocol: 10,
            pipe_only: false,
            frame: Frame::Batch(Batch {
                seq: 4,
                ops: vec![
                    Op::DefAtom { id: 1, value: "src".into() },
                    Op::DefAtom { id: 2, value: "on_midi".into() },
                    Op::DefAtom { id: 3, value: "on_pick".into() },
                    Op::DefAtom { id: 4, value: "on_info".into() },
                    Op::DefAtom { id: 5, value: "on_edit".into() },
                    Op::DefStyle { id: 1, record: StyleRecord::default() },
                    Op::Mount(score_tree),
                ],
            }),
        },
        Vector {
            name: "event_midi_v9",
            protocol: 9,
            pipe_only: false,
            frame: Frame::Event(EventFrame {
                node: 1,
                event: EventKind::Midi,
                name: 2,
                payload: Value::List(vec![Value::List(vec![Value::Int(0), Value::Int(0x90), Value::Int(60), Value::Int(100)])]),
            }),
        },
        Vector {
            name: "event_score_edit_v10",
            protocol: 10,
            pipe_only: false,
            frame: Frame::Event(EventFrame {
                node: 1,
                event: EventKind::ScoreEdit,
                name: 5,
                payload: Value::List(vec![Value::List(vec![Value::Int(0), Value::Int(0), Value::Int(2), Value::Int(0), Value::Int(4)])]),
            }),
        },
        Vector { name: "pipe_fetch_v8", protocol: 8, pipe_only: true, frame: Frame::Fetch { hash: [0x22; 32], cap: 65_536 } },
        Vector { name: "pipe_asset_v8", protocol: 8, pipe_only: true, frame: Frame::Asset(AssetChunk { hash: [0x22; 32], seq: 0, flag: Chunked::Last, bytes: b"eui-asset".to_vec() }) },
    ]
}

fn render_json(vectors: &[Vector]) -> String {
    let mut out = String::from("{\n");
    out.push_str(&format!("  \"protocol_version\": {},\n", PROTOCOL_VERSION));
    out.push_str(&format!("  \"caps_all\": {},\n", caps::ALL));
    out.push_str("  \"frames\": [\n");
    for (i, v) in vectors.iter().enumerate() {
        let encoded = v.frame.encode();
        let comma = if i + 1 == vectors.len() { "" } else { "," };
        out.push_str(&format!("    {{\"name\": \"{}\", \"protocol\": {}, \"pipe_only\": {}, \"hex\": \"{}\"}}{}\n", v.name, v.protocol, v.pipe_only, hex(&encoded), comma));
    }
    out.push_str("  ]\n}\n");
    out
}

fn vectors_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/vectors/protocol-11.json")
}

#[test]
fn protocol_11_vectors_round_trip_and_match_committed_file() {
    let vectors = build_vectors();
    for v in &vectors {
        let bytes = v.frame.encode();
        if v.pipe_only {
            assert!(Frame::decode(&bytes).is_err(), "{} must be rejected on a socket", v.name);
            assert_eq!(Frame::decode_pipe(&bytes).unwrap(), v.frame, "pipe round-trip failed for {}", v.name);
        } else {
            assert_eq!(Frame::decode(&bytes).unwrap(), v.frame, "socket round-trip failed for {}", v.name);
            assert_eq!(Frame::decode_pipe(&bytes).unwrap(), v.frame, "pipe round-trip failed for {}", v.name);
        }
    }

    let expected = render_json(&vectors);
    let path = vectors_path();
    if std::env::var_os("EUI_WRITE_VECTORS").is_some() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, &expected).unwrap();
    }
    let committed = std::fs::read_to_string(&path).expect("spec/vectors/protocol-11.json must exist; run with EUI_WRITE_VECTORS=1");
    assert_eq!(committed, expected, "spec/vectors/protocol-11.json drifted from eui-proto");

    // Verify every hex entry in the committed file decodes back cleanly.
    for line in committed.lines() {
        if let Some(rest) = line.split("\"hex\": \"").nth(1) {
            if let Some(h) = rest.split('"').next() {
                let raw = unhex(h);
                assert!(Frame::decode_pipe(&raw).is_ok());
            }
        }
    }
}
