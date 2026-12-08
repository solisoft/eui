//! The layout engine (`spec/04-layout.md`).
//!
//! Two phases. `measure` answers "how big would this node be under these
//! constraints" and is memoised per frame and pure. `arrange` runs exactly
//! once per node, top-down, with the node's final size, and is the only thing
//! that writes positions. Keeping them apart is what stops a child measured
//! under three different constraints from keeping positions computed under
//! the wrong one.

use eui_proto::{AlignItems, AlignSelf, Display, Justify, NodeKind, Position, Value, Wrap};
use eui_theme::Resolved;
use eui_tree::{dirty, NodeIx, Session};

use crate::geom::{Constraint, Rect, Size};
use crate::hash::FxHashMap;
use crate::measure::TextMeasurer;
use crate::style::{Length, Style};

/// What a node's kind says about its style, after the record has had its say.
///
/// Only one kind says anything, and 03 §1 says it flatly: a `slot` "lays out
/// as a column". It is not phrased as a default and cannot be one — a
/// `StyleRecord`'s `display` is `Row` when the author wrote nothing and `Row`
/// when they wrote `row`, and by the time a record is decoded the two are the
/// same bytes. So the kind wins, which is what the table promises.
///
/// This is applied *after* the style-id cache rather than inside it, and that
/// is deliberate: the cache is keyed by style id, so a `slot` and a `box`
/// sharing style `0` — which they do, constantly, since `0` is "no style" —
/// would otherwise write each other's answer into one entry.
///
/// Until this existed a `slot` laid out as a **row**, the opposite of the
/// documented behaviour, and nothing noticed because nothing in the catalogue
/// emits one yet.
fn by_kind(kind: NodeKind, st: &mut Style) {
    if kind == NodeKind::Slot && st.display != Display::None {
        st.display = Display::Column;
    }
}

/// Border-box size and first baseline, margins excluded. `content_w` /
/// `content_h` are the border-box size the content alone asks for, before the
/// node's own `width`/`height` and the parent's `Exact` constraint apply —
/// the CSS min-content size, used for the automatic minimum of §4.3.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Metrics {
    w: f32,
    h: f32,
    baseline: f32,
    content_w: f32,
    content_h: f32,
}

/// One child placed inside its container, relative to the container's
/// border-box origin, margins already applied.
#[derive(Debug, Clone, Copy)]
struct Placed {
    ix: NodeIx,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// Skipped by virtualisation: assigned a size, never measured.
    virtual_: bool,
}

/// What placing a container's children produced.
#[derive(Debug, Default)]
struct Placement {
    children: Vec<Placed>,
    /// Extent of the content, from the content-box origin.
    content: Size,
    /// First in-flow child's baseline, relative to the content-box origin.
    baseline: Option<f32>,
}

/// `(node, width constraint, height constraint)`.
/// `(node index, node id, width constraint, height constraint)`.
type MemoKey = (u32, u32, (u8, u32), (u8, u32));

/// Per-frame work counters, for the budget harness.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// `measure` calls that missed the memo and did work.
    pub measures: u32,
    /// `measure` calls served from the memo.
    pub memo_hits: u32,
    /// Times a virtualised list was placed.
    pub list_placements: u32,
    /// Rows of virtualised lists that were actually measured.
    pub rows_measured: u32,
    /// Rows assigned by arithmetic and never visited.
    pub rows_virtual: u32,
    /// Times a virtualised list's row tops were added up. Zero on a frame
    /// that only scrolled: the tops of rows that did not change are the
    /// tops they had.
    pub rows_added_up: u32,
    /// Memoised measures kept after the frame: what the next one can reuse.
    pub memo_size: u32,
}

/// Per-frame results, indexed by [`NodeIx::raw`].
#[derive(Debug, Default)]
pub struct Layout {
    stats: Stats,
    rect: Vec<Rect>,
    baseline: Vec<f32>,
    content: Vec<Size>,
    present: Vec<bool>,
    virtual_: Vec<bool>,
    /// Resolved records by style id: a 10 000-row table has four distinct
    /// styles, so resolving per node was 10 000 resolves for four answers —
    /// and a per-node cache was seven megabytes of memset per frame.
    /// Resolved styles, keyed by **(owner, style id)**.
    ///
    /// By both, because 01 §2.7 gives every island its own style table: the
    /// page's style `1` and an island's style `1` are two different records,
    /// and a cache on the id alone hands whichever was resolved first to
    /// both. What that looks like is an island laid out with the page's
    /// sizes — a box asking for 80×20 that comes out 400×0 — with nothing
    /// anywhere saying a word about it.
    by_style_id: FxHashMap<(u16, u32), Style>,
    memo: FxHashMap<MemoKey, (Metrics, u32)>,
    /// The frame being computed; memo entries not read or written in it
    /// are dropped at its end, so the memo never outgrows one frame's work.
    generation: u32,
    columns_atom: Option<u32>,
    item_height_atom: Option<u32>,
    count_atom: Option<u32>,
    heights_atom: Option<u32>,
    row_atom: Option<u32>,
    viewport: Size,
    /// Windowed lists (§7.1) laid out this frame.
    windowed: Vec<NodeIx>,
    /// Popovers laid out this frame, each with the node it hangs off:
    /// §5's absolute `overlay` in a `stack`. They are settled after the
    /// walk, when both boxes are known in viewport coordinates.
    anchored: Vec<(NodeIx, NodeIx)>,
    /// Where the pointer is, in viewport coordinates, when the client knows.
    /// A `position: pointer` panel is placed here rather than against its
    /// anchor, and kept here between layouts by [`Self::track_pointer`].
    pointer: Option<(f32, f32)>,
    /// Whether the hand is carrying something (06 §6). A panel at the pointer
    /// is a tooltip the rest of the time and hangs *over* the cursor so a
    /// fingertip does not cover it; during a drag it is the thing being
    /// carried, and a carried thing hangs *from* the hand.
    carrying: bool,
    /// The `position: pointer` panels laid out this frame. Unlike `anchored`
    /// these outlive the walk: the pointer moves far more often than the tree
    /// changes, and following it must not cost a layout.
    tracking: Vec<NodeIx>,
    /// For each windowed list, the rows that had a child this frame, in
    /// order: the painter draws a placeholder for every other row in view.
    placed_rows: FxHashMap<NodeIx, Vec<u32>>,
    /// Each virtualised list's row tops in content coordinates (one more
    /// entry than rows: the content's end). What a keyboard needs to land
    /// on the next row — and what a scroll frame would otherwise rebuild
    /// from ten thousand rows to move a window by a few pixels.
    row_tops: FxHashMap<NodeIx, RowTops>,
    /// Scrollers mid-glide (§7): the layout puts their content where the
    /// glide lands, the renderer slides it there, and hit-testing asks
    /// where it is on screen meanwhile.
    glides: FxHashMap<NodeIx, Glide>,
    /// Every `overlay` laid out this frame, in tree order — which is paint
    /// order — so the top layer is a list and not a walk of the tree.
    overlays: Vec<NodeIx>,
    /// For each virtualised list, the children placed this frame, in row
    /// order: what a hit has to look at, rather than ten thousand rows
    /// with no rect.
    placed_ix: FxHashMap<NodeIx, Vec<NodeIx>>,
    /// Per node, what a hit test needs to know about it without a map
    /// lookup: whether it clips ([`HIT_CLIPS`]), and whether its children
    /// are asked in an order of their own ([`HIT_PLACED`], [`HIT_STACK`]).
    /// Read behind `present`, like the rects.
    hit_bits: Vec<u8>,
    /// Each stack whose children paint in an order other than the tree's,
    /// in the order they paint: what a hit asks topmost-first. A stack
    /// whose children are already in z order — nearly all of them — has no
    /// entry, and a hit walks its children as they are. It used to clone
    /// and sort them on every hit, which is to say on every pointer move.
    stack_order: FxHashMap<NodeIx, Vec<NodeIx>>,
    /// Every scroller laid out, with the offset its content was placed at
    /// and the most it could have been: what [`Self::scroll`] needs to move
    /// the content without placing it again.
    offsets: FxHashMap<NodeIx, Offset>,
    /// The popovers and pointer panels settled after the last walk. They
    /// are placed against the window rather than their parent, so a scroll
    /// cannot simply carry them, and a scroller holding one is laid out.
    floating: Vec<NodeIx>,
    /// A full [`Self::compute`] has run and nothing it read from outside
    /// the tree — the measures, a glide — has been invalidated since: the
    /// condition for [`Self::scroll`] to stand in for one.
    settled: bool,
    /// Vectors the flow reuses rather than allocating per container per
    /// frame. A pool, not one of each: placing a container measures its
    /// children, which places theirs, so a flow is always inside another.
    scratch: Scratch,
}

/// [`Layout::hit_bits`]: the node clips what it holds — a `scroll`, a
/// `list`, or `overflow: clip` — exactly as the painter scissors it.
const HIT_CLIPS: u8 = 1;
/// [`Layout::hit_bits`]: a virtualised list, whose children to ask are the
/// rows it placed, in [`Layout::placed_ix`].
const HIT_PLACED: u8 = 2;
/// [`Layout::hit_bits`]: a stack whose paint order is in
/// [`Layout::stack_order`].
const HIT_STACK: u8 = 4;

/// Where a scroller's content was placed, and how far it could go.
#[derive(Debug, Clone, Copy)]
struct Offset {
    id: u32,
    /// The clamped offset the content was placed at.
    at: (f32, f32),
    /// The greatest offset on each axis: content less the box.
    max: (f32, f32),
}

/// The flow's working vectors, handed out and taken back.
#[derive(Debug, Default)]
struct Scratch {
    items: Vec<Vec<Item>>,
    lines: Vec<Vec<Line>>,
    placed: Vec<Vec<Placed>>,
    ix: Vec<Vec<NodeIx>>,
}

/// One in-flow child of a flow container, as §4 works on it.
#[derive(Debug, Clone, Copy)]
struct Item {
    ix: NodeIx,
    st: Style,
    hyp: f32,
    main: f32,
    cross: f32,
    m_before: f32,
    m_after: f32,
    c_before: f32,
    c_after: f32,
    frozen: bool,
    virtual_: bool,
    baseline: f32,
    /// §4.3 automatic minimum: the content main size, below which a
    /// non-scrolling child with an `auto` main-axis `min` never shrinks.
    auto_min: Option<f32>,
}

/// One flex line: the items `start..end`, its cross size and baseline.
#[derive(Debug, Clone, Copy, Default)]
struct Line {
    start: usize,
    end: usize,
    cross: f32,
    baseline: f32,
}

/// Whether two boxes overlap, by the very test the painter culls with
/// (`Painter::visible` in `eui-render`): strictly, edges touching is not
/// overlapping. A node the painter culls takes everything under it with
/// it, and so must a hit.
fn overlaps(r: Rect, c: Rect) -> bool {
    r.x < c.x + c.w && r.x + r.w > c.x && r.y < c.y + c.h && r.y + r.h > c.y
}

/// A scroll in flight, as the layout knows it (§7).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
    /// The least offset the glide passes, content px.
    pub lo: f32,
    /// The greatest.
    pub hi: f32,
    /// Baked offset less the offset on screen now: where the content is
    /// drawn, relative to where this layout put it.
    pub delta: (f32, f32),
}

/// One virtualised list's row tops, kept across frames.
///
/// The tops are the rows' heights added up: they change when a row's
/// height, the list's gap or its count does, and never when the list is
/// scrolled — which is why `set_scroll` marks [`dirty::SCROLL`] rather
/// than [`dirty::SELF`]. `id`, `gap`, `item_h` and `n` are the rest of
/// what they were computed from, checked because a node index can be
/// reused and a style can change without the tree saying which part did.
#[derive(Debug)]
struct RowTops {
    id: u32,
    gap: f32,
    item_h: f32,
    n: usize,
    tops: Vec<f32>,
    /// The last frame that read or wrote this entry.
    seen: u32,
}

/// What the engine needs from outside for one frame. (Not `Frame`: that is
/// the wire frame in `eui-proto`, and the two meet in the client.)
pub struct Env<'a> {
    /// The tree.
    pub session: &'a Session,
    /// The viewer's resolved theme.
    pub theme: &'a Resolved,
    /// The text engine.
    pub text: &'a mut dyn TextMeasurer,
}

impl Layout {
    /// An empty layout.
    pub fn new() -> Self {
        Self::default()
    }

    /// Lay out the whole tree into `viewport`. A poisoned or empty session
    /// yields an empty layout.
    pub fn compute(&mut self, f: &mut Env<'_>, viewport: Size) {
        let n = f.session.arena_len();
        // Rects, baselines and content sizes are only ever read behind
        // `present`, so they need sizing, not clearing. The two bitmaps are
        // what a frame resets: fifty thousand bytes each, not megabytes.
        if self.rect.len() < n {
            self.rect.resize(n, Rect::default());
            self.baseline.resize(n, 0.0);
            self.content.resize(n, Size::default());
        }
        self.present.clear();
        self.present.resize(n, false);
        self.hit_bits.clear();
        self.hit_bits.resize(n, 0);
        self.stack_order.clear();
        self.offsets.clear();
        self.floating.clear();
        self.settled = false;
        self.virtual_.clear();
        self.virtual_.resize(n, false);
        self.by_style_id.clear();
        self.placed_rows.clear();
        self.placed_ix.clear();
        self.overlays.clear();
        // Row tops survive a frame the list did not change in — a scroll is
        // not such a change (`dirty::SCROLL`). An index reused by another
        // node carries a different id, and the rest of what they were
        // computed from is checked where they are read.
        self.row_tops.retain(|ix, e| f.session.node(*ix).is_some_and(|n| n.id == e.id && n.dirty & (dirty::SELF | dirty::DESCENDANT) == 0));
        // Measures survive across frames for nodes nothing touched: the
        // session's dirty bits say which subtrees changed (a node's own
        // change sets SELF, its ancestors' DESCENDANT), and an index reused
        // by a new node carries a different id. A scroll or a repaint
        // measures nothing differently -- an offset is not a size, a
        // colour is not one -- so the scroller, the repainted node and
        // their ancestors keep theirs, and a scrolled frame re-measures the
        // rows entering the window and nothing else.
        self.generation = self.generation.wrapping_add(1);
        // Only when something changed. The sweep asks the session about
        // every entry it holds -- thirteen thousand of them on the gallery
        // -- and a frame with nothing dirty has nothing to drop: a window
        // being dragged wider re-lays-out constantly and dirties nothing,
        // so this ran for nothing on every configure.
        if f.session.is_dirty() {
            self.memo.retain(|k, _| f.session.node(NodeIx::from_raw(k.0)).is_some_and(|n| n.id == k.1 && n.dirty & (dirty::SELF | dirty::DESCENDANT) == 0));
        }
        self.stats = Stats::default();
        self.columns_atom = f.session.atom_id("columns");
        self.item_height_atom = f.session.atom_id("item_height");
        self.count_atom = f.session.atom_id("count");
        self.heights_atom = f.session.atom_id("heights");
        self.row_atom = f.session.atom_id("row");
        self.windowed.clear();
        self.anchored.clear();
        self.tracking.clear();
        self.viewport = viewport;

        let Some(root) = f.session.root() else { return };
        let m = self.measure(f, root, Constraint::Exact(viewport.w), Constraint::Exact(viewport.h));
        self.arrange(f, root, 0.0, 0.0, m.w, m.h);
        self.settle_anchored(f);
        // Rows scrolled out of a list are not dirty, so they would stay
        // memoised forever; a frame that did not touch them lets them go.
        let generation = self.generation;
        self.memo.retain(|_, (_, seen)| *seen == generation);
        self.row_tops.retain(|_, e| e.seen == generation);
        self.stats.memo_size = self.memo.len() as u32;
        self.settled = true;
    }

    /// Bring the last layout up to date with a scroll, when a scroll is all
    /// that happened: returns `false`, having changed nothing, when a full
    /// [`Self::compute`] is owed instead.
    ///
    /// A scroll moves a scroller's content and changes nothing it measured
    /// (`dirty::SCROLL`), so every box under it lands exactly where it was
    /// less the change of offset. `compute` still visited every node of the
    /// tree to find that out — the measures came from the memo, but the
    /// arrange walked, allocated each container's placement, and sorted
    /// each stack, all to add one number: a glide on a long page was a
    /// fifth of a core. Here the boxes under each scroller that moved are
    /// translated, and nothing else is touched.
    ///
    /// It declines — and the caller lays the tree out as ever — when:
    /// - anything in the tree changed besides offsets and colours;
    /// - the viewport did, or the measures were thrown away, or a glide was
    ///   set, since the last `compute`;
    /// - the scroller is virtualised (§7): which rows it holds depends on
    ///   the offset, and the window is recomputed rather than carried;
    /// - a popover or a pointer panel lives under the scroller, since those
    ///   are placed against the window and not against their parent.
    ///
    /// The caller says a scroll is all it did; this checks the tree agrees.
    pub fn scroll(&mut self, s: &Session, viewport: Size) -> bool {
        if !self.settled || viewport != self.viewport {
            return false;
        }
        let Some(root) = s.root() else { return false };
        if s.node(root).is_none_or(|n| n.dirty & (dirty::SELF | dirty::DESCENDANT) != 0) {
            return false;
        }
        // A pointer panel is placed at the hand by `compute`, and left where
        // the arrange put it when there is no hand; `track_pointer` may have
        // moved it since, so only the first case is one this can repeat.
        if self.pointer.is_none() && !self.tracking.is_empty() {
            return false;
        }
        // The scrollers that moved, found down the dirty path alone: a node
        // with no bit has nothing marked under it.
        let mut moved: Vec<(NodeIx, (f32, f32))> = Vec::new();
        let mut stack = vec![root];
        while let Some(ix) = stack.pop() {
            let Some(n) = s.node(ix) else { continue };
            if n.dirty == 0 {
                continue;
            }
            if n.dirty & dirty::SCROLL != 0 {
                // Not laid out last time — hidden, or a row a list did not
                // materialise — and so not laid out this time either.
                if let Some(o) = self.offsets.get(&ix).filter(|o| o.id == n.id) {
                    if self.row_tops.contains_key(&ix) || self.glides.contains_key(&ix) {
                        return false;
                    }
                    let (sx, sy) = n.scroll;
                    let at = ((sx as f32).clamp(0.0, o.max.0), (sy as f32).clamp(0.0, o.max.1));
                    if at != o.at {
                        moved.push((ix, at));
                    }
                }
            }
            stack.extend(n.children.iter().copied().filter(|c| s.node(*c).is_some_and(|c| c.dirty != 0)));
        }
        let under = |panel: NodeIx, scroller: NodeIx| {
            let mut cur = s.node(panel).map(|n| n.parent);
            while let Some(c) = cur.filter(|c| c.is_some()) {
                if c == scroller {
                    return true;
                }
                cur = s.node(c).map(|n| n.parent);
            }
            false
        };
        if moved.iter().any(|(scroller, _)| self.floating.iter().any(|p| under(*p, *scroller))) {
            return false;
        }
        for (ix, at) in moved {
            let Some(o) = self.offsets.get_mut(&ix) else { continue };
            let (dx, dy) = (o.at.0 - at.0, o.at.1 - at.1);
            o.at = at;
            for &c in s.children(ix) {
                self.shift(s, c, dx, dy);
            }
        }
        // What `compute` would have done for a panel at the pointer: the
        // hand is where the caller last said, and the panel goes there.
        if let Some((x, y)) = self.pointer {
            self.track_pointer(s, x, y);
        }
        self.stats = Stats { memo_size: self.memo.len() as u32, ..Stats::default() };
        true
    }

    /// Forget every memoised measure: the viewport, theme or scale changed,
    /// so nothing measured before applies.
    pub fn invalidate_all(&mut self) {
        self.memo.clear();
        self.row_tops.clear();
        self.settled = false;
    }

    /// Work done by the last `compute`.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The node's absolute border box, if it was laid out this frame.
    pub fn rect(&self, ix: NodeIx) -> Option<Rect> {
        let i = ix.raw() as usize;
        if self.present.get(i).copied().unwrap_or(false) {
            self.rect.get(i).copied()
        } else {
            None
        }
    }

    /// Overwrite a node's box after layout. A slider drag follows the
    /// pointer this frame without waiting for a style from the server.
    pub fn set_rect(&mut self, ix: NodeIx, r: Rect) {
        let i = ix.raw() as usize;
        if let Some(slot) = self.rect.get_mut(i) {
            *slot = r;
        }
        if let Some(slot) = self.present.get_mut(i) {
            *slot = true;
        }
    }

    /// True for a virtualised list row that was assigned a size but never
    /// measured: it has a rect and no laid-out content, so a painter must
    /// draw its box and nothing inside it.
    pub fn is_virtual(&self, ix: NodeIx) -> bool {
        self.virtual_.get(ix.raw() as usize).copied().unwrap_or(false)
    }

    /// First baseline from the node's top, if laid out.
    pub fn baseline(&self, ix: NodeIx) -> Option<f32> {
        self.rect(ix).and_then(|_| self.baseline.get(ix.raw() as usize).copied())
    }

    /// A virtualised list's row tops in content coordinates, as placed this
    /// frame, with the content's end as one more entry; `None` for anything
    /// else. Spec 03 §3: what `ArrowUp`/`ArrowDown` land on.
    pub fn row_tops(&self, list: NodeIx) -> Option<&[f32]> {
        self.rect(list)?;
        self.row_tops.get(&list).map(|e| e.tops.as_slice())
    }

    /// The windowed lists (§7.1) laid out this frame.
    pub fn windowed_lists(&self) -> &[NodeIx] {
        &self.windowed
    }

    /// §7.1: the rows of a windowed list that had a child this frame, in
    /// order; `None` for a list that is not windowed.
    pub fn placed_rows(&self, list: NodeIx) -> Option<&[u32]> {
        self.placed_rows.get(&list).map(Vec::as_slice)
    }

    /// §7.1: the rows of `list` that intersect the viewport plus two
    /// viewports of margin on each side at scroll offset `scroll_y`, as
    /// inclusive indices; `None` for an empty list or one not laid out.
    /// Two viewports: a wheel's worth of runway before a placeholder shows.
    pub fn row_window(&self, list: NodeIx, scroll_y: f32) -> Option<(u32, u32)> {
        self.row_span(list, scroll_y, 2.0, 2.0)
    }

    /// The rows within `before` viewports above the view and `after` below
    /// it, inclusive — `row_window` with the margin chosen by the caller. A
    /// drag asks about half a viewport around what it can see, to know
    /// whether the rows it holds are about to run out.
    pub fn row_span(&self, list: NodeIx, scroll_y: f32, before: f32, after: f32) -> Option<(u32, u32)> {
        let tops = self.row_tops(list)?;
        let n = tops.len().checked_sub(1).filter(|n| *n > 0)?;
        let view_h = self.rect(list)?.h;
        let (start, end) = (scroll_y - before * view_h, scroll_y + (1.0 + after) * view_h);
        let first = tops.partition_point(|t| *t <= start).saturating_sub(1).min(n.saturating_sub(1));
        let last = tops.partition_point(|t| *t < end).saturating_sub(1).min(n.saturating_sub(1));
        Some((first as u32, last as u32))
    }

    /// §7: a scroller is gliding between `lo` and `hi`, and its content
    /// stands `delta` from where the next layout puts it. A virtualised
    /// list then materialises the rows at both ends of the travel, so one
    /// layout serves the whole glide.
    pub fn set_glide(&mut self, ix: NodeIx, lo: f32, hi: f32, delta: (f32, f32)) {
        self.glides.insert(ix, Glide { lo, hi, delta });
        self.settled = false;
    }

    /// Where a gliding scroller's content stands now, for hit-testing.
    pub fn set_glide_delta(&mut self, ix: NodeIx, delta: (f32, f32)) {
        if let Some(g) = self.glides.get_mut(&ix) {
            g.delta = delta;
        }
    }

    /// The glide has landed, or was overtaken.
    pub fn clear_glide(&mut self, ix: NodeIx) {
        if self.glides.remove(&ix).is_some() {
            self.settled = false;
        }
    }

    /// No scroller is gliding.
    pub fn clear_glides(&mut self) {
        if !self.glides.is_empty() {
            self.glides.clear();
            self.settled = false;
        }
    }

    /// The glide on a scroller, if one is running.
    pub fn glide(&self, ix: NodeIx) -> Option<Glide> {
        self.glides.get(&ix).copied()
    }

    /// A `scroll` or `list` node's content extent, for clamping offsets.
    pub fn content_size(&self, ix: NodeIx) -> Option<Size> {
        self.rect(ix).and_then(|_| self.content.get(ix.raw() as usize).copied())
    }

    /// The deepest laid-out node under a point, honouring stack order and
    /// scroll clipping.
    pub fn hit(&self, s: &Session, x: f32, y: f32) -> Option<NodeIx> {
        self.hit_skipping(s, x, y, None)
    }

    /// The same, blind to one subtree. A drag asks this about what is under
    /// the hand while ignoring what is *in* it (06 §6.2): a folder dropped
    /// into itself is not a move, and without the exclusion the deepest node
    /// under the pointer is always the thing being carried.
    pub fn hit_skipping(&self, s: &Session, x: f32, y: f32, skip: Option<NodeIx>) -> Option<NodeIx> {
        let root = s.root()?;
        let whole = Rect::new(f32::MIN / 2.0, f32::MIN / 2.0, f32::MAX, f32::MAX);
        // An `overlay` paints in the top layer, above everything and
        // clipped by nothing (03 §2.4), so it is asked first and asked
        // outside whatever would have clipped it. The layout listed them
        // as it went.
        for top in self.overlays.iter().rev() {
            if let Some(hit) = self.hit_in(s, *top, x, y, whole, skip) {
                return Some(hit);
            }
        }
        self.hit_in(s, root, x, y, whole, skip)
    }

    /// The style resolved this frame for a style id, for a painter that
    /// would otherwise resolve it again per node.
    ///
    /// It carries no [`by_kind`] adjustment: the painter wants colours,
    /// radii and borders, none of which a kind changes; the one thing that
    /// does — a `slot`'s direction — is the layout's business and never the
    /// painter's.
    ///
    /// `owner` is the node's, because 01 §2.7 gives every island its own
    /// style table and an id means nothing without it.
    pub fn style_for(&self, owner: u16, style_id: u32) -> Option<Style> {
        self.by_style_id.get(&(owner, style_id)).copied()
    }

    fn hit_in(&self, s: &Session, ix: NodeIx, x: f32, y: f32, clip: Rect, skip: Option<NodeIx>) -> Option<NodeIx> {
        if skip == Some(ix) {
            return None;
        }
        // Nothing under a point outside the clip can be hit: the clip only
        // narrows on the way down, and a glide moves the point with it.
        if !clip.contains(x, y) {
            return None;
        }
        let rect = self.rect(ix)?;
        // The painter culls a node whose box misses the clip, and everything
        // under it with it (`node_inner` in `eui-render`'s paint), so what is
        // hit here is what is on screen and nothing that is not. Without this
        // a hit visited every node of the tree — every row of a long page
        // scrolled out of view — on every pointer move.
        if !overlaps(rect, clip) {
            return None;
        }
        // 04 §5: a panel placed at the pointer is under the hand by
        // construction, so asking it first would put it between the pointer
        // and the thing it describes — a tooltip would answer the hover that
        // shows it, and flicker. It is painted, never pointed at.
        if self.tracking.contains(&ix) {
            return None;
        }
        let node = s.node(ix)?;
        let bits = self.hit_bits.get(ix.raw() as usize).copied().unwrap_or(0);
        let clips = bits & HIT_CLIPS != 0;
        let inner_clip = if clips { clip.intersect(&rect) } else { clip };
        if clips && !inner_clip.contains(x, y) {
            return None;
        }
        // §7: a scroller mid-glide draws its content `delta` from where
        // this layout put it, so its children are asked about the point
        // moved back by as much -- and the clip with it, since the clip is
        // where the content shows through, not where it was put.
        let glide = if clips && matches!(node.kind, NodeKind::Scroll | NodeKind::List) { self.glides.get(&ix) } else { None };
        let (cx, cy, child_clip) = match glide {
            Some(g) => (x - g.delta.0, y - g.delta.1, Rect::new(inner_clip.x - g.delta.0, inner_clip.y - g.delta.1, inner_clip.w, inner_clip.h)),
            None => (x, y, inner_clip),
        };
        // Topmost first: later children paint over earlier ones, higher z
        // paints over lower. A virtualised list is asked about the rows it
        // placed, not the thousands it did not; a stack out of z order about
        // its children in the order the layout sorted them into.
        let order: &[NodeIx] = if bits & HIT_PLACED != 0 {
            self.placed_ix.get(&ix).map_or(&[][..], Vec::as_slice)
        } else if bits & HIT_STACK != 0 {
            self.stack_order.get(&ix).map_or(node.children.as_slice(), Vec::as_slice)
        } else {
            &node.children
        };
        for child in order.iter().rev() {
            // Overlays were asked first, in the top layer.
            if s.node(*child).is_some_and(|n| n.kind == NodeKind::Overlay) {
                continue;
            }
            if let Some(hit) = self.hit_in(s, *child, cx, cy, child_clip, skip) {
                return Some(hit);
            }
        }
        if rect.contains(x, y) {
            Some(ix)
        } else {
            None
        }
    }

    /// The style resolved this frame for the node's style id; absent for a
    /// style id that no laid-out node used, which hit-testing treats as
    /// "not a stack" rather than guessing.
    fn style_of(&self, s: &Session, ix: NodeIx) -> Option<Style> {
        let node = s.node(ix)?;
        let mut st = self.by_style_id.get(&(node.owner, node.style)).copied()?;
        by_kind(node.kind, &mut st);
        Some(st)
    }

    fn style(&mut self, f: &Env<'_>, ix: NodeIx) -> Style {
        let (owner, style_id, kind) = f.session.node(ix).map_or((0, 0, NodeKind::Box), |n| (n.owner, n.style, n.kind));
        let mut st = if let Some(st) = self.by_style_id.get(&(owner, style_id)) {
            *st
        } else {
            // `Session::style_of` already resolves through the node's owner,
            // so this is the record that node really wears.
            let st = Style::resolve(&f.session.style_of(ix), f.theme);
            self.by_style_id.insert((owner, style_id), st);
            st
        };
        by_kind(kind, &mut st);
        st
    }

    fn int_prop(&self, f: &Env<'_>, ix: NodeIx, atom: Option<u32>) -> Option<i64> {
        let atom = atom?;
        match f.session.node(ix)?.prop(atom)? {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    // ------------------------------------------------------------- measure

    fn measure(&mut self, f: &mut Env<'_>, ix: NodeIx, cw: Constraint, ch: Constraint) -> Metrics {
        let id = f.session.node(ix).map_or(0, |n| n.id);
        // A text leaf whose style says nothing about its height is as tall
        // as its lines, whatever room it was offered: `measure_uncached`
        // reads the height constraint only to resolve a height, a min or a
        // max, and an `Exact` one, which sets the size outright. So every
        // other height it is asked under is the same question, and is
        // memoised as one. This is what keeps a paragraph of one node per
        // word from being measured once more for every pass of every
        // ancestor — a 630-line markdown page went from ten measures a node
        // to three.
        let ch_key = if matches!(ch, Constraint::Exact(_)) || !self.height_free_text(f, ix) { ch } else { Constraint::Unbounded };
        let key = (ix.raw(), id, cw.key(), ch_key.key());
        let generation = self.generation;
        if let Some((m, seen)) = self.memo.get_mut(&key) {
            *seen = generation;
            self.stats.memo_hits = self.stats.memo_hits.saturating_add(1);
            return *m;
        }
        self.stats.measures = self.stats.measures.saturating_add(1);
        let m = self.measure_uncached(f, ix, cw, ch);
        self.memo.insert(key, (m, generation));
        m
    }

    /// A `text` node with no height, min-height or max-height of its own:
    /// nothing in its measurement reads a height constraint short of `Exact`.
    fn height_free_text(&mut self, f: &mut Env<'_>, ix: NodeIx) -> bool {
        if f.session.node(ix).map(|n| n.kind) != Some(NodeKind::Text) {
            return false;
        }
        let st = self.style(f, ix);
        matches!(st.height, Length::Auto) && matches!(st.min_height, Length::Auto) && matches!(st.max_height, Length::Auto)
    }

    fn measure_uncached(&mut self, f: &mut Env<'_>, ix: NodeIx, cw: Constraint, ch: Constraint) -> Metrics {
        let st = self.style(f, ix);
        if st.display == Display::None {
            return Metrics::default();
        }
        let Some(node) = f.session.node(ix) else { return Metrics::default() };
        let kind = node.kind;

        // Exact wins: the parent decided. Otherwise the node's own dims,
        // under its own max: `width: 100%` with `max_width: 480` is 480.
        let own_w = match cw {
            Constraint::Exact(v) => Some(v),
            _ => st.width.resolve(cw).map(|w| st.clamp_w(w, cw)),
        };
        // And with no width of its own, `max_width` narrows what the content
        // is measured against *before* it is measured, as in CSS. Clamping
        // the result afterwards, which is what this did, measured a
        // paragraph as one line and then drew it on three, over whatever
        // came next.
        let cw_content = match (cw, st.max_width.resolve(cw)) {
            (Constraint::Exact(_), _) | (_, None) => cw,
            (c, Some(max)) => Constraint::AtMost(c.bound().map_or(max, |b| b.min(max))),
        };
        let own_h = match ch {
            Constraint::Exact(v) => Some(v),
            _ => st.height.resolve(ch),
        };
        let inner_w = own_w.map_or(cw_content.shrink(st.inset_h()), |w| Constraint::Exact((w - st.inset_h()).max(0.0)));
        let inner_h = own_h.map_or(ch.shrink(st.inset_v()), |h| Constraint::Exact((h - st.inset_v()).max(0.0)));

        let (content, baseline) = match kind {
            NodeKind::Text | NodeKind::Input | NodeKind::TextArea => {
                let text = f.session.text_of(ix).unwrap_or("");
                let masked = f.session.is_secret(ix).then(|| eui_tree::secret_display(text));
                // 03 §3: an empty field is measured as though it held its
                // placeholder, so one sized by its content does not clip its
                // own hint. `shown_placeholder` is `None` for a `text` node
                // and for a field that has a value.
                let shown = f.session.shown_placeholder(ix).or(masked.as_deref()).unwrap_or(text);
                let tm = f.text.measure(shown, st.font, inner_w.bound(), st.line_clamp);
                let mut size = Size::new(tm.width, tm.height);
                if kind != NodeKind::Text {
                    // An editable field is at least one control tall and never
                    // collapses to zero width when empty.
                    size.h = size.h.max(f.theme.control.get(1).copied().unwrap_or(36.0) - st.inset_v());
                    size.w = size.w.max(st.font.size * 4.0);
                }
                (size, Some(tm.baseline))
            }
            // An icon with no size of its own takes one from the text beside
            // it, so `icon("check")` in a row of labels needs no measurement
            // from the server and follows the viewer's font scale.
            NodeKind::Icon => {
                let side = (st.font.size * 1.25).max(1.0);
                (Size::new(side, side), None)
            }
            NodeKind::Image | NodeKind::Video => {
                let hash = node.props.iter().find_map(|(_, v)| match v {
                    Value::Asset(h) => Some(*h),
                    _ => None,
                });
                let (w, h) = hash.and_then(|h| f.text.asset_size(&h)).unwrap_or((0.0, 0.0));
                (Size::new(w, h), None)
            }
            // A scene has **no** intrinsic size, and that is a decision
            // rather than an omission. The `Image` arm above takes the first
            // `Value::Asset` prop it finds, which is unambiguous for a
            // picture and meaningless for a scene: `shader` and `mesh` are
            // both assets, and neither is a width. So the server says how
            // big a scene is, the way it does for a `spacer`.
            NodeKind::Scene | NodeKind::Spacer => (Size::default(), None),
            // A score takes the width it is given, as a block of text does,
            // and its height is the engraving's at that width — the client
            // engraves (03 §1.4), so the measurer answers.
            NodeKind::Score => {
                let w = inner_w.bound().unwrap_or(0.0);
                let h = f.session.score_props(ix).map_or(0.0, |p| f.text.score_height(&p, w));
                (Size::new(w, h), None)
            }
            // A formula's size is its ink box, and its baseline is where the
            // text around it sits (03 §1.5, §4.5 here): the client typesets.
            NodeKind::Math => match f.session.math_props(ix, st.font.size).and_then(|p| f.text.math_box(&p)) {
                Some((w, h, d)) => (Size::new(w, h + d), Some(h)),
                None => (Size::default(), None),
            },
            NodeKind::Divider => (Size::new(1.0, 1.0), None),
            NodeKind::Scroll | NodeKind::List => {
                let p = self.place_scroll(f, ix, st, inner_w, inner_h, true);
                let baseline = p.baseline;
                let content = p.content;
                self.give_placed(p.children);
                if let Some(slot) = self.content.get_mut(ix.raw() as usize) {
                    *slot = content;
                }
                // A scroll box is bounded by what it was given, but it is
                // not obliged to fill it. `AtMost` means "shrink to fit, but
                // no larger than this" everywhere else in this engine, and
                // reading it as a target here is what made a code viewer in
                // a tall column take the whole column and show a field of
                // empty background under its last line. `Exact` still wins:
                // a scroll told what size to be is that size.
                let fit = |c: Constraint, content: f32| match c {
                    Constraint::Exact(v) => v,
                    Constraint::AtMost(v) => content.min(v),
                    Constraint::Unbounded => content,
                };
                let visible = Size::new(fit(inner_w, content.w), fit(inner_h, content.h));
                (visible, baseline)
            }
            _ => {
                let p = self.place(f, ix, st, inner_w, inner_h);
                let out = (p.content, p.baseline);
                self.give_placed(p.children);
                out
            }
        };

        let w = own_w.unwrap_or(content.w + st.inset_h());
        let h = own_h.unwrap_or(content.h + st.inset_v());
        let w = match cw {
            Constraint::Exact(v) => v,
            _ => st.clamp_w(w, cw),
        };
        let h = match ch {
            Constraint::Exact(v) => v,
            _ => st.clamp_h(h, ch),
        };
        let baseline = baseline.map_or(h, |b| b + st.padding.t + st.border.t);
        Metrics { w, h, baseline, content_w: content.w + st.inset_h(), content_h: content.h + st.inset_v() }
    }

    // ------------------------------------------------------------- arrange

    fn arrange(&mut self, f: &mut Env<'_>, ix: NodeIx, x: f32, y: f32, w: f32, h: f32) {
        let i = ix.raw() as usize;
        let st = self.style(f, ix);
        let m = self.measure(f, ix, Constraint::Exact(w), Constraint::Exact(h));
        if let Some(r) = self.rect.get_mut(i) {
            *r = Rect::new(x, y, w, h);
        }
        if let Some(b) = self.baseline.get_mut(i) {
            *b = m.baseline;
        }
        if let Some(p) = self.present.get_mut(i) {
            *p = st.display != Display::None;
        }
        if st.display == Display::None {
            return;
        }
        let session = f.session;
        let Some(node) = session.node(ix) else { return };
        let kind = node.kind;
        if kind == NodeKind::Overlay && f.session.root() != Some(ix) {
            self.overlays.push(ix);
        }
        let (sx, sy) = node.scroll;
        let inner_w = Constraint::Exact((w - st.inset_h()).max(0.0));
        let inner_h = Constraint::Exact((h - st.inset_v()).max(0.0));

        let placement = match kind {
            NodeKind::Scroll | NodeKind::List => self.place_scroll(f, ix, st, inner_w, inner_h, false),
            NodeKind::Text | NodeKind::Input | NodeKind::TextArea | NodeKind::Image | NodeKind::Icon | NodeKind::Video | NodeKind::Spacer | NodeKind::Divider => Placement::default(),
            _ => self.place(f, ix, st, inner_w, inner_h),
        };
        if let Some(slot) = self.content.get_mut(i) {
            *slot = placement.content;
        }
        let scrolls = matches!(kind, NodeKind::Scroll | NodeKind::List);
        let mut bits = if scrolls || st.clip { HIT_CLIPS } else { 0 };
        if scrolls && self.placed_ix.contains_key(&ix) {
            bits |= HIT_PLACED;
        }
        if st.display == Display::Stack {
            // The order a hit asks them in, kept only when it is not the
            // tree's: the placement is a subsequence of the children
            // exactly when the z sort moved nothing.
            let mut tree = node.children.iter();
            if !placement.children.iter().all(|p| tree.any(|c| *c == p.ix)) {
                self.stack_order.insert(ix, placement.children.iter().map(|p| p.ix).collect());
                bits |= HIT_STACK;
            }
        }
        if let Some(b) = self.hit_bits.get_mut(i) {
            *b = bits;
        }

        let (ox, oy) = if scrolls {
            // Clamp the offset to the content; the session keeps the raw
            // value and the client normalises it after each frame.
            let max_x = (placement.content.w - inner_w.bound().unwrap_or(0.0)).max(0.0);
            let max_y = (placement.content.h - inner_h.bound().unwrap_or(0.0)).max(0.0);
            let at = ((sx as f32).clamp(0.0, max_x), (sy as f32).clamp(0.0, max_y));
            self.offsets.insert(ix, Offset { id: node.id, at, max: (max_x, max_y) });
            at
        } else {
            (0.0, 0.0)
        };
        let base_x = x + st.border.l + st.padding.l - ox;
        let base_y = y + st.border.t + st.padding.t - oy;

        for &p in &placement.children {
            if p.virtual_ {
                // Present with a rect so hit-testing and scrollbars are right,
                // but its own subtree is not visited.
                let ci = p.ix.raw() as usize;
                if let Some(r) = self.rect.get_mut(ci) {
                    *r = Rect::new(base_x + p.x, base_y + p.y, p.w, p.h);
                }
                if let Some(pr) = self.present.get_mut(ci) {
                    *pr = true;
                }
                if let Some(v) = self.virtual_.get_mut(ci) {
                    *v = true;
                }
                continue;
            }
            self.arrange(f, p.ix, base_x + p.x, base_y + p.y, p.w, p.h);
        }
        self.give_placed(placement.children);
        if st.display == Display::Stack {
            self.note_anchored(f, ix);
        }
    }

    /// §5: an absolute `overlay` in a `stack` is a popover — it hangs off
    /// the stack's first in-flow child rather than sitting on the stack's
    /// own corner. Both boxes are wanted in viewport coordinates, so the
    /// pair is only noted here and settled when the walk is over.
    fn note_anchored(&mut self, f: &mut Env<'_>, ix: NodeIx) {
        let session = f.session;
        let children = session.children(ix);
        let Some(anchor) = children.iter().copied().find(|c| {
            let st = self.style(f, *c);
            st.display != Display::None && !st.position.out_of_flow()
        }) else {
            return;
        };
        for &c in children {
            let st = self.style(f, c);
            let overlay = session.node(c).is_some_and(|n| n.kind == NodeKind::Overlay);
            if overlay && st.position.out_of_flow() && st.display != Display::None {
                self.anchored.push((c, anchor));
            }
        }
    }

    /// Put every popover where it fits: under what it hangs off, over it
    /// when the window has no room below, and never past an edge. The
    /// panel's top margin is the gap it keeps from its anchor.
    fn settle_anchored(&mut self, f: &mut Env<'_>) {
        let pairs = std::mem::take(&mut self.anchored);
        for &(panel, anchor) in &pairs {
            self.floating.push(panel);
            let (Some(p), Some(a)) = (self.rect(panel), self.rect(anchor)) else { continue };
            let gap = self.style(f, panel).margin.t;
            // §5: a panel that follows the pointer is placed against the hand
            // rather than against the box it hangs off. Its anchor still says
            // *which* stack it belongs to, and it is still measured against
            // the window; only the origin comes from somewhere else.
            if self.style(f, panel).position == Position::Pointer {
                self.tracking.push(panel);
                if let Some((x, y)) = self.pointer {
                    self.place_at_pointer(f.session, panel, x, y, gap);
                }
                continue;
            }
            let below = a.y + a.h + gap;
            let above = a.y - gap - p.h;
            // Below unless it would fall out of the window and there is
            // more room above; then clamped, so a panel taller than the
            // window still starts inside it.
            let room_below = self.viewport.h - (a.y + a.h + gap);
            let room_above = a.y - gap;
            let y = if below + p.h <= self.viewport.h || room_below >= room_above { below } else { above };
            let y = y.clamp(0.0, (self.viewport.h - p.h).max(0.0));
            let x = a.x.clamp(0.0, (self.viewport.w - p.w).max(0.0));
            self.shift(f.session, panel, x - p.x, y - p.y);
        }
        let mut pairs = pairs;
        pairs.clear();
        self.anchored = pairs;
    }

    /// Where the pointer is, for the next layout. `None` when it has left the
    /// window, which leaves a tracking panel wherever it was — it is about to
    /// be hidden by the `pointer_leave` that follows anyway.
    pub fn set_pointer(&mut self, at: Option<(f32, f32)>) {
        self.pointer = at;
    }

    /// Whether a drag is live, which decides which side of the cursor a panel
    /// that follows it sits on (04 §5).
    pub fn set_carrying(&mut self, carrying: bool) {
        self.carrying = carrying;
    }

    /// Follow the pointer without laying anything out again. The panels were
    /// measured this frame and only their origin moves, so this is a handful
    /// of additions per move rather than a walk of the tree. Returns whether
    /// anything moved, which is whether the frame needs painting again.
    pub fn track_pointer(&mut self, s: &Session, x: f32, y: f32) -> bool {
        self.pointer = Some((x, y));
        let panels = std::mem::take(&mut self.tracking);
        let mut moved = false;
        for panel in &panels {
            let gap = self.style_of(s, *panel).map_or(0.0, |st| st.margin.t);
            moved |= self.place_at_pointer(s, *panel, x, y, gap);
        }
        self.tracking = panels;
        moved
    }

    /// The hand is the anchor: **above** the cursor by the panel's own top
    /// margin and centred on it, because a chip under the fingertip is a chip
    /// the fingertip covers, and because a hand approaching from below sees
    /// what it is pointing at rather than its own knuckles. It drops under
    /// the cursor only when there is no room over it, and is clamped to the
    /// window on both axes either way.
    fn place_at_pointer(&mut self, s: &Session, panel: NodeIx, x: f32, y: f32, gap: f32) -> bool {
        let Some(p) = self.rect(panel) else { return false };
        // Two panels, two rules. A tooltip describes what is under the cursor,
        // so it sits over it and centred — under the cursor it would be under
        // the fingertip. A drag's panel *is* what is under the cursor, so it
        // hangs from the hand, below and to the right, the way a carried thing
        // hangs; it goes above only when there is no room below.
        let (ty, tx) = if self.carrying {
            let below = y + gap;
            let ty = if below + p.h <= self.viewport.h { below } else { y - gap - p.h };
            (ty, x + gap)
        } else {
            let above = y - gap - p.h;
            (if above >= 0.0 { above } else { y + gap }, x - p.w / 2.0)
        };
        let ty = ty.clamp(0.0, (self.viewport.h - p.h).max(0.0));
        let tx = tx.clamp(0.0, (self.viewport.w - p.w).max(0.0));
        if (tx - p.x).abs() < 0.5 && (ty - p.y).abs() < 0.5 {
            return false;
        }
        self.shift(s, panel, tx - p.x, ty - p.y);
        true
    }

    /// Move a laid-out subtree bodily: a popover to where it fits, the
    /// content of a scroller that scrolled. Only boxes change; nothing is
    /// measured or placed again. Walked with a stack kept for the purpose
    /// rather than by recursion that copied each node's children.
    fn shift(&mut self, s: &Session, ix: NodeIx, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let mut stack = self.take_ix();
        stack.push(ix);
        while let Some(n) = stack.pop() {
            let i = n.raw() as usize;
            if self.present.get(i).copied().unwrap_or(false) {
                if let Some(r) = self.rect.get_mut(i) {
                    r.x += dx;
                    r.y += dy;
                }
            }
            stack.extend_from_slice(s.children(n));
        }
        self.give_ix(stack);
    }

    fn take_ix(&mut self) -> Vec<NodeIx> {
        self.scratch.ix.pop().unwrap_or_default()
    }

    fn give_ix(&mut self, mut v: Vec<NodeIx>) {
        v.clear();
        self.scratch.ix.push(v);
    }

    fn take_placed(&mut self) -> Vec<Placed> {
        self.scratch.placed.pop().unwrap_or_default()
    }

    /// A placement's children, back to the pool once they are placed.
    fn give_placed(&mut self, mut v: Vec<Placed>) {
        v.clear();
        self.scratch.placed.push(v);
    }

    // --------------------------------------------------------------- place

    /// Dispatch on `display`. Absolute children of a non-stack container are
    /// placed as if in a stack over the same content box, after the flow.
    fn place(&mut self, f: &mut Env<'_>, ix: NodeIx, st: Style, inner_w: Constraint, inner_h: Constraint) -> Placement {
        let mut p = match st.display {
            Display::Row | Display::Column => self.place_flow(f, ix, st, inner_w, inner_h, None),
            Display::Stack => return self.place_stack(f, ix, st, inner_w, inner_h, false),
            Display::Grid => self.place_grid(f, ix, st, inner_w, inner_h),
            Display::None => Placement::default(),
        };
        let abs = self.place_stack(f, ix, st, inner_w, inner_h, true);
        p.children.extend_from_slice(&abs.children);
        self.give_placed(abs.children);
        p
    }

    /// §7: a column with indefinite height (and width when `scroll_both`),
    /// virtualised when the node is a `list` carrying `item_height`.
    /// `measure_only` skips materialising off-screen rows: a measure pass
    /// wants the content size, and only `arrange` places children.
    fn place_scroll(&mut self, f: &mut Env<'_>, ix: NodeIx, st: Style, inner_w: Constraint, inner_h: Constraint, measure_only: bool) -> Placement {
        let col = Style { display: Display::Column, wrap: Wrap::NoWrap, ..st };
        let content_w = if st.scroll_both { Constraint::Unbounded } else { inner_w };
        let is_list = f.session.node(ix).map(|n| n.kind) == Some(NodeKind::List);
        let virt = if is_list {
            self.int_prop(f, ix, self.item_height_atom).filter(|h| *h > 0).map(|h| {
                let sy = f.session.node(ix).map(|n| n.scroll.1).unwrap_or(0) as f32;
                let vh = inner_h.bound().unwrap_or(self.viewport.h);
                // §7: mid-glide the window covers both ends of the travel.
                match self.glides.get(&ix) {
                    Some(g) => (h as f32, g.lo.min(sy) - vh, g.hi.max(sy) + 2.0 * vh),
                    None => (h as f32, sy - vh, sy + 2.0 * vh),
                }
            })
        } else {
            None
        };
        match virt {
            Some(v) => self.place_virtual_list(f, ix, col, content_w, v, measure_only),
            None => self.place_flow(f, ix, col, content_w, Constraint::Unbounded, None),
        }
    }

    /// §7, the virtualised case, done arithmetically: row `i` sits at
    /// `i × (item height + gap)`, so a row outside the window costs nothing
    /// at all — it is not measured, not placed, and has no rect this frame.
    /// It cannot be hit or painted anyway; the content size, which is what
    /// scrollbars need, comes from the count. Running the general flow over
    /// ten thousand such rows was milliseconds of work for numbers this
    /// arithmetic produces for free. `measure_only` is the measure pass,
    /// which wants the content size and places nothing.
    fn place_virtual_list(&mut self, f: &mut Env<'_>, ix: NodeIx, st: Style, inner_w: Constraint, (item_h, start, end): (f32, f32, f32), measure_only: bool) -> Placement {
        self.stats.list_placements = self.stats.list_placements.saturating_add(1);
        let children: &[NodeIx] = f.session.children(ix);
        let width = inner_w.bound().unwrap_or(0.0);
        // §7.1: a list with a `count` has rows the tree does not hold; its
        // children name their row. Otherwise every child is a row.
        let count = self.int_prop(f, ix, self.count_atom).filter(|c| *c >= 0).map(|c| c as usize);
        let n = count.unwrap_or(children.len());
        // §7: a row's height is the list's `item_height` unless the row
        // carries its own — or, windowed, the `heights` entry for it. Rows
        // are walked once for their tops — an add per row, no measure — so
        // a feed of cards of two heights still costs nothing off screen.
        let atom = self.item_height_atom;
        let id = f.session.node(ix).map_or(0, |n| n.id);
        let generation = self.generation;
        // The tops of the rows this list had last frame still are its tops
        // unless a row, the gap or the count changed — a scroll is none of
        // those. Rebuilding them was the whole cost of a scrolled frame:
        // ten thousand additions, and a prop read per row, to move a
        // window by a few pixels.
        let stale = !self.row_tops.get(&ix).is_some_and(|e| e.id == id && e.gap == st.gap && e.item_h == item_h && e.n == n);
        if stale {
            let mut tops: Vec<f32> = Vec::with_capacity(n.saturating_add(1));
            let mut y = 0.0f32;
            if count.is_some() {
                let heights: Vec<f32> = match self.heights_atom.and_then(|a| f.session.node(ix)?.prop(a)) {
                    Some(Value::List(items)) => items
                        .iter()
                        .map(|v| {
                            if let Value::Int(h) = v {
                                if *h > 0 {
                                    *h as f32
                                } else {
                                    item_h
                                }
                            } else {
                                item_h
                            }
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                for i in 0..n {
                    tops.push(y);
                    y += heights.get(i).copied().unwrap_or(item_h) + st.gap;
                }
            } else {
                for &c in children {
                    tops.push(y);
                    let h = self.int_prop(f, c, atom).filter(|h| *h > 0).map_or(item_h, |h| h as f32);
                    y += h + st.gap;
                }
            }
            tops.push(y);
            self.row_tops.insert(ix, RowTops { id, gap: st.gap, item_h, n, tops, seen: generation });
            self.stats.rows_added_up = self.stats.rows_added_up.saturating_add(1);
        }
        // The window, and the tops the rows in it need. Only those are
        // copied out, so the placement below borrows nothing.
        let (content_h, first, last, window, win_tops) = {
            let Some(entry) = self.row_tops.get_mut(&ix) else {
                return Placement { children: Vec::new(), content: Size::new(width, 0.0), baseline: None };
            };
            entry.seen = generation;
            let tops = &entry.tops;
            let content_h = if n == 0 { 0.0 } else { (tops.last().copied().unwrap_or(0.0) - st.gap).max(0.0) };
            let first = tops.partition_point(|t| *t <= start).saturating_sub(1).min(n.saturating_sub(1));
            let last = tops.partition_point(|t| *t < end).saturating_sub(1).min(n.saturating_sub(1));
            let window = if n == 0 { 0 } else { last.saturating_sub(first).saturating_add(1) };
            let win_tops = if measure_only || n == 0 { Vec::new() } else { tops.get(first..=last).map(<[f32]>::to_vec).unwrap_or_default() };
            (content_h, first, last, window, win_tops)
        };
        self.stats.rows_virtual = self.stats.rows_virtual.saturating_add(n.saturating_sub(window) as u32);
        if measure_only || n == 0 {
            return Placement { children: Vec::new(), content: Size::new(width, content_h), baseline: None };
        }
        if count.is_some() {
            self.windowed.push(ix);
        }
        // Which child sits in which row: its `row` prop when windowed, its
        // position otherwise. Only rows in the window are placed.
        let rows: Vec<(usize, NodeIx)> = if count.is_some() {
            let mut rows: Vec<(usize, NodeIx)> =
                children.iter().filter_map(|&c| self.int_prop(f, c, self.row_atom).filter(|r| *r >= 0).map(|r| (r as usize, c))).filter(|(r, _)| *r >= first && *r <= last && *r < n).collect();
            rows.sort_by_key(|(r, _)| *r);
            self.placed_rows.insert(ix, rows.iter().map(|(r, _)| *r as u32).collect());
            rows
        } else {
            children.iter().enumerate().take(last.saturating_add(1)).skip(first).map(|(i, &c)| (i, c)).collect()
        };
        self.placed_ix.insert(ix, rows.iter().map(|(_, c)| *c).collect());
        let mut placed = self.take_placed();
        placed.reserve(window);
        let mut first_baseline = None;
        for (i, c) in rows {
            self.stats.rows_measured = self.stats.rows_measured.saturating_add(1);
            let y = win_tops.get(i.saturating_sub(first)).copied().unwrap_or(0.0);
            let cst = self.style(f, c);
            if cst.display == Display::None {
                continue;
            }
            let m = self.measure(f, c, Constraint::Exact((width - cst.margin.horizontal()).max(0.0)), Constraint::Unbounded);
            if first_baseline.is_none() {
                first_baseline = Some(y + cst.margin.t + m.baseline);
            }
            placed.push(Placed { ix: c, x: cst.margin.l, y: y + cst.margin.t, w: m.w, h: m.h, virtual_: false });
        }
        Placement { children: placed, content: Size::new(width, content_h), baseline: first_baseline }
    }

    /// §4. `virt` is `(item height, window start, window end)` for a
    /// virtualised list.
    ///
    /// Its working vectors come from [`Scratch`] and go back to it, so a
    /// frame that places a thousand containers allocates for the deepest
    /// nesting once rather than for every container every frame; the lines
    /// are ranges of the items rather than a vector of indices each.
    fn place_flow(&mut self, f: &mut Env<'_>, ix: NodeIx, st: Style, inner_w: Constraint, inner_h: Constraint, virt: Option<(f32, f32, f32)>) -> Placement {
        let row = st.display == Display::Row;
        let (main_c, cross_c) = if row { (inner_w, inner_h) } else { (inner_h, inner_w) };
        // A copy of the reference, not of the children: the session outlives
        // this call, and `f` is lent mutably below.
        let session = f.session;
        let mut items = self.scratch.items.pop().unwrap_or_default();
        let mut lines = self.scratch.lines.pop().unwrap_or_default();
        let mut cursor = 0.0f32; // for virtualisation, main-axis position so far

        // §4.1 hypothetical main sizes.
        for &c in session.children(ix) {
            let cst = self.style(f, c);
            if cst.display == Display::None || cst.position.out_of_flow() {
                continue;
            }
            let (m_before, m_after, c_before, c_after) = if row { (cst.margin.l, cst.margin.r, cst.margin.t, cst.margin.b) } else { (cst.margin.t, cst.margin.b, cst.margin.l, cst.margin.r) };
            let mut virtual_ = false;
            let hyp_cross = self.stretched_width(st, cst, cross_c, row, c_before + c_after).unwrap_or_else(|| cross_c.loosen());
            let hyp = if let Some((item_h, start, end)) = virt {
                let outside = cursor + item_h < start || cursor > end;
                if outside {
                    virtual_ = true;
                    item_h
                } else {
                    self.hyp_main(f, c, cst, main_c, hyp_cross, row)
                }
            } else {
                self.hyp_main(f, c, cst, main_c, hyp_cross, row)
            };
            let hyp = if row { cst.clamp_w(hyp, main_c) } else { cst.clamp_h(hyp, main_c) };
            let min_dim = if row { cst.min_width } else { cst.min_height };
            let scrolls = matches!(session.node(c).map(|n| n.kind), Some(NodeKind::Scroll | NodeKind::List)) || cst.scroll_both;
            let auto_min = if !virtual_ && cst.shrink > 0.0 && !scrolls && min_dim.resolve(main_c).is_none() {
                // min(content size, specified size), as CSS does: a box given
                // `width: 200` with nothing inside still shrinks. Along a row
                // the content size is the *min-content* width — the longest
                // word, measured as if the width were zero — so a paragraph
                // wraps before it squeezes its siblings; down a column it is
                // the height at the width on offer.
                let main_for_min = if row { Constraint::AtMost(0.0) } else { main_c.loosen().shrink(m_before + m_after) };
                let cross = self.stretched_width(st, cst, cross_c, row, c_before + c_after).unwrap_or_else(|| cross_c.loosen());
                let m = self.measure_axes(f, c, row, main_for_min, cross);
                Some(if row { m.content_w.min(m.w) } else { m.content_h.min(m.h) })
            } else {
                None
            };
            cursor += hyp + m_before + m_after + st.gap;
            items.push(Item { ix: c, st: cst, hyp, main: hyp, cross: 0.0, m_before, m_after, c_before, c_after, frozen: false, virtual_, baseline: 0.0, auto_min });
        }

        // §4.2 lines: consecutive runs of the items.
        if st.wrap == Wrap::NoWrap || main_c.bound().is_none() {
            lines.push(Line { start: 0, end: items.len(), ..Line::default() });
        } else {
            let bound = main_c.bound().unwrap_or(f32::MAX);
            let mut used = 0.0f32;
            let mut start = 0usize;
            for (i, it) in items.iter().enumerate() {
                let outer = it.hyp + it.m_before + it.m_after;
                let needed = if i == start { outer } else { used + st.gap + outer };
                if i > start && needed > bound + 1e-3 {
                    lines.push(Line { start, end: i, ..Line::default() });
                    start = i;
                    used = outer;
                } else {
                    used = needed;
                }
            }
            lines.push(Line { start, end: items.len(), ..Line::default() });
        }
        if st.wrap == Wrap::WrapReverse {
            lines.reverse();
        }

        // §4.3 free space, per line, with a bounded freeze loop.
        let mut main_extent = 0.0f32;
        for line in lines.iter() {
            let span = line.start..line.end;
            let gaps = st.gap * span.len().saturating_sub(1) as f32;
            let outer_sum = |items: &[Item]| items.get(span.clone()).map_or(0.0, |l| l.iter().map(|it| it.main + it.m_before + it.m_after).sum::<f32>());
            if let Some(bound) = main_c.bound() {
                let grow_allowed = matches!(main_c, Constraint::Exact(_));
                for _ in 0..8 {
                    let free = bound - outer_sum(&items) - gaps;
                    let Some(line_items) = items.get_mut(span.clone()) else { break };
                    // The items not frozen when this pass began. An item is
                    // only ever frozen by its own clamp below, so filtering
                    // as the pass goes names the same items a list taken
                    // up front did.
                    if line_items.iter().all(|it| it.frozen) {
                        break;
                    }
                    let mut changed = false;
                    if free > 1e-3 && grow_allowed {
                        let total: f32 = line_items.iter().filter(|it| !it.frozen).map(|it| it.st.grow).sum();
                        if total <= 0.0 {
                            break;
                        }
                        for it in line_items.iter_mut().filter(|it| !it.frozen) {
                            if it.st.grow > 0.0 {
                                it.main += free * it.st.grow / total;
                            }
                        }
                    } else if free < -1e-3 {
                        let total: f32 = line_items.iter().filter(|it| !it.frozen).map(|it| it.st.shrink * it.hyp).sum();
                        if total <= 0.0 {
                            break;
                        }
                        for it in line_items.iter_mut().filter(|it| !it.frozen) {
                            if it.st.shrink > 0.0 {
                                it.main += free * (it.st.shrink * it.hyp) / total;
                            }
                        }
                    } else {
                        break;
                    }
                    for it in line_items.iter_mut().filter(|it| !it.frozen) {
                        let clamped = if row { it.st.clamp_w(it.main, main_c) } else { it.st.clamp_h(it.main, main_c) };
                        let clamped = it.auto_min.map_or(clamped, |m| clamped.max(m));
                        if (clamped - it.main).abs() > 1e-3 {
                            it.main = clamped;
                            it.frozen = true;
                            changed = true;
                        }
                    }
                    if !changed {
                        break;
                    }
                    // Unfrozen items are re-derived from their hypothetical size
                    // on the next pass.
                    for it in line_items.iter_mut().filter(|it| !it.frozen) {
                        it.main = it.hyp;
                    }
                }
            }
            main_extent = main_extent.max(outer_sum(&items) + gaps);
        }

        // §4.5 cross sizes and baselines.
        let single_definite = lines.len() == 1 && matches!(cross_c, Constraint::Exact(_));
        for li in 0..lines.len() {
            let Some(&Line { start, end, .. }) = lines.get(li) else { continue };
            let mut lc = 0.0f32;
            let mut lb = 0.0f32;
            for i in start..end {
                let Some(it) = items.get(i) else { continue };
                let (cix, cst, main, virtual_) = (it.ix, it.st, it.main, it.virtual_);
                let cross_dim = if row { cst.height } else { cst.width };
                let (cross, baseline) = if virtual_ {
                    (cross_c.bound().unwrap_or(0.0) - it.c_before - it.c_after, 0.0)
                } else if let Some(v) = cross_dim.resolve(cross_c) {
                    // A specified cross size still obeys the node's own
                    // min/max: `width: 100%` with `max_width: 480` is 480.
                    let v = if row { cst.clamp_h(v, cross_c) } else { cst.clamp_w(v, cross_c) };
                    let m = self.measure_axes(f, cix, row, Constraint::Exact(main), Constraint::Exact(v));
                    (v, m.baseline)
                } else {
                    let cross = self.stretched_width(st, cst, cross_c, row, it.c_before + it.c_after).unwrap_or_else(|| cross_c.loosen().shrink(it.c_before + it.c_after));
                    let m = self.measure_axes(f, cix, row, Constraint::Exact(main), cross);
                    (if row { m.h } else { m.w }, m.baseline)
                };
                if let Some(it) = items.get_mut(i) {
                    it.cross = cross;
                    it.baseline = baseline;
                    lc = lc.max(cross + it.c_before + it.c_after);
                    if row && self.align_of(st, cst) == AlignItems::Baseline {
                        lb = lb.max(baseline + it.c_before);
                    }
                }
            }
            if single_definite {
                lc = cross_c.bound().unwrap_or(lc);
            }
            if let Some(line) = lines.get_mut(li) {
                line.cross = lc;
                line.baseline = lb;
            }
        }
        let cross_extent: f32 = lines.iter().map(|l| l.cross).sum::<f32>() + st.gap * lines.len().saturating_sub(1) as f32;

        // §4.4 positions.
        let mut placed = self.take_placed();
        placed.reserve(items.len());
        let mut first_baseline = None;
        let mut cross_pos = 0.0f32;
        let main_bound = main_c.bound().unwrap_or(main_extent);
        for line in lines.iter() {
            let (lc, lb) = (line.cross, line.baseline);
            let line_items = items.get(line.start..line.end).unwrap_or(&[]);
            let n = line_items.len();
            let used: f32 = line_items.iter().map(|it| it.main + it.m_before + it.m_after).sum::<f32>() + st.gap * n.saturating_sub(1) as f32;
            let free = if matches!(main_c, Constraint::Exact(_)) { (main_bound - used).max(0.0) } else { 0.0 };
            let (mut pos, between) = match (st.justify, n) {
                (Justify::Start, _) | (Justify::Between, 1) => (0.0, 0.0),
                (Justify::Center, _) | (Justify::Around, 1) | (Justify::Evenly, 1) => (free / 2.0, 0.0),
                (Justify::End, _) => (free, 0.0),
                (Justify::Between, _) => (0.0, free / n.saturating_sub(1) as f32),
                (Justify::Around, _) => (free / n as f32 / 2.0, free / n as f32),
                (Justify::Evenly, _) => (free / n.saturating_add(1) as f32, free / n.saturating_add(1) as f32),
            };
            for it in line_items {
                let align = self.align_of(st, it.st);
                let cross_dim_auto = matches!(if row { it.st.height } else { it.st.width }, Length::Auto);
                let avail = lc - it.c_before - it.c_after;
                // Stretch fills the line but still honours the child's own
                // min/max on that axis.
                let stretched = if row { it.st.clamp_h(avail.max(0.0), cross_c) } else { it.st.clamp_w(avail.max(0.0), cross_c) };
                let (cross_off, cross_size) = match align {
                    AlignItems::Stretch if cross_dim_auto => (it.c_before, stretched),
                    AlignItems::Start | AlignItems::Stretch => (it.c_before, it.cross),
                    AlignItems::Center => (it.c_before + (avail - it.cross) / 2.0, it.cross),
                    AlignItems::End => (it.c_before + avail - it.cross, it.cross),
                    AlignItems::Baseline if row => (lb - it.baseline, it.cross),
                    AlignItems::Baseline => (it.c_before, it.cross),
                };
                let main_pos = pos + it.m_before;
                let (x, y, w, h) = if row { (main_pos, cross_pos + cross_off, it.main, cross_size) } else { (cross_pos + cross_off, main_pos, cross_size, it.main) };
                if first_baseline.is_none() && !it.virtual_ {
                    first_baseline = Some(y + it.baseline);
                }
                placed.push(Placed { ix: it.ix, x, y, w, h, virtual_: it.virtual_ });
                pos += it.m_before + it.main + it.m_after + st.gap + between;
            }
            cross_pos += lc + st.gap;
        }

        items.clear();
        self.scratch.items.push(items);
        lines.clear();
        self.scratch.lines.push(lines);
        let content = if row { Size::new(main_extent, cross_extent) } else { Size::new(cross_extent, main_extent) };
        Placement { children: placed, content, baseline: first_baseline }
    }

    fn align_of(&self, container: Style, child: Style) -> AlignItems {
        match child.align_self {
            AlignSelf::Auto => container.align_items,
            AlignSelf::Start => AlignItems::Start,
            AlignSelf::Center => AlignItems::Center,
            AlignSelf::End => AlignItems::End,
            AlignSelf::Stretch => AlignItems::Stretch,
            AlignSelf::Baseline => AlignItems::Baseline,
        }
    }

    /// Measure with `(main, cross)` constraints expressed for a `row` or a
    /// `column` parent.
    fn measure_axes(&mut self, f: &mut Env<'_>, ix: NodeIx, row: bool, main: Constraint, cross: Constraint) -> Metrics {
        if row {
            self.measure(f, ix, main, cross)
        } else {
            self.measure(f, ix, cross, main)
        }
    }

    /// The width a column's child is measured at when it will be stretched
    /// to the column's: the column's own, when that is definite and the
    /// child has no width of its own (CSS flexbox §9.4, §9.8). Measured
    /// loose instead, a paragraph was one line tall and then stretched to a
    /// width it wrapped at, which is why views had to compute pixel widths
    /// on the server -- and a window being resized then moved in steps, one
    /// per round trip, instead of reflowing on every frame.
    fn stretched_width(&self, st: Style, cst: Style, cross_c: Constraint, row: bool, margins: f32) -> Option<Constraint> {
        if row || st.wrap != Wrap::NoWrap || !matches!(cst.width, Length::Auto) || self.align_of(st, cst) != AlignItems::Stretch {
            return None;
        }
        let Constraint::Exact(b) = cross_c else { return None };
        Some(Constraint::Exact(cst.clamp_w((b - margins).max(0.0), cross_c)))
    }

    /// `cross` is the cross-axis space to measure with: loosened, or the
    /// width a stretched child will have ([`Self::stretched_width`]).
    fn hyp_main(&mut self, f: &mut Env<'_>, c: NodeIx, cst: Style, main_c: Constraint, cross: Constraint, row: bool) -> f32 {
        if let Some(b) = cst.basis.resolve(main_c) {
            return b;
        }
        let main_dim = if row { cst.width } else { cst.height };
        if let Some(v) = main_dim.resolve(main_c) {
            return v;
        }
        let margins = if row { cst.margin.horizontal() } else { cst.margin.vertical() };
        let m = self.measure_axes(f, c, row, main_c.loosen().shrink(margins), cross);
        if row {
            m.w
        } else {
            m.h
        }
    }

    /// §5, and the absolute children of any container when `absolute_only`.
    fn place_stack(&mut self, f: &mut Env<'_>, ix: NodeIx, st: Style, inner_w: Constraint, inner_h: Constraint, absolute_only: bool) -> Placement {
        let session = f.session;
        let mut placed = self.take_placed();
        let mut extent = Size::default();
        let mut first_baseline = None;
        for &c in session.children(ix) {
            let cst = self.style(f, c);
            if cst.display == Display::None || (absolute_only && !cst.position.out_of_flow()) {
                continue;
            }
            // §5: a popover is measured against the *window*, not against
            // the box it hangs off. It floats, so what limits it is the room
            // the viewer has; measured against a stack inside a card it was
            // free to grow past the bottom of the window, and a select of
            // sixty minutes ended with its last options off the screen,
            // where the wheel — which finds the page's scroller, not the
            // panel's — could not reach them. Bounded here, a `scroll` in
            // the panel takes `min(content, window)` and the options that do
            // not fit scroll inside it. Width goes the same way, or a panel
            // wider than the control it hangs off has its options clipped to
            // that control.
            let (outer_w, outer_h) = match Self::is_popover(f, st, c, cst) {
                true => (Constraint::AtMost(self.viewport.w), Constraint::AtMost(self.viewport.h)),
                false => (inner_w, inner_h),
            };
            let avail_w = outer_w.loosen().shrink(cst.margin.horizontal());
            let avail_h = outer_h.loosen().shrink(cst.margin.vertical());
            let align = self.align_of(st, cst);
            // §5: `stretch` fills the stack for an in-flow child. An
            // absolute one takes its content size, as CSS does — a
            // popover is as tall as its options, not as tall as the
            // control it hangs off.
            let stretches = !absolute_only && !cst.position.out_of_flow();
            let cw = match (align, cst.width, outer_w) {
                _ if cst.width.resolve(outer_w).is_some() => Constraint::Exact(cst.width.resolve(outer_w).unwrap_or(0.0)),
                (AlignItems::Stretch, Length::Auto, Constraint::Exact(b)) if stretches => Constraint::Exact((b - cst.margin.horizontal()).max(0.0)),
                _ => avail_w,
            };
            let ch = match (align, cst.height, outer_h) {
                _ if cst.height.resolve(outer_h).is_some() => Constraint::Exact(cst.height.resolve(outer_h).unwrap_or(0.0)),
                (AlignItems::Stretch, Length::Auto, Constraint::Exact(b)) if stretches => Constraint::Exact((b - cst.margin.vertical()).max(0.0)),
                _ => avail_h,
            };
            let m = self.measure(f, c, cw, ch);
            let bw = inner_w.bound().unwrap_or(m.w + cst.margin.horizontal());
            let bh = inner_h.bound().unwrap_or(m.h + cst.margin.vertical());
            // §5: across, by the parent's `justify` -- unless an absolute
            // child names its own edge, which is what lets one badge sit at
            // the right of a stack whose other children start at the left.
            let across = cst.position.across().unwrap_or(st.justify);
            let x = match across {
                Justify::Center | Justify::Around | Justify::Evenly => cst.margin.l + (bw - cst.margin.horizontal() - m.w) / 2.0,
                Justify::End => bw - cst.margin.r - m.w,
                Justify::Start | Justify::Between => cst.margin.l,
            };
            let y = match align {
                AlignItems::Center => cst.margin.t + (bh - cst.margin.vertical() - m.h) / 2.0,
                AlignItems::End => bh - cst.margin.b - m.h,
                AlignItems::Start | AlignItems::Stretch | AlignItems::Baseline => cst.margin.t,
            };
            if first_baseline.is_none() {
                first_baseline = Some(y + m.baseline);
            }
            // §5: an absolute child is placed on the stack, not counted
            // into it — a popover that grew the box it hangs off would
            // push the page open every time it opened.
            if !cst.position.out_of_flow() {
                extent.w = extent.w.max(m.w + cst.margin.horizontal());
                extent.h = extent.h.max(m.h + cst.margin.vertical());
            }
            placed.push(Placed { ix: c, x, y, w: m.w, h: m.h, virtual_: false });
        }
        // Paint order is ascending z; `place` returns children in that order.
        // Almost always they already are — z is for the one popover in a
        // stack of ordinary children — so the sort, and the keys it needs,
        // are paid for only when they are not. This used to build a hash
        // map of every child's z for every stack on every layout.
        let z = |p: &Placed| self.style_of(f.session, p.ix).map_or(0, |s| s.z);
        if !placed.windows(2).all(|w| matches!(w, [a, b] if z(a) <= z(b))) {
            placed.sort_by_cached_key(z);
        }
        Placement { children: placed, content: extent, baseline: first_baseline }
    }

    /// §5's popover: an absolute `overlay` child of a `stack`. The pair it
    /// makes with its anchor is settled in [`Self::settle_anchored`]; here
    /// it only says which child is measured against the window.
    fn is_popover(f: &Env<'_>, parent: Style, c: NodeIx, cst: Style) -> bool {
        parent.display == Display::Stack && cst.position.out_of_flow() && f.session.node(c).is_some_and(|n| n.kind == NodeKind::Overlay)
    }

    /// §6: `N` equal columns, row-major.
    fn place_grid(&mut self, f: &mut Env<'_>, ix: NodeIx, st: Style, inner_w: Constraint, inner_h: Constraint) -> Placement {
        let n = self.int_prop(f, ix, self.columns_atom).filter(|n| *n >= 1).map_or(1usize, |n| n.min(4096) as usize);
        let children: Vec<NodeIx> = f
            .session
            .children(ix)
            .iter()
            .copied()
            .filter(|c| {
                let s = self.style(f, *c);
                s.display != Display::None && !s.position.out_of_flow()
            })
            .collect();
        let gaps = st.gap * n.saturating_sub(1) as f32;
        let col_w = inner_w.bound().map(|b| ((b - gaps) / n as f32).max(0.0));
        let _ = inner_h;

        let mut placed = self.take_placed();
        placed.reserve(children.len());
        let mut y = 0.0f32;
        let mut first_baseline = None;
        let mut max_w = 0.0f32;
        for row_nodes in children.chunks(n) {
            // Measure the row at column width, find its height.
            let mut metrics = Vec::with_capacity(row_nodes.len());
            let mut row_h = 0.0f32;
            for c in row_nodes {
                let cst = self.style(f, *c);
                let cw = match col_w {
                    Some(w) => Constraint::Exact((w - cst.margin.horizontal()).max(0.0)),
                    None => Constraint::Unbounded,
                };
                let m = self.measure(f, *c, cw, Constraint::Unbounded);
                row_h = row_h.max(m.h + cst.margin.vertical());
                metrics.push((cst, m));
            }
            let cell_w = col_w.unwrap_or_else(|| metrics.iter().map(|(cst, m)| m.w + cst.margin.horizontal()).fold(0.0, f32::max));
            for (i, (c, (cst, m))) in row_nodes.iter().zip(metrics.iter()).enumerate() {
                let x = i as f32 * (cell_w + st.gap) + cst.margin.l;
                let h = if matches!(cst.height, Length::Auto) { row_h - cst.margin.vertical() } else { m.h };
                let w = if matches!(cst.width, Length::Auto) { cell_w - cst.margin.horizontal() } else { m.w };
                if first_baseline.is_none() {
                    first_baseline = Some(y + cst.margin.t + m.baseline);
                }
                placed.push(Placed { ix: *c, x, y: y + cst.margin.t, w, h, virtual_: false });
            }
            max_w = max_w.max(n as f32 * cell_w + gaps);
            y += row_h + st.gap;
        }
        let content_h = (y - st.gap).max(0.0);
        Placement { children: placed, content: Size::new(max_w, content_h), baseline: first_baseline }
    }
}
