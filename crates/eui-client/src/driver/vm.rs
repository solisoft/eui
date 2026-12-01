//! Local bytecode handlers, provisional state undo, and event emission.

use super::*;

impl Driver {
    /// Report that the person asked to go back (06 §1.3).
    ///
    /// To the mounted root or to nobody. §2's walk to the nearest handler
    /// has nothing to walk from — there is no node under a system back — and
    /// the root is the one node a server always knows, which is already where
    /// a component's own state lives (07 §1).
    ///
    /// A session whose root holds no `back` handler hears nothing, and the
    /// window is expected to let the platform have the gesture instead. That
    /// is not politeness: on Android the alternative is an application nobody
    /// can leave.
    pub fn go_back(&mut self) -> Vec<Frame> {
        let Some(root) = self.session.root() else { return Vec::new() };
        if self.session.handler(root, EventKind::Back).is_none() {
            return Vec::new();
        }
        self.emit(root, EventKind::Back, Value::Null)
    }

    /// Whether this session would do anything with a back.
    ///
    /// The window asks so that it can decide whether to keep the gesture or
    /// hand it to the platform, and it asks *here* rather than across the
    /// pipe per keystroke — which is what `Status` is for.
    pub fn takes_back(&self) -> bool {
        self.session.root().is_some_and(|r| self.session.handler(r, EventKind::Back).is_some())
    }

    pub(super) fn emit(&mut self, from: NodeIx, kind: EventKind, payload: Value) -> Vec<Frame> {
        let islands_before = self.island_out.len();
        let out = self.emit_one(from, kind, payload);
        // 06 §2: what a score edited and has not reported goes before any
        // event that leaves — and only one that leaves, so a hover a local
        // handler keeps to itself reports nothing.
        if kind == EventKind::ScoreEdit || self.score_edits.is_empty() || (out.is_empty() && self.island_out.len() == islands_before) {
            return out;
        }
        let islands: Vec<(u16, Frame)> = self.island_out.drain(islands_before..).collect();
        let mut first = self.flush_score_edits();
        first.extend(out);
        self.island_out.extend(islands);
        first
    }

    pub(super) fn emit_one(&mut self, from: NodeIx, kind: EventKind, payload: Value) -> Vec<Frame> {
        let Some((target, handler)) = self.target(from, kind) else {
            return Vec::new();
        };
        let node = self.session.node(target).map(|n| n.id).unwrap_or(0);
        let mut out = Vec::new();
        let name = match handler {
            Handler::Server(name) => Some(name),
            Handler::Local(chunk) => {
                match self.run_local(chunk, false, target) {
                    Ok(queued) => {
                        let state = self.root_state();
                        out.extend(queued.into_iter().map(|n| Frame::Event(EventFrame { node, event: kind, name: n, payload: state.clone() })));
                    }
                    Err(e) => eprintln!("eui: local handler {chunk}: {e}"),
                }
                None
            }
            Handler::LocalThenServer { chunk, name } => match self.run_local(chunk, true, target) {
                Ok(queued) => {
                    let state = self.root_state();
                    out.extend(queued.into_iter().map(|n| Frame::Event(EventFrame { node, event: kind, name: n, payload: state.clone() })));
                    Some(name)
                }
                Err(e) => {
                    eprintln!("eui: local handler {chunk}: {e}; sending nothing");
                    None
                }
            },
        };
        if let Some(name) = name {
            out.push(Frame::Event(EventFrame { node, event: kind, name, payload }));
        }
        // 01 §2.7: an event raised inside an island "carries its own ids and
        // goes to **its own socket**". So it never joins the page's
        // outbound: the page's server did not create the node this names,
        // and an id it cannot resolve is the one thing §2.7 promises it will
        // never be sent.
        if let Some(owner) = self.owner_of(target) {
            self.island_out.extend(out.into_iter().map(|f| (owner, f)));
            return Vec::new();
        }
        out
    }

    /// The root props as an event payload: the local state, for the server
    /// to compare against its own.
    pub(super) fn root_state(&self) -> Value {
        let Some(root) = self.session.root() else {
            return Value::Null;
        };
        let Some(n) = self.session.node(root) else {
            return Value::Null;
        };
        Value::List(n.props.iter().flat_map(|(a, v)| [Value::Atom(*a), v.clone()]).collect())
    }

    /// Verify (once) and run a chunk against the session. Returns the atoms
    /// the chunk asked to emit, in order.
    pub(super) fn run_local(&mut self, chunk_id: u32, provisional: bool, here: NodeIx) -> Result<Vec<u32>, String> {
        let verified = match self.chunks.get(&chunk_id) {
            Some(Some(c)) => Arc::clone(c),
            Some(None) => return Err("chunk failed verification earlier".into()),
            None => {
                let result = match self.session.chunk(chunk_id) {
                    Some(Chunk::Bytes(bytes)) => eui_vm::Chunk::verify(bytes).map_err(|e| e.to_string()),
                    Some(Chunk::Hash(h)) => match self.assets.raw(h) {
                        Some(bytes) => eui_vm::Chunk::verify(&bytes).map_err(|e| e.to_string()),
                        None => {
                            // Ask for it; until it arrives the handler is inert.
                            let h = *h;
                            self.assets.want(h);
                            return Err("chunk not fetched yet".into());
                        }
                    },
                    None => Err("undefined chunk".into()),
                };
                match result {
                    Ok(c) => {
                        let c = Arc::new(c);
                        self.chunks.insert(chunk_id, Some(Arc::clone(&c)));
                        c
                    }
                    Err(e) => {
                        if e != "chunk not fetched yet" {
                            self.chunks.insert(chunk_id, None);
                        }
                        return Err(e);
                    }
                }
            }
        };
        let mut host = SessionHost {
            session: &mut self.session,
            here: Some(here),
            emitted: Vec::new(),
            went_back: false,
            texts: Vec::new(),
            touched: false,
            repaint: false,
            undo: provisional.then(Vec::new),
            mode: None,
        };
        let result = eui_vm::run(&verified, &mut host);
        let touched = host.touched;
        let repaint = host.repaint;
        let emitted = host.emitted;
        let went_back = host.went_back;
        let wrote = host.texts;
        let mode = host.mode;
        if let Some(undo) = host.undo {
            self.keep_provisional(undo);
        }
        // 07 §1: a chunk may set a node's text, and if that node is the one
        // being typed in, the client's buffer has to agree. Without this the
        // chunk emptied the tree and the next keystroke put the old value
        // back — so the whole point of a field a handler can clear, which is
        // a composer or a tag field, did not work.
        for ix in wrote {
            let value = self.session.text_of(ix).unwrap_or("").to_owned();
            self.reseed_edit(ix, value);
        }
        if touched {
            self.audio_dirty = true;
            self.video_dirty = true;
            self.invalidate();
        } else if repaint {
            self.redraw = true;
        }
        // 07 §3 `go_back`: a tapped back button and a swipe from the edge
        // take the same path from here on, so the two cannot come to mean
        // different things.
        if went_back {
            let back = self.go_back();
            self.pending.extend(back);
        }
        // The viewer's choice, made through the application's own control:
        // never provisional, never undone by a batch.
        if let Some(request) = mode {
            let mode = match request.as_str() {
                "light" => Some(ThemeMode::Light),
                "dark" => Some(ThemeMode::Dark),
                "high_contrast" => Some(ThemeMode::HighContrast),
                "toggle" => Some(if self.viewer.mode == ThemeMode::Dark { ThemeMode::Light } else { ThemeMode::Dark }),
                _ => None,
            };
            if let Some(mode) = mode {
                let out = self.set_mode(mode);
                self.pending.extend(out);
            }
        }
        result.map_err(|e| e.to_string())?;
        Ok(emitted)
    }

    /// Record what a `LocalThenServer` chunk changed, so a batch can take it
    /// back — once per node and field.
    ///
    /// Taking back only ever needs the *oldest* value of each: the one the
    /// server's tree still has. Every entry used to be kept, so a slider
    /// dragged, or a field typed into, against a server that sends no batch
    /// — or no socket at all — grew the list by an entry per step, a copy of
    /// the whole text each time for a field, until the next batch. The
    /// running drag's mark is a boundary: a change before it is what the
    /// drag must not take back, so the drag's own first change of a field
    /// is kept even when an older one exists.
    ///
    /// And a ceiling, [`MAX_PROVISIONAL`], for a view that touches more
    /// fields than that between two batches: past it a change is not
    /// recorded, and stays until the server's next batch says otherwise.
    pub(super) fn keep_provisional(&mut self, undo: Vec<Undo>) {
        let from = self.drag_provisional.unwrap_or(0);
        for u in undo {
            if self.provisional.get(from..).is_some_and(|held| held.iter().any(|h| h.same_field(&u))) {
                continue;
            }
            if self.provisional.len() >= MAX_PROVISIONAL {
                trace(|| "provisional list full; a local change will not be taken back".to_owned());
                continue;
            }
            self.provisional.push(u);
        }
    }

    /// Spec 07 §6: a server batch supersedes every provisional change made
    /// since the last one. Put the old values back, newest first, before
    /// the batch applies — its ops are relative to the tree the server has.
    pub(super) fn revert_provisional(&mut self) {
        // Nothing of the drag's is left to take back once the lot has gone,
        // and a mark kept past that would point into somebody else's changes.
        self.drag_provisional = None;
        self.revert_provisional_from(0);
    }

    /// The same, for the changes made since `mark` only.
    ///
    /// The end of a drag takes back what its own `drag_start` put up (06 §6.3)
    /// and must leave every other outstanding chunk exactly where it is, so it
    /// cannot use the whole-vector form above.
    pub(super) fn revert_provisional_from(&mut self, mark: usize) {
        if mark >= self.provisional.len() {
            return;
        }
        let changes = self.provisional.split_off(mark);
        for change in changes.into_iter().rev() {
            match change {
                Undo::Style(ix, style) => {
                    self.session.set_style_local(ix, style);
                }
                Undo::Text(ix, text) => {
                    let value = text.map_or(String::new(), |t| match t {
                        TextRef::Inline(s) => s,
                        TextRef::Atom(a) => self.session.atom(a).unwrap_or("").to_owned(),
                    });
                    self.session.set_text_local(ix, value.clone());
                    // The same rule the other way round: a provisional clear
                    // that is taken back must take the buffer back with it, or
                    // the tree holds the old text and the buffer holds none.
                    self.reseed_edit(ix, value);
                }
                Undo::Prop(ix, atom, old) => {
                    self.session.set_prop_local(ix, atom, old.unwrap_or(Value::Null));
                }
            }
        }
        self.invalidate();
    }
}

/// The chunk's window onto the session: root props as state, text and props
/// on nodes by key atom, and an event queue. Nothing else is reachable.
pub(super) struct SessionHost<'a> {
    session: &'a mut Session,
    /// The node whose handler is running, for `self` (spec 07 §3).
    ///
    /// A chunk names a node by the atom of its key, and key atom `0` — which
    /// no node can have, since an unkeyed node is never entered in the key
    /// map — means *this* one. Resolving `self` here rather than baking the
    /// key in at compile time is what lets one chunk serve every row of a
    /// list: a source compiled per key is one interned chunk per key, and
    /// the table holds 4 095.
    here: Option<NodeIx>,
    emitted: Vec<u32>,
    /// The chunk asked to go back (07 §3). Once, however often it asked: a
    /// request repeated is still one request.
    went_back: bool,
    /// Editable nodes whose text the chunk wrote, so the client's own buffer
    /// for them can be brought back into agreement afterwards. Without this a
    /// chunk can empty the field it is in and the next keystroke writes the
    /// old value straight back over it.
    texts: Vec<NodeIx>,
    /// Something the layout reads changed.
    touched: bool,
    /// Something only the painter reads changed -- a hover lit a node --
    /// so a repaint is owed and no layout is.
    repaint: bool,
    /// What to put back if the server's answer does not confirm it: the
    /// effects of a `LocalThenServer` chunk are provisional (07 §6).
    undo: Option<Vec<Undo>>,
    /// A `set_mode` the chunk asked for, applied by the driver after the run.
    mode: Option<String>,
}

/// One provisional change, with the value it replaced.
#[derive(Debug, Clone)]
pub(super) enum Undo {
    Style(NodeIx, u32),
    Text(NodeIx, Option<TextRef>),
    Prop(NodeIx, u32, Option<Value>),
}

impl Undo {
    /// The same node and the same field, whatever the value.
    pub(super) fn same_field(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Style(a, _), Self::Style(b, _)) | (Self::Text(a, _), Self::Text(b, _)) => a == b,
            (Self::Prop(a, p, _), Self::Prop(b, q, _)) => a == b && p == q,
            _ => false,
        }
    }
}

/// The most distinct node-and-field changes held for a batch to take back
/// (07 §6). One per field, so only a view touching more fields than this
/// between two batches ever meets it.
pub(super) const MAX_PROVISIONAL: usize = 4096;

pub(super) fn to_wire(v: eui_vm::Value) -> Value {
    match v {
        eui_vm::Value::Null => Value::Null,
        eui_vm::Value::Bool(b) => Value::Bool(b),
        eui_vm::Value::Int(n) => Value::Int(n),
        // The VM refuses a non-finite float at every instruction that could
        // make one, so this cannot carry one onto the wire.
        eui_vm::Value::Float(f) => Value::Float(f),
        eui_vm::Value::Str(s) => Value::Str(s),
    }
}

pub(super) fn from_wire(v: &Value) -> eui_vm::Value {
    match v {
        Value::Bool(b) => eui_vm::Value::Bool(*b),
        Value::Int(n) => eui_vm::Value::Int(*n),
        Value::Str(s) => eui_vm::Value::Str(s.clone()),
        // A float was truncated to an integer here while the VM had no
        // floats. It has them now, so a value read back out of local state
        // is the value that was put there.
        Value::Float(f) => eui_vm::Value::Float(*f),
        _ => eui_vm::Value::Null,
    }
}

impl SessionHost<'_> {
    /// The node a chunk named: by its key's atom, or — for atom `0` — the
    /// one the handler is on.
    pub(super) fn named(&self, key: u32) -> Option<NodeIx> {
        if key == 0 {
            return self.here;
        }
        self.session.lookup_key(key)
    }
}

impl eui_vm::Host for SessionHost<'_> {
    fn atom(&self, id: u32) -> Option<&str> {
        self.session.atom(id)
    }
    fn load(&self, atom: u32) -> eui_vm::Value {
        self.session.root_prop(atom).map_or(eui_vm::Value::Null, from_wire)
    }
    fn store(&mut self, atom: u32, value: eui_vm::Value) -> bool {
        if let (Some(undo), Some(root)) = (&mut self.undo, self.session.root()) {
            undo.push(Undo::Prop(root, atom, self.session.root_prop(atom).cloned()));
        }
        self.session.set_root_prop_local(atom, to_wire(value))
    }
    fn set_text(&mut self, key: u32, text: String) -> bool {
        let Some(ix) = self.named(key) else {
            return false;
        };
        self.touched = true;
        if let Some(undo) = &mut self.undo {
            undo.push(Undo::Text(ix, self.session.node(ix).and_then(|n| n.text.clone())));
        }
        self.texts.push(ix);
        self.session.set_text_local(ix, text)
    }
    fn set_prop(&mut self, key: u32, atom: u32, value: eui_vm::Value) -> bool {
        let Some(ix) = self.session.lookup_key(key) else {
            return false;
        };
        self.touched = true;
        if let Some(undo) = &mut self.undo {
            let old = self.session.node(ix).and_then(|n| n.props.iter().find(|(a, _)| *a == atom).map(|(_, v)| v.clone()));
            undo.push(Undo::Prop(ix, atom, old));
        }
        self.session.set_prop_local(ix, atom, to_wire(value))
    }
    fn set_scene_uniform(&mut self, key: u32, index: u32, value: f64) -> bool {
        let Some(ix) = self.named(key) else {
            return false;
        };
        // Painted, not dirty: 03 §1.2's uniforms change what the node draws
        // and nothing it measures. `set_scene_uniform_local` makes that
        // distinction, and refuses a node that is not a scene, an index past
        // the block, and a value that is not a number.
        //
        // No undo entry. A local handler's effects are provisional and the
        // server's next batch overwrites them (07 §1); a uniform is eight
        // floats of appearance, and rolling one back would cost more than
        // the frame it saves.
        self.touched = true;
        self.session.set_scene_uniform_local(ix, index, value)
    }
    fn set_style(&mut self, key: u32, style: u32) -> bool {
        let Some(ix) = self.named(key) else {
            return false;
        };
        if let Some(undo) = &mut self.undo {
            undo.push(Undo::Style(ix, self.session.node(ix).map_or(0, |n| n.style)));
        }
        match self.session.set_style_local(ix, style) {
            Some(true) => {
                self.repaint = true;
                true
            }
            Some(false) => {
                self.touched = true;
                true
            }
            None => false,
        }
    }
    fn emit(&mut self, atom: u32) {
        self.emitted.push(atom);
    }
    fn go_back(&mut self) {
        self.went_back = true;
    }
    fn set_mode(&mut self, mode: &str) -> bool {
        if !matches!(mode, "light" | "dark" | "high_contrast" | "toggle") {
            return false;
        }
        self.mode = Some(mode.to_owned());
        true
    }
}

#[cfg(test)]
mod provisional_tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use eui_proto::{Dim, Display, FlatNode, Op, Start, StyleRecord, Subtree, Welcome};

    /// The counter of `tests/driver.rs`: a `LocalThenServer` click that
    /// bumps a root prop and writes it into a text node.
    fn counter() -> Driver {
        const COUNT: u32 = 1;
        const INC: u32 = 2;
        const VALUE_KEY: u32 = 3;
        let chunk = eui_vm::Asm::new(2).load(COUNT).push_int(1).op(0x10).op(0x06).store(COUNT).op(0x1A).set_text(VALUE_KEY).ret();
        let mut tree = Subtree::default();
        tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 1), handlers: (0, 0), child_count: 2 });
        tree.props.push((COUNT, Value::Int(41)));
        tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 2, style: 0, key: VALUE_KEY, text: Some(TextRef::Inline("41".into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
        tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 3, style: 2, key: 0, text: None, props: (0, 0), handlers: (0, 1), child_count: 0 });
        tree.handlers.push((EventKind::Click, Handler::LocalThenServer { chunk: 1, name: INC }));
        let batch = Batch {
            seq: 1,
            ops: vec![
                Op::DefAtom { id: COUNT, value: "count".into() },
                Op::DefAtom { id: INC, value: "increment".into() },
                Op::DefAtom { id: VALUE_KEY, value: "value".into() },
                Op::DefStyle { id: 1, record: StyleRecord { display: Display::Column, ..Default::default() } },
                Op::DefStyle { id: 2, record: StyleRecord { width: Dim::Px(40), height: Dim::Px(20), ..Default::default() } },
                Op::DefChunkBytes { id: 1, bytes: chunk },
                Op::Mount(tree),
            ],
        };
        let mut d = Driver::new(400.0, 300.0, 1.0, 0);
        d.handle_frame(Frame::Welcome(Welcome { version: 1, session: [0; 16], start: Start::Fresh }));
        d.handle_frame(Frame::Batch(batch));
        let _ = d.paint(400, 300);
        d
    }

    /// 07 §6 against a server that never answers: a hundred clicks used to
    /// leave two hundred undo entries, each with a copy of the text. One per
    /// node and field is all a batch needs — the oldest — and it still puts
    /// the server's value back.
    #[test]
    fn the_undo_list_holds_one_entry_per_field_and_still_takes_back_the_oldest() {
        let mut d = counter();
        let button = d.session().lookup(3).unwrap();
        let r = d.layout.rect(button).unwrap();
        d.input(Input::PointerMove(r.x + r.w / 2.0, r.y + r.h / 2.0));
        for _ in 0..100 {
            d.input(Input::PointerDown(0));
            d.input(Input::PointerUp(0));
        }
        let value = d.session().lookup(2).unwrap();
        assert_eq!(d.session().text_of(value), Some("141"));
        assert_eq!(d.provisional.len(), 2, "the text and the count, once each");
        d.handle_frame(Frame::Batch(Batch { seq: 2, ops: vec![Op::SetStyle { node: 3, style: 2 }] }));
        assert_eq!(d.session().text_of(value), Some("41"), "the value the server's tree has");
        assert!(d.provisional.is_empty());
    }

    /// `asset_tries` holds only what is between tries: a hash that arrives,
    /// or fails for good, is taken out — it used to keep every hash that
    /// ever failed once. And the store forgets its failures wholesale past
    /// its ceiling.
    #[test]
    fn failed_assets_are_not_counted_for_ever() {
        let mut d = counter();
        for n in 0..200u8 {
            let h = [n; 32];
            for _ in 0..=ASSET_TRIES {
                d.asset_failed(h, "gone".into());
            }
        }
        assert!(d.asset_tries.is_empty(), "{} still counted", d.asset_tries.len());
        d.asset_failed([8; 32], "lost a race".into());
        assert_eq!(d.asset_tries.len(), 1, "owed another go");
        d.asset_ready([8; 32], vec![1, 2, 3]);
        assert!(d.asset_tries.is_empty());
        let mut store = crate::assets::AssetStore::default();
        for n in 0..=crate::assets::MAX_FAILED {
            let mut h = [0u8; 32];
            h[..8].copy_from_slice(&(n as u64).to_le_bytes());
            store.fail(h, "gone".into());
        }
        assert!(store.failure(&[0u8; 32]).is_none(), "forgotten past the ceiling");
    }

    /// A view that touches more fields than the ceiling between two batches
    /// stops being recorded rather than growing without end.
    #[test]
    fn the_undo_list_has_a_ceiling() {
        let mut d = counter();
        let undo: Vec<Undo> = (0..(MAX_PROVISIONAL as u32 + 50)).map(|i| Undo::Prop(NodeIx::NONE, i, None)).collect();
        d.keep_provisional(undo);
        assert_eq!(d.provisional.len(), MAX_PROVISIONAL);
    }
}
