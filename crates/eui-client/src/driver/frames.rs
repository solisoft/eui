use super::*;

impl Driver {
    // -------------------------------------------------------------- frames

    /// Apply a frame from the server; returns frames to send back.
    pub fn handle_frame(&mut self, frame: Frame) -> Vec<Frame> {
        if let Some(r) = &mut self.recorder {
            r.frame("in", &frame);
        }
        let out = self.handle_frame_inner(frame);
        if let Some(r) = &mut self.recorder {
            r.sent(&out);
        }
        out
    }

    pub(in crate::driver) fn handle_frame_inner(&mut self, frame: Frame) -> Vec<Frame> {
        // The server has spoken since the drag's last move, whatever it
        // said, so the next may go. Waiting for a batch in particular
        // would hold a drag whose move changed nothing the server draws --
        // a bar already against its stop answers with silence, and the
        // hand would feel it as a bar that will not move.
        self.pointer.move_in_flight = None;
        self.touched = true;
        match frame {
            Frame::Welcome(w) => {
                if w.version == 0 || w.version > PROTOCOL_VERSION {
                    self.closed = Some(Close::Version(w.version));
                    return vec![Frame::Error { code: 100, message: format!("unsupported version {}", w.version) }];
                }
                // Spec 01 §4.1. The server decides whether the session the
                // client offered is still there, and the client believes
                // it: a tree kept against a server that has forgotten it
                // would answer clicks the server cannot place.
                match w.start {
                    Start::Resumed => {
                        if self.session_id != Some(w.session) {
                            self.closed = Some(Close::Protocol("resumed a session the client did not offer"));
                            return vec![Frame::Error { code: 103, message: "resumed a session the client did not offer".into() }];
                        }
                    }
                    // 01 §2.6. The tree this client fetched over HTTPS is the
                    // tree this session starts from: no `Mount` follows, and
                    // the scroll, focus and caret the reader had are kept
                    // precisely by not tearing them down. The session id is
                    // the server's, and it is a *new* one — the sixteen zero
                    // bytes a one-shot render carries name no session, so
                    // this is the first real one and there is nothing to
                    // check it against.
                    Start::Adopted => {
                        if self.fetched.is_none() || !self.welcomed {
                            self.closed = Some(Close::Protocol("adopted a tree the client did not offer"));
                            return vec![Frame::Error { code: 103, message: "adopted a tree the client did not offer".into() }];
                        }
                        self.fetched = None;
                    }
                    // Every first `Welcome`, and every one that refused what
                    // was offered. `start_over` is what makes the `Mount`
                    // that follows land on an empty session — without it the
                    // fresh batch is dropped as one already applied, because
                    // its sequence starts again at 1.
                    Start::Fresh => {
                        if self.welcomed {
                            self.start_over();
                        }
                        self.fetched = None;
                    }
                }
                // Sixteen zero bytes name no session (01 §2.4): a one-shot
                // render is everyone's, so there is nothing here to resume
                // and nothing to offer back.
                self.session_id = (w.session != [0u8; 16]).then_some(w.session);
                self.welcomed = true;
                Vec::new()
            }
            Frame::Blob(t) => self.blob(t),
            Frame::Batch(batch) => {
                // Whatever it carries, the server has answered: a size held
                // back for that answer goes as soon as the period allows,
                // not when the fallback wait runs out (01 §3).
                if let Some(sent) = self.viewport_unanswered.take() {
                    trace(|| format!("viewport answered after {:.1} ms", self.now.saturating_duration_since(sent).as_secs_f64() * 1e3));
                    if let Some(due) = self.viewport_due {
                        let sooner = (sent + VIEWPORT_EVERY).max(self.now);
                        if sooner < due {
                            self.viewport_due = Some(sooner);
                            self.next_due = Some(self.next_due.map_or(sooner, |d| d.min(sooner)));
                        }
                    }
                }
                let mut out = self.apply(batch);
                // 03 §1.4: a score whose source the server replaced reports
                // the edits it had not yet reported, at once.
                out.extend(self.overtaken_score_edits());
                out
            }
            Frame::Ping(n) => vec![Frame::Pong(n)],
            Frame::Pong(_) => Vec::new(),
            Frame::Error { code, message } => {
                self.closed = Some(Close::ServerError(code, message));
                Vec::new()
            }
            Frame::Hello(_) | Frame::Event(_) | Frame::Ack { .. } | Frame::Resync | Frame::Viewport(_) | Frame::Upload(_) | Frame::Fetch { .. } => {
                self.closed = Some(Close::Protocol("client-only frame from server"));
                vec![Frame::Error { code: 101, message: "client-only frame from server".into() }]
            }
            // A pipe's asset chunk is the transport's to assemble (01 §7.3);
            // one that reaches the session came some other way, which no
            // road the client has allows.
            Frame::Asset(_) => {
                self.closed = Some(Close::Protocol("an asset chunk reached the session"));
                vec![Frame::Error { code: 101, message: "an asset chunk reached the session".into() }]
            }
        }
    }

    pub(in crate::driver) fn apply(&mut self, batch: Batch) -> Vec<Frame> {
        // A resumed session replays what the socket dropped, and the last
        // batch before it broke may well have landed. Applying it twice is
        // not always harmless — a `SetText` is, an `Insert` is not — so a
        // sequence already applied is acked again and otherwise ignored.
        if batch.seq <= self.acked {
            return vec![Frame::Ack { seq: self.acked }];
        }
        self.revert_provisional();
        // The session takes the batch by value and moves what it carries
        // into the tree, so the few ops read again below — a `SetText` the
        // edit buffer must agree with, a `ScrollTo`, a `Notify`, a `Focus` —
        // are copied out first. They are small; the subtrees, atoms and
        // chunks are what is no longer copied.
        let seq = batch.seq;
        let after: Vec<eui_proto::Op> =
            batch.ops.iter().filter(|o| matches!(o, eui_proto::Op::SetText { .. } | eui_proto::Op::ScrollTo { .. } | eui_proto::Op::Notify { .. } | eui_proto::Op::Focus { .. })).cloned().collect();
        match self.session.apply(batch) {
            Ok(()) => {
                self.resyncing = false;
                self.audio_dirty = true;
                self.video_dirty = true;
                self.repack = true;
                self.wake_dirty = true;
                self.locate_dirty = true;
                // 06 §2: a batch may have added or removed a `resize`
                // handler, so the watch list is walked again before the
                // next frame rather than every frame. 01 §2.7: and an
                // island.
                self.resize_watch_stale = true;
                self.island_watch_stale = true;
                self.media_watch_stale = true;
                self.invalidate();
                self.note_style_changes();
                // 03 §5.3: before the entrances, because a pair is one
                // change and the node arriving has to be able to ask what
                // left under its key.
                self.note_departed_keys();
                self.note_entrances();
                // The batch put back every style a local handler had
                // previewed. Whatever the pointer is still over must light
                // again, so its `enter` runs once more at the next paint —
                // where hover settles anyway. `hovered()` does not move in
                // the meantime: the pointer never went anywhere.
                //
                // And so must whatever has focus. A field's focus ring is a
                // local style like any other, so a batch wiped it and only
                // hover was put back: on a page with a clock — a batch every
                // tick — the caret sat in a box that blinked its own border
                // off and on for as long as you looked at it. Focus has not
                // moved either; re-running its `focus` is the same repair.
                if self.session.take_restored_local() {
                    self.pointer.hover_pending = true;
                    self.hover_relight = true;
                    if let Some(f) = self.focused.filter(|f| self.session.node(*f).is_some()) {
                        let relit = self.emit(f, eui_proto::EventKind::Focus, eui_proto::Value::Null);
                        self.pending.extend(relit);
                    }
                }
                // Focus and edits follow the tree.
                if self.focused.is_some_and(|f| self.session.node(f).is_none()) {
                    self.focused = None;
                }
                self.edits.retain(|id, _| self.session.lookup(*id).is_some());
                // And so does the hover, which is on a node rather than on an
                // arena slot.
                self.reanchor_hover();
                // 03 §3.4 and 07 §6: a batch does not move a track under the
                // hand. The client draws its own value until the gesture ends
                // and adopts the server's after it, so a server that clamps is
                // obeyed at the end of the gesture rather than in the middle
                // of it -- a handle that jumped back under a finger that had
                // not moved would be the widget fighting the person using it.
                //
                // `sent` is deliberately *not* re-seeded from the batch: it is
                // what was sent, not what the server said. Re-seeding it would
                // have a hand still at 80 tell a server that clamps to 75 about
                // 80 again, once per round trip, for as long as it stayed there.
                if self.track.as_ref().is_some_and(|d| !d.holding || self.session.node(d.track.node).is_none()) {
                    self.track = None;
                }
                self.forget_released();
                // A `SetText` on a field the person is editing is the server
                // saying what that field now holds, and the client's buffer
                // has to agree — otherwise a composer that the handler
                // emptied on send goes on showing the message that was just
                // sent, because the local edit outlived the text under it.
                //
                // There is no race to lose here: the server only emits
                // `SetText` when its own value changed, and it never learns
                // a keystroke it was not told about.
                for op in &after {
                    if let eui_proto::Op::SetText { node, text } = op {
                        let value = match text {
                            eui_proto::TextRef::Inline(t) => t.clone(),
                            eui_proto::TextRef::Atom(a) => self.session.atom(*a).unwrap_or("").to_owned(),
                        };
                        if let Some(ix) = self.session.lookup(*node) {
                            self.reseed_edit(ix, value);
                        }
                    }
                }
                self.acked = seq;
                for op in &after {
                    if let eui_proto::Op::ScrollTo { node, x, y } = op {
                        trace(|| format!("batch asked {node} to {x},{y}"));
                        self.scroll_asked.push(*node);
                    }
                }
                for op in &after {
                    if let eui_proto::Op::Notify { title, body, tag } = op {
                        self.note(title, body, tag);
                    }
                }
                let mut out = vec![Frame::Ack { seq }];
                // A `Focus` op focuses the way the keyboard does, ring included.
                if after.iter().any(|o| matches!(o, eui_proto::Op::Focus { .. })) {
                    if let Some(ix) = self.session.focused() {
                        out.extend(self.set_focus(Some(ix), true));
                    }
                } else {
                    out.extend(self.take_autofocus());
                }
                out
            }
            Err(e) if self.resyncing => {
                // The fresh tree is refused too: nothing the server sends
                // again will pass, so say why and stop instead of asking
                // forever. A tree past the client's limits is the usual cause.
                let message = format!("the resynced tree was refused: {e}");
                eprintln!("eui: {message}; closing");
                self.closed = Some(Close::Protocol("resync refused"));
                vec![Frame::Error { code: 102, message }]
            }
            Err(e) => {
                // Recoverable by design: discard, ask for a fresh tree, rebuild.
                // Not an `Error` frame — that would end the session on both
                // sides, which is the opposite of what a resync is for.
                eprintln!("eui: batch {seq} rejected ({e}); resyncing");
                self.resyncing = true;
                self.invalidate();
                vec![Frame::Resync]
            }
        }
    }

    pub(in crate::driver) fn invalidate(&mut self) {
        self.layout_valid = false;
        self.scroll_only = false;
        self.redraw = true;
    }

    /// [`Self::invalidate`], for a scroll offset that moved and nothing else.
    /// Only a layout that was current can be carried to the new offset; one
    /// already owed for another reason stays owed for it.
    pub(in crate::driver) fn invalidate_scroll(&mut self) {
        if self.layout_valid {
            self.scroll_only = true;
        }
        self.layout_valid = false;
        self.redraw = true;
    }
}
