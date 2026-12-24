use super::*;

impl Driver {
    // ------------------------------------------- a score that edits itself
    //
    // 03 §1.4, protocol 10. A score carrying `edit: ["pitch"]`, a `selected`
    // item and a `score_edit` handler moves that item's pitch under a drag
    // and the arrows without asking, rewrites its own `src`, and reports the
    // pitches once they settle (06 §1.5, §2).

    /// The prop `name` of `ix`, when the server has named it at all.
    pub(in crate::driver) fn named_prop(&self, ix: NodeIx, name: &str) -> Option<&Value> {
        let node = self.session.node(ix)?;
        let atom = self.session.atom_id_in(node.owner, name)?;
        node.prop(atom)
    }

    /// The score at or above `ix` that edits its own pitches, and the item
    /// it has selected.
    pub(in crate::driver) fn editing_score(&self, ix: NodeIx) -> Option<(NodeIx, usize)> {
        let s = self.ancestor_where(ix, |k| matches!(k, NodeKind::Score))?;
        self.session.handler(s, EventKind::ScoreEdit)?;
        let pitch = match self.named_prop(s, "edit")? {
            Value::List(what) => what.iter().any(|v| match v {
                Value::Str(t) => t == "pitch",
                Value::Atom(a) => self.session.atom(*a) == Some("pitch"),
                _ => false,
            }),
            _ => false,
        };
        let selected = match self.named_prop(s, "selected")? {
            Value::Int(n) => usize::try_from(*n).ok()?,
            _ => return None,
        };
        pitch.then_some((s, selected))
    }

    /// The score the arrows move: the one with focus, or the first that
    /// edits under the node with focus — the one a press on the score
    /// focused (03 §3).
    #[cfg(feature = "score")]
    pub(in crate::driver) fn focused_score(&self) -> Option<(NodeIx, usize)> {
        let f = self.focused?;
        if let Some(found) = self.editing_score(f) {
            return Some(found);
        }
        let mut stack = vec![f];
        while let Some(ix) = stack.pop() {
            if self.session.node(ix).map(|n| n.kind) == Some(NodeKind::Score) {
                if let Some(found) = self.editing_score(ix) {
                    return Some(found);
                }
            }
            stack.extend(self.session.children(ix).iter().rev().copied());
        }
        None
    }

    /// The source of `s` and its note `item`, when that note can be moved
    /// here: not a rest, and not in a source the client may not edit.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_note(&self, s: NodeIx, item: usize) -> Option<(String, eui_score::edit::Item)> {
        let src = self.session.score_props(s)?.src.into_owned();
        let it = eui_score::edit::item(&src, item).ok()??;
        Some((src, it))
    }

    /// Where in the music of `s` the point `(x, y)` is (06 §1.5), and half
    /// a staff space in px as it is drawn.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_pick_at(&mut self, s: NodeIx, x: f32, y: f32) -> Option<(crate::score::Pick, f32)> {
        let (bx, by, width) = self.score_box(s)?;
        let props = self.session.score_props(s)?;
        let page_index = props.page_index;
        let engraving = self.scores.engraving(&props, width);
        drop(props);
        let half = (engraving.laid.as_ref().ok()?.sp / 2.0) as f32;
        Some((crate::score::pick(&engraving, page_index, x - bx, y - by)?, half))
    }

    /// A press that the score takes for itself: on its selected note, near
    /// enough to be on it. The head goes to the line under the hand at once,
    /// and the moves that follow are the client's.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_press(&mut self, ix: NodeIx, x: f32, y: f32) -> Option<Vec<Frame>> {
        let (s, selected) = self.editing_score(ix)?;
        let (p, half) = self.score_pick_at(s, x, y)?;
        if p.near != selected as i64 || p.gap > 2.0 || half <= 0.0 {
            return None;
        }
        let (_, it) = self.score_note(s, selected)?;
        // A click selects; it does not move. The head nearest the line
        // pressed is the one a drag will carry.
        let pressed = eui_score::edit::at_position(it.clef, it.fifths, p.pos).0;
        let head = it.heads.iter().enumerate().min_by_key(|(_, h)| (h.0 - pressed).abs()).map_or(0, |(k, _)| k);
        if let (Some(n), Some(&(d, _))) = (self.session.node(s), it.heads.get(head)) {
            self.score_heads.insert((n.owner, n.id), (it.item, d));
        }
        self.pointer.score_drag = Some(ScoreDrag { node: s, at: None, y, half, item: it, head });
        let takes_keys = self.ancestor_keyed(s);
        Some(self.set_focus(takes_keys, false))
    }

    /// Which head of a chord a press on a score chose, kept for the arrows
    /// (03 §1.4) — a press the server answers by selecting the note too, or
    /// the arrows would move the top head of a chord the hand pointed into.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_remember_press(&mut self, ix: NodeIx, x: f32, y: f32) {
        let Some(s) = self.ancestor_where(ix, |k| matches!(k, NodeKind::Score)) else {
            return;
        };
        let Some((p, _)) = self.score_pick_at(s, x, y) else {
            return;
        };
        let Ok(item) = usize::try_from(p.near) else {
            return;
        };
        if p.gap > 2.0 {
            return;
        }
        let Some((_, it)) = self.score_note(s, item) else {
            return;
        };
        let pressed = eui_score::edit::at_position(it.clef, it.fifths, p.pos).0;
        let Some(&(d, _)) = it.heads.get(eui_score::edit::nearest_head(&it, pressed)) else {
            return;
        };
        if let Some(n) = self.session.node(s) {
            // A head chosen in a chord is drawn as chosen: a frame is owed.
            if self.score_heads.insert((n.owner, n.id), (item, d)) != Some((item, d)) {
                self.touched = true;
                self.redraw = true;
            }
        }
    }

    /// The hand's last place under a score drag, applied once a frame: the
    /// held head moves by the lines and spaces travelled since the press.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn apply_score_drag(&mut self) {
        let Some(drag) = self.pointer.score_drag.as_mut() else {
            return;
        };
        let Some((_, y)) = drag.at.take() else {
            return;
        };
        let drag = drag.clone();
        let Some(&(from, _)) = drag.item.heads.get(drag.head) else {
            return;
        };
        // Half spaces travelled, up positive: the hand alone decides — a
        // step of the key each, or with Shift held a semitone each.
        let by = ((drag.y - y) / drag.half).round() as i64;
        let Some(&start) = drag.item.heads.get(drag.head) else {
            return;
        };
        // The held head alone, moved: its new pitch is the one the arrows
        // go on from.
        let alone = eui_score::edit::Item { heads: vec![start], spans: Vec::new(), ..drag.item.clone() };
        let (moved, to) = if self.held & 1 != 0 {
            (eui_score::edit::dragged_chromatic(&drag.item, drag.head, start, by), eui_score::edit::dragged_chromatic(&alone, 0, start, by))
        } else {
            (eui_score::edit::dragged(&drag.item, drag.head, from, by), eui_score::edit::dragged(&alone, 0, from, by))
        };
        let (Some(heads), Some(&(to, _))) = (moved, to.as_deref().and_then(|v| v.first())) else {
            return;
        };
        if let Some(n) = self.session.node(drag.node) {
            self.score_heads.insert((n.owner, n.id), (drag.item.item, to));
        }
        let Some((src, now)) = self.score_note(drag.node, drag.item.item) else {
            return;
        };
        self.score_put(drag.node, &now, &src, heads);
    }

    /// `ArrowUp` and `ArrowDown` on a score that edits (03 §1.4): consumed,
    /// down and up alike, whenever there is a note to move. `None` leaves
    /// the key to be reported as before.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_key(&mut self, key: &str, modifiers: u32, down: bool) -> Option<Vec<Frame>> {
        let by = match key {
            "ArrowUp" => 1,
            "ArrowDown" => -1,
            _ => return None,
        };
        let (s, selected) = self.focused_score()?;
        let (src, it) = self.score_note(s, selected)?;
        if down {
            use eui_score::edit::Move;
            // `2` control, `8` super: ⌘ on macOS (06 §1).
            let how = if modifiers & (2 | 8) != 0 {
                Move::Octave(by)
            } else if modifiers & 1 != 0 {
                Move::Semitone(by)
            } else {
                Move::Step(by)
            };
            // One head: the one last pressed or moved in this chord, else
            // the top one, the tune.
            let key = self.session.node(s).map(|n| (n.owner, n.id));
            let head = match key.and_then(|k| self.score_heads.get(&k)) {
                Some(&(item, d)) if item == it.item => eui_score::edit::nearest_head(&it, d),
                _ => it.heads.len().saturating_sub(1),
            };
            let one = eui_score::edit::Item { heads: it.heads.get(head).copied().into_iter().collect(), spans: Vec::new(), ..it.clone() };
            if let (Some(heads), Some(&(to, _))) = (eui_score::edit::moved_head(&it, head, how), eui_score::edit::moved(&one, how).as_deref().and_then(|v| v.first())) {
                if let Some(k) = key {
                    self.score_heads.insert(k, (it.item, to));
                }
                self.score_put(s, &it, &src, heads);
            }
        }
        Some(Vec::new())
    }

    /// Write `heads` into the source of `s`, draw it, sound it, and owe the
    /// server a report.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_put(&mut self, s: NodeIx, it: &eui_score::edit::Item, src: &str, heads: Vec<(i64, i64)>) {
        if heads == it.heads {
            return;
        }
        let Some(node) = self.session.node(s) else {
            return;
        };
        let key = (node.owner, node.id);
        let Some(a_src) = self.session.atoms().src else {
            return;
        };
        let new = eui_score::edit::rewrite(src, it, &heads);
        self.score_keep_place(s, it.item, &new);
        let entry = self.score_edits.entry(key).or_insert_with(|| ScoreEdits { base: std::collections::BTreeMap::new(), src: String::new() });
        entry.base.entry(it.item).or_insert_with(|| it.heads.clone());
        entry.src.clone_from(&new);
        self.session.set_prop_local(s, a_src, Value::Str(new));
        self.touched = true;
        self.invalidate();
        let after = match self.named_prop(s, "edit_after") {
            Some(Value::Int(ms)) => Duration::from_millis(u64::try_from((*ms).clamp(300, 60_000)).unwrap_or(2000)),
            _ => EDIT_AFTER,
        };
        let due = self.now + after;
        self.score_edit_due = Some(due);
        self.next_due = Some(self.next_due.map_or(due, |d| d.min(due)));
        self.score_blip(s, &heads);
        trace(|| format!("score: item {} now {heads:?}, {} reported in {after:?}", it.item, self.score_edits.len()));
    }

    /// The edited system stays where it is drawn (03 §1.4): when the new
    /// source would put it higher — less ink above it than before — it is
    /// drawn that much lower; when the ink needs more room, it goes down.
    /// The score never jumps up under the hand.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_keep_place(&mut self, s: NodeIx, item: usize, new: &str) {
        let Some((_, _, width)) = self.score_box(s) else {
            return;
        };
        let Some(props) = self.session.score_props(s) else {
            return;
        };
        if props.a4 {
            return;
        }
        let shown = self.scores.engraving(&props, width);
        let next = eui_tree::ScoreProps { src: std::borrow::Cow::Borrowed(new), staff_space: props.staff_space, a4: props.a4, page_height: props.page_height, page_index: props.page_index };
        let raw = self.scores.engraving(&next, width);
        if let (Some(was), Some(now)) = (crate::score::item_top(&shown, item), crate::score::item_top(&raw, item)) {
            if was > now {
                self.scores.lower(new, was - now);
            }
        }
    }

    /// Sound an edited note on the `audio` node `voice` names (03 §1.4):
    /// a program change, then each head for 450 ms.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_blip(&mut self, s: NodeIx, heads: &[(i64, i64)]) {
        let Some(Value::List(voice)) = self.named_prop(s, "voice") else {
            return;
        };
        let owner = self.session.node(s).map_or(0, |n| n.owner);
        let (key_atom, program) = match voice.as_slice() {
            [Value::Str(k), Value::Int(p)] => (self.session.atom_id_in(owner, k), *p),
            [Value::Atom(k), Value::Int(p)] => (Some(*k), *p),
            _ => return,
        };
        let Some(audio) = key_atom.and_then(|a| self.session.lookup_key_in(owner, a)) else {
            return;
        };
        let Some(node) = self.session.node(audio) else {
            return;
        };
        if node.kind != NodeKind::Audio {
            return;
        }
        let server_seq = match self.session.atoms().notes_seq.and_then(|a| node.prop(a)) {
            Some(Value::Int(n)) => Some(*n),
            _ => None,
        };
        let id = node.id;
        let mut list = vec![Value::List(vec![Value::Int(0), Value::Int(192), Value::Int(program.clamp(0, 127)), Value::Int(0)])];
        for &(d, alter) in heads {
            let k = eui_score::edit::midi(d, alter);
            list.push(Value::List(vec![Value::Int(0), Value::Int(144), Value::Int(k), Value::Int(100)]));
            list.push(Value::List(vec![Value::Int(450), Value::Int(128), Value::Int(k), Value::Int(0)]));
        }
        self.local_seq = self.local_seq.saturating_sub(1);
        self.local_notes.insert(id, LocalNotes { list, seq: self.local_seq, server_seq });
        self.audio_dirty = true;
    }

    /// One score's edits as `score_edit` entries: each head whose pitch is
    /// not what it was at the last report.
    #[cfg(feature = "score")]
    pub(in crate::driver) fn score_edit_entries(e: &ScoreEdits) -> Vec<Value> {
        let mut out = Vec::new();
        for (item, base) in &e.base {
            let Ok(Some(now)) = eui_score::edit::item(&e.src, *item) else {
                continue;
            };
            for (head, &(d, alter)) in now.heads.iter().enumerate() {
                if base.get(head) == Some(&(d, alter)) {
                    continue;
                }
                out.push(Value::List(vec![Value::Int(*item as i64), Value::Int(head as i64), Value::Int(d.rem_euclid(7)), Value::Int(alter), Value::Int(eui_score::edit::octave(d))]));
            }
        }
        out
    }

    #[cfg(not(feature = "score"))]
    pub(in crate::driver) fn score_press(&mut self, _ix: NodeIx, _x: f32, _y: f32) -> Option<Vec<Frame>> {
        None
    }

    #[cfg(not(feature = "score"))]
    pub(in crate::driver) fn score_remember_press(&mut self, _ix: NodeIx, _x: f32, _y: f32) {}

    #[cfg(not(feature = "score"))]
    pub(in crate::driver) fn apply_score_drag(&mut self) {}

    #[cfg(not(feature = "score"))]
    pub(in crate::driver) fn score_key(&mut self, _key: &str, _modifiers: u32, _down: bool) -> Option<Vec<Frame>> {
        None
    }

    #[cfg(not(feature = "score"))]
    pub(in crate::driver) fn score_edit_entries(_e: &ScoreEdits) -> Vec<Value> {
        Vec::new()
    }

    /// Report every score's edits now (06 §2).
    pub(in crate::driver) fn flush_score_edits(&mut self) -> Vec<Frame> {
        self.score_edit_due = None;
        let pending: Vec<((u16, u32), ScoreEdits)> = self.score_edits.drain().collect();
        let mut out = Vec::new();
        for ((owner, id), e) in pending {
            out.extend(self.report_score_edits(owner, id, &e));
        }
        out
    }

    pub(in crate::driver) fn report_score_edits(&mut self, owner: u16, id: u32, e: &ScoreEdits) -> Vec<Frame> {
        let entries = Self::score_edit_entries(e);
        if entries.is_empty() {
            return Vec::new();
        }
        let Some(ix) = self.session.lookup_in(owner, id) else {
            return Vec::new();
        };
        trace(|| format!("score: node {id} reports {} head(s)", entries.len()));
        self.emit_one(ix, EventKind::ScoreEdit, Value::List(entries))
    }

    /// Edits that have stood still for `edit_after`, reported from `paint`.
    pub(in crate::driver) fn idle_score_edits(&mut self) -> Vec<Frame> {
        match self.score_edit_due {
            Some(due) if self.now >= due => self.flush_score_edits(),
            _ => Vec::new(),
        }
    }

    /// After a batch: a score whose source the server replaced has its
    /// unreported edits reported at once (03 §1.4), against the music the
    /// client had drawn.
    pub(in crate::driver) fn overtaken_score_edits(&mut self) -> Vec<Frame> {
        if self.score_edits.is_empty() {
            return Vec::new();
        }
        let gone: Vec<(u16, u32)> = self
            .score_edits
            .iter()
            .filter(|((owner, id), e)| {
                let now = self.session.lookup_in(*owner, *id).and_then(|ix| self.session.score_props(ix)).map(|p| p.src.into_owned());
                now.as_deref() != Some(e.src.as_str())
            })
            .map(|(k, _)| *k)
            .collect();
        let mut out = Vec::new();
        for key in gone {
            if let Some(e) = self.score_edits.remove(&key) {
                out.extend(self.report_score_edits(key.0, key.1, &e));
            }
        }
        if self.score_edits.is_empty() {
            self.score_edit_due = None;
        }
        out
    }

    pub(in crate::driver) fn window_events(&mut self) -> Vec<Frame> {
        let lists = self.layout.windowed_lists().to_vec();
        if lists.is_empty() && self.windows.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = Vec::with_capacity(lists.len());
        for ix in lists {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            let (id, sy) = (node.id, node.scroll.1 as f32);
            let Some(range) = self.layout.row_window(ix, sy) else {
                continue;
            };
            seen.push(id);
            if self.windows.get(&id) == Some(&range) {
                continue;
            }
            self.windows.insert(id, range);
            out.extend(self.emit(ix, EventKind::Window, Value::List(vec![Value::Int(i64::from(range.0)), Value::Int(i64::from(range.1))])));
        }
        self.windows.retain(|id, _| seen.contains(id));
        out
    }

    /// Spec 06 §2: every node that asked for `resize` and whose laid-out box
    /// is a different size than the one last reported for it.
    ///
    /// Size only. A node pushed sideways by a sibling is the same node at the
    /// same size and has nothing to say, and reporting a move as a resize
    /// would make a list that scrolls into a storm of events.
    pub(in crate::driver) fn resize_events(&mut self) -> Vec<Frame> {
        if self.resize_watch_stale {
            self.rebuild_resize_watch();
        }
        if self.resize_watch.is_empty() {
            self.sizes.clear();
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = Vec::with_capacity(self.resize_watch.len());
        for ix in std::mem::take(&mut self.resize_watch) {
            let Some(node) = self.session.node(ix) else { continue };
            let id = node.id;
            let Some(r) = self.layout.rect(ix) else { continue };
            seen.push(id);
            let size = (r.w, r.h);
            match self.sizes.insert(id, size) {
                // First sight of this node. Recorded, and silent: §2 says a
                // size that was never anything else has not changed.
                None => {}
                Some(was) if was == size => {}
                Some(_) => {
                    out.extend(self.emit(ix, EventKind::Resize, Value::List(vec![Value::Float(f64::from(size.0)), Value::Float(f64::from(size.1))])));
                }
            }
            self.resize_watch.push(ix);
        }
        self.sizes.retain(|id, _| seen.contains(id));
        out
    }

    /// Walk the tree for the nodes holding a `resize` handler. Called when
    /// the tree has changed under us, never per frame.
    pub(in crate::driver) fn rebuild_resize_watch(&mut self) {
        self.resize_watch.clear();
        self.paired_watch.clear();
        self.track_watch.clear();
        self.resize_watch_stale = false;
        let Some(root) = self.session.root() else { return };
        let track = self.session.atoms().track;
        for ix in self.session.preorder(root) {
            // 03 §3.4, in the same walk again: the tracks `place_tracks`
            // lays out on every real paint.
            if track.is_some_and(|a| self.session.node(ix).is_some_and(|n| n.prop(a).is_some())) {
                self.track_watch.push(ix);
            }
            if self.session.handler(ix, EventKind::Resize).is_some() {
                self.resize_watch.push(ix);
            }
            // 03 §5.3, in the same walk: a node that pairs has to have its
            // box remembered every frame, and finding it here costs the
            // second list nothing.
            if self.session.node(ix).is_some_and(|n| n.key != 0) && self.session.style_of(ix).motion == eui_proto::Motion::Paired {
                self.paired_watch.push(ix);
            }
        }
    }

    /// Spec 04 §7.1, while the view is moving: for each windowed list whose
    /// rows within half a viewport of the view are not all among those last
    /// asked for, ask for the full window around it now — at most once per
    /// [`WINDOW_OUTRUN`]. The range is recorded as asked, so the settle that
    /// follows the drag repeats nothing.
    pub(in crate::driver) fn window_outrun_events(&mut self, now: Instant) -> Vec<Frame> {
        if self.outrun_at.is_some_and(|t| now.saturating_duration_since(t) < WINDOW_OUTRUN) {
            return Vec::new();
        }
        let lists = self.layout.windowed_lists().to_vec();
        let mut out = Vec::new();
        for ix in lists {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            let (id, sy) = (node.id, node.scroll.1 as f32);
            let Some(near) = self.layout.row_span(ix, sy, 0.5, 0.5) else {
                continue;
            };
            if self.windows.get(&id).is_some_and(|(a, b)| near.0 >= *a && near.1 <= *b) {
                continue;
            }
            let Some(range) = self.layout.row_window(ix, sy) else {
                continue;
            };
            self.windows.insert(id, range);
            self.outrun_at = Some(now);
            out.extend(self.emit(ix, EventKind::Window, Value::List(vec![Value::Int(i64::from(range.0)), Value::Int(i64::from(range.1))])));
        }
        out
    }

    /// How many frames were answered from the last list rather than
    /// painted.
    pub fn spin_repeats(&self) -> u64 {
        self.spin_repeats
    }

    /// How many layouts were computed so far.
    pub fn relayouts(&self) -> u64 {
        self.relayouts
    }

    /// How old the list last handed out is, in seconds: its own clock
    /// starts at the paint that produced it, and the vertex stage animates
    /// from there (03 §5). Zero until something was painted.
    pub fn list_age(&self, now: Instant) -> f32 {
        self.cached.as_ref().map_or(0.0, |c| now.saturating_duration_since(c.painted_at).as_secs_f32())
    }

    /// Frames a paint produced — a scroll that landed reports its offset —
    /// for the window to send after drawing.
    pub fn take_pending(&mut self) -> Vec<Frame> {
        std::mem::take(&mut self.pending)
    }

    /// The frames an island's own socket owes, each with the owner that owes
    /// it (01 §2.7). Empty for every page that has no island, which is
    /// almost all of them.
    pub fn take_island_pending(&mut self) -> Vec<(u16, Frame)> {
        std::mem::take(&mut self.island_out)
    }

    /// The atlases, for the renderer's upload.
    pub fn atlases_mut(&mut self) -> (&mut Atlas, &mut ImageAtlas) {
        (&mut self.atlas, &mut self.images)
    }

    /// The node under the pointer, if any.
    pub fn hovered(&self) -> Option<NodeIx> {
        self.pointer.over
    }

    /// The focused node, if any.
    pub fn focused(&self) -> Option<NodeIx> {
        self.focused
    }
}
