use super::*;

impl Driver {
    // --------------------------------------------------------------- paint

    /// Lay out if needed and produce this frame's draw list for a
    /// `w × h` device-pixel target. Clears the redraw flag.
    pub fn paint(&mut self, device_w: u32, device_h: u32) -> Arc<DrawList> {
        let Some(mut recorder) = self.recorder.take() else {
            return self.paint_inner(device_w, device_h);
        };
        let before = self.relayouts;
        let queued = self.pending.len();
        let start = Instant::now();
        let list = self.paint_inner(device_w, device_h);
        let elapsed = start.elapsed();
        // Worker replies from input and handle_frame have already been
        // observed before the worker queues and drains them. Only include
        // messages that paint itself added here.
        recorder.sent(self.pending.get(queued..).unwrap_or_default());
        if recorder.record(self, elapsed, self.relayouts.saturating_sub(before)) {
            self.recorder = Some(recorder);
        }
        list
    }

    pub(in crate::driver) fn paint_inner(&mut self, device_w: u32, device_h: u32) -> Arc<DrawList> {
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
                if c.target == (device_w, device_h) && c.until.is_none_or(|u| self.now < u) {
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
        // 03 §1.5: the formulas' paths for the painter.
        self.settle_maths();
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
        let report_due = (!self.mixer.is_empty() || !self.players.is_empty()).then(|| self.audio_reported.map_or(now, |t| t + Duration::from_millis(250)));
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
        self.cached = (!cpu_owed).then(|| Cached { target: (device_w, device_h), list: Arc::clone(&list), painted_at: now, until, cadence });
        self.touched = false;
        list
    }

    /// Spec 03 §8: look at the tree's `video` nodes and make the players
    /// agree with what they say. Walks the tree only after something
    /// changed it, like [`Self::sync_audio`].
    pub(in crate::driver) fn sync_video(&mut self) {
        if !self.video_dirty {
            return;
        }
        self.video_dirty = false;
        if self.session.root().is_none() {
            self.players.clear();
            self.movies.clear();
            self.framed.clear();
            self.video_sizes.clear();
            return;
        }
        let known = *self.session.atoms();
        let (a_src, a_playing, a_loop, a_position) = (known.src, known.playing, known.loop_, known.position);
        let mut live: Vec<u32> = Vec::new();
        let mut work: Vec<(u32, Hash, bool, bool, Option<i64>)> = Vec::new();
        for ix in self.session.media().iter().copied() {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            if node.kind != NodeKind::Video {
                continue;
            }
            let prop = |a: Option<u32>| a.and_then(|a| node.prop(a));
            let Some(Value::Asset(hash)) = prop(a_src) else {
                continue;
            };
            live.push(node.id);
            work.push((
                node.id,
                *hash,
                matches!(prop(a_playing), Some(Value::Bool(true))),
                matches!(prop(a_loop), Some(Value::Bool(true))),
                match prop(a_position) {
                    Some(Value::Int(ms)) => Some(*ms),
                    _ => None,
                },
            ));
        }
        self.players.retain(|id, _| live.contains(id));
        // What no node names any more goes: the frames, the size the layout
        // measured it by, and the note that a frame of it is in the sheet.
        // A picture a node still names stays, decoded or refused, so a tree
        // that keeps naming it does not decode it every time it changes.
        let named: HashSet<Hash> = work.iter().map(|w| w.1).collect();
        self.movies.retain(|h, _| named.contains(h));
        self.video_sizes.retain(|h, _| named.contains(h));
        self.framed.retain(|h, _| named.contains(h));
        for (id, hash, playing, looping, position) in work {
            let Some(movie) = self.movie(&hash) else {
                continue;
            };
            let entry = self.players.entry(id).or_insert_with(|| (hash, eui_video::Player::new()));
            // A node pointed at another picture starts that one over.
            if entry.0 != hash {
                *entry = (hash, eui_video::Player::new());
            }
            entry.1.playing = playing;
            entry.1.looping = looping;
            if let Some(ms) = position {
                let seen = self.video_at.get(&id).copied();
                if seen != Some(ms) {
                    self.video_at.insert(id, ms);
                    entry.1.seek(&movie, ms.max(0) as u64);
                }
            }
        }
        self.video_at.retain(|id, _| self.players.contains_key(id));
    }

    /// The decoded picture for a hash, if it has been: the first call hands
    /// it to be decoded and returns `None`. A failure is remembered so a tree
    /// that keeps naming it does not re-decode it every frame.
    pub(in crate::driver) fn movie(&mut self, hash: &Hash) -> Option<Arc<eui_video::Movie>> {
        if let Some(known) = self.movies.get(hash) {
            return known.clone();
        }
        // What the pictures already held leave of the session's room. A
        // picture refused for want of it is remembered as refused while a
        // node names it, like one that will not decode; the next tree that
        // names it after it was let go tries again.
        let held: usize = self.movies.values().flatten().map(|m| m.bytes()).sum();
        let work = crate::decode::Work::Movie { max: self.movie_budget.saturating_sub(held) };
        if !self.decoder.decoding(hash, work) {
            let bytes = self.assets.raw(hash)?;
            // Off this thread: a GIF is every frame composed, and this is
            // called from the paint. It lands in `take_decoded`, which marks
            // the node that names it and syncs the players again.
            self.decoder.submit(*hash, bytes, work);
        }
        None
    }

    /// Spec 03 §8: move every player to `now`, put the frame each one
    /// makes due into the atlas, and say when the next frame is. Returns
    /// the frames a picture's end produced.
    pub(in crate::driver) fn advance_videos(&mut self) -> Vec<Frame> {
        if self.players.is_empty() {
            self.video_clock = None;
            return Vec::new();
        }
        let now = self.now;
        let elapsed = self.video_clock.map_or(0, |t| now.saturating_duration_since(t).as_millis().min(u128::from(u64::MAX)) as u64);
        self.video_clock = Some(now);
        let mut out = Vec::new();
        let mut soonest: Option<u64> = None;
        let mut ids: Vec<u32> = self.players.keys().copied().collect();
        ids.sort_unstable();
        // Several nodes may name the same picture — a feed of cards with
        // one animation on them. They share the decoded frames and the
        // atlas region, so the first of them decides which frame is up;
        // otherwise they would overwrite each other's frame every paint.
        let mut uploaded: Vec<Hash> = Vec::new();
        for id in ids {
            let Some((hash, player)) = self.players.get_mut(&id) else {
                continue;
            };
            let (hash, mut player) = (*hash, player.clone());
            let Some(movie) = self.movies.get(&hash).cloned().flatten() else {
                continue;
            };
            let changed = player.advance(&movie, elapsed);
            let ended = player.take_ended();
            let index = player.index();
            if let Some(next) = player.next_frame_in_ms(&movie) {
                soonest = Some(soonest.map_or(next, |s: u64| s.min(next)));
            }
            if let Some(slot) = self.players.get_mut(&id) {
                slot.1 = player;
            }
            // The first frame of a picture is packed; the ones after it
            // overwrite the same region, so a video costs one region.
            let first_for_picture = !uploaded.contains(&hash);
            uploaded.push(hash);
            let fresh = self.framed.get(&hash) != Some(&index);
            if first_for_picture && (changed || fresh) {
                if let Some(frame) = movie.frames().get(index) {
                    let packed = self.images.get(&hash).is_some();
                    let ok = if packed { self.images.update(&hash, &frame.rgba) } else { self.images.insert(hash, movie.width(), movie.height(), &frame.rgba).is_some() };
                    if ok {
                        self.framed.insert(hash, index);
                        self.redraw = true;
                    }
                }
            }
            if ended {
                if let Some(ix) = self.session.lookup(id) {
                    out.extend(self.emit(ix, EventKind::Ended, Value::Null));
                }
            }
        }
        // Sleep exactly until the next frame is due, and not a moment less.
        self.video_due = soonest.map(|ms| now + Duration::from_millis(ms.max(1)));
        out
    }

    /// Where a video node's picture is, in milliseconds from its start.
    /// The client owns this clock; the server sees it only through
    /// `time_update`.
    pub fn video_position_ms(&self, node: u32) -> Option<u64> {
        self.players.get(&node).map(|(_, p)| p.position_ms())
    }

    /// True while any picture is loaded.
    pub fn video_playing(&self) -> bool {
        self.players.values().any(|(_, p)| p.playing)
    }

    /// Spec 03 §7: look at the tree's `audio` nodes — what they name,
    /// what they should be doing — and make the mixer agree. Cheap when
    /// nothing changed: the walk happens only after a batch or a local
    /// handler touched the tree.
    pub(in crate::driver) fn sync_audio(&mut self) {
        if !self.audio_dirty {
            return;
        }
        self.audio_dirty = false;
        if self.session.root().is_none() {
            self.mixer.retain(&[]);
            self.audio_at.clear();
            self.audio_src.clear();
            self.audio_seq.clear();
            self.note_files.clear();
            self.sounds.clear();
            return;
        }
        let known = *self.session.atoms();
        let (a_src, a_playing, a_volume, a_loop, a_position) = (known.src, known.playing, known.volume, known.loop_, known.position);
        let (a_font, a_notes, a_seq) = (known.soundfont, known.notes, known.notes_seq);
        let mut live: Vec<u32> = Vec::new();
        let mut work: Vec<Sounding> = Vec::new();
        let mut notes_named: HashSet<Hash> = HashSet::new();
        let mut waiting: Vec<Vec<Hash>> = Vec::new();
        for ix in self.session.media().iter().copied() {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            if node.kind != NodeKind::Audio {
                continue;
            }
            let prop = |a: Option<u32>| a.and_then(|a| node.prop(a));
            let font: Vec<Hash> = match prop(a_font) {
                Some(Value::List(parts)) => parts
                    .iter()
                    .filter_map(|v| match v {
                        Value::Asset(h) => Some(*h),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            // A node is a sound or a player of commands, not both (03 §7):
            // with an `src`, its `notes` are not looked at.
            // An edited score's note (03 §1.4 `voice`) plays here in place of
            // the node's own commands, until the server plays one of its own.
            let server_seq = match prop(a_seq) {
                Some(Value::Int(n)) => Some(*n),
                _ => None,
            };
            let local = self.local_notes.get(&node.id).filter(|l| l.server_seq == server_seq).map(|l| (Value::List(l.list.clone()), l.seq));
            let commands = local.as_ref().map(|(v, _)| v).or_else(|| prop(a_notes));
            let (asset, seq) = match (prop(a_src), commands) {
                (Some(Value::Asset(hash)), _) => (*hash, None),
                (None | Some(Value::Null), Some(Value::List(list))) => {
                    let Some(file) = notes_file(list) else {
                        trace(|| format!("audio: node {} has notes that are not MIDI commands", node.id));
                        continue;
                    };
                    let hash = *blake3::hash(&file).as_bytes();
                    self.note_files.entry(hash).or_insert_with(|| Arc::new(file));
                    notes_named.insert(hash);
                    let seq = local.as_ref().map_or(server_seq.unwrap_or(0), |(_, seq)| *seq);
                    (hash, Some(seq))
                }
                // Nothing to play yet. A bank it names is parsed all the
                // same, so the first note does not wait for 30 MB.
                _ => {
                    if !font.is_empty() {
                        waiting.push(font);
                    }
                    continue;
                }
            };
            let control = Control {
                // Commands play when they arrive; `playing` is a recording's.
                playing: seq.is_some() || matches!(prop(a_playing), Some(Value::Bool(true))),
                volume: match prop(a_volume) {
                    Some(Value::Int(v)) => (*v as f32 / 100.0).clamp(0.0, 1.0),
                    Some(Value::Float(v)) => (*v as f32).clamp(0.0, 1.0),
                    _ => 1.0,
                },
                looping: seq.is_none() && matches!(prop(a_loop), Some(Value::Bool(true))),
            };
            let position = match prop(a_position) {
                Some(Value::Int(ms)) if seq.is_none() => Some(*ms),
                _ => None,
            };
            live.push(node.id);
            work.push(Sounding { id: node.id, asset, key: asset, bank: None, font, control, position, seq });
        }
        self.note_files.retain(|h, _| notes_named.contains(h));
        self.mixer.retain(&live);
        self.audio_at.retain(|id, _| live.contains(id));
        self.audio_src.retain(|id, _| live.contains(id));
        self.audio_seq.retain(|id, _| live.contains(id));
        self.audio_level.retain(|id, _| live.contains(id));
        // A MIDI file with a bank that has been parsed is decoded under a
        // key of its own; until the bank is there, it is the file alone,
        // played on the client's voices.
        let mut banks_named: HashSet<Hash> = HashSet::new();
        for parts in waiting {
            let key = bank_key(&parts);
            banks_named.insert(key);
            let _ = self.bank(key, &parts);
        }
        for w in &mut work {
            if w.font.is_empty() {
                continue;
            }
            let bank_key = bank_key(&w.font);
            banks_named.insert(bank_key);
            let Some(bank) = self.bank(bank_key, &w.font) else {
                continue;
            };
            let midi = w.seq.is_some() || self.assets.raw(&w.asset).is_some_and(|b| eui_audio::midi::is_midi(&b));
            if midi {
                let mut h = blake3::Hasher::new();
                h.update(&w.asset);
                h.update(&bank_key);
                w.key = *h.finalize().as_bytes();
                w.bank = Some(bank);
            }
        }
        // Parsed once a session: a bank no node names is kept while there
        // are no more than two, so a player that leaves the tree and comes
        // back does not parse its 30 MB again.
        if self.banks.len() > 2 {
            self.banks.retain(|k, _| banks_named.contains(k));
        }
        // A decoded sound lives as long as a node names it. The mixer has
        // already let go of the sources whose nodes went; this lets go of
        // the samples behind them, which were most of the memory.
        let named: HashSet<Hash> = work.iter().map(|w| w.key).collect();
        self.sounds.retain(|h, _| named.contains(h));
        for Sounding { id, asset, key, bank, control, position, seq, .. } in work {
            let had = self.audio_src.get(&id).copied();
            // Load when the node is new to the mixer, and again when it is
            // pointed at a different asset: same node, another sound. A
            // player of commands loads when its `notes_seq` moves.
            let fresh = match seq {
                Some(seq) => self.audio_seq.get(&id) != Some(&seq),
                None => !self.mixer.has(id) || had.map(|h| h.1) != Some(key),
            };
            if fresh {
                match self.sound(&key, &asset, bank) {
                    Some(sound) => {
                        // The same file, its bank arrived: carry on from
                        // where the client's own voices had got to.
                        let carry = if seq.is_none() && had.is_some_and(|h| h.0 == asset) { self.mixer.position_ms(id) } else { None };
                        if !self.mixer.load(id, sound) {
                            trace(|| format!("audio: node {id} refused, {} sources already", self.mixer.len()));
                            continue;
                        }
                        self.audio_src.insert(id, (asset, key));
                        if let Some(seq) = seq {
                            self.audio_seq.insert(id, seq);
                        }
                        match carry {
                            Some(ms) => self.mixer.seek(id, ms),
                            // A new sound starts at its own beginning; the
                            // position the tree carries is applied below
                            // only when it changed, which a fresh source
                            // has not.
                            None => {
                                self.audio_at.remove(&id);
                            }
                        }
                    }
                    // Not fetched yet, or it failed: the node stays silent.
                    None => continue,
                }
            }
            self.mixer.control(id, control);
            if let Some(ms) = position {
                if self.audio_at.get(&id) != Some(&ms) {
                    self.audio_at.insert(id, ms);
                    self.mixer.seek(id, ms.max(0) as u64);
                }
            }
        }
    }

    /// The decoded sound under `key`, if it has been: the first call hands
    /// `asset`'s bytes to be decoded — with `bank`, when it is a MIDI file
    /// to be played on one — and returns `None`. A sound that will not
    /// decode is remembered as such, so a tree that keeps naming it does
    /// not re-decode it every frame.
    pub(in crate::driver) fn sound(&mut self, key: &Hash, asset: &Hash, bank: Option<Arc<eui_audio::midi::Bank>>) -> Option<Arc<eui_audio::Sound>> {
        if let Some(known) = self.sounds.get(key) {
            return known.clone();
        }
        let held: usize = self.sounds.values().flatten().map(|s| s.bytes()).sum();
        let work = crate::decode::Work::Sound { max: self.sound_budget.saturating_sub(held) };
        if !self.decoder.decoding(key, work) {
            let bytes = self.note_files.get(asset).cloned().or_else(|| self.assets.raw(asset))?;
            // Off this thread, and out from under the lock the audio
            // callback takes: a sound playing while another decodes keeps
            // playing. It lands in `take_decoded`, which syncs the mixer.
            self.decoder.submit_with(*key, bytes, work, bank);
        }
        None
    }

    /// The bank whose parts are `parts`, once parsed. The first call with
    /// every part fetched hands their concatenation to the decoder; a
    /// part that failed, or a bank past [`eui_audio::midi::MAX_SOUNDFONT_BYTES`],
    /// is remembered as no bank, and the client's voices play.
    pub(in crate::driver) fn bank(&mut self, key: Hash, parts: &[Hash]) -> Option<Arc<eui_audio::midi::Bank>> {
        if let Some(known) = self.banks.get(&key) {
            return known.clone();
        }
        if self.decoder.decoding(&key, crate::decode::Work::Bank) {
            return None;
        }
        // A part that failed is not a bank that failed: the store asks
        // for it again (`asset_retry`), and a bank remembered as none on
        // its first miss would stay none after the retry brought it.
        if let Some(why) = parts.iter().find_map(|p| self.assets.failure(p)) {
            trace(|| format!("audio: soundfont waits, a part failed ({why}); the client's own voices play meanwhile"));
            return None;
        }
        let mut bytes = Vec::new();
        for part in parts {
            let Some(raw) = self.assets.raw(part) else {
                trace(|| format!("audio: soundfont waits for part {}", &crate::assets::hex(part)[..8]));
                return None;
            };
            if bytes.len().saturating_add(raw.len()) > eui_audio::midi::MAX_SOUNDFONT_BYTES {
                eprintln!("eui: soundfont: past {} MiB; the client's own voices play instead", eui_audio::midi::MAX_SOUNDFONT_BYTES >> 20);
                self.banks.insert(key, None);
                return None;
            }
            bytes.extend_from_slice(&raw);
        }
        trace(|| format!("audio: soundfont of {} parts, {} kB, handed to the decoder", parts.len(), bytes.len() / 1024));
        self.decoder.submit(key, Arc::new(bytes), crate::decode::Work::Bank);
        None
    }

    /// Mix the sounds that are playing into `out`, `channels` samples a
    /// frame at `rate` frames a second. Called by the window's audio
    /// thread — the only part of the driver another thread reaches — and
    /// returns the frames a source's end produced, to send.
    pub fn fill_audio(&mut self, out: &mut [f32], channels: u16, rate: u32) -> Vec<Frame> {
        if self.mixer.rate() != rate {
            self.mixer.set_rate(rate);
        }
        let ended = self.mixer.fill(out, channels);
        let mut frames = Vec::new();
        for id in ended {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            frames.extend(self.emit(ix, EventKind::Ended, Value::Null));
        }
        frames
    }

    /// Bytes of decoded sound and of decoded moving pictures this session
    /// holds, in that order: what spec 10's two session ceilings are
    /// measured against.
    pub fn media_bytes(&self) -> (usize, usize) {
        (self.sounds.values().flatten().map(|s| s.bytes()).sum(), self.movies.values().flatten().map(|m| m.bytes()).sum())
    }

    /// Lower the two session ceilings on decoded media, so a test can reach
    /// them with a sound of a few hundred bytes rather than 256 MiB of one.
    #[doc(hidden)]
    pub fn set_media_budgets(&mut self, sound: usize, movie: usize) {
        self.sound_budget = sound.min(MAX_SOUND_BYTES);
        self.movie_budget = movie.min(MAX_MOVIE_BYTES);
    }

    /// True while any sound is playing: the window keeps its device open
    /// and its buffer fed only then.
    pub fn audio_playing(&self) -> bool {
        !self.mixer.is_empty()
    }

    /// Spec 03 §7 and §8: `time_update` for the sounds and pictures whose
    /// node asks for it, at most four a second — a progress bar's input.
    pub(in crate::driver) fn time_updates(&mut self) -> Vec<Frame> {
        if self.mixer.is_empty() && self.players.is_empty() {
            return Vec::new();
        }
        let now = self.now;
        if self.audio_reported.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(250)) {
            return Vec::new();
        }
        let playing: Vec<u32> = self
            .session
            .media()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.kind == NodeKind::Audio && n.handler(EventKind::TimeUpdate).is_some())
            .map(|n| n.id)
            .filter(|id| self.mixer.playing(*id))
            .collect();
        // The same for pictures: the node asks, the client answers.
        let moving: Vec<(u32, u64, u64)> = {
            self.session
                .media()
                .iter()
                .filter_map(|ix| self.session.node(*ix))
                .filter(|n| n.kind == NodeKind::Video && n.handler(EventKind::TimeUpdate).is_some())
                .filter_map(|n| {
                    let (hash, player) = self.players.get(&n.id)?;
                    let movie = self.movies.get(hash)?.as_ref()?;
                    player.playing.then(|| (n.id, player.position_ms(), movie.duration_ms()))
                })
                .collect()
        };
        // Not `playing`: a source that paused or ended owes its meter one
        // last zero. `fill` skips a stopped source, so its peak drains to
        // nothing and the bar falls once, which is what an instrument does.
        let metered: Vec<u32> = self
            .session
            .media()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.kind == NodeKind::Audio && n.handler(EventKind::Level).is_some())
            .map(|n| n.id)
            .filter(|id| self.mixer.has(*id))
            .collect();
        if playing.is_empty() && moving.is_empty() && metered.is_empty() {
            return Vec::new();
        }
        self.audio_reported = Some(now);
        let mut out = Vec::new();
        for id in playing {
            let (Some(ix), Some(at), Some(len)) = (self.session.lookup(id), self.mixer.position_ms(id), self.mixer.duration_ms(id)) else {
                continue;
            };
            out.extend(self.emit(ix, EventKind::TimeUpdate, Value::List(vec![Value::Int(at as i64), Value::Int(len as i64)])));
        }
        for (id, at, len) in moving {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            out.extend(self.emit(ix, EventKind::TimeUpdate, Value::List(vec![Value::Int(at as i64), Value::Int(len as i64)])));
        }
        // Drain every metered source even when nothing is sent for it:
        // a peak left in place is a spike that surfaces later, under a
        // sound that was never that loud.
        for id in metered {
            let Some(peak) = self.mixer.take_peak(id) else {
                continue;
            };
            let pair = (level_pct(peak.0), level_pct(peak.1));
            if self.audio_level.get(&id) == Some(&pair) {
                continue;
            }
            self.audio_level.insert(id, pair);
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            out.extend(self.emit(ix, EventKind::Level, Value::List(vec![Value::Int(pair.0), Value::Int(pair.1)])));
        }
        out
    }

    /// Spec 06 §1.1: the nodes that asked to be woken.
    ///
    /// A node carrying a `wake` prop (milliseconds) and a `wake` handler
    /// is sent one `wake` event every period for as long as it carries
    /// both — the only event nobody caused, and the only way an
    /// application can watch something that moves without it. The period
    /// has a floor and the count a ceiling ([`MIN_WAKE_MS`],
    /// [`MAX_WAKES`]): a server that asks for a thousand clocks gets four,
    /// slowly.
    ///
    /// A clock already running keeps its phase across re-renders: only a
    /// node that was not waking before, or whose period changed, is armed
    /// afresh.
    pub(in crate::driver) fn wake_events(&mut self) -> Vec<Frame> {
        if self.wake_dirty {
            self.wake_dirty = false;
            self.collect_wakes();
        }
        if self.wakes.is_empty() {
            return Vec::new();
        }
        let now = self.now;
        let mut out = Vec::new();
        let mut due: Vec<u32> = Vec::new();
        for (id, period, at) in self.wakes.iter_mut() {
            if *at <= now {
                due.push(*id);
                // From now, not from the missed instant: a window that was
                // not painted for a second does not owe five events.
                *at = now + *period;
            }
        }
        for id in due {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            out.extend(self.emit(ix, EventKind::Wake, Value::Null));
        }
        out
    }

    /// Spec 06 §1.2: the nodes that asked where the machine is, answered on
    /// their own interval from the freshest fix the window handed over.
    ///
    /// Four things must all hold, and every one of them is checked here:
    /// the `location` capability was granted, the window has the input, a
    /// fix exists, and the node's interval has elapsed. Without the first
    /// there is no list to walk — a capability that was not granted has no
    /// code path, and the tree is not even read for it.
    pub(in crate::driver) fn location_events(&mut self) -> Vec<Frame> {
        if self.granted & caps::LOCATION == 0 {
            self.locators.clear();
            return Vec::new();
        }
        if self.locate_dirty {
            self.locate_dirty = false;
            self.collect_locators();
        }
        if self.locators.is_empty() || !self.in_front {
            return Vec::new();
        }
        let Some(fix) = self.fix else { return Vec::new() };
        let now = self.now;
        let mut due: Vec<u32> = Vec::new();
        for (id, period, at) in self.locators.iter_mut() {
            if *at <= now {
                due.push(*id);
                // From now, as a wake is: a window that was not painted for
                // a minute does not owe sixty fixes.
                *at = now + *period;
            }
        }
        let [lat, lon, accuracy] = fix.coarse();
        let mut out = Vec::new();
        for id in due {
            let Some(ix) = self.session.lookup(id) else { continue };
            out.extend(self.emit(ix, EventKind::Location, Value::List(vec![Value::Float(lat), Value::Float(lon), Value::Float(accuracy)])));
        }
        out
    }

    /// Walk the tree for the nodes that asked where the machine is. The
    /// twin of [`Self::collect_wakes`], down to keeping the phase of the
    /// ones already running.
    pub(in crate::driver) fn collect_locators(&mut self) {
        if self.session.root().is_none() {
            self.locators.clear();
            return;
        }
        let Some(atom) = self.session.atoms().locate else {
            self.locators.clear();
            return;
        };
        let now = self.now;
        let asked: Vec<(u32, Duration)> = self
            .session
            .locators()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.handler(EventKind::Location).is_some())
            .filter_map(|n| match n.prop(atom) {
                Some(Value::Int(ms)) if *ms > 0 => Some((n.id, Duration::from_millis((*ms as u64).max(MIN_LOCATE_MS)))),
                _ => None,
            })
            .take(MAX_LOCATORS)
            .collect();
        let old = std::mem::take(&mut self.locators);
        self.locators = asked
            .into_iter()
            .map(|(id, period)| {
                let kept = old.iter().find(|(o, p, _)| *o == id && *p == period).map(|(_, _, at)| *at);
                (id, period, kept.unwrap_or(now))
            })
            .collect();
    }

    /// Walk the tree for the nodes that ask to be woken, keeping the phase
    /// of the ones already running.
    pub(in crate::driver) fn collect_wakes(&mut self) {
        if self.session.root().is_none() {
            self.wakes.clear();
            return;
        }
        let Some(atom) = self.session.atoms().wake else {
            self.wakes.clear();
            return;
        };
        let now = self.now;
        let asked: Vec<(u32, Duration)> = self
            .session
            .wakers()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.handler(EventKind::Wake).is_some())
            .filter_map(|n| match n.prop(atom) {
                Some(Value::Int(ms)) if *ms > 0 => Some((n.id, Duration::from_millis((*ms as u64).max(MIN_WAKE_MS)))),
                _ => None,
            })
            .take(MAX_WAKES)
            .collect();
        let old = std::mem::take(&mut self.wakes);
        self.wakes = asked
            .into_iter()
            .map(|(id, period)| {
                let kept = old.iter().find(|(o, p, _)| *o == id && *p == period).map(|(_, _, at)| *at);
                (id, period, kept.unwrap_or(now + period))
            })
            .collect();
    }

    /// Spec 04 §7.1: for every windowed list laid out this frame, the rows
    /// in view plus a viewport of margin; emitted as `window` when the
    /// range differs from the one last reported for that node.
    /// A score's content box: its origin and its width, where the music is
    /// laid out and where a press is measured from.
    pub(in crate::driver) fn score_box(&self, ix: NodeIx) -> Option<(f32, f32, f32)> {
        let rect = self.layout.rect(ix)?;
        let node = self.session.node(ix)?;
        let (l, t, r) = match self.layout.style_for(node.owner, node.style) {
            Some(st) => (st.border.l + st.padding.l, st.border.t + st.padding.t, st.border.r + st.padding.r),
            None => (0.0, 0.0, 0.0),
        };
        Some((rect.x + l, rect.y + t, (rect.w - l - r).max(0.0)))
    }

    /// Spec 03 §1.4 and 06 §1.5, after a layout: each score's page as the
    /// painter draws it, rebuilt only when its engraving, its page or what
    /// colours it changed; and a `score_info` for each engraving a score with
    /// that handler has not reported yet.
    pub(in crate::driver) fn settle_scores(&mut self) -> Vec<Frame> {
        let mut out = Vec::new();
        let known = *self.session.atoms();
        let mut seen: Vec<u32> = Vec::with_capacity(self.session.scores().len());
        for ix in self.session.scores().to_vec() {
            let Some(id) = self.session.node(ix).map(|n| n.id) else { continue };
            let Some((_, _, width)) = self.score_box(ix) else { continue };
            let Some(props) = self.session.score_props(ix) else { continue };
            let page_index = props.page_index;
            let engraving = self.scores.engraving(&props, width);
            drop(props);
            seen.push(id);
            let node = self.session.node(ix);
            let prop = |a: Option<u32>| a.and_then(|a| node.and_then(|n| n.prop(a)));
            let (ink, marks, lit) = (prop(known.colour).cloned().unwrap_or_else(|| Value::Str("text.default".into())), prop(known.marks).cloned(), prop(known.lit).cloned());
            // 03 §1.4: the note of a chord the arrows move is the one that
            // shows, on a score the client edits.
            let active = self.editing_score(ix).map(|(_, selected)| (selected, node.and_then(|n| self.score_heads.get(&(n.owner, n.id))).filter(|(item, _)| *item == selected).map(|(_, d)| *d)));
            let looks = {
                use std::hash::{Hash as _, Hasher as _};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{ink:?}{marks:?}{lit:?}{active:?}").hash(&mut h);
                h.finish()
            };
            let page = engraving.page_shown(page_index);
            let built_from = (engraving.serial, page, looks);
            if self.score_painted.get(&id) != Some(&built_from) {
                let paths = Arc::new(crate::score::page_paths(&engraving, page_index, &ink, marks.as_ref(), lit.as_ref(), active));
                self.score_paint.retain(|(n, _)| *n != id);
                self.score_paint.push((id, paths));
                self.score_painted.insert(id, built_from);
            }
            // 06 §1.5: music with edits not yet reported is not the
            // server's to hear about; its engraving is reported once they
            // are, and the server's own `src` for it is the same engraving.
            let edited = node.is_some_and(|n| self.score_edits.contains_key(&(n.owner, n.id)));
            if !edited && self.score_infos.get(&id) != Some(&engraving.serial) && self.target(ix, EventKind::ScoreInfo).is_some() {
                self.score_infos.insert(id, engraving.serial);
                out.extend(self.emit(ix, EventKind::ScoreInfo, crate::score::info_payload(&engraving)));
            }
        }
        // A formula's paths share the list (03 §1.5): `settle_maths` keeps
        // those.
        self.score_paint.retain(|(n, _)| seen.contains(n) || self.math_painted.contains_key(n));
        self.score_painted.retain(|n, _| seen.contains(n));
        self.score_infos.retain(|n, _| seen.contains(n));
        out
    }

    /// Spec 03 §1.5: each `math` node's formula as the painter draws it, in
    /// its colour, built again only when the formula or the colour changed.
    /// The formula is the one layout measured: the same props at the
    /// node's own font size find it kept.
    pub(in crate::driver) fn settle_maths(&mut self) {
        let known = *self.session.atoms();
        let mut seen: Vec<u32> = Vec::with_capacity(self.session.maths().len());
        for ix in self.session.maths().to_vec() {
            let Some(node) = self.session.node(ix) else { continue };
            let id = node.id;
            let ink = known.colour.and_then(|a| node.prop(a)).cloned().unwrap_or_else(|| Value::Str("text.default".into()));
            let size = eui_layout::Style::resolve(&self.session.style_of(ix), &self.resolved).font.size;
            let Some(formula) = self.session.math_props(ix, size).and_then(|p| self.maths.formula(&p)) else { continue };
            seen.push(id);
            let looks = {
                use std::hash::{Hash as _, Hasher as _};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{ink:?}").hash(&mut h);
                h.finish()
            };
            let built_from = (Arc::as_ptr(&formula) as usize, looks);
            if self.math_painted.get(&id) != Some(&built_from) {
                let paths = Arc::new(crate::math::paths(&formula, &ink));
                self.score_paint.retain(|(n, _)| *n != id);
                self.score_paint.push((id, paths));
                self.math_painted.insert(id, built_from);
            }
        }
        let scores = self.session.scores().iter().filter_map(|ix| self.session.node(*ix).map(|n| n.id)).collect::<Vec<_>>();
        self.score_paint.retain(|(n, _)| seen.contains(n) || scores.contains(n));
        self.math_painted.retain(|n, _| seen.contains(n));
    }

    /// Spec 06 §1.5: where in the music a press, a move while pressed or a
    /// release on a score landed, for the nearest `score_pick` handler. A
    /// score with no music — refused, or not engraved — sends nothing.
    pub(in crate::driver) fn score_pick(&mut self, from: NodeIx, phase: i64, x: f32, y: f32, button: u8) -> Vec<Frame> {
        let Some((target, _)) = self.target(from, EventKind::ScorePick) else {
            return Vec::new();
        };
        if self.session.node(target).map(|n| n.kind) != Some(NodeKind::Score) {
            return Vec::new();
        }
        let Some((bx, by, width)) = self.score_box(target) else {
            return Vec::new();
        };
        let Some(props) = self.session.score_props(target) else {
            return Vec::new();
        };
        let page_index = props.page_index;
        let engraving = self.scores.engraving(&props, width);
        drop(props);
        let (lx, ly) = (x - bx, y - by);
        let Some(p) = crate::score::pick(&engraving, page_index, lx, ly) else {
            return Vec::new();
        };
        let payload = crate::score::pick_payload(phase, button, &p, lx, ly);
        self.emit(target, EventKind::ScorePick, payload)
    }
}
