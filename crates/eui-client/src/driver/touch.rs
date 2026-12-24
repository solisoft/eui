use super::*;

impl Driver {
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
    pub(in crate::driver) fn touch_down(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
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
    pub(in crate::driver) fn touch_move(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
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
    pub(in crate::driver) fn touch_up(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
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
    pub(in crate::driver) fn touch_cancel(&mut self, id: u64) -> Vec<Frame> {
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
    pub(in crate::driver) fn cancel_press(&mut self) -> Vec<Frame> {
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
    pub(in crate::driver) fn fling(&mut self, speed: (f32, f32)) -> Vec<Frame> {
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

    /// Move focus to `new`, blurring (and committing) the old node. `visible`
    /// says whether the ring is drawn: keyboard and server yes, pointer no.
    pub(in crate::driver) fn set_focus(&mut self, new: Option<NodeIx>, visible: bool) -> Vec<Frame> {
        let mut out = Vec::new();
        let moved = new != self.focused;
        // 06 §2: a score's edits are reported when focus leaves it.
        if moved && !self.score_edits.is_empty() {
            out.extend(self.flush_score_edits());
        }
        if moved {
            if let Some(old) = self.focused.take() {
                self.preedit.clear();
                if let Some(edit) = self.session.node(old).and_then(|n| self.edits.get_mut(&n.id)) {
                    edit.history = EditHistory::default();
                }
                self.show_edit(old);
                out.extend(self.commit_edit(old));
                out.extend(self.emit(old, EventKind::Blur, Value::Null));
            }
            if let Some(n) = new {
                self.focused = Some(n);
                out.extend(self.emit(n, EventKind::Focus, Value::Null));
            }
        }
        // Whatever took focus is brought into view, however it took it: the
        // `Tab` that walked past the fold and the tap that raised a phone's
        // keyboard are the same problem, and a node already on the screen
        // scrolls nothing.
        if moved {
            if let Some(n) = new {
                out.extend(self.reveal(n));
            }
        }
        if self.focus_visible != (visible && new.is_some()) || new != self.focused {
            self.redraw = true;
        }
        self.focus_visible = visible && new.is_some();
        out
    }

    /// Spec 03 §3: editable nodes and nodes with their own `click` handler,
    /// in document order, skipping what is not laid out.
    pub(in crate::driver) fn focus_order(&self) -> Vec<NodeIx> {
        let mut order = Vec::new();
        let Some(root) = self.session.root() else {
            return order;
        };
        // A modal owns the keyboard while it is up. Tab used to walk the whole
        // tree from the root, so it left an open dialog and wandered the page
        // behind it — and a server cannot fix that, because it does not own
        // Tab. The innermost laid-out node carrying `modal` becomes the root
        // of the walk instead, which nests: a dialog opened over a dialog
        // traps inside the second.
        let mut stack = vec![self.modal_root().unwrap_or(root)];
        while let Some(ix) = stack.pop() {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            // 03 §3: what can be typed into can be reached with `Tab` — a
            // field, something clickable, and anything that asked for keys.
            // A pattern editor that only the mouse can focus is not one.
            let focusable = matches!(node.kind, NodeKind::Input | NodeKind::TextArea)
                || node.handler(EventKind::Click).is_some()
                || node.handler(EventKind::KeyDown).is_some()
                || node.handler(EventKind::KeyUp).is_some()
                || node.handler(EventKind::FilePick).is_some()
                || node.handler(EventKind::FileSave).is_some()
                // 03 §3.5: an address is a stop. A link the pointer can
                // follow and the keyboard cannot is not a link, and by
                // 03 §6's ceiling rule it would put the assistive action
                // out of reach too.
                || self.session.atom_id("open").is_some_and(|a| node.prop(a).is_some_and(|v| matches!(v, Value::Str(_))))
                // 03 §3: a thing that can be moved can be reached without a
                // pointer. Without this a draggable row with no `click` is
                // unreachable by keyboard — and by 03 §6's ceiling rule, that
                // would forbid the assistive action too.
                || self.session.atoms().drag.is_some_and(|a| node.prop(a).is_some_and(|v| !matches!(v, Value::Bool(false))))
                // 03 §3.4: a track's handle is the stop, not the track. A
                // range then has two, and the arrows always mean the one the
                // ring is on -- no modifier, and no "the handle moved last".
                || self.session.atoms().track_part.is_some_and(|a| node.prop(a).is_some_and(|v| matches!(v, Value::Str(s) if s == "thumb")));
            if focusable && self.layout.rect(ix).is_some() && !self.layout.is_virtual(ix) {
                order.push(ix);
            }
            stack.extend(self.session.children(ix).iter().rev());
        }
        order
    }

    /// The innermost laid-out node declaring itself modal, if any. Preorder,
    /// so a modal inside a modal comes later and wins.
    pub(in crate::driver) fn modal_root(&self) -> Option<NodeIx> {
        let atom = self.session.atom_id("modal")?;
        let root = self.session.root()?;
        let mut found = None;
        for ix in self.session.preorder(root) {
            if self.layout.rect(ix).is_some() && !self.layout.is_virtual(ix) && self.session.node(ix).and_then(|n| n.prop(atom)) == Some(&Value::Bool(true)) {
                found = Some(ix);
            }
        }
        found
    }

    /// The first laid-out node asking to be focused when it appears. A dialog
    /// that opens with focus still behind it has nothing for `Escape` to fire
    /// from, and nothing for the trap above to hold.
    pub(in crate::driver) fn autofocus_target(&self) -> Option<NodeIx> {
        let atom = self.session.atom_id("autofocus")?;
        let from = self.modal_root().or_else(|| self.session.root())?;
        self.session.preorder(from).find(|ix| self.layout.rect(*ix).is_some() && !self.layout.is_virtual(*ix) && self.session.node(*ix).and_then(|n| n.prop(atom)) == Some(&Value::Bool(true)))
    }

    /// Put focus where a newly-arrived surface asked for it.
    ///
    /// Only when focus is not already where it belongs, so a batch that
    /// arrives while someone is tabbing through an open dialog does not yank
    /// them back to its first field. A modal claims focus whenever focus is
    /// outside it; a page with no modal claims it only when nothing has it.
    pub(in crate::driver) fn take_autofocus(&mut self) -> Vec<Frame> {
        if self.session.atom_id("autofocus").is_none() {
            return Vec::new();
        }
        self.ensure_layout();
        let Some(target) = self.autofocus_target() else {
            return Vec::new();
        };
        let settled = match self.modal_root() {
            Some(m) => self.focused.is_some_and(|f| self.session.preorder(m).any(|x| x == f)),
            None => self.focused.is_some(),
        };
        if settled {
            return Vec::new();
        }
        self.set_focus(Some(target), true)
    }

    /// `Tab` / `Shift+Tab`: the next or previous focusable node, wrapping.
    pub(in crate::driver) fn move_focus(&mut self, backwards: bool) -> Vec<Frame> {
        self.ensure_layout();
        let order = self.focus_order();
        if order.is_empty() {
            return self.set_focus(None, false);
        }
        let at = self.focused.and_then(|f| order.iter().position(|&o| o == f));
        let next = match (at, backwards) {
            (None, false) => 0,
            (None, true) => order.len().saturating_sub(1),
            (Some(i), false) => (i.saturating_add(1)) % order.len(),
            (Some(i), true) => i.checked_sub(1).unwrap_or(order.len().saturating_sub(1)),
        };
        let target = order.get(next).copied();
        self.set_focus(target, true)
    }

    /// `Enter` / `Space` on a focused activatable node: a click at its centre.
    pub(in crate::driver) fn activate(&mut self, f: NodeIx) -> Vec<Frame> {
        let r = self.layout.rect(f).unwrap_or_default();
        let p = Value::List(vec![Value::Float(f64::from(r.w / 2.0)), Value::Float(f64::from(r.h / 2.0))]);
        let out = self.emit(f, EventKind::Click, p);
        // The consent sheet is answerable from the keyboard, like anything
        // else with a click handler: it is the one page a person may reach
        // before they have decided to trust the application at all.
        self.consent_click(f);
        self.offer_files(f);
        self.offer_scan(f);
        self.offer_open(f);
        out
    }

    pub(in crate::driver) fn ancestor_where(&self, from: NodeIx, pred: impl Fn(NodeKind) -> bool) -> Option<NodeIx> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if pred(node.kind) {
                return Some(ix);
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// Spec 03 §1: a press outside an open overlay dismisses it.
    ///
    /// The client owns the hand, so the client owns this. Nothing new is
    /// invented on the wire: an overlay that carries a `blur` handler hears
    /// `blur`, which already means "this stopped being the thing being
    /// used", and one that carries none hears nothing at all. So an
    /// application opts in per panel and says for itself what closing means
    /// — no application can get it wrong by forgetting, and none is closed
    /// behind its back.
    ///
    /// **Outside is outside the overlay's parent**, not outside the overlay.
    /// A panel and the control that raised it are siblings under one box —
    /// that is what `stack` plus an absolute overlay is — and a press on the
    /// control is a press on the widget, not outside it. Were it the overlay
    /// alone, a select would shut on the press and its own click would open
    /// it again, and no select could ever be closed by clicking it.
    pub(in crate::driver) fn dismiss_overlays(&mut self, pressed: NodeIx) -> Vec<Frame> {
        let Some(root) = self.session.root() else {
            return Vec::new();
        };
        let mut shut = Vec::new();
        for ix in self.session.preorder(root) {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            if node.kind != NodeKind::Overlay || node.handler(EventKind::Blur).is_none() {
                continue;
            }
            // An overlay the layout never placed is not on the screen, so
            // there is nothing a press can be outside of.
            if self.layout.rect(ix).is_none() || self.layout.is_virtual(ix) {
                continue;
            }
            let widget = if node.parent == ix { ix } else { node.parent };
            if !self.under(widget, pressed) {
                shut.push(ix);
            }
        }
        let mut out = Vec::new();
        for ix in shut {
            out.extend(self.emit(ix, EventKind::Blur, Value::Null));
        }
        out
    }

    /// Whether `ix` is `top` or stands somewhere under it.
    pub(in crate::driver) fn under(&self, top: NodeIx, ix: NodeIx) -> bool {
        let mut cur = Some(ix);
        while let Some(at) = cur {
            if at == top {
                return true;
            }
            let Some(node) = self.session.node(at) else {
                return false;
            };
            cur = if node.parent.is_some() && node.parent != at { Some(node.parent) } else { None };
        }
        false
    }

    /// The nearest node on the path — itself first — that asked for keys.
    pub(in crate::driver) fn ancestor_keyed(&self, from: NodeIx) -> Option<NodeIx> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if node.handler(EventKind::KeyDown).is_some() || node.handler(EventKind::KeyUp).is_some() {
                return Some(ix);
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// What a key means on the way to `f`, per 03 §3.1. One walk, because the
    /// two questions it answers are one question asked at one node: does
    /// anybody hear this key, and does the client's own meaning still stand.
    ///
    /// They used to be two predicates over two different nodes — `wants_key`
    /// walked the path, `claims_key` looked only at `f` — and a node could
    /// therefore be sent a key whose meaning it had not taken, or take a
    /// meaning at a node that was never sent it.
    pub(in crate::driver) fn key_claim(&self, f: NodeIx, key: &str) -> Claim {
        let Some(target) = self.ancestor_keyed(f) else {
            return Claim::Ignored;
        };
        let named = self.session.atom_id("keys").and_then(|atom| self.session.node(target).and_then(|n| n.prop(atom)).cloned());
        match named {
            // It said what it wants, so it hears that and nothing else — and
            // what it named is its to mean, however far up the path it is.
            // That is what lets a combobox claim `Enter` on behalf of the
            // field inside it.
            Some(Value::List(want)) => {
                if want.iter().any(|k| matches!(k, Value::Str(s) if s == key)) {
                    Claim::Claimed
                } else {
                    Claim::Ignored
                }
            }
            // It named nothing, so it hears everything — but the old
            // all-or-nothing meaning is kept narrow, to the node itself. A
            // dialog carrying a bare `key_down` used to swallow `Enter` from
            // every button inside it.
            //
            // And nothing typed into a field below it (03 §3.1, protocol
            // 9): a page's shortcuts sit on its root, and a `Backspace` at
            // the start of a title is not "delete the selected note". A
            // widget wrapped around a field names what it wants.
            _ => {
                if target == f {
                    Claim::Claimed
                } else if self.is_editable(f) {
                    Claim::Ignored
                } else {
                    Claim::Reported
                }
            }
        }
    }

    /// Hit node under the pointer, without requiring it to be a scroller.
    pub(in crate::driver) fn hit_under_pointer(&mut self) -> Option<NodeIx> {
        let settled = self.pointer.over.filter(|o| self.session.node(*o).is_some());
        match settled {
            Some(o) if !self.layout_valid => Some(o),
            _ => {
                self.ensure_layout();
                self.hit_now(self.pointer.x, self.pointer.y)
            }
        }
    }

    /// Whether `ix` can still move in the direction `(dx, dy)`. A zero delta
    /// means "overflows at all". A nested list that cannot move must not eat
    /// the wheel: the page underneath should.
    pub(in crate::driver) fn scroller_accepts(&self, ix: NodeIx, dx: f32, dy: f32) -> bool {
        let Some(content) = self.layout.content_size(ix) else {
            return false;
        };
        let Some(view) = self.layout.rect(ix) else {
            return false;
        };
        let max_x = (content.w - view.w).max(0.0);
        let max_y = (content.h - view.h).max(0.0);
        let (sx, sy) = self.session.node(ix).map(|n| n.scroll).unwrap_or((0, 0));
        if dx == 0.0 && dy == 0.0 {
            return max_x > 0.5 || max_y > 0.5;
        }
        (dx < 0.0 && sx > 0) || (dx > 0.0 && (sx as f32) + 0.5 < max_x) || (dy < 0.0 && sy > 0) || (dy > 0.0 && (sy as f32) + 0.5 < max_y)
    }

    /// Nearest `scroll`/`list` ancestor of `from` that [`Self::scroller_accepts`].
    pub(in crate::driver) fn scroller_from(&self, from: NodeIx, dx: f32, dy: f32) -> Option<NodeIx> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let Some(node) = self.session.node(ix) else {
                break;
            };
            if matches!(node.kind, NodeKind::Scroll | NodeKind::List) && self.scroller_accepts(ix, dx, dy) {
                return Some(ix);
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// Spec 03 §3: the scroller under the pointer that can still move in
    /// `(dx, dy)`, else its ancestor that can. A nested list that fits its
    /// rows must not swallow the page's wheel.
    pub(in crate::driver) fn scroller_under_pointer_for(&mut self, dx: f32, dy: f32) -> Option<NodeIx> {
        let hit = self.hit_under_pointer()?;
        self.ensure_layout();
        self.scroller_from(hit, dx, dy)
    }

    /// The scroller whose scrollbar strip the pointer is in, if the hit node
    /// is inside a scroller that overflows and `x` lies in its right strip.
    pub(in crate::driver) fn scroller_strip_at(&self, hit: NodeIx, x: f32) -> Option<NodeIx> {
        let scroller = self.ancestor_where(hit, |k| matches!(k, NodeKind::Scroll | NodeKind::List))?;
        let rect = self.layout.rect(scroller)?;
        let content = self.layout.content_size(scroller)?;
        (content.h > rect.h + 0.5 && x >= rect.x + rect.w - SCROLLBAR_WIDTH).then_some(scroller)
    }

    /// Move the thumb so the pointer keeps its grip on it.
    pub(in crate::driver) fn drag_thumb(&mut self, scroller: NodeIx, grip: f32, y: f32) -> Vec<Frame> {
        let rect = self.layout.rect(scroller).unwrap_or_default();
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let track = (rect.h - 4.0).max(1.0);
        let len = (track * rect.h / content.h.max(1.0)).max(24.0).min(track);
        let travel = (track - len).max(1.0);
        let max = (content.h - rect.h).max(0.0);
        let target = ((y - grip - rect.y - 2.0) / travel * max).clamp(0.0, max);
        let sy = self.session.node(scroller).map_or(0, |n| n.scroll.1);
        self.scroll_by(scroller, 0.0, target - sy as f32)
    }

    /// Scroll `scroller` by a delta at once, clamped; reports the offset.
    pub(in crate::driver) fn scroll_by(&mut self, scroller: NodeIx, dx: f32, dy: f32) -> Vec<Frame> {
        self.scroll_anim = None;
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let max_x = (content.w - view.w).max(0.0) as i64;
        let max_y = (content.h - view.h).max(0.0) as i64;
        let (sx, sy) = (sx.clamp(0, max_x), sy.clamp(0, max_y));
        let nx = (sx + dx.round() as i64).clamp(0, max_x);
        let ny = (sy + dy.round() as i64).clamp(0, max_y);
        if (nx, ny) == (sx, sy) {
            return Vec::new();
        }
        self.session.set_scroll(scroller, nx, ny);
        self.invalidate_scroll();
        self.scroll_touched = Some(Instant::now());
        self.scrolled = Some((scroller, Instant::now()));
        self.emit(scroller, EventKind::Scroll, Value::List(vec![Value::Int(nx), Value::Int(ny)]))
    }

    /// A soft keyboard came up, went away, or changed size ([`Input::Covered`]).
    ///
    /// The field that has focus is the one the keyboard was raised for, so
    /// it is the one it lands on: revealed again here, because the covering
    /// arrives *after* the focus that caused it and the reveal done then
    /// was measured against a window with nothing over it.
    pub(in crate::driver) fn set_covered(&mut self, px: f32) -> Vec<Frame> {
        let px = if px.is_finite() { px.clamp(0.0, self.window_h) } else { 0.0 };
        if (self.covered - px).abs() < 0.5 {
            return Vec::new();
        }
        trace(|| format!("{px:.0} px of the window's bottom are covered"));
        self.covered = px;
        self.size = Size::new(self.size.w, (self.window_h - px).max(0.0));
        self.invalidate();
        match self.focused {
            Some(f) => self.reveal(f),
            None => Vec::new(),
        }
    }

    /// Bring `ix` where it can be seen: every `scroll` or `list` between it
    /// and the root moves just far enough, and no further, to put the node's
    /// rectangle inside what that scroller actually shows.
    ///
    /// *Actually shows* is the scroller's own rectangle with whatever a soft
    /// keyboard is over taken off the bottom ([`Input::Covered`]). A phone
    /// raises the keyboard **because** a field took focus, which means the
    /// field it was raised for is the one it lands on top of; without this,
    /// the typing lands somewhere the person cannot see.
    ///
    /// Innermost scroller first, and the node's rectangle is read again
    /// after each one: scrolling a pane moves what is inside the pane, and
    /// the next scroller out has to be told where the node ended up.
    ///
    /// Moved at once rather than eased. A scroll in flight is a scroll that
    /// has not happened yet, and the keystroke after this one must not have
    /// to race it to decide what is on the screen.
    pub(in crate::driver) fn reveal(&mut self, ix: NodeIx) -> Vec<Frame> {
        self.ensure_layout();
        let mut out = Vec::new();
        // `size` is already the window less whatever covers it, so the page
        // ends where the keyboard begins and a scroller's own rectangle is
        // the whole of the question.
        let mut cur = self.session.node(ix).and_then(|n| n.parent.is_some().then_some(n.parent));
        while let Some(s) = cur {
            let Some(node) = self.session.node(s) else { break };
            let up = node.parent.is_some().then_some(node.parent);
            if matches!(node.kind, NodeKind::Scroll | NodeKind::List) {
                if let (Some(r), Some(v)) = (self.layout.rect(ix), self.layout.rect(s)) {
                    let (top, bottom) = (v.y, (v.y + v.h).min(self.size.h));
                    // Never so far that the top of the node leaves to bring
                    // its bottom in: a field taller than what is left of the
                    // window is read from its first line, not its last.
                    let dy = if r.y < top {
                        r.y - top - REVEAL_MARGIN
                    } else if r.y + r.h > bottom {
                        (r.y + r.h - bottom + REVEAL_MARGIN).min((r.y - top).max(0.0))
                    } else {
                        0.0
                    };
                    let (left, right) = (v.x, v.x + v.w);
                    let dx = if r.x < left {
                        r.x - left
                    } else if r.x + r.w > right {
                        (r.x + r.w - right).min((r.x - left).max(0.0))
                    } else {
                        0.0
                    };
                    if dx != 0.0 || dy != 0.0 {
                        out.extend(self.scroll_by(s, dx, dy));
                        self.ensure_layout();
                    }
                }
            }
            cur = up;
        }
        out
    }

    /// Spec 03 §3: `ArrowUp`/`ArrowDown` land on the previous/next row of a
    /// list (a 40 px step where there are no rows), `PageUp`/`PageDown` move
    /// a viewport, `Home`/`End` the whole way — on the scroller under the
    /// pointer, else the focused node's, else the page's first. `None` when
    /// there is nothing to scroll.
    pub(in crate::driver) fn scroll_key(&mut self, key: &str) -> Option<Vec<Frame>> {
        let dy = match key {
            "ArrowDown" | "PageDown" | "End" => 1.0,
            "ArrowUp" | "PageUp" | "Home" => -1.0,
            _ => return None,
        };
        self.ensure_layout();
        let scroller = self.scroller_under_pointer_for(0.0, dy).or_else(|| self.focused.and_then(|f| self.scroller_from(f, 0.0, dy))).or_else(|| {
            let root = self.session.root()?;
            self.session.preorder(root).find(|ix| self.session.node(*ix).is_some_and(|n| matches!(n.kind, NodeKind::Scroll | NodeKind::List)) && self.scroller_accepts(*ix, 0.0, dy))
        })?;
        let view = self.layout.rect(scroller)?;
        let content = self.layout.content_size(scroller)?;
        let max_y = (content.h - view.h).max(0.0);
        let here = (self.session.node(scroller).map_or(0, |n| n.scroll.1) as f32).clamp(0.0, max_y);
        // Presses chain onto a scroll in flight, as wheel notches do.
        let base = self.scroll_anim.filter(|a| a.node == scroller).map_or(here, |a| a.to.1);
        // Rows to land on: a virtualised list's own, else the scroller's
        // laid-out children — but only where there are rows to speak of. A
        // page whose content is a single column has exactly one "row top",
        // at 0, and an `ArrowUp` that honoured it would be `Home`: that is
        // not a row above, it is the beginning of the document.
        let mut tops: Vec<f32> = match self.layout.row_tops(scroller) {
            Some(t) => t.to_vec(),
            None => self.session.children(scroller).iter().filter_map(|c| self.layout.rect(*c)).map(|r| r.y - view.y + here).collect(),
        };
        if tops.len() < 2 {
            tops.clear();
        }
        // And a row is only the next one if it is one press away: an arrow
        // never travels further than `PageUp` would, so a row beyond a
        // viewport — a card three screens tall — is the plain step instead.
        let near = |t: f32| (t - base).abs() <= view.h;
        let target = match key {
            "ArrowDown" => tops.iter().copied().find(|t| *t > base + 0.5).filter(|t| near(*t)).unwrap_or(base + 40.0),
            "ArrowUp" => tops.iter().rev().copied().find(|t| *t < base - 0.5).filter(|t| near(*t)).unwrap_or(base - 40.0),
            "PageDown" => base + view.h,
            "PageUp" => base - view.h,
            "Home" => 0.0,
            "End" => max_y,
            _ => return None,
        };
        Some(self.ease_to(scroller, target.clamp(0.0, max_y)))
    }

    /// Ease `scroller` to a vertical offset over `motion.slow`, in and out,
    /// from wherever a scroll in flight has got to: a key press reads as
    /// the view settling on the row, not snapping to it.
    pub(in crate::driver) fn ease_to(&mut self, scroller: NodeIx, target_y: f32) -> Vec<Frame> {
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let (max_x, max_y) = ((content.w - view.w).max(0.0), (content.h - view.h).max(0.0));
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let here = ((sx as f32).clamp(0.0, max_x), (sy as f32).clamp(0.0, max_y));
        let in_flight = self.scroll_anim.filter(|a| a.node == scroller);
        let from = in_flight.map_or(here, |a| a.at(self.now));
        let to = (from.0, target_y.clamp(0.0, max_y));
        if (to.1 - from.1).abs() < 0.5 {
            return Vec::new();
        }
        // From rest, the view departs and arrives gently over motion.slow.
        // A press that lands while the view is already moving — a key held
        // down — must not start it over from rest each time: it keeps the
        // momentum, easing out to the new row over motion.base like a wheel
        // notch, so a burst of presses reads as one continuous glide.
        let (smooth, ms) = if in_flight.is_some() { (false, self.resolved.motion.get(1).copied().unwrap_or(180)) } else { (true, self.resolved.motion.get(2).copied().unwrap_or(320)) };
        let gpu = self.glide_on_gpu(scroller, from, to);
        self.scroll_anim = Some(ScrollAnim { smooth, node: scroller, from, to, start: self.now, duration: Duration::from_millis(u64::from(ms)), gpu, armed: false });
        self.next_due = Some(self.now);
        self.redraw = true;
        Vec::new()
    }

    /// Whether the page has claimed this key at the focused node.
    ///
    /// The window keeps a handful of chords for itself, and one of them —
    /// `Alt+←`, going back — is a key an application may mean something
    /// by: a terminal walks its tabs with it, an editor its history. 03
    /// §3.1 already decides who wins, and this is how the window can ask
    /// before it takes one: a page that claimed the key gets it, a page
    /// that did not leaves the chord to the shell around it.
    pub fn claims(&self, key: &str) -> bool {
        self.focused.is_some_and(|f| self.key_claim(f, key) == Claim::Claimed)
    }

    /// The pointer's shape over what it is on: the nearest ancestor's
    /// `cursor` style if any names one, else a text beam over an editable
    /// node, else a hand over anything with a `click` handler, else the
    /// arrow — and always the arrow on a scrollbar.
    pub fn cursor(&self) -> Cursor {
        // A hover that has not been settled yet knows nothing about what the
        // pointer is over: its index may name a node the last batch
        // released. `Default` would be an answer, and the wrong one — the
        // window would draw the arrow for exactly the frame between a batch
        // and the paint after it, so a beam over a field flickered on every
        // update of a page that updates. The honest answer is the last one
        // worked out, because the pointer has not moved since.
        if self.pointer.hover_pending {
            return self.last_cursor;
        }
        if self.pointer.dragging_thumb.is_some() || self.pointer.over_scrollbar.is_some() {
            return Cursor::Default;
        }
        // 03 §3: while a drag is live the shape is `grabbing`, over
        // everything — the hand is holding something wherever it happens to
        // be, and what it is over says nothing about that.
        if self.pointer.drag.is_some_and(|d| d.grabbed) {
            return Cursor::Grabbing;
        }
        let Some(over) = self.pointer.over else {
            return Cursor::Default;
        };
        let mut cur = Some(over);
        let mut first = true;
        while let Some(ix) = cur {
            let Some(node) = self.session.node(ix) else {
                // Unreachable: the hover is re-anchored by name on every
                // batch, so what it holds is a live index or nothing at all.
                // If this ever prints, something releases nodes without going
                // through `apply`, `apply_region` or `start_over` — and the
                // arrow it answers below is the flicker this is here to name.
                trace(|| format!("cursor: node {ix:?} under the pointer is a freed slot"));
                break;
            };
            let styled = self.session.style_of(ix).cursor;
            if styled != Cursor::Default {
                return styled;
            }
            if first && self.is_editable(ix) {
                return Cursor::Text;
            }
            // 03 §3: `grab` over a thing that can be picked up, ahead of the
            // hand a `click` would draw — a draggable row is usually both, and
            // what the pointer is about to do to it is pick it up.
            if self.session.atoms().drag.is_some_and(|a| node.prop(a).is_some_and(|v| !matches!(v, Value::Bool(false)))) {
                return Cursor::Grab;
            }
            if node.handler(EventKind::Click).is_some() {
                return Cursor::Pointer;
            }
            first = false;
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        Cursor::Default
    }

    /// The viewer's palette mode changed — from the window, or from a local
    /// handler's `theme` statement: styles re-resolve, everything relays
    /// out, and the server learns the new viewport.
    pub(in crate::driver) fn set_mode(&mut self, mode: ThemeMode) -> Vec<Frame> {
        if self.viewer.mode == mode {
            return Vec::new();
        }
        self.viewer.mode = mode;
        self.resolve_theme();
        self.layout.invalidate_all();
        self.paint_cache.clear();
        self.invalidate();
        vec![Frame::Viewport(self.viewport())]
    }

    /// Spec 05 §5: the viewer's desktop palette, followed. `mode` is the
    /// palette's own light/dark, which the viewer takes; `colors` its values
    /// by role, applied in that mode — the other mode is the theme's own,
    /// so the application's light/dark switch still does something. Both
    /// empty means the desktop has none and the theme's colours return.
    pub fn set_desktop_theme(&mut self, mode: Option<ThemeMode>, colors: Vec<(eui_theme::Role, u32)>) -> Vec<Frame> {
        self.touched = true;
        let same = self.desktop_colors == colors && self.desktop_mode == mode && mode.is_none_or(|m| m == self.viewer.mode);
        if same {
            return Vec::new();
        }
        self.desktop_colors = colors;
        self.desktop_mode = mode;
        let mode_changed = mode.is_some_and(|m| m != self.viewer.mode);
        if let Some(m) = mode {
            self.viewer.mode = m;
        }
        self.resolve_theme();
        self.layout.invalidate_all();
        self.paint_cache.clear();
        self.invalidate();
        if mode_changed {
            vec![Frame::Viewport(self.viewport())]
        } else {
            Vec::new()
        }
    }

    pub(crate) fn preview(&mut self, id: u64, options: [u8; 4]) {
        if id == 0 {
            self.appearance = options;
            self.resolve_theme();
        } else {
            self.session.preview_style(id, options[0], options[1]);
        }
        self.layout.invalidate_all();
        self.paint_cache.clear();
        self.invalidate();
        self.touched = true;
    }

    /// Resolve the theme for the viewer, the desktop's colours on top when
    /// the viewer is in the desktop's mode.
    pub(in crate::driver) fn resolve_theme(&mut self) {
        let [accent, density, font, corner] = self.appearance;
        let mut viewer = self.viewer;
        viewer.density = match density {
            1 => eui_proto::Density::Compact,
            2 => eui_proto::Density::Comfortable,
            _ => viewer.density,
        };
        viewer.font_scale *= match font {
            1 => 0.9,
            2 => 1.15,
            3 => 1.3,
            _ => 1.,
        };
        self.resolved = self.theme.resolve(viewer);
        if self.desktop_mode == Some(self.viewer.mode) {
            self.resolved.apply_overrides(&self.desktop_colors);
        }
        if let Some(&color) = [0x3455d6ff, 0x087454ff, 0xac305cff].get(accent.wrapping_sub(1) as usize) {
            self.resolved.apply_overrides(&[(eui_theme::Role::AccentBase, color), (eui_theme::Role::AccentOn, 0xffffffff)]);
        }
        for r in &mut self.resolved.radius {
            *r *= match corner {
                1 => 0.,
                2 => 1.6,
                _ => 1.,
            };
        }
    }

    /// A notched wheel: 100 logical px per notch — what browsers scroll per
    /// click of a wheel — eased out over `motion.fast` so a step starts at
    /// once and settles quickly. Notches accumulate onto the running target,
    /// so a fast spin covers ground without waiting for each step to land.
    pub(in crate::driver) fn wheel_step(&mut self, lines_x: f32, lines_y: f32) -> Vec<Frame> {
        let Some(scroller) = self.scroller_under_pointer_for(lines_x, lines_y) else {
            return Vec::new();
        };
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let (max_x, max_y) = ((content.w - view.w).max(0.0), (content.h - view.h).max(0.0));
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let here = ((sx as f32).clamp(0.0, max_x), (sy as f32).clamp(0.0, max_y));
        let (from, base) = match self.scroll_anim.filter(|a| a.node == scroller) {
            Some(a) => (a.at(self.now), a.to),
            None => (here, here),
        };
        let to = ((base.0 + lines_x * 100.0).clamp(0.0, max_x), (base.1 + lines_y * 100.0).clamp(0.0, max_y));
        trace(|| format!("wheel step {lines_x},{lines_y}: {from:?} -> {to:?} (max {max_x},{max_y})"));
        if to == from {
            return Vec::new();
        }
        let ms = self.resolved.motion.first().copied().unwrap_or(100);
        let gpu = self.glide_on_gpu(scroller, from, to);
        self.scroll_anim = Some(ScrollAnim { smooth: false, node: scroller, from, to, start: self.now, duration: Duration::from_millis(u64::from(ms)), gpu, armed: false });
        self.next_due = Some(self.now);
        self.redraw = true;
        Vec::new()
    }

    pub(in crate::driver) fn wheel(&mut self, dx: f32, dy: f32) -> Vec<Frame> {
        // A Magic Mouse on Wayland interleaves each notch with a stream of
        // zero-valued pixel events; they must not cancel the notch's motion.
        if dx == 0.0 && dy == 0.0 {
            return Vec::new();
        }
        self.scroll_anim = None;
        let Some(scroller) = self.scroller_under_pointer_for(dx, dy) else {
            return Vec::new();
        };
        // Whole pixels move the view; the fraction waits for the next event.
        let (ax, ay) = (self.wheel_rest.0 + dx, self.wheel_rest.1 + dy);
        // Ten events of 0.7 px are 7 px, not 6.999: snap before truncating.
        let whole = |v: f32| {
            if (v - v.round()).abs() < 1e-3 {
                v.round()
            } else {
                v.trunc()
            }
        };
        let (dx, dy) = (whole(ax), whole(ay));
        self.wheel_rest = (ax - dx, ay - dy);
        trace(|| format!("wheel {dx},{dy} (rest {:.2},{:.2})", self.wheel_rest.0, self.wheel_rest.1));
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let max_x = (content.w - view.w).max(0.0) as i64;
        let max_y = (content.h - view.h).max(0.0) as i64;
        // A virtualised list's content height drifts a little as different
        // rows get measured, so the stored offset can sit past the current
        // bound. Normalise before applying the delta: "already at the end"
        // must stay a no-op rather than an event.
        let (sx, sy) = (sx.clamp(0, max_x), sy.clamp(0, max_y));
        let nx = (sx + dx as i64).clamp(0, max_x);
        let ny = (sy + dy as i64).clamp(0, max_y);
        if (nx, ny) == (sx, sy) {
            return Vec::new();
        }
        self.session.set_scroll(scroller, nx, ny);
        self.scroll_touched = Some(Instant::now());
        self.scrolled = Some((scroller, Instant::now()));
        self.invalidate_scroll();
        self.emit(scroller, EventKind::Scroll, Value::List(vec![Value::Int(nx), Value::Int(ny)]))
    }

    /// The bar the scroller that last moved is wearing, and how far in.
    /// Empty once it has faded, which is what stops the frames.
    pub(in crate::driver) fn scrollbars(&mut self) -> Vec<(NodeIx, f32)> {
        let Some((ix, at)) = self.scrolled else {
            return Vec::new();
        };
        if self.session.node(ix).is_none() {
            self.scrolled = None;
            return Vec::new();
        }
        let since = self.now.saturating_duration_since(at);
        if since <= BAR_HOLD {
            return vec![(ix, 1.0)];
        }
        let gone = (since - BAR_HOLD).as_secs_f32() / BAR_FADE.as_secs_f32();
        if gone >= 1.0 {
            self.scrolled = None;
            return Vec::new();
        }
        vec![(ix, 1.0 - gone)]
    }

    /// Where the caret sits in the local edit of node `id`, in bytes, or
    /// `None` when that node is not being edited.
    ///
    /// The caret is the client's (03 §3) and never crosses the wire, so a
    /// test of a key that moves it has nothing else to look at.
    pub fn caret_in(&self, id: u32) -> Option<usize> {
        self.edits.get(&id).map(|e| e.caret)
    }

    pub(in crate::driver) fn is_editable(&self, ix: NodeIx) -> bool {
        matches!(self.session.node(ix).map(|n| n.kind), Some(NodeKind::Input | NodeKind::TextArea))
    }

    /// The edit of an editable node, seeded from its text on first use with
    /// the caret at the end.
    pub(in crate::driver) fn edit_mut(&mut self, f: NodeIx) -> Option<&mut Edit> {
        if !self.is_editable(f) {
            return None;
        }
        let id = self.session.node(f).map(|n| n.id).unwrap_or(0);
        let seed = self.session.text_of(f).unwrap_or("").to_owned();
        let len = seed.len();
        Some(self.edits.entry(id).or_insert_with(|| Edit { history: EditHistory::default(), seed: seed.clone(), value: seed, caret: len, anchor: len, scroll_x: 0.0, typed_at: None }))
    }

    /// 03 §3.1: a paste reaches a node that declared `typing`, though its
    /// typing does not.
    ///
    /// The difference is not a technicality. Typing is a stream of keys the
    /// application already hears as `key_down` and means to interpret
    /// itself; a paste is the person handing over a piece of text, and the
    /// client has no buffer of this node's to put it in. Dropping it left a
    /// terminal — the thing `typing` most exists for — unable to receive
    /// text somebody deliberately gave it.
    pub(in crate::driver) fn paste(&mut self, t: &str) -> Vec<Frame> {
        let Some(f) = self.focused else {
            return Vec::new();
        };
        if self.edit_mut(f).is_some() {
            return self.text_input(t);
        }
        if !self.takes_typing(f) {
            return Vec::new();
        }
        self.emit(f, EventKind::TextInput, Value::Str(t.to_owned()))
    }

    pub(in crate::driver) fn text_input(&mut self, t: &str) -> Vec<Frame> {
        let Some(f) = self.focused else {
            return Vec::new();
        };
        let secret = self.session.is_secret(f);
        let Some(edit) = self.edit_mut(f) else {
            return Vec::new();
        };
        if !t.is_empty() || !edit.selection().is_empty() {
            edit.remember(secret);
        }
        edit.insert(t);
        self.show_edit(f);
        self.note_typing(f);
        self.emit(f, EventKind::TextInput, Value::Str(t.to_owned()))
    }

    /// The byte offset in `e`'s value under the pointer, from the shaped text.
    pub(in crate::driver) fn byte_at_pointer(&mut self, e: NodeIx, x: f32, y: f32) -> Option<usize> {
        if !self.preedit.is_empty() {
            return None;
        }
        let rect = self.layout.rect(e)?;
        let style = eui_layout::Style::resolve(&self.session.style_of(e), &self.resolved);
        let text = self.session.text_of(e).unwrap_or("").to_owned();
        let secret = self.session.is_secret(e);
        let display = if secret { eui_tree::secret_display(&text) } else { text.clone() };
        let scroll_x = self.edits.get(&self.session.node(e)?.id).map_or(0.0, |ed| ed.scroll_x);
        let inner_w = (rect.w - style.inset_h()).max(0.0);
        let shaped = self.text.shape(&display, style.font, Some(inner_w), style.line_clamp);
        let lx = x - (rect.x + style.border.l + style.padding.l) - style.text_pad_x(inner_w, shaped.metrics.width) + scroll_x;
        let ly = y - (rect.y + style.border.t + style.padding.t);
        let at = shaped.byte_at(lx, ly).min(display.len());
        Some(if secret { eui_tree::secret_unoffset(&text, at) } else { at.min(text.len()) })
    }
}
