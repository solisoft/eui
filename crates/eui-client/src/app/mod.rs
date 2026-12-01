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

mod platform;
mod shell;
mod tab;

#[cfg(all(test, not(no_subprocess)))]
use platform::{drop_waiter, keep_waiter, MAX_WAITERS, WAITERS};
use platform::{open_in_browser, show_note};
#[cfg(test)]
use shell::window_icon;
use shell::{refusal, Shell};
pub use tab::completed;
use tab::{add, append_write, push_trail, start_reading, zoom_step, Dialog, Link, Tab, Writing, BACK_MOD, SHELL_MOD, SHELL_NEEDS_SHIFT};
#[cfg(test)]
use tab::{backoff, hold_offline, link_word_of, read_chunks, MAX_HISTORY, MAX_QUEUED_BYTES, MAX_QUEUED_FRAMES};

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

/// The deadline the loop wants to be woken at, kept by a thread of our own.
///
/// `ControlFlow::WaitUntil` is the obvious way to do this and it does not
/// work: measured on this client, a window with a thirty-a-second animation
/// passed through `about_to_wait` **125 000 times a second** while winit
/// delivered thirty events, and it did so with a deadline a whole second
/// out just as readily as with one 16 ms out. `WaitUntil` behaves as
/// `Poll` — on Wayland and on macOS alike, which is what made an idle
/// window cost an entire core. `ControlFlow::Wait` sleeps properly, on
/// Linux; on Apple see [`idle_flow`], where neither of them does.
///
/// So the deadline is kept here rather than given to the loop: one thread
/// that sleeps until the moment asked for and then wakes the loop through
/// the proxy — the same path the transport already uses, which demonstrably
/// works. It costs one thread per process and nothing at rest, because a
/// thread waiting on a channel is not running.
struct Timer {
    /// Rearm, or `None` to sleep until told otherwise. The thread ends when
    /// this is dropped.
    tx: mpsc::Sender<Option<crate::time::Instant>>,
    /// What it was last told, so an unchanged deadline is not re-sent on
    /// every pass of the loop.
    armed: Option<crate::time::Instant>,
}

impl Timer {
    /// No thread to keep a deadline on, and none wanted.
    ///
    /// `ControlFlow::WaitUntil` on this backend *is* a `setTimeout`, which
    /// is precisely what the thread below emulates where a platform's own
    /// wait cannot be trusted to fire. So the fallback is not a fallback
    /// here — it is the native mechanism — and `None` asks for it.
    ///
    /// (The note on `idle_flow` about Linux and Apple never sleeping is
    /// about those two platforms and does not apply to a page.)
    #[cfg(target_arch = "wasm32")]
    fn start(_proxy: Proxy) -> Option<Self> {
        None
    }

    /// Start the thread. `None` if one could not be spawned, in which case
    /// the loop falls back to `WaitUntil` and its old behaviour.
    #[cfg(not(target_arch = "wasm32"))]
    fn start(proxy: Proxy) -> Option<Self> {
        let (tx, rx) = mpsc::channel::<Option<crate::time::Instant>>();
        let spawned = std::thread::Builder::new().name("eui-frame-timer".into()).spawn(move || {
            let mut deadline: Option<crate::time::Instant> = None;
            loop {
                let told = match deadline {
                    Some(at) => {
                        let now = crate::time::Instant::now();
                        if now >= at {
                            deadline = None;
                            // The loop does the work; this only says when.
                            if proxy.send_event(Wake::Frame).is_err() {
                                return;
                            }
                            continue;
                        }
                        rx.recv_timeout(at.saturating_duration_since(now))
                    }
                    None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                };
                match told {
                    Ok(at) => deadline = at,
                    // The deadline arrived; the top of the loop sends for it.
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    // Every sender is gone: the loop is over.
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        match spawned {
            Ok(_) => Some(Self { tx, armed: None }),
            Err(e) => {
                eprintln!("eui: no thread for the frame timer ({e}); falling back to the event loop's own, which spins");
                None
            }
        }
    }

    /// Ask to be woken at `at`, or not at all. Sent only when it changes: at
    /// rest this is one message and then silence.
    fn arm(&mut self, at: Option<crate::time::Instant>) {
        if self.armed == at {
            return;
        }
        self.armed = at;
        let _ = self.tx.send(at);
    }
}

/// A window asked for and not yet opened.
struct Pending {
    /// The applications to open in it, one tab each. Empty for the shell,
    /// which opens with nothing in it and is typed into.
    launches: Vec<Launch>,
    /// Whether it gets a tab strip and an address bar.
    chrome: bool,
    /// What the person allowed on the command line.
    ///
    /// The window's, not a launch's. The shell has no launch to hang it on
    /// and still opens tabs that need it, and a chromeless window that
    /// follows a link or reloads builds a new tab from an address alone --
    /// so a grant kept only on the `Launch` is a grant that lasts exactly
    /// one page.
    allowed: u32,
}

/// The process: the event loop, and every window running in it.
pub struct App {
    proxy: Proxy,
    /// The GPU, made by the first window to open and used by every one
    /// after it. `None` until then, and on a machine with no adapter.
    shared: Option<Shared>,
    /// Windows asked for and not yet opened. `resumed` drains it; on the
    /// platforms that suspend and resume, a window already open is not
    /// opened twice.
    pending: Vec<Pending>,
    shells: std::collections::HashMap<WindowId, Shell>,
    /// `EUI_LOOP_STATS=1`: one line a second saying what the loop did.
    loop_stats: Option<LoopStats>,
    /// The next frame's deadline, kept off the event loop. See [`Timer`].
    timer: Option<Timer>,
    /// The socket other `eui` processes hand their launches to, while this
    /// process is the one holding it (`crate::instance`). `None` in an
    /// embedding host, and in the second process of a race.
    #[cfg(has_instance)]
    door: Option<crate::instance::Door>,
}

impl App {
    /// Build for the applications to open when the loop resumes: one
    /// chromeless window each.
    pub fn new(launches: Vec<Launch>, proxy: EventLoopProxy<Wake>) -> Self {
        let proxy = Arc::new(proxy);
        let timer = Timer::start(Arc::clone(&proxy));
        let pending = launches.into_iter().map(|l| Pending { allowed: l.allowed, launches: vec![l], chrome: false }).collect();
        Self {
            proxy,
            shared: None,
            pending,
            shells: std::collections::HashMap::new(),
            loop_stats: LoopStats::asked_for(),
            timer,
            #[cfg(has_instance)]
            door: None,
        }
    }

    /// Build for one window with a tab strip in it, and nothing open.
    ///
    /// `allowed` is `--allow` on the command line. It used to be thrown
    /// away here -- the shell took no grant at all -- so every tab opened
    /// by typing an address asked for capabilities that could never be
    /// given, and `fs.pick` in particular was unreachable from the shell
    /// since the day the shell landed.
    pub fn shell(allowed: u32, proxy: EventLoopProxy<Wake>) -> Self {
        let proxy = Arc::new(proxy);
        let timer = Timer::start(Arc::clone(&proxy));
        let pending = vec![Pending { launches: Vec::new(), chrome: true, allowed }];
        Self {
            proxy,
            shared: None,
            pending,
            shells: std::collections::HashMap::new(),
            loop_stats: LoopStats::asked_for(),
            timer,
            #[cfg(has_instance)]
            door: None,
        }
    }

    /// One window closed. The last one takes the process with it: a client
    /// with no window is not something a person can get back to.
    fn close(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        if let (Some(s), Some(g)) = (self.shells.remove(&id), self.shared.as_ref()) {
            s.close(&g.renderer);
        }
        if self.shells.is_empty() {
            event_loop.exit();
        }
    }

    /// Every window down, in order, on this thread — before anything in
    /// the process exits under a live GPU device.
    fn shutdown(&mut self) {
        if let Some(g) = &self.shared {
            for (_, s) in self.shells.drain() {
                s.close(&g.renderer);
            }
        }
        // Every surface is gone; the device may follow.
        self.shared = None;
    }
}

/// The two halves of opening a window that `ApplicationHandler` calls
/// into but does not define: draining what is pending, and — where the
/// GPU answers late — asking for it.
impl App {
    /// Open every window that was waiting on a GPU. Called from `resumed`
    /// on every target, and again from `Wake::Gpu` on the one where the
    /// answer arrives a turn later.
    fn open_pending(&mut self, event_loop: &ActiveEventLoop) {
        for Pending { launches, chrome, allowed } in std::mem::take(&mut self.pending) {
            match Shell::open(launches, chrome, allowed, event_loop, Arc::clone(&self.proxy), &mut self.shared) {
                Some(s) => {
                    self.shells.insert(s.window.id(), s);
                }
                // The window, the adapter or the manifest said no. With
                // nothing else running there is nothing left to do.
                None if self.shells.is_empty() => {
                    event_loop.exit();
                    return;
                }
                None => {}
            }
        }
    }

    /// Put the session the page just asked for where the last one was.
    ///
    /// The window, its canvas, the device and every pipeline stay: the page
    /// moved that canvas into the figure that asked (`eui-embed.js`), and
    /// what changes is the tab in it, closed and replaced as a reload would
    /// replace it. `announced` goes back to false so the new session tells
    /// the page when it has drawn, which is what uncovers it.
    ///
    /// A swap that arrives while the GPU is still being asked for replaces
    /// what is waiting for it rather than queueing behind it: two clicks in
    /// quick succession mean the second embed, not both.
    #[cfg(target_arch = "wasm32")]
    fn swap(&mut self, url: String, allowed: u32, event_loop: &ActiveEventLoop) {
        if self.shared.is_none() {
            self.pending = vec![Pending { launches: vec![Launch::new(url, allowed)], chrome: false, allowed }];
            return;
        }
        if self.shells.is_empty() {
            self.pending.push(Pending { launches: vec![Launch::new(url, allowed)], chrome: false, allowed });
            self.open_pending(event_loop);
            return;
        }
        let Some(shared) = self.shared.as_ref() else { return };
        for shell in self.shells.values_mut() {
            shell.allowed = allowed;
            shell.announced = false;
            // The figure the canvas was moved into is a box of its own, and
            // the page set the canvas's backing store for it before asking —
            // a change winit never hears of, because it watches the CSS box
            // and that may not have moved at all. Left alone, the surface and
            // every target sized from it stay at the last figure's size
            // while the canvas does not: WebGL draws the new session into a
            // corner of it, and WebGPU on a Mac draws nothing at all.
            if let Some(m) = page_size(&shell.window) {
                if m.width != shell.config.width || m.height != shell.config.height {
                    eprintln!("eui: the canvas moved to a {}x{} box; the surface was {}x{}", m.width, m.height, shell.config.width, shell.config.height);
                    let _ = shell.window.request_inner_size(m);
                    shell.pending_resize = Some(m);
                }
            }
            shell.go_to(url.clone(), &shared.renderer, Trail::Stay);
            shell.window.request_redraw();
        }
    }

    /// Make the page's window, then ask the browser about it.
    ///
    /// Both halves have to be here and in this order. The window is made
    /// synchronously because `create_window` is synchronous even on this
    /// backend, and it is made *first* because wgpu's WebGL2 backend builds
    /// its context out of the canvas — `request_adapter` with no surface
    /// finds WebGPU or nothing, which is a blank rectangle on every browser
    /// that has only WebGL2. The two awaits then go to the browser, and
    /// what comes back is a whole [`Shared`] with the window and surface
    /// inside it.
    #[cfg(target_arch = "wasm32")]
    fn probe_gpu(&mut self, event_loop: &ActiveEventLoop) {
        use winit::platform::web::WindowAttributesExtWebSys;

        let Some(canvas) = crate::web::canvas() else {
            eprintln!("eui: no canvas was handed over; call start() first");
            event_loop.exit();
            return;
        };
        // How big, in device pixels, asked of the page rather than assumed.
        //
        // winit takes a canvas's *backing store* as the window's size, and
        // a fresh canvas's backing store is 300x150 or, where the embed set
        // it to nothing, zero — which the surface then clamps to 1x1 and
        // the session paints one pixel nobody can see. The box the
        // stylesheet gave it is the real answer, and `devicePixelRatio` is
        // what turns that into pixels.
        //
        // Clamped at 2, deliberately. A 3x phone at this size would be
        // asking for a texture twice the area for a paragraph's
        // illustration, and WebGL2's downlevel limits cap an edge at 2048
        // besides.
        let dpr = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio()).clamp(1.0, 2.0);
        // The canvas's own box, then the box it sits in, then a desktop's
        // worth of pixels. A canvas that is still `display: none` when this
        // runs measures zero, and a window opened at zero is a surface
        // clamped to one pixel and a session nobody can see — so each
        // fallback is a *different* question rather than the same one
        // retried, and the last cannot fail.
        let (mut css_w, mut css_h) = (canvas.client_width(), canvas.client_height());
        if css_w <= 0 || css_h <= 0 {
            if let Some(parent) = canvas.parent_element() {
                css_w = parent.client_width();
                css_h = parent.client_height();
            }
        }
        if css_w <= 0 || css_h <= 0 {
            eprintln!("eui: the canvas measures nothing yet — opening at 960x640 and waiting for the page to say otherwise");
            css_w = 960;
            css_h = 640;
        }
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        let size = winit::dpi::PhysicalSize::new((f64::from(css_w) * dpr).round() as u32, (f64::from(css_h) * dpr).round() as u32);
        eprintln!("eui: canvas {css_w}x{css_h} css at {dpr}x -> {}x{} device", size.width, size.height);
        // `with_prevent_default` is what stops an arrow key or a space from
        // scrolling the page out from under a session that has focus.
        let attrs = Window::default_attributes().with_canvas(Some(canvas)).with_prevent_default(true).with_inner_size(size);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("eui: cannot take the canvas: {e}");
                event_loop.exit();
                return;
            }
        };
        // WebGPU where there is one, WebGL2 where there is not. Both, and
        // in that order, because a browser with neither should say so
        // rather than draw nothing.
        let proxy = Arc::clone(&self.proxy);
        wasm_bindgen_futures::spawn_local(async move {
            // Which backend, decided **before** the canvas is touched.
            //
            // `BROWSER_WEBGPU | GL` in one instance looks like the obvious
            // thing and is a trap. A canvas has exactly one context for its
            // lifetime: `create_surface` takes a `webgpu` one wherever
            // WebGPU is compiled in, and from that moment
            // `getContext("webgl2")` on the same canvas returns null for
            // ever. So a browser that *exposes* `navigator.gpu` but hands
            // out no adapter loses WebGL2 as well, and a machine that could
            // have drawn draws nothing. Brave does this with its
            // fingerprinting defences on, and so does a Chrome with the
            // flag off — this was found on the first one.
            //
            // WebGPU can be asked without a surface, though, and asking
            // touches no canvas. So it is asked first about nothing: if it
            // answers, this instance keeps the canvas; if it does not, it
            // never held one and a GL instance gets it instead.
            let webgpu = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::BROWSER_WEBGPU, ..wgpu::InstanceDescriptor::new_without_display_handle() });
            let has_webgpu = webgpu
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                })
                .await
                .is_ok();
            let instance = if has_webgpu {
                webgpu
            } else {
                drop(webgpu);
                eprintln!("eui: no WebGPU adapter here; drawing through WebGL2");
                wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::GL, ..wgpu::InstanceDescriptor::new_without_display_handle() })
            };
            let surface = match instance.create_surface(Arc::clone(&window)) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("eui: cannot create a surface: {e}");
                    return;
                }
            };
            // Asked again, and this time about the surface: wgpu's WebGL2
            // backend builds its context out of the canvas, so an adapter
            // for that backend does not exist until there is one to ask
            // about.
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                })
                .await;
            let Ok(adapter) = adapter else {
                eprintln!("eui: this browser would not give the page a GPU — WebGPU and WebGL2 both said no");
                return;
            };
            let renderer = match eui_render::Renderer::with_adapter_async(&adapter, false).await {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("eui: {e}");
                    return;
                }
            };
            let shared = Shared { instance, adapter, renderer, made: Some((window, surface)) };
            // If this fails the loop is already gone, and so is the page.
            let _ = proxy.send_event(Wake::Gpu(Box::new(Gpu(shared))));
        });
    }
}
/// The page's window as the page has laid it out right now: the canvas's CSS
/// box times `devicePixelRatio`, clamped at 2 as `probe_gpu` clamps it, or
/// `None` while the canvas measures nothing.
///
/// Asked rather than taken from winit, because winit's idea of the size is
/// the canvas's *backing store*, and the page sets that itself — before the
/// window exists, and again each time it moves the canvas into another
/// figure — without winit hearing of either.
#[cfg(target_arch = "wasm32")]
fn page_size(window: &Window) -> Option<winit::dpi::PhysicalSize<u32>> {
    use winit::platform::web::WindowExtWebSys;
    let canvas = window.canvas()?;
    let (w, h) = (canvas.client_width(), canvas.client_height());
    if w <= 1 || h <= 1 {
        return None;
    }
    let dpr = web_sys::window().map_or(1.0, |win| win.device_pixel_ratio()).clamp(1.0, 2.0);
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    Some(winit::dpi::PhysicalSize::new((f64::from(w) * dpr).round() as u32, (f64::from(h) * dpr).round() as u32))
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::Wait);
        // Android calls this again every time the application comes back
        // from the background, with a new native window behind each of the
        // ones already open. Their surfaces were dropped on the way out and
        // are made again here, before any window that was still pending.
        if let Some(shared) = self.shared.as_ref() {
            for s in self.shells.values_mut() {
                s.resume(shared);
            }
        }
        // A page asks for its GPU before it can open anything, and the
        // asking takes a turn of the browser's loop. `pending` is left
        // exactly as it is; `Wake::Gpu` arrives and drains it.
        #[cfg(target_arch = "wasm32")]
        if self.shared.is_none() {
            self.probe_gpu(event_loop);
            return;
        }
        self.open_pending(event_loop);
    }

    /// The platform is taking the native windows away. On a desktop this
    /// never fires; on Android it fires whenever the application leaves the
    /// foreground, and a surface still held at that point is a crash on the
    /// way back.
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        let Some(shared) = self.shared.as_ref() else { return };
        for s in self.shells.values_mut() {
            s.suspend(&shared.renderer);
        }
    }

    /// The loop is ending, which on a page is the only moment there is.
    ///
    /// Native builds do this after `run_app` returns, on the thread that
    /// holds the device (see `run_loop`). `spawn_app` never returns, so
    /// this is where the same work goes — reached whenever something calls
    /// `event_loop.exit()`, which the GPU probe does when a browser gives
    /// the page no adapter. A page closed by the person navigating away
    /// does not come through here at all, and nothing can be done about
    /// that: the browser reclaims the device either way.
    #[cfg(target_arch = "wasm32")]
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.shutdown();
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Wake) {
        if let Some(stats) = &mut self.loop_stats {
            let which = match event {
                Wake::Transport => 0,
                Wake::Audio => 1,
                Wake::Files => 2,
                Wake::Theme => 3,
                #[cfg(has_a11y)]
                Wake::Access(_) => 4,
                Wake::Frame => 5,
                #[cfg(target_os = "linux")]
                Wake::Drop => 6,
                #[cfg(target_arch = "wasm32")]
                Wake::Gpu(_) => 7,
                #[cfg(target_arch = "wasm32")]
                Wake::Swap(..) => 11,
                #[cfg(has_instance)]
                Wake::Open(_) => 8,
                #[cfg(not(no_subprocess))]
                Wake::Raise(_) => 9,
                #[cfg(has_launchers)]
                Wake::Installed => 10,
                Wake::Exit => usize::MAX,
            };
            if let Some(slot) = stats.wakes.get_mut(which) {
                *slot = slot.saturating_add(1);
            }
        }
        match event {
            // The browser answered. This is `resumed` picking up where it
            // left off: the window and the surface it made to ask with are
            // inside, and what was pending has been pending since.
            #[cfg(target_arch = "wasm32")]
            Wake::Gpu(g) => {
                self.shared = Some(g.0);
                self.open_pending(event_loop);
            }
            #[cfg(target_arch = "wasm32")]
            Wake::Swap(url, allowed) => self.swap(url, allowed, event_loop),
            // Which window the transport, the audio thread or the desktop
            // meant is not in the wake, and asking each is a `try_recv` on
            // an empty channel — cheaper than carrying an id would be.
            Wake::Transport => self.shells.values_mut().for_each(Shell::pump),
            Wake::Audio => self.shells.values_mut().for_each(|s| s.tabs.iter_mut().for_each(Tab::drain_audio)),
            // A dialog answered or a chunk is ready. Both are collected in
            // `about_to_wait`, which runs after this and after every other
            // event the loop had waiting — so the wake is nearly the whole
            // message, and the flag is the rest of it: without it that pass
            // would look like every other idle one and skip the collection.
            Wake::Files => self.shells.values_mut().for_each(|s| s.files_dirty = true),
            // The deadline arrived. Everything it was for — ticking the
            // driver, asking for the frame — is `about_to_wait`'s, and that
            // runs after this and after every other event the loop had
            // waiting. The wake is the whole message.
            Wake::Frame => {}
            Wake::Theme => self.shells.values_mut().for_each(Shell::theme_wake),
            // The launcher changed under us. Which window asked is not in
            // the wake and does not need to be: every address row shows
            // whether *its* application is installed, and they are all
            // looking at the same record.
            #[cfg(has_launchers)]
            Wake::Installed => self.shells.values_mut().for_each(Shell::installed_wake),
            // Which window the file was over is not in the wake either;
            // the same `try_recv` on an empty channel answers it.
            #[cfg(target_os = "linux")]
            Wake::Drop => self.shells.values_mut().for_each(Shell::drain_drops),
            Wake::Exit => event_loop.exit(),
            // Somebody clicked a notification (02 §5.2). The window that
            // raised it comes forward, and that is all that happens: the
            // server is not told, the tab is not changed, and a compositor
            // that refuses to move focus without a token of its own has
            // refused nothing the session can see.
            #[cfg(not(no_subprocess))]
            Wake::Raise(id) => {
                if let Some(s) = self.shells.get(&id) {
                    s.window.set_minimized(false);
                    s.window.focus_window();
                }
            }
            // A launch from another process. It opens a window here, with
            // its own tab and its own confined worker -- everything that
            // was separate about it stays separate; what it does not do is
            // ask this machine for a second adapter, device and pipeline
            // set (`crate::instance`).
            #[cfg(has_instance)]
            Wake::Open(open) => {
                let Opening { launches, chrome, allowed } = *open;
                self.pending.push(Pending { launches, chrome, allowed });
                self.open_pending(event_loop);
            }
            #[cfg(has_a11y)]
            Wake::Access(e) => {
                if let Some(s) = self.shells.get_mut(&e.window_id) {
                    // An assistive technology's action is an activation like
                    // any other, and may ask for a dialog.
                    s.files_dirty = true;
                    s.access_event(e);
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(stats) = &mut self.loop_stats {
            let which = match event {
                WindowEvent::RedrawRequested => 0,
                WindowEvent::CursorMoved { .. } => 1,
                WindowEvent::Occluded(_) => 2,
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => 3,
                WindowEvent::Focused(_) => 4,
                _ => 5,
            };
            if let Some(slot) = stats.wevents.get_mut(which) {
                *slot = slot.saturating_add(1);
            }
        }
        let Some(shared) = self.shared.as_mut() else { return };
        let Some(shell) = self.shells.get_mut(&id) else { return };
        if !shell.event(&mut shared.renderer, event) {
            self.close(event_loop, id);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = crate::time::Instant::now();
        let body = self.loop_stats.is_some().then(crate::time::Instant::now);
        if let Some(stats) = &mut self.loop_stats {
            stats.passes = stats.passes.saturating_add(1);
            let elapsed = now.saturating_duration_since(stats.since);
            if elapsed >= std::time::Duration::from_secs(1) {
                let frames: u64 = self.shells.values().map(|s| s.frames).sum();
                let woken: String = WAKE_NAMES.iter().zip(stats.wakes.iter()).filter(|(_, n)| **n > 0).map(|(name, n)| format!(", {n} {name}")).collect();
                let events: String = WEVENT_NAMES.iter().zip(stats.wevents.iter()).filter(|(_, n)| **n > 0).map(|(name, n)| format!(" {n} {name}")).collect();
                let shortest = if stats.shortest_us == u64::MAX { "-".to_owned() } else { format!("{}us", stats.shortest_us) };
                eprintln!(
                    "eui loop: {} passes, {} frames in {:.2}s{}; parked {} on Wait / {} on WaitUntil, soonest {} from {}, retry won {}; window events:{}; mean sleep asked {}us; {:.1} ms of the second spent in about_to_wait",
                    stats.passes,
                    frames.saturating_sub(stats.frames_at),
                    elapsed.as_secs_f32(),
                    woken,
                    stats.waits,
                    stats.untils,
                    shortest,
                    stats.shortest_from,
                    stats.retry_won,
                    if events.is_empty() { " none".to_owned() } else { events },
                    stats.total_us.checked_div(stats.untils).unwrap_or(0),
                    stats.body_us as f64 / 1000.0
                );
                *stats = LoopStats {
                    since: now,
                    passes: 0,
                    frames_at: frames,
                    wakes: [0; 7],
                    waits: 0,
                    untils: 0,
                    shortest_us: u64::MAX,
                    shortest_from: "-",
                    retry_won: 0,
                    wevents: [0; 6],
                    body_us: 0,
                    total_us: 0,
                };
            }
        }
        // Dialogs the last events asked for, and the bytes they moved.
        for s in self.shells.values_mut() {
            // The last move of this pass over the events, now that there
            // are no more of them behind it.
            s.flush_move();
            s.serve_files();
            // What the person's MIDI instruments played, if a tab hears them.
            #[cfg(has_midi_in)]
            s.serve_midi();
            // Where a file being dragged has got to. Nothing at all
            // unless one is over that window right now.
            s.serve_hover();
            // Where the keyboard belongs may have changed for a reason the
            // transport never heard about — a tap into the address bar, a
            // local handler moving focus. On a phone that is the difference
            // between a keyboard and none.
            s.settle_ime();
            s.settle_covered();
        }
        // A socket that is due to be tried again.
        let retry = self.shells.values_mut().filter_map(|s| s.serve_links(now)).min();
        // The earliest instant any window asked for. One that wants to
        // sleep does not hold the others back, and one that wants a frame
        // does not let them park.
        let due = self.shells.values_mut().filter_map(|s| s.park(now)).min();
        let from = match (due, retry) {
            (Some(a), Some(b)) if b < a => "retry",
            (_, Some(_)) if due.is_none() => "retry",
            _ => "frame",
        };
        let due = match (due, retry) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if let Some(stats) = &mut self.loop_stats {
            if let Some(at) = due {
                let us = u64::try_from(at.saturating_duration_since(now).as_micros()).unwrap_or(u64::MAX);
                if us < stats.shortest_us {
                    stats.shortest_us = us;
                    stats.shortest_from = from;
                }
                stats.total_us = stats.total_us.saturating_add(us);
                if from == "retry" {
                    stats.retry_won = stats.retry_won.saturating_add(1);
                }
            }
        }
        // The deadline goes to the thread that keeps it (see `Timer`); what
        // the loop parks on is `idle_flow`.
        let flow = match &mut self.timer {
            Some(timer) => {
                timer.arm(due);
                idle_flow(now)
            }
            // No thread to keep it: the old behaviour, which at least
            // animates, rather than a window that freezes.
            None => idle_or_deadline(due, now),
        };
        if let Some(stats) = &mut self.loop_stats {
            // What the loop was actually parked on, not what it had due.
            // A counter that reports the question rather than the answer is
            // how two builds come to look identical when they are not —
            // which cost a round trip to a Mac and back. Read from `flow`
            // itself for the same reason: derived a second time from `due`,
            // it went on reporting `Wait` for a loop the timer thread had
            // already taken the deadline off.
            match flow {
                ControlFlow::Wait => stats.waits = stats.waits.saturating_add(1),
                _ => stats.untils = stats.untils.saturating_add(1),
            }
        }
        event_loop.set_control_flow(flow);
        if let (Some(stats), Some(body)) = (&mut self.loop_stats, body) {
            stats.body_us = stats.body_us.saturating_add(u64::try_from(body.elapsed().as_micros()).unwrap_or(0));
        }
    }
}

/// The control flow for a window with no timer thread of its own: the
/// deadline where there is one, and [`idle_flow`] where there is not.
fn idle_or_deadline(due: Option<crate::time::Instant>, now: crate::time::Instant) -> ControlFlow {
    match due {
        Some(at) => ControlFlow::WaitUntil(at),
        None => idle_flow(now),
    }
}

/// How to park the loop with nothing due.
///
/// `Wait`, and on Linux that is the one that sleeps: `WaitUntil` never does,
/// at any distance — measured, a deadline a whole second out spun the loop
/// 125 000 times a second while `Wait` went silent on the instant. That is
/// why a deadline is kept on a thread of ours at all (see [`Timer`]).
///
/// **On Apple neither control flow sleeps, and winit's waker is not why.**
/// That waker is a `CFRunLoopTimer` with a hundred-nanosecond repeating
/// interval; `Wait` parks it at `f64::MAX` behind a guard that fires once,
/// and `WaitUntil` re-arms it at a fresh date on every pass. If the timer
/// were what kept the loop awake, those two could not behave alike. They do.
/// Measured on an idle shell with no session, the accessibility adapter off
/// and the input method quiet — so with every confound of `ab564e0`'s week
/// removed:
///
/// ```text
/// Wait         250 000 passes a second, 2.0 us of each in this function
/// WaitUntil    283 000 passes a second, 1.0 us of each in this function
/// ```
///
/// Both spin, and the faster of the two is the one whose body got cheaper —
/// which says the loop is running flat out rather than being woken at some
/// outside rate, because an outside rate would not care what our body costs.
/// So the run loop's wait returns immediately, every time: something is
/// always due or always readable, and it is neither a window event nor a
/// wake from any of our threads, because the counter sees none of either.
///
/// `WaitUntil` was tried here (`bb8dd5f`) on the theory that winit's
/// once-only `stop()` left that repeating timer loose. The numbers above are
/// what came back, and the theory is withdrawn rather than left in the tree
/// asserting itself; CoreFoundation clamps an absurd fire date rather than
/// overflowing on it, which is very likely why the guard was never fatal.
/// What is left is a negative result worth having: after `7cfec14` the waker
/// is exonerated on evidence, not on argument, and the next reading has to
/// come from a profile of the spinning thread.
fn idle_flow(_now: crate::time::Instant) -> ControlFlow {
    ControlFlow::Wait
}

// Only the Wayland/X11 window attributes are threaded through this, so on
// every other platform the trait is dead and `-D warnings` says so.
#[cfg(target_os = "linux")]
trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
#[cfg(target_os = "linux")]
impl<T> Pipe for T {}

/// Whether a key press should insert the text winit reports for it.
///
/// Most named keys carry text they must not insert: Enter reports "\r",
/// Tab "\t", Backspace "\u{8}". `Space` is the exception — it is a named
/// key whose text is an ordinary character, and excluding the whole class
/// is what made it impossible to type a space into a field.
fn types_text(key: &Key) -> bool {
    match key {
        Key::Named(n) => *n == NamedKey::Space,
        _ => true,
    }
}

fn named(n: NamedKey) -> String {
    match n {
        NamedKey::Enter => "Enter",
        NamedKey::Backspace => "Backspace",
        NamedKey::Tab => "Tab",
        NamedKey::Escape => "Escape",
        NamedKey::Space => " ",
        NamedKey::ArrowLeft => "ArrowLeft",
        NamedKey::ArrowRight => "ArrowRight",
        NamedKey::ArrowUp => "ArrowUp",
        NamedKey::ArrowDown => "ArrowDown",
        NamedKey::Delete => "Delete",
        NamedKey::Home => "Home",
        NamedKey::End => "End",
        NamedKey::PageUp => "PageUp",
        NamedKey::PageDown => "PageDown",
        other => return format!("{other:?}"),
    }
    .to_owned()
}

/// Set while a window's event loop runs.
static WINDOW_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set by [`request_exit`]; the loop closes when it sees it.
static EXIT_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True while a window is up: a host with a signal handler should then
/// [`request_exit`] and let its main thread return, rather than exit the
/// process under a live GPU device.
pub fn window_is_open() -> bool {
    WINDOW_OPEN.load(std::sync::atomic::Ordering::SeqCst)
}

/// Ask the window to close and [`launch`] to return. Only an atomic store,
/// so it is safe from a signal handler; the loop notices within 100 ms.
pub fn request_exit() {
    EXIT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Run the client until the window closes.
pub fn run(url: String, allowed: u32) -> Result<(), String> {
    launch(Launch::new(url, allowed))
}

/// Open the shell: one window with a tab strip and nothing in it yet.
///
/// This is what bare `eui` does. Applications are opened by typing an
/// address, and each one that opens gets its own tab — its own confined
/// worker, connection, cookie and textures — beside the others.
///
/// `allowed` is `--allow` on the command line, and it covers every tab the
/// window opens. Bare `eui` with no `--allow` grants nothing, which is
/// what it should do and what it has always said it does; what it used to
/// do as well was ignore the flag when it was given.
pub fn shell(allowed: u32) -> Result<(), String> {
    run_loop(move |proxy| App::shell(allowed, proxy))
}

/// Open a window on the session `launch` describes and run until it closes.
/// Must be called on the main thread.
pub fn launch(launch: Launch) -> Result<(), String> {
    launch_all(vec![launch])
}

/// Open a window on each of `launches` and run until the last one closes.
/// Must be called on the main thread.
///
/// They share this process: one event loop, one GPU device, one set of
/// pipelines, one tokio runtime and one set of TLS roots. What they do not
/// share is anything an application could reach — each keeps its own
/// window, its own confined worker, its own connection and cookie, and its
/// own textures.
///
/// A session that embeds its own server (`host_loopback`) should not be
/// here: the trust it is given is its own, and a shared process would put
/// it beside sessions that do not have it.
pub fn launch_all(launches: Vec<Launch>) -> Result<(), String> {
    run_loop(move |proxy| App::new(launches, proxy))
}

/// The desktop binary's way in: run the loop, and hold the socket that lets
/// a later `eui` open its window in this process instead of building a
/// second GPU stack (`crate::instance`).
///
/// Separate from [`launch_all`] and [`shell`] because an embedding host has
/// no business taking a machine-wide socket: it is the `eui` command that
/// is launched many times over, and only it.
#[cfg(has_instance)]
pub fn joined(launches: Vec<Launch>, chrome: bool, allowed: u32) -> Result<(), String> {
    run_loop(move |proxy| {
        let mut app = if chrome { App::shell(allowed, proxy) } else { App::new(launches, proxy) };
        app.door = crate::instance::listen(Arc::clone(&app.proxy));
        app
    })
}

/// One handle on the loop, held by everything that has to wake it.
///
/// Shared rather than cloned, because on macOS `EventLoopProxy::clone` is
/// not a clone. It builds a whole new `CFRunLoopSource`, adds it to the
/// main run loop under `kCFRunLoopCommonModes`, and calls `CFRunLoopWakeUp`
/// — and its `Drop` releases the source without ever removing it from the
/// loop. So every clone woke the loop and left another source behind for
/// ever; cloning one per pass of `about_to_wait`, as `serve_links` and
/// `serve_files` did, is a loop that wakes itself a quarter of a million
/// times a second and walks a set of sources that never stops growing.
///
/// Measured on an idle window with no session: 283 000 passes a second, a
/// microsecond of each inside `CFRunLoopAddSource`, and it was the profile
/// of the spinning thread that finally named it — no counter here could,
/// because nothing was ever *sent* and so nothing was ever counted.
///
/// An `Arc` costs an atomic increment and touches no run loop at all. The
/// one place that still needs a real one is the accessibility adapter,
/// which takes a proxy by value: one source per window, made once.
type Proxy = Arc<EventLoopProxy<Wake>>;

/// The event loop this platform starts from.
#[cfg(not(target_os = "android"))]
fn build_event_loop() -> Result<EventLoop<Wake>, String> {
    EventLoop::<Wake>::with_user_event().build().map_err(|e| e.to_string())
}

/// Android's loop is built on the activity's own looper, so it has to be
/// handed the `AndroidApp` the platform gave `android_main`. Without one
/// there is no loop to build and nothing sensible to do.
#[cfg(target_os = "android")]
fn build_event_loop() -> Result<EventLoop<Wake>, String> {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    let app = crate::android::app().ok_or("the activity was never handed over: android_main must call eui_client::android::start first")?;
    let mut builder = EventLoop::<Wake>::with_user_event();
    builder.with_android_app(app);
    builder.build().map_err(|e| e.to_string())
}

/// The event loop, whatever is going to run in it. Must be called on the
/// main thread.
#[cfg(target_arch = "wasm32")]
fn run_loop(build: impl FnOnce(EventLoopProxy<Wake>) -> App) -> Result<(), String> {
    use winit::platform::web::EventLoopExtWebSys;
    let event_loop = build_event_loop()?;
    // Kept for the page's next `start`, which cannot build a loop of its own.
    crate::web::hold(event_loop.create_proxy());
    let app = build(event_loop.create_proxy());
    WINDOW_OPEN.store(true, std::sync::atomic::Ordering::SeqCst);
    EXIT_REQUESTED.store(false, std::sync::atomic::Ordering::SeqCst);
    // `spawn_app` hands `App` to the browser and returns at once, so there
    // is no "after the loop" here and `Ok(())` means *started*, not
    // finished. No `eui-exit-watch` either: a page has no threads and no
    // signals to watch for, and `request_exit` is nobody's to call.
    //
    // And no `shutdown`. The device, the surfaces and the workers go when
    // the page goes, which is the only moment a browser offers and is not
    // one this is called back on. `run_app` exists on this backend too and
    // reaches its `!` return by throwing a JavaScript exception up through
    // the whole Rust stack; that is not a thing to do to a documentation
    // page.
    event_loop.spawn_app(app);
    Ok(())
}

/// The event loop, whatever is going to run in it. Must be called on the
/// main thread.
#[cfg(not(target_arch = "wasm32"))]
fn run_loop(build: impl FnOnce(EventLoopProxy<Wake>) -> App) -> Result<(), String> {
    let event_loop = build_event_loop()?;
    // Two asked of the loop rather than one cloned: on macOS a clone is a
    // run-loop source that is never taken back out (see `Proxy`), and
    // `create_proxy` is the same cost said plainly.
    let mut app = build(event_loop.create_proxy());
    let proxy = event_loop.create_proxy();
    // A signal handler can only store a flag; this thread turns the flag
    // into a wake, and stops when the loop is gone.
    WINDOW_OPEN.store(true, std::sync::atomic::Ordering::SeqCst);
    EXIT_REQUESTED.store(false, std::sync::atomic::Ordering::SeqCst);
    std::thread::Builder::new()
        .name("eui-exit-watch".into())
        .spawn(move || {
            while WINDOW_OPEN.load(std::sync::atomic::Ordering::SeqCst) {
                if EXIT_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = proxy.send_event(Wake::Exit);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })
        .ok();
    let result = event_loop.run_app(&mut app).map_err(|e| e.to_string());
    WINDOW_OPEN.store(false, std::sync::atomic::Ordering::SeqCst);
    // The workers and the GPU go here, on this thread, before anyone exits.
    app.shutdown();
    drop(app);
    result
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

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
