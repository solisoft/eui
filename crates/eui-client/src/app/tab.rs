//! Tab state, connection lifecycle, islands, and file I/O helpers.

use super::*;

/// What a tab's socket is doing (spec 01 §4.1).
///
/// A socket that breaks is not an application that ended. The session lives
/// on the server, the tree lives here, and between them a broken socket is
/// a gap to be closed — so the client closes it, rather than leaving a
/// window that looks alive and answers nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// Where there is no manifest there is no consent sheet, so a handful of
// the things that serve one are constructed nowhere. They are still
// compiled — `Link` is matched exhaustively, and a variant behind a `cfg`
// would move that cost to every match arm in the file — so the dead-code
// lint is told the reason rather than worked around.
#[cfg_attr(not(has_pins), allow(dead_code))]
pub(super) enum Link {
    /// Talking.
    Up,
    /// A socket is open and has not spoken yet. `until` is when to stop
    /// waiting for it: a server that accepts a connection and says nothing
    /// is not one that is coming back on its own.
    Trying {
        /// When to give up on this attempt and try again.
        until: crate::time::Instant,
    },
    /// Nothing is open. `at` is when the next attempt is due.
    Lost {
        /// When to try again.
        at: crate::time::Instant,
    },
    /// Ended for a reason another socket cannot fix: the manifest was
    /// refused, the server sent an `Error`, the tree was unusable.
    Ended,
    /// Spec 01 §2.1: the consent sheet is up and nothing has been dialled.
    /// `Hello` carries the grant, so the question has to be answered
    /// before there is a socket to ask it on.
    Asking,
    /// The page came over `GET /_eui/view/<component>` (01 §2.4) and there
    /// is no socket, because nothing has needed one. This is not a degraded
    /// state and not a broken one: for a component whose first render is the
    /// same for everybody it is the whole session, and the server is holding
    /// nothing at all for this reader.
    Static,
}

/// A consent sheet that is up, and what it will have to remember.
#[cfg_attr(not(has_pins), allow(dead_code))]
#[derive(Clone)]
pub(super) struct Asking {
    /// Where the manifest came from: half of whose answer this is (01 §2.1,
    /// a grant is kept per origin and `app_id`).
    pub(super) origin: String,
    /// Whose answer this is.
    pub(super) app_id: String,
    /// Everything this manifest asked for that the person has now been
    /// shown — the rows on the sheet, plus anything they had already
    /// settled on a previous run. What gets written down as asked.
    pub(super) asked: u32,
}

/// The most addresses a tab's back-and-forward trail keeps; the oldest go
/// first.
pub(super) const MAX_HISTORY: usize = 100;

/// Step a tab's trail forward to `url` from where it stands at `at`, and
/// say where it stands now.
pub(super) fn push_trail(history: &mut Vec<String>, at: usize, url: &str) -> usize {
    // Opening from the middle drops what was ahead: the forward half of a
    // trail is a guess about where somebody was going, and going somewhere
    // else is the answer to it.
    if !history.is_empty() {
        history.truncate(at.saturating_add(1));
    }
    // The same address twice running is a reload, not a step.
    if history.last().map(String::as_str) != Some(url) {
        history.push(url.to_owned());
    }
    // Capped from the far end: a tab left open for a month of links kept
    // every address it ever went to.
    if history.len() > MAX_HISTORY {
        history.drain(..history.len().saturating_sub(MAX_HISTORY));
    }
    history.len().saturating_sub(1)
}

/// The most frames [`hold_offline`] keeps while a tab has no socket.
pub(super) const MAX_QUEUED_FRAMES: usize = 256;
/// The most bytes it keeps: four upload chunks' worth, which no run of
/// clicks and keystrokes comes near.
pub(super) const MAX_QUEUED_BYTES: usize = 4 * eui_proto::limits::MAX_TRANSFER_CHUNK_BYTES;

/// Hold `frame` for the socket that is not there, or decide it is not worth
/// holding.
///
/// Every frame used to be held, for however long the socket stayed down:
/// a node asking to be woken every second is 86 000 `wake` events a day,
/// a playing sound reports its position four times a second, and all of it
/// went to the server in one stale burst on reconnect. So:
///
/// - What a **clock** raised — `wake`, `location`, a sound's `timeupdate`
///   and `level` — is dropped. It says what was true at a moment that has
///   passed, and the clock will say it again, truly, once there is somebody
///   to tell.
/// - What only reports a **state** — a value that `change`d, a scroll, a
///   size, where the pointer or a dragged file is — replaces the one held
///   for the same node and event, unless something else the person did
///   came in between: the server wants where it ended up, not each step on
///   the way. And one `Resync` is as good as ten.
/// - Everything else — a click, a keystroke, a submit, typed text, a pick —
///   is kept in order, up to [`MAX_QUEUED_FRAMES`] and [`MAX_QUEUED_BYTES`].
///   Past that the new one is dropped rather than an old one: the frames
///   already held may be the first half of something, and a half with its
///   beginning missing is worse than one with its end.
///
/// Returns whether it was held.
pub(super) fn hold_offline(queued: &mut Vec<Vec<u8>>, frame: Vec<u8>) -> bool {
    use eui_proto::{EventKind as K, Frame};
    let state = |k: K| matches!(k, K::Change | K::Scroll | K::Resize | K::PointerMove | K::DragOver | K::FileDrag);
    match Frame::decode(&frame) {
        Ok(Frame::Event(e)) if matches!(e.event, K::Wake | K::Location | K::TimeUpdate | K::Level) => return false,
        Ok(Frame::Event(e)) if state(e.event) => {
            // Back to the last thing that was not a state report, and no
            // further: a `change` before a click is what the click was made
            // with, and folding a later one into it would have the server
            // see the click with a value the person had not chosen yet.
            for at in (0..queued.len()).rev() {
                match queued.get(at).map(|f| Frame::decode(f)) {
                    Some(Ok(Frame::Event(h))) if h.node == e.node && h.event == e.event => {
                        queued.remove(at);
                        break;
                    }
                    Some(Ok(Frame::Event(h))) if state(h.event) => {}
                    _ => break,
                }
            }
        }
        Ok(Frame::Resync) if queued.iter().any(|f| matches!(Frame::decode(f), Ok(Frame::Resync))) => return false,
        _ => {}
    }
    let bytes: usize = queued.iter().map(Vec::len).sum();
    if queued.len() >= MAX_QUEUED_FRAMES || bytes.saturating_add(frame.len()) > MAX_QUEUED_BYTES {
        eprintln!("eui: {} frames held for a socket that is not there; this one is dropped", queued.len());
        return false;
    }
    queued.push(frame);
    true
}

/// How long to wait before the `tries`-th attempt: 300 ms doubling to
/// half a minute, and half a minute from then on.
///
/// The first gap is short because the common break is a wifi hop or a
/// laptop lid, which is over before a person has finished looking at the
/// window. The ceiling is there because the other common break is a server
/// being deployed, and a client that hammers it while it comes up is part
/// of the outage.
pub(super) fn backoff(tries: u32) -> std::time::Duration {
    let ms = 300u64.saturating_mul(1u64 << tries.min(7));
    std::time::Duration::from_millis(ms.min(30_000))
}

/// The steps `Ctrl +` and `Ctrl -` move between, which are a browser's.
///
/// A ladder rather than a factor: multiplying by 1.1 and dividing by it
/// again does not come back to 1.0, so a person who zoomed in and out the
/// same number of times would be left at 99.99 % with no way of saying so.
/// Every step here is a number a person could name.
pub(super) const ZOOM: [f32; 13] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

/// Where 100 % sits in [`ZOOM`], so `Ctrl 0` and a new tab agree with it.
pub(super) const ZOOM_ONE: usize = 5;

/// The step next to `z`, in the direction `up`; `z` itself at either end.
///
/// The step it starts from is the nearest one rather than an exact match,
/// so a level that came from somewhere else — a rounding, a future setting
/// — still moves, instead of sticking because it is between two rungs.
/// The modifier the window's own shortcuts are held with: **Command on
/// macOS, Control everywhere else** (06 §1: 1 shift, 2 control, 4 alt,
/// 8 super).
///
/// It is the platform's convention, and it is also what makes a terminal
/// drawn inside a page usable: `Ctrl+W`, `Ctrl+T` and `Ctrl+V` are a word, a
/// transposition and a quoted insert to every shell there is, and a window
/// that ate them on a Mac left an application unable to receive the keys its
/// subject is defined by.
pub(super) const SHELL_MOD: u32 = if cfg!(target_os = "macos") { 0b1000 } else { 0b0010 };

/// And the one that goes back with `ArrowLeft`: `⌘←` on macOS, `Alt+←`
/// elsewhere — where `Option+←` is "a word to the left" and nothing else.
/// `back()` declines when there is nowhere to go, and the key then falls
/// through to the page, so a window opened straight onto one address never
/// takes it at all.
pub(super) const BACK_MOD: u32 = if cfg!(target_os = "macos") { 0b1000 } else { 0b0100 };

/// Whether `Shift` must be held too for the window's own tab and paste
/// chords. On a Mac it must not: `⌘T` is `⌘T`. Everywhere else it must,
/// because plain `Ctrl+T`, `Ctrl+W` and `Ctrl+V` are **the application's** —
/// transpose, delete-word and quoted-insert to every shell there is — and
/// `Ctrl+Shift+` is what a terminal emulator has always used for its own
/// tabs and its own paste. A window that took the unshifted three made an
/// embedded terminal unusable on exactly the keys a terminal is used with.
pub(super) const SHELL_NEEDS_SHIFT: bool = !cfg!(target_os = "macos");

pub(super) fn zoom_step(z: f32, up: bool) -> f32 {
    let mut near = ZOOM_ONE;
    let mut best = f32::INFINITY;
    for (i, s) in ZOOM.iter().enumerate() {
        let d = (s - z).abs();
        if d < best {
            best = d;
            near = i;
        }
    }
    let want = if up { near.saturating_add(1) } else { near.wrapping_sub(1) };
    ZOOM.get(want).copied().unwrap_or_else(|| ZOOM.get(near).copied().unwrap_or(1.0))
}

/// What a dialog thread answers with.
#[derive(Debug)]
#[cfg_attr(not(has_files), allow(dead_code))]
pub(super) enum Dialog {
    /// An open dialog: the ask it answers, and what was chosen with the
    /// size of each.
    Picked(u32, Vec<(std::path::PathBuf, u64)>),
    /// A save dialog: the ask, and where the file goes.
    Saving(u32, std::path::PathBuf),
    /// Dismissed without choosing.
    Dismissed(u32),
}

/// A file being read for an upload, on its own thread so a slow disk never
/// holds a frame.
pub(super) struct Reading {
    /// The upload id the driver minted.
    pub(super) id: u32,
    /// Chunks, in order; `true` on the last.
    pub(super) rx: mpsc::Receiver<Result<(Vec<u8>, bool), String>>,
}

/// A file being written for a save. The handle is opened on the first
/// chunk, so a save the server never answers leaves nothing behind.
pub(super) struct Writing {
    /// Where the person said it goes.
    pub(super) path: std::path::PathBuf,
    /// Open once bytes have arrived.
    pub(super) file: Option<std::fs::File>,
}

/// The tab's side of spec 03 §3.2: the dialogs the tree asked for, and the
/// transfers they start.
///
/// The window does the filesystem, as it does the socket and the GPU: a
/// worker cannot open a file and must not be able to. What crosses between
/// them is a name, a size, and opaque bytes.
pub(super) struct Files {
    /// Where dialog threads report.
    pub(super) tx: mpsc::Sender<Dialog>,
    /// Where this tab collects them.
    pub(super) rx: mpsc::Receiver<Dialog>,
    /// Files being read, by upload.
    pub(super) reading: Vec<Reading>,
    /// Files being written, by the ask that chose the path.
    pub(super) writing: std::collections::HashMap<u32, Writing>,
}

impl Default for Files {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx, reading: Vec::new(), writing: std::collections::HashMap::new() }
    }
}

impl std::fmt::Debug for Files {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Files").field("reading", &self.reading.len()).field("writing", &self.writing.len()).finish()
    }
}

/// One application, and nothing of the window it happens to be shown in.
///
/// This is the isolation boundary, and it is deliberately narrow. A tab has
/// its own confined worker *process* — where the platform allows one — its
/// own connection and cookie, its own glyph and image textures, and its own
/// One island's socket (01 §2.7).
///
/// An island is an ordinary session that happens to be addressed by a prop,
/// so this is an ordinary `Connection` — the only thing that makes it an
/// island is that its frames apply under an owner and its events go back
/// here rather than to the page.
pub(super) struct IslandSocket {
    /// Its index in the driver's tables.
    pub(super) owner: u16,
    /// The path it was opened for, whole. The key for sharing: two islands
    /// naming one path share this socket.
    pub(super) path: String,
    pub(super) conn: Connection,
}

/// sound. It has no handle on the window, no handle on any other tab, and
/// no way to ask for either: everything it could reach that is shared is
/// either read-only (the wgpu device) or lives in the window's process and
/// is never named in a frame.
pub(super) struct Tab {
    /// The session URL, whole.
    pub(super) url: String,
    /// Which tab this is, for as long as the process runs: an index shifts
    /// when a tab before it closes, and this does not. What the
    /// accessibility adapter was last handed is remembered against it.
    #[cfg_attr(not(has_a11y), allow(dead_code))]
    pub(super) id: u64,
    /// Capabilities the person allows, if the manifest asks for them.
    pub(super) allowed: u32,
    /// The driver: in a worker process when one could be started.
    pub(super) backend: Backend,
    pub(super) conn: Option<Connection>,
    /// How this tab fetches assets, with or without a socket. A page that
    /// arrived over HTTPS may still name a picture.
    pub(super) fetch: Option<crate::transport::Fetcher>,
    /// 01 §2.7: a socket per island, beside the page's — which the page may
    /// not even have. Empty for every page with no island, which is almost
    /// all of them.
    pub(super) islands: Vec<IslandSocket>,
    /// Where answers land while there is no `Connection` to carry them.
    pub(super) inbox: Option<std::sync::mpsc::Receiver<Incoming>>,
    /// Something may have changed what the tree asks for — a frame or an
    /// asset arrived, an input reached the driver, a paint laid out rows
    /// that were not there before — so the next pump asks the driver which
    /// assets and islands it wants. A transport wake does not say which tab
    /// it was for, and asking every tab on every wake was two round trips
    /// over the worker pipe and a walk of each tree, for each tab, each
    /// time any socket spoke. A tab with nothing new is not asked.
    pub(super) owes_asking: bool,
    /// The pump that just ran asked, so the islands are dialled after it.
    pub(super) dial_due: bool,
    /// Something needed the server, so a socket is wanted before the next
    /// frame is drawn. A flag rather than a dial on the spot: `send` is
    /// called from deep inside the input path and has no event loop proxy to
    /// hand `dial`, and the difference to a person is one frame.
    pub(super) want_socket: bool,
    /// Frames the driver produced while there was no socket, held until one
    /// is open and has answered. Not flushed on connect: they name node ids
    /// from the tree this tab is looking at, and a server that mounts a
    /// fresh one would place them somewhere else entirely.
    ///
    /// Bounded, and only what a person did: see [`hold_offline`].
    pub(super) queued: Vec<Vec<u8>>,
    /// The cookie this tab presents, if a host set one. Per tab rather than
    /// per process: two applications must not present each other's.
    pub(super) cookie: Option<String>,
    /// This tab's server is embedded in this process (08 §1). Per tab, so an
    /// embedded one cannot vouch for a network one beside it.
    pub(super) host_loopback: bool,
    /// This tab's glyph, image and blur textures. Per tab because a worker
    /// picks its own uv coordinates: one texture behind two tabs would let
    /// one application sample the other's rendered text.
    pub(super) textures: eui_render::SessionTextures,
    /// The audio device, open only while something is loaded (03 §7).
    #[cfg(has_audio)]
    pub(super) audio: Option<crate::audio::Output>,
    /// Frames the audio thread produced, for the loop to send.
    #[cfg(has_audio)]
    pub(super) audio_rx: Option<mpsc::Receiver<Vec<u8>>>,
    /// Why this tab's session ended, if it did. The blank page a dead tab
    /// falls back to shows it, in a field, so it can be selected and pasted
    /// into a bug report — which is what a diagnostic is for.
    pub(super) trouble: Option<String>,
    /// What the strip calls it: the manifest's name, or the last path
    /// segment until the manifest arrives.
    pub(super) title: String,
    /// This session has sent a frame, so the address is one that answers.
    /// Only then is it worth offering again on a blank page.
    pub(super) answered: bool,
    /// Spec 01 §2.1: the consent sheet is up, and nothing has been
    /// dialled. `None` once it has been answered, and on every session
    /// that had nothing to ask — which is every `ws://` loopback one,
    /// because those carry no manifest to ask about.
    pub(super) asking: Option<Asking>,
    /// The same question, kept after it has been answered so the chrome's
    /// padlock can put it again. `asking` is taken the moment there is an
    /// answer — that is what stops it being asked twice — so it cannot also
    /// be the record of what was asked.
    pub(super) perms: Option<Asking>,
    /// What the address bar says about the origin.
    pub(super) trust: crate::chrome::Trust,
    /// What the socket is doing.
    pub(super) link: Link,
    /// Sockets that broke or refused since the last one that spoke. It is
    /// the backoff's exponent, and a frame arriving resets it.
    pub(super) tries: u32,
    /// Dialogs and transfers.
    pub(super) files: Files,
    /// The link word the chrome was last told about.
    pub(super) shown_link: Option<&'static str>,
    /// Whether this address can go in the desktop's launcher, and whether
    /// it is there. `None` until the manifest says, and for every manifest
    /// that publishes no icon.
    ///
    /// Held rather than asked for on every rebuild: the chrome is rebuilt
    /// on every keystroke in the address bar and the answer is a file read.
    pub(super) installable: Option<bool>,
    /// How much larger this page is drawn than the display asks for.
    ///
    /// Per tab, as a browser's zoom is per site: two applications open
    /// beside each other were not written at the same size, and a person
    /// who made one readable did not ask for the other to change.
    pub(super) zoom: f32,
    /// The addresses this tab has been at, oldest first, and where in them
    /// it is standing. Opening a new one from anywhere but the end drops
    /// everything after it, which is what every back button has always done.
    ///
    /// It survives `open_url`, which replaces the whole `Tab`: a history
    /// that a step through it threw away would be a back button that works
    /// once. Carried across the replacement beside the zoom, and for the
    /// same reason — neither belongs to the session, both belong to the tab.
    pub(super) history: Vec<String>,
    /// Where in `history` this tab is standing.
    pub(super) at: usize,
}

/// Append one chunk of a save to the file the person named, opening it on
/// the first one. `Ok(true)` when the file is whole.
///
/// Anything that goes wrong takes the partial file with it — an abort from
/// the server, a disk that filled, a directory that went away. Half an
/// export is worse than none: it looks like a whole one until it is opened.
pub(super) fn append_write(slot: &mut Writing, flag: eui_proto::Chunked, bytes: &[u8]) -> Result<bool, String> {
    use std::io::Write as _;
    let fail = |slot: &mut Writing, why: String| {
        // Closed before it is removed, which is the whole point of taking
        // it. `wasm32` has no files, so there its `File` is a type with
        // nothing to drop and clippy says so; the order still matters
        // everywhere a file exists.
        #[cfg_attr(target_arch = "wasm32", allow(clippy::drop_non_drop))]
        drop(slot.file.take());
        let _ = std::fs::remove_file(&slot.path);
        Err(why)
    };
    if matches!(flag, eui_proto::Chunked::Abort) {
        let why = String::from_utf8_lossy(bytes).into_owned();
        return fail(slot, why);
    }
    if slot.file.is_none() {
        match std::fs::File::create(&slot.path) {
            Ok(f) => slot.file = Some(f),
            Err(e) => return Err(e.to_string()),
        }
    }
    let last = matches!(flag, eui_proto::Chunked::Last);
    let wrote = match slot.file.as_mut() {
        Some(f) => f.write_all(bytes).and_then(|()| if last { f.flush() } else { Ok(()) }),
        None => Ok(()),
    };
    match wrote {
        Ok(()) => Ok(last),
        Err(e) => fail(slot, e.to_string()),
    }
}

/// Read `path` into `tx` a chunk at a time, waking the loop for each. Stops
/// on the first error, which the driver turns into an abort on the wire.
pub(super) fn read_chunks(path: &std::path::Path, tx: &mpsc::SyncSender<Result<(Vec<u8>, bool), String>>, wake: impl Fn()) {
    use std::io::Read as _;
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            let _ = tx.send(Err(e.to_string()));
            wake();
            return;
        }
    };
    let mut buf = vec![0u8; eui_proto::limits::MAX_TRANSFER_CHUNK_BYTES];
    loop {
        let n = match file.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                let _ = tx.send(Err(e.to_string()));
                wake();
                return;
            }
        };
        let last = n == 0;
        let chunk = buf.get(..n).unwrap_or(&[]).to_vec();
        if tx.send(Ok((chunk, last))).is_err() {
            return;
        }
        wake();
        if last {
            return;
        }
    }
}

/// Fetch what an entry needs and write it. On the install thread.
#[cfg(all(has_launchers, has_pins, has_native_net))]
pub(super) fn add(url: &str) -> Result<(), String> {
    // Not launched here, unlike the command line's `--install`: the
    // application is already open in the tab the person pressed the button
    // in, and a second window of what they are looking at is not what they
    // asked for.
    crate::install::install(&crate::install::from_url(url)?).map(|_| ())
}

/// A build that cannot verify a manifest will not install one either.
#[cfg(all(has_launchers, not(all(has_pins, has_native_net))))]
pub(super) fn add(_url: &str) -> Result<(), String> {
    Err("this build cannot verify a manifest, so it will not install one".into())
}

/// Read a file for an upload on its own thread, a chunk at a time.
///
/// The channel holds two chunks: the disk runs ahead of the window by that
/// much and no further. The window, in turn, takes a chunk only while the
/// socket's backlog has room (`pump_uploads`), so a large attachment costs a
/// fixed amount of memory however fast the disk is and however slow the
/// network — which this comment used to claim of the channel alone, while
/// the window drained it into an unbounded queue as fast as it filled.
pub(super) fn start_reading(t: &mut Tab, id: u32, path: std::path::PathBuf, proxy: &Proxy) {
    let (tx, rx) = mpsc::sync_channel::<Result<(Vec<u8>, bool), String>>(2);
    let proxy = Arc::clone(proxy);
    let spawned = std::thread::Builder::new().name("eui-upload".into()).spawn(move || {
        read_chunks(&path, &tx, || {
            let _ = proxy.send_event(Wake::Files);
        });
    });
    match spawned {
        Ok(_) => t.files.reading.push(Reading { id, rx }),
        Err(e) => {
            eprintln!("eui: no thread to read the file: {e}");
            let frames = t.backend.upload_failed(id, "no thread to read the file".into());
            t.send(frames);
        }
    }
}

/// Split a session URL into the origin a publisher key is pinned to and
/// everything after it. The origin is the half that carries the trust, so
/// it is the half the address bar makes legible.
pub(super) fn split_origin(url: &str) -> (&str, &str) {
    let after = url.find("//").map_or(0, |i| i + 2);
    match url[after..].find('/') {
        Some(i) => url.split_at(after + i),
        None => (url, ""),
    }
}

/// The whole session URL an address with no path meant, or `None` for one
/// that already names a path.
///
/// Spec 01 §2.1 puts `entry` in the manifest — "session path, defaults to
/// `/_eui/session`" — and the client had never read it, so every address had
/// to be typed down to the protocol's own prefix, which is exactly the part
/// nobody should have to know. `wss://host` is an origin, and the
/// application's own manifest is what says where its session is.
///
/// Following it adds nothing a server could not already do. `entry` rides
/// inside the manifest body the publisher's key signs, 01 §2.1 refuses one
/// that is not an absolute path, and the path it names is on the origin the
/// key was pinned to — the same origin the client was about to connect to
/// anyway.
#[cfg_attr(not(has_pins), allow(dead_code))]
pub fn completed(url: &str, entry: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if !path.is_empty() || host.is_empty() || !entry.starts_with('/') {
        return None;
    }
    Some(format!("{scheme}://{host}{entry}"))
}

/// What to call a tab before its manifest arrives: the last path segment,
/// which for `…/_eui/session/gallery` is the component's own name.
pub(super) fn name_from_url(url: &str) -> String {
    let (_, path) = split_origin(url);
    let last = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    if last.is_empty() {
        split_origin(url).0.trim_start_matches("wss://").trim_start_matches("ws://").to_owned()
    } else {
        last.to_owned()
    }
}

/// Which of those words a socket in this state is owed, as a rule rather
/// than as a method, so it can be checked without standing a tab up: the
/// states it distinguishes are the states a person reads off the address
/// bar, and three of the five say nothing at all.
pub(super) fn link_word_of(link: Link, answered: bool) -> Option<&'static str> {
    match link {
        Link::Up => None,
        Link::Trying { .. } | Link::Lost { .. } => Some("reconnecting"),
        // A tab that never had a session says nothing: the reason it
        // has none is already in the tab, and "offline" over an
        // address that was refused would name the wrong fault.
        Link::Ended if answered => Some("offline"),
        Link::Ended => None,
        Link::Asking => Some("permission"),
        // 01 §2.4: a page, not a socket that is down — so the word has
        // to be one that names a state and not a fault. "offline" over
        // a page that is fully drawn and answering its own clicks names
        // one that does not exist.
        //
        // But saying nothing was worse, and this is the line that was
        // wrong. The address bar shows the manifest's `entry`, which is
        // a `wss://…/_eui/session/<component>` — the application's
        // address, and the right thing to show — while this tab has no
        // session at all and the server is holding nothing for the
        // reader. With no word beside it, a `wss://` in the bar reads as
        // a socket, and the one state the endpoint exists to produce is
        // the one a person cannot see they are in.
        Link::Static => Some("page"),
    }
}

impl Tab {
    /// Open an application: its worker, its manifest check, its connection.
    ///
    /// `None` only when the worker could not be started — a refused
    /// manifest is reported in the tab rather than losing it, because in a
    /// shell the tab is where a person would look for the reason.
    pub(super) fn open(launch: Launch, proxy: Proxy, renderer: &eui_render::Renderer, w: f32, h: f32, scale: f32, mode: Option<eui_proto::ThemeMode>) -> Self {
        // The driver — decoding, layout, the VM — in its own confined
        // process where the platform allows (08 §10); this process keeps
        // the window, the GPU and the network. One per tab: an application
        // that dies takes its own process with it and nothing else.
        let (backend, how) = Backend::open(w, h, scale, 0);
        eprintln!("eui {}: {how}", crate::BUILD);
        static TABS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut tab = Tab {
            id: TABS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            trouble: None,
            title: name_from_url(&launch.url),
            url: launch.url,
            // 11 §2.5: a scene's shader is not run on a GL backend, whatever
            // the person allowed -- the host generates unchecked indexing
            // there, and the shader is the server's. Masked here rather than
            // checked at the draw, so the capability is never granted and
            // the module is never even fetched (08 §3).
            allowed: {
                let mut allowed = launch.allowed;
                if !renderer.grants_scenes() {
                    if allowed & eui_proto::caps::SCENE != 0 {
                        eprintln!("eui: this adapter is GL; `scene` is not offered on it (11 §2.5)");
                    }
                    allowed &= !eui_proto::caps::SCENE;
                }
                #[cfg(not(feature = "scene"))]
                {
                    allowed &= !eui_proto::caps::SCENE;
                }
                #[cfg(not(has_midi_in))]
                {
                    allowed &= !eui_proto::caps::MIDI;
                }
                allowed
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
    pub(super) fn start_in(&mut self, mode: Option<eui_proto::ThemeMode>) {
        let Some(m) = mode else { return };
        let _ = self.backend.input(Input::Mode(m));
    }

    /// The person answered the consent sheet: keep what they said, tell
    /// the driver, and only now open the socket.
    pub(super) fn consent_answered(&mut self, said: u32, proxy: &Proxy) {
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
    pub(super) fn try_static(&mut self, proxy: &Proxy, width: f32) -> bool {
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
    pub(super) fn pump_islands(&mut self) -> bool {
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
    pub(super) fn drop_ended_islands(&mut self) {
        let ended = self.backend.take_islands_ended();
        if !ended.is_empty() {
            self.islands.retain(|i| !ended.contains(&i.owner));
        }
    }

    /// Dial the islands this tree asks for that are not open yet.
    ///
    /// Separate from `pump_islands` because it needs the event-loop proxy to
    /// build a waker, and `pump` has none.
    pub(super) fn dial_islands(&mut self, proxy: &Proxy) {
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
    pub(super) fn dial(&mut self, proxy: &Proxy) {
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
    pub(super) fn gpu_gone(&mut self, reason: &str) {
        self.trouble = Some(reason.to_owned());
        self.backend.close(reason.to_owned());
        self.conn = None;
        self.link = Link::Ended;
    }

    /// The socket is gone: count the attempt and say when the next is due.
    pub(super) fn lost(&mut self) {
        self.conn = None;
        self.tries = self.tries.saturating_add(1);
        let wait = backoff(self.tries.saturating_sub(1));
        self.link = Link::Lost { at: crate::time::Instant::now() + wait };
        eprintln!("eui: trying again in {:.1}s", wait.as_secs_f32());
    }

    /// The word last shown for this tab's socket, so the chrome is rebuilt
    /// when it changes and not once a frame.
    pub(super) fn link_changed(&mut self) -> bool {
        let word = self.link_word();
        if self.shown_link == word {
            return false;
        }
        self.shown_link = word;
        true
    }

    /// The word the address bar puts on the socket, if it needs one.
    pub(super) fn link_word(&self) -> Option<&'static str> {
        link_word_of(self.link, self.answered)
    }

    /// How the strip should show this tab.
    ///
    /// The component, not the manifest's name: one server serves many, so a
    /// Soli application with a gallery, a feed and a music view answers
    /// `demo-app` for all of them and three tabs of it would carry the
    /// same word three times. The name is the server's; the component is
    /// this session's.
    pub(super) fn view(&self) -> crate::chrome::TabView<'_> {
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

    pub(super) fn send(&mut self, frames: Vec<Vec<u8>>) {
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
            if !conn.send(f) {
                eprintln!("eui: connection gone");
                self.conn = None;
                return;
            }
        }
    }

    /// Everything waiting on this tab's connection. `true` if it wants the
    /// glass redrawn — which it only gets while it is the active tab.
    pub(super) fn pump(&mut self) -> bool {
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
    pub(super) fn sync_audio(&mut self, proxy: &Proxy) {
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
    pub(super) fn sync_audio(&mut self, _proxy: &Proxy) {}

    /// What the audio thread produced since the last look: a sound's end.
    #[cfg(has_audio)]
    pub(super) fn drain_audio(&mut self) {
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
    pub(super) fn drain_audio(&mut self) {}

    /// Let this tab go, worker and all.
    ///
    /// Dropping it is what ends the worker: the pipe closes, and the
    /// confined process on the other side of it exits. Everything else the
    /// tab owns — the socket, the sound, the textures — goes with it, and
    /// none of it was ever shared with another tab.
    pub(super) fn close(self, why: &str) {
        crate::driver::trace(|| format!("tab closed: {why}"));
        drop(self);
    }
}
