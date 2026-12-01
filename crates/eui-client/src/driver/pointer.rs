//! Pointer hover, click/press tracking, hit-testing, and scrolling.

use super::*;

impl Driver {
    /// Spec 06 §1: a pointer payload is local to the node the event is
    /// reported for — the one holding the handler, not the leaf under the
    /// pointer. A click on a slider's fill bar is measured from the slider.
    pub(super) fn local_point(&self, from: NodeIx, kind: EventKind, x: f32, y: f32) -> (f32, f32) {
        let ix = self.target(from, kind).map_or(from, |t| t.0);
        let r = self.layout.rect(ix).unwrap_or_default();
        (x - r.x, y - r.y)
    }

    pub(super) fn point_payload(&self, from: NodeIx, kind: EventKind, x: f32, y: f32) -> Value {
        let (lx, ly) = self.local_point(from, kind, x, y);
        Value::List(vec![Value::Float(f64::from(lx)), Value::Float(f64::from(ly))])
    }

    pub(super) fn button_payload(&self, from: NodeIx, kind: EventKind, x: f32, y: f32, button: u8) -> Value {
        let (lx, ly) = self.local_point(from, kind, x, y);
        Value::List(vec![Value::Float(f64::from(lx)), Value::Float(f64::from(ly)), Value::Int(i64::from(button))])
    }

    pub(super) fn pointer_move(&mut self, x: f32, y: f32) -> Vec<Frame> {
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
        // 03 §3.6: dragging across plain `text` nodes extends the non-editable
        // selection locally without emitting wire events.
        if self.drag_text_selection(x, y) {
            return Vec::new();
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
    pub(super) fn set_over(&mut self, ix: Option<NodeIx>) {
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
    pub(super) fn reanchor_hover(&mut self) {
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
    pub(super) fn clear_hover(&mut self) -> Vec<Frame> {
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
    pub(super) fn hit_now(&mut self, x: f32, y: f32) -> Option<NodeIx> {
        if let Some(a) = self.scroll_anim.filter(|a| a.gpu && a.armed) {
            let (ax, ay) = a.at(self.now);
            self.layout.set_glide_delta(a.node, (a.to.0.round() - ax, a.to.1.round() - ay));
        }
        self.layout.hit(&self.session, x, y)
    }

    pub(super) fn hover(&mut self, x: f32, y: f32) -> Vec<Frame> {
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
    pub(super) fn drag_only(&self, from: NodeIx) -> bool {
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
    pub(super) fn flush_drag_move(&mut self) -> Vec<Frame> {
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
    pub(super) fn flush_score_move(&mut self) -> Vec<Frame> {
        let Some((from, x, y)) = self.pointer.score_move.take() else {
            return Vec::new();
        };
        if self.session.node(from).is_none() {
            return Vec::new();
        }
        self.score_pick(from, 1, x, y, 0)
    }

    pub(super) fn flush_coalesced_move(&mut self) -> Vec<Frame> {
        let Some((from, payload)) = self.pointer.coalesced_move.take() else {
            return Vec::new();
        };
        if self.session.node(from).is_none() {
            return Vec::new();
        }
        self.emit(from, EventKind::PointerMove, payload)
    }

    pub(super) fn pointer_down(&mut self, button: u8) -> Vec<Frame> {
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
        self.pointer.drag = (!on_track).then(|| self.drag_source(ix).map(|(_, key)| Drag { source: key, from: (self.pointer.x, self.pointer.y), grabbed: false, sent: None })).flatten();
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
            self.clear_text_selection();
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
        } else if button == 0 && !on_track && self.pointer.drag.is_none() {
            self.arm_text_selection(ix, x, y);
        } else {
            self.clear_text_selection();
        }
        let payload = self.button_payload(ix, EventKind::PointerDown, x, y, button);
        out.extend(self.emit(ix, EventKind::PointerDown, payload));
        out.extend(self.score_pick(ix, 0, x, y, button));
        out
    }

    pub(super) fn pointer_up(&mut self, button: u8) -> Vec<Frame> {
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
        // 03 §3.6: a gesture that selected text suppresses the stray `click`
        // on whatever sits behind it, like drag-and-drop does.
        let selected_drag = button == 0 && self.finish_text_selection(hit, x, y);
        if let Some(ix) = hit {
            let payload = self.button_payload(ix, EventKind::PointerUp, x, y, button);
            out.extend(self.emit(ix, EventKind::PointerUp, payload));
            // A click is a press and a release that resolve to the same handler.
            if !selected_drag {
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

    /// Hit node under the pointer, without requiring it to be a scroller.
    pub(super) fn hit_under_pointer(&mut self) -> Option<NodeIx> {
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
    pub(super) fn scroller_accepts(&self, ix: NodeIx, dx: f32, dy: f32) -> bool {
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
    pub(super) fn scroller_from(&self, from: NodeIx, dx: f32, dy: f32) -> Option<NodeIx> {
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
    pub(super) fn scroller_under_pointer_for(&mut self, dx: f32, dy: f32) -> Option<NodeIx> {
        let hit = self.hit_under_pointer()?;
        self.ensure_layout();
        self.scroller_from(hit, dx, dy)
    }

    /// The scroller whose scrollbar strip the pointer is in, if the hit node
    /// is inside a scroller that overflows and `x` lies in its right strip.
    pub(super) fn scroller_strip_at(&self, hit: NodeIx, x: f32) -> Option<NodeIx> {
        let scroller = self.ancestor_where(hit, |k| matches!(k, NodeKind::Scroll | NodeKind::List))?;
        let rect = self.layout.rect(scroller)?;
        let content = self.layout.content_size(scroller)?;
        (content.h > rect.h + 0.5 && x >= rect.x + rect.w - SCROLLBAR_WIDTH).then_some(scroller)
    }

    /// Move the thumb so the pointer keeps its grip on it.
    pub(super) fn drag_thumb(&mut self, scroller: NodeIx, grip: f32, y: f32) -> Vec<Frame> {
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
    pub(super) fn scroll_by(&mut self, scroller: NodeIx, dx: f32, dy: f32) -> Vec<Frame> {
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
    pub(super) fn set_covered(&mut self, px: f32) -> Vec<Frame> {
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
    pub(super) fn reveal(&mut self, ix: NodeIx) -> Vec<Frame> {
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
    pub(super) fn scroll_key(&mut self, key: &str) -> Option<Vec<Frame>> {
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
    pub(super) fn ease_to(&mut self, scroller: NodeIx, target_y: f32) -> Vec<Frame> {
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

    /// A notched wheel: 100 logical px per notch — what browsers scroll per
    /// click of a wheel — eased out over `motion.fast` so a step starts at
    /// once and settles quickly. Notches accumulate onto the running target,
    /// so a fast spin covers ground without waiting for each step to land.
    pub(super) fn wheel_step(&mut self, lines_x: f32, lines_y: f32) -> Vec<Frame> {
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

    pub(super) fn wheel(&mut self, dx: f32, dy: f32) -> Vec<Frame> {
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
    pub(super) fn scrollbars(&mut self) -> Vec<(NodeIx, f32)> {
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
}
