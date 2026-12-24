//! The node arena: one contiguous `Vec<Node>`, indices instead of pointers,
//! and a free list so a long session does not grow without bound.

use eui_proto::{EventKind, Handler, NodeKind, TextRef, Value};

use crate::error::{ApplyError, Result};
use crate::hash::FastMap;

/// An index into the arena. Stable for the life of the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeIx(u32);

impl NodeIx {
    /// The absent node.
    pub const NONE: Self = Self(u32::MAX);

    /// True for [`Self::NONE`].
    pub const fn is_none(self) -> bool {
        self.0 == u32::MAX
    }

    /// True for a real index.
    pub const fn is_some(self) -> bool {
        !self.is_none()
    }

    /// The raw index, for callers that keep per-node side tables (layout
    /// results, paint caches). Stable while the node is live; a freed slot is
    /// reused by a later node, so a side table must be cleared with the tree.
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// The index back from [`NodeIx::raw`]; only meaningful with a session
    /// that handed the raw value out.
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    fn usize(self) -> usize {
        self.0 as usize
    }
}

/// Dirty bits, for incremental layout.
pub mod dirty {
    /// This node's own content, style, or children changed.
    pub const SELF: u8 = 1;
    /// Something below this node changed.
    pub const DESCENDANT: u8 = 2;
    /// Only this node's scroll offset moved. Its children must be placed
    /// again — every frame places them anyway — but nothing it or anything
    /// under it *measured* can have changed, and neither can the row tops
    /// of a virtualised list: they are the rows' heights, not where the
    /// list is scrolled. Kept apart from [`SELF`] so a scroll can leave
    /// that work standing.
    pub const SCROLL: u8 = 4;
    /// Only this node's colours changed — a hover lit it — so nothing it
    /// or anything under it *measures* did, and no layout is owed: a
    /// repaint is. Kept apart from [`SELF`] so a hover can leave the
    /// layout standing.
    pub const PAINT: u8 = 8;
    /// Something below this node scrolled or repainted, and nothing else:
    /// nothing under it measures differently, so what it measured stands.
    /// The ancestors' bit for [`SCROLL`] and [`PAINT`], as [`DESCENDANT`]
    /// is for [`SELF`] -- and unlike [`DESCENDANT`], a layout keeps its
    /// memo through it.
    pub const BELOW_UNMEASURED: u8 = 16;
}

/// One node.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Server id. `0` marks a free slot.
    pub id: u32,
    /// Primitive kind.
    pub kind: NodeKind,
    /// Style table id; `0` is the default record.
    pub style: u32,
    /// Reconciliation key; `0` is positional.
    pub key: u32,
    /// Text content.
    pub text: Option<TextRef>,
    /// `(name atom, value)` pairs.
    pub props: Vec<(u32, Value)>,
    /// `(event, handler)` pairs, at most one per event.
    pub handlers: Vec<(EventKind, Handler)>,
    /// Parent, or `NONE` for the root.
    pub parent: NodeIx,
    /// Children in order.
    pub children: Vec<NodeIx>,
    /// Scroll offsets, meaningful for `scroll` and `list`.
    pub scroll: (i64, i64),
    /// See [`dirty`].
    pub dirty: u8,
    /// Which session's space this node's ids and table references belong to
    /// (01 §2.7): `0` is the page, and `1..` are its islands in the order
    /// they were opened.
    ///
    /// **The two trees never share a node id space**, and neither do their
    /// four interned tables. An island's encoder starts at 1 like any other,
    /// so an island's `DefAtom{id: 1}` and the page's are two different
    /// strings — and a `DefineOnce` is a dense `Vec` indexed by the id a
    /// *server* allocated, which is why they cannot simply be re-interned
    /// into one table. The owner is how a node says which set to read.
    ///
    /// One byte's worth of meaning in two, and it costs the arena two bytes
    /// a node rather than a second arena, a second layout and a second
    /// paint: a page keeps one tree, and neither the layout nor the painter
    /// learns that islands exist.
    pub owner: u16,
}

impl Node {
    /// The handler for `event`, if any.
    pub fn handler(&self, event: EventKind) -> Option<Handler> {
        self.handlers.iter().find(|(e, _)| *e == event).map(|(_, h)| *h)
    }

    /// The value of the prop named by `atom`, if any.
    pub fn prop(&self, atom: u32) -> Option<&Value> {
        self.props.iter().find(|(a, _)| *a == atom).map(|(_, v)| v)
    }
}

/// Node storage.
#[derive(Debug, Default)]
pub(crate) struct Arena {
    nodes: Vec<Node>,
    free: Vec<NodeIx>,
    /// `(owner, server id) -> index`. Keyed by both because 01 §2.7 gives
    /// every island its own id space, so `1` names one node on the page and
    /// another in each island; a map on the id alone would have the second
    /// `Mount` refuse the first's ids as duplicates.
    ///
    /// On the seeded integer hasher of [`crate::hash`] rather than SipHash:
    /// this map is read on every op that names a node.
    by_id: FastMap<(u16, u32), NodeIx>,
    /// Key atom -> the node carrying it, most recently placed. Keys are unique
    /// among siblings by contract and usually unique per component, so the two
    /// are almost always the same node.
    ///
    /// Most recently placed, and not the first, because of one batch: moving a
    /// child between parents is a removal and an insertion (02 §5), and which
    /// of the two comes first depends on the order the two parents happen to
    /// sit in. Insert-first, with "first wins", left the map pointing at the
    /// node about to die, and the release then took the key away — so a live
    /// node carrying a key had no entry, and every drag between containers
    /// died in whichever direction put the insert first.
    by_key: FastMap<(u16, u32), NodeIx>,
    live: u32,
}

impl Arena {
    pub(crate) fn live(&self) -> u32 {
        self.live
    }

    pub(crate) fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn lookup(&self, owner: u16, id: u32) -> Option<NodeIx> {
        self.by_id.get(&(owner, id)).copied()
    }

    pub(crate) fn lookup_key(&self, owner: u16, key: u32) -> Option<NodeIx> {
        self.by_key.get(&(owner, key)).copied()
    }

    pub(crate) fn get(&self, ix: NodeIx) -> Option<&Node> {
        self.nodes.get(ix.usize()).filter(|n| n.id != 0)
    }

    pub(crate) fn get_mut(&mut self, ix: NodeIx) -> Option<&mut Node> {
        self.nodes.get_mut(ix.usize()).filter(|n| n.id != 0)
    }

    pub(crate) fn require(&self, ix: NodeIx) -> Result<&Node> {
        self.get(ix).ok_or(ApplyError::Internal)
    }

    pub(crate) fn require_mut(&mut self, ix: NodeIx) -> Result<&mut Node> {
        self.get_mut(ix).ok_or(ApplyError::Internal)
    }

    /// Place a node, reusing a freed slot when there is one.
    ///
    /// Fails on a live duplicate id; the caller has already checked the node
    /// budget.
    pub(crate) fn alloc(&mut self, node: Node) -> Result<NodeIx> {
        if self.by_id.contains_key(&(node.owner, node.id)) {
            return Err(ApplyError::DuplicateNode(node.id));
        }
        let (id, owner) = (node.id, node.owner);
        let key = node.key;
        let ix = match self.free.pop() {
            Some(ix) => {
                let slot = self.nodes.get_mut(ix.usize()).ok_or(ApplyError::Internal)?;
                *slot = node;
                ix
            }
            None => {
                let ix = u32::try_from(self.nodes.len()).map_err(|_| ApplyError::TooManyNodes)?;
                self.nodes.push(node);
                NodeIx(ix)
            }
        };
        self.by_id.insert((owner, id), ix);
        if key != 0 {
            self.by_key.insert((owner, key), ix);
        }
        self.live = self.live.saturating_add(1);
        Ok(ix)
    }

    /// Free `ix` and every descendant. Iterative: a deep subtree costs a
    /// `Vec` push per node, not a stack frame.
    ///
    /// Does not touch the parent's child list; the caller owns that edit.
    pub(crate) fn release(&mut self, ix: NodeIx) -> Result<()> {
        let mut stack = vec![ix];
        while let Some(cur) = stack.pop() {
            let node = self.nodes.get_mut(cur.usize()).ok_or(ApplyError::Internal)?;
            if node.id == 0 {
                return Err(ApplyError::Internal);
            }
            stack.append(&mut node.children);
            self.by_id.remove(&(node.owner, node.id));
            if node.key != 0 && self.by_key.get(&(node.owner, node.key)) == Some(&cur) {
                self.by_key.remove(&(node.owner, node.key));
            }
            node.id = 0;
            node.text = None;
            node.props = Vec::new();
            node.handlers = Vec::new();
            node.parent = NodeIx::NONE;
            self.free.push(cur);
            self.live = self.live.saturating_sub(1);
        }
        Ok(())
    }

    /// Set [`dirty::SELF`] on `ix` and [`dirty::DESCENDANT`] on its ancestors,
    /// stopping at the first ancestor already marked — everything above it
    /// already is.
    pub(crate) fn mark_dirty(&mut self, ix: NodeIx) -> Result<()> {
        self.mark(ix, dirty::SELF, dirty::DESCENDANT)
    }

    /// [`Self::mark_dirty`] with [`dirty::SCROLL`] instead: the ancestors
    /// still learn something below them moved, so a redraw is owed, but the
    /// node itself is not marked as having changed.
    pub(crate) fn mark_scrolled(&mut self, ix: NodeIx) -> Result<()> {
        self.mark(ix, dirty::SCROLL, dirty::BELOW_UNMEASURED)
    }

    /// [`Self::mark_dirty`] with [`dirty::PAINT`] instead: the node paints
    /// differently and measures the same.
    pub(crate) fn mark_painted(&mut self, ix: NodeIx) -> Result<()> {
        self.mark(ix, dirty::PAINT, dirty::BELOW_UNMEASURED)
    }

    /// Set `bit` on the node and `above` on its ancestors, up to the first
    /// that already says as much: an ancestor that knows something below
    /// it *changed* need not also be told something below it scrolled.
    fn mark(&mut self, ix: NodeIx, bit: u8, above: u8) -> Result<()> {
        let node = self.require_mut(ix)?;
        node.dirty |= bit;
        let mut cur = node.parent;
        while cur.is_some() {
            let node = self.require_mut(cur)?;
            let told = node.dirty & dirty::DESCENDANT != 0 || (above == dirty::BELOW_UNMEASURED && node.dirty & dirty::BELOW_UNMEASURED != 0);
            if told {
                break;
            }
            node.dirty |= above;
            cur = node.parent;
        }
        Ok(())
    }

    /// Clear every dirty bit on the dirty paths below and including `root`.
    ///
    /// Here rather than in the session so the walk can read a node's child
    /// list in place: the session, holding the arena only through its
    /// methods, had to clone each list to push its children while it held
    /// the node it had just cleared.
    pub(crate) fn clear_dirty_from(&mut self, root: NodeIx) {
        let mut stack = vec![root];
        while let Some(ix) = stack.pop() {
            match self.nodes.get_mut(ix.usize()) {
                Some(n) if n.id != 0 && n.dirty != 0 => n.dirty = 0,
                _ => continue,
            }
            let nodes = &self.nodes;
            if let Some(n) = nodes.get(ix.usize()) {
                stack.extend(n.children.iter().copied().filter(|c| nodes.get(c.usize()).is_some_and(|c| c.id != 0 && c.dirty != 0)));
            }
        }
    }

    /// Give back the high-water mark once nothing is live.
    ///
    /// The arena's `Vec` keeps every slot it ever had — freed ones go on the
    /// free list, not back to the allocator — so a session that once showed
    /// a million-node page went on holding more than 100 MB of slots for
    /// every small page after it. Slots can only be let go when none is live,
    /// because a live node's index is its identity to every side table the
    /// client keeps; that is exactly the state a `Mount` leaves between
    /// releasing the old tree and grafting the new one, which is where this
    /// is called. `incoming` is the size of what is about to be placed: the
    /// storage is kept at that, so a page mounted again at the same size
    /// costs no reallocation.
    pub(crate) fn shrink_if_empty(&mut self, incoming: usize) {
        if self.live != 0 {
            return;
        }
        self.nodes.clear();
        self.free.clear();
        self.by_id.clear();
        self.by_key.clear();
        self.nodes.shrink_to(incoming);
        self.free.shrink_to(0);
        self.by_id.shrink_to(incoming);
        self.by_key.shrink_to(0);
    }

    /// Distance from the root, root at 1.
    pub(crate) fn depth(&self, ix: NodeIx) -> Result<u32> {
        let mut depth = 0u32;
        let mut cur = ix;
        while cur.is_some() {
            depth = depth.saturating_add(1);
            cur = self.require(cur)?.parent;
        }
        Ok(depth)
    }
}
