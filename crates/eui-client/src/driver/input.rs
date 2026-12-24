use super::*;

impl Driver {
    // --------------------------------------------------------------- input

    /// Feed input; returns event frames to send.
    pub fn input(&mut self, input: Input) -> Vec<Frame> {
        self.input_at(input, Instant::now())
    }

    /// [`Self::input`] with the clock named rather than read.
    ///
    /// A stroke is a shape in time — how far the finger went and how long it
    /// took — so a test of one has to be able to say when each sample
    /// happened. Sleeping between them instead makes the test a race with
    /// the machine it runs on, and it is a race that loses: the fling test
    /// did exactly that and went red on a loaded CI runner, where the sleeps
    /// stretched past the pause that means a finger was held rather than
    /// thrown.
    ///
    /// Nothing in the client calls this; `input` is what a window uses, and
    /// it reads the wall clock as it always did.
    pub fn input_at(&mut self, input: Input, now: Instant) -> Vec<Frame> {
        if let Some(r) = &mut self.recorder {
            r.input(&input);
        }
        let out = self.input_at_inner(input, now);
        if let Some(r) = &mut self.recorder {
            r.sent(&out);
        }
        out
    }

    pub(in crate::driver) fn input_at_inner(&mut self, input: Input, now: Instant) -> Vec<Frame> {
        self.now = now;
        // A move is the one input that usually changes nothing: the pointer
        // crosses a node it is already over, a thousand times a second on a
        // gaming mouse. Marking the driver touched for each one made every
        // frame of a page with a spinner a full layout and paint, pushed
        // across the worker pipe whole, for as long as the mouse moved. So a
        // move counts only when it did something the list could show.
        if let Input::PointerMove(x, y) = input {
            let before = (self.pointer.over, self.pointer.over_scrollbar);
            let out = self.pointer_move(x, y);
            if self.moved_anything(before, &out) {
                self.touched = true;
            }
            return out;
        }
        self.touched = true;
        match input {
            Input::Back => self.go_back(),
            Input::Resized(w, h, scale) => {
                let rescaled = (self.scale - scale).abs() > f32::EPSILON;
                self.window_h = h;
                // A window that got shorter for the keyboard itself reports
                // no covering, so this takes nothing off; one that did not
                // has the covering applied over whatever size it now is.
                self.size = Size::new(w, (h - self.covered).max(0.0));
                self.scale = scale;
                // A new size is not new text. What a node measures depends
                // on the constraints it was given, and those are in the
                // memo's key, so a width that changed brings its own key
                // and one that did not keeps its answer -- a window
                // dragged wider re-measures what the width reaches and
                // leaves the rest. A new *scale* is another matter: the
                // glyphs are rasterised afresh, so nothing may be kept.
                if rescaled {
                    self.layout.invalidate_all();
                    self.paint_cache.clear();
                    // And the glyphs themselves, which are packed under the
                    // scale they were rasterised at. Kept, they would be
                    // one sheet of dead coverage per zoom level a page has
                    // been through, until the sheet fills and the next
                    // glyph is drawn as nothing.
                    self.atlas.clear();
                }
                self.invalidate();
                // The clock this input arrived on, not a fresh reading of
                // the wall: `input_at` exists so that a test can say when.
                // At the next paint when nothing went for a period, else a
                // period after the last one; armed once and left alone by
                // the steps after it, because the frame says whatever size
                // the window has when it goes (01 §3).
                let now = self.now;
                if self.viewport_due.is_none() {
                    let due = self.viewport_sent.map(|at| at + VIEWPORT_EVERY).filter(|at| *at > now).unwrap_or(now);
                    self.viewport_due = Some(due);
                    self.next_due = Some(self.next_due.map_or(due, |d| d.min(due)));
                }
                Vec::new()
            }
            Input::Covered(px) => self.set_covered(px),
            Input::Midi(messages) => self.midi(&messages),
            Input::Mode(mode) => self.set_mode(mode),
            // Handled above, where it can decide whether it touched anything.
            Input::PointerMove(x, y) => self.pointer_move(x, y),
            Input::PointerDown(button) => self.pointer_down(button),
            Input::PointerUp(button) => self.pointer_up(button),
            Input::Wheel(dx, dy) => self.wheel(dx, dy),
            Input::WheelStep(lines_x, lines_y) => self.wheel_step(lines_x, lines_y),
            Input::TouchDown(id, x, y) => self.touch_down(id, x, y),
            Input::TouchMove(id, x, y) => self.touch_move(id, x, y),
            Input::TouchUp(id, x, y) => self.touch_up(id, x, y),
            Input::TouchCancel(id) => self.touch_cancel(id),
            Input::Text(t) => self.text_input(&t),
            Input::ImePreedit(t) => {
                self.preedit(t);
                Vec::new()
            }
            Input::ImeCommit(t) => {
                self.preedit(String::new());
                self.text_input(&t)
            }
            Input::Paste(t) => self.paste(&t),
            Input::Key { key, modifiers, down } => self.key(&key, modifiers, down),
            Input::PointerOut => self.clear_hover(),
            Input::Refocused => {
                self.in_front = true;
                // Focus was dropped when the window lost the input, and
                // nothing put it back: a window that had been away
                // answered no key at all until something in it was
                // clicked, because with no focused node there is no path
                // to dispatch along (06 §2). That is most visible under a
                // compositor where focus follows the pointer, and it hits
                // every application whose shortcuts live on a `key_down`
                // at the root.
                //
                // So the node that had it gets it back, if it is still
                // there; failing that, `autofocus` is asked, which is the
                // same question the tree answers when it first arrives.
                // The ring stays off — this is a window coming back, not
                // someone tabbing — and if neither applies, nothing
                // changes and the behaviour is what it was.
                if self.focused.is_none() {
                    if let Some(back) = self.refocus.take() {
                        if self.session.node(back).is_some() {
                            return self.set_focus(Some(back), false);
                        }
                    }
                    return self.take_autofocus();
                }
                Vec::new()
            }
            Input::Unfocused => {
                // 06 §3: nothing about where the machine is while the
                // window is not the one being used. The fix is kept —
                // coming back should not cost a cold start — but no node
                // hears it, and `wants_location` goes false so the window
                // can put the radio away.
                self.in_front = false;
                // Whatever the window has lost the input to, it is not
                // holding a finger any more. The contact is forgotten here
                // rather than by a `TouchCancel`, because the window cannot
                // name the contact it never saw an id for — it only knows
                // that the input is gone.
                self.touch.end();
                // 06 §6.1 step 5: a window that loses the input has lost the
                // hand with it, and a drag it cannot see the end of must not
                // be left open.
                let mut out = self.finish_drag(true);
                out.extend(self.track_cancel());
                // Focus is dropped while the window is not the one being
                // used, but where it *was* is remembered: coming back
                // should not cost the keyboard.
                self.refocus = self.focused;
                out.extend(self.set_focus(None, false));
                if let Some(pressed) = self.pointer.pressed_on.take() {
                    let (x, y) = (self.pointer.x, self.pointer.y);
                    let payload = self.button_payload(pressed, EventKind::PointerUp, x, y, 0);
                    out.extend(self.emit(pressed, EventKind::PointerUp, payload));
                }
                out
            }
        }
    }

    /// Whether a pointer move just handled could make the next paint differ
    /// from the last: it emitted something (a local handler may have run),
    /// the tree or the layout changed, a repaint was asked for (a panel
    /// following the hand, a thumb), what the pointer is over changed, or a
    /// gesture is in flight — a press, a drag, a thumb — whose frames are
    /// the paint's to make. Anything else is the pointer crossing a node it
    /// was already over, and the last list is still the frame.
    pub(in crate::driver) fn moved_anything(&self, before: (Option<NodeIx>, Option<NodeIx>), out: &[Frame]) -> bool {
        !out.is_empty()
            || self.redraw
            || !self.layout_valid
            || self.session.is_dirty()
            || self.pointer.hover_pending
            || (self.pointer.over, self.pointer.over_scrollbar) != before
            || self.pointer.pressed_on.is_some()
            || self.pointer.drag.is_some()
            || self.pointer.dragging_thumb.is_some()
            || self.pointer.coalesced_move.is_some()
    }

    pub(in crate::driver) fn ensure_layout(&mut self) {
        if !self.layout_valid {
            let mut measurer = Measurer { text: &mut self.text, assets: &self.assets, videos: &self.video_sizes, scores: &mut self.scores, maths: &mut self.maths };
            // The layout places a `position: pointer` panel where the hand is,
            // so it has to be told where that is before it walks — a chip shown
            // by the same hover that moved the pointer would otherwise land at
            // the origin for one frame.
            self.layout.set_pointer(self.pointer.inside.then_some((self.pointer.x, self.pointer.y)));
            self.layout.set_carrying(self.pointer.drag.is_some_and(|d| d.grabbed));
            // 04 §7: a scroll moves boxes and measures nothing, so when it is
            // all that happened the boxes are moved and the tree is not
            // placed again — unless the layout finds more than a scroll.
            let carried = std::mem::take(&mut self.scroll_only) && self.layout.scroll(&self.session, self.size);
            if !carried {
                self.layout.compute(&mut Env { session: &self.session, theme: &self.resolved, text: &mut measurer }, self.size);
            }
            self.layout_valid = true;
            self.relayouts = self.relayouts.saturating_add(1);
        }
        self.settle_scrolls();
    }

    /// Bring every offset a `ScrollTo` set inside the content it names, now
    /// that there is a layout to measure it against. `max_y` is the same
    /// number the wheel and the arrow keys are held to.
    pub(in crate::driver) fn settle_scrolls(&mut self) {
        if self.scroll_asked.is_empty() {
            return;
        }
        for id in std::mem::take(&mut self.scroll_asked) {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            let (Some(view), Some(content)) = (self.layout.rect(ix), self.layout.content_size(ix)) else {
                continue;
            };
            let (max_x, max_y) = ((content.w - view.w).max(0.0) as i64, (content.h - view.h).max(0.0) as i64);
            let (x, y) = self.session.node(ix).map_or((0, 0), |n| n.scroll);
            let (cx, cy) = (x.clamp(0, max_x), y.clamp(0, max_y));
            if (cx, cy) != (x, y) {
                self.session.set_scroll(ix, cx, cy);
                self.invalidate();
            }
        }
    }
}
