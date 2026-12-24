use super::*;

impl Driver {
    // ---------------------------------------------------------- transitions

    /// Spec 03 §5: every style change whose new record asks for a transition
    /// becomes an animation from the old record's colours — or, if the node
    /// was already mid-transition, from wherever it visibly is.
    pub(in crate::driver) fn note_style_changes(&mut self) {
        for (ix, old) in self.session.take_style_changes() {
            if self.session.node(ix).is_none() {
                continue;
            }
            let new = self.session.style_of(ix);
            let Some(ms) = new.transition.checked_sub(1).and_then(|i| self.resolved.motion.get(usize::from(i))) else {
                continue;
            };
            let to = colors_of(&self.session, &self.resolved, &new);
            let mut from = match self.anims.iter().position(|(n, _)| *n == ix) {
                Some(i) => self.anims.remove(i).1.at(self.now),
                None => self.session.style(old).map_or(to, |r| colors_of(&self.session, &self.resolved, r)),
            };
            // 03 §5: a change of `bg` to or from a gradient does not ease its
            // colours. The gradient end resolves to no colour here, and
            // leaving it so would fade the solid end up from transparent.
            let old_gradient = self.session.style(old).is_some_and(|r| r.bg.is_gradient());
            if old_gradient || new.bg.is_gradient() {
                from.bg = to.bg;
                from.fg = to.fg;
                from.border = to.border;
            }
            self.anims.push((ix, Anim { from, to, start: self.now, duration: Duration::from_millis(u64::from(*ms)), curve: eui_theme::Curve::STANDARD }));
            self.next_due = Some(self.now);
            self.redraw = true;
        }
    }

    /// Spec 03 §5: a node grafted with `animation` = `enter` arrives from
    /// nothing — transparent, unblurred — and reaches its own record over
    /// its `transition` duration, or `motion.base` when it names none.
    ///
    /// This is the only thing a mount animates, and it has to be asked for.
    /// A node that is restyled mid-entrance is left to `note_style_changes`,
    /// which picks the animation up from wherever it visibly is.
    /// Drop what is keyed by the id of a node the tree no longer has.
    ///
    /// These four hang off the server's node id rather than an index, so
    /// nothing prunes them when the node goes: until now only `start_over`
    /// emptied them, and a mount is once a session. Under a navigator a page
    /// leaves on every interaction, and the entries of every list and every
    /// player it held stay behind for the life of the socket.
    ///
    /// Against the reference server that is a leak and nothing worse, because
    /// its ids only ever count up (`fresh_id`). 02 §4 permits a server to
    /// reuse an id once its node is gone, though, and against one that does,
    /// a stale entry is not merely wasted space — it is this client's answer
    /// about whichever later node was given the same number. Pruned exactly
    /// as `edits` is, a line above the call.
    pub(in crate::driver) fn forget_released(&mut self) {
        self.windows.retain(|id, _| self.session.lookup(*id).is_some());
        self.video_at.retain(|id, _| self.session.lookup(*id).is_some());
        self.audio_at.retain(|id, _| self.session.lookup(*id).is_some());
        self.audio_src.retain(|id, _| self.session.lookup(*id).is_some());
        self.audio_seq.retain(|id, _| self.session.lookup(*id).is_some());
    }

    /// Put the page that has left back into the frame, on its way out.
    ///
    /// Its quads are added whole and given a transform slot of their own, so
    /// the list is right for every frame of the leaving and not just this
    /// one: the vertex stage moves them from the clock the window hands it,
    /// nothing is walked again, and across a worker's pipe nothing more is
    /// sent. Which is the same bargain a spin, a transition and a glide all
    /// strike, one subtree larger.
    pub(in crate::driver) fn splice_departing(&mut self, list: &mut DrawList, now: Instant, device: (u32, u32)) {
        let Some(d) = self.departing.as_ref() else { return };
        // Let it go rather than draw it wrong. A grown or cleared atlas has
        // handed every glyph in it a different place, and a resized window
        // has nowhere to put a picture of the old one.
        if d.go.done(now) || d.atlas != self.atlas.generation() || d.size != (self.size.w.max(0.0) as u32, self.size.h.max(0.0) as u32) {
            self.departing = None;
            return;
        }
        if list.xforms.len() >= eui_render::MAX_XFORMS {
            return;
        }
        let s = self.scale;
        let dev = |v: [f32; 4]| [v[0] * s, v[1] * s, v[2], v[3]];
        let pivot = [device.0 as f32 / 2.0, device.1 as f32 / 2.0, 0.0, 0.0];
        let m = d.go.to_paint(now);
        list.xforms.push(eui_render::Xform { from: dev(m.from), to: dev(m.to), clock: [m.t0, m.dur, m.curve as f32, 0.0], pivot });
        let Ok(slot) = u32::try_from(list.xforms.len()) else { return };
        let first = u32::try_from(list.quads.len()).unwrap_or(u32::MAX);
        let count = u32::try_from(d.quads.len()).unwrap_or(0);
        if count == 0 {
            return;
        }
        let flag = slot << eui_render::XFORM_SHIFT;
        list.quads.extend(d.quads.iter().map(|q| {
            let mut q = *q;
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "params[2] is a small flag bitfield carried as a float")]
            let flags = q.params[2] as u32;
            // It kept whatever slot it had when it was painted, and that
            // slot belonged to a list that is gone. The page it is now part
            // of is the only thing left moving it.
            q.params[2] = ((flags & !eui_render::XFORM_MASK) | flag) as f32;
            q
        }));
        let clip = u32::try_from(list.clips.len()).unwrap_or(0);
        list.clips.push(d.clip);
        let run = eui_render::Run { clip, chain: 0, first, count, scene: 0 };
        // A pop uncovers what was beneath, so the page leaving is drawn last
        // and is on top; a push covers it, so it goes first and the arriving
        // page is drawn over it. Runs are drawn in order, and putting one at
        // the front means every other run's instances have moved along by
        // the count.
        if d.over {
            list.runs.push(run);
        } else {
            // Everything already in the list is drawn over it, so it has to
            // come first — and moving instances to the front moves every
            // index that pointed into them: each run's, and the backdrop's
            // (03 §2), which names the first instance that samples it.
            for r in &mut list.runs {
                r.first = r.first.saturating_add(count);
            }
            if let Some(b) = list.backdrop.as_mut() {
                b.first = b.first.saturating_add(count);
            }
            list.quads.rotate_right(count as usize);
            list.runs.insert(0, eui_render::Run { clip, chain: 0, first: 0, count, scene: 0 });
        }
    }

    /// Take the painting of a page the tree has just let go (03 §5).
    ///
    /// The list it is taken from is the one painted *before* the batch, which
    /// is the last frame that still had the page in it — so the quads are
    /// where the page was, which is where it has to leave from.
    ///
    /// Where it goes is the mirror of where the page arriving beside it came
    /// from: a push sends the old page the way the new one did not come, and
    /// a pop is the same sentence read backwards. So the leaving record never
    /// has to name a direction, and a server never has to decide one.
    /// 03 §5.3: which keys left in the change just applied.
    ///
    /// Read from the box map and **not** from the session's exit list, which
    /// is the difference between a mechanism that works and one that only
    /// looks as though it does. A release notes its **root** alone
    /// (`Session::note_exit`, and deliberately: walking the subtree would
    /// hand a client a hundred thousand ids to throw away), and a server's
    /// diff matches keys among siblings — so a page swap names the page and
    /// nothing inside it. The thumbnail a panel grows out of is never the
    /// node the change names, and pairing off the exit list therefore fired
    /// for a shared element that *was* the page and for nothing else.
    ///
    /// A key whose recorded node the tree no longer holds is a key that
    /// left, wherever it sat. The map has at most `MAX_PAIRED_KEYS` entries
    /// and the lookup is a hash, so this is a bounded cost per change rather
    /// than a walk — and a node that never painted has no box here and could
    /// not have paired anyway, so nothing is lost with the exit list.
    ///
    /// Called **before** `note_entrances`, because a pair is one change seen
    /// from both ends and the arrival is resolved while the batch is being
    /// applied.
    pub(in crate::driver) fn note_departed_keys(&mut self) {
        self.departed_keys.clear();
        let gone: Vec<(u16, u32)> = self.paired_boxes.iter().filter(|((owner, _), (id, _))| self.session.lookup_in(*owner, *id).is_none()).map(|(k, _)| *k).collect();
        self.departed_keys.extend(gone);
    }

    pub(in crate::driver) fn note_exits(&mut self) {
        let exits = self.session.take_exits();
        // The page animation needs a cached painting and a whole subtree; a
        // pairing needs neither, and a node that could not slide out must
        // still be able to hand its box to the node replacing it. So the
        // keys are noted before anything below can return.
        self.note_departed_keys();
        if exits.is_empty() {
            return;
        }
        let Some(cached) = self.cached.as_ref() else { return };
        let list = Arc::clone(&cached.list);
        // A second navigation while one is running finishes the first at
        // once. Anything else makes the memory a function of how fast a
        // person can tap.
        self.departing = None;
        for (id, motion, _key) in exits {
            let Some(d) = list.departures.iter().find(|d| d.id == id).copied() else { continue };
            // Not all of it is here: a menu was open, and its quads are in
            // the top layer outside this span. Let the page go at once
            // rather than slide it out and leave the menu behind.
            if !d.whole || d.count == 0 {
                continue;
            }
            let Some(clip) = list.clips.get(d.clip as usize).copied() else { continue };
            let first = d.first as usize;
            let end = first.saturating_add(d.count as usize).min(list.quads.len());
            let Some(leaving_quads) = list.quads.get(first..end).map(<[_]>::to_vec) else { continue };
            if leaving_quads.is_empty() {
                continue;
            }
            let leaving = motion.mirrored();
            let Some(to) = self.leaving_towards(leaving) else { continue };
            let ms = self.resolved.motion.get(1).copied().unwrap_or(180);
            self.departing = Some(Departing {
                quads: leaving_quads,
                clip,
                // Accelerate: 05 §2 names that curve for something leaving,
                // and until now nothing had ever used it.
                go: Move { from: [0.0, 0.0, 1.0, 1.0], to, start: self.now, duration: Duration::from_millis(u64::from(ms)), curve: 3, held: None },
                over: matches!(leaving, eui_proto::Motion::Trailing | eui_proto::Motion::Bottom),
                atlas: self.atlas.generation(),
                size: (self.size.w.max(0.0) as u32, self.size.h.max(0.0) as u32),
            });
            self.next_due = Some(self.now);
            self.redraw = true;
            break;
        }
    }

    /// Where a page leaving in this direction ends up, in logical px.
    ///
    /// A third of the way, not the whole way. The page underneath is not
    /// being replaced, it is being uncovered — and something that slides out
    /// at the same speed as the thing covering it reads as two slides rather
    /// than as a stack with a depth to it. A third is what every platform
    /// that got this right settled on, and it is prose here rather than a
    /// field because it is not a decision an application should be making.
    ///
    /// **And it fades while it goes.** A page sliding out at full opacity is
    /// a second page competing with the one arriving; fading it hands the
    /// eye one thing to follow. The `accelerate` curve is what makes this
    /// read well rather than look like a dissolve: it holds the page nearly
    /// solid for the first half of the move and then lets it go. All four
    /// directions, not only the one that prompted it — a push wearing
    /// `trailing` sends the old page out `leading` (the motion is mirrored
    /// in `note_exits`), so fading one direction alone would fade the case
    /// nobody asked about and leave the one they did.
    pub(in crate::driver) fn leaving_towards(&mut self, motion: eui_proto::Motion) -> Option<[f32; 4]> {
        use eui_proto::Motion as M;
        let (vw, vh) = (self.size.w.max(0.0), self.size.h.max(0.0));
        let (w, h) = (vw / 3.0, vh / 3.0);
        Some(match motion {
            M::Leading => [-w, 0.0, 1.0, 0.0],
            M::Trailing => [vw, 0.0, 1.0, 0.0],
            M::Top => [0.0, -h, 1.0, 0.0],
            M::Bottom => [0.0, vh, 1.0, 0.0],
            M::Scale => [0.0, 0.0, 0.92, 0.0],
            M::Fade => [0.0, 0.0, 1.0, 0.0],
            M::Paired => return None,
        })
    }

    /// Where a node wearing this motion stands at the start of its
    /// entrance, in logical px plus a scale and an opacity.
    ///
    /// A slide is the node's own box, so a page comes in from exactly its
    /// own width away and a sheet from its own height — measured rather than
    /// named, which is what keeps a half-height sheet from travelling a
    /// whole screen. A scale is 92 % and a fade with it, which is what a
    /// fade-through between two siblings is made of.
    pub(in crate::driver) fn arriving_from(&mut self, ix: NodeIx, motion: eui_proto::Motion) -> Option<[f32; 4]> {
        use eui_proto::Motion as M;
        self.ensure_layout();
        let r = self.layout.rect(ix)?;
        Some(match motion {
            M::Leading => [-r.w, 0.0, 1.0, 1.0],
            M::Trailing => [r.w, 0.0, 1.0, 1.0],
            M::Top => [0.0, -r.h, 1.0, 1.0],
            M::Bottom => [0.0, r.h, 1.0, 1.0],
            M::Scale => [0.0, 0.0, 0.92, 0.0],
            // A fade is the entrance this client has always had, and a
            // pairing comes from its partner's box rather than from a
            // direction, so it is resolved in `paired_from` above.
            M::Fade | M::Paired => return None,
        })
    }

    /// 03 §5.3: where a `paired` node starts — the box its partner occupied
    /// — as an offset, a scale and an opacity from where it now stands.
    ///
    /// Nothing is laid out to do this. The arriving node was laid out for
    /// this frame and the leaving node's box was recorded on the frame it
    /// was last on screen, so both rectangles are known before the first
    /// frame of the movement and the pair is one interpolation resolved
    /// once — the same bargain §5 strikes for a colour and 04 §7 for a
    /// scroll.
    ///
    /// The scale is the width ratio and not two ratios, because a `Move`
    /// carries one: a pair is a thing travelling, not a thing being
    /// stretched, and the two boxes of a shared element are near enough in
    /// shape that one number reads correctly. The opacity stays at 1 at
    /// both ends — the element does not appear, it arrives.
    ///
    /// **The offset is between the two centres and not the two corners.**
    /// The vertex stage has one pivot and it is the arriving node's own
    /// centre — 03 §5.2's `scale` is "92 % about the node's own centre", and
    /// a page slides about it too. A corner delta composed with a scale
    /// therefore lands the element half the size difference away from where
    /// its partner stood, and `paired` is the only motion that carries an
    /// offset *and* a scale, which is how a corner delta stood here looking
    /// right: every other caller of this slot scales by 1.
    ///
    /// `None` when there is no partner, which §5.3 says explicitly is the
    /// ordinary case and not an error: a panel is built and torn down as it
    /// opens, so a key that does not resolve is what most frames look like.
    /// The node then takes the motion of the page it is on, which is the
    /// transform its ancestor already carries.
    pub(in crate::driver) fn paired_from(&mut self, ix: NodeIx) -> Option<[f32; 4]> {
        let node = self.session.node(ix)?;
        let (owner, key) = (node.owner, node.key);
        if key == 0 {
            return None;
        }
        // Every way out of here but the last is silent by design — §5.3
        // makes an unresolved pair the ordinary case — which also means a
        // shared element that does not move says nothing about why. This is
        // the line that tells the two apart.
        if !self.departed_keys.contains(&(owner, key)) {
            trace(|| format!("pair {:?}: nothing left under it", self.session.atom(key).unwrap_or("?")));
            return None;
        }
        let Some((_, was)) = self.paired_boxes.get(&(owner, key)).copied() else {
            trace(|| format!("pair {:?}: it left, but was never painted", self.session.atom(key).unwrap_or("?")));
            return None;
        };
        self.ensure_layout();
        let now = self.layout.rect(ix)?;
        if now.w <= 0.0 || now.h <= 0.0 || was.w <= 0.0 || was.h <= 0.0 {
            trace(|| format!("pair {:?}: an empty box on one side", self.session.atom(key).unwrap_or("?")));
            return None;
        }
        let dx = (was.x + was.w / 2.0) - (now.x + now.w / 2.0);
        let dy = (was.y + was.h / 2.0) - (now.y + now.h / 2.0);
        trace(|| format!("pair {:?}: {:.0},{:.0} {:.0}x{:.0} -> {:.0},{:.0} {:.0}x{:.0}", self.session.atom(key).unwrap_or("?"), was.x, was.y, was.w, was.h, now.x, now.y, now.w, now.h));
        Some([dx, dy, was.w / now.w, 1.0])
    }

    /// 03 §5.3: remember where every `paired` node stands, so that the node
    /// arriving under its key on some later frame knows where to come from.
    ///
    /// Walked from the watch list rather than over the tree, and the watch
    /// list is rebuilt only when the tree changes — so a tree with no
    /// `paired` node in it pays for this exactly nothing.
    pub(in crate::driver) fn note_paired_boxes(&mut self) {
        // A box whose node has gone is spent: 03 §5.2 makes two nodes a pair
        // when one is released and one is grafted "with no paint between
        // them", and this is that paint. Pruned before the recording below,
        // so a node arriving under the key keeps the box rather than the id
        // that is on its way out. Without it a key that left three screens
        // ago would still hand its rectangle to whatever wore the name next.
        self.paired_boxes.retain(|(owner, _), (id, _)| self.session.lookup_in(*owner, *id).is_some());
        if self.paired_watch.is_empty() {
            return;
        }
        for ix in std::mem::take(&mut self.paired_watch) {
            if let (Some(node), Some(r)) = (self.session.node(ix), self.layout.rect(ix)) {
                if node.key != 0 {
                    self.paired_boxes.insert((node.owner, node.key), (node.id, r));
                }
            }
            self.paired_watch.push(ix);
        }
        // A key nobody wears any more is a key nothing can pair with.
        // Without this the map is a leak with a person's navigation history
        // in it, which on a long-lived window is unbounded.
        if self.paired_boxes.len() > MAX_PAIRED_KEYS {
            let live: Vec<(u16, u32)> = self.paired_watch.iter().filter_map(|ix| self.session.node(*ix).map(|n| (n.owner, n.key))).collect();
            self.paired_boxes.retain(|k, _| live.contains(k));
        }
    }

    pub(in crate::driver) fn note_entrances(&mut self) {
        let mut pairs: u32 = 0;
        for ix in self.session.take_entrances() {
            if self.session.node(ix).is_none() {
                continue;
            }
            let record = self.session.style_of(ix);
            let ms = record.transition.checked_sub(1).and_then(|i| self.resolved.motion.get(usize::from(i))).or_else(|| self.resolved.motion.get(1)).copied();
            let Some(ms) = ms else { continue };
            // 03 §5: an entrance that names a direction arrives from it.
            // The movement and the opacity are one transform on the whole
            // subtree, so a page slides with its contents and a fade-through
            // dims them with it — and neither goes near the entrance fade
            // below, which is what a `fade` entrance has always been and
            // stays, byte for byte.
            if record.motion != eui_proto::Motion::Fade {
                // 03 §5.3 first: a pair flies between two boxes, and only a
                // node with no partner falls back to a direction. `pairs` is
                // the bound §5.3 requires — past it a node is painted where
                // the layout put it, which is the same answer §5 gives when
                // a client runs out of room for a scroll in flight.
                let paired = record.motion == eui_proto::Motion::Paired && pairs < MAX_PAIRS;
                let from = if paired {
                    let p = self.paired_from(ix);
                    if p.is_some() {
                        pairs = pairs.saturating_add(1);
                    }
                    p
                } else {
                    self.arriving_from(ix, record.motion)
                };
                if let Some(from) = from {
                    self.movers.retain(|(n, _)| *n != ix);
                    self.movers.push((ix, Move { from, to: [0.0, 0.0, 1.0, 1.0], start: self.now, duration: Duration::from_millis(u64::from(ms)), curve: 1, held: None }));
                    self.next_due = Some(self.now);
                    self.redraw = true;
                }
                continue;
            }
            let to = colors_of(&self.session, &self.resolved, &record);
            // `mix` fades an absent colour through transparent, so leaving
            // the three of them `None` is what makes this a fade rather than
            // a wash through some arbitrary starting colour.
            let from = Colors { bg: None, fg: None, border: None, opacity: 0.0, blur: 0.0 };
            self.anims.retain(|(n, _)| *n != ix);
            self.anims.push((ix, Anim { from, to, start: self.now, duration: Duration::from_millis(u64::from(ms)), curve: eui_theme::Curve::DECELERATE }));
            self.next_due = Some(self.now);
            self.redraw = true;
        }
    }

    /// Advance the clock. True when a transition frame is due, so the window
    /// should redraw; false at rest, which is almost always.
    ///
    /// The deadline that fired is **taken**. A redraw asked for is not a
    /// redraw delivered — the compositor brings it at the next refresh — and
    /// until then the window's loop passes through here again, and again,
    /// and a deadline left behind fires on every one of them. Measured on a
    /// 60 Hz screen with a page sliding: six hundred passes a second, every
    /// one asking for the same frame, and thirty-four frames delivered out
    /// of sixty. The next deadline is `paint`'s to set, which is where every
    /// other line in this file already expects it to come from.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.now = now;
        // A decode that landed is a frame owed, whatever the clocks say:
        // the wake `next_frame_at` asked for on its account comes here.
        if self.take_decoded() {
            self.redraw = true;
            return true;
        }
        // The same set `next_frame_at` names, and it has to be: that one
        // decides when the loop wakes, this one decides whether the wake
        // becomes a frame. Adding the audio report to the first and not the
        // second bought a wake-up that did nothing — the loop came back on
        // time, asked for no redraw, and the meter stayed exactly as still
        // as before. Two lists that must agree are one list.
        match self.due_at(now) {
            Some(due) if now >= due => {
                self.redraw = true;
                if self.next_due.is_some_and(|d| now >= d) {
                    self.next_due = None;
                }
                true
            }
            _ => false,
        }
    }

    /// When the next transition frame is due — `None` at rest. The window
    /// sleeps until then and not a moment less.
    pub fn next_frame_at(&self) -> Option<Instant> {
        // A sound or a picture that is playing owes its meters a report four
        // times a second (03 §7, §8), and that report is made from a paint.
        // Leaving it out of here was leaving it to chance: the paint only
        // happened if something *else* asked for one, so a chime playing over
        // a still interface reported once and then nothing — the meter froze
        // with the sound still going, which is the one thing a meter must not
        // do. The demo loops its chime precisely so the bars have time to
        // move, and they did not.
        //
        // It costs four wake-ups a second, and only while something plays:
        // `audio_due` is `None` the moment the mixer and the players are
        // empty, which is every window that is not playing anything.
        //
        // A decode in flight asks to be woken to collect it, at
        // [`crate::decode::DECODE_POLL`], and only while one is: `tick` makes
        // that wake a frame when something landed and nothing when it did
        // not, so this is not one of `due_at`'s — a poll that finds nothing
        // must not ask for a paint.
        let poll = self.decoder.busy().then(|| Instant::now() + crate::decode::DECODE_POLL);
        [self.due_at(self.now), poll].into_iter().flatten().min()
    }

    /// Everything that owes this window a frame, soonest first.
    ///
    /// `now` rather than the clock so `tick` and `next_frame_at` answer the
    /// same question from the same instant.
    pub(in crate::driver) fn due_at(&self, now: Instant) -> Option<Instant> {
        [self.next_due, self.viewport_due, self.audio_due(now)].into_iter().flatten().min()
    }

    /// When the next sound report is due, if anything is loaded.
    ///
    /// The mixer only. A video schedules a frame of its own for every frame
    /// it has, so its position report rides on a paint that was going to
    /// happen anyway — and saying a report is due *now* on top of that
    /// overwrote the frame's own delay with zero, which is the video's
    /// cadence gone. Sound has no such clock: without this nothing asks for
    /// the paint, which is what left the meters still.
    pub(in crate::driver) fn audio_due(&self, now: Instant) -> Option<Instant> {
        if self.mixer.is_empty() {
            return None;
        }
        Some(self.audio_reported.map_or(now, |t| t + Duration::from_millis(250)))
    }

    /// True while any transition runs.
    pub fn animating(&self) -> bool {
        !self.anims.is_empty() || !self.nothing_on_the_clock() || self.scroll_anim.is_some()
    }

    /// Whether nothing in flight is owed a frame — every transform there is
    /// being held by a hand rather than run by a clock (06 §5).
    ///
    /// A held one owes nothing: the finger asks for the next frame by moving,
    /// so a drag held still costs what an idle window costs, which is what
    /// 01 §5 requires of anything that is not a `wake`.
    ///
    /// **The page on its way out counts.** It is not in `movers` — it has no
    /// node to hang off — and leaving it out here was a freeze you could
    /// watch: a page removed on its own, or one whose replacement finished
    /// arriving first, stopped being owed frames while it was still half way
    /// off the screen. Nothing then dropped it either, because the only thing
    /// that drops it is a paint, so both pages sat there until some unrelated
    /// event woke the window.
    pub(in crate::driver) fn nothing_on_the_clock(&self) -> bool {
        self.movers.iter().all(|(_, m)| m.held.is_some()) && self.departing.as_ref().is_none_or(|d| d.go.held.is_some())
    }

    /// Whether a glide from `from` to `to` can be the vertex stage's (04
    /// §7). A plain scroller lays out all its content, so any distance
    /// can; a virtualised list materialises the rows at both ends of the
    /// travel, so only a travel of a couple of viewports -- a notch, a
    /// page -- can, and a jump to the end of ten thousand rows moves the
    /// offset frame by frame instead.
    pub(in crate::driver) fn glide_on_gpu(&self, scroller: NodeIx, from: (f32, f32), to: (f32, f32)) -> bool {
        if self.layout.row_tops(scroller).is_none() {
            return true;
        }
        let view_h = self.layout.rect(scroller).map_or(0.0, |r| r.h);
        (to.1 - from.1).abs() <= 2.0 * view_h
    }

    /// Move a scroll animation to `now`. A glide the vertex stage carries
    /// puts its landing offset into the tree once and tells the layout
    /// how far the content stands from it; one it does not puts the
    /// offset of the moment in, frame by frame. Returns the frames to
    /// send once it lands.
    pub(in crate::driver) fn advance_scroll(&mut self) -> Vec<Frame> {
        let Some(mut a) = self.scroll_anim else {
            self.layout.clear_glides();
            return Vec::new();
        };
        if self.session.node(a.node).is_none() {
            self.scroll_anim = None;
            self.layout.clear_glides();
            return Vec::new();
        }
        if !a.gpu {
            let (x, y) = a.at(self.now);
            self.session.set_scroll(a.node, x.round() as i64, y.round() as i64);
            if self.layout_valid {
                self.scroll_only = true;
            }
            self.layout_valid = false;
            self.scroll_touched = Some(self.now);
            self.scrolled = Some((a.node, self.now));
            if a.done(self.now) {
                self.scroll_anim = None;
                let (nx, ny) = (a.to.0.round() as i64, a.to.1.round() as i64);
                return self.emit(a.node, EventKind::Scroll, Value::List(vec![Value::Int(nx), Value::Int(ny)]));
            }
            return Vec::new();
        }
        let (bx, by) = (a.to.0.round(), a.to.1.round());
        let (ax, ay) = a.at(self.now);
        let delta = (bx - ax, by - ay);
        if a.armed {
            self.layout.set_glide_delta(a.node, delta);
        } else {
            // One layout, at the landing: a retarget mid-flight lands
            // somewhere else and takes another.
            self.session.set_scroll(a.node, bx as i64, by as i64);
            self.layout.set_glide(a.node, a.from.1.min(a.to.1), a.from.1.max(a.to.1), delta);
            self.layout_valid = false;
            self.scroll_only = false;
            self.scroll_touched = Some(self.now);
            self.scrolled = Some((a.node, self.now));
            a.armed = true;
            self.scroll_anim = Some(a);
        }
        if a.done(self.now) {
            self.scroll_anim = None;
            self.layout.clear_glide(a.node);
            self.scroll_touched = Some(self.now);
            self.scrolled = Some((a.node, self.now));
            return self.emit(a.node, EventKind::Scroll, Value::List(vec![Value::Int(bx as i64), Value::Int(by as i64)]));
        }
        Vec::new()
    }

    /// Which accessibility tree the last paint left: equal serials, equal
    /// trees. Never zero.
    pub fn access_serial(&self) -> u64 {
        self.access_serial
    }

    /// Device px per logical px: the display's density, times the window's
    /// zoom where it has one.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Which palette this session is in.
    ///
    /// The viewer may have chosen it through the application's own control
    /// — `theme.toggle()` in a local handler — and a window that draws
    /// anything of its own behind this session has to know, or it draws it
    /// in the palette nobody asked for.
    pub fn mode(&self) -> ThemeMode {
        self.viewer.mode
    }

    /// Focus `ix` as the keyboard would — ring shown — for an assistive
    /// technology's Focus action.
    pub fn focus_node(&mut self, ix: NodeIx) -> Vec<Frame> {
        self.touched = true;
        self.ensure_layout();
        if self.focus_order().contains(&ix) {
            self.set_focus(Some(ix), true)
        } else {
            Vec::new()
        }
    }

    /// 03 §6: what an assistive technology asked for. `0` focus, `1` click,
    /// `2` move before, `3` move after — and the two moves are the keyboard's
    /// `Ctrl` with an arrow, which is what keeps the ceiling rule true.
    pub fn access_act(&mut self, ix: NodeIx, action: u8) -> Vec<Frame> {
        match action {
            1 => self.activate_node(ix),
            2 | 3 => {
                let mut out = self.focus_node(ix);
                out.extend(self.move_once(ix, if action == 2 { -1 } else { 1 }));
                out
            }
            _ => self.focus_node(ix),
        }
    }

    /// Focus and press `ix`, as Tab then Enter would — an assistive
    /// technology's Click action. Nothing a keyboard could not do.
    pub fn activate_node(&mut self, ix: NodeIx) -> Vec<Frame> {
        self.touched = true;
        let mut out = self.focus_node(ix);
        if self.focused == Some(ix) && !self.is_editable(ix) {
            out.extend(self.activate(ix));
        }
        out
    }
}
