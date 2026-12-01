//! Frame painting and draw-list caching.

use super::*;

impl Driver {
    // --------------------------------------------------------------- paint

    /// Lay out if needed and produce this frame's draw list for a
    /// `w × h` device-pixel target. Clears the redraw flag.
    pub fn paint(&mut self, device_w: u32, device_h: u32) -> Arc<DrawList> {
        // A frame owed to a spin alone, with nothing having reached the
        // driver since the last one, is the last list again: the vertex
        // stage turns the node from the clock the window passes it (03 §5),
        // so walking the tree would produce the same quads. Where the
        // driver shares the window's process — every platform but Linux —
        // this is what keeps a spinner from costing a layout and a paint
        // thirty times a second.
        // A drag is never a spin: the hand may be at the edge of a list, and
        // 06 §6.4's scrolling is this frame's to do. Nothing has touched the
        // tree — the hand is not the tree — so without this the view would sit
        // still for exactly as long as the pointer did.
        let dragging = self.pointer.drag.is_some_and(|d| d.grabbed) || self.touch.hold.is_some();
        // What finished decoding goes in first: it touches the tree, so the
        // list below is a new one.
        self.take_decoded();
        if !self.touched && !dragging {
            if let Some(c) = &self.cached {
                if c.until.is_none_or(|u| self.now < u) {
                    self.redraw = false;
                    // Due at its cadence, and no later than the list runs
                    // out: the settle, the timer or the report it is
                    // waiting on is a real paint's to make.
                    self.next_due = match (c.cadence, c.until) {
                        (Some(cadence), Some(until)) => Some((self.now + cadence).min(until)),
                        (Some(cadence), None) => Some(self.now + cadence),
                        (None, until) => until,
                    };
                    self.spin_repeats = self.spin_repeats.saturating_add(1);
                    return Arc::clone(&c.list);
                }
            }
        }
        self.show_stopped();
        self.note_style_changes();
        // Before the entrances: the page leaving takes its painting from the
        // list that still had it, and the page arriving has not been laid out
        // yet, so the two must not be resolved in the other order.
        self.note_exits();
        self.note_entrances();
        // Before the layout measures anything: a picture's size comes from
        // the sheet, and the sheet may have emptied itself since the last
        // frame to make room.
        self.repack_images();
        // Spec 03 §7 and §8: the tree says what should be playing, and a
        // picture that just decoded has a size the layout must know before
        // it measures anything.
        self.sync_audio();
        self.sync_video();
        let moved = self.advance_videos();
        self.pending.extend(moved);
        // A drag captured the pointer and coalesced its moves: the server
        // hears one a frame rather than one per OS sample, and it hears it
        // here. Held back until the button came up instead, anything whose
        // shape only the server knows could not follow the hand -- a
        // slider hides that by moving its own thumb locally, a split pane
        // has nothing to hide it with and sat where it started.
        // 06 §2: a value the brake held goes out now, and it is the latest
        // -- never a backlog, because the comparison is against `sent`.
        let told = self.flush_track_change(false);
        self.pending.extend(told);
        let dragged = self.flush_drag_move();
        self.pending.extend(dragged);
        let scored = self.flush_score_move();
        self.pending.extend(scored);
        self.apply_score_drag();
        // A scroll in flight moves the view before layout; what it emits when
        // it lands is picked up by the next input or frame turn.
        let landed = self.advance_scroll();
        self.pending.extend(landed);
        let t_layout = Instant::now();
        let relaid = !self.layout_valid;
        // A hover left for this frame is settled on a fresh layout first;
        // what its local handlers restyle is laid out again below — cheap,
        // since only the restyled nodes lost their memoised measures.
        if self.pointer.hover_pending {
            self.ensure_layout();
            let (x, y) = (self.pointer.x, self.pointer.y);
            let settled = self.hover(x, y);
            self.pending.extend(settled);
        }
        self.ensure_layout();
        self.place_tracks();
        // 06 §5.1: a contact held still long enough to mean something. It
        // sends nothing while it is being held, so the clock is read here.
        let held = self.touch_hold();
        self.pending.extend(held);
        // 06 §6.4: a drag held at the edge of a list moves it. After layout,
        // because the band is measured against the boxes this frame placed.
        let carried = self.autoscroll();
        self.pending.extend(carried);
        let now = self.now;
        if let Some(due) = self.viewport_due {
            if now >= due {
                // One in flight at a time: until the server has answered the
                // last size, or has had long enough to, this one waits.
                let held = self.viewport_unanswered.map(|at| at + VIEWPORT_ANSWER_WAIT).filter(|until| now < *until);
                if let Some(until) = held {
                    self.viewport_due = Some(until);
                } else {
                    self.viewport_due = None;
                    self.viewport_unanswered = Some(now);
                    self.viewport_sent = Some(now);
                    self.pending.push(Frame::Viewport(self.viewport()));
                    trace(|| format!("viewport sent: {:.0}x{:.0}", self.size.w, self.size.h));
                }
            }
        }
        let ticks = self.time_updates();
        self.pending.extend(ticks);
        let woken = self.wake_events();
        self.pending.extend(woken);
        let settled = self.idle_changes();
        self.pending.extend(settled);
        let edited = self.idle_score_edits();
        self.pending.extend(edited);
        let placed = self.location_events();
        self.pending.extend(placed);
        // Spec 04 §7.1: a windowed list whose visible rows changed asks for
        // them — once the view has been still for a moment, not per frame
        // of a glide or a drag: a request a frame is a server render a
        // frame, and rows that will be scrolled past before they arrive.
        let settled = self.scroll_anim.is_none() && self.scroll_touched.is_none_or(|t| now.saturating_duration_since(t) >= WINDOW_SETTLE);
        let mut settle_due = None;
        let resized = self.resize_events();
        self.pending.extend(resized);
        // 03 §5.3: after the layout, so a node that pairs leaves behind the
        // box it actually occupied on the frame it was last seen.
        self.note_paired_boxes();
        // 03 §1.4: the scores' pages for the painter, and 06 §1.5: what each
        // engraving came to, for the server.
        let scored = self.settle_scores();
        self.pending.extend(scored);
        if settled {
            let asked = self.window_events();
            self.pending.extend(asked);
        } else {
            // Still moving. A drag that has outrun the rows it holds would
            // show placeholders until it stopped; it asks for the rows it
            // is about to need instead, throttled, and the settle below
            // then finds nothing new to ask.
            let outran = self.window_outrun_events(now);
            self.pending.extend(outran);
            if self.scroll_anim.is_none() && !self.layout.windowed_lists().is_empty() {
                // Come back when it has.
                settle_due = Some(self.scroll_touched.map_or(now, |t| t + WINDOW_SETTLE));
            }
        }
        let layout_ms = t_layout.elapsed().as_secs_f64() * 1e3;
        self.redraw = false;
        let now = self.now;
        // A transition that has run its course paints its final colours
        // this frame -- the record's own, with no clock on them.
        self.anims.retain(|(ix, a)| !a.done(now) && self.session.node(*ix).is_some());
        self.movers.retain(|(ix, m)| !m.done(now) && self.session.node(*ix).is_some());
        let movers: Vec<(NodeIx, eui_render::Mover)> = self.movers.iter().map(|(ix, m)| (*ix, m.to_paint(now))).collect();
        let anims: Vec<(NodeIx, GpuAnim)> = self.anims.iter().map(|(ix, a)| (*ix, a.to_gpu(now))).collect();
        // A glide the vertex stage carries (04 §7): the content starts as
        // far from where the layout put it as the landing is from where
        // the glide began.
        let glides: Vec<(NodeIx, Glide)> = self
            .scroll_anim
            .filter(|a| a.gpu && a.armed)
            .map(|a| {
                let from = (a.to.0.round() - a.from.0, a.to.1.round() - a.from.1);
                (a.node, Glide { from, t0: -now.saturating_duration_since(a.start).as_secs_f32(), dur: a.duration.as_secs_f32(), smooth: a.smooth })
            })
            .into_iter()
            .collect();
        let editing = self.editing();
        // Hold, then fade: while it is held there is nothing to redraw
        // until the fade starts, so come back then rather than every frame
        // of the wait.
        let bars = self.scrollbars();
        if let Some((_, at)) = self.scrolled {
            let due = if self.now.saturating_duration_since(at) <= BAR_HOLD { at + BAR_HOLD } else { self.now + SPIN_FRAME };
            self.next_due = Some(self.next_due.map_or(due, |d| d.min(due)));
        }
        trace(|| format!("paint: focused={:?} editing={editing:?}", self.focused.and_then(|f| self.session.node(f)).map(|n| n.id)));
        // A sheet that grew or emptied itself part way through the paint has
        // moved every glyph packed before it, and the quads already built
        // this frame name where those used to be. Painted once more, then:
        // the generation is new, so nothing cached is reused, and what the
        // frame needs is packed afresh. Once, because a frame that needs
        // more glyphs than the largest sheet holds would only empty it
        // again, and its last glyphs are the most it can show.
        let mut highlights = self.find_highlights();
        highlights.extend(self.selection_highlights());
        let mut tries = 0;
        let mut list = loop {
            let generation = self.atlas.generation();
            let list = paint(&mut Scene {
                session: &self.session,
                layout: &self.layout,
                theme: &self.resolved,
                text: &mut self.text,
                atlas: &mut self.atlas,
                images: &self.images,
                scale: self.scale,
                size: (device_w, device_h),
                focus: if self.focus_visible { self.focused } else { None },
                anims: &anims,
                movers: &movers,
                glides: &glides,
                cache: &mut self.paint_cache,
                editing,
                highlights: &highlights,
                now: self.now.saturating_duration_since(self.epoch).as_secs_f32(),
                // 08 §3: without the grant the painter never builds a scene, so
                // there is no target, no fetch and nothing compiled -- not a
                // check that fails, a path that is not taken.
                scenes_allowed: self.granted & caps::SCENE != 0,
                scrollbar_hot: self.pointer.dragging_thumb.map(|(s, _)| s).or(self.pointer.over_scrollbar),
                scrollbars: &bars,
                scores: &self.score_paint,
            });
            tries += 1;
            if self.atlas.generation() == generation || tries > 1 {
                break list;
            }
            self.paint_cache.clear();
        };
        self.splice_departing(&mut list, now, (device_w, device_h));
        if list.wants_frame && self.next_due.is_none() {
            self.next_due = Some(now + SPIN_FRAME);
        }
        // What the accessibility tree is built from: the tree, its boxes, and
        // the focus. A frame that moved none of them — a transition drawn on
        // the CPU, a caret blinking — leaves the tree a screen reader has.
        if relaid || self.session.is_dirty() || self.focused != self.access_focus {
            self.access_serial = self.access_serial.wrapping_add(1).max(1);
            self.access_focus = self.focused;
        }
        self.session.clear_all_dirty();
        let text_stats = self.text.stats();
        trace(|| {
            let st = self.layout.stats();
            let layout =
                if relaid { format!("layout {layout_ms:.1} ms ({} measures, {} memo hits, {} rows measured)", st.measures, st.memo_hits, st.rows_measured) } else { "layout cached".to_owned() };
            let was = self.last_text_stats;
            let (pc, pw) = (self.paint_cache.stats(), self.last_paint_stats);
            format!(
                "paint: {layout}, paint {:.1} ms, {} quads, text this frame: {} hits, {} misses, {} reused, {} evicted; retained: {} as were, {} moved, {} rebuilt",
                t_layout.elapsed().as_secs_f64() * 1e3 - layout_ms,
                list.quads.len(),
                text_stats.hits.saturating_sub(was.hits),
                text_stats.misses.saturating_sub(was.misses),
                text_stats.reused.saturating_sub(was.reused),
                text_stats.evictions.saturating_sub(was.evictions),
                pc.hits.saturating_sub(pw.hits),
                pc.translated.saturating_sub(pw.translated),
                pc.rebuilt.saturating_sub(pw.rebuilt),
            )
        });
        self.last_text_stats = text_stats;
        self.last_paint_stats = self.paint_cache.stats();
        let moving = !self.nothing_on_the_clock();
        self.next_due = if self.anims.is_empty() && !moving && self.scroll_anim.is_none() && !list.wants_frame {
            None
        } else if self.scroll_anim.is_some() {
            // A glide at sixty, not a hundred and twenty-five. Every frame
            // of it lays the page out again — the rows a windowed list
            // shows move with the offset — and presents; on a display that
            // refreshes at 120 Hz an 8 ms cadence asked for both twice as
            // often as the eye needs, and a glide through the docs dialog
            // was a fifth of a core on macOS.
            Some(now + Duration::from_millis(16))
        } else if self.anims.is_empty() && !moving {
            // Only a spin: half the frames a transition gets. A revolution
            // is 1.2 s (03 §5), which is 12° a frame at thirty — smooth —
            // and thirty frames is half the work of sixty, on a display
            // that would otherwise be asked for a hundred and twenty.
            //
            // A scene is the exception, and it earns it: 33 ms of a cube
            // turning is visibly stepped in a way a spinner at the same
            // cadence is not. The interval comes off the list itself, so
            // the window can keep it while repeating a `gpu_only` frame
            // without asking the driver anything.
            let scene_frame = list.scenes.iter().filter(|s| s.flags & eui_render::SCENE_ANIMATED != 0 && s.fps > 0).map(|s| Duration::from_millis(1000 / u64::from(s.fps.clamp(1, 60)))).min();
            Some(now + scene_frame.map_or(SPIN_FRAME, |d| d.min(SPIN_FRAME)))
        } else {
            Some(now + Duration::from_millis(16))
        };
        let wake_due = self.wakes.iter().map(|(_, _, at)| *at).min();
        // The same for a node that asked where the machine is: without it
        // the list outlives the interval, the cached frame is handed back
        // instead of a real paint, and the event that was due is never
        // looked for. A clock nobody winds is not a clock.
        let locate_due = self.fix.and_then(|_| self.locators.iter().map(|(_, _, at)| *at).min());
        // And the same again for a field that has been typed into (06 §2).
        // This one is the easiest of the three to get half right: a keystroke
        // sets `touched`, this frame clears it, and 300 ms later the field is
        // untouched — so the deadline has to reach `until` as well as
        // `next_due`, or the cached list is handed back and the `change` is
        // never looked for. `others` feeds both, which is the whole of it.
        let change_due = self.edits.values().filter_map(|e| e.typed_at).min().map(|t| t + CHANGE_IDLE);
        let others = [settle_due, self.video_due, self.viewport_due, wake_due, locate_due, change_due, self.caret_due, self.score_edit_due];
        for due in others.into_iter().flatten() {
            self.next_due = Some(self.next_due.map_or(due, |d| d.min(due)));
        }
        // What this list cannot say for itself. A transition of the blur
        // is interpolated here, frame by frame, and a scroll in flight
        // moves the offset the layout bakes in: either one makes the next
        // frame a different list. Otherwise the list is the frame until
        // the last transition in it ends or the next timer fires -- the
        // colours between are the vertex stage's, from the list's own
        // clock, as a spin's angle is -- so the window can draw it again
        // without asking for it, at the transition's cadence, the spin's,
        // or not at all. Anything that reaches the driver puts an end to
        // that, because it may change what the tree paints.
        let cpu_owed = self.anims.iter().any(|(_, a)| !a.gpu()) || self.scroll_anim.is_some_and(|a| !a.gpu) || list.cpu_bound;
        let motion_end = self
            .anims
            .iter()
            .map(|(_, a)| a.start + a.duration)
            .chain(self.movers.iter().filter(|(_, m)| m.held.is_none()).map(|(_, m)| m.start + m.duration))
            .chain(self.departing.as_ref().filter(|d| d.go.held.is_none()).map(|d| d.go.start + d.go.duration))
            .chain(self.scroll_anim.map(|a| a.start + a.duration))
            .max();
        // A sound or a picture playing reports its position four times a
        // second (03 §7, §8), from a paint: the list holds until the next
        // report, whenever the window next draws it, and no frame is asked
        // for on its account -- that would be a wake-up a playing tab did
        // not have before.
        #[cfg(any(feature = "audio", feature = "video"))]
        let report_due = {
            #[cfg(feature = "audio")]
            let has_audio = !self.mixer.is_empty();
            #[cfg(not(feature = "audio"))]
            let has_audio = false;
            #[cfg(feature = "video")]
            let has_video = !self.players.is_empty();
            #[cfg(not(feature = "video"))]
            let has_video = false;
            (has_audio || has_video).then(|| self.audio_reported.map_or(now, |t| t + Duration::from_millis(250)))
        };
        #[cfg(not(any(feature = "audio", feature = "video")))]
        let report_due: Option<Instant> = None;
        // A decode in flight reaches the driver on its own, not through a
        // request, so nothing would end the repeat when it lands: the list
        // holds only until the next time the driver looks for it. Without
        // this a worker's picture, handed over while the page was still,
        // was never collected — every paint after it was the last list
        // again, answered by the window without asking.
        let decode_due = self.decoder.busy().then(|| now + crate::decode::DECODE_POLL);
        let until = others.into_iter().flatten().chain(report_due).chain(motion_end).chain(decode_due).min();
        let cadence = if !self.anims.is_empty() || moving || self.scroll_anim.is_some() { Some(Duration::from_millis(16)) } else { list.wants_frame.then_some(SPIN_FRAME) };
        list.gpu_only = !cpu_owed;
        list.repeat_until_ms = until.map_or(u32::MAX, |u| u32::try_from(u.saturating_duration_since(now).as_millis()).unwrap_or(u32::MAX));
        list.serial = next_serial();
        let list = Arc::new(list);
        self.cached = (!cpu_owed).then(|| Cached { list: Arc::clone(&list), painted_at: now, until, cadence });
        self.touched = false;
        list
    }
}
