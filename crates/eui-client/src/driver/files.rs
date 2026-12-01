//! File dialogs, drag-and-drop uploads, NFC scans, notifications, and consent sheets.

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
    pub(super) fn mint(&mut self) -> u32 {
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
    pub(super) fn offer_scan(&mut self, from: NodeIx) {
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
    pub(super) fn offer_open(&mut self, from: NodeIx) {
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
    pub(super) fn note(&mut self, title: &str, body: &str, tag: &str) {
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
    pub(super) fn ancestor_where_prop(&self, from: NodeIx, atom: u32) -> Option<NodeIx> {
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

    pub(super) fn offer_files(&mut self, from: NodeIx) {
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
    pub(super) fn file_drop_target(&mut self, at: (f32, f32)) -> Option<(NodeIx, u32, u64)> {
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
    pub(super) fn blob(&mut self, t: Transfer) -> Vec<Frame> {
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

    // -------------------------------------------------------- consent

    /// Spec 01 §2.1: ask what this application may do, before it is dialled.
    ///
    /// `asked` is what the manifest wants and the command line did not
    /// already grant; `name` is what the manifest calls itself. Every row
    /// starts chosen, and each one can be turned off on its own: an
    /// application that wants a camera and a file picker must not be able
    /// to make somebody grant the camera to drop a CSV on it.
    ///
    /// The sheet is a tree this client mounts itself, the same way
    /// [`Self::show_stopped`] mounts its notice, and for the same reason: a
    /// window opened straight onto a URL has no chrome to put a question
    /// in, and a phone has no chrome at all.
    pub fn ask_consent(&mut self, asked: u32, name: &str) {
        let asked = asked & caps::ALL;
        if asked == 0 {
            self.consent_said = Some(0);
            return;
        }
        self.consent = Some(Consent { asked, chosen: asked, name: name.to_owned() });
        self.show_consent();
    }

    /// The answer, once there is one. Taken, so the window asks on every
    /// pass and acts once.
    pub fn take_consent(&mut self) -> Option<u32> {
        self.consent_said.take()
    }

    /// True while the sheet is up and the session has not been dialled.
    pub fn asking_consent(&self) -> bool {
        self.consent.is_some()
    }

    /// A click landed while the sheet is up. `true` if it was the sheet's.
    ///
    /// `ix` is whatever was under the pointer, which for a button is the
    /// label inside it — so the handler is resolved the same way a click
    /// resolves one, by walking out to the node that declared it.
    pub(super) fn consent_click(&mut self, ix: NodeIx) -> bool {
        if self.consent.is_none() {
            return false;
        }
        let Some((ix, _)) = self.target(ix, EventKind::Click) else { return false };
        let Some(c) = self.consent.as_mut() else { return false };
        let Some(id) = self.session.node(ix).map(|n| n.id) else { return false };
        match id {
            CONSENT_ALLOW => {
                let said = c.chosen;
                self.consent = None;
                self.consent_said = Some(said);
                self.done_asking();
            }
            CONSENT_DENY => {
                // Close leaves things as they were, which is what the word
                // says. Answering `0` would have been right while the button
                // read "Don't allow" and the sheet was only ever seen once;
                // it is a silent revocation now that the padlock reopens it
                // on an application that has already been granted something.
                // On a first question nothing is granted yet, so this is the
                // same `0` it always was.
                let keep = self.granted & c.asked;
                self.consent = None;
                self.consent_said = Some(keep);
                self.done_asking();
            }
            id if id >= CONSENT_ROW => {
                // The rows are in bit order, so the row's distance from the
                // first names the bit it stands for.
                let Some(nth) = id.checked_sub(CONSENT_ROW) else { return false };
                let Some(&(_, bit)) = caps::NAMES.iter().filter(|(_, b)| c.asked & b != 0).nth(nth as usize) else {
                    return false;
                };
                c.chosen ^= bit;
                self.show_consent();
            }
            _ => return false,
        }
        self.touched = true;
        self.redraw = true;
        true
    }

    /// The sheet is answered: take its tree back out of the session.
    ///
    /// The sheet is mounted into `self.session` like any other tree, with
    /// ids, styles and atoms of its own — and nothing was removing it. The
    /// window then dialled, and the application's first batch arrived on a
    /// session that still held the sheet: refused, resynced, refused again,
    /// and the session closed with "resync refused". So answering the
    /// question was what broke the session it was asked for, which is why
    /// `--allow` appeared to work — with nothing to ask, nothing was ever
    /// mounted.
    ///
    /// `start_over` and not a surgical removal: everything it clears — the
    /// tree, focus, the edits, the verified chunks — belongs to a session
    /// that does not exist yet. There is nothing here worth keeping, and a
    /// partial teardown is how this happened in the first place.
    pub(super) fn done_asking(&mut self) {
        self.start_over();
        self.redraw = true;
    }

    /// Draw the sheet, from scratch, for what is currently chosen.
    ///
    /// Remounted on every toggle rather than patched. The tree is a dozen
    /// nodes and this runs when a finger moves, not when a frame does; a
    /// diff here would be more code to be wrong in than the whole sheet.
    pub(super) fn show_consent(&mut self) {
        let Some(c) = self.consent.clone() else { return };
        let role = |r: eui_theme::Role| ColorRef::role(r.id());
        let page = StyleRecord {
            display: Display::Column,
            // Not `Justify::Center`, tempting as it is on a page this
            // small. Eleven capabilities on a short phone is a column taller
            // than the window, and centred content that overflows puts its
            // top above the origin where no scroll offset can reach it —
            // which on *this* page means an answer nobody can give.
            justify: Justify::Start,
            align_items: AlignItems::Center,
            // And the other half of that: past the bottom of the window the
            // rows are still gettable to.
            overflow: eui_proto::Overflow::Scroll,
            gap: 4,
            padding: [6, 6, 6, 6],
            bg: role(eui_theme::Role::SurfaceBase),
            ..Default::default()
        };
        let heading = StyleRecord { font_size: 3, font_weight: FontWeight::Bold, fg: role(eui_theme::Role::TextDefault), text_align: TextAlign::Center, ..Default::default() };
        let hint = StyleRecord { font_size: 0, fg: role(eui_theme::Role::TextMuted), text_align: TextAlign::Center, max_width: Dim::Px(460), ..Default::default() };
        let list = StyleRecord { display: Display::Column, gap: 2, max_width: Dim::Px(460), width: Dim::Percent(10_000), ..Default::default() };
        let row = |on: bool| StyleRecord {
            display: Display::Row,
            align_items: AlignItems::Center,
            gap: 3,
            padding: [2, 3, 2, 3],
            radius: 2,
            border_width: [1, 1, 1, 1],
            border_color: role(if on { eui_theme::Role::AccentBase } else { eui_theme::Role::BorderSubtle }),
            bg: role(eui_theme::Role::SurfaceRaised),
            fg: role(if on { eui_theme::Role::TextDefault } else { eui_theme::Role::TextMuted }),
            cursor: Cursor::Pointer,
            ..Default::default()
        };
        let mark = StyleRecord { font_family: eui_proto::FontFamily::Mono, font_size: 1, ..Default::default() };
        let buttons = StyleRecord { display: Display::Row, gap: 3, justify: Justify::Center, ..Default::default() };
        let button = |accent: bool| StyleRecord {
            display: Display::Row,
            align_items: AlignItems::Center,
            justify: Justify::Center,
            padding: [2, 4, 2, 4],
            radius: 2,
            bg: role(if accent { eui_theme::Role::AccentBase } else { eui_theme::Role::SurfaceRaised }),
            fg: role(if accent { eui_theme::Role::AccentOn } else { eui_theme::Role::TextDefault }),
            border_width: [1, 1, 1, 1],
            border_color: role(if accent { eui_theme::Role::AccentBase } else { eui_theme::Role::BorderSubtle }),
            cursor: Cursor::Pointer,
            font_weight: FontWeight::Bold,
            ..Default::default()
        };

        // Styles 1..=6 are fixed; a row takes 7 when it is on and 8 when it
        // is off, so a toggle is a different style and not a new record.
        let mut ops = vec![
            Op::DefStyle { id: 1, record: page },
            Op::DefStyle { id: 2, record: heading },
            Op::DefStyle { id: 3, record: hint },
            Op::DefStyle { id: 4, record: list },
            Op::DefStyle { id: 5, record: buttons },
            Op::DefStyle { id: 6, record: mark },
            Op::DefStyle { id: 7, record: row(true) },
            Op::DefStyle { id: 8, record: row(false) },
            Op::DefStyle { id: 9, record: button(true) },
            Op::DefStyle { id: 10, record: button(false) },
            Op::DefAtom { id: ATOM_ROLE, value: "role".into() },
            Op::DefAtom { id: ATOM_LABEL, value: "label".into() },
            Op::DefAtom { id: ATOM_EVENT, value: "consent".into() },
        ];

        let wanted: Vec<(&str, u32)> = caps::NAMES.iter().copied().filter(|(_, b)| c.asked & b != 0).collect();
        let mut tree = Subtree::default();
        let button_node = |tree: &mut Subtree, id: u32, style: u32, text: &str| {
            let h = u32::try_from(tree.handlers.len()).unwrap_or(0);
            tree.handlers.push((EventKind::Click, Handler::Server(ATOM_EVENT)));
            let pr = u32::try_from(tree.props.len()).unwrap_or(0);
            tree.props.push((ATOM_ROLE, Value::Str("button".into())));
            tree.props.push((ATOM_LABEL, Value::Str(text.to_owned())));
            tree.nodes.push(FlatNode { kind: NodeKind::Box, id, style, key: 0, text: None, props: (pr, 2), handlers: (h, 1), child_count: 1 });
            tree.nodes.push(FlatNode {
                kind: NodeKind::Text,
                id: id.saturating_add(CONSENT_TEXT),
                style: 0,
                key: 0,
                text: Some(TextRef::Inline(text.to_owned())),
                props: (0, 0),
                handlers: (0, 0),
                child_count: 0,
            });
        };

        // The page: a heading, a line saying what a grant is, the rows, and
        // the two answers.
        tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 4 });
        let who = if c.name.is_empty() { "This application".to_owned() } else { c.name.clone() };
        tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 2, style: 2, key: 0, text: Some(TextRef::Inline(format!("{who} is asking for:"))), props: (0, 0), handlers: (0, 0), child_count: 0 });
        tree.nodes.push(FlatNode {
            kind: NodeKind::Text,
            id: 3,
            style: 3,
            key: 0,
            // Said plainly, because the alternative is a list of words from
            // a specification: what is turned off here is refused for the
            // whole session, and the application is told nothing about it.
            text: Some(TextRef::Inline("Anything you turn off is simply not there for it.".into())),
            props: (0, 0),
            handlers: (0, 0),
            child_count: 0,
        });
        // The rows.
        let rows = u32::try_from(wanted.len()).unwrap_or(0);
        tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 4, style: 4, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: rows });
        for (nth, (name, bit)) in wanted.iter().enumerate() {
            let on = c.chosen & bit != 0;
            let id = CONSENT_ROW.saturating_add(u32::try_from(nth).unwrap_or(0));
            let said = cap_in_words(name);
            let h = u32::try_from(tree.handlers.len()).unwrap_or(0);
            tree.handlers.push((EventKind::Click, Handler::Server(ATOM_EVENT)));
            let pr = u32::try_from(tree.props.len()).unwrap_or(0);
            tree.props.push((ATOM_ROLE, Value::Str("checkbox".into())));
            tree.props.push((ATOM_LABEL, Value::Str(said.to_owned())));
            tree.nodes.push(FlatNode { kind: NodeKind::Box, id, style: if on { 7 } else { 8 }, key: 0, text: None, props: (pr, 2), handlers: (h, 1), child_count: 2 });
            // A mark and not a glyph from an icon font: this tree is mounted
            // before any asset has been fetched, and a box that draws
            // nothing is a row nobody can tell the state of.
            tree.nodes.push(FlatNode {
                kind: NodeKind::Text,
                id: id.saturating_add(CONSENT_MARK),
                style: 6,
                key: 0,
                text: Some(TextRef::Inline(if on { "[x]".into() } else { "[ ]".into() })),
                props: (0, 0),
                handlers: (0, 0),
                child_count: 0,
            });
            tree.nodes.push(FlatNode {
                kind: NodeKind::Text,
                id: id.saturating_add(CONSENT_TEXT),
                style: 0,
                key: 0,
                text: Some(TextRef::Inline(said.to_owned())),
                props: (0, 0),
                handlers: (0, 0),
                child_count: 0,
            });
        }
        // The two answers.
        tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 5, style: 5, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 2 });
        // "Save" and "Close" rather than "Allow" and "Don't allow". The rows
        // are the decision — each one turns off on its own — so the buttons
        // are what happens to it, not a second, coarser answer beside it.
        // "Don't allow" also read as a verdict on the application when what
        // it did was discard the choices above it.
        button_node(&mut tree, CONSENT_ALLOW, 9, "Save");
        button_node(&mut tree, CONSENT_DENY, 10, "Close");

        ops.push(Op::Mount(tree));
        // A fresh session, as `show_stopped` does: the ids below are this
        // client's and must not collide with any a server has defined.
        // The faces go back to the client's own with it: a question about
        // what an application may do is the client speaking, and it is not
        // typeset by the application it is asking about.
        self.session = Session::new();
        self.text.clear_roles();
        self.focused = None;
        self.pointer = Pointer::default();
        if self.session.apply(Batch { seq: 1, ops }).is_err() {
            // The sheet is this client's own tree, so this cannot happen
            // from anything a server sent — but a question nobody can see
            // is worse than none, and refusing is the safe answer.
            self.consent = None;
            self.consent_said = Some(0);
            return;
        }
        self.invalidate();
        self.redraw = true;
    }

    /// Spec 01 §4: when a session ends, say so on the glass.
    ///
    /// A window that stopped talking to its application must not look like
    /// one that is merely idle — that is a person clicking at a picture. So
    /// the last tree is replaced, once, by a small one the client mounts
    /// itself: what stopped, and why. The session is a fresh one, so the
    /// notice cannot collide with the ids the server had defined, and what
    /// the old tree was driving — sound, pictures, clocks, focus — goes
    /// with it.
    pub(super) fn show_stopped(&mut self) {
        if self.stopped || self.closed.is_none() {
            return;
        }
        self.stopped = true;
        let why = self.closed.as_ref().map(ToString::to_string).unwrap_or_default();
        #[cfg(feature = "audio")]
        {
            self.mixer = eui_audio::Mixer::new(48_000);
            self.audio_level.clear();
            self.sounds.clear();
        }
        #[cfg(feature = "video")]
        {
            self.players.clear();
            // What they were playing goes with them: nothing names it now.
            self.movies.clear();
        }
        self.framed.clear();
        self.wakes.clear();
        self.locators.clear();
        self.fix = None;
        self.scans.clear();
        self.nfc_asks.clear();
        self.anims.clear();
        self.edits.clear();
        self.text_sel = None;
        self.find = find::FindState::default();
        self.track = None;
        self.windows.clear();
        self.focused = None;
        self.pointer = Pointer::default();
        self.scroll_anim = None;
        self.next_due = None;
        self.session = Session::new();
        // Why the session stopped is the client's sentence, in the client's
        // face — an application does not get to set the type of its own
        // error message.
        self.text.clear_roles();
        let role = |r: eui_theme::Role| ColorRef::role(r.id());
        let page = StyleRecord {
            display: Display::Column,
            justify: Justify::Center,
            align_items: AlignItems::Center,
            gap: 3,
            padding: [6, 6, 6, 6],
            bg: role(eui_theme::Role::SurfaceBase),
            ..Default::default()
        };
        let heading = StyleRecord { font_size: 4, font_weight: FontWeight::Bold, fg: role(eui_theme::Role::TextDefault), ..Default::default() };
        // The reason is a field and not a label, because a label cannot be
        // selected (04: only an editable carries a selection) and this page
        // is very often the only record of what went wrong: an application
        // that will not start has no window of its own to say it in, and a
        // window opened straight onto a URL has no chrome to fall back to.
        // Unselectable, the reason had to be copied off the screen by hand
        // or photographed — which is what it came to.
        //
        // `TextArea` and not `Input`: it wraps. A parser's complaint names
        // a file, a line and a column and does not fit on one.
        let reason = StyleRecord {
            font_size: 1,
            font_family: eui_proto::FontFamily::Mono,
            fg: role(eui_theme::Role::DangerBase),
            bg: role(eui_theme::Role::SurfaceRaised),
            max_width: Dim::Px(560),
            padding: [2, 3, 2, 3],
            radius: 2,
            ..Default::default()
        };
        let hint = StyleRecord { font_size: 0, fg: role(eui_theme::Role::TextMuted), text_align: TextAlign::Center, ..Default::default() };
        // Both modifiers already work — the driver reads control and super
        // as the same bit for an editable — so this only has to name the
        // one the person is holding.
        let keys = if cfg!(target_os = "macos") { "Select it to copy: \u{2318}A, then \u{2318}C." } else { "Select it to copy: Ctrl+A, then Ctrl+C." };
        let mut tree = Subtree::default();
        tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 3 });
        tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 2, style: 2, key: 0, text: Some(TextRef::Inline("The application stopped".into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
        tree.nodes.push(FlatNode { kind: NodeKind::TextArea, id: 3, style: 3, key: 0, text: Some(TextRef::Inline(why)), props: (0, 0), handlers: (0, 0), child_count: 0 });
        tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 4, style: 4, key: 0, text: Some(TextRef::Inline(keys.into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
        let batch = Batch {
            seq: 1,
            ops: vec![Op::DefStyle { id: 1, record: page }, Op::DefStyle { id: 2, record: heading }, Op::DefStyle { id: 3, record: reason }, Op::DefStyle { id: 4, record: hint }, Op::Mount(tree)],
        };
        if self.session.apply(batch).is_err() {
            return;
        }
        // Focused here rather than with an `Op::Focus`: this batch never
        // goes near `handle_frame`, which is what would have read one, and
        // there is no server left to tell about it either way. Without it
        // the two keystrokes the hint names do nothing until the field is
        // found and clicked.
        self.focused = self.session.lookup(3);
        self.invalidate();
        self.redraw = true;
    }
}

/// The last segment of what a file dialog called a file, on either
/// separator. Spec 06 §3: a path is the person's business, and the server
/// is told the name it picked, not where it lives.
pub(super) fn basename(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

// ------------------------------------------------------------- consent

/// What the person is being asked, and what they have said so far.
///
/// Spec 01 §2.1: a client grants the intersection of what a manifest asks
/// for with what the person allowed, and reports it in `Hello.granted`. So
/// the answer has to exist *before* the socket opens — this stands in
/// front of a session rather than over one, and there is no protocol for
/// changing its mind afterwards.
#[derive(Debug, Clone)]
pub(super) struct Consent {
    /// What the manifest wants that the command line did not already give.
    pub(super) asked: u32,
    /// What is still ticked. Everything, until somebody unticks something.
    pub(super) chosen: u32,
    /// What the manifest calls the application.
    pub(super) name: String,
}

/// The first row's node id. The rows run upward from here in bit order, so
/// a row's distance from this names the capability it stands for.
pub(super) const CONSENT_ROW: u32 = 100;
/// Added to a row's or a button's id for the label inside it.
pub(super) const CONSENT_TEXT: u32 = 1_000;
/// Added to a row's id for the `[x]` beside its label.
pub(super) const CONSENT_MARK: u32 = 2_000;
/// The two answers.
pub(super) const CONSENT_ALLOW: u32 = 10;
pub(super) const CONSENT_DENY: u32 = 11;

/// Atoms the sheet defines for itself. Ids in a session of this client's
/// own making, so they collide with nothing a server ever sent.
pub(super) const ATOM_ROLE: u32 = 1;
pub(super) const ATOM_LABEL: u32 = 2;
pub(super) const ATOM_EVENT: u32 = 3;

/// What a capability lets an application do, said to the person who has to
/// decide about it.
///
/// Not the name from 01 §2.1. `fs.pick` is a line in a specification;
/// "open files you choose" is a thing somebody can agree to or not, and a
/// permission sheet that shows the former is asking a question it knows
/// the reader cannot answer.
pub(super) fn cap_in_words(name: &str) -> &'static str {
    match name {
        "camera" => "Take photographs with the camera",
        "microphone" => "Make recordings with the microphone",
        "clipboard.read" => "Read what you have copied",
        "clipboard.write" => "Put things on your clipboard",
        "net.open" => "Open web addresses in your browser, when you click one",
        "notifications" => "Show you notifications",
        "location" => "Read roughly where you are",
        "fs.pick" => "Open files you choose or drop on it",
        "fs.save" => "Save files where you say",
        "nfc" => "Read a tag you hold against the machine",
        "scene" => "Draw with a graphics program of its own",
        "midi" => "Hear the MIDI keyboard you play, while its window is in front",
        // Every name in `caps::NAMES` is above, and the sheet only ever
        // shows rows for those. A row rather than none all the same: a
        // capability this build cannot name is still one nobody should be
        // granted without being shown a line about it.
        _ => "Something this build has no words for",
    }
}

/// The host of an `https:` URL, or `None` if it is not one.
///
/// Deliberately not a URL parser. A platform opener dispatches on scheme,
/// so what matters is that the string starts with exactly `https://`, has
/// a host, and contains nothing that could end the argument early or be
/// read as anything but a URL. Everything else -- paths, queries,
/// fragments, percent escapes -- is the browser's to interpret, and the
/// browser is much better at it than this would be.
pub(super) fn https_host(url: &str) -> Option<&str> {
    const SCHEME: &str = "https://";
    let rest = url.strip_prefix(SCHEME)?;
    // A control character, a space or a quote has no business in an
    // address and is how an argument becomes two.
    if url.len() > 2048 || url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\'' || c == '\\') {
        return None;
    }
    // No credentials: `https://evil.test@bank.test/` reads as the bank to
    // a person and resolves to the attacker.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    // A host is letters, digits, dots, hyphens, and a port.
    let host = authority.split(':').next().unwrap_or_default();
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return None;
    }
    Some(authority)
}

#[cfg(test)]
mod open_tests {
    use super::https_host;

    #[test]
    fn only_https_addresses_with_a_plain_host_are_opened() {
        assert_eq!(https_host("https://github.com/solisoft/eui"), Some("github.com"));
        assert_eq!(https_host("https://docs.example.test:8443/a?b=1#c"), Some("docs.example.test:8443"));
        // The schemes that make a platform opener dangerous.
        assert_eq!(https_host("file:///etc/passwd"), None);
        assert_eq!(https_host("smb://host/share"), None);
        assert_eq!(https_host("ms-msdt:/id PCWDiagnostic"), None);
        assert_eq!(https_host("mailto:someone@example.test"), None);
        assert_eq!(https_host("http://example.test"), None, "plain http is not one of ours either");
        assert_eq!(https_host("HTTPS://example.test"), None, "the check is a comparison, not a parse");
        // Credentials read as one host and resolve to another.
        assert_eq!(https_host("https://github.com@evil.test/"), None);
        // Nothing that could end an argument early.
        assert_eq!(https_host("https://example.test/a b"), None);
        assert_eq!(https_host("https://example.test/\na"), None);
        assert_eq!(https_host("https://exa\"mple.test/"), None);
        assert_eq!(https_host("https://"), None);
        assert_eq!(https_host("https:///path"), None);
    }
}
