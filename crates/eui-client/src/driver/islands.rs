use super::*;

impl Driver {
    // ------------------------------------------------- 01 §2.7, islands

    /// The islands this tree asks for that are not open yet: the node
    /// carrying the prop and the path it names.
    ///
    /// In tree order, so a client that stops at `MAX_ISLANDS` opens the ones
    /// nearest the top of the page. That is an arbitrary rule, but an
    /// arbitrary rule that gives the same answer on every run beats one that
    /// depends on the order a hash map happens to iterate in.
    pub fn islands_wanted(&mut self) -> Vec<(NodeIx, String)> {
        self.sync_islands();
        if self.island_watch_stale {
            self.rebuild_island_watch();
        }
        // An island the tree no longer asks for is closed: its host lost the
        // prop, or names another path now. Its content goes with it — it is
        // the old path's — and so does its slot.
        let gone: Vec<u16> = self.islands.iter().filter(|i| !self.island_watch.iter().any(|(ix, p)| *ix == i.at && *p == i.path)).map(|i| i.owner).collect();
        for owner in gone {
            self.session.close_island(owner);
            self.forget_island(owner);
            self.invalidate();
        }
        if self.island_watch.is_empty() {
            return Vec::new();
        }
        // 01 §2.7: "a client MAY defer opening until the node is first laid
        // out, and SHOULD for one that is not visible — a comment thread
        // below the fold on a page nobody scrolls should cost what the rest
        // of the page costs, which is nothing."
        //
        // Not laid out is not the same as not there: a node the layout has
        // not reached yet has no rect at all, and opening a session for it
        // would be guessing. Both cases wait, and both are asked again on
        // the next pump — a scroll that brings one into view is a frame, and
        // a frame is a pump.
        self.ensure_layout();
        let viewport = Rect::new(0.0, 0.0, self.size.w.max(0.0), self.size.h.max(0.0));
        let open: Vec<NodeIx> = self.islands.iter().map(|i| i.at).collect();
        let watch = self.island_watch.clone();
        watch.into_iter().filter(|(ix, _)| !open.contains(ix)).filter(|(ix, _)| self.layout.rect(*ix).is_some_and(|r| overlaps(r, viewport))).collect()
    }

    /// Is this what 01 §2.7 calls an island's address — an **absolute path
    /// on the same origin**?
    ///
    /// A `MUST`, and not a nicety: a tree that could open a socket elsewhere
    /// would make every page a way to reach any host its reader can reach,
    /// and the tree is the one thing on the page that came from the network.
    ///
    /// `//host/path` is the shape that makes this worth a function. It is a
    /// protocol-relative URL — a different origin — and it starts with a
    /// slash, so the obvious spelling of this check lets it through.
    pub(in crate::driver) fn is_same_origin_path(path: &str) -> bool {
        path.starts_with('/') && !path.starts_with("//") && !path.contains('\\') && !path.contains("://")
    }

    pub(in crate::driver) fn rebuild_island_watch(&mut self) {
        self.island_watch.clear();
        self.island_watch_stale = false;
        let Some(atom) = self.session.atoms().island else { return };
        let Some(root) = self.session.root() else { return };
        let found: Vec<(NodeIx, String)> = self
            .session
            .preorder(root)
            .filter_map(|ix| {
                let node = self.session.node(ix)?;
                let path = match node.prop(atom)? {
                    Value::Str(s) => s.clone(),
                    Value::Atom(id) => self.session.atom(*id)?.to_owned(),
                    _ => return None,
                };
                Some((ix, path))
            })
            .collect();
        for (ix, path) in found {
            if Self::is_same_origin_path(&path) {
                self.island_watch.push((ix, path));
            } else {
                // Said once, and then the node is left as the page rendered
                // it. A refusal nobody can see is a refusal nobody fixes.
                eprintln!("eui: refusing island {path:?} — an island is an absolute path on this origin (01 §2.7)");
            }
        }
    }

    /// Open an island's session for the node at `ix`. `None` past
    /// `MAX_ISLANDS`, or for a path that is not this origin's.
    ///
    /// The owner it returns is what that island's batches are applied under
    /// and what an event raised inside it is reported with.
    pub fn open_island(&mut self, ix: NodeIx, path: &str) -> Option<u16> {
        if !Self::is_same_origin_path(path) {
            return None;
        }
        let owner = self.session.open_island(ix)?;
        self.islands.push(Island { at: ix, owner, path: path.to_owned(), live: true });
        Some(owner)
    }

    /// The owner already open for `path`, if any.
    ///
    /// 01 §2.7: one session per **distinct path**. Two islands naming the
    /// same path share one; two naming the same component with different
    /// queries do not, because the query is what tells the application which
    /// island it is rendering — so the whole path is the key, query and all.
    pub fn island_for_path(&self, path: &str) -> Option<u16> {
        self.islands.iter().find(|i| i.live && i.path == path).map(|i| i.owner)
    }

    /// How many islands are open, against `MAX_ISLANDS`.
    pub fn islands_open(&self) -> usize {
        self.islands.len()
    }

    /// Apply a batch that arrived on an island's socket.
    pub fn apply_region(&mut self, owner: u16, batch: &Batch) -> Result<(), eui_tree::ApplyError> {
        if let Some(r) = &mut self.recorder {
            r.event(format_args!("in Island {owner} Batch {}", batch.ops.len()));
        }
        let out = self.session.apply_region(owner, batch);
        if out.is_ok() {
            self.invalidate();
            self.island_watch_stale = true;
            self.resize_watch_stale = true;
            self.media_watch_stale = true;
            // An island's batch releases nodes exactly as the page's does,
            // and the pointer may well be standing on one of them.
            self.reanchor_hover();
            let overtaken = self.overtaken_score_edits();
            self.pending.extend(overtaken);
        }
        out
    }

    /// Queue a frame on an open island's socket (such as a `Pong` reply to
    /// an island's `Ping`). Dropped silently if the island is not live.
    pub fn island_send(&mut self, owner: u16, frame: Frame) {
        if self.islands.iter().any(|i| i.owner == owner && i.live) {
            self.island_out.push((owner, frame));
        }
    }

    /// An island's session ended, or could not be opened.
    ///
    /// 01 §2.7: it **leaves the page alone**. The node keeps the children it
    /// has — which, until that session spoke, are the ones the cached render
    /// put there — and nothing else is torn down. A live part failing must
    /// never be able to take a still page with it, so this releases no node,
    /// poisons nothing and does not touch the root: it forgets the island,
    /// and the page carries on being a page.
    ///
    /// It is kept, not forgotten: the content it last showed is drawn with
    /// its tables, so its slot stays until the host goes or stops asking,
    /// and the host is not offered again meanwhile. Forgetting it here used
    /// to have `islands_wanted` offer the host straight back, so a failing
    /// island was redialled on every pump and each attempt took a slot that
    /// never came back — the ninth, on a page open long enough, opened
    /// nothing at all.
    ///
    /// Reported through [`Driver::take_islands_ended`] too, since this is
    /// also how a frame that would not apply ends an island, and the window
    /// holds the socket.
    pub fn island_ended(&mut self, owner: u16) {
        let mut was_live = false;
        for i in self.islands.iter_mut().filter(|i| i.owner == owner) {
            was_live |= i.live;
            i.live = false;
        }
        if was_live {
            self.islands_ended.push(owner);
            self.island_out.retain(|(o, _)| *o != owner);
        }
    }

    /// Islands the driver has ended since the last call, whose sockets the
    /// window must now drop — before it opens another, which may be given
    /// the same owner.
    pub fn take_islands_ended(&mut self) -> Vec<u16> {
        self.sync_islands();
        std::mem::take(&mut self.islands_ended)
    }

    /// Forget the islands the session no longer holds: their host went — a
    /// page `Mount`, a `Replace`, a removal — and took their content and
    /// their slot with it (`Session::prune_sets`).
    pub(in crate::driver) fn sync_islands(&mut self) {
        let gone: Vec<u16> = self.islands.iter().filter(|i| !self.session.island_is_open(i.owner)).map(|i| i.owner).collect();
        for owner in gone {
            self.forget_island(owner);
        }
    }

    /// Drop the entry for `owner` and anything still queued for its socket,
    /// and tell the window, if the socket was still open.
    pub(in crate::driver) fn forget_island(&mut self, owner: u16) {
        if self.islands.iter().any(|i| i.owner == owner && i.live) {
            self.islands_ended.push(owner);
        }
        self.islands.retain(|i| i.owner != owner);
        self.island_out.retain(|(o, _)| *o != owner);
    }

    /// Which island a node belongs to, or `None` for one of the page's.
    ///
    /// This is how an event raised inside an island goes to **its own**
    /// socket: §2.7 says its ops address its own nodes and its events carry
    /// its own ids, so sending one to the page's server would be naming a
    /// node that server never created.
    pub fn owner_of(&self, ix: NodeIx) -> Option<u16> {
        match self.session.node(ix).map(|n| n.owner) {
            Some(0) | None => None,
            Some(o) => Some(o),
        }
    }

    /// A role's colour under the viewer's current theme, `0xRRGGBBAA`.
    pub fn theme_color(&self, role: eui_theme::Role) -> u32 {
        self.resolved.color(role)
    }
}
