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
    pub(in crate::driver) fn drag_source(&self, from: NodeIx) -> Option<(NodeIx, u32)> {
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
    pub(in crate::driver) fn on_drag_handle(&self, from: NodeIx) -> bool {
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
    pub(in crate::driver) fn groups(node_prop: Option<&Value>) -> Option<Vec<&str>> {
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
    pub(in crate::driver) fn drop_target(&self, from: NodeIx, carried: NodeIx) -> Option<NodeIx> {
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
    pub(in crate::driver) fn slot_in(&self, container: NodeIx, x: f32, y: f32) -> i64 {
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
    pub(in crate::driver) fn drag_axis_is_vertical(&self, container: NodeIx) -> bool {
        let Some(atom) = self.session.atoms().drag_axis else {
            return true;
        };
        !matches!(self.session.node(container).and_then(|n| n.prop(atom)), Some(Value::Str(s)) if s == "x")
    }

    /// The gesture becomes a drag: 06 §6.1 step 2. Emitted once, to the
    /// nearest handler above the **source** — the node carrying `drag`, which
    /// is not in general the node the press landed on.
    pub(in crate::driver) fn begin_drag(&mut self) -> Vec<Frame> {
        let Some(mut d) = self.pointer.drag.filter(|d| !d.grabbed) else {
            return Vec::new();
        };
        let Some(src) = self.session.lookup_key_in(d.source_owner, d.source) else {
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
    pub(in crate::driver) fn drag_over(&mut self) -> Vec<Frame> {
        let Some(mut d) = self.pointer.drag.filter(|d| d.grabbed) else {
            return Vec::new();
        };
        // The source may have been rebuilt under a new id by a cross-container
        // move; the key finds it either way. Gone entirely means the server
        // has moved on, and the gesture with it.
        let Some(src) = self.session.lookup_key_in(d.source_owner, d.source) else {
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
        let target_node = self.session.node(target);
        let target_owner = target_node.map_or(0, |n| n.owner);
        let id = target_node.map_or(0, |n| n.id);
        if d.sent == Some((target_owner, id, slot)) {
            return Vec::new();
        }
        d.sent = Some((target_owner, id, slot));
        self.pointer.drag = Some(d);
        let (lx, ly) = self.local_point(target, EventKind::DragOver, x, y);
        let payload = Value::List(vec![Value::Float(f64::from(lx)), Value::Float(f64::from(ly)), Value::Int(slot)]);
        trace(|| format!("drag: over node {id} slot {slot}"));
        self.emit(target, EventKind::DragOver, payload)
    }

    /// The end of a gesture, either way. 06 §6.1 steps 4 and 5: a cancel is an
    /// ordinary `drop` carrying `slot = -1`, so a server that handles `drop`
    /// and nothing else is correct and complete.
    pub(in crate::driver) fn finish_drag(&mut self, cancelled: bool) -> Vec<Frame> {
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
        let src = self.session.lookup_key_in(d.source_owner, d.source);
        // Who hears it. A drop goes to whatever is under the hand; a cancel
        // goes to the source, and when the source is what went missing, to the
        // container last reported over — that one is still there, and it is
        // the node that would have received the drop. If neither is left there
        // is nobody to tell and nothing worth saying: the server removed the
        // row itself, so it already knows.
        let last = d.sent.and_then(|(owner, id, _)| self.session.lookup_in(owner, id));
        let under = src.and_then(|s| self.layout.hit_skipping(&self.session, x, y, Some(s)).and_then(|ix| self.drop_target(ix, s)));
        let target = if cancelled { src.or(last) } else { under.or(src) };
        let Some(target) = target else {
            return Vec::new();
        };
        // Where it lands is where the last `drag_over` said it would. That is
        // the same answer as asking the pointer again for a drag the hand
        // made, and the only answer there is for one the keyboard made.
        let reported = d.sent.filter(|(owner, id, _)| self.session.node(target).map(|n| (n.owner, n.id)) == Some((*owner, *id))).map(|(_, _, s)| s);
        let slot = if cancelled { -1 } else { reported.unwrap_or_else(|| self.slot_in(target, x, y)) };
        let (lx, ly) = self.local_point(target, EventKind::Drop, x, y);
        let payload = Value::List(vec![Value::Float(f64::from(lx)), Value::Float(f64::from(ly)), Value::Int(slot)]);
        trace(|| format!("drag: dropped in node {:?} slot {slot}", self.session.node(target).map(|n| n.id)));
        out.extend(self.emit(target, EventKind::Drop, payload));
        out
    }

    /// 03 §3's keyboard half of a drag. `None` when the key was not one of
    /// these, so the caller goes on to everything else it means.
    pub(in crate::driver) fn drag_key(&mut self, key: &str, modifiers: u32) -> Option<Vec<Frame>> {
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
            let source_owner = self.session.node(src).map_or(0, |n| n.owner);
            self.pointer.drag = Some(Drag { source_owner, source: key_atom, from: (at.x, at.y), grabbed: false, sent: None });
            return Some(self.begin_drag());
        }
        let _ = modifiers;
        None
    }

    /// One place along, as a whole gesture: a grab, a move and a drop, with
    /// nothing in between for anyone to be in the middle of. It is what an
    /// assistive technology's two move actions do (03 §6), and it is the same
    /// three events a hand produces, so a server needs no second path for it.
    pub(in crate::driver) fn move_once(&mut self, ix: NodeIx, step: i64) -> Vec<Frame> {
        let Some((src, key_atom)) = self.drag_source(ix) else {
            return Vec::new();
        };
        let at = self.layout.rect(src).unwrap_or_default();
        let source_owner = self.session.node(src).map_or(0, |n| n.owner);
        self.pointer.drag = Some(Drag { source_owner, source: key_atom, from: (at.x, at.y), grabbed: false, sent: None });
        let mut out = self.begin_drag();
        out.extend(self.move_grabbed(step));
        out.extend(self.finish_drag(false));
        out
    }

    /// One place along, from the keyboard. The slot is the source's own plus
    /// the step, clamped, and it is reported as a `drag_over` so that a server
    /// previewing a pointer drag previews this one the same way.
    pub(in crate::driver) fn move_grabbed(&mut self, step: i64) -> Vec<Frame> {
        let Some(mut d) = self.pointer.drag.filter(|d| d.grabbed) else {
            return Vec::new();
        };
        let Some(src) = self.session.lookup_key_in(d.source_owner, d.source) else {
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
            Some((_, _, last)) => last.saturating_add(step),
            None => here.saturating_add(step),
        };
        let last = self.session.node(target).map_or(0, |n| n.children.len() as i64).saturating_sub(1).max(0);
        let slot = want.clamp(0, last);
        let target_node = self.session.node(target);
        let target_owner = target_node.map_or(0, |n| n.owner);
        let id = target_node.map_or(0, |n| n.id);
        if d.sent == Some((target_owner, id, slot)) {
            return Vec::new();
        }
        d.sent = Some((target_owner, id, slot));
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
    pub(in crate::driver) fn touch_hold(&mut self) -> Vec<Frame> {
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
    pub(in crate::driver) fn autoscroll(&mut self) -> Vec<Frame> {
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
    pub(in crate::driver) fn autoscroll_step(&mut self) -> Option<(NodeIx, f32)> {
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
    pub(in crate::driver) fn target(&self, from: NodeIx, kind: EventKind) -> Option<(NodeIx, Handler)> {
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
    pub(in crate::driver) fn topmost_leaver(&mut self) -> Option<NodeIx> {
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
    pub(in crate::driver) fn pop_fraction(&self, x: f32) -> f32 {
        let w = self.size.w.max(1.0);
        ((x - self.touch.from.0) / w).clamp(0.0, 1.0)
    }

    /// Put the page where the finger has it.
    ///
    /// Held rather than timed: the transform's fraction is written straight
    /// in, so the list does not change and the driver asks for no frames of
    /// its own — the finger asks for the next one by moving, and a hand held
    /// still costs what an idle window costs (01 §5).
    pub(in crate::driver) fn hold_pop(&mut self, x: f32) {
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
    pub(in crate::driver) fn release_pop(&mut self, commit: bool) {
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

    pub(in crate::driver) fn emit(&mut self, from: NodeIx, kind: EventKind, payload: Value) -> Vec<Frame> {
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

    pub(in crate::driver) fn emit_one(&mut self, from: NodeIx, kind: EventKind, payload: Value) -> Vec<Frame> {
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
    pub(in crate::driver) fn root_state(&self) -> Value {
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
    pub(in crate::driver) fn run_local(&mut self, chunk_id: u32, provisional: bool, here: NodeIx) -> Result<Vec<u32>, String> {
        let owner = self.session.node(here).map_or(0, |n| n.owner);
        let cache_key = (owner, chunk_id);
        let verified = match self.chunks.get(&cache_key) {
            Some(Some(c)) => Arc::clone(c),
            Some(None) => return Err("chunk failed verification earlier".into()),
            None => {
                let result = match self.session.chunk_in(owner, chunk_id) {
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
                        self.chunks.insert(cache_key, Some(Arc::clone(&c)));
                        c
                    }
                    Err(e) => {
                        if e != "chunk not fetched yet" {
                            self.chunks.insert(cache_key, None);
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
    pub(in crate::driver) fn keep_provisional(&mut self, undo: Vec<Undo>) {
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
    pub(in crate::driver) fn revert_provisional(&mut self) {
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
    pub(in crate::driver) fn revert_provisional_from(&mut self, mark: usize) {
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

    /// Spec 06 §1: a pointer payload is local to the node the event is
    /// reported for — the one holding the handler, not the leaf under the
    /// pointer. A click on a slider's fill bar is measured from the slider.
    pub(in crate::driver) fn local_point(&self, from: NodeIx, kind: EventKind, x: f32, y: f32) -> (f32, f32) {
        let ix = self.target(from, kind).map_or(from, |t| t.0);
        let r = self.layout.rect(ix).unwrap_or_default();
        (x - r.x, y - r.y)
    }

    pub(in crate::driver) fn point_payload(&self, from: NodeIx, kind: EventKind, x: f32, y: f32) -> Value {
        let (lx, ly) = self.local_point(from, kind, x, y);
        Value::List(vec![Value::Float(f64::from(lx)), Value::Float(f64::from(ly))])
    }

    pub(in crate::driver) fn button_payload(&self, from: NodeIx, kind: EventKind, x: f32, y: f32, button: u8) -> Value {
        let (lx, ly) = self.local_point(from, kind, x, y);
        Value::List(vec![Value::Float(f64::from(lx)), Value::Float(f64::from(ly)), Value::Int(i64::from(button))])
    }

    pub(in crate::driver) fn pointer_move(&mut self, x: f32, y: f32) -> Vec<Frame> {
        self.pointer.x = x;
        self.pointer.y = y;
        self.pointer.inside = true;
        // A note a score is moving follows the hand at the next frame, and
        // the server hears nothing of it.
        if let Some(drag) = self.pointer.score_drag.as_mut() {
            drag.at = Some((x, y));
            self.redraw = true;
            return Vec::new();
        }
        // A chip that follows the hand follows it here, not at the next
        // layout: the pointer moves many times a frame and the tree it is
        // moving over has not changed. Only the panel's origin does, which
        // is a shift of one subtree and a repaint.
        self.layout.set_carrying(self.pointer.drag.is_some_and(|d| d.grabbed));
        if self.layout_valid && self.layout.track_pointer(&self.session, x, y) {
            self.redraw = true;
        }
        // A track resolves its own gesture (03 §3.4): the value moves, the
        // parts are placed next frame, and no `pointer_move` is emitted.
        if let Some(out) = self.track_move(x, y) {
            return out;
        }
        // A thumb drag needs no layout: the scroller's box does not move.
        if let Some((scroller, grip)) = self.pointer.dragging_thumb {
            return self.drag_thumb(scroller, grip, y);
        }
        // 06 §6.1 step 2: the press becomes a drag when the pointer leaves the
        // slop, or at once if it landed on a handle. Everything after that is
        // the drag's, and the capture below never runs — a drag reports
        // `drag_over`, not `pointer_move`.
        if let Some(d) = self.pointer.drag {
            self.ensure_layout();
            if !d.grabbed {
                let handle = self.pointer.pressed_on.is_some_and(|ix| self.on_drag_handle(ix));
                let wandered = (x - d.from.0).hypot(y - d.from.1) >= TOUCH_SLOP;
                if !handle && !wandered {
                    return Vec::new();
                }
                // The press is dropped, not given back: 06 §2 says a gesture
                // that became a drag reports no `pointer_up` and no `click`,
                // and a phantom release between the press and the drop would
                // be a third thing for a server to reason about. What the
                // move had coalesced still goes, so nothing is lost.
                self.pointer.pressed_on = None;
                let mut out = self.flush_coalesced_move();
                out.extend(self.begin_drag());
                out.extend(self.drag_over());
                return out;
            }
            return self.drag_over();
        }
        // Dragging inside the focused field extends the selection; the
        // field's box does not move while its text is edited.
        if let (Some(e), Some(pressed)) = (self.focused.filter(|f| self.is_editable(*f)), self.pointer.pressed_on) {
            if self.ancestor_where(pressed, |k| matches!(k, NodeKind::Input | NodeKind::TextArea)) == Some(e) {
                if let Some(at) = self.byte_at_pointer(e, x, y) {
                    if let Some(edit) = self.edit_mut(e) {
                        edit.place(at, true);
                    }
                    self.show_edit(e);
                }
            }
        }
        // A press on a `pointer_move` handler captures the pointer. The
        // thumb follows locally this frame; the event waits for paint so
        // the server sees one move, not one per OS sample.
        if let Some(pressed) = self.pointer.pressed_on {
            // 06 §1.5: a pressed score with a `score_pick` handler hears
            // where in the music the hand is, once a frame.
            if self.session.node(pressed).is_some() && self.target(pressed, EventKind::ScorePick).is_some() {
                self.pointer.score_move = Some((pressed, x, y));
                self.redraw = true;
                if self.target(pressed, EventKind::PointerMove).is_none() {
                    return Vec::new();
                }
            }
            if self.session.node(pressed).is_some() && self.target(pressed, EventKind::PointerMove).is_some() {
                let p = self.point_payload(pressed, EventKind::PointerMove, x, y);
                trace(|| format!("drag: captured move {x},{y} for node {:?}", self.session.node(pressed).map(|n| n.id)));
                self.pointer.coalesced_move = Some((pressed, p));
                self.redraw = true;
                return Vec::new();
            }
        }
        // Pointer events arrive faster than frames. When a frame is already
        // owed — a scroll just invalidated the layout — hover waits for it
        // rather than forcing a layout per event; the paint settles it.
        if !self.layout_valid {
            self.pointer.hover_pending = true;
            return Vec::new();
        }
        self.hover(x, y)
    }

    /// What the pointer is over, by index **and** by name.
    ///
    /// The one place either is written. Two fields that have to agree, and two
    /// places that write them, is how they stop agreeing.
    pub(in crate::driver) fn set_over(&mut self, ix: Option<NodeIx>) {
        self.pointer.over = ix;
        self.pointer.over_id = ix.and_then(|i| self.session.node(i)).map(|n| (n.owner, n.id));
    }

    /// A batch landed: find what the pointer is over again, by name.
    ///
    /// The pointer did not move, so it is over the same *node* — but not
    /// necessarily the same index. `Session::replace` releases the subtree it
    /// replaces and grafts the new one over the slots it freed, LIFO against a
    /// pre-order walk, so a row rebuilt in place hands its first child's slot
    /// to the new row and rotates the rest. The index the last move settled on
    /// then names a freed slot or a sibling, and nothing re-settled it until
    /// the hand moved: `cursor()` walked up from that slot, found nothing that
    /// claimed a shape and answered the arrow — for exactly the frame between
    /// a batch and the paint after it, over a row that says `hand`. On a page
    /// that rebuilds on a `wake`, that is the pointer blinking to the default
    /// shape for as long as you look at it.
    ///
    /// **Found again**: re-point the index and emit nothing. It is the same
    /// node and the pointer never went anywhere, so there is no `leave` and no
    /// `enter` owed, and the shape is right on the very next call. The silence
    /// is the point: settling the hover here instead would put a
    /// `pointer_move` on the wire for every batch of every page that handles
    /// one, and a server that answers that move with a batch is a loop with no
    /// bottom.
    ///
    /// **Gone**: what the pointer is over genuinely changed, which is the one
    /// case that owes events. Drop the anchor and leave the hover owed —
    /// `cursor()` holds the last shape until the paint settles it, with the
    /// `leave` and the `enter` that settle belongs to.
    ///
    /// What it deliberately does not do is chase a node that survived and
    /// *moved*: a reordered list slid a different row under a hand that never
    /// moved. Hover follows the pointer, not the content — 06 §6.2 says the
    /// same of a drag's slot, so that a row moved under the hand does not
    /// oscillate — and it settles when the hand next moves.
    pub(in crate::driver) fn reanchor_hover(&mut self) {
        if self.pointer.over.is_none() {
            return;
        }
        match self.pointer.over_id.and_then(|(owner, id)| self.session.lookup_in(owner, id)) {
            Some(ix) => {
                self.pointer.over = Some(ix);
                // The node kept its name and may have changed its style, so
                // the shape held while a hover is owed is worked out again
                // rather than kept from before the batch.
                if !self.pointer.hover_pending {
                    self.last_cursor = self.cursor();
                }
            }
            None => {
                self.set_over(None);
                // Never cleared here: the relight above may have set it.
                if self.pointer.inside {
                    self.pointer.hover_pending = true;
                }
            }
        }
    }

    /// The pointer is over nothing: whatever it was over hears
    /// `pointer_leave`, once, and the scrollbar it may have been on stops
    /// being hot. Same path as a move that hits nothing, without needing
    /// coordinates for a pointer that is no longer on this window.
    pub(in crate::driver) fn clear_hover(&mut self) -> Vec<Frame> {
        self.pointer.hover_pending = false;
        self.pointer.inside = false;
        if self.pointer.over_scrollbar.is_some() {
            self.pointer.over_scrollbar = None;
            self.redraw = true;
        }
        let old = self.pointer.over;
        self.set_over(None);
        let Some(old) = old else {
            return Vec::new();
        };
        if self.session.node(old).is_none() {
            return Vec::new();
        }
        self.emit(old, EventKind::PointerLeave, Value::Null)
    }

    /// Enter, leave and move for the node under `(x, y)`, on a valid layout.
    /// The node drawn under a point. Mid-glide the content is on its way
    /// from where the layout put it (04 §7), and the frames between were
    /// the same list -- no paint moved anything -- so the layout is told
    /// where the content stands now before it is asked.
    pub(in crate::driver) fn hit_now(&mut self, x: f32, y: f32) -> Option<NodeIx> {
        if let Some(a) = self.scroll_anim.filter(|a| a.gpu && a.armed) {
            let (ax, ay) = a.at(self.now);
            self.layout.set_glide_delta(a.node, (a.to.0.round() - ax, a.to.1.round() - ay));
        }
        self.layout.hit(&self.session, x, y)
    }

    pub(in crate::driver) fn hover(&mut self, x: f32, y: f32) -> Vec<Frame> {
        self.pointer.hover_pending = false;
        let now = self.hit_now(x, y);
        let strip = now.and_then(|hit| self.scroller_strip_at(hit, x));
        if strip != self.pointer.over_scrollbar {
            self.pointer.over_scrollbar = strip;
            self.redraw = true;
        }
        let mut out = Vec::new();
        let relight = std::mem::take(&mut self.hover_relight);
        if now != self.pointer.over {
            if let Some(old) = self.pointer.over {
                if self.session.node(old).is_some() {
                    out.extend(self.emit(old, EventKind::PointerLeave, Value::Null));
                }
            }
            if let Some(new) = now {
                out.extend(self.emit(new, EventKind::PointerEnter, Value::Null));
            }
            self.pointer.over = now;
        } else if relight {
            if let Some(ix) = now {
                out.extend(self.emit(ix, EventKind::PointerEnter, Value::Null));
            }
        }
        if let Some(ix) = now {
            // A node that asked to hear the pointer only while it is being
            // dragged hears nothing on a bare hover. Everything else is
            // unchanged: the handler stays in the tree, so no event ever
            // arrives naming a handler the tree no longer offers.
            if self.pointer.pressed_on.is_some() || !self.drag_only(ix) {
                let p = self.point_payload(ix, EventKind::PointerMove, x, y);
                out.extend(self.emit(ix, EventKind::PointerMove, p));
            }
        }
        // Settled, so the shape is known again. `hover_pending` is already
        // false, so `cursor()` works it out rather than handing back what it
        // is about to be told.
        //
        // The identity is taken here rather than inside the branch above,
        // because `now` can be the same *index* as before and a different
        // node: the arena recycles, and a batch that landed between two
        // moves may have put something else in that slot.
        self.set_over(now);
        self.last_cursor = self.cursor();
        out
    }

    /// Whether the node that would *receive* a `pointer_move` from here
    /// carries `drag_only` (06 §1): the move is for dragging it, not for
    /// passing over it.
    ///
    /// The receiver, not the node under the pointer: an event travels up to
    /// the nearest handler (06 §2), so the pointer is almost always over
    /// some deep child of the node that declared the intent. Asking the
    /// child was the first version of this, and it never matched.
    ///
    /// The alternative — taking the handler off the node while no drag is
    /// in flight — looks equivalent and is not: an event already in flight
    /// then names a handler the server has just removed, and every one of
    /// them is refused. Measured on a split, that was 167 of 429 events
    /// dropped and a drag that could not follow the hand.
    pub(in crate::driver) fn drag_only(&self, from: NodeIx) -> bool {
        let Some(atom) = self.session.atoms().drag_only else {
            return false;
        };
        let Some((ix, _)) = self.target(from, EventKind::PointerMove) else {
            return false;
        };
        self.session.node(ix).is_some_and(|n| n.props.iter().any(|(a, v)| *a == atom && matches!(v, Value::Bool(true))))
    }

    /// The drag's move for this frame, if the server is ready for one.
    ///
    /// Sending one a frame regardless outruns a server that needs longer
    /// than a frame to answer -- the gallery re-renders nine hundred nodes
    /// for each -- and the moves queue. What that feels like is letting go
    /// and watching the thing carry on: the hand stopped, the queue did
    /// not. So one is in flight at a time, and the latest position waits
    /// its turn rather than joining a line. A handler that answers nothing
    /// would hold the drag for ever, so the wait has an end.
    pub(in crate::driver) fn flush_drag_move(&mut self) -> Vec<Frame> {
        if self.pointer.coalesced_move.is_none() {
            return Vec::new();
        }
        if let Some(at) = self.pointer.move_in_flight.filter(|at| self.now.saturating_duration_since(*at) < DRAG_ANSWER_WAIT) {
            trace(|| format!("drag: holding, {:?} since the last went unanswered", self.now.saturating_duration_since(at)));
            return Vec::new();
        }
        let out = self.flush_coalesced_move();
        trace(|| format!("drag: {} move(s) sent this frame", out.len()));
        if !out.is_empty() {
            self.pointer.move_in_flight = Some(self.now);
            // The next frame is owed: the position it holds may be the one
            // that never gets sent otherwise.
            self.redraw = true;
        }
        out
    }

    /// The move over a pressed score that waited for the frame (06 §1.5).
    pub(in crate::driver) fn flush_score_move(&mut self) -> Vec<Frame> {
        let Some((from, x, y)) = self.pointer.score_move.take() else {
            return Vec::new();
        };
        if self.session.node(from).is_none() {
            return Vec::new();
        }
        self.score_pick(from, 1, x, y, 0)
    }

    pub(in crate::driver) fn flush_coalesced_move(&mut self) -> Vec<Frame> {
        let Some((from, payload)) = self.pointer.coalesced_move.take() else {
            return Vec::new();
        };
        if self.session.node(from).is_none() {
            return Vec::new();
        }
        self.emit(from, EventKind::PointerMove, payload)
    }

    /// The props of a node declaring `track` (03 §3.4), read once per
    /// gesture: they do not change under a hand, and the role sniffing this
    /// replaced paid for four atom lookups a frame.
    pub(in crate::driver) fn track_of(&self, from: NodeIx) -> Option<Track> {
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
    pub(in crate::driver) fn track_above(&self, from: NodeIx) -> Option<Track> {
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
    pub(in crate::driver) fn track_value_of(&self, t: &Track) -> TrackValue {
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
    pub(in crate::driver) fn track_parts(&self, t: &Track) -> TrackParts {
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
    pub(in crate::driver) fn track_geom(&self, t: &Track, parts: &TrackParts) -> Option<TrackGeom> {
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
    pub(in crate::driver) fn track_value_at(t: &Track, g: &TrackGeom, p: f32, grab: f32) -> i64 {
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
    pub(in crate::driver) fn track_centre(t: &Track, g: &TrackGeom, v: i64) -> f32 {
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
    pub(in crate::driver) fn place_tracks(&mut self) {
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
    pub(in crate::driver) fn place_part(&mut self, ix: NodeIx, t: &Track, g: &TrackGeom, a: f32, b: f32) {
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
    pub(in crate::driver) fn track_press(&mut self, ix: NodeIx, x: f32, y: f32) -> bool {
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
    pub(in crate::driver) fn track_move(&mut self, x: f32, y: f32) -> Option<Vec<Frame>> {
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
    pub(in crate::driver) fn track_release(&mut self) -> Vec<Frame> {
        let Some(d) = self.track.as_mut() else { return Vec::new() };
        if !d.holding {
            return Vec::new();
        }
        d.holding = false;
        self.flush_track_change(true)
    }

    /// The gesture did not happen: put the value back to the tree's, and
    /// say so only if that is not what was last sent.
    pub(in crate::driver) fn track_cancel(&mut self) -> Vec<Frame> {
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
    pub(in crate::driver) fn track_put(d: &mut TrackDrag, at: i64) {
        match (d.handle, d.value.hi) {
            (Handle::Lo, Some(hi)) => d.value.lo = at.min(hi),
            (Handle::Hi, Some(_)) => d.value.hi = Some(at.max(d.value.lo)),
            (_, None) => d.value.lo = at,
        }
    }

    /// Write the live value into the node's `track_value`, so the
    /// accessibility tree and the thumb under the hand are one number
    /// rather than two that agree once a round trip (03 §3.4).
    pub(in crate::driver) fn publish_track(&mut self) {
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
    pub(in crate::driver) fn flush_track_change(&mut self, force: bool) -> Vec<Frame> {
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
    pub(in crate::driver) fn track_key(&mut self, key: &str, _modifiers: u32) -> Option<Vec<Frame>> {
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

    pub(in crate::driver) fn pointer_down(&mut self, button: u8) -> Vec<Frame> {
        self.ensure_layout();
        let (x, y) = (self.pointer.x, self.pointer.y);
        let Some(ix) = self.hit_now(x, y) else {
            return Vec::new();
        };
        // 03 §1: whatever else this press turns out to be, it is a press
        // somewhere — and somewhere is outside every open panel but the one
        // it landed in. A scrollbar is outside a menu too, so this comes
        // before the strip below rather than after it.
        let dismissed = self.dismiss_overlays(ix);
        // Spec 03 §2: the scrollbar strip belongs to the client. A press on
        // the thumb takes hold of it; a press on the track pages.
        if button == 0 {
            if let Some(scroller) = self.scroller_strip_at(ix, x) {
                let rect = self.layout.rect(scroller).unwrap_or_default();
                if let Some(thumb) = scrollbar_thumb(&self.session, &self.layout, scroller, rect) {
                    let mut out = dismissed;
                    if y >= thumb.y && y <= thumb.y + thumb.h {
                        self.pointer.dragging_thumb = Some((scroller, y - thumb.y));
                    } else {
                        let page = if y < thumb.y { -rect.h } else { rect.h };
                        out.extend(self.scroll_by(scroller, 0.0, page));
                    }
                    return out;
                }
            }
        }
        // 03 §1.4, protocol 10: a press on the selected note of a score that
        // edits itself is that score's, and nothing about it is reported.
        if button == 0 {
            self.score_remember_press(ix, x, y);
            if let Some(taken) = self.score_press(ix, x, y) {
                let mut out = dismissed;
                out.extend(taken);
                return out;
            }
        }
        self.pointer.pressed_on = Some(ix);
        // 03 §3.4: a track is the more specific claim on a press, so a
        // slider on a draggable card is moved by its handle and the card by
        // its margin.
        let on_track = self.track_press(ix, x, y);
        // 06 §6.1: a press whose path reaches a `drag` node *arms* the
        // gesture, and nothing more. Nothing is emitted and the server is told
        // nothing — an arming press that turns out to be a click must be
        // indistinguishable from one that never armed. A handle skips the
        // slop and grabs here.
        self.pointer.drag = (!on_track)
            .then(|| {
                self.drag_source(ix).map(|(src, key)| {
                    let source_owner = self.session.node(src).map_or(0, |n| n.owner);
                    Drag { source_owner, source: key, from: (self.pointer.x, self.pointer.y), grabbed: false, sent: None }
                })
            })
            .flatten();
        trace(|| format!("press on node {:?}, moves go to {:?}", self.session.node(ix).map(|n| n.id), self.target(ix, EventKind::PointerMove).and_then(|(t, _)| self.session.node(t)).map(|n| n.id)));
        // A new drag starts owing nothing, whatever the last one left.
        self.pointer.move_in_flight = None;
        // Focus moves to the nearest editable node on the path, else to the
        // nearest one that handles keys — 03 §3: a grid or a canvas is
        // typed into after a click, not after finding it with `Tab`.
        // Nowhere, if the path has neither; a pointer never shows the ring.
        let editable = self.ancestor_where(ix, |k| matches!(k, NodeKind::Input | NodeKind::TextArea));
        let takes_keys = editable.or_else(|| self.ancestor_keyed(ix));
        let mut out = dismissed;
        out.extend(self.set_focus(takes_keys, false));
        // A press on a track is one deliberate event, so it goes now rather
        // than waiting on the brake -- which is there for the stream of
        // moves that follows, not for this.
        if on_track {
            out.extend(self.flush_track_change(true));
        }
        if let Some(e) = editable {
            let at = self.byte_at_pointer(e, x, y);
            trace(|| {
                format!(
                    "click in field {:?} at ({x:.1},{y:.1}) rect={:?} text={:?} preedit={:?} -> byte {at:?}",
                    self.session.node(e).map(|n| n.id),
                    self.layout.rect(e),
                    self.session.text_of(e),
                    self.preedit
                )
            });
            if let Some(at) = at {
                if let Some(edit) = self.edit_mut(e) {
                    edit.place(at, false);
                }
                self.show_edit(e);
            }
        }
        let payload = self.button_payload(ix, EventKind::PointerDown, x, y, button);
        out.extend(self.emit(ix, EventKind::PointerDown, payload));
        out.extend(self.score_pick(ix, 0, x, y, button));
        out
    }

    pub(in crate::driver) fn pointer_up(&mut self, button: u8) -> Vec<Frame> {
        if button == 0 && self.pointer.dragging_thumb.take().is_some() {
            return Vec::new();
        }
        // The end of a score's own drag: where the hand let go is the last
        // place the note goes, and the lift is not reported either.
        if button == 0 && self.pointer.score_drag.is_some() {
            self.apply_score_drag();
            self.pointer.score_drag = None;
            self.redraw = true;
            return Vec::new();
        }
        // 06 §2: a gesture that became a drag reports no `pointer_up` and no
        // `click` — the lift *is* the drop. Without this, putting a card down
        // also activates it.
        if self.pointer.drag.is_some_and(|d| d.grabbed) {
            self.pointer.pressed_on = None;
            return self.finish_drag(false);
        }
        self.pointer.drag = None;
        let mut out = self.track_release();
        out.extend(self.flush_coalesced_move());
        out.extend(self.flush_score_move());
        self.ensure_layout();
        let (x, y) = (self.pointer.x, self.pointer.y);
        let hit = self.hit_now(x, y);
        let pressed = self.pointer.pressed_on.take();
        if let Some(ix) = hit {
            let payload = self.button_payload(ix, EventKind::PointerUp, x, y, button);
            out.extend(self.emit(ix, EventKind::PointerUp, payload));
            // A click is a press and a release that resolve to the same handler.
            if let Some(pressed) = pressed {
                let same = self.target(pressed, EventKind::Click).map(|t| t.0) == self.target(ix, EventKind::Click).map(|t| t.0);
                if same {
                    let kind = if button == 1 { EventKind::ContextMenu } else { EventKind::Click };
                    let p = self.point_payload(ix, kind, x, y);
                    out.extend(self.emit(ix, kind, p));
                    if matches!(kind, EventKind::Click) {
                        // 06 §2: a second click on the same handler inside
                        // the window, reported **as well as** that click and
                        // never instead of it. Taken rather than read, so a
                        // third click starts a new pair: three clicks are not
                        // two double-clicks.
                        let target = self.target(ix, EventKind::Click).map(|t| t.0);
                        let now = self.now;
                        let doubled = self.pointer.last_click.take().is_some_and(|(n, t)| Some(n) == target && now.duration_since(t) <= DOUBLE_CLICK);
                        if doubled {
                            let p = self.point_payload(ix, EventKind::DoubleClick, x, y);
                            out.extend(self.emit(ix, EventKind::DoubleClick, p));
                        } else if let Some(t) = target {
                            self.pointer.last_click = Some((t, now));
                        }
                    }
                    if matches!(kind, EventKind::Click) {
                        // Before the two offers, and in place of them while
                        // the sheet is up: nothing on it carries `pick` or
                        // `nfc`, and there is no session for either to
                        // belong to yet.
                        if !self.consent_click(ix) {
                            self.offer_files(ix);
                            self.offer_scan(ix);
                            self.offer_open(ix);
                        }
                    }
                }
            }
        }
        // Capture: the press target hears `pointer_up` even if the release
        // is off it, so a slider drag can end off the track.
        if let Some(pressed) = pressed {
            let already = hit.and_then(|ix| self.target(ix, EventKind::PointerUp).map(|t| t.0));
            let captured = self.target(pressed, EventKind::PointerUp).map(|t| t.0);
            if captured.is_some() && captured != already {
                let payload = self.button_payload(pressed, EventKind::PointerUp, x, y, button);
                out.extend(self.emit(pressed, EventKind::PointerUp, payload));
            }
            // 06 §1.5: the release goes to the score that was pressed,
            // wherever the hand now is, as `pointer_up` does.
            out.extend(self.score_pick(pressed, 2, x, y, button));
        }
        out
    }
}
