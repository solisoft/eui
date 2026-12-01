//! Asset discovery, background decoding, font loading, and budget eviction.

use super::*;

impl Driver {
    // -------------------------------------------------------------- assets

    /// Hashes the tree needs and the client has not fetched: images'
    /// `src` props, font roles' faces, and chunks defined by hash. The caller
    /// fetches them from the session's origin and calls [`Self::asset_ready`].
    pub fn pending_assets(&mut self) -> Vec<Hash> {
        // Anything whose retry has come round is wanted again. `want` is
        // the only way into the queue, and it refuses what is already
        // held or finally failed, so this cannot ask twice for one that
        // arrived in the meantime.
        if !self.asset_retry.is_empty() {
            let now = self.now;
            let due: Vec<Hash> = self.asset_retry.iter().filter(|(_, at)| *at <= now).map(|(h, _)| *h).collect();
            self.asset_retry.retain(|(_, at)| *at > now);
            for h in due {
                // Still marked wanted from the fetch that failed, which is
                // what spaces the retries: the tree walk below cannot ask
                // for it early. It has to be unmarked now, or `want` takes
                // it for a fetch still in flight — which it did, so every
                // retry scheduled was a no-op and a hash that lost one race
                // sat in limbo for the rest of the session, neither held
                // nor failed nor asked for.
                self.assets.unwant(&h);
                self.assets.want(h);
            }
        }
        // A font role's faces come from the session's tables rather than
        // from the tree: a role is bound once and used by however many
        // styles, and a face nothing happens to reference this frame is
        // still the face the next frame draws in.
        let faces: Vec<Hash> = self.session.fonts().flat_map(|(_, faces)| faces.iter().copied()).collect();
        for h in faces {
            self.assets.want(h);
        }
        // What the grant actually guards is **a program the server wrote**,
        // not the node kind (08 §4). A scene that names no `shader` draws
        // with the client's own module, so nothing third-party is compiled
        // and there is nothing for a person to consent to; its mesh is
        // vertices, checked in the worker like any other asset. A scene that
        // names one is the case the capability exists for, and without the
        // grant the module is not even fetched -- an absent code path rather
        // than a check that fails, which is what 08 §3 asks for.
        let shader_atom = self.session.atoms().shader;
        let font_atom = self.session.atoms().soundfont;
        let modules = self.granted & caps::SCENE != 0;
        if self.media_watch_stale {
            self.rebuild_media_watch();
        }
        let (session, assets) = (&self.session, &mut self.assets);
        for n in self.media_watch.iter().filter_map(|ix| session.node(*ix)) {
            // Checked again: an index in the list may have been released and
            // given to something else since the walk.
            if !matches!(n.kind, NodeKind::Image | NodeKind::Audio | NodeKind::Video | NodeKind::Scene) {
                continue;
            }
            let scene = n.kind == NodeKind::Scene;
            for (a, v) in &n.props {
                // A bank comes in parts, a list of assets (03 §7).
                if let (Value::List(parts), true) = (v, n.kind == NodeKind::Audio && Some(*a) == font_atom) {
                    for part in parts {
                        if let Value::Asset(h) = part {
                            assets.want(*h);
                        }
                    }
                    continue;
                }
                let Value::Asset(h) = v else { continue };
                let module = scene && Some(*a) == shader_atom;
                if !module || modules {
                    assets.want(*h);
                }
            }
        }
        self.assets.take_pending()
    }

    /// Walk the tree for the nodes that can name an asset. Called when a
    /// batch has changed the tree, never per wake or per frame.
    pub(super) fn rebuild_media_watch(&mut self) {
        self.media_watch.clear();
        self.media_watch_stale = false;
        let Some(root) = self.session.root() else { return };
        let session = &self.session;
        self.media_watch.extend(session.preorder(root).filter(|ix| session.node(*ix).is_some_and(|n| matches!(n.kind, NodeKind::Image | NodeKind::Audio | NodeKind::Video | NodeKind::Scene))));
    }

    /// Pack the pictures this tree needs that the sheet does not hold.
    ///
    /// The sheet is one texture and it fills (`ImageAtlas`); it can now
    /// empty itself to make room, which means a picture that *was* packed
    /// may be gone by the time the next frame wants it. Nothing else would
    /// put it back: an image is packed when its bytes arrive and never
    /// again, and the painter only reads the sheet — it cannot reach the
    /// asset store from there. So the driver checks, once per change,
    /// which pictures the tree names and which of those the sheet is
    /// missing, and packs them from the bytes it already holds. No fetch,
    /// no decode: they are decoded in the store.
    ///
    /// Twice at most. A pass that empties the sheet halfway through drops
    /// what the first half packed, and the second pass puts back whatever
    /// is still wanted. If a single frame needs more pictures than the
    /// sheet can hold at once, it converges on the last ones it packed,
    /// which is the most that can be true.
    pub(super) fn repack_images(&mut self) {
        if !self.repack {
            return;
        }
        self.repack = false;
        if self.media_watch_stale {
            self.rebuild_media_watch();
        }
        let hashes: Vec<Hash> = self
            .media_watch
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| matches!(n.kind, NodeKind::Image | NodeKind::Video))
            .flat_map(|n| {
                n.props
                    .iter()
                    .filter_map(|(_, v)| match v {
                        Value::Asset(h) => Some(*h),
                        _ => None,
                    })
                    .collect::<Vec<Hash>>()
            })
            .collect();
        if hashes.iter().all(|h| self.images.get(h).is_some()) {
            return;
        }
        for _ in 0..2 {
            for h in &hashes {
                if self.images.get(h).is_some() {
                    continue;
                }
                // Already the size the sheet takes: the store keeps a
                // picture shrunk (`assets::Decoded`).
                let Some(img) = self.assets.image(h) else {
                    continue;
                };
                self.images.insert(*h, img.width, img.height, &img.rgba);
            }
            if hashes.iter().all(|h| self.images.get(h).is_some()) {
                break;
            }
        }
    }

    /// Deliver verified bytes for a hash. Images are decoded and packed for
    /// the renderer; the tree is relaid out because an image now has a size.
    pub fn asset_ready(&mut self, hash: Hash, bytes: Vec<u8>) {
        self.touched = true;
        // Its count of failures is spent: `asset_tries` holds only what is
        // still owed another go, or it grows by every hash that ever lost a
        // race.
        self.asset_tries.remove(&hash);
        // A scene's two assets are checked here, in the worker, and only
        // what passes is handed on. This is the division 08 §10 asks for:
        // the parse that meets bytes a server chose happens under seccomp,
        // and the window receives a mesh whose indices are already known to
        // be in range and a module that has already passed the verifier.
        //
        // The window will parse the WGSL again -- wgpu's front end is naga
        // too -- and that duplication is deliberate: it means a worker that
        // has been taken over cannot mark a module verified that is not.
        if crate::mesh::looks_like_mesh(&bytes) {
            match crate::mesh::decode(&bytes) {
                Ok(m) => self.scene_assets.push((hash, SceneAsset::Mesh(m))),
                Err(e) => self.assets.fail(hash, e.to_string()),
            }
        } else {
            #[cfg(feature = "scene")]
            if eui_shader::looks_like_shader(&bytes) {
                match eui_shader::verify_asset(&bytes) {
                    Ok((_, source)) => self.scene_assets.push((hash, SceneAsset::Shader(source.to_owned()))),
                    // The reason is kept for the blank page and the log. It is
                    // never sent back: a compiler's diagnostic names the
                    // compiler, and through it the machine (08 §8).
                    Err(e) => self.assets.fail(hash, e.to_string()),
                }
            }
        }
        let bytes = self.assets.hold(hash, bytes);
        // A picture is decoded off this thread and lands at the next tick
        // or paint ([`Self::take_decoded`]); a sound or a moving picture is
        // handed over the first time a node asks for it, from the sync.
        if crate::assets::looks_like_image(&bytes) {
            self.decoder.submit(hash, Arc::clone(&bytes), crate::decode::Work::Image);
        }
        self.load_font(hash);
        // It may be a sound or a picture a node is waiting for.
        self.audio_dirty = true;
        self.video_dirty = true;
        self.fit_store();
        self.invalidate();
    }

    /// Collect what the decode threads finished and put it where it goes:
    /// a picture into the store and the sheet, a sound beside the mixer, a
    /// moving picture beside its players. The nodes that name what landed
    /// are marked for layout — only those: a picture that arrives changes
    /// the size of the nodes that show it, and nothing else measures
    /// differently for it. Returns whether anything landed.
    ///
    /// It used to be `invalidate_all` and a cleared paint cache, for every
    /// asset and every moving picture: a page of thumbnails re-measured
    /// every node on the page once per thumbnail.
    pub(super) fn take_decoded(&mut self) -> bool {
        let done = self.decoder.take();
        self.land(done)
    }

    /// Wait for every decode in flight and put what it made where it goes.
    ///
    /// For what has no clock to wait on: a test that hands a picture over and
    /// looks at the next frame, and the off-screen snapshot, which paints
    /// once and must paint what it was given. A window never calls this —
    /// it is woken when a decode lands ([`Self::next_frame_at`]).
    ///
    /// The sounds and moving pictures the tree names are handed over first,
    /// as the next paint's sync would, so what this waits for is everything
    /// the tree is waiting for.
    pub fn finish_decoding(&mut self) {
        self.sync_audio();
        self.sync_video();
        let done = self.decoder.wait(Duration::from_secs(30));
        self.land(done);
    }

    pub(super) fn land(&mut self, done: Vec<(Hash, crate::decode::Done)>) -> bool {
        use crate::decode::Done;
        if done.is_empty() {
            return false;
        }
        for (hash, what) in done {
            let short = crate::assets::hex(&hash);
            let short = short.get(..8).unwrap_or("");
            match what {
                Done::Image(result) => {
                    self.assets.decoded(hash, result);
                    if let Some(img) = self.assets.image(&hash) {
                        // Shrunk already when it was bigger than the sheet:
                        // the atlas refuses what will not fit and remembers
                        // the refusal, so a picture handed over whole would
                        // be drawn as nothing, for ever, in silence.
                        self.images.insert(hash, img.width, img.height, &img.rgba);
                        trace(|| format!("asset {short} decoded, {}x{}", img.width, img.height));
                    }
                    self.repack = true;
                    self.fit_store();
                    // It has a size now, and the nodes showing it change shape.
                    self.dirty_naming(&hash);
                }
                #[cfg(feature = "audio")]
                Done::Sound(result) => {
                    // Checked again on arrival: another sound may have
                    // landed while this one was decoding.
                    let held: usize = self.sounds.values().flatten().map(|s| s.bytes()).sum();
                    let sound = match result {
                        Ok(s) if held.saturating_add(s.bytes()) <= self.sound_budget => {
                            trace(|| format!("audio: {short} decoded, {} ms, {} kB", s.duration_ms(), s.bytes() / 1024));
                            Some(Arc::new(s))
                        }
                        Ok(_) => {
                            eprintln!("eui: audio {short}: past the session's room for sounds");
                            None
                        }
                        Err(e) => {
                            eprintln!("eui: audio {short}: {e}");
                            None
                        }
                    };
                    self.sounds.insert(hash, sound);
                    self.audio_dirty = true;
                }
                #[cfg(feature = "audio")]
                Done::Bank(result) => {
                    let bank = match result {
                        Ok(b) => {
                            trace(|| format!("audio: soundfont {short} parsed, {} presets", b.presets()));
                            Some(Arc::new(b))
                        }
                        Err(e) => {
                            eprintln!("eui: soundfont {short}: {e}; the client's own voices play instead");
                            None
                        }
                    };
                    self.banks.insert(hash, bank);
                    self.audio_dirty = true;
                }
                #[cfg(feature = "video")]
                Done::Movie(result) => {
                    let held: usize = self.movies.values().flatten().map(|m| m.bytes()).sum();
                    let movie = match result {
                        Ok(m) if held.saturating_add(m.bytes()) <= self.movie_budget => {
                            trace(|| format!("video: {short} decoded, {}×{}, {} frames, {} ms, {} kB", m.width(), m.height(), m.frames().len(), m.duration_ms(), m.bytes() / 1024));
                            self.video_sizes.insert(hash, (m.width() as f32, m.height() as f32));
                            Some(Arc::new(m))
                        }
                        Ok(_) => {
                            eprintln!("eui: video {short}: past the session's room for moving pictures");
                            None
                        }
                        Err(e) => {
                            eprintln!("eui: video {short}: {e}");
                            None
                        }
                    };
                    self.movies.insert(hash, movie);
                    self.video_dirty = true;
                    self.dirty_naming(&hash);
                }
            }
        }
        self.touched = true;
        self.invalidate();
        true
    }

    /// Mark every node that names `hash` as changed, so the layout measures
    /// it again — and, through the marks on its ancestors, whatever it
    /// pushes around — while every other node keeps its memoised measure.
    ///
    /// Rewriting the prop with the value it already holds is the tree's one
    /// public way to say "this node changed": nothing the node carries is
    /// different, but what its value *means* — a picture's size — is.
    pub(super) fn dirty_naming(&mut self, hash: &Hash) {
        let Some(root) = self.session.root() else { return };
        let naming: Vec<(NodeIx, u32)> = self
            .session
            .preorder(root)
            .filter_map(|ix| {
                let n = self.session.node(ix)?;
                n.props.iter().find(|(_, v)| matches!(v, Value::Asset(h) if h == hash)).map(|(a, _)| (ix, *a))
            })
            .collect();
        for (ix, atom) in naming {
            let _ = self.session.set_prop_local(ix, atom, Value::Asset(*hash));
        }
    }

    /// If this hash is a face some role is waiting on, read it and bind the
    /// role to the family it calls itself.
    ///
    /// The face is parsed here, in the worker, under the same seccomp and
    /// Landlock the tree is: a font file is a table of offsets a server
    /// chose, and it meets the parser where a parser taken over reaches
    /// nothing (08 §10). The bytes are shared with the asset store rather
    /// than copied — a face is most of a megabyte and there is no reason to
    /// hold it twice.
    ///
    /// A face the shaper cannot read fails the hash rather than the session:
    /// the role stays unbound, the text draws in sans, and the reason is
    /// kept for the log. That is the same answer a picture that will not
    /// decode gets, and for the same reason — a server does not get to
    /// blank a page by sending nonsense.
    pub(super) fn load_font(&mut self, hash: Hash) {
        let roles: Vec<u8> = self.session.fonts().filter(|(_, faces)| faces.contains(&hash)).map(|(role, _)| role).collect();
        if roles.is_empty() {
            return;
        }
        let Some(bytes) = self.assets.raw(&hash) else { return };
        if !crate::assets::looks_like_font(&bytes) {
            self.assets.fail(hash, "not a font face this client reads".to_owned());
            return;
        }
        match self.text.add_font(bytes as std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>) {
            // `bind_role` drops what the engine shaped under the old
            // binding; below, the layout and the paint cache are dropped,
            // so the page is measured and painted again in the face that
            // just arrived. The glyph
            // atlas needs no flush: a `GlyphKey` carries the face's own id,
            // and a face just loaded has one nothing else holds.
            Some(family) => {
                for role in roles {
                    self.text.bind_role(role, &family);
                }
                // Every text in the role measures differently now, and
                // nothing marked it: the one case where every memoised
                // measure is suspect.
                self.layout.invalidate_all();
                self.paint_cache.clear();
            }
            None => self.assets.fail(hash, "font face could not be read".to_owned()),
        }
    }

    /// Every hash the session names right now: each node's asset props —
    /// pictures, sounds, moving pictures, scene meshes and modules — and
    /// the faces of every font role. What the store must not let go of.
    ///
    /// A chunk defined by hash is not in it: a chunk is verified once and
    /// kept verified, so its file is dead weight afterwards, and one let go
    /// before it was ever run is asked for again by the handler that runs it.
    pub(super) fn live_assets(&self) -> HashSet<Hash> {
        let mut live: HashSet<Hash> = self.session.fonts().flat_map(|(_, faces)| faces.iter().copied()).collect();
        if let Some(root) = self.session.root() {
            for n in self.session.preorder(root).filter_map(|ix| self.session.node(ix)) {
                live.extend(n.props.iter().flat_map(|(_, v)| {
                    match v {
                        Value::Asset(h) => vec![*h],
                        // A bank's parts (03 §7).
                        Value::List(items) => items
                            .iter()
                            .filter_map(|i| match i {
                                Value::Asset(h) => Some(*h),
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    }
                }));
            }
        }
        live
    }

    /// Spec 10, *Assets*: bring the store back within its budget, if it is
    /// past it, by letting go of what the tree does not name. The walk only
    /// happens when it is over, which is never on a page that fits.
    pub(super) fn fit_store(&mut self) {
        if !self.assets.over_budget() {
            return;
        }
        let live = self.live_assets();
        let gone = self.assets.evict(&live);
        trace(|| format!("assets: {gone} let go, {} kB held of {} kB", self.assets.held() / 1024, self.assets.budget() / 1024));
    }

    /// 01 §2.2's "remaining asset budget": how large an asset the next
    /// fetch may bring back before it is abandoned mid-stream. Everything
    /// the tree does not name can be let go to make room, so it is the
    /// budget less what the tree names. A walk of the tree — asked for only
    /// when there is something to fetch.
    pub fn asset_room(&self) -> usize {
        self.assets.room(&self.live_assets()).min(crate::assets::MAX_ASSET_BYTES)
    }

    /// Lower the asset store's budget (spec 10, *Assets*), so a test can
    /// reach it with a few small pictures.
    #[doc(hidden)]
    pub fn set_asset_budget(&mut self, bytes: usize) {
        self.assets.set_budget(bytes);
    }

    /// The scene assets checked since the last call, for the window to
    /// upload. Taken rather than borrowed, so each is handed over once.
    pub fn take_scene_assets(&mut self) -> Vec<(Hash, SceneAsset)> {
        std::mem::take(&mut self.scene_assets)
    }

    /// Record that a hash could not be fetched.
    /// A fetch that failed, and may be tried again.
    ///
    /// A failure used to be final: `want` skips anything in the failed map,
    /// so one bad fetch meant that picture was gone for the rest of the
    /// session. Every asset used to be its own thread and its own request,
    /// so a page that mounts seventeen pictures opened seventeen
    /// connections at once — against a server with one worker, some of them
    /// lost, and the holes they left were permanent and different on every
    /// load. The fetches go through a pool of four now
    /// (`transport::FETCHES_PER_ORIGIN`), and a server that stops talking
    /// times out (`assets::READ_IDLE`) — a failure like the others.
    ///
    /// Two more tries, spaced, before it is final. A genuinely broken
    /// asset — the wrong hash, too large, not an image — fails the same
    /// way three times and settles; a connection that lost a race gets
    /// another go.
    pub fn asset_failed(&mut self, hash: Hash, why: String) {
        self.touched = true;
        let tries = self.asset_tries.entry(hash).or_insert(0);
        *tries += 1;
        if *tries <= ASSET_TRIES {
            let wait = Duration::from_millis(200 * u64::from(*tries));
            let at = self.now + wait;
            self.asset_retry.push((hash, at));
            self.next_due = Some(self.next_due.map_or(at, |d| d.min(at)));
            return;
        }
        eprintln!("eui: asset {}: {why}", crate::assets::hex(&hash));
        // Final: the store remembers it now, and the count is not needed.
        self.asset_tries.remove(&hash);
        self.assets.fail(hash, why);
    }

    /// The asset store.
    pub fn assets(&self) -> &AssetStore {
        &self.assets
    }
}
