use eui_proto::{TextRef, Value};
use eui_tree::{NodeIx, Session};

/// The chunk's window onto the session: root props as state, text and props
/// on nodes by key atom, and an event queue. Nothing else is reachable.
pub(super) struct SessionHost<'a> {
    pub(super) session: &'a mut Session,
    /// The node whose handler is running, for `self` (spec 07 §3).
    ///
    /// A chunk names a node by the atom of its key, and key atom `0` — which
    /// no node can have, since an unkeyed node is never entered in the key
    /// map — means *this* one. Resolving `self` here rather than baking the
    /// key in at compile time is what lets one chunk serve every row of a
    /// list: a source compiled per key is one interned chunk per key, and
    /// the table holds 4 095.
    pub(super) here: Option<NodeIx>,
    pub(super) emitted: Vec<u32>,
    /// The chunk asked to go back (07 §3). Once, however often it asked: a
    /// request repeated is still one request.
    pub(super) went_back: bool,
    /// Editable nodes whose text the chunk wrote, so the client's own buffer
    /// for them can be brought back into agreement afterwards. Without this a
    /// chunk can empty the field it is in and the next keystroke writes the
    /// old value straight back over it.
    pub(super) texts: Vec<NodeIx>,
    /// Something the layout reads changed.
    pub(super) touched: bool,
    /// Something only the painter reads changed -- a hover lit a node --
    /// so a repaint is owed and no layout is.
    pub(super) repaint: bool,
    /// What to put back if the server's answer does not confirm it: the
    /// effects of a `LocalThenServer` chunk are provisional (07 §6).
    pub(super) undo: Option<Vec<Undo>>,
    /// A `set_mode` the chunk asked for, applied by the driver after the run.
    pub(super) mode: Option<String>,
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

fn to_wire(v: eui_vm::Value) -> Value {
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

fn from_wire(v: &Value) -> eui_vm::Value {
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
    fn owner(&self) -> u16 {
        self.here.and_then(|ix| self.session.node(ix)).map_or(0, |n| n.owner)
    }

    /// The node a chunk named: by its key's atom, or — for atom `0` — the
    /// one the handler is on.
    fn named(&self, key: u32) -> Option<NodeIx> {
        if key == 0 {
            return self.here;
        }
        self.session.lookup_key_in(self.owner(), key)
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
        let Some(ix) = self.session.lookup_key_in(self.owner(), key) else {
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
