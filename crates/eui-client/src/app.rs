//! The window: a parked winit loop (see `idle_flow`), a wgpu surface, and
//! the driver.
//!
//! There is no render loop. The window redraws when a frame arrived, the
//! viewer did something, or the OS asked — and at no other time. That is
//! the whole of the zero-wakeup idle budget.

use std::sync::mpsc;
use std::sync::Arc;

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

#[cfg(has_files)]
use crate::driver::FileWant;
use crate::driver::{FileAsk, Input};
use crate::transport::{self, Connection, Incoming};
use crate::worker::Backend;

/// Why the loop woke: the transport has a message, or an assistive
/// technology wants the tree or asked for an action.
#[derive(Debug)]
pub enum Wake {
    /// A message is waiting on the connection.
    Transport,
    /// The desktop's theme changed.
    Theme,
    /// The audio thread has frames to send (a sound ended).
    Audio,
    /// A file dialog answered, or a file being read has more bytes.
    Files,
    /// The host asked the window to close (a signal, say).
    Exit,
    /// A frame the window asked to be woken for is due. See [`Timer`].
    Frame,
    /// A file is being dragged over a window, or was let go on one.
    ///
    /// Wayland only. Everywhere else winit reports a drop itself, as a
    /// window event, and there is nothing to be woken for.
    #[cfg(target_os = "linux")]
    Drop,
    /// The person clicked a notification this window raised (02 §5.2), so
    /// the window it came from should come forward.
    ///
    /// The whole of what a notification does here. Nothing goes to the
    /// server -- it is not told that one was shown, clicked or ignored --
    /// so this travels no further than the loop.
    #[cfg(not(no_subprocess))]
    Raise(WindowId),
    /// An install or an uninstall finished on its own thread, so the
    /// address row has to be drawn again to show which it is now.
    #[cfg(has_launchers)]
    Installed,
    /// AccessKit has something for the window.
    #[cfg(has_a11y)]
    Access(accesskit_winit::Event),
    /// Another `eui` handed this process its launch rather than building a
    /// second GPU stack beside this one (`crate::instance`).
    #[cfg(has_instance)]
    Open(Box<Opening>),
    /// The adapter and the device are ready, and the window that was made
    /// to ask for them is inside.
    ///
    /// Only a page. Everywhere else both are asked for and answered inside
    /// `resumed`, because the thread may block while they are; a page has
    /// one thread and it is the one drawing.
    #[cfg(target_arch = "wasm32")]
    Gpu(Box<Gpu>),
    /// The page started another embed: the address, and what it grants.
    ///
    /// winit builds one event loop per page and refuses a second
    /// ("EventLoop can't be recreated"), so a page with several embeds runs
    /// every one of them in this loop, one at a time, in the window it
    /// already has — the session in it is closed and the new one opened in
    /// its place (`crate::web::swap`).
    #[cfg(target_arch = "wasm32")]
    Swap(String, u32),
}

/// What the probe came back with: a whole [`Shared`], plus the window and
/// surface it was chosen for.
///
/// A newtype because [`Wake`] derives `Debug` and a renderer does not, and
/// because `Shared` is private and a `pub enum` may not name it.
#[cfg(target_arch = "wasm32")]
pub struct Gpu(Shared);

#[cfg(target_arch = "wasm32")]
impl std::fmt::Debug for Gpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad("Gpu { .. }")
    }
}

#[cfg(has_a11y)]
impl From<accesskit_winit::Event> for Wake {
    fn from(e: accesskit_winit::Event) -> Self {
        Wake::Access(e)
    }
}

/// The GPU, once, for every window in the process.
///
/// A second window costs no adapter, no device, no pipelines and no naga
/// output — which is most of what makes the first window's first pixel
/// expensive. What it does cost is its own surface, and every tab in it its
/// own textures.
struct Shared {
    /// Kept because every later surface is created from it, and because a
    /// surface must not outlive the instance it came from.
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    renderer: eui_render::Renderer,
    /// The window and surface the probe had to make before it could ask
    /// about them, waiting for the first [`Shell::open`] to take them.
    ///
    /// Only a page has this, and only once. wgpu's WebGL2 backend
    /// enumerates adapters *out of* a canvas's GL context, so `None` here
    /// is not a choice — an adapter cannot be asked for until there is a
    /// surface to ask about, which means the window exists before the
    /// renderer does, which is the opposite of every other target.
    #[cfg(target_arch = "wasm32")]
    made: Option<(Arc<Window>, wgpu::Surface<'static>)>,
}

/// A launch that arrived from another process: what one `eui` hands to the
/// one already running (`crate::instance`).
#[cfg(has_instance)]
#[derive(Debug, Clone)]
pub struct Opening {
    /// The applications to open, one tab each. Empty asks for a shell.
    pub launches: Vec<Launch>,
    /// Whether the window gets a tab strip and an address bar.
    pub chrome: bool,
    /// What the person granted on *that* command line, which is theirs to
    /// grant: the socket is same-user only, and running the binary is the
    /// same act.
    pub allowed: u32,
}

/// How to open an application: what the `eui` binary parses from its
/// command line, and what an embedding host fills in itself.
#[derive(Debug, Clone)]
pub struct Launch {
    /// The session URL, `wss://host/_eui/session/app`.
    pub url: String,
    /// Capabilities the person allows, if the manifest asks for them.
    pub allowed: u32,
    /// The window title.
    pub title: String,
    /// A `name=value` cookie to present on every request — a desktop host's
    /// loopback gate. `None` for a network session.
    pub cookie: Option<String>,
    /// The host embeds the server in this process: `ws://` on loopback is
    /// trusted (08 §1), and a missing manifest is tolerated.
    pub host_loopback: bool,
}

impl Launch {
    /// A network session, as the `eui` binary opens it.
    ///
    /// The address is normalised here, at the one door a typed address comes
    /// through, rather than in each place that later looks at its scheme:
    /// `eui https://host/...` is what somebody copying their address bar
    /// will write, and it names the same origin as `wss://host/...`.
    pub fn new(url: String, allowed: u32) -> Self {
        let url = crate::assets::normalise_url(&url);
        Self { url, allowed, title: "EUI".into(), cookie: None, host_loopback: false }
    }

    /// The session on this process's standard input and output (01 §7):
    /// `eui --pipe`, started by an application on the same machine. There is
    /// no address, so there is no manifest, pin or remembered grant, and
    /// `allowed` is the whole of the grant (01 §7.6).
    pub fn piped(title: String, allowed: u32) -> Self {
        Self { url: crate::dial::PIPE_URL.to_owned(), allowed, title, cookie: None, host_loopback: false }
    }
}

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
enum Link {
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
struct Asking {
    /// Where the manifest came from: half of whose answer this is (01 §2.1,
    /// a grant is kept per origin and `app_id`).
    origin: String,
    /// Whose answer this is.
    app_id: String,
    /// Everything this manifest asked for that the person has now been
    /// shown — the rows on the sheet, plus anything they had already
    /// settled on a previous run. What gets written down as asked.
    asked: u32,
}

/// The most addresses a tab's back-and-forward trail keeps; the oldest go
/// first.
const MAX_HISTORY: usize = 100;

/// Step a tab's trail forward to `url` from where it stands at `at`, and
/// say where it stands now.
fn push_trail(history: &mut Vec<String>, at: usize, url: &str) -> usize {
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
const MAX_QUEUED_FRAMES: usize = 256;
/// The most bytes it keeps: four upload chunks' worth, which no run of
/// clicks and keystrokes comes near.
const MAX_QUEUED_BYTES: usize = 4 * eui_proto::limits::MAX_TRANSFER_CHUNK_BYTES;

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
fn hold_offline(queued: &mut Vec<Vec<u8>>, frame: Vec<u8>) -> bool {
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
fn backoff(tries: u32) -> std::time::Duration {
    let ms = 300u64.saturating_mul(1u64 << tries.min(7));
    std::time::Duration::from_millis(ms.min(30_000))
}

/// The steps `Ctrl +` and `Ctrl -` move between, which are a browser's.
///
/// A ladder rather than a factor: multiplying by 1.1 and dividing by it
/// again does not come back to 1.0, so a person who zoomed in and out the
/// same number of times would be left at 99.99 % with no way of saying so.
/// Every step here is a number a person could name.
const ZOOM: [f32; 13] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

/// Where 100 % sits in [`ZOOM`], so `Ctrl 0` and a new tab agree with it.
const ZOOM_ONE: usize = 5;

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
const SHELL_MOD: u32 = if cfg!(target_os = "macos") { 0b1000 } else { 0b0010 };

/// And the one that goes back with `ArrowLeft`: `⌘←` on macOS, `Alt+←`
/// elsewhere — where `Option+←` is "a word to the left" and nothing else.
/// `back()` declines when there is nowhere to go, and the key then falls
/// through to the page, so a window opened straight onto one address never
/// takes it at all.
const BACK_MOD: u32 = if cfg!(target_os = "macos") { 0b1000 } else { 0b0100 };

/// Whether `Shift` must be held too for the window's own tab and paste
/// chords. On a Mac it must not: `⌘T` is `⌘T`. Everywhere else it must,
/// because plain `Ctrl+T`, `Ctrl+W` and `Ctrl+V` are **the application's** —
/// transpose, delete-word and quoted-insert to every shell there is — and
/// `Ctrl+Shift+` is what a terminal emulator has always used for its own
/// tabs and its own paste. A window that took the unshifted three made an
/// embedded terminal unusable on exactly the keys a terminal is used with.
const SHELL_NEEDS_SHIFT: bool = !cfg!(target_os = "macos");

fn zoom_step(z: f32, up: bool) -> f32 {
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
enum Dialog {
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
struct Reading {
    /// The upload id the driver minted.
    id: u32,
    /// Chunks, in order; `true` on the last.
    rx: mpsc::Receiver<Result<(Vec<u8>, bool), String>>,
}

/// A file being written for a save. The handle is opened on the first
/// chunk, so a save the server never answers leaves nothing behind.
struct Writing {
    /// Where the person said it goes.
    path: std::path::PathBuf,
    /// Open once bytes have arrived.
    file: Option<std::fs::File>,
}

/// The tab's side of spec 03 §3.2: the dialogs the tree asked for, and the
/// transfers they start.
///
/// The window does the filesystem, as it does the socket and the GPU: a
/// worker cannot open a file and must not be able to. What crosses between
/// them is a name, a size, and opaque bytes.
struct Files {
    /// Where dialog threads report.
    tx: mpsc::Sender<Dialog>,
    /// Where this tab collects them.
    rx: mpsc::Receiver<Dialog>,
    /// Files being read, by upload.
    reading: Vec<Reading>,
    /// Files being written, by the ask that chose the path.
    writing: std::collections::HashMap<u32, Writing>,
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
struct IslandSocket {
    /// Its index in the driver's tables.
    owner: u16,
    /// The path it was opened for, whole. The key for sharing: two islands
    /// naming one path share this socket.
    path: String,
    conn: Connection,
}

/// sound. It has no handle on the window, no handle on any other tab, and
/// no way to ask for either: everything it could reach that is shared is
/// either read-only (the wgpu device) or lives in the window's process and
/// is never named in a frame.
struct Tab {
    appearance: [u8; 4],
    recent: Vec<crate::chrome::palette::Action>,
    /// Main connection message bytes received and successfully queued for sending.
    traffic: (u64, u64),
    /// The session URL, whole.
    url: String,
    /// Which tab this is, for as long as the process runs: an index shifts
    /// when a tab before it closes, and this does not. What the
    /// accessibility adapter was last handed is remembered against it.
    #[cfg_attr(not(has_a11y), allow(dead_code))]
    id: u64,
    /// Capabilities the person allows, if the manifest asks for them.
    allowed: u32,
    /// The driver: in a worker process when one could be started.
    backend: Backend,
    conn: Option<Connection>,
    /// How this tab fetches assets, with or without a socket. A page that
    /// arrived over HTTPS may still name a picture.
    fetch: Option<crate::transport::Fetcher>,
    /// 01 §2.7: a socket per island, beside the page's — which the page may
    /// not even have. Empty for every page with no island, which is almost
    /// all of them.
    islands: Vec<IslandSocket>,
    /// Where answers land while there is no `Connection` to carry them.
    inbox: Option<std::sync::mpsc::Receiver<Incoming>>,
    /// Something may have changed what the tree asks for — a frame or an
    /// asset arrived, an input reached the driver, a paint laid out rows
    /// that were not there before — so the next pump asks the driver which
    /// assets and islands it wants. A transport wake does not say which tab
    /// it was for, and asking every tab on every wake was two round trips
    /// over the worker pipe and a walk of each tree, for each tab, each
    /// time any socket spoke. A tab with nothing new is not asked.
    owes_asking: bool,
    /// The pump that just ran asked, so the islands are dialled after it.
    dial_due: bool,
    /// Something needed the server, so a socket is wanted before the next
    /// frame is drawn. A flag rather than a dial on the spot: `send` is
    /// called from deep inside the input path and has no event loop proxy to
    /// hand `dial`, and the difference to a person is one frame.
    want_socket: bool,
    /// Frames the driver produced while there was no socket, held until one
    /// is open and has answered. Not flushed on connect: they name node ids
    /// from the tree this tab is looking at, and a server that mounts a
    /// fresh one would place them somewhere else entirely.
    ///
    /// Bounded, and only what a person did: see [`hold_offline`].
    queued: Vec<Vec<u8>>,
    /// The cookie this tab presents, if a host set one. Per tab rather than
    /// per process: two applications must not present each other's.
    cookie: Option<String>,
    /// This tab's server is embedded in this process (08 §1). Per tab, so an
    /// embedded one cannot vouch for a network one beside it.
    host_loopback: bool,
    /// This tab's glyph, image and blur textures. Per tab because a worker
    /// picks its own uv coordinates: one texture behind two tabs would let
    /// one application sample the other's rendered text.
    textures: eui_render::SessionTextures,
    /// The audio device, open only while something is loaded (03 §7).
    #[cfg(has_audio)]
    audio: Option<crate::audio::Output>,
    /// Frames the audio thread produced, for the loop to send.
    #[cfg(has_audio)]
    audio_rx: Option<mpsc::Receiver<Vec<u8>>>,
    /// Why this tab's session ended, if it did. The blank page a dead tab
    /// falls back to shows it, in a field, so it can be selected and pasted
    /// into a bug report — which is what a diagnostic is for.
    trouble: Option<String>,
    /// What the strip calls it: the manifest's name, or the last path
    /// segment until the manifest arrives.
    title: String,
    /// This session has sent a frame, so the address is one that answers.
    /// Only then is it worth offering again on a blank page.
    answered: bool,
    /// Spec 01 §2.1: the consent sheet is up, and nothing has been
    /// dialled. `None` once it has been answered, and on every session
    /// that had nothing to ask — which is every `ws://` loopback one,
    /// because those carry no manifest to ask about.
    asking: Option<Asking>,
    /// The same question, kept after it has been answered so the chrome's
    /// padlock can put it again. `asking` is taken the moment there is an
    /// answer — that is what stops it being asked twice — so it cannot also
    /// be the record of what was asked.
    perms: Option<Asking>,
    /// What the address bar says about the origin.
    trust: crate::chrome::Trust,
    /// What the socket is doing.
    link: Link,
    /// Sockets that broke or refused since the last one that spoke. It is
    /// the backoff's exponent, and a frame arriving resets it.
    tries: u32,
    /// Dialogs and transfers.
    files: Files,
    /// The link word the chrome was last told about.
    shown_link: Option<&'static str>,
    /// Whether this address can go in the desktop's launcher, and whether
    /// it is there. `None` until the manifest says, and for every manifest
    /// that publishes no icon.
    ///
    /// Held rather than asked for on every rebuild: the chrome is rebuilt
    /// on every keystroke in the address bar and the answer is a file read.
    installable: Option<bool>,
    /// How much larger this page is drawn than the display asks for.
    ///
    /// Per tab, as a browser's zoom is per site: two applications open
    /// beside each other were not written at the same size, and a person
    /// who made one readable did not ask for the other to change.
    zoom: f32,
    /// The addresses this tab has been at, oldest first, and where in them
    /// it is standing. Opening a new one from anywhere but the end drops
    /// everything after it, which is what every back button has always done.
    ///
    /// It survives `open_url`, which replaces the whole `Tab`: a history
    /// that a step through it threw away would be a back button that works
    /// once. Carried across the replacement beside the zoom, and for the
    /// same reason — neither belongs to the session, both belong to the tab.
    history: Vec<String>,
    /// Where in `history` this tab is standing.
    at: usize,
}

/// What opening an address does to the tab's trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trail {
    /// A new destination: it goes on the end, and anything ahead is dropped.
    Push,
    /// A reload: the trail is untouched and the tab stands where it stood.
    Stay,
    /// A step through it: this entry, without adding one.
    At(usize),
}

/// One window: the surface, the chrome, and the applications in it.
///
/// The window-level state that used to sit on a session lives here, because
/// several tabs share one of each: one surface, one accessibility adapter,
/// one clipboard, one theme watcher, one pointer.
struct Shell {
    palette: Option<(Box<crate::chrome::palette::Palette>, eui_render::SessionTextures)>,
    preview_width: u32,
    split: Option<u64>,
    /// The Wayland data device, watched on its own thread, or `None`
    /// everywhere winit reports a drop by itself — X11, Windows, macOS,
    /// the phones — and on a compositor with no data device to watch.
    ///
    /// Declared before `window` so the drop glue stops the thread before
    /// the surface it holds a pointer to can go. `close` does it by name
    /// as well, because `close` does not use the drop glue.
    #[cfg(target_os = "linux")]
    dnd: Option<crate::wayland::Drops>,
    /// The compositor's keymap and a keyboard state this window moves from
    /// the keys it sees — what a key is *named* from, on Wayland, rather
    /// than winit's `text`. `None` everywhere else, and on a compositor
    /// whose keymap could not be read; then `text` is what it was.
    /// Declared before `window` for the same reason `dnd` is: it holds
    /// objects on the window's connection.
    #[cfg(target_os = "linux")]
    keys: Option<eui_wayland::Keys>,
    window: Arc<Window>,
    /// `None` between a suspend and the resume that follows it. Android
    /// destroys the native window when the application goes to the
    /// background and hands back a new one when it returns, so the surface
    /// is the window's, not the shell's, and it is made again each time.
    /// On a desktop it is `Some` from `open` until the window closes.
    surface: Option<wgpu::Surface<'static>>,
    config: wgpu::SurfaceConfiguration,
    /// Whether the platform's positioning is running, so it is started and
    /// stopped on the edge rather than told again every frame.
    locating: bool,
    /// The person's MIDI instruments, open while the active tab wants them
    /// (06 §1.4) and dropped — every port closed — when it stops.
    #[cfg(has_midi_in)]
    midi: Option<crate::midi_in::MidiIn>,
    /// The tab strip and address bar, and the textures they draw into.
    /// `None` for a window opened on a URL: `eui <url>` is one application
    /// in one chromeless window, which is what an embedding host gets.
    chrome: Option<(crate::chrome::Chrome, eui_render::SessionTextures)>,
    inspector: Option<(Box<crate::chrome::inspector::Inspector>, eui_render::SessionTextures)>,
    inspector_button: Option<MouseButton>,
    inspector_key: Option<winit::keyboard::PhysicalKey>,
    /// The device went away and every session has been told. Kept so the
    /// reason is reported once rather than on every frame that follows it.
    gpu_gone: bool,
    /// What the person allowed on the command line (`--allow`), for every
    /// tab this window opens.
    ///
    /// The window's, not a tab's, and this is the whole point of it: every
    /// navigation — a typed address, a link, a reload, a step back —
    /// builds a *new* `Tab` through `go_to`, and that used to pass a grant
    /// of zero. So `eui <url> --allow fs.pick` lost the grant on the first
    /// reload, and the shell never had one at all. Spec 01 §2.1: what the
    /// person allowed is intersected with what the manifest asks for, and
    /// what the person allowed does not expire when a page does.
    allowed: u32,
    /// The applications, in strip order.
    tabs: Vec<Tab>,
    /// Which of them is shown and takes the input.
    active: usize,
    modifiers: u32,
    /// The modifier keys seen pressed and not yet released, as the same
    /// bits. Kept apart from `modifiers` because the two disagree: on
    /// Wayland under Hyprland, `ModifiersChanged` came in *between* the
    /// arrows of a held `Alt` saying 0, 4, 0, 4 — the trace showed one
    /// `Alt` press, twenty arrows, one `Alt` release, and half the arrows
    /// without the bit. A key that was pressed and not released is held,
    /// whatever the compositor says in the meantime, and these bits are
    /// OR-ed into every reading. Cleared when the window loses focus,
    /// since the release then goes to somebody else.
    held: u32,
    /// Which physical key set each bit of `held`. A key is released under
    /// the name the keymap gives it *then*, which need not be the one it
    /// was pressed under: with `shift:both_capslock_cancel` a Shift goes
    /// down as `Shift` and comes up as `CapsLock`, and a bit cleared by
    /// name stayed held for every key after — a Shift nobody was pressing.
    held_by: Vec<(winit::keyboard::PhysicalKey, u32)>,
    /// A size the compositor asked for and this window has not drawn yet.
    /// Only the last one matters: see the `Resized` arm.
    pending_resize: Option<winit::dpi::PhysicalSize<u32>>,
    /// Where the pointer last was, in the window's own logical pixels.
    pointer_at: Option<(f32, f32)>,
    /// A file is over this window and has not been let go or taken away.
    ///
    /// Only ever set by winit's `HoveredFile`, so it stays false on
    /// Wayland — where `eui-wayland` is told where the file is, and needs
    /// no polling at all.
    hovering: bool,
    /// Where the poll last found the pointer while `hovering`, so a hand
    /// holding still costs one cursor query a tick rather than a hit
    /// test, a worker round trip and a frame.
    hover_at: Option<(f32, f32)>,
    /// Whether that was over the application rather than the chrome. Kept
    /// rather than recomputed so a button pressed in one and released in
    /// the other does not arrive as half a click in each.
    pointer_in_app: bool,
    /// The latest pointer move over the page not yet handed to the tab, in
    /// page coordinates. Moves arrive at the mouse's rate — 125 to 1000 a
    /// second — and each one handed on was a synchronous round trip over
    /// the worker pipe with the window thread blocked on it: 5 228 of them
    /// in three seconds, measured. Only the last one before anything else
    /// happens can matter, so the rest are dropped here and that one goes
    /// when any other event does, or when the loop is about to wait.
    pending_move: Option<(f32, f32)>,
    proxy: Proxy,
    #[cfg(has_a11y)]
    access: Option<accesskit_winit::Adapter>,
    /// The tab (by [`Tab::id`]) whose tree the adapter was last handed, the
    /// driver's accessibility serial it was built at, and its focus: a frame
    /// that leaves all three as they were hands the adapter nothing new.
    #[cfg(has_a11y)]
    access_seen: Option<(u64, u64, u64)>,
    #[cfg(has_clipboard)]
    clip: Option<arboard::Clipboard>,
    /// The pointer shape last handed to the window.
    cursor: eui_proto::Cursor,
    /// Where the input method was last pointed, or `None` if the window was
    /// last told no method is welcome.
    ///
    /// The window's, not the active tab's: the platform keeps one input
    /// method state per window, and the chrome's address bar has no tab at
    /// all. Kept on a tab, the shell — which has no tabs — could never
    /// record what it had said, so every pass of the loop said it again.
    ime_area: Option<[f32; 4]>,
    /// How much of the window's bottom the platform's soft keyboard is
    /// over, last time it was asked. The window's, for the same reason as
    /// `ime_area`: there is one keyboard, and it is the window's.
    covered: f32,
    /// The desktop theme watcher, alive as long as the window.
    #[cfg_attr(not(has_desktop_theme), allow(dead_code))]
    theme_watch: Option<Box<dyn std::any::Any + Send>>,
    /// The palette the chrome was last put in, or `None` while it has not
    /// been told one.
    ///
    /// The window's, not a tab's: the chrome is drawn once, whatever is
    /// open below it, so what it was last told is a property of the window.
    chrome_mode: Option<eui_proto::ThemeMode>,
    /// The palette the *platform* says it is in, as last heard.
    ///
    /// Kept apart from `chrome_mode`, which follows whatever the visible
    /// application ended up in and is overwritten every pass. This one is
    /// what the machine said, and it is what a tab opened later is built
    /// in: a driver made in the wrong palette sends a `Hello` saying so,
    /// and the server renders a light page before anything can correct it.
    platform_mode: Option<eui_proto::ThemeMode>,
    /// The desktop palette last applied.
    #[cfg(has_desktop_theme)]
    desktop_theme: Option<crate::desktop_theme::DesktopTheme>,
    /// A theme wake is queued and not yet handled.
    theme_pending: Arc<std::sync::atomic::AtomicBool>,
    /// When this window started, so the renderer can be handed a monotonic
    /// clock in seconds.
    epoch: crate::time::Instant,
    /// Something happened that could have left a dialog to open or bytes to
    /// move, so the next pass of the loop asks the driver about files.
    ///
    /// `about_to_wait` runs on every pass, and on a platform where the loop
    /// wakes for reasons of its own that is a great many; two locks a tab a
    /// pass to be told "nothing" is a cost an idle window must not carry.
    /// What can produce work is short and known: an input, a frame, a
    /// dialog thread's answer, and a transfer already in flight.
    files_dirty: bool,
    /// Frames drawn since the window opened. Only ever read by
    /// [`LoopStats`], and only when it is asked for.
    frames: u64,
    /// Whether the page has been told this window drew an application.
    /// Once per window: an embed reveals its canvas on it and has nothing to
    /// do with a second.
    #[cfg(target_arch = "wasm32")]
    announced: bool,
}

/// A second's worth of loop activity, for finding out why a window that
/// ought to be asleep is not.
///
/// An idle window parks: no passes of the loop, no frames. When one costs a
/// core instead, the useful question is which of three things it is doing,
/// and nothing outside the process can answer it — `top` and Activity
/// Monitor both say "busy" and stop there. Two numbers separate them:
///
/// - **passes and frames both high**: something asks for a redraw on every
///   pass, and the loop is drawing as fast as the platform allows.
/// - **passes high, frames none**: the loop is being woken and drawing
///   nothing, so a wake source is chattering rather than the tree.
/// - **neither**: the main thread is asleep and the cost is on some other
///   thread, so this is the wrong place to be looking.
///
/// Off unless `EUI_LOOP_STATS=1`, and one line a second when it is on: this
/// is a thing to turn on when a window is misbehaving, not a thing to leave
/// running.
#[derive(Debug)]
struct LoopStats {
    /// When the second being counted began.
    since: crate::time::Instant,
    /// Passes of `about_to_wait` since then.
    passes: u64,
    /// Frames drawn by every window at that moment, so the difference is
    /// what this second cost.
    frames_at: u64,
    /// Wakes sent to the loop from elsewhere in the process, by kind. A
    /// loop that passes far more often than it draws is being woken, and
    /// this says by whom — which is the difference between a tree that
    /// asks for too many frames and a thread that will not stop talking.
    wakes: [u64; 7],
    /// Passes that parked with no deadline at all, and passes that armed
    /// one. Both park the loop on `Wait`; the deadline is the timer's.
    waits: u64,
    untils: u64,
    /// The shortest `WaitUntil` asked for, in microseconds. A loop that
    /// spins while asking to sleep is asking for something the platform
    /// will not give it.
    shortest_us: u64,
    /// Which of the two asked for that shortest sleep: the window's own
    /// next frame, or a socket waiting to be tried again.
    shortest_from: &'static str,
    /// Passes where a retry was the sooner of the two.
    retry_won: u64,
    /// Window events delivered, by kind. A loop that parks properly and
    /// wakes anyway is being handed something; this says what.
    wevents: [u64; 6],
    /// Time spent inside `about_to_wait` itself, summed.
    ///
    /// A loop that passes a hundred thousand times a second is either doing
    /// a hundred thousand small pieces of our work or being woken a hundred
    /// thousand times for none of it, and those want opposite fixes. This
    /// is the number that tells them apart: against the wall-clock second
    /// beside it, it says what share of the core is this crate's.
    body_us: u64,
    /// Every `WaitUntil` delta added up, so the *mean* sleep asked for can
    /// be read off. The minimum alone is a trap: one pass landing on the
    /// deadline makes a loop that sleeps properly look like one that never
    /// sleeps at all.
    total_us: u64,
}

/// The names of [`LoopStats::wevents`], in its order.
const WEVENT_NAMES: [&str; 6] = ["redraw", "cursor", "occluded", "resized", "focus", "other"];

/// The names of [`LoopStats::wakes`], in its order.
const WAKE_NAMES: [&str; 7] = ["transport", "audio", "files", "theme", "access", "frame", "drop"];

impl LoopStats {
    /// A counter, if the environment asked for one.
    fn asked_for() -> Option<Self> {
        std::env::var("EUI_LOOP_STATS").is_ok_and(|v| v == "1").then(|| Self {
            since: crate::time::Instant::now(),
            passes: 0,
            frames_at: 0,
            wakes: [0; 7],
            waits: 0,
            untils: 0,
            shortest_us: u64::MAX,
            shortest_from: "-",
            retry_won: 0,
            wevents: [0; 6],
            body_us: 0,
            total_us: 0,
        })
    }
}

/// Append one chunk of a save to the file the person named, opening it on
/// the first one. `Ok(true)` when the file is whole.
///
/// Anything that goes wrong takes the partial file with it — an abort from
/// the server, a disk that filled, a directory that went away. Half an
/// export is worse than none: it looks like a whole one until it is opened.
fn append_write(slot: &mut Writing, flag: eui_proto::Chunked, bytes: &[u8]) -> Result<bool, String> {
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
fn read_chunks(path: &std::path::Path, tx: &mpsc::SyncSender<Result<(Vec<u8>, bool), String>>, wake: impl Fn()) {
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
fn add(url: &str) -> Result<(), String> {
    // Not launched here, unlike the command line's `--install`: the
    // application is already open in the tab the person pressed the button
    // in, and a second window of what they are looking at is not what they
    // asked for.
    crate::install::install(&crate::install::from_url(url)?).map(|_| ())
}

/// A build that cannot verify a manifest will not install one either.
#[cfg(all(has_launchers, not(all(has_pins, has_native_net))))]
fn add(_url: &str) -> Result<(), String> {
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
fn start_reading(t: &mut Tab, id: u32, path: std::path::PathBuf, proxy: &Proxy) {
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
fn split_origin(url: &str) -> (&str, &str) {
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
fn name_from_url(url: &str) -> String {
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
fn link_word_of(link: Link, answered: bool) -> Option<&'static str> {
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

/// Which palette the machine is in, before a driver exists to ask.
///
/// winit answers this on macOS, on Windows and in a page, and on no other
/// platform: its Wayland answer is the decoration theme *this* process
/// asked for — `None` until it asks — and its X11, Android and iOS ones
/// are flatly `None`. So the desktop is asked first where there is one to
/// ask, and the window only where winit has a real answer.
fn platform_mode(window: &Window) -> Option<eui_proto::ThemeMode> {
    #[cfg(has_desktop_theme)]
    if let Some(m) = crate::desktop_theme::os_mode() {
        return Some(m);
    }
    window.theme().map(|t| match t {
        winit::window::Theme::Dark => eui_proto::ThemeMode::Dark,
        winit::window::Theme::Light => eui_proto::ThemeMode::Light,
    })
}

/// The window's own icon: the 64 px raster of `assets/icon/eui.svg`, which
/// `scripts/make-icons.py` writes beside it. X11 puts it in the title bar
/// and the task switcher and Windows in the taskbar; Wayland has no such
/// call and matches a `.desktop` file by app id instead (`deploy/eui.desktop`),
/// and macOS reads the bundle's `.icns`. Three kilobytes, decoded once.
fn window_icon() -> Option<winit::window::Icon> {
    let image = crate::assets::decode_png(include_bytes!("../../../assets/icon/png/eui-64.png")).ok()?;
    winit::window::Icon::from_rgba(image.rgba, image.width, image.height).ok()
}

fn inspector_shortcut(name: &str, mods: u32, open: bool) -> bool {
    !cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))
        && ((name == "F12" && mods == 0) || (open && ((name == "Escape" && mods == 0) || (name.eq_ignore_ascii_case("c") && mods == 3))))
}

mod commands;
mod shell;
mod shell_events;
mod tab;

/// How often to ask where a file being dragged has got to.
///
/// Fifty a second: fast enough that the zone lights as the file crosses
/// into it rather than after it, slow enough to be a rounding error beside
/// what the compositor is already doing to drag an icon around. It costs
/// one cursor query per tick while a file is over the window and nothing
/// whatsoever otherwise — `serve_hover` returns at its first line, and
/// `park` arms no deadline.
const HOVER_POLL: std::time::Duration = std::time::Duration::from_millis(20);

mod application;

use self::application::*;
pub use self::application::{joined, launch, launch_all, request_exit, run, shell, window_is_open, App};

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn inspector_shortcuts_leave_copy_and_modified_function_keys_alone() {
        assert!(super::inspector_shortcut("F12", 0, false));
        assert!(!super::inspector_shortcut("F12", 1, false));
        assert!(!super::inspector_shortcut("C", 3, false));
        assert!(super::inspector_shortcut("c", 3, true));
        assert!(!super::inspector_shortcut("c", 2, true));
        assert!(!super::inspector_shortcut("Escape", 0, false));
    }

    #[test]
    fn the_window_carries_an_icon() {
        // The raster is committed and included at compile time, so the only
        // way this fails is that it was replaced by something winit will
        // not take — which would otherwise show up as a window with the
        // blank icon and no error anywhere.
        let icon = window_icon();
        assert!(icon.is_some(), "assets/icon/png/eui-64.png did not decode into an icon");
    }

    /// 02 §5.2: a notification that replaces another of its tag stops the
    /// older one's waiter, and no more than `MAX_WAITERS` are ever left
    /// waiting. `sleep` stands in for a `notify-send` whose notification
    /// nobody dismisses.
    #[cfg(all(not(no_subprocess), target_os = "linux"))]
    #[test]
    fn notification_waiters_are_one_per_tag_and_bounded() {
        let sleeper = || std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let first = keep_waiter("waiters-test-thread-7", sleeper());
        let second = keep_waiter("waiters-test-thread-7", sleeper());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(first.lock().unwrap().try_wait().unwrap().is_some(), "the replaced notification's waiter was stopped");
        assert!(second.lock().unwrap().try_wait().unwrap().is_none(), "the new one waits");
        let many: Vec<_> = (0..MAX_WAITERS + 4).map(|_| keep_waiter("", sleeper())).collect();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let live = WAITERS.get().unwrap().lock().unwrap().len();
        assert!(live <= MAX_WAITERS, "{live} waiting");
        assert!(second.lock().unwrap().try_wait().unwrap().is_some(), "the oldest went first");
        for c in many.iter().chain([&second]) {
            let _ = c.lock().unwrap().kill();
            let _ = c.lock().unwrap().wait();
            drop_waiter(c);
        }
        let _ = first.lock().unwrap().wait();
    }

    /// A tab's trail keeps the last `MAX_HISTORY` addresses, and still
    /// stands on the newest.
    #[test]
    fn a_tabs_trail_is_capped_from_the_far_end() {
        let mut h = Vec::new();
        let mut at = 0;
        for n in 0..(MAX_HISTORY + 50) {
            at = push_trail(&mut h, at, &format!("wss://a.example/{n}"));
        }
        assert_eq!(h.len(), MAX_HISTORY);
        assert_eq!(at, MAX_HISTORY - 1);
        assert_eq!(h[at], format!("wss://a.example/{}", MAX_HISTORY + 49));
        assert_eq!(h[0], "wss://a.example/50", "the oldest went");
        // A reload is not a step, and opening from the middle drops what was ahead.
        let here = h[at].clone();
        assert_eq!(push_trail(&mut h, at, &here), at);
        let back = push_trail(&mut h, 10, "wss://a.example/elsewhere");
        assert_eq!((back, h.len()), (11, 12));
    }

    fn event(node: u32, event: eui_proto::EventKind, payload: eui_proto::Value) -> Vec<u8> {
        eui_proto::Frame::Event(eui_proto::EventFrame { node, event, name: 1, payload }).encode()
    }

    fn kinds(q: &[Vec<u8>]) -> Vec<(u32, eui_proto::EventKind)> {
        q.iter()
            .filter_map(|f| match eui_proto::Frame::decode(f) {
                Ok(eui_proto::Frame::Event(e)) => Some((e.node, e.event)),
                _ => None,
            })
            .collect()
    }

    /// While the socket is down, what a clock raised is not held: a node
    /// woken every second would otherwise be 86 000 events a day, flushed
    /// as one stale burst on reconnect.
    #[test]
    fn a_clock_is_not_held_for_a_socket_that_is_down() {
        use eui_proto::{EventKind as K, Value};
        let mut q = Vec::new();
        for k in [K::Wake, K::Location, K::TimeUpdate, K::Level] {
            assert!(!hold_offline(&mut q, event(3, k, Value::Null)), "{k:?}");
        }
        assert!(q.is_empty());
        assert!(hold_offline(&mut q, event(3, K::Click, Value::Null)), "what a person did is");
    }

    /// A state report replaces the one held for the same node and event —
    /// but not across a click, which was made with the earlier value.
    #[test]
    fn a_state_report_is_folded_into_the_last_one_and_not_past_a_click() {
        use eui_proto::{EventKind as K, Value};
        let mut q = Vec::new();
        for v in 0..50 {
            hold_offline(&mut q, event(4, K::Change, Value::Int(v)));
            hold_offline(&mut q, event(5, K::Scroll, Value::Int(v)));
        }
        assert_eq!(kinds(&q), vec![(4, K::Change), (5, K::Scroll)], "one of each, the latest");
        assert!(matches!(eui_proto::Frame::decode(&q[0]), Ok(eui_proto::Frame::Event(e)) if e.payload == Value::Int(49)));
        hold_offline(&mut q, event(6, K::Click, Value::Null));
        hold_offline(&mut q, event(4, K::Change, Value::Int(99)));
        assert_eq!(kinds(&q), vec![(4, K::Change), (5, K::Scroll), (6, K::Click), (4, K::Change)], "the click keeps the value it was made with");
        // Clicks are never folded: two are two.
        hold_offline(&mut q, event(6, K::Click, Value::Null));
        assert_eq!(kinds(&q).iter().filter(|(_, k)| *k == K::Click).count(), 2);
        // And one `Resync` is as good as ten.
        assert!(hold_offline(&mut q, eui_proto::Frame::Resync.encode()));
        assert!(!hold_offline(&mut q, eui_proto::Frame::Resync.encode()));
    }

    /// Bounded by count and by bytes; past either the new frame is dropped.
    #[test]
    fn the_offline_queue_is_bounded() {
        use eui_proto::{EventKind as K, Value};
        let mut q = Vec::new();
        for _ in 0..(MAX_QUEUED_FRAMES + 100) {
            hold_offline(&mut q, event(6, K::Click, Value::Null));
        }
        assert_eq!(q.len(), MAX_QUEUED_FRAMES);
        let mut q = Vec::new();
        let big = "x".repeat(64 * 1024);
        for _ in 0..200 {
            hold_offline(&mut q, event(7, K::TextInput, Value::Str(big.clone())));
        }
        let bytes: usize = q.iter().map(Vec::len).sum();
        assert!(bytes <= MAX_QUEUED_BYTES, "{bytes} held");
        assert!(q.len() < 200);
    }

    /// 01 §4.1: short enough that a wifi hop is over before anyone looks
    /// at the window, capped so a server coming back up is not hammered.
    #[test]
    fn the_backoff_starts_short_and_stops_at_half_a_minute() {
        assert_eq!(backoff(0), std::time::Duration::from_millis(300));
        assert_eq!(backoff(1), std::time::Duration::from_millis(600));
        assert_eq!(backoff(4), std::time::Duration::from_millis(4800));
        assert_eq!(backoff(7), std::time::Duration::from_secs(30));
        assert_eq!(backoff(u32::MAX), std::time::Duration::from_secs(30), "and never grows past it");
    }

    /// 03 §3.2: a file let go over the address bar is not for the page.
    ///
    /// Both paths that can put a file over a window go through this — the
    /// winit one, which has to guess the position from the last pointer,
    /// and the Wayland one, which is given a real one — so this is the
    /// test that keeps them answering alike.
    #[test]
    fn a_file_over_the_chrome_is_not_over_the_page() {
        // The strip is 40 px and the page starts under it.
        assert_eq!(Shell::page_point(10.0, 39.9, 40.0, 1.0), None, "over the strip");
        assert_eq!(Shell::page_point(10.0, 40.0, 40.0, 1.0), Some((10.0, 0.0)), "the page's first row");
        assert_eq!(Shell::page_point(10.0, 60.0, 40.0, 1.0), Some((10.0, 20.0)));
        // The zoom comes out of both axes, and the strip is taken off in
        // window px before it — the strip does not zoom with the page.
        assert_eq!(Shell::page_point(20.0, 80.0, 40.0, 2.0), Some((10.0, 20.0)));
        assert_eq!(Shell::page_point(10.0, 60.0, 40.0, 0.5), Some((20.0, 40.0)));
        // A chromeless window — `eui <url>`, and every phone — has no
        // strip, so nothing is excluded and nothing is subtracted.
        assert_eq!(Shell::page_point(10.0, 0.0, 0.0, 1.0), Some((10.0, 0.0)));
    }

    /// The ladder is the point: a factor applied and undone the same
    /// number of times would not come back to a level anyone can name.
    #[test]
    fn the_zoom_walks_its_ladder_and_stops_at_both_ends() {
        assert_eq!(zoom_step(1.0, true), 1.1);
        assert_eq!(zoom_step(1.1, true), 1.25);
        assert_eq!(zoom_step(1.1, false), 1.0, "in and out again is exactly where it started");
        assert_eq!(zoom_step(3.0, true), 3.0, "the top is not walked off");
        assert_eq!(zoom_step(0.5, false), 0.5, "nor the bottom");
        // A level from somewhere other than this ladder still moves, from
        // the rung nearest it, rather than sticking between two.
        assert_eq!(zoom_step(1.13, true), 1.25);
        assert_eq!(zoom_step(1.13, false), 1.0);
    }

    /// Spec 03 §3.2: a save is created on its first chunk, not when the
    /// path is chosen, and anything that goes wrong takes it away again.
    #[test]
    fn a_save_lands_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("eui-save-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("export.csv");
        let _ = std::fs::remove_file(&path);

        let mut slot = Writing { path: path.clone(), file: None };
        assert!(!path.exists(), "nothing is written when the path is merely chosen");
        assert_eq!(append_write(&mut slot, eui_proto::Chunked::More, b"a,b\n"), Ok(false));
        assert!(path.exists(), "the first chunk creates it");
        assert_eq!(append_write(&mut slot, eui_proto::Chunked::Last, b"1,2\n"), Ok(true));
        assert_eq!(std::fs::read_to_string(&path).ok().as_deref(), Some("a,b\n1,2\n"));

        // An abort halfway through leaves nothing behind: half an export
        // looks like a whole one until it is opened.
        let half = dir.join("half.csv");
        let mut slot = Writing { path: half.clone(), file: None };
        assert_eq!(append_write(&mut slot, eui_proto::Chunked::More, b"a,b\n"), Ok(false));
        assert!(half.exists());
        assert_eq!(append_write(&mut slot, eui_proto::Chunked::Abort, b"the query failed"), Err("the query failed".into()));
        assert!(!half.exists(), "the partial file is gone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The other half of a transfer: a file read into chunks that fit a
    /// frame, ending with one that says so.
    #[test]
    fn a_file_is_read_in_chunks_and_the_last_one_says_so() {
        let dir = std::env::temp_dir().join(format!("eui-read-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("rows.csv");
        let big = vec![b'x'; eui_proto::limits::MAX_TRANSFER_CHUNK_BYTES + 5];
        std::fs::write(&path, &big).expect("write the file to read");

        let (tx, rx) = mpsc::sync_channel(8);
        read_chunks(&path, &tx, || {});
        drop(tx);
        let chunks: Vec<_> = rx.into_iter().collect();
        assert_eq!(chunks.len(), 3, "two full chunks, then the tail");
        assert_eq!(chunks[0], Ok((vec![b'x'; eui_proto::limits::MAX_TRANSFER_CHUNK_BYTES], false)));
        assert_eq!(chunks[1], Ok((vec![b'x'; 5], false)));
        assert_eq!(chunks[2], Ok((Vec::new(), true)), "and an empty last one closes it");

        // A file that is not there is an error, not a silent nothing: the
        // driver turns it into an abort so the server stops waiting.
        let (tx, rx) = mpsc::sync_channel(8);
        read_chunks(&dir.join("gone.csv"), &tx, || {});
        drop(tx);
        assert!(matches!(rx.into_iter().next(), Some(Err(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 01 §2.4: a tab whose page came over `GET /_eui/view/<component>`
    /// holds no session, and has to say so.
    ///
    /// The address bar shows the manifest's `entry` — `wss://host/_eui/…`,
    /// which is the application's address and the right thing to show — so
    /// without a word beside it a page reads exactly like a socket. This
    /// used to be `None`, on the reasoning that there was no fault to
    /// report: true, and not the question. The word names a state.
    #[test]
    fn a_page_says_it_is_a_page_and_a_socket_that_is_up_says_nothing() {
        use crate::time::Instant;
        let at = Instant::now();
        assert_eq!(link_word_of(Link::Static, false), Some("page"), "no session, and the bar shows a wss:// address");
        assert_eq!(link_word_of(Link::Up, false), None, "a socket that is talking is the ordinary case and needs no word");

        // The three that were already right, so that a change to one of
        // them has to come through here.
        assert_eq!(link_word_of(Link::Trying { until: at }, false), Some("reconnecting"));
        assert_eq!(link_word_of(Link::Lost { at }, false), Some("reconnecting"));
        assert_eq!(link_word_of(Link::Asking, false), Some("permission"));

        // A tab that never had a session says nothing: the reason is
        // already in the tab, and "offline" would name the wrong fault.
        assert_eq!(link_word_of(Link::Ended, false), None, "refused before it ever connected");
        assert_eq!(link_word_of(Link::Ended, true), Some("offline"), "it had a session and lost it for good");
    }

    #[test]
    fn space_is_the_named_key_that_types() {
        // winit calls Space a *named* key, and the guard here used to
        // exclude that whole class — which is right for every other member
        // of it and wrong for this one. A field could not take a space.
        assert!(types_text(&Key::Named(NamedKey::Space)), "a space must reach the field");

        // The rest of the class reports text that must not be inserted:
        // Enter would type a carriage return, Tab a tab, Backspace a
        // control character.
        for named in [NamedKey::Enter, NamedKey::Tab, NamedKey::Backspace, NamedKey::Escape, NamedKey::ArrowLeft, NamedKey::Delete] {
            assert!(!types_text(&Key::Named(named)), "{named:?} must not insert its own text");
        }

        // An ordinary character always types.
        assert!(types_text(&Key::Character("a".into())));
        assert!(types_text(&Key::Character("é".into())));
    }

    /// 01 §2.1: an address with no path is an origin, and the manifest's
    /// `entry` is what completes it. One that names a path is already whole.
    #[test]
    fn a_pathless_address_is_completed_by_the_manifests_entry() {
        assert_eq!(completed("wss://host.example", "/_eui/session/gallery").as_deref(), Some("wss://host.example/_eui/session/gallery"));
        // A bare origin with the slash typed is the same address.
        assert_eq!(completed("wss://host.example/", "/_eui/session/gallery").as_deref(), Some("wss://host.example/_eui/session/gallery"));
        assert_eq!(completed("ws://127.0.0.1:5092", "/_eui/session/counter").as_deref(), Some("ws://127.0.0.1:5092/_eui/session/counter"));

        // Already whole: what was typed wins, so a person who names a
        // component gets that component and not the default.
        assert_eq!(completed("wss://host.example/_eui/session/music", "/_eui/session/gallery"), None);
        assert_eq!(completed("wss://host.example/anything", "/x"), None);

        // Nothing to complete from, or nothing to complete.
        assert_eq!(completed("wss://host.example", "_eui/session"), None, "01 §2.1: entry is an absolute path");
        assert_eq!(completed("wss://", "/x"), None, "no host");
        assert_eq!(completed("host.example", "/x"), None, "no scheme");
    }
}
