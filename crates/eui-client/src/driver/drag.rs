//! Drag-and-drop, live reorder, slider tracks, and touch gestures.

use super::*;

impl Driver {
    // ------------------------------------------------------------- dragging
    //
    // 06 §6. The prop says what a node *is*; the handler says who *hears*.
    // Those are two different nodes found by two different walks, and keeping
    // them apart is what lets a row be draggable while the list it sits in is
    // what the drop reaches.

    /// The nearest node at or above `from` carrying `drag`, with its key —
    /// the source of a gesture that starts here. A node with no key cannot be
    /// dragged (03 §3.4): the client would have nothing to hold it by once the
    /// server rebuilt it in another container.
    pub(super) fn drag_source(&self, from: NodeIx) -> Option<(NodeIx, u32)> {
        let atom = self.session.atoms().drag?;
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if node.prop(atom).is_some_and(|v| !matches!(v, Value::Bool(false))) {
                return (node.key != 0).then_some((ix, node.key));
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// Whether a press here grabs at once rather than waiting out the slop or
    /// the hold — 03 §3.4's `drag_handle`, and 06 §5 step 2's amendment.
    pub(super) fn on_drag_handle(&self, from: NodeIx) -> bool {
        let Some(atom) = self.session.atoms().drag_handle else {
            return false;
        };
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let Some(node) = self.session.node(ix) else {
                return false;
            };
            if node.prop(atom).is_some_and(|v| !matches!(v, Value::Bool(false))) {
                return true;
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        false
    }

    /// The groups a node carries, as the prop gives them: `true` is the empty
    /// group, a string is one, a list is several.
    pub(super) fn groups(node_prop: Option<&Value>) -> Option<Vec<&str>> {
        match node_prop? {
            Value::Bool(false) => None,
            Value::Bool(true) => Some(Vec::new()),
            Value::Str(s) => Some(vec![s.as_str()]),
            Value::List(items) => Some(items.iter().filter_map(|v| if let Value::Str(s) = v { Some(s.as_str()) } else { None }).collect()),
            _ => None,
        }
    }

    /// The nearest container at or above `from` that accepts what is in the
    /// hand. Matching is the client's affordance and not authorisation —
    /// 06 §4 still has the server re-derive everything.
    pub(super) fn drop_target(&self, from: NodeIx, carried: NodeIx) -> Option<NodeIx> {
        let wk = self.session.atoms();
        let (drag_atom, accept_atom) = (wk.drag?, wk.accepts?);
        let want = Self::groups(self.session.node(carried)?.prop(drag_atom))?;
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if let Some(takes) = Self::groups(node.prop(accept_atom)) {
                // `drag: true` is the empty group and matches `accepts: true`
                // alone; a named group matches a container naming it.
                let matched = if want.is_empty() { takes.is_empty() } else { want.iter().any(|g| takes.contains(g)) };
                if matched {
                    return Some(ix);
                }
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// 06 §6.2: the slot the thing in the hand would take, counted among the
    /// container's draggable items so a header or a divider is skipped and the
    /// number indexes the server's records rather than its nodes.
    ///
    /// The rule is the slot whose box contains the pointer, clamped to the
    /// ends — not the nearest boundary. Once the server previews the move by
    /// making it, the thing in the hand is under the pointer, so the slot does
    /// not change again until the pointer leaves that box; a midpoint rule
    /// oscillates there, and needs hysteresis for rows of unequal height.
    pub(super) fn slot_in(&self, container: NodeIx, x: f32, y: f32) -> i64 {
        let Some(drag_atom) = self.session.atoms().drag else {
            return 0;
        };
        // 04 §7.1: a windowed list's children are not its rows — they are the
        // window's, and each says which row it is. Counting ordinals there
        // would give the position within the window, which is a number about
        // the client's scroll offset rather than about the server's records.
        let windowed = self.session.atoms().count.and_then(|a| self.session.node(container)?.prop(a)).and_then(|v| if let Value::Int(n) = v { Some(*n) } else { None });
        let vertical = self.drag_axis_is_vertical(container);
        let mut slot: i64 = 0;
        let mut seen: i64 = 0;
        let Some(node) = self.session.node(container) else {
            return 0;
        };
        for child in &node.children {
            let carries = self.session.node(*child).is_some_and(|n| n.prop(drag_atom).is_some_and(|v| !matches!(v, Value::Bool(false))));
            if !carries {
                continue;
            }
            let Some(r) = self.layout.rect(*child) else {
                continue;
            };
            let here = match windowed {
                Some(_) => self.session.atoms().row.and_then(|a| self.session.node(*child)?.prop(a)).and_then(|v| if let Value::Int(n) = v { Some(*n) } else { None }).unwrap_or(seen),
                None => seen,
            };
            let (lo, hi, at) = if vertical { (r.y, r.y + r.h, y) } else { (r.x, r.x + r.w, x) };
            if at >= lo && at < hi {
                return here;
            }
            if at >= hi {
                slot = here.saturating_add(1);
            }
            seen = seen.saturating_add(1);
        }
        // Past the last item, the slot *after* it — there are n + 1 places in a
        // list of n, and the last of them is what "drop this at the bottom"
        // means. Clamping to n − 1 instead made the end of a list the one
        // position a hand could not reach.
        let last = windowed.unwrap_or(seen).max(0);
        slot.min(last)
    }

    /// A container's `drag_axis`, defaulting to the way a column runs.
    pub(super) fn drag_axis_is_vertical(&self, container: NodeIx) -> bool {
        let Some(atom) = self.session.atoms().drag_axis else {
            return true;
        };
        !matches!(self.session.node(container).and_then(|n| n.prop(atom)), Some(Value::Str(s)) if s == "x")
    }

    /// The gesture becomes a drag: 06 §6.1 step 2. Emitted once, to the
    /// nearest handler above the **source** — the node carrying `drag`, which
    /// is not in general the node the press landed on.
    pub(super) fn begin_drag(&mut self) -> Vec<Frame> {
        let Some(mut d) = self.pointer.drag.filter(|d| !d.grabbed) else {
            return Vec::new();
        };
        let Some(src) = self.session.lookup_key(d.source) else {
            self.pointer.drag = None;
            return Vec::new();
        };
        d.grabbed = true;
        self.pointer.drag = Some(d);
        self.redraw = true;
        let (x, y) = (self.pointer.x, self.pointer.y);
        let payload = self.button_payload(src, EventKind::DragStart, x, y, 0);
        trace(|| format!("drag: grabbed node {:?}", self.session.node(src).map(|n| n.id)));
        // Where this gesture's own provisional changes begin. 06 §6.3 says the
        // `drag_start` handler's local chunk is what reveals the ghost; what it
        // does not say, and what nothing did, is that the end of the gesture
        // puts it away. See `finish_drag`.
        self.drag_provisional = Some(self.provisional.len());
        self.emit(src, EventKind::DragStart, payload)
    }

    /// 06 §6.1 step 3. The client resolves the target and the slot each frame
    /// and reports **only when the pair has changed** — a drag that crosses no
    /// boundary is silent, so six hundred samples down a list of forty is
    /// forty events.
    pub(super) fn drag_over(&mut self) -> Vec<Frame> {
        let Some(mut d) = self.pointer.drag.filter(|d| d.grabbed) else {
            return Vec::new();
        };
        // The source may have been rebuilt under a new id by a cross-container
        // move; the key finds it either way. Gone entirely means the server
        // has moved on, and the gesture with it.
        let Some(src) = self.session.lookup_key(d.source) else {
            trace(|| "drag: the source left the tree".to_owned());
            return self.finish_drag(true);
        };
        let (x, y) = (self.pointer.x, self.pointer.y);
        // What is under the hand, blind to what is *in* it (06 §6.2).
        let found = self.layout.hit_skipping(&self.session, x, y, Some(src)).and_then(|ix| self.drop_target(ix, src));
        let Some(target) = found else {
            return Vec::new();
        };
        let slot = self.slot_in(target, x, y);
        let id = self.session.node(target).map(|n| n.id).unwrap_or(0);
        if d.sent == Some((id, slot)) {
            return Vec::new();
        }
        d.sent = Some((id, slot));
        self.pointer.drag = Some(d);
        let (lx, ly) = self.local_point(target, EventKind::DragOver, x, y);
        let payload = Value::List(vec![Value::Float(f64::from(lx)), Value::Float(f64::from(ly)), Value::Int(slot)]);
        trace(|| format!("drag: over node {id} slot {slot}"));
        self.emit(target, EventKind::DragOver, payload)
    }

    /// The end of a gesture, either way. 06 §6.1 steps 4 and 5: a cancel is an
    /// ordinary `drop` carrying `slot = -1`, so a server that handles `drop`
    /// and nothing else is correct and complete.
    pub(super) fn finish_drag(&mut self, cancelled: bool) -> Vec<Frame> {
        let Some(d) = self.pointer.drag.take() else {
            return Vec::new();
        };
        if !d.grabbed {
            return Vec::new();
        }
        self.redraw = true;
        // The hand is empty: take back what the grab's own chunk put up.
        //
        // 06 §6.3 gives the reveal to the `drag_start` handler and never says
        // who takes it back, and until now nobody did — the only undo a
        // provisional change had was an incoming server batch (07 §6), so the
        // ghost stayed up until one arrived. A drag can end without one: two
        // of the returns below emit nothing at all, a target with no `drop`
        // handler above it emits nothing, and a drop that changes nothing the
        // server draws is answered with no diff. On a desktop the next thing
        // that produced a batch cleared it; on a phone, where there is no
        // `Escape`, nothing to unfocus and no pointer to move away, the ghost
        // simply stayed, following the last touch for the rest of the session.
        //
        // Before the returns, because every way out of a gesture is the end of
        // one. Only this gesture's own changes go (see `begin_drag`).
        if let Some(mark) = self.drag_provisional.take() {
            self.revert_provisional_from(mark);
        }
        // Whatever the hand was dragging the view along by, it has stopped.
        // The `scroll` that owes its landing goes with the drop.
        let mut out = match self.pointer.autoscroll.take() {
            Some((node, _)) => {
                let (sx, sy) = self.session.node(node).map(|n| n.scroll).unwrap_or((0, 0));
                self.emit(node, EventKind::Scroll, Value::List(vec![Value::Int(sx), Value::Int(sy)]))
            }
            None => Vec::new(),
        };
        let (x, y) = (self.pointer.x, self.pointer.y);
        let src = self.session.lookup_key(d.source);
        // Who hears it. A drop goes to whatever is under the hand; a cancel
        // goes to the source, and when the source is what went missing, to the
        // container last reported over — that one is still there, and it is
        // the node that would have received the drop. If neither is left there
        // is nobody to tell and nothing worth saying: the server removed the
        // row itself, so it already knows.
        let last = d.sent.and_then(|(id, _)| self.session.lookup(id));
        let under = src.and_then(|s| self.layout.hit_skipping(&self.session, x, y, Some(s)).and_then(|ix| self.drop_target(ix, s)));
        let target = if cancelled { src.or(last) } else { under.or(src) };
        let Some(target) = target else {
            return Vec::new();
        };
        // Where it lands is where the last `drag_over` said it would. That is
        // the same answer as asking the pointer again for a drag the hand
        // made, and the only answer there is for one the keyboard made.
        let reported = d.sent.filter(|(id, _)| self.session.node(target).map(|n| n.id) == Some(*id)).map(|(_, s)| s);
        let slot = if cancelled { -1 } else { reported.unwrap_or_else(|| self.slot_in(target, x, y)) };
        let (lx, ly) = self.local_point(target, EventKind::Drop, x, y);
        let payload = Value::List(vec![Value::Float(f64::from(lx)), Value::Float(f64::from(ly)), Value::Int(slot)]);
        trace(|| format!("drag: dropped in node {:?} slot {slot}", self.session.node(target).map(|n| n.id)));
        out.extend(self.emit(target, EventKind::Drop, payload));
        out
    }

    /// 03 §3's keyboard half of a drag. `None` when the key was not one of
    /// these, so the caller goes on to everything else it means.
    pub(super) fn drag_key(&mut self, key: &str, modifiers: u32) -> Option<Vec<Frame>> {
        let focused = self.focused?;
        let grabbed = self.pointer.drag.is_some_and(|d| d.grabbed);
        let axis = self.session.node(focused).map(|n| n.parent).filter(|p| p.is_some());
        let vertical = axis.is_none_or(|p| self.drag_axis_is_vertical(p));
        let (back, on) = if vertical { ("ArrowUp", "ArrowDown") } else { ("ArrowLeft", "ArrowRight") };

        // A grab in progress owns the arrows, `Space`, `Escape` and the ends —
        // and only those, and only while it lasts.
        if grabbed {
            let step = match key {
                k if k == back => Some(-1),
                k if k == on => Some(1),
                _ => None,
            };
            if let Some(step) = step {
                return Some(self.move_grabbed(step));
            }
            if key == " " || key == "Enter" {
                return Some(self.finish_drag(false));
            }
            return None;
        }

        // Not grabbed, nothing is claimed unless the focused node can be moved
        // and has no `click` to stand for — that row keeps `Enter`/`Space` for
        // what it is, and reaches the grab through a handle of its own.
        let (src, key_atom) = self.drag_source(focused)?;
        if src != focused {
            return None;
        }
        if key == " " && self.session.node(focused).is_some_and(|n| n.handler(EventKind::Click).is_none()) {
            let at = self.layout.rect(focused).unwrap_or_default();
            self.pointer.drag = Some(Drag { source: key_atom, from: (at.x, at.y), grabbed: false, sent: None });
            return Some(self.begin_drag());
        }
        let _ = modifiers;
        None
    }

    /// One place along, as a whole gesture: a grab, a move and a drop, with
    /// nothing in between for anyone to be in the middle of. It is what an
    /// assistive technology's two move actions do (03 §6), and it is the same
    /// three events a hand produces, so a server needs no second path for it.
    pub(super) fn move_once(&mut self, ix: NodeIx, step: i64) -> Vec<Frame> {
        let Some((src, key_atom)) = self.drag_source(ix) else {
            return Vec::new();
        };
        let at = self.layout.rect(src).unwrap_or_default();
        self.pointer.drag = Some(Drag { source: key_atom, from: (at.x, at.y), grabbed: false, sent: None });
        let mut out = self.begin_drag();
        out.extend(self.move_grabbed(step));
        out.extend(self.finish_drag(false));
        out
    }

    /// One place along, from the keyboard. The slot is the source's own plus
    /// the step, clamped, and it is reported as a `drag_over` so that a server
    /// previewing a pointer drag previews this one the same way.
    pub(super) fn move_grabbed(&mut self, step: i64) -> Vec<Frame> {
        let Some(mut d) = self.pointer.drag.filter(|d| d.grabbed) else {
            return Vec::new();
        };
        let Some(src) = self.session.lookup_key(d.source) else {
            return self.finish_drag(true);
        };
        let Some(parent) = self.session.node(src).map(|n| n.parent).filter(|p| p.is_some()) else {
            return Vec::new();
        };
        let Some(target) = self.drop_target(parent, src) else {
            return Vec::new();
        };
        let at = self.layout.rect(src).unwrap_or_default();
        let here = self.slot_in(target, at.x + at.w / 2.0, at.y + at.h / 2.0);
        let want = match d.sent {
            Some((_, last)) => last.saturating_add(step),
            None => here.saturating_add(step),
        };
        let last = self.session.node(target).map_or(0, |n| n.children.len() as i64).saturating_sub(1).max(0);
        let slot = want.clamp(0, last);
        let id = self.session.node(target).map(|n| n.id).unwrap_or(0);
        if d.sent == Some((id, slot)) {
            return Vec::new();
        }
        d.sent = Some((id, slot));
        self.pointer.drag = Some(d);
        let payload = Value::List(vec![Value::Float(0.0), Value::Float(0.0), Value::Int(slot)]);
        self.emit(target, EventKind::DragOver, payload)
    }

    /// 06 §5.1: an undecided contact held still past the deadline. Three
    /// outcomes, and the first is the reason the section exists — a finger can
    /// pick a row up out of a list it would otherwise only be able to scroll.
    ///
    /// Run from `paint`, because a contact that is being held is by definition
    /// sending no events to be run from.
    pub(super) fn touch_hold(&mut self) -> Vec<Frame> {
        let Some(due) = self.touch.hold.filter(|d| self.now >= *d) else {
            return Vec::new();
        };
        self.touch.hold = None;
        let _ = due;
        if self.touch.phase != TouchPhase::Undecided {
            return Vec::new();
        }
        let Some(pressed) = self.pointer.pressed_on else {
            return Vec::new();
        };
        // A thing that can be picked up is picked up. The press is not given
        // back — 06 §2, the lift is the drop — and the contact is a drag from
        // here, so `touch_move` sends moves rather than scrolling the view.
        if self.pointer.drag.is_some_and(|d| !d.grabbed) {
            trace(|| "touch: held long enough to grab".to_owned());
            self.touch.phase = TouchPhase::Dragging;
            self.pointer.pressed_on = None;
            let mut out = self.flush_coalesced_move();
            out.extend(self.begin_drag());
            out.extend(self.drag_over());
            return out;
        }
        // Otherwise the reserved kind finally gets its use. The press *is*
        // given back, the way a scroll gives it back: a long press that opened
        // a menu must not also activate what it opened from.
        if self.target(pressed, EventKind::LongPress).is_some() {
            trace(|| "touch: long press".to_owned());
            let (x, y) = (self.pointer.x, self.pointer.y);
            let payload = self.point_payload(pressed, EventKind::LongPress, x, y);
            let mut out = self.emit(pressed, EventKind::LongPress, payload);
            out.extend(self.cancel_press());
            self.touch.phase = TouchPhase::Scrolling;
            return out;
        }
        Vec::new()
    }

    /// 06 §6.4: a drag held near the edge of a scroller scrolls it, because
    /// the alternative is a list you cannot reach the bottom of without
    /// letting go. Run once a frame while a drag is live.
    ///
    /// The offset moves directly rather than through [`Self::scroll_by`],
    /// which would emit a `scroll` a frame. One goes when the movement stops,
    /// the way a glide's does and for the same reason.
    pub(super) fn autoscroll(&mut self) -> Vec<Frame> {
        let live = self.pointer.drag.is_some_and(|d| d.grabbed) && self.pointer.inside;
        let step = live.then(|| self.autoscroll_step()).flatten();
        let Some((scroller, dy)) = step else {
            // Nothing to do, and if something was being done it has stopped:
            // one `scroll` says where it ended up.
            let Some((node, _)) = self.pointer.autoscroll.take() else {
                return Vec::new();
            };
            let (_, sy) = self.session.node(node).map(|n| n.scroll).unwrap_or((0, 0));
            let (sx, _) = self.session.node(node).map(|n| n.scroll).unwrap_or((0, 0));
            return self.emit(node, EventKind::Scroll, Value::List(vec![Value::Int(sx), Value::Int(sy)]));
        };
        let now = self.now;
        // The first frame of a move has no elapsed time to scale by, and a
        // stalled one must not be allowed to jump the view: a frame is worth
        // at most the 32 ms the drag's own back-pressure already waits.
        let dt = match self.pointer.autoscroll {
            Some((was, at)) if was == scroller => (now.saturating_duration_since(at).as_secs_f32()).min(0.032),
            _ => 0.0,
        };
        self.pointer.autoscroll = Some((scroller, now));
        self.redraw = true;
        self.next_due = Some(now);
        if dt <= 0.0 {
            return Vec::new();
        }
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let max_y = (content.h - view.h).max(0.0) as i64;
        let ny = (sy + (dy * dt).round() as i64).clamp(0, max_y);
        if ny == sy {
            return Vec::new();
        }
        self.session.set_scroll(scroller, sx, ny);
        self.invalidate_scroll();
        self.scroll_touched = Some(now);
        self.scrolled = Some((scroller, now));
        // The rows moved under a pointer that did not: the slot is resolved
        // again, and §6.1's change rule keeps that to one event a row crossed.
        self.drag_over()
    }

    /// The scroller the hand is at the edge of, and how fast to move it, in
    /// logical pixels a second. `None` when the hand is not near an edge, or
    /// near one nothing can move towards.
    pub(super) fn autoscroll_step(&mut self) -> Option<(NodeIx, f32)> {
        let (x, y) = (self.pointer.x, self.pointer.y);
        let mut cur = self.layout.hit(&self.session, x, y);
        while let Some(ix) = cur {
            if matches!(self.session.node(ix).map(|n| n.kind), Some(NodeKind::Scroll | NodeKind::List)) {
                if let Some(view) = self.layout.rect(ix) {
                    let band = AUTOSCROLL_BAND.min(view.h * 0.2);
                    if band > 0.0 {
                        let over = ((view.y + band) - y).max(0.0);
                        let under = (y - (view.y + view.h - band)).max(0.0);
                        let depth = if over > 0.0 { -over } else { under };
                        if depth != 0.0 {
                            let rate = (depth / band).clamp(-1.0, 1.0) * AUTOSCROLL_MAX;
                            if self.scroller_accepts(ix, 0.0, rate) {
                                return Some((ix, rate));
                            }
                        }
                    }
                }
            }
            cur = self.session.node(ix).and_then(|n| if n.parent.is_some() { Some(n.parent) } else { None });
        }
        None
    }

    /// The nearest node at or above `from` carrying a handler for `kind`.
    pub(super) fn target(&self, from: NodeIx, kind: EventKind) -> Option<(NodeIx, Handler)> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if let Some(h) = node.handler(kind) {
                return Some((ix, h));
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// Emit `kind` for the nearest handler at or above `from`, per spec 06 §2
    /// and spec 07 §6: a local chunk runs first and may queue events; a
    /// `LocalThenServer` then sends its named event; an aborted chunk sends
    /// nothing.
    /// The topmost node that has said how it leaves (03 §5): what a
    /// back-swipe carries off.
    ///
    /// Deepest-last in preorder, so a sheet over a page is taken before the
    /// page under it — the thing on top is the thing a stroke means. A node
    /// that never said how it leaves is not dragged anywhere: knowing how to
    /// go is how a page volunteers for this, and it is the same byte that
    /// makes a push look like a push.
    pub(super) fn topmost_leaver(&mut self) -> Option<NodeIx> {
        self.ensure_layout();
        let root = self.session.root()?;
        let mut best = None;
        for ix in self.session.preorder(root) {
            if self.layout.rect(ix).is_some() && self.session.style_of(ix).animation & eui_proto::ANIMATION_EXIT != 0 {
                best = Some(ix);
            }
        }
        best
    }

    /// How far along the back-swipe is, as a fraction of the window's width.
    pub(super) fn pop_fraction(&self, x: f32) -> f32 {
        let w = self.size.w.max(1.0);
        ((x - self.touch.from.0) / w).clamp(0.0, 1.0)
    }

    /// Put the page where the finger has it.
    ///
    /// Held rather than timed: the transform's fraction is written straight
    /// in, so the list does not change and the driver asks for no frames of
    /// its own — the finger asks for the next one by moving, and a hand held
    /// still costs what an idle window costs (01 §5).
    pub(super) fn hold_pop(&mut self, x: f32) {
        let Some(ix) = self.topmost_leaver() else { return };
        let Some(to) = self.leaving_towards(eui_proto::Motion::Trailing) else { return };
        let k = self.pop_fraction(x);
        self.movers.retain(|(n, _)| *n != ix);
        self.movers.push((ix, Move { from: [0.0, 0.0, 1.0, 1.0], to, start: self.now, duration: Duration::from_millis(1), curve: 1, held: Some(k) }));
        self.redraw = true;
    }

    /// Let go of a back-swipe: finish it, or put the page back.
    ///
    /// Either way the hand's fraction becomes a clock's, starting from where
    /// the finger left it — so the movement is continuous through the
    /// release rather than jumping to an end the hand never reached. The
    /// duration is scaled by what is left to travel, because a page released
    /// at nine tenths must not take the full time to cross the last tenth.
    pub(super) fn release_pop(&mut self, commit: bool) {
        let Some(ix) = self.topmost_leaver() else { return };
        let Some((_, m)) = self.movers.iter().find(|(n, _)| *n == ix).copied() else { return };
        let k = m.held.unwrap_or(0.0).clamp(0.0, 1.0);
        let at = [m.from[0] + (m.to[0] - m.from[0]) * k, m.from[1] + (m.to[1] - m.from[1]) * k, 1.0, 1.0];
        let (to, left) = if commit { (m.to, 1.0 - k) } else { (m.from, k) };
        let full = self.resolved.motion.get(1).copied().unwrap_or(180);
        let ms = (f32::from(full) * left).round().max(1.0) as u64;
        self.movers.retain(|(n, _)| *n != ix);
        self.movers.push((ix, Move { from: at, to, start: self.now, duration: Duration::from_millis(ms), curve: if commit { 3 } else { 1 }, held: None }));
        self.next_due = Some(self.now);
        self.redraw = true;
    }

    /// The props of a node declaring `track` (03 §3.4), read once per
    /// gesture: they do not change under a hand, and the role sniffing this
    /// replaced paid for four atom lookups a frame.
    pub(super) fn track_of(&self, from: NodeIx) -> Option<Track> {
        let w = self.session.atoms();
        let axis = match self.session.node(from)?.prop(w.track?)? {
            Value::Str(s) if s == "x" => TrackAxis::X,
            Value::Str(s) if s == "y" => TrackAxis::Y,
            _ => return None,
        };
        let num = |atom: Option<u32>, or: i64| -> i64 {
            let Some(a) = atom else { return or };
            match self.session.node(from).and_then(|n| n.prop(a)) {
                Some(Value::Int(i)) => *i,
                Some(Value::Float(f)) => *f as i64,
                _ => or,
            }
        };
        let step = num(w.track_step, 1).max(1);
        Some(Track { node: from, axis, min: num(w.track_min, 0), max: num(w.track_max, 100), step })
    }

    /// The track at or above `from`, which is where a press lands: the
    /// pointer is almost always over a groove or a thumb, not the track.
    pub(super) fn track_above(&self, from: NodeIx) -> Option<Track> {
        let mut at = from;
        for _ in 0..MAX_TREE_DEPTH {
            if let Some(t) = self.track_of(at) {
                return Some(t);
            }
            let up = self.session.node(at)?.parent;
            if up == at {
                return None;
            }
            at = up;
        }
        None
    }

    /// The value the server last put on the track.
    pub(super) fn track_value_of(&self, t: &Track) -> TrackValue {
        let lo_hi = |v: &Value| -> Option<i64> {
            match v {
                Value::Int(i) => Some(*i),
                Value::Float(f) => Some(*f as i64),
                _ => None,
            }
        };
        let at = self.session.atoms().track_value.and_then(|a| self.session.node(t.node).and_then(|n| n.prop(a)));
        match at {
            // A pair is a range; one number, or a bare number, is a slider.
            Some(Value::List(items)) => match &items[..] {
                [lo, hi, ..] => TrackValue { lo: t.snap(lo_hi(lo).unwrap_or(t.min)), hi: Some(t.snap(lo_hi(hi).unwrap_or(t.max))) },
                [lo] => TrackValue { lo: t.snap(lo_hi(lo).unwrap_or(t.min)), hi: None },
                [] => TrackValue { lo: t.min, hi: None },
            },
            Some(v) => TrackValue { lo: t.snap(lo_hi(v).unwrap_or(t.min)), hi: None },
            None => TrackValue { lo: t.min, hi: None },
        }
    }

    /// The groove, the fill and the thumbs, in document order. Descendants
    /// rather than children: a builder may wrap a thumb to position it.
    pub(super) fn track_parts(&self, t: &Track) -> TrackParts {
        let mut parts = TrackParts::default();
        let Some(atom) = self.session.atoms().track_part else { return parts };
        for ix in self.session.preorder(t.node) {
            let Some(v) = self.session.node(ix).and_then(|n| n.prop(atom)) else { continue };
            match v {
                Value::Str(s) if s == "groove" => parts.groove = Some(ix),
                Value::Str(s) if s == "fill" => parts.fill = Some(ix),
                // Two at most: a third handle has no meaning the client
                // could resolve, and silently placing it on the second is
                // less confusing than placing it anywhere.
                Value::Str(s) if s == "thumb" && parts.thumbs.len() < 2 => parts.thumbs.push(ix),
                _ => {}
            }
        }
        parts
    }

    /// Where the handles travel, and how thick the line is across it.
    ///
    /// The centres run the track's extent **less one thumb**, so a handle
    /// at either end is inside the line rather than half outside it. The
    /// value map and the placement share this one span; the pair they
    /// replaced did not, which is why a thumb parked on `max` used to read
    /// back as something less.
    pub(super) fn track_geom(&self, t: &Track, parts: &TrackParts) -> Option<TrackGeom> {
        let r = self.layout.rect(t.node)?;
        let thumb = parts.thumbs.first().and_then(|ix| self.layout.rect(*ix));
        let (extent, start, cross_mid) = match t.axis {
            TrackAxis::X => (r.w, r.x, r.y + r.h / 2.0),
            TrackAxis::Y => (r.h, r.y, r.x + r.w / 2.0),
        };
        if extent <= 0.0 {
            return None;
        }
        let thick = thumb.map(|tr| match t.axis {
            TrackAxis::X => tr.w,
            TrackAxis::Y => tr.h,
        });
        let thick = thick.filter(|v| *v > 0.0).unwrap_or(0.0);
        Some(TrackGeom { start, extent, origin: start + thick / 2.0, span: (extent - thick).max(0.0), thick, cross_mid })
    }

    /// The quantised value at a pointer coordinate, holding a thumb that
    /// was grabbed `grab` from its centre.
    pub(super) fn track_value_at(t: &Track, g: &TrackGeom, p: f32, grab: f32) -> i64 {
        if g.span <= 0.0 || t.max == t.min {
            return t.min;
        }
        let frac = (((p - grab) - g.origin) / g.span).clamp(0.0, 1.0);
        // `min` at the bottom of a vertical track: down the screen is less.
        let frac = match t.axis {
            TrackAxis::X => frac,
            TrackAxis::Y => 1.0 - frac,
        };
        t.snap(t.min + (frac as f64 * (t.max - t.min) as f64).round() as i64)
    }

    /// The centre of a handle at `v` -- [`Self::track_value_at`] run
    /// backwards, so the value read at a handle is the value that put it
    /// there.
    pub(super) fn track_centre(t: &Track, g: &TrackGeom, v: i64) -> f32 {
        if t.max == t.min {
            return g.origin;
        }
        let frac = (v - t.min) as f64 / (t.max - t.min) as f64;
        let frac = match t.axis {
            TrackAxis::X => frac,
            TrackAxis::Y => 1.0 - frac,
        };
        g.origin + g.span * frac.clamp(0.0, 1.0) as f32
    }

    /// Lay every track's parts on its own value, each frame, after layout.
    ///
    /// Every track and not only the one under the hand: the server sends a
    /// value and no geometry at all, so a track the server just moved wants
    /// placing exactly as much as one a finger is on. The pass is
    /// idempotent and tracks are few.
    pub(super) fn place_tracks(&mut self) {
        if self.session.atoms().track.is_none() {
            return;
        }
        if self.resize_watch_stale {
            self.rebuild_resize_watch();
        }
        // Taken and put back rather than copied: `track_of` answers `None`
        // for an index that no longer holds a track, so the list can only be
        // too long between rebuilds, never wrong.
        let tracks = std::mem::take(&mut self.track_watch);
        for &ix in &tracks {
            let Some(t) = self.track_of(ix) else { continue };
            let parts = self.track_parts(&t);
            let Some(g) = self.track_geom(&t, &parts) else { continue };
            // The hand's value while it is on this track, the server's
            // otherwise.
            let v = match self.track.as_ref().filter(|d| d.track.node == ix) {
                Some(d) => d.value,
                None => self.track_value_of(&t),
            };
            let lo_c = Self::track_centre(&t, &g, v.lo);
            let hi_c = v.hi.map(|h| Self::track_centre(&t, &g, h));
            if let Some(groove) = parts.groove {
                self.place_part(groove, &t, &g, g.start, g.start + g.extent);
            }
            if let Some(fill) = parts.fill {
                // Up to the handle with one; between them with two.
                let (a, b) = match hi_c {
                    Some(hi) => (lo_c, hi),
                    None => (g.start, lo_c),
                };
                self.place_part(fill, &t, &g, a, b);
            }
            for (i, thumb) in parts.thumbs.iter().enumerate() {
                let c = if i == 0 { lo_c } else { hi_c.unwrap_or(lo_c) };
                self.place_part(*thumb, &t, &g, c - g.thick / 2.0, c + g.thick / 2.0);
            }
        }
        self.track_watch = tracks;
    }

    /// One part's box, from `a` to `b` along the axis, keeping the cross
    /// thickness the layout gave it and centred on the line.
    ///
    /// Only this node: a part draws its own box and its descendants are not
    /// carried with it (03 §3.4), which is what keeps this one `set_rect`
    /// rather than a subtree walk.
    pub(super) fn place_part(&mut self, ix: NodeIx, t: &Track, g: &TrackGeom, a: f32, b: f32) {
        let Some(r) = self.layout.rect(ix) else { return };
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let len = (b - a).max(0.0);
        let rect = match t.axis {
            TrackAxis::X => Rect::new(a, g.cross_mid - r.h / 2.0, len, r.h),
            TrackAxis::Y => Rect::new(g.cross_mid - r.w / 2.0, a, r.w, len),
        };
        self.layout.set_rect(ix, rect);
    }

    /// Take a press for a track, if it landed on one. `true` when it did:
    /// the track is the more specific claim, so the press does not also arm
    /// a drag (03 §3.4).
    pub(super) fn track_press(&mut self, ix: NodeIx, x: f32, y: f32) -> bool {
        let Some(t) = self.track_above(ix) else { return false };
        let parts = self.track_parts(&t);
        let Some(g) = self.track_geom(&t, &parts) else { return false };
        let value = self.track_value_of(&t);
        let p = match t.axis {
            TrackAxis::X => x,
            TrackAxis::Y => y,
        };
        let lo_c = Self::track_centre(&t, &g, value.lo);
        let hi_c = value.hi.map(|h| Self::track_centre(&t, &g, h));
        // A press inside a thumb holds it where it was grabbed; anywhere
        // else takes the nearer handle and moves it there at once.
        let on_thumb = |c: f32| (p - c).abs() <= g.thick / 2.0;
        let (handle, grab) = match hi_c {
            Some(hi_c) => {
                if on_thumb(lo_c) && (!on_thumb(hi_c) || p <= lo_c) {
                    (Handle::Lo, p - lo_c)
                } else if on_thumb(hi_c) {
                    (Handle::Hi, p - hi_c)
                } else {
                    // Which is nearer -- and when both sit on the same
                    // value, which side of them the press is on. A pair
                    // closed at the minimum has to be openable, so a press
                    // at or past them takes the high one.
                    let (d_lo, d_hi) = ((p - lo_c).abs(), (p - hi_c).abs());
                    if d_lo < d_hi || (d_lo == d_hi && p < lo_c) {
                        (Handle::Lo, 0.0)
                    } else {
                        (Handle::Hi, 0.0)
                    }
                }
            }
            None => (Handle::Lo, if on_thumb(lo_c) { p - lo_c } else { 0.0 }),
        };
        let mut drag = TrackDrag { track: t, handle, grab, value, sent: None, holding: true };
        Self::track_put(&mut drag, Self::track_value_at(&t, &g, p, grab));
        self.track = Some(drag);
        // The handle is the focus stop, not the track: a range then has two,
        // and the arrows always mean the one the ring is on.
        let thumb = match handle {
            Handle::Lo => parts.thumbs.first().copied(),
            Handle::Hi => parts.thumbs.get(1).copied(),
        };
        let _ = self.set_focus(thumb.or(Some(t.node)), false);
        self.publish_track();
        self.redraw = true;
        true
    }

    /// The hand's move, if it is on a track. `Some` swallows the move: a
    /// track emits no `pointer_move` at all, and does not hover.
    pub(super) fn track_move(&mut self, x: f32, y: f32) -> Option<Vec<Frame>> {
        let d = self.track.as_ref().filter(|d| d.holding)?;
        let (t, grab) = (d.track, d.grab);
        let parts = self.track_parts(&t);
        let g = self.track_geom(&t, &parts)?;
        let p = match t.axis {
            TrackAxis::X => x,
            TrackAxis::Y => y,
        };
        let at = Self::track_value_at(&t, &g, p, grab);
        let d = self.track.as_mut()?;
        Self::track_put(d, at);
        self.publish_track();
        self.redraw = true;
        Some(self.flush_track_change(false))
    }

    /// The lift. Whatever is still owed goes now, brake or no brake: a
    /// released track sitting at a value the server has not heard is a
    /// thumb drawn where the server does not think it is.
    pub(super) fn track_release(&mut self) -> Vec<Frame> {
        let Some(d) = self.track.as_mut() else { return Vec::new() };
        if !d.holding {
            return Vec::new();
        }
        d.holding = false;
        self.flush_track_change(true)
    }

    /// The gesture did not happen: put the value back to the tree's, and
    /// say so only if that is not what was last sent.
    pub(super) fn track_cancel(&mut self) -> Vec<Frame> {
        let Some(d) = self.track.as_ref() else { return Vec::new() };
        let t = d.track;
        if self.session.node(t.node).is_none() {
            self.track = None;
            return Vec::new();
        }
        let back = self.track_value_of(&t);
        if let Some(d) = self.track.as_mut() {
            d.value = back;
            d.holding = false;
        }
        self.publish_track();
        self.redraw = true;
        let out = self.flush_track_change(true);
        self.track = None;
        out
    }

    /// Move the held handle to `at`, keeping the pair in order.
    ///
    /// They may meet and they never swap: a handle that swapped would change
    /// identity under a finger that never left it, and would report a change
    /// in which both numbers moved for one gesture.
    pub(super) fn track_put(d: &mut TrackDrag, at: i64) {
        match (d.handle, d.value.hi) {
            (Handle::Lo, Some(hi)) => d.value.lo = at.min(hi),
            (Handle::Hi, Some(_)) => d.value.hi = Some(at.max(d.value.lo)),
            (_, None) => d.value.lo = at,
        }
    }

    /// Write the live value into the node's `track_value`, so the
    /// accessibility tree and the thumb under the hand are one number
    /// rather than two that agree once a round trip (03 §3.4).
    pub(super) fn publish_track(&mut self) {
        let Some(atom) = self.session.atoms().track_value else { return };
        let Some(d) = self.track.as_ref() else { return };
        let (node, v) = (d.track.node, d.value);
        let value = match v.hi {
            Some(hi) => Value::List(vec![Value::Int(v.lo), Value::Int(hi)]),
            None => Value::Int(v.lo),
        };
        self.session.set_prop_local(node, atom, value);
    }

    /// 06 §2, for a track: say the value when it has moved, and never say
    /// one equal to the last sent.
    ///
    /// The quantiser does for a hand what the 300 ms idle does for a field,
    /// so there is no timer here. The brake stays, though: the step bounds
    /// events per unit *distance*, not per unit *time*, and a flick across
    /// forty steps in a third of a second would otherwise queue forty whole
    /// page renders. While one is unanswered the latest value waits -- the
    /// latest, never a backlog, because the comparison is against `sent`.
    pub(super) fn flush_track_change(&mut self, force: bool) -> Vec<Frame> {
        let Some(d) = self.track.as_ref() else { return Vec::new() };
        if d.sent == Some(d.value) {
            return Vec::new();
        }
        let node = d.track.node;
        // 06 §2: nothing is owed for a node that has left the tree.
        if self.session.node(node).is_none() {
            self.track = None;
            return Vec::new();
        }
        if !force && self.pointer.move_in_flight.is_some_and(|at| self.now.saturating_duration_since(at) < DRAG_ANSWER_WAIT) {
            self.redraw = true;
            return Vec::new();
        }
        let value = d.value;
        let payload = match value.hi {
            Some(hi) => Value::List(vec![Value::Int(value.lo), Value::Int(hi)]),
            None => Value::Int(value.lo),
        };
        if let Some(d) = self.track.as_mut() {
            d.sent = Some(value);
        }
        self.pointer.move_in_flight = Some(self.now);
        self.emit(node, EventKind::Change, payload)
    }

    /// The arrows, the page keys and the ends, on a focused thumb. `Some`
    /// consumes the key: nothing is reported but the `change` it makes.
    pub(super) fn track_key(&mut self, key: &str, _modifiers: u32) -> Option<Vec<Frame>> {
        let focused = self.focused?;
        let part = self.session.atoms().track_part?;
        if !matches!(self.session.node(focused)?.prop(part)?, Value::Str(s) if s == "thumb") {
            return None;
        }
        let t = self.track_above(focused)?;
        let parts = self.track_parts(&t);
        let handle = if parts.thumbs.first() == Some(&focused) { Handle::Lo } else { Handle::Hi };
        // Seed from the tree unless this very handle is already in hand.
        let fresh = !matches!(self.track.as_ref(), Some(d) if d.track.node == t.node && d.handle == handle);
        if fresh {
            self.track = Some(TrackDrag { track: t, handle, grab: 0.0, value: self.track_value_of(&t), sent: None, holding: false });
        }
        let d = self.track.as_ref()?;
        let now = match (handle, d.value.hi) {
            (Handle::Hi, Some(hi)) => hi,
            _ => d.value.lo,
        };
        let step = t.step.max(1);
        let at = match key {
            "ArrowRight" | "ArrowUp" => now.saturating_add(step),
            "ArrowLeft" | "ArrowDown" => now.saturating_sub(step),
            "PageUp" => now.saturating_add(step.saturating_mul(10)),
            "PageDown" => now.saturating_sub(step.saturating_mul(10)),
            "Home" => t.min,
            "End" => t.max,
            _ => {
                if fresh {
                    self.track = None;
                }
                return None;
            }
        };
        let at = t.snap(at);
        let d = self.track.as_mut()?;
        Self::track_put(d, at);
        self.publish_track();
        self.redraw = true;
        // Not braked: a key press is one change, and autorepeat is bounded
        // by the keyboard. The brake is for a hand that crosses forty steps
        // in a third of a second.
        Some(self.flush_track_change(true))
    }

    // ---------------------------------------------------------- the finger

    /// A finger landed. It is reported as the pointer arriving and pressing
    /// (spec 06 §5), and what happens to the moves after that depends on
    /// what it landed on: a node that asked to hear `pointer_move` — a
    /// slider, a split bar — has taken a drag and keeps every move; a
    /// scrollbar thumb likewise. Anything else leaves the gesture undecided
    /// until the finger either lifts (a tap) or wanders past the slop (a
    /// scroll).
    ///
    /// A second finger while one is down is ignored: version 1 has no
    /// gesture that wants two, and a stray palm must not move the view.
    pub(super) fn touch_down(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
        if self.touch.id.is_some() {
            return Vec::new();
        }
        self.touch = Touch { id: Some(id), from: (x, y), last: (x, y), at: Some(self.now), speed: (0.0, 0.0), phase: TouchPhase::Undecided, hold: None, edge: false };
        // The pointer arrives before it presses, so the press lands on the
        // node under the finger and not on wherever the last one was.
        let mut out = self.pointer_move(x, y);
        out.extend(self.pointer_down(0));
        // Taken as a drag, and by whom: the thumb is the client's own, the
        // rest is whatever asked for moves.
        // 06 §5 step 2, as amended: a grip takes the contact at once. It is
        // what lets a finger carry a row out of a list it could otherwise only
        // scroll — a draggable row carries a *prop*, not a `pointer_move`
        // handler, precisely so that the stroke stays the list's.
        // 03 §3.4: a track takes the stroke because it declared `track`, where
        // it used to take it because it declared `pointer_move`. The prop
        // replaces the handler in the one place the handler was being used as
        // a prop -- otherwise a slider on a phone scrolls the page.
        let taken = self.pointer.dragging_thumb.is_some()
            || self.track.as_ref().is_some_and(|d| d.holding)
            || self.pointer.pressed_on.is_some_and(|ix| self.target(ix, EventKind::PointerMove).is_some() || self.on_drag_handle(ix));
        // 06 §5: a contact that lands on the leading edge of a page that can
        // be gone back from is the navigator's, whatever it landed on.
        //
        // This is the one place a gesture outranks the tree, and it costs
        // what it costs: a slider or a split bar within the strip loses its
        // stroke. That is why the strip is twenty pixels and not a thumb's
        // width — wide enough to be found without looking, narrow enough that
        // what it takes is an edge nobody puts a control against. An
        // application that wants the whole edge says so by not taking back.
        self.touch.edge = x <= TOUCH_EDGE && self.takes_back();
        if taken && !self.touch.edge {
            self.touch.phase = TouchPhase::Dragging;
        } else if self.touch.edge {
            // No hold on the edge: a long press there would be a menu on
            // whatever the strip happens to cover, and the strip is not
            // aimed at anything.
        } else {
            // 06 §5.1: undecided is also held. The clock runs from where the
            // contact landed, and a frame is owed when it elapses.
            self.touch.hold = Some(self.now + Duration::from_millis(TOUCH_HOLD_MS));
            self.next_due = Some(self.now + Duration::from_millis(TOUCH_HOLD_MS));
        }
        trace(|| format!("touch {id} down at {x},{y}: {:?}", self.touch.phase));
        out
    }

    /// The finger moved. While the gesture is undecided the pointer is left
    /// where it landed — a tap that wobbles five pixels should still click
    /// what it was aimed at — and the move is only a measurement, until it
    /// crosses the slop and becomes a scroll.
    pub(super) fn touch_move(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
        if self.touch.id != Some(id) {
            return Vec::new();
        }
        let (dx, dy) = (x - self.touch.last.0, y - self.touch.last.1);
        self.touch.sample(x, y, self.now);
        match self.touch.phase {
            TouchPhase::Dragging => self.pointer_move(x, y),
            TouchPhase::Scrolling => self.wheel(-dx, -dy),
            TouchPhase::Popping => {
                self.hold_pop(x);
                Vec::new()
            }
            // The edge, decided before the slop below and by the same
            // measure: inwards is a back, along is a scroll, and a lift
            // inside the slop is still the tap it was aimed at.
            TouchPhase::Undecided if self.touch.edge && self.touch.wandered(x, y) > TOUCH_SLOP => {
                let (fx, fy) = (x - self.touch.from.0, y - self.touch.from.1);
                if fx > 0.0 && fx.abs() > fy.abs() {
                    trace(|| format!("touch {id} became a back at {x},{y}"));
                    self.touch.phase = TouchPhase::Popping;
                    self.touch.hold = None;
                    // Given back exactly as a scroll gives it back: whatever
                    // it landed on hears `pointer_up` and no `click`.
                    let out = self.cancel_press();
                    self.hold_pop(x);
                    return out;
                }
                self.touch.edge = false;
                self.touch.phase = TouchPhase::Scrolling;
                self.touch.hold = None;
                let mut out = self.cancel_press();
                out.extend(self.wheel(-fx, -fy));
                out
            }
            TouchPhase::Undecided if self.touch.wandered(x, y) > TOUCH_SLOP => {
                trace(|| format!("touch {id} became a scroll at {x},{y}"));
                self.touch.phase = TouchPhase::Scrolling;
                // 06 §5.1: a contact that wandered is not a held one.
                self.touch.hold = None;
                // The press is given back before the view moves: what it
                // landed on hears `pointer_up` and no `click`, because
                // none was meant. A button under a scrolling thumb must
                // not fire when the thumb lifts.
                let mut out = self.cancel_press();
                // From where it landed, not from the last sample: the slop
                // is part of the gesture, and swallowing it makes the view
                // lag the finger by eight pixels for the whole stroke.
                let (fx, fy) = (x - self.touch.from.0, y - self.touch.from.1);
                out.extend(self.wheel(-fx, -fy));
                out
            }
            TouchPhase::Undecided | TouchPhase::Off => Vec::new(),
        }
    }

    /// The finger left the glass.
    pub(super) fn touch_up(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
        if self.touch.id != Some(id) {
            return Vec::new();
        }
        self.touch.sample(x, y, self.now);
        let phase = self.touch.phase;
        let speed = self.touch.speed;
        let mut out = match phase {
            // The drag ends where the finger did.
            TouchPhase::Dragging => {
                let mut out = self.pointer_move(x, y);
                out.extend(self.pointer_up(0));
                out
            }
            // A tap: the release is taken at the point it landed on, so
            // press and release resolve to the same handler and a `click`
            // follows even though the finger moved a little.
            TouchPhase::Undecided => self.pointer_up(0),
            // A stroke that was carrying the view: no press is outstanding,
            // and the view goes on if the finger was still moving.
            TouchPhase::Scrolling => self.fling(speed),
            // Past halfway, or still moving inwards when it left the glass:
            // the page goes, and the server is told. Otherwise it springs
            // back and **nothing is reported at all** — an abandoned gesture
            // is not an event, for the same reason a dismissed dialog is not.
            TouchPhase::Popping => {
                let k = self.pop_fraction(x);
                if k > 0.5 || speed.0 > POP_FLING {
                    self.release_pop(true);
                    self.go_back()
                } else {
                    self.release_pop(false);
                    Vec::new()
                }
            }
            TouchPhase::Off => Vec::new(),
        };
        self.touch.end();
        // A finger leaves no hover behind. Without this the node it lifted
        // from stays lit, which on a touch screen is a highlight nothing
        // will ever put out.
        out.extend(self.clear_hover());
        trace(|| format!("touch {id} up at {x},{y} after {phase:?}"));
        out
    }

    /// The window took the gesture away. Whatever was pressed hears
    /// `pointer_up`; nothing clicks, and nothing flings.
    pub(super) fn touch_cancel(&mut self, id: u64) -> Vec<Frame> {
        if self.touch.id != Some(id) {
            return Vec::new();
        }
        self.touch.end();
        // 06 §5 step 7 and §6.1 step 5: a gesture the platform took away ends
        // the drag it had become, with the sentinel slot.
        let mut out = self.finish_drag(true);
        out.extend(self.track_cancel());
        out.extend(self.cancel_press());
        self.pointer.dragging_thumb = None;
        out.extend(self.clear_hover());
        out
    }

    /// End a press without a click. The node that took it hears
    /// `pointer_up` — a button lit under the finger puts itself out — and
    /// no `click` follows, because the finger turned out to be carrying the
    /// view rather than pressing what it landed on.
    pub(super) fn cancel_press(&mut self) -> Vec<Frame> {
        self.cancel_text_selection();
        let Some(pressed) = self.pointer.pressed_on.take() else {
            return Vec::new();
        };
        let mut out = self.flush_coalesced_move();
        let (x, y) = (self.pointer.x, self.pointer.y);
        let payload = self.button_payload(pressed, EventKind::PointerUp, x, y, 0);
        out.extend(self.emit(pressed, EventKind::PointerUp, payload));
        out
    }

    /// A finger that leaves the glass still moving carries the view on.
    ///
    /// The speed it lifted at gives a distance — `speed * tau` — and the
    /// glide the scroller already runs for a wheel notch (04 §7) does the
    /// drawing, over three tau so that it arrives rather than stops. Below
    /// a tenth of a pixel per millisecond there is nothing to carry: the
    /// finger was placed and lifted, and the view stays where it was put.
    pub(super) fn fling(&mut self, speed: (f32, f32)) -> Vec<Frame> {
        let clamp = |v: f32| v.clamp(-TOUCH_MAX_SPEED, TOUCH_MAX_SPEED);
        let (vx, vy) = (clamp(speed.0), clamp(speed.1));
        if vx.abs() < 0.1 && vy.abs() < 0.1 {
            return Vec::new();
        }
        // The view travels against the finger, as it did during the stroke.
        let (dx, dy) = (-vx * TOUCH_FLING_TAU_MS, -vy * TOUCH_FLING_TAU_MS);
        let Some(scroller) = self.scroller_under_pointer_for(dx, dy) else {
            return Vec::new();
        };
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let (max_x, max_y) = ((content.w - view.w).max(0.0), (content.h - view.h).max(0.0));
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let from = ((sx as f32).clamp(0.0, max_x), (sy as f32).clamp(0.0, max_y));
        let to = ((from.0 + dx).clamp(0.0, max_x), (from.1 + dy).clamp(0.0, max_y));
        if (to.0 - from.0).abs() < 0.5 && (to.1 - from.1).abs() < 0.5 {
            return Vec::new();
        }
        trace(|| format!("fling {vx:.2},{vy:.2} px/ms: {from:?} -> {to:?}"));
        let ms = (TOUCH_FLING_TAU_MS * 3.0) as u64;
        let gpu = self.glide_on_gpu(scroller, from, to);
        // `smooth: false` — it is already moving when the finger lets go,
        // so it eases out and never in.
        self.scroll_anim = Some(ScrollAnim { smooth: false, node: scroller, from, to, start: self.now, duration: Duration::from_millis(ms), gpu, armed: false });
        self.next_due = Some(self.now);
        self.redraw = true;
        Vec::new()
    }
}
