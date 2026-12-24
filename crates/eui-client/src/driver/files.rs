use super::*;

impl Driver {
    // -------------------------------------------------------------- files

    /// Dialogs the tree asked for since the last call (spec 03 §3.2). The
    /// window opens them; nothing else may.
    pub fn take_file_asks(&mut self) -> Vec<FileAsk> {
        std::mem::take(&mut self.file_asks)
    }

    /// Scans the tree asked for and the window has not started (03 §3.3).
    pub fn take_nfc_asks(&mut self) -> Vec<NfcAsk> {
        std::mem::take(&mut self.nfc_asks)
    }

    /// A tag was read for the scan `token` opened.
    ///
    /// A scan ends when it reads something: the token is spent here, so a
    /// platform that delivers twice is answered once. A token nobody
    /// started is ignored — the window is trusted, but a bug in it must not
    /// put an event on the wire that no node asked for.
    pub fn scanned(&mut self, token: u32, uid: &str, records: &[NfcRecord]) -> Vec<Frame> {
        let Some(id) = self.scans.remove(&token) else { return Vec::new() };
        let Some(ix) = self.session.lookup(id) else { return Vec::new() };
        self.touched = true;
        let listed = records.iter().map(|r| Value::List(vec![Value::Str(r.kind.clone()), Value::Str(r.payload.clone())])).collect();
        self.emit(ix, EventKind::NfcTag, Value::List(vec![Value::Str(uid.to_owned()), Value::List(listed)]))
    }

    /// The scan `token` opened ended without reading anything.
    ///
    /// Nothing is reported, for the reason a dismissed dialog is not
    /// (06 §3): an application learns that someone held their phone up and
    /// thought better of it only if it is told, and it is not told.
    pub fn scan_ended(&mut self, token: u32) {
        if self.scans.remove(&token).is_some() {
            self.touched = true;
        }
    }

    /// Bytes a save is owed, for the window to append to the file the
    /// person named.
    pub fn take_writes(&mut self) -> Vec<FileWrite> {
        std::mem::take(&mut self.writes)
    }

    /// A token nothing else will carry.
    pub(in crate::driver) fn mint(&mut self) -> u32 {
        let t = self.next_token;
        self.next_token = self.next_token.saturating_add(1);
        t
    }

    /// Spec 03 §3.2: the person activated a node. If it carries `pick` or
    /// `save`, declares the handler that answers it, and the capability
    /// behind it was granted, the window is asked for the platform's own
    /// dialog.
    ///
    /// Three conditions, and every one of them is checked here rather than
    /// where the dialog opens: a dialog the person did not ask for is the
    /// whole of what makes a file picker dangerous.
    /// Spec 03 §3.3: the person activated a node carrying `nfc`. If it also
    /// declares a **server** handler for `nfc_tag` and the `nfc` capability
    /// was granted, the window is asked to start a scan.
    ///
    /// The three conditions are 03 §3.2's, word for word, and for the same
    /// reason: a scan the person did not ask for is the whole of what makes
    /// a reader dangerous. A tree that merely arrives starts nothing.
    pub(in crate::driver) fn offer_scan(&mut self, from: NodeIx) {
        let Some((ix, handler)) = self.target(from, EventKind::NfcTag) else { return };
        // A local chunk cannot be handed a tag: what a reader saw is the
        // server's, as both ends of a transfer are.
        if !matches!(handler, Handler::Server(_)) {
            return;
        }
        let Some(atom) = self.session.atom_id("nfc") else { return };
        let Some(node) = self.session.node(ix) else { return };
        let id = node.id;
        let prompt = match node.prop(atom) {
            Some(Value::Str(p)) => p.clone(),
            Some(Value::Null) | None => return,
            Some(_) => String::new(),
        };
        if self.granted & caps::NFC == 0 {
            eprintln!("eui: node {id} carries `nfc`, which needs a capability the person did not grant; nothing scans");
            return;
        }
        // One scan at a time per node, as one dialog is.
        if self.scans.values().any(|n| *n == id) {
            return;
        }
        let token = self.mint();
        self.scans.insert(token, id);
        self.nfc_asks.push(NfcAsk { token, node: id, prompt });
        self.touched = true;
    }

    /// Spec 03 §3.5: the person activated a node carrying `open`.
    ///
    /// The three conditions of §3.2, again and for the same reason: the
    /// node carries the prop, the capability was granted, and *the person
    /// activated it*. There is no op that opens an address and no event
    /// that reports one, so a tree that merely arrives opens nothing.
    ///
    /// The scheme is the whole of the danger. A platform opener is a URI
    /// dispatcher, not a browser: handed `file:`, `smb:` or whatever an
    /// application registered for itself, it runs that instead, with a
    /// string a server chose. So exactly one scheme is accepted here, and
    /// the check is a comparison rather than a parse.
    pub(in crate::driver) fn offer_open(&mut self, from: NodeIx) {
        let Some(atom) = self.session.atom_id("open") else { return };
        let Some(ix) = self.ancestor_where_prop(from, atom) else { return };
        let Some(node) = self.session.node(ix) else { return };
        let id = node.id;
        let Some(Value::Str(url)) = node.prop(atom) else { return };
        let url = url.clone();
        if self.granted & caps::NET_OPEN == 0 {
            eprintln!("eui: node {id} carries `open`, which needs a capability the person did not grant; nothing opens");
            return;
        }
        let Some(host) = https_host(&url) else {
            eprintln!("eui: node {id} carries an `open` that is not an https address; nothing opens");
            return;
        };
        // The person is told where they are going, by the client and not by
        // the application: the text on the node is the server's to write,
        // and this line is not.
        eprintln!("eui: opening {host} in your browser, because you activated node {id}");
        self.opening = Some(url);
    }

    /// Spec 02 §5.2: a batch asked to say one line to the person.
    ///
    /// Unlike every other op this one is *declined* rather than refused: a
    /// session whose person said no to notifications goes on running and
    /// draws everything it drew before, because a notification is not part
    /// of the document. Nothing is reported either way, so an application
    /// cannot tell a machine with no notifier from a person who said no
    /// (08 §8) -- which is the same answer `open` gives, for the same
    /// reason.
    pub(in crate::driver) fn note(&mut self, title: &str, body: &str, tag: &str) {
        if self.granted & caps::NOTIFICATIONS == 0 {
            if !self.said_no_notify {
                self.said_no_notify = true;
                eprintln!("eui: the application asked to notify you, which needs a capability you did not grant; nothing is shown");
            }
            return;
        }
        // A platform draws the title and nothing else when there is no
        // body, and a blank rectangle when there is no title. The second is
        // not worth raising.
        let title = one_line(title, false);
        if title.is_empty() {
            eprintln!("eui: the application asked to notify you with no title; nothing is shown");
            return;
        }
        // The window may not have looked since the last batch -- it looks
        // when it pumps, and a session that arrived in the background can
        // pump late. A queue is not a backlog: what is stale here is the
        // notification nobody has seen yet, so the oldest goes.
        while self.notes.len() >= MAX_PENDING_NOTES {
            self.notes.remove(0);
        }
        self.notes.push(Note { title, body: one_line(body, true), tag: one_line(tag, false) });
    }

    /// The nearest node at or above `from` carrying `atom`.
    pub(in crate::driver) fn ancestor_where_prop(&self, from: NodeIx, atom: u32) -> Option<NodeIx> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if node.prop(atom).is_some() {
                return Some(ix);
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    pub(in crate::driver) fn offer_files(&mut self, from: NodeIx) {
        for (kind, prop) in [(EventKind::FilePick, "pick"), (EventKind::FileSave, "save")] {
            let Some((ix, handler)) = self.target(from, kind) else { continue };
            // A local chunk cannot be given a file and cannot answer with
            // one: both ends of a transfer are the server's.
            if !matches!(handler, Handler::Server(_)) {
                continue;
            }
            let Some(atom) = self.session.atom_id(prop) else { continue };
            let Some(node) = self.session.node(ix) else { continue };
            let id = node.id;
            let Some(value) = node.prop(atom).cloned() else { continue };
            // One dialog at a time per node: a second click while the
            // first is open must not stack two of them.
            if self.asks.values().any(|a| a.node == id) {
                continue;
            }
            let want = match kind {
                EventKind::FilePick => {
                    let (accept, flags, max) = match &value {
                        Value::Str(a) => (a.clone(), 0, DEFAULT_UPLOAD_BYTES),
                        Value::List(l) => {
                            let accept = match l.first() {
                                Some(Value::Str(a)) => a.clone(),
                                _ => String::new(),
                            };
                            let flags = match l.get(1) {
                                Some(Value::Int(f)) => *f,
                                _ => 0,
                            };
                            let max = match l.get(2) {
                                Some(Value::Int(m)) if *m > 0 => (*m as u64).min(MAX_UPLOAD_BYTES),
                                _ => DEFAULT_UPLOAD_BYTES,
                            };
                            (accept, flags, max)
                        }
                        _ => (String::new(), 0, DEFAULT_UPLOAD_BYTES),
                    };
                    // Bit 1 asks for the camera, bit 2 for a recording.
                    // Both together is a contradiction and the camera wins,
                    // because a client that guessed would guess differently
                    // from the next one.
                    //
                    // Either one gets exactly one file: neither platform
                    // photographs or records several things in one sheet,
                    // and a `multiple` the sheet cannot honour is a promise
                    // to the server that the client would then break.
                    let source = if flags & 2 != 0 {
                        PickSource::Camera
                    } else if flags & 4 != 0 {
                        PickSource::Microphone
                    } else {
                        PickSource::Held
                    };
                    FileWant::Open { accept, multiple: flags & 1 != 0 && source == PickSource::Held, max, source }
                }
                _ => {
                    let name = match &value {
                        Value::Str(n) => basename(n).to_owned(),
                        Value::List(l) => match l.first() {
                            Some(Value::Str(n)) => basename(n).to_owned(),
                            _ => String::new(),
                        },
                        _ => String::new(),
                    };
                    FileWant::Save { name: if name.is_empty() { "download".into() } else { name } }
                }
            };
            // The capability is whatever *this* sheet needs, which for a
            // `pick` is not known until its flags have been read: taking a
            // photograph and reading a folder are not the same grant, and
            // reading the prop is what says which one was asked for.
            let cap = match &want {
                FileWant::Open { source, .. } => source.capability(),
                FileWant::Save { .. } => caps::FS_SAVE,
            };
            if self.granted & cap == 0 {
                eprintln!("eui: node {id} carries `{prop}`, which needs a capability the person did not grant; nothing opens");
                continue;
            }
            let token = self.mint();
            let ask = FileAsk { token, node: id, want };
            self.asks.insert(token, ask.clone());
            self.file_asks.push(ask);
            self.touched = true;
        }
    }

    /// The node under `at` that would take a dropped file: it carries the
    /// `drop` prop and a **server** handler for `file_pick`. Both, or
    /// nothing — the same rule the dialog follows, for the same reason
    /// (spec 03 §3.2): a local chunk cannot be given a file, because both
    /// ends of a transfer are the server's.
    pub(in crate::driver) fn file_drop_target(&mut self, at: (f32, f32)) -> Option<(NodeIx, u32, u64)> {
        let hit = self.hit_now(at.0, at.1)?;
        let (ix, handler) = self.target(hit, EventKind::FilePick)?;
        if !matches!(handler, Handler::Server(_)) {
            return None;
        }
        let atom = self.session.atom_id("drop")?;
        let node = self.session.node(ix)?;
        let id = node.id;
        let value = node.prop(atom).cloned()?;
        // `drop` is the shape of `pick` (spec 03 §3.2) and only its ceiling
        // matters here: a dialog's `accept` filters what can be chosen, and
        // nothing filters what a hand lets go of. The application refuses
        // what it does not want, and says why.
        let max = match &value {
            Value::List(l) => match l.get(2) {
                Some(Value::Int(m)) if *m > 0 => (*m as u64).min(MAX_UPLOAD_BYTES),
                _ => DEFAULT_UPLOAD_BYTES,
            },
            _ => DEFAULT_UPLOAD_BYTES,
        };
        Some((ix, id, max))
    }

    /// A file is being dragged over the window, or has left it. `at` is
    /// where the pointer is, `None` when the drag ended or went away.
    ///
    /// Reports `file_drag` on the node that would take it — once on
    /// entering, once on leaving — so the box can show it would. Nothing
    /// is read and nothing is transferred: this is the announcement, and
    /// [`Self::file_dropped`] is the act.
    pub fn file_dragged(&mut self, at: Option<(f32, f32)>) -> Vec<Frame> {
        let found = at.and_then(|p| self.file_drop_target(p));
        let now = found.as_ref().map(|(_, id, _)| *id);
        if now == self.drop_over {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(old) = self.drop_over.take() {
            if let Some(ix) = self.session.lookup(old) {
                out.extend(self.emit(ix, EventKind::FileDrag, Value::List(vec![Value::Bool(false)])));
            }
        }
        if let Some((ix, id, _)) = found {
            // Without the grant there is no drop to come, so there is no
            // point lighting a box that will take nothing.
            if self.granted & caps::FS_PICK != 0 {
                self.drop_over = Some(id);
                out.extend(self.emit(ix, EventKind::FileDrag, Value::List(vec![Value::Bool(true)])));
            }
        }
        self.touched = true;
        out
    }

    /// Files were let go over the window at `at`: one `file_pick` event
    /// each and an upload id each, exactly as the dialog gives
    /// ([`Self::picked`]) — a drop and a pick differ in the gesture and in
    /// nothing after it.
    ///
    /// Needs `fs.pick`. A window that drops without it gets nothing and the
    /// application is told nothing, which is the same silence a capability
    /// that was not granted gives everywhere else (spec 08 §3).
    pub fn file_dropped(&mut self, at: (f32, f32), files: Vec<(String, u64)>) -> (Vec<u32>, Vec<Frame>) {
        let mut out = self.file_dragged(None);
        if self.granted & caps::FS_PICK == 0 {
            eprintln!("eui: a file was dropped, which needs `fs.pick`; the person did not grant it, so nothing arrives");
            return (Vec::new(), out);
        }
        let Some((ix, node, max)) = self.file_drop_target(at) else { return (Vec::new(), out) };
        self.touched = true;
        let mut ids = Vec::new();
        for (name, size) in files {
            let id = self.mint();
            let name = basename(&name).to_owned();
            let payload = Value::List(vec![Value::Int(i64::from(id)), Value::Str(name), Value::Int(i64::try_from(size).unwrap_or(i64::MAX))]);
            out.extend(self.emit(ix, EventKind::FilePick, payload));
            if size > max {
                out.push(Frame::Upload(Transfer { id, seq: 0, flag: Chunked::Abort, bytes: format!("file is {size} bytes; this one accepts {max}").into_bytes() }));
            } else {
                self.uploads.insert(id, Upload { node, seq: 0, sent: 0, max });
            }
            ids.push(id);
        }
        (ids, out)
    }

    /// The person chose files in the dialog `token` opened: one `file_pick`
    /// event each, and an upload id each for the window to stream against.
    ///
    /// A file past the ceiling the node asked for gets its event and an
    /// immediate abort, so the application can say why rather than watch
    /// nothing happen; its id accepts no chunks.
    pub fn picked(&mut self, token: u32, files: Vec<(String, u64)>) -> (Vec<u32>, Vec<Frame>) {
        let Some(ask) = self.asks.remove(&token) else { return (Vec::new(), Vec::new()) };
        let FileWant::Open { max, .. } = ask.want else { return (Vec::new(), Vec::new()) };
        self.touched = true;
        let Some(ix) = self.session.lookup(ask.node) else { return (Vec::new(), Vec::new()) };
        let (mut ids, mut out) = (Vec::new(), Vec::new());
        for (name, size) in files {
            let id = self.mint();
            let name = basename(&name).to_owned();
            let payload = Value::List(vec![Value::Int(i64::from(id)), Value::Str(name), Value::Int(i64::try_from(size).unwrap_or(i64::MAX))]);
            out.extend(self.emit(ix, EventKind::FilePick, payload));
            if size > max {
                out.push(Frame::Upload(Transfer { id, seq: 0, flag: Chunked::Abort, bytes: format!("file is {size} bytes; this one accepts {max}").into_bytes() }));
            } else {
                self.uploads.insert(id, Upload { node: ask.node, seq: 0, sent: 0, max });
            }
            ids.push(id);
        }
        (ids, out)
    }

    /// The dialog `token` opened was dismissed. A cancel is not an event:
    /// nothing happened, and the application hears nothing.
    pub fn dialog_dismissed(&mut self, token: u32) {
        if self.asks.remove(&token).is_some() {
            self.touched = true;
        }
    }

    /// Bytes of an upload, in order, framed for the wire. `last` closes it.
    pub fn upload_chunk(&mut self, id: u32, bytes: &[u8], last: bool) -> Vec<Frame> {
        let Some(up) = self.uploads.get(&id) else { return Vec::new() };
        self.touched = true;
        let (mut seq, sent, max) = (up.seq, up.sent, up.max);
        let total = sent.saturating_add(bytes.len() as u64);
        if total > max {
            self.uploads.remove(&id);
            return vec![Frame::Upload(Transfer { id, seq, flag: Chunked::Abort, bytes: format!("more than the {max} bytes this one accepts").into_bytes() })];
        }
        let mut out = Vec::new();
        let mut rest = bytes;
        loop {
            let take = rest.len().min(MAX_TRANSFER_CHUNK_BYTES);
            let (head, tail) = rest.split_at(take);
            let done = last && tail.is_empty();
            out.push(Frame::Upload(Transfer { id, seq, flag: if done { Chunked::Last } else { Chunked::More }, bytes: head.to_vec() }));
            seq = seq.saturating_add(1);
            rest = tail;
            if rest.is_empty() {
                break;
            }
        }
        if last {
            self.uploads.remove(&id);
        } else if let Some(up) = self.uploads.get_mut(&id) {
            up.seq = seq;
            up.sent = total;
        }
        out
    }

    /// The window could not read what the person picked. The server is told
    /// so it can stop waiting for bytes that are not coming.
    pub fn upload_failed(&mut self, id: u32, why: String) -> Vec<Frame> {
        if self.uploads.remove(&id).is_none() {
            return Vec::new();
        }
        self.touched = true;
        let mut bytes = why.into_bytes();
        bytes.truncate(eui_proto::limits::MAX_ABORT_REASON);
        vec![Frame::Upload(Transfer { id, seq: 0, flag: Chunked::Abort, bytes })]
    }

    /// The person chose where what this node offers should go. The server
    /// is asked for it; the path stays with the window.
    pub fn saving(&mut self, token: u32, name: String) -> Vec<Frame> {
        let Some(ask) = self.asks.remove(&token) else { return Vec::new() };
        if !matches!(ask.want, FileWant::Save { .. }) {
            return Vec::new();
        }
        self.touched = true;
        let Some(ix) = self.session.lookup(ask.node) else { return Vec::new() };
        self.saves.insert(ask.node, Save { token, seq: 0, written: 0 });
        self.emit(ix, EventKind::FileSave, Value::Str(basename(&name).to_owned()))
    }

    /// A chunk of what a save is owed (spec 01 §6).
    ///
    /// The client writes a file only where the person just said, and only
    /// for the node they activated: a blob for anything else is a server
    /// trying to put bytes on a disk nobody offered it, and ends the
    /// session.
    pub(in crate::driver) fn blob(&mut self, t: Transfer) -> Vec<Frame> {
        let Some(save) = self.saves.get_mut(&t.id) else {
            self.closed = Some(Close::Protocol("a blob for a save nobody asked for"));
            return vec![Frame::Error { code: 104, message: "blob for a save nobody asked for".into() }];
        };
        let token = save.token;
        if t.seq != save.seq {
            self.saves.remove(&t.id);
            self.writes.push(FileWrite { token, flag: Chunked::Abort, bytes: b"the server sent the chunks out of order".to_vec() });
            return Vec::new();
        }
        match t.flag {
            Chunked::Abort => {
                self.saves.remove(&t.id);
                self.writes.push(FileWrite { token, flag: Chunked::Abort, bytes: t.bytes });
            }
            flag => {
                let written = save.written.saturating_add(t.bytes.len() as u64);
                if written > MAX_SAVE_BYTES {
                    self.saves.remove(&t.id);
                    self.writes.push(FileWrite { token, flag: Chunked::Abort, bytes: format!("more than the {MAX_SAVE_BYTES} bytes one save may write").into_bytes() });
                    return Vec::new();
                }
                save.written = written;
                save.seq = save.seq.saturating_add(1);
                if matches!(flag, Chunked::Last) {
                    self.saves.remove(&t.id);
                }
                self.writes.push(FileWrite { token, flag, bytes: t.bytes });
            }
        }
        Vec::new()
    }

    /// Text the person copied or cut since the last call, for the clipboard.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.clipboard.take()
    }

    /// The address the person asked to open since the last call, already
    /// checked: `https:`, a host, and nothing that is not a URL.
    ///
    /// The window hands this to the platform. Nothing goes back to the
    /// server -- not that it opened, not that it failed, not when. An
    /// answer would be a probe for whether there is a browser here at all,
    /// and a clock beside it (08 §8).
    pub fn take_open(&mut self) -> Option<String> {
        self.opening.take()
    }

    /// The lines a batch asked to say to the person since the last call,
    /// already decided on: the capability is granted, the batch was within
    /// its four, and every one of them has a title.
    ///
    /// The window hands these to the machine's notifier. Nothing goes back
    /// to the server -- not that one was shown, not that it was clicked,
    /// not that this machine has no notifier at all (08 §8).
    pub fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    /// What the painter needs to draw the focused field's caret and
    /// selection, with the scroll that keeps the caret in view — updated
    /// here, once per paint.
    pub(in crate::driver) fn editing(&mut self) -> Option<Editing> {
        let Some(f) = self.focused.filter(|f| self.is_editable(*f)) else {
            self.ime_spot = None;
            self.caret_due = None;
            return None;
        };
        let out = self.editing_of(f);
        if out.is_none() {
            self.ime_spot = None;
            self.caret_due = None;
        }
        out
    }

    /// Spec 03 §3: the caret blinks. Half a period on, half off — and the
    /// clock starts again every time the caret moves, so it is up for the
    /// whole of that first half and typing is never interrupted by a bar
    /// that happens not to be there.
    ///
    /// The `until` this puts on the frame is what makes the window come
    /// back: a focused field costs two paints a second, which is what a
    /// blinking caret costs anywhere.
    pub(in crate::driver) fn caret_blink(&mut self, at: (NodeIx, usize, usize, usize)) -> bool {
        if self.caret_was != Some(at) {
            self.caret_was = Some(at);
            self.caret_since = self.now;
        }
        let elapsed = self.now.saturating_duration_since(self.caret_since).as_secs_f32();
        if elapsed >= CARET_BLINK_FOR {
            self.caret_due = None;
            return true;
        }
        let into = elapsed.rem_euclid(CARET_BLINK);
        self.caret_due = Some(self.now + Duration::from_secs_f32((CARET_BLINK - into).max(0.001)));
        elapsed.rem_euclid(CARET_BLINK * 2.0) < CARET_BLINK
    }

    pub(in crate::driver) fn editing_of(&mut self, f: NodeIx) -> Option<Editing> {
        let rect = self.layout.rect(f)?;
        let style = eui_layout::Style::resolve(&self.session.style_of(f), &self.resolved);
        let text = self.session.text_of(f).unwrap_or("").to_owned();
        let secret = self.session.is_secret(f);
        let display = if secret { eui_tree::secret_display(&text) } else { text.clone() };
        let shaped = self.text.shape(&display, style.font, Some((rect.w - style.inset_h()).max(0.0)), style.line_clamp);
        let pre = self.preedit.len();
        let id = self.session.node(f)?.id;
        let edit = self.edits.get_mut(&id)?;
        let shown = |o: usize| {
            let at = if o > edit.caret { o.saturating_add(pre) } else { o };
            if secret {
                eui_tree::secret_offset(&text, at)
            } else {
                at
            }
        };
        let caret = {
            let at = edit.caret.saturating_add(pre);
            if secret {
                eui_tree::secret_offset(&text, at)
            } else {
                at
            }
        };
        let inner_w = (rect.w - style.inset_h()).max(0.0);
        let inner_h = (rect.h - style.inset_v()).max(0.0);
        let cx = shaped.caret(caret).0;
        if cx - edit.scroll_x > inner_w {
            edit.scroll_x = cx - inner_w;
        } else if cx < edit.scroll_x {
            edit.scroll_x = cx;
        }
        if shaped.metrics.width <= inner_w {
            edit.scroll_x = 0.0;
        }
        let pad = style.text_pad_x(inner_w, shaped.metrics.width);
        let (cx, cy) = shaped.caret(caret);
        let origin_x = rect.x + style.border.l + style.padding.l - edit.scroll_x + pad;
        let origin_y = rect.y + style.border.t + style.padding.t + if inner_h > shaped.metrics.height { (inner_h - shaped.metrics.height) * 0.5 } else { 0.0 };
        let above = style.font.size * 0.9;
        let below = style.font.size * 0.25;
        self.ime_spot = Some(eui_layout::Rect::new(origin_x + cx, origin_y + cy - above, 1.0, above + below));
        let r = edit.selection();
        let (start, end) = (shown(r.start), shown(r.end));
        let caret_on = self.caret_blink((f, start, end, caret));
        Some(Editing { node: f, start, end, caret, scroll_x: self.edits.get(&id).map_or(0.0, |e| e.scroll_x), caret_on })
    }

    /// Spec 06 §3: a composition is local. The field shows its buffer plus
    /// the preedit; nothing leaves the client until the method commits.
    pub(in crate::driver) fn preedit(&mut self, t: String) {
        let Some(f) = self.focused.filter(|f| self.is_editable(*f)) else {
            return;
        };
        self.preedit = t;
        let _ = self.edit_mut(f);
        self.show_edit(f);
        self.note_typing(f);
    }

    /// Put the field's value, with any composition at the caret, into the tree.
    pub(in crate::driver) fn show_edit(&mut self, f: NodeIx) {
        let id = self.session.node(f).map(|n| n.id).unwrap_or(0);
        let Some(edit) = self.edits.get(&id) else {
            return;
        };
        let mut value = edit.value.clone();
        value.insert_str(edit.caret.min(value.len()), &self.preedit);
        self.session.set_text_local(f, value);
        self.invalidate();
    }

    /// Where an input method should put its candidate window: the box of the
    /// focused node that takes typing, if any.
    ///
    /// That is an `input` or a `textarea`, and also any node carrying
    /// `typing` (03 §3.1) — the node that owns its own caret. The second is
    /// what raises the soft keyboard on a phone: there, the keyboard *is*
    /// this call (`set_ime_allowed` is `becomeFirstResponder` on iOS), so a
    /// code editor or a pattern grid built out of a box and `key_down` could
    /// be looked at and never typed into. It reads as the view being
    /// read-only, because nothing anywhere reports an error: the keys the
    /// application is waiting for are simply never pressed.
    ///
    /// Nothing else changes for such a node. iOS sends typing as ordinary
    /// key events — one `Key::Character` per character, `Backspace` named —
    /// so what arrives once the keyboard is up is the `key_down` the view
    /// already handles, and the client still owns no caret here.
    pub fn ime_area(&self) -> Option<eui_layout::Rect> {
        let f = self.focused.filter(|f| self.is_editable(*f) || self.takes_typing(*f))?;
        if self.is_editable(f) {
            return self.ime_spot.or_else(|| self.layout.rect(f));
        }
        self.layout.rect(f)
    }

    /// Does this node declare `typing`?
    ///
    /// Opt-in, and deliberately not inferred from holding a `key_down`: a
    /// page that handles a shortcut at its root would then raise the phone's
    /// keyboard on any focus at all and have no way to decline it.
    pub(in crate::driver) fn takes_typing(&self, ix: NodeIx) -> bool {
        self.session.atom_id("typing").and_then(|atom| self.session.node(ix).and_then(|n| n.prop(atom))) == Some(&Value::Bool(true))
    }

    pub(in crate::driver) fn key(&mut self, key: &str, modifiers: u32, down: bool) -> Vec<Frame> {
        let bit = match key {
            "Shift" => 1,
            "Control" => 2,
            "Alt" => 4,
            "Meta" | "Super" => 8,
            _ => 0,
        };
        self.held = if down { modifiers | bit } else { modifiers & !bit };
        // Shift pressed or let go in the middle of a score drag changes what
        // the hand's travel means: the note goes again from where it was.
        if bit == 1 {
            if let Some(drag) = self.pointer.score_drag.as_mut() {
                drag.at = Some((self.pointer.x, self.pointer.y));
                self.redraw = true;
            }
        }
        // Navigation keys belong to the client and are never reported —
        // except that `Tab` and `Shift+Tab` belong to a focused node that
        // declared `typing` (03 §3.1). A terminal means the tab character by
        // `Tab`, and the node that already said it takes typed text without
        // being a field is the one that means it.
        //
        // `Ctrl+Shift+Tab` is the way out and nothing may take it: it moves
        // focus backwards whatever the tree says, which is what keeps a
        // surface that holds both tabs from stranding anyone in it.
        // 03 §1.4, protocol 10: the arrows move a score's selected note, and
        // are consumed while there is one to move.
        if let Some(out) = self.score_key(key, modifiers, down) {
            return out;
        }
        if key == "Tab" {
            let shift = modifiers & 1 != 0;
            let ctrl = modifiers & 2 != 0;
            let held = !(ctrl && shift) && self.focused.is_some_and(|f| self.takes_typing(f));
            if !held {
                return if down { self.move_focus(shift) } else { Vec::new() };
            }
        }
        // Spec 03 §3: the scrolling keys belong to the client only while
        // nothing that wants keys has focus. A field has them; so does a
        // pattern editor, a grid or a game that asked for `key_down` — an
        // application that cannot use the arrows is not much of one, and a
        // scroller anywhere in the tree used to be enough to take them.
        // 03 §3.4: a focused track handle takes the arrows, the page keys and
        // the ends, and they are consumed -- only the `change` is reported.
        // Before the scrolling keys, or a slider near the bottom of a page
        // would scroll it instead of moving.
        if down {
            if let Some(out) = self.track_key(key, modifiers) {
                return out;
            }
        }
        // Whether the *key* was claimed, not merely whether somebody up the
        // path listens for keys at all.
        //
        // `ancestor_keyed(f).is_some()` was too blunt: it withheld every
        // scrolling key the moment any ancestor carried a `key_down`
        // handler, however narrow that handler's `keys` prop was. An
        // application that puts its shortcuts on the root — which is the
        // only place a page-wide shortcut can live, since there is no
        // global key handler (06 §5) — therefore lost the arrows, the page
        // keys and the ends everywhere, and its pages could not be
        // scrolled from the keyboard at all.
        //
        // 03 §3.1 is explicit that the two are different: a node carrying
        // `keys` "is sent **only** the keys it names, and **only those**
        // are withheld from the client's own meaning". `key_claim` already
        // answers exactly that question; this asks it instead.
        //
        // An editable node still keeps them unconditionally: inside one,
        // the arrows and the ends are editing the text and no prop may
        // take them away.
        let claimed = self.focused.is_some_and(|f| self.is_editable(f) || self.key_claim(f, key) == Claim::Claimed);
        if down && modifiers & 0b1110 == 0 && matches!(key, "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown" | "Home" | "End") && !claimed {
            if let Some(out) = self.scroll_key(key) {
                return out;
            }
        }
        // 06 §6.1 step 5: `Escape` puts down what is in the hand. It is
        // tested before focus, because a pointer drag leaves focus wherever it
        // was — usually nowhere — and the guard below would swallow the key.
        if down && key == "Escape" && self.pointer.drag.is_some_and(|d| d.grabbed) {
            return self.finish_drag(true);
        }
        // The same for a hand on a track: the gesture did not happen.
        if down && key == "Escape" && self.track.as_ref().is_some_and(|d| d.holding) {
            self.pointer.pressed_on = None;
            return self.track_cancel();
        }
        // 03 §3: a thing that can be moved is picked up with `Space` and put
        // down with it, and the arrows move it in between. Nothing is claimed
        // until it is grabbed, and `Space` is claimed only where there is no
        // `click` to stand for. It reports what a pointer drag reports and
        // nothing else, so a server needs no second path for the keyboard.
        if down {
            if let Some(out) = self.drag_key(key, modifiers) {
                return out;
            }
        }
        let Some(f) = self.focused else {
            return Vec::new();
        };
        if key == "Escape" {
            if !down {
                return Vec::new();
            }
            // 03 §3: Escape shuts what is open before it lets go of focus.
            // It used to return here always, so no dialog, sheet, menu or
            // popover could close on it — the server never learned the key
            // had been pressed. Now anything on the path that asked for keys
            // hears it, and focus stays where it is so the surface can put it
            // back where it belongs; with nothing listening, Escape means what
            // it always meant.
            if self.key_claim(f, key) == Claim::Ignored {
                return self.set_focus(None, false);
            }
            return self.emit(f, EventKind::KeyDown, Value::List(vec![Value::Str(key.to_owned()), Value::Int(i64::from(modifiers))]));
        }
        let claim = self.key_claim(f, key);
        let mut out = Vec::new();
        // 03 §3.1: whether the client's own editing had a use for this key.
        // It is the whole of the rule inside a field — a key the client used
        // is one it *keeps*, and a key it could not use is one it yields, so
        // `Backspace` reaches the application exactly when there was nothing
        // to delete. Reporting it either way would leave the application
        // unable to tell the two apart, which is the same as not reporting it.
        let mut used = false;
        if down {
            let editable = self.is_editable(f);
            match key {
                // The first tier: editing the text is never withheld. A field
                // you cannot type into is not a field, and no prop may make
                // one — so this arm runs before the claim is consulted, and
                // `edit_key` declines when it has nothing to do.
                _ if editable && self.edit_key(f, key, modifiers) => used = true,
                "Enter" if self.session.node(f).map(|n| n.kind) == Some(NodeKind::Input) => {
                    // The value goes either way. A server that claimed `Enter`
                    // — to take the highlighted suggestion rather than the text
                    // that was typed — still needs to know what was typed, and
                    // needs it *before* the key that acts on it. What a claim
                    // withholds is the `submit`, exactly as a claim on a button
                    // withholds the `click` it stands for.
                    out.extend(self.commit_edit(f));
                    if claim != Claim::Claimed {
                        out.extend(self.emit(f, EventKind::Submit, Value::Null));
                    }
                }
                // A node that handles keys is not activated by `Enter` or
                // `Space`: it asked for the keys, and in a tracker `Space`
                // is what starts the song, not a click on the pattern.
                "Enter" | " " if !editable && claim != Claim::Claimed => {
                    out.extend(self.activate(f));
                }
                _ => {}
            }
        }
        let kind = if down { EventKind::KeyDown } else { EventKind::KeyUp };
        if claim != Claim::Ignored && !used {
            out.extend(self.emit(f, kind, Value::List(vec![Value::Str(key.to_owned()), Value::Int(i64::from(modifiers))])));
        }
        out
    }

    /// Whether the node that would handle this key actually asked for it.
    ///
    /// Spec 03 §3: the caret, the selection and the clipboard belong to the
    /// client. True when the key was an editing key and has been applied.
    pub(in crate::driver) fn edit_key(&mut self, f: NodeIx, key: &str, modifiers: u32) -> bool {
        let (shift, ctrl) = (modifiers & 1 != 0, modifiers & (2 | 8) != 0);
        let multiline = self.session.node(f).map(|n| n.kind) == Some(NodeKind::TextArea);
        let secret = self.session.is_secret(f);
        let Some(edit) = self.edit_mut(f) else {
            return false;
        };
        // 03 §3.1, the third tier: a key the client's own editing would not
        // act on is not the client's to keep. `Backspace` with nothing before
        // the caret is not editing — it is a gesture the field has no answer
        // for, so the field is not the one to answer it, and a tag list above
        // can take it as "remove the last".
        //
        // A fingerprint rather than a predicate per arm, because a
        // fingerprint cannot drift out of step with the arms it guards: every
        // arm that changes the value changes its length.
        let before = (edit.value.len(), edit.caret, edit.anchor);
        let mut copied = None;
        let mut hid = false;
        let mut restored = false;
        let selected = !edit.selection().is_empty();
        if (key == "Backspace" && (selected || edit.caret > 0))
            || (key == "Delete" && (selected || edit.caret < edit.value.len()))
            || (ctrl && matches!(key, "x" | "X") && selected)
            || (key == "Enter" && multiline)
        {
            edit.remember(secret);
        }
        match key {
            "z" | "Z" | "y" | "Y" if ctrl && !secret && modifiers & 4 == 0 => {
                restored = edit.restore(shift || key.eq_ignore_ascii_case("y"));
            }
            "Backspace" => edit.delete(false),
            "Delete" => edit.delete(true),
            "ArrowLeft" => {
                let r = edit.selection();
                let at = if ctrl {
                    word_left(&edit.value, edit.caret)
                } else if !shift && !r.is_empty() {
                    r.start
                } else {
                    prev_char(&edit.value, edit.caret)
                };
                edit.place(at, shift);
            }
            "ArrowRight" => {
                let r = edit.selection();
                let at = if ctrl {
                    word_right(&edit.value, edit.caret)
                } else if !shift && !r.is_empty() {
                    r.end
                } else {
                    next_char(&edit.value, edit.caret)
                };
                edit.place(at, shift);
            }
            "Home" => {
                let at = if ctrl { 0 } else { line_bounds(&edit.value, edit.caret).0 };
                edit.place(at, shift);
            }
            "End" => {
                let at = if ctrl { edit.value.len() } else { line_bounds(&edit.value, edit.caret).1 };
                edit.place(at, shift);
            }
            "a" | "A" if ctrl => {
                edit.anchor = 0;
                edit.caret = edit.value.len();
            }
            "c" | "C" if ctrl => {
                let r = edit.selection();
                if !r.is_empty() {
                    if secret {
                        hid = true;
                    } else {
                        copied = Some(edit.value[r].to_owned());
                    }
                }
            }
            "x" | "X" if ctrl => {
                let r = edit.selection();
                if !r.is_empty() {
                    if !secret {
                        copied = Some(edit.value[r].to_owned());
                    }
                    edit.delete(false);
                }
            }
            // Up and down a textarea are the caret's, not the scroller's.
            //
            // They were nobody's: the arms below `ArrowLeft` stopped at the
            // ends of *a* line and there was no way to leave one, so a
            // letter of more than one line could be typed and never
            // navigated -- the keys fell through to the scroller, the view
            // moved and the caret stayed. Logical lines, like `Home` and
            // `End` beside them: the column is kept where the next line is
            // long enough to hold it, and the first and last lines lead to
            // the ends of the text, which is where every editor puts them.
            "ArrowUp" | "ArrowDown" if multiline => {
                let (start, end) = line_bounds(&edit.value, edit.caret);
                let col = edit.caret.saturating_sub(start);
                let mut at = if key == "ArrowUp" {
                    if start == 0 {
                        0
                    } else {
                        let (above, above_end) = line_bounds(&edit.value, start - 1);
                        above + col.min(above_end - above)
                    }
                } else if end >= edit.value.len() {
                    edit.value.len()
                } else {
                    let (below, below_end) = line_bounds(&edit.value, end + 1);
                    below + col.min(below_end - below)
                };
                // A column counted in bytes can land inside a character
                // when the line above is not the same text.
                while at > 0 && at < edit.value.len() && !edit.value.is_char_boundary(at) {
                    at -= 1;
                }
                edit.place(at, shift);
            }
            "Enter" if multiline => edit.insert("\n"),
            _ => return false,
        }
        let moved = restored || (edit.value.len(), edit.caret, edit.anchor) != before;
        let took = copied.is_some();
        if took {
            self.clipboard = copied;
        }
        // Nothing moved and nothing was taken: the key was one of ours by
        // name and none of ours in this position. Declining also skips the
        // invalidate, so a dead key no longer costs a frame.
        // A secret field still consumes copy: the key is ours, the clipboard
        // is not.
        if !moved && !took && !hid {
            return false;
        }
        self.show_edit(f);
        self.note_typing(f);
        true
    }

    /// The field owes the server a `change` exactly while it disagrees with
    /// it — 06 §2's idle commit is armed here and nowhere else.
    ///
    /// Only when something is listening: a field nobody asked about must not
    /// wake the process 300 ms after it was typed into, and `emit` would drop
    /// the event anyway (spec 10 §1).
    /// The value under a local edit changed out from under it, so the buffer
    /// has to agree — otherwise the next keystroke writes the old value back
    /// over the new one. Three things can do it: a server's `SetText`, a local
    /// chunk's, and the undo that takes a provisional one back.
    ///
    /// The caret lands at the end and the seed advances, so the change owes no
    /// `change` of its own: this is the server, or a handler acting for it,
    /// saying what the field now holds.
    pub(in crate::driver) fn reseed_edit(&mut self, ix: NodeIx, value: String) {
        let id = self.session.node(ix).map(|n| n.id).unwrap_or(0);
        let Some(edit) = self.edits.get_mut(&id) else {
            return;
        };
        if edit.value == value && !self.session.is_secret(ix) {
            edit.seed = value;
            edit.typed_at = None;
            return;
        }
        let end = value.len();
        *edit = Edit { history: EditHistory::default(), seed: value.clone(), value, caret: end, anchor: end, scroll_x: 0.0, typed_at: None };
    }

    pub(in crate::driver) fn note_typing(&mut self, f: NodeIx) {
        let now = self.now;
        let listening = self.target(f, EventKind::Change).is_some();
        if let Some(edit) = self.edit_mut(f) {
            edit.typed_at = (listening && edit.value != edit.seed).then_some(now);
        }
    }

    /// 06 §2: a field that has gone quiet says what is in it, without waiting
    /// for a blur that may never come — a search box is typed into and looked
    /// at, not tabbed out of.
    ///
    /// Run from `paint`, like `wake_events` and for the same reason: nothing
    /// is arriving, so there is no input to hang it off.
    pub(in crate::driver) fn idle_changes(&mut self) -> Vec<Frame> {
        let now = self.now;
        let due: Vec<u32> = self.edits.iter().filter(|(_, e)| e.typed_at.is_some_and(|t| now.saturating_duration_since(t) >= CHANGE_IDLE)).map(|(id, _)| *id).collect();
        if due.is_empty() {
            return Vec::new();
        }
        // A composition in progress is input. `show_edit` puts the preedit in
        // the tree but not in `value`, so committing here would send a value
        // with the composing text missing. The deadline is pushed *forward*
        // rather than left in the past: a deadline already behind us makes
        // every pass due, which is a spin.
        if !self.preedit.is_empty() {
            for id in due {
                if let Some(edit) = self.edits.get_mut(&id) {
                    edit.typed_at = Some(now);
                }
            }
            return Vec::new();
        }
        let mut out = Vec::new();
        for id in due {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            out.extend(self.commit_edit(ix));
        }
        out
    }

    /// `change`, if the field's value differs from what the server has.
    pub(in crate::driver) fn commit_edit(&mut self, f: NodeIx) -> Vec<Frame> {
        let id = self.session.node(f).map(|n| n.id).unwrap_or(0);
        let Some(edit) = self.edits.get_mut(&id) else {
            return Vec::new();
        };
        // Either way the field no longer owes one: it has just been told, or
        // it had nothing to tell.
        edit.typed_at = None;
        if edit.value == edit.seed {
            return Vec::new();
        }
        edit.seed = edit.value.clone();
        let value = edit.value.clone();
        self.emit(f, EventKind::Change, Value::Str(value))
    }
}
