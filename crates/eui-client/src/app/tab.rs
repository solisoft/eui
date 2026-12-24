use super::*;

impl Tab {
    /// Open an application: its worker, its manifest check, its connection.
    ///
    /// `None` only when the worker could not be started — a refused
    /// manifest is reported in the tab rather than losing it, because in a
    /// shell the tab is where a person would look for the reason.
    pub(in crate::app) fn open(launch: Launch, proxy: Proxy, renderer: &eui_render::Renderer, w: f32, h: f32, scale: f32, mode: Option<eui_proto::ThemeMode>) -> Self {
        // The driver — decoding, layout, the VM — in its own confined
        // process where the platform allows (08 §10); this process keeps
        // the window, the GPU and the network. One per tab: an application
        // that dies takes its own process with it and nothing else.
        let (backend, how) = Backend::open(w, h, scale, 0);
        eprintln!("eui {}: {how}", crate::BUILD);
        static TABS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut tab = Tab {
            traffic: (0, 0),
            id: TABS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            trouble: None,
            title: name_from_url(&launch.url),
            url: launch.url,
            // 11 §2.5: a scene's shader is not run on a GL backend, whatever
            // the person allowed -- the host generates unchecked indexing
            // there, and the shader is the server's. Masked here rather than
            // checked at the draw, so the capability is never granted and
            // the module is never even fetched (08 §3).
            allowed: if renderer.grants_scenes() {
                launch.allowed
            } else {
                if launch.allowed & eui_proto::caps::SCENE != 0 {
                    eprintln!("eui: this adapter is GL; `scene` is not offered on it (11 §2.5)");
                }
                launch.allowed & !eui_proto::caps::SCENE
            },
            backend,
            conn: None,
            cookie: launch.cookie,
            host_loopback: launch.host_loopback,
            textures: renderer.session(),
            #[cfg(has_audio)]
            audio: None,
            #[cfg(has_audio)]
            audio_rx: None,
            answered: false,
            asking: None,
            perms: None,
            trust: crate::chrome::Trust::Unverified,
            link: Link::Ended,
            fetch: None,
            islands: Vec::new(),
            inbox: None,
            owes_asking: true,
            dial_due: false,
            want_socket: false,
            queued: Vec::new(),
            tries: 0,
            files: Files::default(),
            shown_link: None,
            installable: None,
            appearance: [0; 4],
            recent: Vec::new(),
            zoom: 1.0,
            history: Vec::new(),
            at: 0,
        };

        // Before the manifest and before `dial`: the driver is born light,
        // and a `Hello` built from it would tell the server so.
        tab.start_in(mode);

        // 01 §7.5: a pipe has no origin, so there is no manifest to fetch,
        // no key to pin and no answer to remember. The process at the other
        // end was started by the person and runs as them; what it may do is
        // what the command line it wrote says (01 §7.6).
        if crate::dial::is_pipe(&tab.url) {
            tab.backend.grant(tab.allowed);
            tab.trust = crate::chrome::Trust::Local;
            tab.title = launch.title;
            tab.dial(&proxy);
            return tab;
        }

        // Spec 01 §2.1: the manifest first. Its signature is verified and
        // its key pinned before a byte of the session is trusted; only the
        // debug loopback of 08 §1 may go on without one.
        //
        // A page does neither, and says so rather than appearing to. There
        // is no store to pin a key in, and the fetch that would go and get
        // the manifest is a blocking one on the thread that draws. What a
        // browser build has instead is the chain the browser checked, which
        // is not nothing and is not this: `Trust::Unverified` is the honest
        // name for it, and the grant is whatever the embedding page asked
        // for — which, for a demo, is none. See `has_pins` in `build.rs`
        // and the note in `doc/docs/eui/security.md`.
        #[cfg(not(has_pins))]
        {
            tab.backend.grant(tab.allowed);
            tab.trust = crate::chrome::Trust::Unverified;
        }
        #[cfg(has_pins)]
        match crate::assets::origin_for(&tab.url).map_err(|e| e.to_string()).and_then(|origin| {
            let pins = crate::manifest::pins_dir().ok_or_else(|| "no home directory for the pin store".to_string())?;
            crate::manifest::check(&origin, &pins, tab.cookie.as_deref()).map(|m| (origin, m)).map_err(|e| e.to_string())
        }) {
            Ok((origin, m)) => {
                // Spec 01 §2.1: what the person allowed, and nothing is
                // granted by being asked for. `--allow` is one way they
                // say so; the sheet below is the other, and it is the only
                // one a person who did not start this from a terminal has.
                //
                // Remembered by origin *and* id: the manifest is public and
                // names no host, so the same bytes served from somewhere
                // else are somebody else, and get asked (08 §2).
                let before = crate::manifest::remembered_grant(&origin, &m.app_id);
                tab.allowed |= before.map_or(0, |b| b.granted);
                // What neither the command line nor a previous answer has
                // ever put in front of them. A capability they refused is
                // *answered* and is not asked about again — that is the
                // difference the store keeps two numbers for — but a new
                // version asking for something new is a different question
                // and gets asked.
                let settled = tab.allowed | before.map_or(0, |b| b.asked);
                let unanswered = m.capabilities & !settled;
                // Kept even when nothing is unanswered: the padlock exists
                // for the person who already said yes and wants to look
                // again, which is the common case and the only one the
                // sheet alone cannot serve.
                if m.capabilities & eui_proto::caps::ALL != 0 {
                    tab.perms = Some(Asking { origin: origin.clone(), app_id: m.app_id.clone(), asked: m.capabilities & eui_proto::caps::ALL });
                }
                let granted = m.capabilities & tab.allowed;
                let refused = m.capabilities & !tab.allowed;
                eprintln!("eui: {} {} — publisher key pinned; granted [{}], refused [{}]", m.name, m.version, eui_proto::caps::names(granted).join(", "), eui_proto::caps::names(refused).join(", "));
                tab.backend.grant(granted);
                if unanswered != 0 {
                    // The sheet instead of the session: `Hello` carries
                    // the grant, so there is nothing to dial until the
                    // question has an answer.
                    tab.asking = Some(Asking { origin: origin.clone(), app_id: m.app_id.clone(), asked: settled | unanswered });
                    tab.backend.ask_consent(unanswered, &m.name);
                    tab.link = Link::Asking;
                }
                // 01 §2.1: the manifest says where the session lives, so an
                // address with no path is not half an address — it is the
                // origin, and the application completes it.
                if let Some(whole) = completed(&tab.url, &m.entry) {
                    eprintln!("eui: {} → {whole} (the manifest's entry)", tab.url);
                    tab.url = whole;
                    tab.title = name_from_url(&tab.url);
                }
                // Installable only with an icon to install it as, which
                // is the one thing an entry cannot do without (01 §2.1).
                //
                // Said on stderr either way. The control is *absent* rather
                // than inert for an application that publishes no icon —
                // which is the right thing to draw and the wrong thing to
                // debug, because a missing button and a broken one look
                // exactly alike. This is the line that tells them apart.
                #[cfg(has_launchers)]
                match m.icon {
                    Some(_) => {
                        // By address, not by `app_id`: one Soli application
                        // serves every component at one origin under one id,
                        // so asking by id put a tick on the music player
                        // because somebody had installed the gallery.
                        let there = crate::install::installed(&tab.url);
                        eprintln!("eui: {} publishes an icon — the address bar offers to {} it", m.app_id, if there { "remove" } else { "install" });
                        tab.installable = Some(there);
                    }
                    None => eprintln!("eui: {} publishes no icon, so it cannot be installed (01 §2.1)", m.app_id),
                }
                if !m.name.is_empty() {
                    tab.title = m.name;
                }
                tab.trust = crate::chrome::Trust::Pinned;
            }
            Err(e) if tab.url.starts_with("ws://") => {
                eprintln!("eui: {e}; continuing on the debug loopback without a manifest");
                // Without a manifest there is nothing to intersect, so what
                // the person named on the command line is the whole of the
                // grant. 08 §1 already lets this session go on without a
                // signature; refusing the capabilities as well would leave
                // a loopback server unable to ask for anything at all.
                tab.backend.grant(tab.allowed);
                tab.trust = crate::chrome::Trust::Local;
            }
            Err(e) => {
                // The tab stays, with no connection in it: in a shell the
                // tab is where a person looks for the reason, and losing
                // it would only leave a gap in the strip.
                //
                // And the reason goes *into* it. This used to say its piece
                // on stderr and leave a blank page, which on a desktop sends
                // somebody to a terminal and on a phone leaves them nothing
                // at all — a window that knew exactly what was wrong and
                // showed an empty rectangle. There is no stderr on a phone.
                eprintln!("eui: {e}; refusing to connect");
                tab.backend.close(refusal(&e));
                return tab;
            }
        }

        if matches!(tab.link, Link::Asking) {
            return tab;
        }
        // The page first, the socket only if there is no page. A component
        // whose first render is the same for everybody costs this server
        // nothing once a cache is in front of it, and costs it a resident
        // session per reader otherwise.
        #[cfg(has_native_net)]
        if tab.try_static(&proxy, w) {
            return tab;
        }
        tab.dial(&proxy);
        tab
    }

    /// The palette the machine is in, told to a driver that has only just
    /// been made.
    ///
    /// Before `dial`, which is the whole point: `Hello` carries the
    /// viewport and the viewport carries the mode, so a server asked after
    /// this renders for the palette the person is actually looking at.
    /// Whatever frames the change produces are dropped — there is no
    /// socket yet for them to go down, and the `Hello` about to be built
    /// says the same thing.
    pub(in crate::app) fn start_in(&mut self, mode: Option<eui_proto::ThemeMode>) {
        let Some(m) = mode else { return };
        let _ = self.backend.input(Input::Mode(m));
    }

    /// The person answered the consent sheet: keep what they said, tell
    /// the driver, and only now open the socket.
    pub(in crate::app) fn consent_answered(&mut self, said: u32, proxy: &Proxy) {
        // Taken either way: the sheet is answered and must not be asked
        // again, whether or not there is a store to remember it in.
        let Some(asking) = self.asking.take() else { return };
        #[cfg(not(has_pins))]
        let _ = &asking;
        // Replaced for what was asked about, not OR-ed into what was there.
        // Now that the buttons say Save, the rows are the answer: one turned
        // off has to come back off, and `|=` made every row one-way — the
        // sheet would appear to work and change nothing. Capabilities the
        // question did not cover are untouched.
        self.allowed = (self.allowed & !asking.asked) | (said & asking.asked);
        // What was put to them and what they said to it — see
        // [`crate::manifest::Answered`] for why both. Nowhere to remember
        // it in a page, which is the other half of `has_pins`.
        #[cfg(has_pins)]
        crate::manifest::remember_grant(&asking.origin, &asking.app_id, crate::manifest::Answered { asked: asking.asked, granted: self.allowed & asking.asked });
        eprintln!("eui: the person allowed [{}]", eui_proto::caps::names(self.allowed).join(", "));
        // The driver's mask, before `dial` asks it for a `Hello` carrying
        // it.
        self.backend.grant(self.allowed);
        self.dial(proxy);
    }

    /// Try to have this page over HTTPS instead of over a socket (01 §2.4).
    ///
    /// `true` when it worked, and then nothing is dialled: the tree is drawn,
    /// its pictures are fetched, its `local(...)` handlers run, and the
    /// server is holding nothing whatever for this reader. A socket is opened
    /// later only if something happens that the server has to answer.
    ///
    /// A `404` is the ordinary answer for most components and is not logged.
    /// Anything else says its piece once and falls through to dialling,
    /// because this path must never be the reason a page fails to open.
    #[cfg(has_native_net)]
    pub(in crate::app) fn try_static(&mut self, proxy: &Proxy, width: f32) -> bool {
        // The whole session shape, not just the last segment: a fetch built
        // from `wss://host/blog/site` would otherwise mount whatever
        // component happens to be called `site`.
        let Some(component) = crate::chrome::session_component(&self.url) else {
            return false;
        };
        let view = match crate::transport::fetch_view(&self.url, component, eui_proto::PROTOCOL_VERSION, width.max(1.0) as u32, self.cookie.as_deref()) {
            Ok(view) => view,
            Err(crate::transport::ViewError::NotOffered) => {
                // The ordinary answer for most components, so not a warning —
                // but said somewhere, because a component that is simply not
                // static and one whose name was mistyped look identical from
                // here, and the second is the one somebody is debugging.
                crate::driver::trace(|| format!("{component} is not served as a page; opening a session"));
                return false;
            }
            Err(e) => {
                eprintln!("eui: {component} is not served as a page ({e}); opening a session instead");
                return false;
            }
        };
        let Ok(origin) = crate::assets::origin_for(&self.url) else { return false };

        let p = Arc::clone(proxy);
        let (fetch, inbox) = crate::transport::Fetcher::alone(origin, self.cookie.clone(), move || {
            let _ = p.send_event(Wake::Transport);
        });
        self.fetch = Some(fetch);
        self.inbox = Some(inbox);

        // Fed frame by frame through the ordinary path, so the driver ends
        // up in a state indistinguishable from a socket that welcomed and
        // mounted. Whatever it answers is an `Ack` to nobody.
        for frame in view.frames {
            let _ = self.backend.frame(frame);
        }
        // What the tree is, so that a socket opened later can be told and the
        // server may keep it rather than send it again (01 §2.6). The driver
        // is the only place it is kept: the tab used to hold a copy as well,
        // which nothing ever read.
        self.backend.fetched_tree(view.tree);
        // The address answered, which is what `offline` later means by it.
        self.answered = true;
        self.link = Link::Static;
        crate::driver::trace(|| format!("{component} drawn from a page; no session opened"));
        true
    }

    /// 01 §2.7: the islands this tab's tree asks for, drained and dialled.
    ///
    /// Called from `pump`, after the page's frames have been applied — the
    /// tree that names an island is the tree that just arrived.
    ///
    /// `true` when any island said anything.
    pub(in crate::app) fn pump_islands(&mut self) -> bool {
        // The ones the driver ended first: a page frame that released a
        // host, or started the session over, has already taken their slot,
        // and a frame still read from their socket would be applied under
        // an owner the next island may be given.
        self.drop_ended_islands();
        // What arrived on the ones already open. A batch changes only that
        // island's content; anything else it says is its own business.
        let mut ended: Vec<u16> = Vec::new();
        let mut frames: Vec<(u16, Vec<u8>)> = Vec::new();
        let mut spoke = false;
        for island in &self.islands {
            while let Ok(msg) = island.conn.rx.try_recv() {
                spoke = true;
                match msg {
                    Incoming::Message(bytes) => frames.push((island.owner, bytes)),
                    // 01 §2.7: "leaves the page alone". The socket is
                    // forgotten, the node keeps the children the page
                    // rendered, and nothing else is torn down. Not retried
                    // here: an island that fails on every attempt would
                    // otherwise cost the page a dial per pump for as long as
                    // it stays open.
                    Incoming::Closed(e) => {
                        eprintln!("eui: island {} ended: {e}", island.path);
                        ended.push(island.owner);
                        break;
                    }
                    // An island's pictures are the page's: one asset store,
                    // content-addressed, so the same bytes fetched twice are
                    // the same bytes.
                    Incoming::Asset(hash, Ok(bytes)) => self.backend.asset_ready(hash, bytes),
                    Incoming::Asset(hash, Err(why)) => self.backend.asset_failed(hash, why),
                }
            }
        }
        for (owner, bytes) in frames {
            self.backend.island_frame(owner, bytes);
        }
        // A frame that would not apply ends its island in the driver.
        self.drop_ended_islands();
        for owner in ended {
            self.backend.island_ended(owner);
            self.islands.retain(|i| i.owner != owner);
        }

        // What the islands owe their own servers. Never `self.send`: an
        // island's event names a node the page's server never created.
        for (owner, bytes) in self.backend.take_island_outbound() {
            let Some(island) = self.islands.iter().find(|i| i.owner == owner) else { continue };
            if !island.conn.send(bytes) {
                eprintln!("eui: island {} went away", island.path);
                self.backend.island_ended(owner);
                self.islands.retain(|i| i.owner != owner);
            }
        }
        spoke
    }

    /// Drop the sockets of the islands the driver has ended.
    ///
    /// They used to outlive their island: a page `Mount` released the host,
    /// the socket kept talking, and its next frame was grafted under
    /// whatever node had since been given the host's index. And one kept
    /// over a `start_over` kept its path marked open, so returning to the
    /// page never redialled it.
    pub(in crate::app) fn drop_ended_islands(&mut self) {
        let ended = self.backend.take_islands_ended();
        if !ended.is_empty() {
            self.islands.retain(|i| !ended.contains(&i.owner));
        }
    }

    /// Dial the islands this tree asks for that are not open yet.
    ///
    /// Separate from `pump_islands` because it needs the event-loop proxy to
    /// build a waker, and `pump` has none.
    pub(in crate::app) fn dial_islands(&mut self, proxy: &Proxy) {
        // Only after a pump that asked (`owes_asking`): nothing new, nothing
        // new to dial.
        if !std::mem::take(&mut self.dial_due) {
            return;
        }
        // A page with no origin has nowhere to open an island (01 §7.5): a
        // pipe session's islands keep the children they were rendered with.
        if crate::dial::island_url(&self.url, "/").is_none() {
            return;
        }
        let wanted = self.backend.islands_wanted();
        // `islands_wanted` closes the islands the tree stopped asking for,
        // and their sockets must be gone before `open_island` hands one of
        // their owners to somebody else.
        self.drop_ended_islands();
        for (node, path) in wanted {
            // One session per distinct path (01 §2.7). A second island
            // naming a path already open is the same island as far as the
            // server is concerned, and opening a second socket for it would
            // cost exactly what the feature exists to save.
            if let Some(shared) = self.islands.iter().find(|i| i.path == path).map(|i| i.owner) {
                let _ = shared;
                continue;
            }
            let Some(owner) = self.backend.open_island(node, &path) else {
                // Past the ceiling, or a path this client will not dial.
                // Either way the node stays as the page rendered it.
                continue;
            };
            // The address is the page's origin and the island's path, and
            // it is built here rather than taken from the tree: §2.7 allows
            // a path and nothing else, so nothing the tree says can decide
            // where this connects.
            let Some(url) = crate::dial::island_url(&self.url, &path) else {
                self.backend.island_ended(owner);
                continue;
            };
            let p = Arc::clone(proxy);
            match transport::connect(&url, self.backend.hello(), self.cookie.clone(), self.host_loopback, move || {
                let _ = p.send_event(Wake::Transport);
            }) {
                Ok(conn) => self.islands.push(IslandSocket { owner, path, conn }),
                Err(e) => {
                    // 01 §2.7 again: an island that cannot be opened leaves
                    // the page alone, and is simply not open.
                    eprintln!("eui: island {path}: {e}");
                    self.backend.island_ended(owner);
                }
            }
        }
    }

    /// Open a socket for this tab's URL, with whatever the driver says the
    /// opening frame is now — a fresh `Hello` on the first attempt, and one
    /// offering the session back on every attempt after it (spec 01 §4.1).
    pub(in crate::app) fn dial(&mut self, proxy: &Proxy) {
        let hello = self.backend.hello();
        let p = Arc::clone(proxy);
        // 01 §7: the pipe this process was started on, once. It is talking
        // from the first byte — there is no handshake to wait out and no
        // other pipe to try — so it is `Up` at once and never `Trying`.
        #[cfg(has_native_net)]
        if crate::dial::is_pipe(&self.url) {
            match crate::pipe::stdio(hello, move || {
                let _ = p.send_event(Wake::Transport);
            }) {
                Ok(c) => {
                    self.fetch = Some(c.fetcher());
                    self.conn = Some(c);
                    self.link = Link::Up;
                }
                Err(e) => {
                    eprintln!("eui: {e}");
                    self.trouble = Some(e.to_string());
                    self.backend.close(e.to_string());
                    self.link = Link::Ended;
                }
            }
            return;
        }
        match transport::connect(&self.url, hello, self.cookie.clone(), self.host_loopback, move || {
            let _ = p.send_event(Wake::Transport);
        }) {
            Ok(c) => {
                // The half of the connection that goes and gets bytes, kept
                // apart from the socket because it outlives it — and because
                // `pump` asks *it* for every picture the tree names. A page
                // read over HTTPS makes its own (`Fetcher::alone`); a socket
                // session's is the connection's, and for three days it was
                // nobody's: the socket path was left with `fetch: None` when
                // the no-socket path was written, and every picture on every
                // live page arrived as an empty box while the headless tool,
                // which fetches for itself, drew them all.
                self.fetch = Some(c.fetcher());
                self.conn = Some(c);
                // Open is not talking. Until a frame arrives this is still
                // an attempt, and one that stalls is one to make again.
                self.link = Link::Trying { until: crate::time::Instant::now() + std::time::Duration::from_secs(20) };
            }
            // A URL the client refuses is not a network fault: trying it
            // again would refuse it again, in the same words, forever.
            //
            // And the words go on the glass, not only on stderr. This is a
            // window that never showed anything at all — no session, and in
            // a chromeless window no address bar either — so a refusal kept
            // to the log is one the person watching an empty rectangle has
            // no way to reach. `close` is what puts it on the page the
            // driver mounts for a session that ended, where it can be
            // selected and copied.
            Err(e @ transport::TransportError::Insecure(_)) => {
                eprintln!("eui: {e}");
                self.trouble = Some(e.to_string());
                self.backend.close(e.to_string());
                self.link = Link::Ended;
            }
            Err(e) => {
                eprintln!("eui: {e}");
                self.lost();
            }
        }
    }

    /// The GPU went away under every session on this device. Ends this one
    /// the way a refused tree or a dead socket does -- the reason kept on
    /// the blank page rather than only on stderr -- and does not retry:
    /// another socket would draw on the same lost device.
    pub(in crate::app) fn gpu_gone(&mut self, reason: &str) {
        self.trouble = Some(reason.to_owned());
        self.backend.close(reason.to_owned());
        self.conn = None;
        self.link = Link::Ended;
    }

    /// The socket is gone: count the attempt and say when the next is due.
    pub(in crate::app) fn lost(&mut self) {
        self.conn = None;
        self.tries = self.tries.saturating_add(1);
        let wait = backoff(self.tries.saturating_sub(1));
        self.link = Link::Lost { at: crate::time::Instant::now() + wait };
        eprintln!("eui: trying again in {:.1}s", wait.as_secs_f32());
    }

    /// The word last shown for this tab's socket, so the chrome is rebuilt
    /// when it changes and not once a frame.
    pub(in crate::app) fn link_changed(&mut self) -> bool {
        let word = self.link_word();
        if self.shown_link == word {
            return false;
        }
        self.shown_link = word;
        true
    }

    /// The word the address bar puts on the socket, if it needs one.
    pub(in crate::app) fn link_word(&self) -> Option<&'static str> {
        link_word_of(self.link, self.answered)
    }

    /// How the strip should show this tab.
    ///
    /// The component, not the manifest's name: one server serves many, so a
    /// Soli application with a gallery, a feed and a music view answers
    /// `demo-app` for all of them and three tabs of it would carry the
    /// same word three times. The name is the server's; the component is
    /// this session's.
    pub(in crate::app) fn view(&self) -> crate::chrome::TabView<'_> {
        let (origin, path) = split_origin(&self.url);
        let component = crate::chrome::component_of(&self.url);
        let title = if component.is_empty() { self.title.as_str() } else { component };
        // Back is live when the *application* would do something with it —
        // its own pages are its own, and 06 §1.3's `back` is how it is asked
        // to pop one — or, failing that, when the tab has been at another
        // address. Forward is the trail alone: the protocol has no event for
        // it, because a server that keeps a stack was never asked to keep
        // what it popped.
        crate::chrome::TabView {
            grants: self.perms.as_ref().map(|p| p.asked),
            title,
            origin,
            path,
            trust: Some(self.trust),
            link: self.link_word(),
            can_back: self.backend.takes_back() || self.at > 0,
            can_forward: self.at + 1 < self.history.len(),
            // Held rather than asked: this is rebuilt on every keystroke in
            // the address bar, and the answer is a file read.
            installed: self.installable,
        }
    }

    pub(in crate::app) fn send(&mut self, frames: Vec<Vec<u8>>) {
        // No socket, for whatever reason — never dialled, or dialled and
        // lost. Either way a frame the server must answer is held rather
        // than dropped: a reader whose click disappeared because the socket
        // happened to be down between two attempts has no way to know that,
        // and no reason to suspect it.
        if self.conn.is_none() && !matches!(self.link, Link::Ended) {
            let wanted: Vec<Vec<u8>> = frames.into_iter().filter(|f| f.first().copied().is_some_and(crate::transport::kind_needs_server)).collect();
            if wanted.is_empty() {
                // A `local(...)` handler ran and changed the tree in place,
                // or the window was resized. Nothing to tell anybody.
                return;
            }
            for f in wanted {
                hold_offline(&mut self.queued, f);
            }
            self.want_socket = true;
            return;
        }
        let Some(conn) = &self.conn else { return };
        for f in frames {
            let bytes = f.len() as u64;
            if !conn.send(f) {
                eprintln!("eui: connection gone");
                self.conn = None;
                return;
            }
            self.traffic.1 = self.traffic.1.saturating_add(bytes);
        }
    }

    /// Everything waiting on this tab's connection. `true` if it wants the
    /// glass redrawn — which it only gets while it is the active tab.
    pub(in crate::app) fn pump(&mut self) -> bool {
        let mut frames = Vec::new();
        let mut closed = None;
        // Either the socket's channel or, with no socket, the tab's own —
        // a page fetched over HTTPS still asks for its pictures.
        let rx = self.conn.as_ref().map(|c| &c.rx).or(self.inbox.as_ref());
        let mut arrived = false;
        if let Some(rx) = rx {
            while let Ok(msg) = rx.try_recv() {
                arrived = true;
                match msg {
                    // Decoded by the driver, wherever it runs: the window
                    // never reads a frame.
                    Incoming::Message(bytes) => {
                        self.answered = true;
                        // The socket spoke: this attempt worked, and the
                        // next break starts its own backoff from the top.
                        self.link = Link::Up;
                        self.tries = 0;
                        frames.push(bytes);
                    }
                    Incoming::Closed(e) => {
                        closed = Some(e);
                        break;
                    }
                    Incoming::Asset(hash, Ok(bytes)) => self.backend.asset_ready(hash, bytes),
                    Incoming::Asset(hash, Err(why)) => self.backend.asset_failed(hash, why),
                }
            }
        }
        for f in frames {
            self.traffic.0 = self.traffic.0.saturating_add(f.len() as u64);
            let out = self.backend.frame(f);
            self.send(out);
        }
        // Before the assets are asked for: an island's tree names pictures
        // exactly as the page's does, and its traffic is new too.
        let islands_spoke = self.pump_islands();
        // Only when there is something new to ask about (`owes_asking`).
        let ask = arrived || islands_spoke || std::mem::take(&mut self.owes_asking);
        if ask {
            // Each fetch is capped at what is left of the session's asset
            // budget (01 §2.2), and abandoned mid-stream past it.
            let (hashes, room) = self.backend.pending_assets();
            for hash in hashes {
                if let Some(fetch) = &self.fetch {
                    fetch.request_asset_within(hash, room);
                }
            }
        }
        self.dial_due = ask;
        // The socket has spoken, so what the page queued can go. It is sent
        // *after* the first frame rather than on connect, because until the
        // server has answered there is no telling whether it kept the tree
        // this reader is looking at or mounted a fresh one.
        //
        // The honest caveat, until a session can adopt a fetched tree
        // (01 §2.6): a fresh mount is the same render of the same state, so
        // its node ids are the same ids and the held event lands where it
        // was aimed — but that is a property of the encoder being
        // deterministic rather than a promise the protocol makes yet.
        if matches!(self.link, Link::Up) && !self.queued.is_empty() {
            let held = std::mem::take(&mut self.queued);
            self.send(held);
        }
        // 01 §7.4: a pipe does not come back. Either the application said
        // why it stopped and the window shows it, or it finished and the
        // window goes with it.
        #[cfg(has_native_net)]
        if let Some(e) = closed.as_ref().filter(|_| crate::dial::is_pipe(&self.url)) {
            self.conn = None;
            self.link = Link::Ended;
            match crate::pipe::ending(e, self.backend.closed()) {
                crate::pipe::Ending::Show(why) => {
                    eprintln!("eui: {why}");
                    self.trouble = Some(why.clone());
                    if self.backend.closed().is_none() {
                        self.backend.close(why);
                    }
                }
                crate::pipe::Ending::Finished => {
                    eprintln!("eui: the application closed its end of the pipe; closing the window");
                    request_exit();
                }
            }
            return self.backend.needs_redraw();
        }
        match closed {
            // An HTTP status is the server answering, not the network
            // failing: this address is not a session and will not become
            // one, so trying again would ask the same question and be told
            // the same thing, on a ladder, for ever. The reason goes on the
            // glass, where a window that never drew anything can show it.
            Some(e @ transport::TransportError::Refused(..)) => {
                eprintln!("eui: {e}");
                self.trouble = Some(e.to_string());
                self.backend.close(e.to_string());
                self.conn = None;
                self.link = Link::Ended;
            }
            // Spec 01 §4.1. The session is the server's; only the socket
            // broke. Say so, and go and get it back.
            Some(e) => {
                eprintln!("eui: the connection went away: {e}");
                self.lost();
            }
            None => {}
        }
        if let Some(c) = self.backend.closed() {
            // The session itself ended — a version, a refused tree, an
            // `Error` from the server. Another socket would end the same
            // way, so this one is not tried again.
            eprintln!("eui: closing: {c}");
            // Kept, not only logged: a reason that lives on stderr alone is
            // a reason nobody reading the window will ever see.
            self.trouble = Some(c.to_string());
            self.conn = None;
            self.link = Link::Ended;
        }
        self.backend.needs_redraw()
    }

    /// Spec 03 §7: the device is open exactly while the tab has a sound
    /// loaded — nothing playing, nothing running, no wakeups. A tab keeps
    /// its sound when it goes to the back, as a browser tab does.
    #[cfg(has_audio)]
    pub(in crate::app) fn sync_audio(&mut self, proxy: &Proxy) {
        let wanted = self.backend.audio_playing();
        match (wanted, self.audio.is_some()) {
            (true, false) => {
                let (tx, rx) = mpsc::channel();
                let proxy = Arc::clone(proxy);
                match crate::audio::Output::start(self.backend.audio_tap(), tx, move || {
                    let _ = proxy.send_event(Wake::Audio);
                }) {
                    Ok(out) => {
                        eprintln!("eui: audio out {} Hz, {} channel(s)", out.rate(), out.channels());
                        self.audio = Some(out);
                        self.audio_rx = Some(rx);
                    }
                    Err(e) => eprintln!("eui: no audio output: {e}"),
                }
            }
            (false, true) => {
                self.audio = None;
                self.audio_rx = None;
            }
            _ => {}
        }
    }

    /// No device to open, so nothing to keep in step with one. The driver
    /// goes on mixing — that is 03 §7's arithmetic and it is portable — and
    /// a page simply never asks for the samples.
    #[cfg(not(has_audio))]
    pub(in crate::app) fn sync_audio(&mut self, _proxy: &Proxy) {}

    /// What the audio thread produced since the last look: a sound's end.
    #[cfg(has_audio)]
    pub(in crate::app) fn drain_audio(&mut self) {
        let mut frames = Vec::new();
        if let Some(rx) = &self.audio_rx {
            while let Ok(f) = rx.try_recv() {
                frames.push(f);
            }
        }
        if !frames.is_empty() {
            self.send(frames);
        }
    }

    /// No thread, so nothing it produced.
    #[cfg(not(has_audio))]
    pub(in crate::app) fn drain_audio(&mut self) {}

    /// Let this tab go, worker and all.
    ///
    /// Dropping it is what ends the worker: the pipe closes, and the
    /// confined process on the other side of it exits. Everything else the
    /// tab owns — the socket, the sound, the textures — goes with it, and
    /// none of it was ever shared with another tab.
    pub(in crate::app) fn close(self, why: &str) {
        crate::driver::trace(|| format!("tab closed: {why}"));
        drop(self);
    }
}

/// What to put on the glass when a session is refused: the reason, and
/// where it is worth saying, the way out of it.
///
/// A certificate the client does not know is the one refusal a person is
/// likely to hit on purpose — a private CA, a `mkcert` name, a staging box
/// — and it is the one where the answer is a single environment variable
/// they cannot be expected to guess. The platform trust store carries it on
/// a desktop; on a phone there is no such store to read, so the name of the
/// flag has to be in the message.
#[cfg_attr(not(has_pins), allow(dead_code))]
fn refusal(why: &str) -> String {
    let cert = why.contains("certificate") || why.contains("UnknownIssuer") || why.contains("CaUsedAsEndEntity");
    if cert {
        format!("{why}\n\nThe certificate is signed by an authority this client does not know. EUI_CA_FILE=<pem> adds one — a mkcert root is at `$(mkcert -CAROOT)/rootCA.pem`. A phone has no platform trust store to read, so it must be named.")
    } else {
        why.to_owned()
    }
}
