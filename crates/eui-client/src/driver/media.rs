//! Video playback, audio mixing, MIDI, timers, wakes, and location.

use super::*;

#[cfg(feature = "video")]
impl Driver {
    /// Spec 03 §8: look at the tree's `video` nodes and make the players
    /// agree with what they say. Walks the tree only after something
    /// changed it, like [`Self::sync_audio`].
    pub(super) fn sync_video(&mut self) {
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
    pub(super) fn movie(&mut self, hash: &Hash) -> Option<Arc<eui_video::Movie>> {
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
    pub(super) fn advance_videos(&mut self) -> Vec<Frame> {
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
}

#[cfg(not(feature = "video"))]
impl Driver {
    pub(super) fn sync_video(&mut self) {
        self.video_dirty = false;
    }

    pub(super) fn advance_videos(&mut self) -> Vec<Frame> {
        self.video_due = None;
        Vec::new()
    }

    /// Where a video node's picture is, in milliseconds from its start.
    pub fn video_position_ms(&self, _node: u32) -> Option<u64> {
        None
    }

    /// True while any picture is loaded.
    pub fn video_playing(&self) -> bool {
        false
    }
}

#[cfg(feature = "audio")]
impl Driver {
    /// Spec 03 §7: look at the tree's `audio` nodes — what they name,
    /// what they should be doing — and make the mixer agree. Cheap when
    /// nothing changed: the walk happens only after a batch or a local
    /// handler touched the tree.
    pub(super) fn sync_audio(&mut self) {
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
    pub(super) fn sound(&mut self, key: &Hash, asset: &Hash, bank: Option<Arc<eui_audio::midi::Bank>>) -> Option<Arc<eui_audio::Sound>> {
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
    pub(super) fn bank(&mut self, key: Hash, parts: &[Hash]) -> Option<Arc<eui_audio::midi::Bank>> {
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

    /// True while any sound is playing: the window keeps its device open
    /// and its buffer fed only then.
    pub fn audio_playing(&self) -> bool {
        !self.mixer.is_empty()
    }
}

#[cfg(not(feature = "audio"))]
impl Driver {
    pub(super) fn sync_audio(&mut self) {
        self.audio_dirty = false;
    }

    /// Fill `out` with silence when built without the `audio` feature.
    pub fn fill_audio(&mut self, out: &mut [f32], _channels: u16, _rate: u32) -> Vec<Frame> {
        out.fill(0.0);
        Vec::new()
    }

    /// True while any sound is playing.
    pub fn audio_playing(&self) -> bool {
        false
    }
}

impl Driver {
    /// Bytes of decoded sound and of decoded moving pictures this session
    /// holds, in that order: what spec 10's two session ceilings are
    /// measured against.
    pub fn media_bytes(&self) -> (usize, usize) {
        #[cfg(feature = "audio")]
        let s = self.sounds.values().flatten().map(|s| s.bytes()).sum();
        #[cfg(not(feature = "audio"))]
        let s = 0;
        #[cfg(feature = "video")]
        let m = self.movies.values().flatten().map(|m| m.bytes()).sum();
        #[cfg(not(feature = "video"))]
        let m = 0;
        (s, m)
    }

    /// Lower the two session ceilings on decoded media, so a test can reach
    /// them with a sound of a few hundred bytes rather than 256 MiB of one.
    #[doc(hidden)]
    pub fn set_media_budgets(&mut self, sound: usize, movie: usize) {
        self.sound_budget = sound.min(MAX_SOUND_BYTES);
        self.movie_budget = movie.min(MAX_MOVIE_BYTES);
    }

    /// Spec 03 §7 and §8: `time_update` for the sounds and pictures whose
    /// node asks for it, at most four a second — a progress bar's input.
    #[cfg(not(any(feature = "audio", feature = "video")))]
    pub(super) fn time_updates(&mut self) -> Vec<Frame> {
        Vec::new()
    }

    /// Spec 03 §7 and §8: `time_update` for the sounds and pictures whose
    /// node asks for it, at most four a second — a progress bar's input.
    #[cfg(any(feature = "audio", feature = "video"))]
    pub(super) fn time_updates(&mut self) -> Vec<Frame> {
        #[cfg(feature = "audio")]
        let no_audio = self.mixer.is_empty();
        #[cfg(not(feature = "audio"))]
        let no_audio = true;
        #[cfg(feature = "video")]
        let no_video = self.players.is_empty();
        #[cfg(not(feature = "video"))]
        let no_video = true;
        if no_audio && no_video {
            return Vec::new();
        }
        let now = self.now;
        if self.audio_reported.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(250)) {
            return Vec::new();
        }
        #[cfg(feature = "audio")]
        let playing: Vec<u32> = self
            .session
            .media()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.kind == NodeKind::Audio && n.handler(EventKind::TimeUpdate).is_some())
            .map(|n| n.id)
            .filter(|id| self.mixer.playing(*id))
            .collect();
        #[cfg(not(feature = "audio"))]
        let playing: Vec<u32> = Vec::new();
        // The same for pictures: the node asks, the client answers.
        #[cfg(feature = "video")]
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
        #[cfg(not(feature = "video"))]
        let moving: Vec<(u32, u64, u64)> = Vec::new();
        // Not `playing`: a source that paused or ended owes its meter one
        // last zero. `fill` skips a stopped source, so its peak drains to
        // nothing and the bar falls once, which is what an instrument does.
        #[cfg(feature = "audio")]
        let metered: Vec<u32> = self
            .session
            .media()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.kind == NodeKind::Audio && n.handler(EventKind::Level).is_some())
            .map(|n| n.id)
            .filter(|id| self.mixer.has(*id))
            .collect();
        #[cfg(not(feature = "audio"))]
        let metered: Vec<u32> = Vec::new();
        if playing.is_empty() && moving.is_empty() && metered.is_empty() {
            return Vec::new();
        }
        self.audio_reported = Some(now);
        let mut out = Vec::new();
        #[cfg(feature = "audio")]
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
        #[cfg(feature = "audio")]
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
    pub(super) fn wake_events(&mut self) -> Vec<Frame> {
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
    pub(super) fn location_events(&mut self) -> Vec<Frame> {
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
    pub(super) fn collect_locators(&mut self) {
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
    pub(super) fn collect_wakes(&mut self) {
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
}

/// A peak as the wire carries it, `0..=100`.
///
/// `round`, not truncation: truncating puts everything below exactly full
/// scale at 99, so a sound that pegs the meter never looks like it did —
/// which is the one reading a meter exists to show. Clamped first because
/// a decoded sound is not normalised, and because a NaN saturates to 0,
/// which is the right answer for a sample that went bad.
#[cfg(feature = "audio")]
pub(super) fn level_pct(v: f32) -> i64 {
    (v.clamp(0.0, 1.0) * 100.0).round() as i64
}

/// One line of a notification, as a platform may be handed it.
///
/// A notifier takes its arguments as text and draws them; what it must not
/// be handed is a control character, which is how a title becomes two
/// lines on one platform, a stray escape on another, and an argument the
/// next one reads as a flag. `\n` survives in a body, where a server may
/// reasonably want a second line, and nowhere else.
///
/// Whitespace is trimmed at both ends so that a title of spaces is the
/// empty title it already was, and not a notification that looks broken.
pub(super) fn one_line(s: &str, keep_newlines: bool) -> String {
    s.chars()
        .map(|c| {
            if c == '\n' && keep_newlines {
                c
            } else if c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// An `audio` node as [`Driver::sync_audio`] found it.
#[cfg(feature = "audio")]
pub(super) struct Sounding {
    pub(super) id: u32,
    /// The fetched file, or the MIDI file written from `notes`.
    pub(super) asset: Hash,
    /// What its decoded sound is held under.
    pub(super) key: Hash,
    pub(super) bank: Option<Arc<eui_audio::midi::Bank>>,
    /// The parts of its `soundfont`, in order.
    pub(super) font: Vec<Hash>,
    pub(super) control: Control,
    pub(super) position: Option<i64>,
    /// `notes_seq`, for a player of commands.
    pub(super) seq: Option<i64>,
}

/// What a bank is known by: the hash of its parts' hashes, in order.
#[cfg(feature = "audio")]
pub(super) fn bank_key(parts: &[Hash]) -> Hash {
    let mut h = blake3::Hasher::new();
    for part in parts {
        h.update(part);
    }
    *h.finalize().as_bytes()
}

/// A node's `notes` as a MIDI file (03 §7): `None` when an entry is not
/// four integers or the list is past what a client plays.
#[cfg(feature = "audio")]
pub(super) fn notes_file(list: &[Value]) -> Option<Vec<u8>> {
    let mut events = Vec::with_capacity(list.len());
    for entry in list {
        let Value::List(fields) = entry else { return None };
        let mut out = [0i64; 4];
        if fields.len() != 4 {
            return None;
        }
        for (slot, v) in out.iter_mut().zip(fields) {
            let Value::Int(n) = v else { return None };
            *slot = *n;
        }
        events.push(out);
    }
    eui_audio::midi::notes_to_midi(&events).ok()
}
