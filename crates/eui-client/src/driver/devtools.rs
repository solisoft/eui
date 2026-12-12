//! Optional, bounded structural snapshots for tools/devtools. The worker
//! already has stderr. No file, network access or changes to the protocol.
use super::{Driver, Input};
use crate::time::{Duration, Instant};
use eui_proto::Frame;
use std::fmt::{Arguments, Write};
use std::sync::atomic::{AtomicU32, Ordering};

const MAX_EVENTS: usize = 64;
const MAX_NODES: usize = 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct Recorder {
    id: u32,
    start: Instant,
    events: String,
    count: usize,
    remaining: usize,
}

impl Recorder {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        Self { id: NEXT.fetch_add(1, Ordering::Relaxed), start: Instant::now(), events: String::new(), count: 0, remaining: MAX_BYTES }
    }

    // Only literal labels, integers and fieldless protocol enums may enter
    // this stream. Never format an Input, a Frame or a property value.
    pub(super) fn event(&mut self, label: Arguments<'_>) {
        if self.count < MAX_EVENTS {
            if self.count != 0 {
                self.events.push(',');
            }
            let _ = write!(self.events, "\"{label}\"");
        }
        self.count = self.count.saturating_add(1);
    }

    pub(super) fn input(&mut self, input: &Input) {
        let name = match input {
            Input::PointerMove(..) => "PointerMove",
            Input::PointerOut => "PointerOut",
            Input::PointerDown(_) => "PointerDown",
            Input::PointerUp(_) => "PointerUp",
            Input::Wheel(..) | Input::WheelStep(..) => "Wheel",
            Input::TouchDown(..) => "TouchDown",
            Input::TouchMove(..) => "TouchMove",
            Input::TouchUp(..) => "TouchUp",
            Input::TouchCancel(_) => "TouchCancel",
            Input::Text(_) => "Text",
            Input::ImePreedit(_) | Input::ImeCommit(_) => "IME",
            Input::Paste(_) => "Paste",
            Input::Key { .. } => "Key",
            Input::Back => "Back",
            Input::Midi(_) => "Midi",
            Input::Resized(..) => "Resize",
            Input::Covered(_) => "Covered",
            Input::Mode(_) => "Mode",
            Input::Unfocused => "Unfocused",
            Input::Refocused => "Refocused",
        };
        self.event(format_args!("{name}"));
    }

    pub(super) fn sent(&mut self, frames: &[Frame]) {
        for frame in frames {
            self.frame("out", frame);
        }
    }

    pub(super) fn frame(&mut self, direction: &str, frame: &Frame) {
        let name = match frame {
            Frame::Batch(b) => return self.event(format_args!("{direction} Batch {}", b.ops.len())),
            Frame::Event(e) => return self.event(format_args!("{direction} {:?} {}", e.event, e.node)),
            Frame::Hello(_) => "Hello",
            Frame::Welcome(_) => "Welcome",
            Frame::Ack { .. } => "Ack",
            Frame::Ping(_) => "Ping",
            Frame::Pong(_) => "Pong",
            Frame::Error { .. } => "Error",
            Frame::Resync => "Resync",
            Frame::Viewport(_) => "Viewport",
            Frame::Upload(_) => "Upload",
            Frame::Blob(_) => "Blob",
            Frame::Fetch { .. } => "Fetch",
            Frame::Asset(_) => "Asset",
        };
        self.event(format_args!("{direction} {name}"));
    }

    fn snapshot(&mut self, d: &Driver, elapsed: Duration, layouts: u64) -> String {
        let session = d.session();
        let mut line = format!(
            r#"EUI-DT1 {{"session":"{}-{}","ms":{},"us":{},"layouts":{},"width":{},"height":{},"events":[{}],"omitted":{},"total":{},"nodes":["#,
            std::process::id(),
            self.id,
            self.start.elapsed().as_millis(),
            elapsed.as_micros(),
            layouts,
            d.size.w.round() as i32,
            d.size.h.round() as i32,
            self.events,
            self.count.saturating_sub(MAX_EVENTS),
            session.live_nodes()
        );
        self.count = 0;
        self.events.clear();
        if let Some(root) = session.root() {
            for ix in session.preorder(root).take(MAX_NODES) {
                let Some(n) = session.node(ix) else { continue };
                if ix != root {
                    line.push(',');
                }
                let (owner, id) = session.node(n.parent).map_or((0, 0), |p| (p.owner, p.id));
                let _ = write!(
                    line,
                    r#"{{"id":"{}:{}","parent":"{owner}:{id}","kind":"{:?}","style":{},"props":{},"handlers":{},"focus":{},"rect":"#,
                    n.owner,
                    n.id,
                    n.kind,
                    n.style,
                    n.props.len(),
                    n.handlers.len(),
                    d.focused() == Some(ix)
                );
                if let Some(r) = d.layout().rect(ix) {
                    let _ = write!(line, "{:?}", [r.x, r.y, r.w, r.h].map(|v| v.round() as i32));
                } else {
                    line.push_str("null");
                }
                line.push('}');
            }
        }
        line.push_str("]}");
        line
    }

    pub(super) fn record(&mut self, d: &Driver, elapsed: Duration, layouts: u64) -> bool {
        use std::io::Write as _;
        let line = self.snapshot(d, elapsed, layouts);
        let mut sink = std::io::stderr().lock();
        let Some(left) = self.remaining.checked_sub(line.len() + 1) else {
            let _ = writeln!(sink, "EUI-DT1 limit {}-{}", std::process::id(), self.id);
            return false;
        };
        self.remaining = left;
        writeln!(sink, "{line}").is_ok()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;
    use eui_proto::{Batch, FlatNode, NodeKind, Op, Subtree, TextRef};

    #[test]
    fn structural_snapshot_omits_values_and_resets_events() {
        let mut d = Driver::unrecorded(400., 300., 1., 0);
        assert!(d.recorder.is_none());
        d.recorder = Some(Box::new(Recorder::new()));
        let mut tree = Subtree::default();
        tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 8, style: 0, key: 0, text: Some(TextRef::Inline("PRIVATE".into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
        d.handle_frame(Frame::Batch(Batch { seq: 1, ops: vec![Op::Mount(tree)] }));
        d.input(Input::Paste("PRIVATE".into()));
        let mut r = d.recorder.take().expect("recorder before paint");
        d.paint(400, 300);
        r.frame("in", &Frame::Error { code: 1, message: "PRIVATE".into() });
        let line = r.snapshot(&d, Duration::from_micros(123), 1);
        assert!(line.contains(r#""id":"0:8","parent":"0:0","kind":"Text""#));
        assert!(line.contains(r#""us":123,"layouts":1"#));
        assert!(line.contains("in Batch 1") && line.contains("Paste") && line.contains("in Error"));
        assert!(!line.contains("PRIVATE"));
        assert!(r.snapshot(&d, Duration::ZERO, 0).contains(r#""events":[],"omitted":0"#));
    }

    #[test]
    fn recording_limits_drop_excess_events_and_stop_writing() {
        let d = Driver::unrecorded(10., 10., 1., 0);
        let mut r = Recorder::new();
        for _ in 0..MAX_EVENTS + 2 {
            r.input(&Input::PointerMove(0., 0.));
        }
        let line = r.snapshot(&d, Duration::ZERO, 0);
        assert_eq!(line.matches("PointerMove").count(), MAX_EVENTS);
        assert!(line.contains(r#""omitted":2"#));
        r.remaining = 1;
        assert!(!r.record(&d, Duration::ZERO, 0));
    }
}
