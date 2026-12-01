//! Window shell: chrome, tabs, events, resizing, and rendering.

use super::*;

/// What opening an address does to the tab's trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trail {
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
pub(super) struct Shell {
    /// The Wayland data device, watched on its own thread, or `None`
    /// everywhere winit reports a drop by itself — X11, Windows, macOS,
    /// the phones — and on a compositor with no data device to watch.
    ///
    /// Declared before `window` so the drop glue stops the thread before
    /// the surface it holds a pointer to can go. `close` does it by name
    /// as well, because `close` does not use the drop glue.
    #[cfg(target_os = "linux")]
    pub(super) dnd: Option<crate::wayland::Drops>,
    /// The compositor's keymap and a keyboard state this window moves from
    /// the keys it sees — what a key is *named* from, on Wayland, rather
    /// than winit's `text`. `None` everywhere else, and on a compositor
    /// whose keymap could not be read; then `text` is what it was.
    /// Declared before `window` for the same reason `dnd` is: it holds
    /// objects on the window's connection.
    #[cfg(target_os = "linux")]
    pub(super) keys: Option<eui_wayland::Keys>,
    pub(super) window: Arc<Window>,
    /// `None` between a suspend and the resume that follows it. Android
    /// destroys the native window when the application goes to the
    /// background and hands back a new one when it returns, so the surface
    /// is the window's, not the shell's, and it is made again each time.
    /// On a desktop it is `Some` from `open` until the window closes.
    pub(super) surface: Option<wgpu::Surface<'static>>,
    pub(super) config: wgpu::SurfaceConfiguration,
    /// Whether the platform's positioning is running, so it is started and
    /// stopped on the edge rather than told again every frame.
    pub(super) locating: bool,
    /// The person's MIDI instruments, open while the active tab wants them
    /// (06 §1.4) and dropped — every port closed — when it stops.
    #[cfg(has_midi_in)]
    pub(super) midi: Option<crate::midi_in::MidiIn>,
    /// The tab strip and address bar, and the textures they draw into.
    /// `None` for a window opened on a URL: `eui <url>` is one application
    /// in one chromeless window, which is what an embedding host gets.
    pub(super) chrome: Option<(crate::chrome::Chrome, eui_render::SessionTextures)>,
    /// The device went away and every session has been told. Kept so the
    /// reason is reported once rather than on every frame that follows it.
    pub(super) gpu_gone: bool,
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
    pub(super) allowed: u32,
    /// The applications, in strip order.
    pub(super) tabs: Vec<Tab>,
    /// Which of them is shown and takes the input.
    pub(super) active: usize,
    pub(super) modifiers: u32,
    /// The modifier keys seen pressed and not yet released, as the same
    /// bits. Kept apart from `modifiers` because the two disagree: on
    /// Wayland under Hyprland, `ModifiersChanged` came in *between* the
    /// arrows of a held `Alt` saying 0, 4, 0, 4 — the trace showed one
    /// `Alt` press, twenty arrows, one `Alt` release, and half the arrows
    /// without the bit. A key that was pressed and not released is held,
    /// whatever the compositor says in the meantime, and these bits are
    /// OR-ed into every reading. Cleared when the window loses focus,
    /// since the release then goes to somebody else.
    pub(super) held: u32,
    /// Which physical key set each bit of `held`. A key is released under
    /// the name the keymap gives it *then*, which need not be the one it
    /// was pressed under: with `shift:both_capslock_cancel` a Shift goes
    /// down as `Shift` and comes up as `CapsLock`, and a bit cleared by
    /// name stayed held for every key after — a Shift nobody was pressing.
    pub(super) held_by: Vec<(winit::keyboard::PhysicalKey, u32)>,
    /// A size the compositor asked for and this window has not drawn yet.
    /// Only the last one matters: see the `Resized` arm.
    pub(super) pending_resize: Option<winit::dpi::PhysicalSize<u32>>,
    /// Where the pointer last was, in the window's own logical pixels.
    pub(super) pointer_at: Option<(f32, f32)>,
    /// A file is over this window and has not been let go or taken away.
    ///
    /// Only ever set by winit's `HoveredFile`, so it stays false on
    /// Wayland — where `eui-wayland` is told where the file is, and needs
    /// no polling at all.
    pub(super) hovering: bool,
    /// Where the poll last found the pointer while `hovering`, so a hand
    /// holding still costs one cursor query a tick rather than a hit
    /// test, a worker round trip and a frame.
    pub(super) hover_at: Option<(f32, f32)>,
    /// Whether that was over the application rather than the chrome. Kept
    /// rather than recomputed so a button pressed in one and released in
    /// the other does not arrive as half a click in each.
    pub(super) pointer_in_app: bool,
    /// The latest pointer move over the page not yet handed to the tab, in
    /// page coordinates. Moves arrive at the mouse's rate — 125 to 1000 a
    /// second — and each one handed on was a synchronous round trip over
    /// the worker pipe with the window thread blocked on it: 5 228 of them
    /// in three seconds, measured. Only the last one before anything else
    /// happens can matter, so the rest are dropped here and that one goes
    /// when any other event does, or when the loop is about to wait.
    pub(super) pending_move: Option<(f32, f32)>,
    pub(super) proxy: Proxy,
    #[cfg(has_a11y)]
    pub(super) access: Option<accesskit_winit::Adapter>,
    /// The tab (by [`Tab::id`]) whose tree the adapter was last handed, the
    /// driver's accessibility serial it was built at, and its focus: a frame
    /// that leaves all three as they were hands the adapter nothing new.
    #[cfg(has_a11y)]
    pub(super) access_seen: Option<(u64, u64, u64)>,
    #[cfg(has_clipboard)]
    pub(super) clip: Option<arboard::Clipboard>,
    /// The pointer shape last handed to the window.
    pub(super) cursor: eui_proto::Cursor,
    /// Where the input method was last pointed, or `None` if the window was
    /// last told no method is welcome.
    ///
    /// The window's, not the active tab's: the platform keeps one input
    /// method state per window, and the chrome's address bar has no tab at
    /// all. Kept on a tab, the shell — which has no tabs — could never
    /// record what it had said, so every pass of the loop said it again.
    pub(super) ime_area: Option<[f32; 4]>,
    /// How much of the window's bottom the platform's soft keyboard is
    /// over, last time it was asked. The window's, for the same reason as
    /// `ime_area`: there is one keyboard, and it is the window's.
    pub(super) covered: f32,
    /// The desktop theme watcher, alive as long as the window.
    #[cfg_attr(not(has_desktop_theme), allow(dead_code))]
    pub(super) theme_watch: Option<Box<dyn std::any::Any + Send>>,
    /// The palette the chrome was last put in, or `None` while it has not
    /// been told one.
    ///
    /// The window's, not a tab's: the chrome is drawn once, whatever is
    /// open below it, so what it was last told is a property of the window.
    pub(super) chrome_mode: Option<eui_proto::ThemeMode>,
    /// The palette the *platform* says it is in, as last heard.
    ///
    /// Kept apart from `chrome_mode`, which follows whatever the visible
    /// application ended up in and is overwritten every pass. This one is
    /// what the machine said, and it is what a tab opened later is built
    /// in: a driver made in the wrong palette sends a `Hello` saying so,
    /// and the server renders a light page before anything can correct it.
    pub(super) platform_mode: Option<eui_proto::ThemeMode>,
    /// The desktop palette last applied.
    #[cfg(has_desktop_theme)]
    pub(super) desktop_theme: Option<crate::desktop_theme::DesktopTheme>,
    /// A theme wake is queued and not yet handled.
    pub(super) theme_pending: Arc<std::sync::atomic::AtomicBool>,
    /// When this window started, so the renderer can be handed a monotonic
    /// clock in seconds.
    pub(super) epoch: crate::time::Instant,
    /// Something happened that could have left a dialog to open or bytes to
    /// move, so the next pass of the loop asks the driver about files.
    ///
    /// `about_to_wait` runs on every pass, and on a platform where the loop
    /// wakes for reasons of its own that is a great many; two locks a tab a
    /// pass to be told "nothing" is a cost an idle window must not carry.
    /// What can produce work is short and known: an input, a frame, a
    /// dialog thread's answer, and a transfer already in flight.
    pub(super) files_dirty: bool,
    /// Frames drawn since the window opened. Only ever read by
    /// [`LoopStats`], and only when it is asked for.
    pub(super) frames: u64,
    /// Whether the page has been told this window drew an application.
    /// Once per window: an embed reveals its canvas on it and has nothing to
    /// do with a second.
    #[cfg(target_arch = "wasm32")]
    pub(super) announced: bool,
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
pub(super) fn refusal(why: &str) -> String {
    let cert = why.contains("certificate") || why.contains("UnknownIssuer") || why.contains("CaUsedAsEndEntity");
    if cert {
        format!("{why}\n\nThe certificate is signed by an authority this client does not know. EUI_CA_FILE=<pem> adds one — a mkcert root is at `$(mkcert -CAROOT)/rootCA.pem`. A phone has no platform trust store to read, so it must be named.")
    } else {
        why.to_owned()
    }
}

/// The window's own icon: the 64 px raster of `assets/icon/eui.svg`, which
/// `scripts/make-icons.py` writes beside it. X11 puts it in the title bar
/// and the task switcher and Windows in the taskbar; Wayland has no such
/// call and matches a `.desktop` file by app id instead (`deploy/eui.desktop`),
/// and macOS reads the bundle's `.icns`. Three kilobytes, decoded once.
/// Which palette the machine is in, before a driver exists to ask.
///
/// winit answers this on macOS, on Windows and in a page, and on no other
/// platform: its Wayland answer is the decoration theme *this* process
/// asked for — `None` until it asks — and its X11, Android and iOS ones
/// are flatly `None`. So the desktop is asked first where there is one to
/// ask, and the window only where winit has a real answer.
pub(super) fn platform_mode(window: &Window) -> Option<eui_proto::ThemeMode> {
    #[cfg(has_desktop_theme)]
    if let Some(m) = crate::desktop_theme::os_mode() {
        return Some(m);
    }
    window.theme().map(|t| match t {
        winit::window::Theme::Dark => eui_proto::ThemeMode::Dark,
        winit::window::Theme::Light => eui_proto::ThemeMode::Light,
    })
}

pub(super) fn window_icon() -> Option<winit::window::Icon> {
    let image = crate::assets::decode_png(include_bytes!("../../../../assets/icon/png/eui-64.png")).ok()?;
    winit::window::Icon::from_rgba(image.rgba, image.width, image.height).ok()
}

impl Shell {
    /// Open a window, and the applications named in `launches`.
    ///
    /// With `chrome`, the window gets a tab strip and can be given more
    /// applications later; without it, it is the one chromeless window
    /// `eui <url>` and an embedding host have always had.
    ///
    /// `allowed` is what the person granted on the command line, kept for
    /// every tab this window will open rather than only the first.
    pub(super) fn open(launches: Vec<Launch>, chrome: bool, allowed: u32, event_loop: &ActiveEventLoop, proxy: Proxy, shared: &mut Option<Shared>) -> Option<Self> {
        // The version and the build are in the title because a window
        // cannot otherwise be told from one built an hour earlier, and a
        // demo downloaded from the wrong run looks exactly like the right one.
        let title = format!("{} — eui {} ({})", launches.first().map_or("EUI", |l| l.title.as_str()), env!("CARGO_PKG_VERSION"), crate::BUILD);
        // Born hidden, shown once the renderer exists. Two reasons: the
        // AccessKit adapter must exist before the window is first shown, and
        // macOS enforces that with a panic where AT-SPI merely tolerates it;
        // and a window shown before its first frame is a flash of nothing.
        let attrs = Window::default_attributes().with_title(title).with_visible(false);
        // A desktop window opens at a readable size and is moved from
        // there. A phone has exactly one window, already the size of the
        // screen, and asking for 960x640 there is either ignored or —
        // worse — honoured.
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let attrs = attrs.with_inner_size(winit::dpi::LogicalSize::new(960.0, 640.0));
        let attrs = match window_icon() {
            Some(icon) => attrs.with_window_icon(Some(icon)),
            None => attrs,
        };
        // The Wayland app id, so a compositor can match rules and a taskbar
        // an icon; on X11 the same two strings are the WM_CLASS.
        #[cfg(target_os = "linux")]
        let attrs = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            WindowAttributesExtWayland::with_name(attrs, "eui", "eui").pipe(|a| WindowAttributesExtX11::with_name(a, "eui", "eui"))
        };
        // None of what was just built means anything to a canvas: it has
        // no title bar to put a build number in, no icon, no app id for a
        // taskbar, and a size the page's stylesheet decides. It is built
        // anyway rather than threaded behind another `cfg`, because the
        // chain above is four platforms deep already and a fifth arm in
        // each is a worse trade than one discard with a reason.
        #[cfg(target_arch = "wasm32")]
        let _ = (&event_loop, attrs);

        // A page's window was made before the renderer was, because the
        // adapter had to be asked about its surface (see `Shared::made`).
        // So it is taken, not made — and there is exactly one of it: a
        // second window in a tab is a window the page never gave us.
        #[cfg(target_arch = "wasm32")]
        let (window, premade) = match shared.as_mut().and_then(|g| g.made.take()) {
            Some(pair) => pair,
            None => {
                eprintln!("eui: a page has one canvas, and it is already in use");
                return None;
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("eui: cannot create a window: {e}");
                return None;
            }
        };

        // Assistive technologies register before the window shows; the tree
        // itself is built only if one asks.
        //
        // `EUI_A11Y=0` leaves the adapter out of this window, the way
        // `EUI_SANDBOX=0` leaves out the worker. Building without the
        // feature does the same thing permanently; this is for finding out
        // whether the platform's accessibility is behind a cost, on a
        // binary somebody already has, without asking them to build one.
        #[cfg(has_a11y)]
        let access = (!std::env::var("EUI_A11Y").is_ok_and(|v| v == "0")).then(|| accesskit_winit::Adapter::with_event_loop_proxy(event_loop, &window, EventLoopProxy::clone(&proxy)));

        // Vulkan, Metal or DX12 — never GL on a desktop: on Linux a GL
        // instance loads Mesa's gallium and its LLVM (34 MB of the window's
        // 64 MB PSS, measured), for a backend the primary ones make
        // unneeded.
        //
        // Android is the exception, and it is not a small one: there is no
        // Mesa and no LLVM to load there — GLES *is* the system driver — and
        // an emulator very often has no working Vulkan at all. Without GL in
        // the set `request_adapter` answers no adapter, and the only thing this
        // function can then do is refuse to open, which ends the event loop
        // and closes the activity. That reads as an application that does not
        // start, and the whole of its report is one line in `logcat`.
        //
        // Once per process, along with the adapter and the device: the
        // second window's surface comes from the same instance and draws
        // through the same renderer.
        let make_surface = |instance: &wgpu::Instance| match instance.create_surface(Arc::clone(&window)) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("eui: cannot create a surface: {e}");
                None
            }
        };
        #[cfg(target_arch = "wasm32")]
        let surface = {
            // Made by the probe, from the same instance now in `shared`.
            let _ = &make_surface;
            premade
        };
        #[cfg(not(target_arch = "wasm32"))]
        let surface = match shared.as_ref() {
            Some(g) => make_surface(&g.instance)?,
            None => {
                let backends = if cfg!(target_os = "android") { wgpu::Backends::PRIMARY | wgpu::Backends::GL } else { wgpu::Backends::PRIMARY };
                // The display is the instance's since wgpu 29, not each
                // surface's: given once here, from the loop that owns it.
                let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_with_display_handle(Box::new(event_loop.owned_display_handle())) });
                let surface = make_surface(&instance)?;
                // The adapter is chosen for the first window's surface, so
                // it is asked to be compatible with it.
                let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                }));
                let adapter = match adapter {
                    Ok(a) => a,
                    Err(e) => {
                        eprintln!("eui: no GPU adapter: {e}");
                        return None;
                    }
                };
                let renderer = match eui_render::Renderer::with_adapter(&adapter) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("eui: {e}");
                        return None;
                    }
                };
                *shared = Some(Shared { instance, adapter, renderer });
                surface
            }
        };
        let gpu_shared = shared.as_mut()?;
        // A later window is not asked about: it has to live on the adapter
        // the first one settled. On one GPU that is always true; on a
        // laptop with two it need not be, and configuring a surface the
        // adapter does not support is a validation abort inside a callback
        // that cannot unwind — so it is checked, not risked.
        if !gpu_shared.adapter.is_surface_supported(&surface) {
            eprintln!("eui: this window's surface is not supported by the adapter the first one chose; refusing to open it");
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let size = window.inner_size();
        // A page's window reports the canvas's *backing store*, and
        // `with_inner_size` only asks for one — on a slow load the ask has
        // not landed by the time this reads it, so the surface is configured
        // at 1x1 and stays there. Nothing corrects it later either: winit
        // resizes from a `ResizeObserver` on the CSS box, and the CSS box
        // never changed. The session then connects, decodes and lays out
        // perfectly into one pixel.
        //
        // So the page's own box is asked again here, and asserted rather
        // than requested. Measured against production, where the race is
        // lost reliably and is won every time locally.
        #[cfg(target_arch = "wasm32")]
        let size = {
            let asked = window.inner_size();
            match page_size(&window) {
                Some(m) if m != asked => {
                    eprintln!("eui: the window opened at {}x{} (scale {}); the canvas says {}x{} and the canvas is right", asked.width, asked.height, window.scale_factor(), m.width, m.height);
                    let _ = window.request_inner_size(m);
                    m
                }
                _ => asked,
            }
        };
        let caps = surface.get_capabilities(&gpu_shared.adapter);
        // A surface only takes a format it advertises, and configuring it with
        // any other is a validation error inside wgpu — which aborts, because
        // it happens in a callback that cannot unwind. Metal advertises BGRA
        // and the float formats and no RGBA8 at all, so the off-screen
        // `FORMAT` is a request the Mac cannot serve.
        //
        // The shader writes linear values and leaves the conversion to the
        // target, so the choice has to stay sRGB; only the channel order gives.
        let format = if caps.formats.contains(&eui_render::FORMAT) {
            eui_render::FORMAT
        } else if let Some(srgb) = caps.formats.iter().copied().find(wgpu::TextureFormat::is_srgb) {
            srgb
        } else {
            // No sRGB *surface* format. This is the normal case for a WebGPU
            // canvas, which is `bgra8unorm` and nothing else — so it is what
            // a browser on a Mac gets, while the same page on a machine with
            // no WebGPU falls back to WebGL2, is handed an sRGB surface, and
            // looks right. That is the whole of "too black, but only in the
            // browser, and only on the Mac".
            //
            // Writing linear values into a target that does not encode them
            // darkens everything and crushes the bottom of the scale: 0.0137
            // is meant to leave as #1f1f1f and leaves as #040404 instead, so
            // `surface.base` and the card on top of it become the same
            // black. (The note that used to be here said the colours would
            // look *light*. It had the direction backwards, which is its own
            // small lesson about untested diagnostics.)
            //
            // A view format fixes it without touching the shader: the
            // surface stays `bgra8unorm`, the *view* is its sRGB sibling,
            // and the hardware encodes on write exactly as it would for an
            // sRGB surface. Both WebGPU and Metal allow that pairing.
            let first = caps.formats.first().copied().unwrap_or(eui_render::FORMAT);
            let srgb = first.add_srgb_suffix();
            if srgb == first {
                eprintln!("eui: no sRGB surface format and none to view {first:?} as — the dark end will crush");
            }
            first
        };
        // Empty when `format` is already sRGB: asking to view an sRGB format
        // as itself is a validation error, not a no-op.
        let view_formats = if format.is_srgb() { Vec::new() } else { vec![format.add_srgb_suffix()] };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats,
            desired_maximum_frame_latency: 2,
            // sRGB, as before wgpu had a choice: the palette is written in
            // it, and a wider space is a decision about colour, not about
            // the upgrade.
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(gpu_shared.renderer.device(), &config);
        let scale = window.scale_factor() as f32;

        let textures = gpu_shared.renderer.session();
        let (logical_w, logical_h) = (size.width as f32 / scale, size.height as f32 / scale);

        // Which of the two palettes this machine is in — asked here, where
        // the window exists and no driver does yet.
        //
        // It used to be asked after the tabs were open, and a driver is
        // born light: the first `Hello` said light whatever the desktop
        // was, and the correction that followed only ever reached the tab
        // that was active at the time. Every tab opened afterwards — a
        // typed address, a link, a reload, anything through `go_to` — got
        // a fresh driver in the light and nothing to tell it otherwise.
        //
        // Linux hid that too. There the Omarchy palette is handed to each
        // new tab by `theme_one`, and it carries a mode with it, so the
        // one desktop this was developed on corrected itself. macOS and
        // Windows have no such palette: the shell came up dark, the person
        // opened an application, and it was light from then on.
        let mode = platform_mode(&window);
        match mode {
            Some(m) => eprintln!("eui: the platform is in the {}", if m == eui_proto::ThemeMode::Dark { "dark" } else { "light" }),
            None => eprintln!("eui: the platform does not say which palette it is in; light unless an application asks for another"),
        }

        let mut chrome = chrome.then(|| {
            let mut c = crate::chrome::Chrome::new(logical_w, logical_h, scale);
            if let Some(m) = mode {
                c.set_mode(m);
            }
            c.set_recents(crate::recent::load());
            (c, textures)
        });

        let mut shell = Self {
            #[cfg(target_os = "linux")]
            dnd: None,
            #[cfg(target_os = "linux")]
            keys: None,
            window,
            surface: Some(surface),
            config,
            gpu_gone: false,
            allowed,
            tabs: Vec::new(),
            active: 0,
            modifiers: 0,
            held: 0,
            held_by: Vec::new(),
            pending_resize: None,
            pointer_at: None,
            hovering: false,
            hover_at: None,
            pointer_in_app: false,
            pending_move: None,
            proxy,
            #[cfg(has_a11y)]
            access,
            #[cfg(has_a11y)]
            access_seen: None,
            #[cfg(has_clipboard)]
            clip: None,
            cursor: eui_proto::Cursor::Default,
            ime_area: None,
            covered: 0.0,
            chrome_mode: mode,
            platform_mode: mode,
            locating: false,
            #[cfg(has_midi_in)]
            midi: None,
            theme_watch: None,
            #[cfg(has_desktop_theme)]
            desktop_theme: None,
            theme_pending: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            epoch: crate::time::Instant::now(),
            frames: 0,
            #[cfg(target_arch = "wasm32")]
            announced: false,
            files_dirty: true,
            chrome: chrome.take(),
        };

        let renderer = &gpu_shared.renderer;
        let (w, h) = shell.content_size();
        for l in launches {
            let tab = Tab::open(l, Arc::clone(&shell.proxy), renderer, w, h, scale, mode);
            shell.tabs.push(tab);
        }
        shell.rebuild_chrome();

        // The desktop's own colours, before the first frame; and again
        // whenever the desktop changes them.
        //
        // After the tabs, not before: `follow_desktop_theme` hands the
        // palette to the applications that are open, and it remembers what
        // it last read, so running it against an empty window read the
        // theme, told nobody, and made every later call a no-op. The
        // window then came up in the default palette and stayed there.
        #[cfg(has_desktop_theme)]
        if !crate::desktop_theme::disabled() {
            shell.follow_desktop_theme();
            // One wake per burst of changes: a switch touches several files
            // and the window re-reads the theme once, when it gets to it.
            let proxy = Arc::clone(&shell.proxy);
            let pending = Arc::clone(&shell.theme_pending);
            shell.theme_watch = crate::desktop_theme::watch(move || {
                if !pending.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    let _ = proxy.send_event(Wake::Theme);
                }
            });
        }

        // The one thing winit will not report on this platform: a file
        // over the window (03 §3.2). Started last, where the window
        // certainly exists and nothing after it can fail, and stopped in
        // `close`. On X11 this is `None` and winit's own path runs.
        #[cfg(target_os = "linux")]
        {
            shell.dnd = crate::wayland::watch(&shell.window, &shell.proxy);
            shell.keys = crate::wayland::keys(&shell.window);
        }

        // Everything the first frame needs is in place, and any assistive
        // technology has already registered: it is safe to be seen.
        //
        // Ask for that first frame explicitly. A window that was visible at
        // creation is told to redraw as it maps; one shown later is not, and
        // on Wayland it simply maps blank and stays blank until some
        // unrelated event happens to ask for a frame.
        shell.window.set_visible(true);
        shell.window.request_redraw();
        Some(shell)
    }

    /// Device pixels per logical pixel, as the display asks for it. The
    /// chrome is drawn at this and nothing else: a tab strip that grew with
    /// the page would be a browser whose toolbar zooms, which none do.
    pub(super) fn scale(&self) -> f32 {
        self.window.scale_factor() as f32
    }

    /// Whether what is held is the window's own modifier *and* whatever else
    /// this platform asks for — see `SHELL_NEEDS_SHIFT`.
    pub(super) fn shell_chord(&self) -> bool {
        self.modifiers & SHELL_MOD != 0 && (!SHELL_NEEDS_SHIFT || self.modifiers & 0b0001 != 0)
    }

    /// The active tab's zoom, or 1.0 when there is no tab to ask.
    pub(super) fn zoom(&self) -> f32 {
        self.tabs.get(self.active).map_or(1.0, |t| t.zoom)
    }

    /// Device pixels per logical pixel *as the application is told it*.
    ///
    /// This is the whole of the zoom. Everything downstream — the layout,
    /// the glyph raster, the paint cache key, the `Viewport` the server is
    /// sent — already turns on the scale it is handed, so a page drawn half
    /// again as large is a page told the display is half again as dense.
    pub(super) fn app_scale(&self) -> f32 {
        self.scale() * self.zoom()
    }

    /// A point in the window's logical px, as the page under the chrome
    /// sees it: the strip's height off the top, then the zoom out of both
    /// axes. The inverse of what `paint.rs` does with the same factor.
    pub(super) fn to_app(x: f32, y: f32, top: f32, zoom: f32) -> (f32, f32) {
        (x / zoom, (y - top) / zoom)
    }

    /// Where the pointer is **now**, in the window's logical pixels.
    ///
    /// Asked of the platform rather than remembered, because the one
    /// moment this is wanted is the one moment the remembered answer is
    /// wrong: no backend delivers `CursorMoved` while a drag is in flight,
    /// so `pointer_at` is from before the gesture began — usually
    /// somewhere else on the page, and `None` if the pointer had not been
    /// over the window at all since it opened. That was a file let go on
    /// the drop zone landing whereever the mouse had last rested, or being
    /// discarded without a word.
    ///
    /// Falls back to `pointer_at` where there is nobody to ask: X11, whose
    /// `XdndPosition` winit drops on the floor, and Wayland, which never
    /// reaches here.
    pub(super) fn pointer_from_platform(&self) -> Option<(f32, f32)> {
        self.platform_pointer().or(self.pointer_at)
    }

    /// The platform's own answer, with no fallback: `None` means there was
    /// nobody to ask, not that the pointer is nowhere.
    ///
    /// The distinction is what decides whether the hover poll is worth
    /// arming. On X11 the answer never comes, so polling for it would be
    /// a wake-up every 20 ms to compare a stale value with itself.
    pub(super) fn platform_pointer(&self) -> Option<(f32, f32)> {
        let scale = self.scale();
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        crate::cursor::position(&self.window).map(|(x, y)| (x / scale, y / scale))
    }

    /// The same point for something arriving over the window from outside
    /// it — a file being dragged — or `None` when it is over the chrome
    /// strip and so not the page's at all. A file let go on the address bar
    /// is not for the page.
    ///
    /// Shared by the two paths that can put a file over a window, which is
    /// why it is a function and not an expression written twice: winit's
    /// `HoveredFile`, which carries no position and has to use the last
    /// pointer, and Wayland's `wl_data_device.enter`, which carries a real
    /// one because winit does not report that event at all (`wayland.rs`).
    pub(super) fn page_point(x: f32, y: f32, top: f32, zoom: f32) -> Option<(f32, f32)> {
        (y >= top).then(|| Self::to_app(x, y, top, zoom))
    }

    /// Draw the active page at `z`, and tell it so.
    ///
    /// Nothing else is needed: the driver compares the scale it is handed
    /// with the one it had, and on a change throws away the layout and the
    /// paint cache and re-rasterises every glyph — which is exactly the
    /// work a zoom asks for, and was already there for a window dragged
    /// between two monitors of different densities.
    ///
    /// Not through `rebuild_chrome`, which would have been the short way:
    /// a rebuild resets the address bar's edit state, so zooming while
    /// typing an address would have eaten what was typed.
    pub(super) fn set_zoom(&mut self, z: f32) -> bool {
        let at = self.active;
        let Some(t) = self.tabs.get_mut(at) else { return true };
        if (t.zoom - z).abs() < f32::EPSILON {
            return true;
        }
        t.zoom = z;
        let (w, h) = self.content_size();
        self.send_to_tab(Input::Resized(w, h, self.app_scale()));
        // The pointer the driver holds is in the *old* page's units, and
        // it is what decides which scroller a wheel turns and what stays
        // lit. Without this, the first scroll after a zoom step goes to
        // whatever used to be under the cursor.
        if let (true, Some((x, y))) = (self.pointer_in_app, self.pointer_at) {
            let top = self.chrome.as_ref().map_or(0.0, |(c, _)| c.content_top());
            let (x, y) = Self::to_app(x, y, top, z);
            self.send_to_tab(Input::PointerMove(x, y));
        }
        crate::driver::trace(|| format!("zoom: tab {at} at {:.0} %", z * 100.0));
        self.window.request_redraw();
        true
    }

    /// The size an application's viewport gets, in *its* logical px: the
    /// window, less whatever the chrome is holding above it.
    ///
    /// Taken from the device pixels rather than from the window's logical
    /// ones, because with a zoom on they are no longer the same unit: the
    /// strip above is measured in the window's, the page below in its own.
    pub(super) fn content_size(&self) -> (f32, f32) {
        let s = self.app_scale();
        let top = self.content_origin() as f32;
        let w = self.config.width as f32 / s;
        let h = ((self.config.height as f32 - top) / s).max(1.0);
        (w, h)
    }

    /// Where an application's list starts in the window, in device pixels.
    pub(super) fn content_origin(&self) -> u32 {
        let scale = self.scale();
        let top = self.chrome.as_ref().map_or(0.0, |(c, _)| c.content_top());
        if top.is_finite() {
            (top * scale) as u32
        } else {
            self.config.height
        }
    }

    /// True when the chrome, not an application, owns the area below the
    /// strip — an empty tab.
    pub(super) fn showing_blank(&self) -> bool {
        self.chrome.as_ref().is_some_and(|(c, _)| c.is_blank())
    }

    /// Tell the chrome what the tabs look like now, and tell the newly
    /// active application how much room it has.
    pub(super) fn rebuild_chrome(&mut self) {
        let Some((chrome, _)) = &mut self.chrome else { return };
        let views: Vec<_> = self.tabs.iter().map(Tab::view).collect();
        // An empty shell still shows one tab, so there is something to
        // click and something to type into.
        if views.is_empty() {
            let blank = crate::chrome::TabView { title: "New tab", origin: "", path: "", trust: None, link: None, grants: None, can_back: false, can_forward: false, installed: None };
            chrome.set_trouble(None);
            chrome.rebuild(&[blank], 0);
        } else {
            // Why the active tab has nothing in it, if that is a fault
            // rather than a tab nobody has used yet.
            chrome.set_trouble(self.tabs.get(self.active).and_then(|t| t.trouble.clone()));
            chrome.rebuild(&views, self.active);
        }
        let (w, h) = self.content_size();
        // The tab that just became active, at *its* zoom: this is what
        // gives every tab its own level back as the strip is clicked.
        let scale = self.app_scale();
        if let Some(t) = self.tabs.get_mut(self.active) {
            let out = t.backend.input(Input::Resized(w, h, scale));
            t.send(out);
        }
        self.window.request_redraw();
    }

    /// Open `url` in the active tab, or in a new one if there is none.
    pub(super) fn open_url(&mut self, url: String, renderer: &eui_render::Renderer) {
        self.go_to(url, renderer, Trail::Push);
    }

    /// Open `url` in the active tab, and what that does to the tab's trail.
    pub(super) fn go_to(&mut self, url: String, renderer: &eui_render::Renderer, trail: Trail) {
        let (w, h) = self.content_size();
        // The zoom stays with the tab, not with the session in it: a reload
        // — which comes through here — would otherwise throw it away, and
        // so would typing the same address again.
        let zoom = self.zoom();
        let scale = self.app_scale();
        // Likewise the trail. `Tab::open` makes a new tab and the old one is
        // dropped below, so anything that belongs to the tab rather than to
        // the session in it has to be carried over by hand.
        let (mut history, mut at) = self.tabs.get(self.active).map_or_else(|| (Vec::new(), 0), |t| (t.history.clone(), t.at));
        match trail {
            Trail::Push => at = push_trail(&mut history, at, &url),
            Trail::Stay => {}
            Trail::At(n) => at = n,
        }
        // The window's grant, not nothing. This line used to read
        // `Launch::new(url, 0)`, and since `go_to` is the one funnel every
        // navigation goes through — a typed address, a link, a reload, a
        // step back — that made `--allow` last exactly one page and made
        // the shell, which reaches every application through here, unable
        // to be granted anything at all. A dialog that never opens and a
        // dropped file that never arrives were both this.
        let launch = Launch::new(url, self.allowed);
        let mut tab = Tab::open(launch, Arc::clone(&self.proxy), renderer, w, h, scale, self.platform_mode);
        tab.zoom = zoom;
        tab.history = history;
        tab.at = at;
        if let Some((c, _)) = &mut self.chrome {
            c.close_find();
        }
        if let Some(slot) = self.tabs.get_mut(self.active) {
            let old = std::mem::replace(slot, tab);
            old.close("replaced");
        } else {
            self.tabs.push(tab);
            self.active = self.tabs.len().saturating_sub(1);
        }
        let at = self.active;
        self.theme_one(at);
        self.rebuild_chrome();
    }

    /// Clear any active find-in-page query and close the chrome find bar.
    fn clear_find(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.backend.find_clear();
        }
        if let Some((c, _)) = &mut self.chrome {
            c.close_find();
        }
    }

    /// A step back or forward through the active tab's trail. Nothing at
    /// either end: the buttons are drawn dim there and this is the guard
    /// behind them.
    pub(super) fn step(&mut self, back: bool, renderer: &eui_render::Renderer) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(to) = (if back { t.at.checked_sub(1) } else { (t.at + 1 < t.history.len()).then(|| t.at + 1) }) else {
            return;
        };
        let Some(url) = t.history.get(to).cloned() else { return };
        if let Some((c, _)) = &mut self.chrome {
            c.leave_address();
        }
        self.go_to(url, renderer, Trail::At(to));
    }

    /// Close tab `n`. The last one takes the window with it.
    pub(super) fn close_tab(&mut self, n: usize) -> bool {
        if n >= self.tabs.len() {
            return true;
        }
        let closing_active = n == self.active;
        self.tabs.remove(n).close("closed");
        if self.tabs.is_empty() {
            return false;
        }
        if closing_active {
            if let Some((c, _)) = &mut self.chrome {
                c.close_find();
            }
            self.active = self.active.min(self.tabs.len() - 1);
        } else if n < self.active {
            self.active -= 1;
        }
        self.rebuild_chrome();
        true
    }

    /// Act on what the chrome said a click meant.
    pub(super) fn chrome_action(&mut self, a: crate::chrome::Action, renderer: &eui_render::Renderer) -> bool {
        use crate::chrome::Action as A;
        match a {
            A::Select(n) if n < self.tabs.len() => {
                if n != self.active {
                    self.clear_find();
                }
                self.active = n;
                self.rebuild_chrome();
            }
            A::Select(_) => {}
            A::Close(n) => {
                return self.close_tab(n);
            }
            A::NewTab => {
                self.clear_find();
                // An empty tab has no session and no worker: the chrome
                // draws its page itself, so it costs a node, not a process.
                self.active = self.tabs.len();
                self.rebuild_chrome();
            }
            A::EditAddress => {
                if let Some((c, _)) = &mut self.chrome {
                    c.edit_address();
                }
                self.rebuild_chrome();
            }
            // The sheet again, for an application that has already been
            // answered. The grant rides in `Hello` (01 §2.1), so there is no
            // way to change it on a live session: the socket is dropped here
            // and `consent_answered` dials a new one with the new answer.
            // That is honest rather than convenient — a capability taken
            // away has to stop being true, and a session that kept running
            // would still be holding it.
            // Into the desktop's launcher, or out of it.
            //
            // On a thread, because installing is two HTTPS round trips —
            // the manifest and the icon — and a window that stops painting
            // while a button is pressed is the thing this client is most
            // careful not to be. The record is the only shared state and
            // the wake is what says it moved.
            #[cfg(has_launchers)]
            A::Install => self.launcher_entry(true),
            #[cfg(has_launchers)]
            A::Uninstall => self.launcher_entry(false),
            #[cfg(not(has_launchers))]
            A::Install | A::Uninstall => {}
            A::Permissions => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    if let Some(p) = t.perms.clone() {
                        // Nothing is cleared here any more: `consent_answered`
                        // replaces the asked-about bits with the answer, so
                        // the sheet is free to come up showing what is
                        // actually granted — and Close can leave it alone.
                        t.conn = None;
                        t.link = Link::Asking;
                        let name = t.title.clone();
                        t.asking = Some(p.clone());
                        t.backend.ask_consent(p.asked, &name);
                    }
                }
                self.rebuild_chrome();
                self.window.request_redraw();
            }
            A::LeaveAddress => {
                if let Some((c, _)) = &mut self.chrome {
                    c.leave_address();
                }
                self.rebuild_chrome();
            }
            A::Reload => {
                // The same address from nothing, standing where it stands: a
                // reload is not a step, and a trail that grew an entry every
                // time a server was restarted would be a back button that
                // goes nowhere.
                if let Some(url) = self.tabs.get(self.active).map(|t| t.url.clone()) {
                    self.go_to(url, renderer, Trail::Stay);
                }
            }
            A::Back => {
                // The page first, the address second. Clicking a menu item
                // never changed the address, so nothing about it is in the
                // tab's trail — an application's pages are the application's,
                // and a server that draws them keeps the stack (06 §1.3).
                // The arrow asks it to pop one, the same event Android's
                // back button, `Alt+Left`, the mouse's fourth button and a
                // swipe from the leading edge already arrive as. Only a page
                // with nowhere left to go leaves the arrow meaning the trail.
                if !self.back() {
                    self.step(true, renderer);
                }
            }
            A::Forward => self.step(false, renderer),
            A::Open(url) => {
                if let Some((c, _)) = &mut self.chrome {
                    c.leave_address();
                }
                self.open_url(url, renderer);
            }
            A::Forget(url) => {
                let list = crate::recent::forget(&url);
                if let Some((c, _)) = &mut self.chrome {
                    c.set_recents(list);
                }
                self.rebuild_chrome();
            }
            A::Rebuild => self.rebuild_chrome(),
            A::FindQuery(q) => {
                let status = if let Some(t) = self.tabs.get_mut(self.active) {
                    let (st, out) = t.backend.find_set(&q);
                    t.send(out);
                    st
                } else {
                    (0, 0)
                };
                if let Some((c, _)) = &mut self.chrome {
                    c.set_find_status(status.0, status.1);
                }
                self.window.request_redraw();
            }
            A::FindStep(fwd) => {
                let status = if let Some(t) = self.tabs.get_mut(self.active) {
                    let (st, out) = t.backend.find_step(fwd);
                    t.send(out);
                    st
                } else {
                    (0, 0)
                };
                if let Some((c, _)) = &mut self.chrome {
                    c.set_find_status(status.0, status.1);
                }
                self.window.request_redraw();
            }
            A::FindClose => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.backend.find_clear();
                }
                if let Some((c, _)) = &mut self.chrome {
                    c.close_find();
                }
                self.rebuild_chrome();
            }
        }
        true
    }

    /// Hand the palette the window is already following to one tab.
    ///
    /// [`Self::follow_desktop_theme`] only acts when the desktop *changed*,
    /// so a tab opened afterwards would never hear the colours at all.
    #[cfg(has_desktop_theme)]
    pub(super) fn theme_one(&mut self, at: usize) {
        let Some(t) = self.desktop_theme.as_ref() else { return };
        let (mode, colors) = (Some(t.mode), t.colors.clone());
        let Some(tab) = self.tabs.get_mut(at) else { return };
        let out = tab.backend.desktop_theme(mode, colors);
        tab.send(out);
    }

    /// No desktop and no palette on disk, so nothing to hand on. The
    /// light/dark *mode* still arrives — winit reports `ThemeChanged` in a
    /// page too — and that goes through `Input::Mode` as it always did.
    #[cfg(not(has_desktop_theme))]
    pub(super) fn theme_one(&mut self, _at: usize) {}

    /// Follow the desktop's palette (05 §5): read it, hand it to every tab
    /// and to the chrome if it changed, and say so once.
    #[cfg(has_desktop_theme)]
    pub(super) fn follow_desktop_theme(&mut self) {
        let now = crate::desktop_theme::current();
        if now == self.desktop_theme {
            return;
        }
        match &now {
            Some(t) => eprintln!("eui: following the {} ({})", t.source, if t.mode == eui_proto::ThemeMode::Dark { "dark" } else { "light" }),
            None => eprintln!("eui: no desktop theme to follow"),
        }
        let (mode, colors) = now.as_ref().map_or((None, Vec::new()), |t| (Some(t.mode), t.colors.clone()));
        self.desktop_theme = now;
        if let Some((c, _)) = &mut self.chrome {
            c.set_desktop_theme(mode, colors.clone());
        }
        if let Some(m) = mode {
            self.chrome_mode = Some(m);
            // A desktop that publishes a palette has said which of the two
            // it is in, and said it more directly than the window could.
            self.platform_mode = Some(m);
        }
        for t in &mut self.tabs {
            let out = t.backend.desktop_theme(mode, colors.clone());
            t.send(out);
        }
        self.window.request_redraw();
    }

    /// Put the active tab's application in the desktop's launcher, or take
    /// it out. Runs on a thread and wakes the loop when it is done.
    #[cfg(has_launchers)]
    pub(super) fn launcher_entry(&mut self, adding: bool) {
        let Some(t) = self.tabs.get(self.active) else { return };
        if t.installable.is_none() {
            return;
        }
        let url = t.url.clone();
        let proxy = Arc::clone(&self.proxy);
        let spawned = std::thread::Builder::new().name("eui-install".into()).spawn(move || {
            let done = if adding { add(&url) } else { crate::install::uninstall(&url).map(|_| ()) };
            match done {
                Ok(()) => eprintln!("eui: {url} {}", if adding { "is in the launcher" } else { "is out of the launcher" }),
                Err(e) => eprintln!("eui: {e}"),
            }
            let _ = proxy.send_event(Wake::Installed);
        });
        if let Err(e) = spawned {
            eprintln!("eui: no thread to install with: {e}");
        }
    }

    /// An install or an uninstall finished: ask the record again for every
    /// tab, and draw the address row if any of them changed.
    #[cfg(has_launchers)]
    pub(super) fn installed_wake(&mut self) {
        let mut moved = false;
        for t in &mut self.tabs {
            let Some(was) = t.installable else { continue };
            let there = crate::install::installed(&t.url);
            if there != was {
                t.installable = Some(there);
                moved = true;
            }
        }
        if moved {
            self.rebuild_chrome();
            self.window.request_redraw();
        }
    }

    /// The pointer takes the shape of what it is over — a hand on a button,
    /// a beam on a field — told to the window only on a change.
    ///
    /// Where the pointer *is* comes from `pointer_in_app`, which the move
    /// that put it there set, and not from the call site. It used to be an
    /// argument, and every call site passed the truth about itself rather
    /// than about the pointer: the chrome's own event path said "over the
    /// chrome", and the paint path said "over the page" — so a page that
    /// repaints on a clock stole the shape back ten times a second while
    /// the pointer stood still on a tab. A page that never repaints never
    /// showed it, which is why it survived this long.
    pub(super) fn sync_cursor(&mut self) {
        let over_chrome = !self.pointer_in_app;
        let want = match (over_chrome, self.chrome.as_ref()) {
            (true, Some((c, _))) => c.cursor(),
            _ => self.tabs.get(self.active).map_or(eui_proto::Cursor::Default, |t| t.backend.cursor()),
        };
        if want == self.cursor {
            return;
        }
        // `EUI_TRACE=1`: every change of shape, with the two things that
        // decide it. A pointer that flickers while it is not moving is
        // either the page changing its mind under it or this window
        // changing which of the two it asks — and from a screen the two
        // look identical. The line says which.
        crate::driver::trace(|| format!("cursor {:?} -> {want:?} · in_app {} · chrome {}", self.cursor, self.pointer_in_app, self.chrome.is_some()));
        self.cursor = want;
        use eui_proto::Cursor as C;
        use winit::window::CursorIcon as I;
        self.window.set_cursor(match want {
            C::Default => I::Default,
            C::Pointer => I::Pointer,
            C::Text => I::Text,
            C::Grab => I::Grab,
            C::Grabbing => I::Grabbing,
            C::ResizeH => I::EwResize,
            C::ResizeV => I::NsResize,
            C::Wait => I::Wait,
            C::NotAllowed => I::NotAllowed,
        });
    }

    #[cfg(has_clipboard)]
    pub(super) fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clip.is_none() {
            self.clip = arboard::Clipboard::new().ok();
        }
        self.clip.as_mut()
    }

    /// Everything waiting on every tab's connection.
    ///
    /// Every tab is pumped, not only the visible one — a background
    /// application still answers what it was asked — but only the active
    /// one can ask for the glass.
    pub(super) fn pump(&mut self) {
        // A `Blob` arrives as a frame, and the bytes it carries are owed to
        // a file (01 §6).
        self.files_dirty = true;
        let active = self.active;
        let mut redraw = false;
        let mut remember = None;
        let proxy = Arc::clone(&self.proxy);
        for (i, t) in self.tabs.iter_mut().enumerate() {
            let before = t.answered;
            let wants = t.pump();
            // 01 §2.7, after the frames that may have named one: the tree
            // that asks for an island is the tree that just arrived.
            t.dial_islands(&proxy);
            redraw |= wants && i == active;
            // The first frame of a session is what makes its address worth
            // keeping: it answered. An address that was merely typed, or
            // one whose connection failed, is not offered again.
            if !before && t.answered {
                remember = Some((t.url.clone(), t.title.clone()));
            }
        }
        if let Some((url, name)) = remember {
            let list = crate::recent::remember(&url, &name);
            if let Some((c, _)) = &mut self.chrome {
                c.set_recents(list);
            }
        }
        // Keep the find bar's match counter fresh after server batches update
        // the active tab (both local and worker backends).
        if let (Some((c, _)), Some(t)) = (&mut self.chrome, self.tabs.get(active)) {
            if c.is_finding() {
                let (cur, total) = t.backend.find_status();
                c.set_find_status(cur, total);
            }
        }
        // Spec 02 §5.2: what a batch asked to say to the person. Here
        // rather than in `serve_files`, because a notification arrives with
        // a frame and nothing else has to have happened for it — no input,
        // no dialog, and no reason for the window to be in front.
        #[cfg(not(no_subprocess))]
        {
            let id = self.window.id();
            let proxy = Arc::clone(&self.proxy);
            for note in self.tabs.iter_mut().flat_map(|t| t.backend.take_notes()) {
                show_note(&note, id, &proxy);
            }
        }
        if redraw {
            self.window.request_redraw();
        }
    }

    /// Spec 01 §4.1: sockets that broke, tried again when they are due.
    ///
    /// Returns the earliest moment this window wants to be woken for one of
    /// them, so a window waiting on a server that is coming back up sleeps
    /// until it is worth another attempt and not a millisecond less.
    pub(super) fn serve_links(&mut self, now: crate::time::Instant) -> Option<crate::time::Instant> {
        let proxy = Arc::clone(&self.proxy);
        let mut due: Option<crate::time::Instant> = None;
        let mut changed = false;
        for t in &mut self.tabs {
            // Something happened on a page that only the server can answer.
            // This is the moment the session this endpoint avoided becomes
            // one it needs, and it is the reader's own doing rather than
            // ours: a window opened, a form filled, a row asked for.
            if t.want_socket && matches!(t.link, Link::Static) {
                t.want_socket = false;
                eprintln!("eui: {} needs the server; opening a session", t.url);
                t.dial(&proxy);
                changed = true;
                continue;
            }
            match t.link {
                Link::Lost { at } if at <= now => {
                    eprintln!("eui: reconnecting to {}", t.url);
                    t.dial(&proxy);
                }
                // A socket that was accepted and then said nothing at all.
                Link::Trying { until } if until <= now => {
                    eprintln!("eui: {} accepted the connection and said nothing", t.url);
                    t.lost();
                }
                _ => {}
            }
            if let Link::Lost { at } = t.link {
                due = Some(due.map_or(at, |d: crate::time::Instant| d.min(at)));
            }
            if let Link::Trying { until } = t.link {
                due = Some(due.map_or(until, |d: crate::time::Instant| d.min(until)));
            }
            changed |= t.link_changed();
        }
        if changed {
            self.rebuild_chrome();
            // A chromeless window has no address bar to put a word in, so
            // the word goes where a window says everything else: its title.
            if self.chrome.is_none() {
                if let Some(t) = self.tabs.first() {
                    let title = match t.link_word() {
                        Some(word) => format!("{} — {word}", t.title),
                        None => t.title.clone(),
                    };
                    self.window.set_title(&title);
                }
            }
            self.window.request_redraw();
        }
        due
    }

    /// Spec 03 §3.2: the dialogs the tree asked for, the files they chose,
    /// and the bytes moving either way.
    pub(super) fn serve_files(&mut self) {
        // A transfer in flight is its own reason to look: its thread has
        // chunks for the socket and the socket has bytes for the disk.
        let moving = self.tabs.iter().any(|t| !t.files.reading.is_empty() || !t.files.writing.is_empty());
        if !self.files_dirty && !moving {
            return;
        }
        self.files_dirty = false;
        let proxy = Arc::clone(&self.proxy);
        // Spec 01 §2.1: a consent sheet that has been answered. Before the
        // dialogs, because the answer is what decides whether `fs.pick`
        // will let one open at all.
        for t in &mut self.tabs {
            let Some(said) = t.backend.take_consent() else { continue };
            t.consent_answered(said, &proxy);
        }
        for i in 0..self.tabs.len() {
            let asks = match self.tabs.get_mut(i) {
                Some(t) => t.backend.take_file_asks(),
                None => continue,
            };
            for ask in asks {
                self.open_dialog(i, ask, &proxy);
            }
            // Scans the tree asked for. The platform that has a reader
            // starts one; the ones that do not say so and end it, which is
            // reported to nobody (06 §3) and leaves the node exactly as it
            // was rather than waiting on an answer that is not coming.
            let scans = match self.tabs.get_mut(i) {
                Some(t) => t.backend.take_nfc_asks(),
                None => continue,
            };
            for scan in scans {
                self.start_scan(i, scan);
            }
            // What the dialogs answered.
            let mut answers = Vec::new();
            if let Some(t) = self.tabs.get(i) {
                while let Ok(d) = t.files.rx.try_recv() {
                    answers.push(d);
                }
            }
            for answer in answers {
                self.dialog_answered(i, answer, &proxy);
            }
            // Bytes read for an upload, framed by the driver and sent.
            self.pump_uploads(i);
            // Bytes the server owes a save, put on disk.
            self.pump_writes(i);
            // And where the machine is, if this tab asked. The driver owns
            // the clock, the coarsening and the four conditions of 06 §1.2;
            // the window's whole part is to run the platform while it is
            // wanted and to hand over what arrives.
            self.serve_location(i);
        }
    }

    /// 06 §1.4: open the MIDI instruments while the active tab wants them,
    /// hand what they played to its driver, and close them when it stops.
    ///
    /// Every pass, and two comparisons when nothing is playing. A message
    /// wakes the loop from the platform's thread, so it is delivered on the
    /// pass right after it arrived rather than at the next frame.
    #[cfg(has_midi_in)]
    pub(super) fn serve_midi(&mut self) {
        let wanted = self.tabs.get(self.active).is_some_and(|t| t.backend.wants_midi());
        if !wanted {
            if self.midi.take().is_some() {
                eprintln!("eui: MIDI inputs closed");
            }
            return;
        }
        let now = std::time::Instant::now();
        let proxy = Arc::clone(&self.proxy);
        let midi = self.midi.get_or_insert_with(|| {
            crate::midi_in::MidiIn::new(Arc::new(move || {
                let _ = proxy.send_event(Wake::Frame);
            }))
        });
        midi.scan(now);
        let played = midi.take(now);
        if !played.is_empty() {
            crate::driver::trace(|| format!("midi: {} message(s) to the tab", played.len()));
            self.deliver(Input::Midi(played));
        }
    }

    /// Run the platform's positioning while a tab wants it, and hand what
    /// arrives to that tab's driver.
    ///
    /// Asked every pass, and a comparison when nothing has changed. The
    /// start and stop are edges: a radio told to run twice is a radio that
    /// was already running, and telling it so once a frame is how a phone
    /// spends a battery on a page that is doing nothing.
    pub(super) fn serve_location(&mut self, i: usize) {
        let wanted = self.tabs.get(i).is_some_and(|t| t.backend.wants_location());
        if wanted != self.locating {
            self.locating = wanted;
            crate::place::running(wanted);
        }
        if !wanted {
            return;
        }
        crate::place::dev_fix();
        let Some(fix) = crate::place::take() else { return };
        if let Some(t) = self.tabs.get_mut(i) {
            t.backend.located(fix.latitude, fix.longitude, fix.accuracy_m);
        }
    }

    /// Start the platform's own scan (03 §3.3).
    ///
    /// Only the phones have a reader. Everywhere else this ends the scan at
    /// once, which is the same answer the person cancelling would give and
    /// leaves nothing in flight.
    pub(super) fn start_scan(&mut self, i: usize, ask: crate::driver::NfcAsk) {
        let Some(t) = self.tabs.get_mut(i) else { return };
        if crate::nfc::start(&ask) {
            return;
        }
        eprintln!("eui: this build has no tag reader");
        t.backend.scan_ended(ask.token);
    }

    /// Open the platform's own dialog, on its own thread: a modal panel
    /// must not stop the window drawing behind it, and a portal on Linux
    /// can take a second to appear.
    pub(super) fn open_dialog(&mut self, i: usize, ask: FileAsk, proxy: &Proxy) {
        let Some(t) = self.tabs.get_mut(i) else { return };
        let (token, tx, proxy) = (ask.token, t.files.tx.clone(), Arc::clone(proxy));
        #[cfg(has_files)]
        {
            eprintln!(
                "eui: node {} asked for {}",
                ask.node,
                match &ask.want {
                    FileWant::Open { accept, multiple, max, source } => format!("{source:?} (accept [{accept}], multiple {multiple}, at most {max} bytes)"),
                    FileWant::Save { name } => format!("somewhere to save \"{name}\""),
                }
            );
            let answer = move |d: Dialog| {
                let _ = tx.send(d);
                let _ = proxy.send_event(Wake::Files);
            };
            let spawned = std::thread::Builder::new().name("eui-dialog".into()).spawn(move || match ask.want {
                // A camera on a desktop is not `rfd`'s to open and is not
                // a file dialog with a different title: there is no capture
                // path on this platform yet, and offering the file system
                // instead would spend a `camera` grant on `fs.pick`'s
                // power. The phones are where this one lands.
                FileWant::Open { source: source @ (crate::driver::PickSource::Camera | crate::driver::PickSource::Microphone), .. } => {
                    eprintln!("eui: this build has no {source:?}");
                    answer(Dialog::Dismissed(token));
                }
                FileWant::Open { accept, multiple, .. } => {
                    let mut dialog = rfd::FileDialog::new();
                    let exts: Vec<&str> = accept.split(',').map(str::trim).filter(|e| !e.is_empty()).collect();
                    if !exts.is_empty() {
                        dialog = dialog.add_filter("Accepted", &exts).add_filter("Every file", &["*"]);
                    }
                    let chosen = if multiple { dialog.pick_files() } else { dialog.pick_file().map(|p| vec![p]) };
                    match chosen {
                        Some(paths) if !paths.is_empty() => {
                            let sized = paths
                                .into_iter()
                                .map(|p| {
                                    let n = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                                    (p, n)
                                })
                                .collect();
                            answer(Dialog::Picked(token, sized));
                        }
                        _ => answer(Dialog::Dismissed(token)),
                    }
                }
                FileWant::Save { name } => match rfd::FileDialog::new().set_file_name(&name).save_file() {
                    Some(path) => answer(Dialog::Saving(token, path)),
                    None => answer(Dialog::Dismissed(token)),
                },
            });
            if spawned.is_err() {
                eprintln!("eui: no thread for the file dialog");
                t.backend.dismissed(token);
            }
        }
        #[cfg(not(has_files))]
        {
            let _ = (tx, proxy, ask);
            eprintln!("eui: this build has no file dialogs");
            t.backend.dismissed(token);
        }
    }

    /// A dialog came back.
    pub(super) fn dialog_answered(&mut self, i: usize, answer: Dialog, proxy: &Proxy) {
        let Some(t) = self.tabs.get_mut(i) else { return };
        match answer {
            Dialog::Dismissed(token) => t.backend.dismissed(token),
            Dialog::Saving(token, path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let out = t.backend.saving(token, name);
                t.send(out);
                t.files.writing.insert(token, Writing { path, file: None });
            }
            Dialog::Picked(token, files) => {
                let named: Vec<(String, u64)> = files.iter().map(|(p, n)| (p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), *n)).collect();
                let (ids, frames) = t.backend.picked(token, named);
                t.send(frames);
                // The driver refused the ones past the ceiling and said so
                // on the wire; the window does not read them either.
                for (id, (path, _)) in ids.into_iter().zip(files) {
                    start_reading(t, id, path, proxy);
                }
            }
        }
    }

    /// Chunks a reader thread has ready, framed by the driver and sent.
    ///
    /// Only as many as the socket has room for. The reader's channel holds
    /// two chunks, but draining it into a socket that is not keeping up
    /// moved the whole file into the outgoing queue instead — up to 64 MB an
    /// upload, in memory, on a slow link — and with no socket at all into
    /// the offline queue. So a chunk is taken only while the connection's
    /// [`backlog`](transport::Connection::backlog) is under twice
    /// [`transport::BACKLOG_LOW`], and none while there is no socket: the
    /// reader blocks on its full channel, and the writer wakes the window
    /// when the backlog falls back under the low mark.
    pub(super) fn pump_uploads(&mut self, i: usize) {
        let Some(t) = self.tabs.get_mut(i) else { return };
        let mut out = Vec::new();
        let mut done = Vec::new();
        let mut room = t.conn.as_ref().map_or(0, |c| transport::BACKLOG_LOW.saturating_mul(2).saturating_sub(c.backlog()));
        for r in &t.files.reading {
            loop {
                if room == 0 {
                    break;
                }
                match r.rx.try_recv() {
                    Ok(Ok((bytes, last))) => {
                        room = room.saturating_sub(bytes.len().max(1));
                        out.push((r.id, bytes, last));
                        if last {
                            done.push(r.id);
                            break;
                        }
                    }
                    Ok(Err(why)) => {
                        out.push((r.id, Vec::new(), false));
                        out.pop();
                        done.push(r.id);
                        eprintln!("eui: reading the file for upload {}: {why}", r.id);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        done.push(r.id);
                        break;
                    }
                }
            }
        }
        for (id, bytes, last) in out {
            let frames = t.backend.upload_chunk(id, bytes, last);
            t.send(frames);
        }
        for id in &done {
            // A reader that stopped without a last chunk failed; the
            // driver knows whether the upload is still open and tells the
            // server only if it is.
            let frames = t.backend.upload_failed(*id, "the file could not be read to the end".into());
            t.send(frames);
        }
        if let Some(t) = self.tabs.get_mut(i) {
            t.files.reading.retain(|r| !done.contains(&r.id));
        }
    }

    /// Bytes a save is owed, appended to the file the person named.
    pub(super) fn pump_writes(&mut self, i: usize) {
        let Some(t) = self.tabs.get_mut(i) else { return };
        for w in t.backend.take_writes() {
            let Some(slot) = t.files.writing.get_mut(&w.token) else { continue };
            match append_write(slot, w.flag, &w.bytes) {
                Ok(false) => {}
                Ok(true) => {
                    eprintln!("eui: saved {}", slot.path.display());
                    t.files.writing.remove(&w.token);
                }
                Err(why) => {
                    eprintln!("eui: {} was not saved: {why}", slot.path.display());
                    t.files.writing.remove(&w.token);
                }
            }
        }
    }

    /// An input for the active application.
    ///
    /// Pointer positions arrive in the window's coordinates and the
    /// application was laid out as though it owned the window from the top,
    /// so the chrome's height comes off here — and an input over the chrome
    /// never reaches the application at all.
    /// A file is over the page, or is not. Only a report — the box lights,
    /// nothing is read (spec 03 §3.2).
    pub(super) fn files_dragged(&mut self, at: Option<(f32, f32)>) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let out = t.backend.file_dragged(at);
        // 06 §1: `file_drag` is sent only when the node under the file
        // changes, so nothing to send is nothing to draw either. Worth the
        // branch because this is now called from a poll rather than once
        // an event: without it, a file held over the window repainted the
        // page fifty times a second to show the same highlight.
        if out.is_empty() {
            return;
        }
        t.send(out);
        self.window.request_redraw();
    }

    /// What the Wayland thread saw since the last wake (spec 03 §3.2, the
    /// drop half, on the one platform winit does not report it).
    ///
    /// Nothing here is Wayland-shaped by the time it lands: it goes into
    /// the same two calls the winit arms use, through the same
    /// [`Self::page_point`], so a drop that arrived this way and one that
    /// arrived winit's way are indistinguishable from here down — which is
    /// what spec 03 §3.2 asks of a pick and a drop, and is just as true of
    /// two ways of hearing about the same drop.
    #[cfg(target_os = "linux")]
    pub(super) fn drain_drops(&mut self) {
        let top = self.chrome.as_ref().map_or(0.0, |(c, _)| c.content_top());
        let zoom = self.zoom();
        // Collected, not iterated: the borrow on `self.dnd` has to end
        // before the window is asked to act on any of it.
        let Some(said) = self.dnd.as_mut().map(crate::wayland::Drops::take) else { return };
        for drag in said {
            match drag {
                // Surface-local logical px are the window's own logical px.
                // There is no scale to take out here, and that is not an
                // omission: winit's Wayland pointer multiplies the very same
                // numbers by the scale factor, and `CursorMoved` above
                // divides it straight back out.
                eui_wayland::Drag::Over(at) => {
                    let at = at.and_then(|(x, y)| Self::page_point(x, y, top, zoom));
                    self.files_dragged(at);
                }
                eui_wayland::Drag::Dropped { at, paths } => {
                    let Some(at) = Self::page_point(at.0, at.1, top, zoom) else { continue };
                    // One call per path, as the winit arm gets one event
                    // per file: each is a whole arrival — an id, an event
                    // and its own bytes.
                    for path in paths {
                        self.file_dropped_at(at, path);
                    }
                }
            }
        }
    }

    /// Spec 03 §3.2: keep the zone lit under the file while it is held
    /// over the window.
    ///
    /// winit says a file arrived and then says nothing more until it
    /// lands, so there is no event to hang this on and it is a poll. It
    /// runs only while a file is actually over this window, and only on
    /// the platforms that have a pointer to ask about — never at rest,
    /// and never on Wayland, where the compositor reports the motion and
    /// `hovering` is never set.
    ///
    /// A hand holding still costs one cursor query and stops here: the
    /// driver would collapse the repeat anyway, but not before a hit test
    /// and, in the sandboxed configuration, a round trip to the worker.
    pub(super) fn serve_hover(&mut self) {
        if !self.hovering {
            return;
        }
        let live = self.platform_pointer();
        if live == self.hover_at {
            return;
        }
        self.hover_at = live;
        let top = self.chrome.as_ref().map_or(0.0, |(c, _)| c.content_top());
        let zoom = self.zoom();
        let at = live.and_then(|(x, y)| Self::page_point(x, y, top, zoom));
        self.files_dragged(at);
    }

    /// A file was let go over the page at `at`: the same arrival a dialog
    /// gives — an id, a `file_pick`, and the bytes read off the same
    /// reader thread ([`start_reading`]).
    pub(super) fn file_dropped_at(&mut self, at: (f32, f32), path: std::path::PathBuf) {
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let proxy = Arc::clone(&self.proxy);
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let (ids, frames) = t.backend.file_dropped(at, vec![(name, size)]);
        t.send(frames);
        // The driver refused anything past the ceiling and said so on the
        // wire; the window does not read those either.
        for id in ids {
            start_reading(t, id, path.clone(), &proxy);
        }
        self.files_dirty = true;
        self.window.request_redraw();
    }

    /// Hand a back to the page, and say whether it took it (06 §1.3).
    ///
    /// Asked of `Status` rather than of the driver, so the question does not
    /// cross the worker pipe on every keystroke — which is the whole reason
    /// that struct exists.
    ///
    /// `false` means the page has nowhere to go back to, and the caller then
    /// does whatever the platform would have: nothing on a desktop, and
    /// leaving the application on a phone.
    pub(super) fn back(&mut self) -> bool {
        let Some(t) = self.tabs.get_mut(self.active) else { return false };
        if !t.backend.takes_back() {
            return false;
        }
        let out = t.backend.input(Input::Back);
        t.send(out);
        true
    }

    pub(super) fn send_to_tab(&mut self, i: Input) {
        // Kept for the flush rather than sent: see `pending_move`.
        if let Input::PointerMove(x, y) = i {
            self.pending_move = Some((x, y));
            return;
        }
        // Anything else comes after the move that preceded it, as it did
        // when every move was sent: a click lands where the pointer went.
        self.flush_move();
        // A click or a key is where a dialog comes from (03 §3.2). A move
        // is not, and marking every one of them sent the next pass to look
        // for dialogs a thousand times a second.
        self.files_dirty = true;
        self.deliver(i);
    }

    /// Hand the tab the pointer move that has been waiting, if one has.
    pub(super) fn flush_move(&mut self) {
        if let Some((x, y)) = self.pending_move.take() {
            self.deliver(Input::PointerMove(x, y));
        }
    }

    /// One input to the active tab, and what it asked the window to do.
    pub(super) fn deliver(&mut self, i: Input) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        // A local handler may have changed what the tree asks for.
        t.owes_asking = true;
        let out = t.backend.input(i);
        t.send(out);
        // 03 §3.5. The driver has already decided: the person activated a
        // node carrying `open`, the capability was granted, and the address
        // is `https:` with a plain host. All that is left is the platform
        // call, which belongs here because the window owns the platform.
        //
        // Nothing is reported back. Whether the browser opened, how long it
        // took and whether it exists at all stay on this side (08 §8).
        let opening = t.backend.take_open();
        #[cfg(has_clipboard)]
        if let Some(text) = t.backend.take_clipboard() {
            if let Some(c) = self.clipboard() {
                let _ = c.set_text(text);
            }
        }
        if let Some(url) = opening {
            open_in_browser(&url);
        }
        self.settle_ime();
        self.settle_covered();
        if self.tabs.get(self.active).is_some_and(|t| t.backend.needs_redraw()) {
            self.window.request_redraw();
        }
        self.sync_cursor();
    }

    /// The platform changed palette, or has just said which one it was in.
    ///
    /// Both halves matter. The application hears it, as it always did — and
    /// so does the chrome, which has a driver and a palette of its own and
    /// was never told: a tab strip and an address bar in the light above a
    /// page in the dark, which is exactly as odd as it sounds.
    pub(super) fn set_mode(&mut self, theme: winit::window::Theme) {
        let mode = match theme {
            winit::window::Theme::Dark => eui_proto::ThemeMode::Dark,
            winit::window::Theme::Light => eui_proto::ThemeMode::Light,
        };
        self.follow_platform_mode(mode);
    }

    /// The machine is in this palette now: remember it, and put everything
    /// open into it.
    ///
    /// Every tab, not the active one. A mode is not an event aimed at
    /// whoever has the pointer — it is a fact about the machine, and a tab
    /// in the background is a live session whose server was told a mode
    /// and would otherwise keep rendering for the wrong one until somebody
    /// clicked on it.
    pub(super) fn follow_platform_mode(&mut self, mode: eui_proto::ThemeMode) {
        if self.platform_mode == Some(mode) {
            return;
        }
        crate::driver::trace(|| format!("platform palette: {mode:?}"));
        self.platform_mode = Some(mode);
        for t in &mut self.tabs {
            let out = t.backend.input(Input::Mode(mode));
            t.send(out);
        }
        if let Some((c, _)) = &mut self.chrome {
            c.set_mode(mode);
        }
        self.chrome_mode = Some(mode);
        self.window.request_redraw();
    }

    /// Where the keyboard belongs: the chrome's address bar when the chrome
    /// holds the keys, else the focused field of the active tab, and the
    /// offset its rectangle has to be read against.
    ///
    /// The chrome half of that was missing, and on a desktop nothing showed
    /// it. A desktop has a keyboard whatever the window believes, so failing
    /// to say "an input method is welcome here" costs a candidate window and
    /// no more. A phone has no keyboard until the application asks for one,
    /// so the same omission is a window nobody can type into — which is what
    /// the shell was on a phone: an address bar, a tap, and nothing.
    pub(super) fn ime_target(&self) -> (Option<[f32; 4]>, f32) {
        if self.chrome_has_keys() {
            // The chrome draws at the top of the window in the window's own
            // coordinates, so its rectangle needs no offset.
            let area = self.chrome.as_ref().and_then(|(c, _)| c.ime_area());
            return (area.map(|r| [r.x, r.y, r.w, r.h]), 0.0);
        }
        // The rectangle comes back in the page's own px; winit wants the
        // window's, which the zoom has pulled apart. Multiplied here, so
        // `sync_ime` keeps speaking one unit.
        let z = self.zoom();
        let area = self.tabs.get(self.active).and_then(|t| t.backend.ime_area()).map(|[x, y, w, h]| [x * z, y * z, w * z, h * z]);
        (area, self.chrome.as_ref().map_or(0.0, |(c, _)| c.content_top()))
    }

    /// Put the chrome in the palette the visible application is in.
    ///
    /// The chrome draws a box the size of the window under everything, so
    /// that box *is* the page's background wherever the application paints
    /// none of its own — and an application's root very often paints none.
    /// The tab's own clear colour cannot do it: `LoadOp` has no sub-rect,
    /// so the list drawn over the chrome is not allowed to clear at all
    /// (see [`Self::redraw`]), and the ground stays whatever the chrome
    /// put there.
    ///
    /// So the chrome follows. It heard the platform and the desktop
    /// already; what it never heard was the viewer reaching for the
    /// application's own light/dark control, which runs as a local handler
    /// and never leaves the tab. The result was a page in one palette over
    /// a floor in the other.
    ///
    /// Asked once a pass rather than pushed, for the reason
    /// [`Self::settle_ime`] gives: the change can happen without the
    /// transport hearing a thing, and comparing two bytes is cheaper than
    /// finding every place it could have happened.
    pub(super) fn settle_chrome_mode(&mut self, renderer: &eui_render::Renderer) {
        if self.chrome.is_none() {
            return;
        }
        // An empty tab has no session to take a palette from: the chrome is
        // drawing its own page, and keeps the one it has.
        let Some(mode) = self.tabs.get_mut(self.active).map(|t| t.backend.mode()) else { return };
        if self.chrome_mode == Some(mode) {
            return;
        }
        self.chrome_mode = Some(mode);
        crate::driver::trace(|| format!("chrome follows the page into {mode:?}"));
        self.chrome_input(Input::Mode(mode), renderer);
    }

    /// Tell the page how much of the window a soft keyboard is standing on.
    ///
    /// Asked once a pass, beside [`Self::settle_ime`] and for the same
    /// reason: the keyboard goes up and down because focus moved, and focus
    /// moves for reasons the transport never hears. `Input::Covered` returns
    /// at once when the number has not changed, so asking costs a
    /// comparison.
    ///
    /// Only a phone answers. A desktop keyboard is a thing on a desk and
    /// stands on nothing, so this is zero there and the page is the size of
    /// the window, as it has always been.
    pub(super) fn settle_covered(&mut self) {
        let covered = self.platform_covered();
        if (self.covered - covered).abs() < 0.5 {
            return;
        }
        self.covered = covered;
        crate::driver::trace(|| format!("the keyboard stands on {covered:.0} px of the page"));
        self.send_to_tab(Input::Covered(covered));
    }

    /// What the platform says its soft keyboard is over, in logical px.
    #[allow(clippy::unused_self)]
    pub(super) fn platform_covered(&self) -> f32 {
        #[cfg(target_os = "android")]
        {
            crate::android::covered(self.scale())
        }
        #[cfg(target_os = "ios")]
        {
            crate::ios::covered(&self.window)
        }
        // A keyboard on a desk stands on nothing.
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            0.0
        }
    }

    /// Make the platform agree with [`Self::ime_target`].
    ///
    /// Called once a pass of the loop rather than only when the transport
    /// speaks. It used to hang off the pump, which meant a window with no
    /// session — the shell — never reached it at all, and a focus change
    /// that never left the client did not either. `sync_ime` returns at once
    /// when nothing moved, so the cost of asking every pass is a comparison.
    pub(super) fn settle_ime(&mut self) {
        let (area, top) = self.ime_target();
        self.sync_ime(area, top);
    }

    /// An input method is welcome exactly while a field has focus, and its
    /// candidate window sits under that field. Told only on a change: every
    /// toggle is a protocol round trip with the input method, and inputs
    /// arrive hundreds of times a second.
    pub(super) fn sync_ime(&mut self, area: Option<[f32; 4]>, top: f32) {
        let had = self.ime_area;
        if area == had {
            return;
        }
        let top = if top.is_finite() { top } else { 0.0 };
        match area {
            Some([x, y, wd, h]) => {
                if had.is_none() {
                    self.window.set_ime_allowed(true);
                }
                self.window.set_ime_cursor_area(LogicalPosition::new(x, y + top), LogicalSize::new(wd, h));
            }
            None => self.window.set_ime_allowed(false),
        }
        // Android has no input-method service to welcome: the keyboard is a
        // window, and it goes up because the application asked. The change
        // of focus that tells a desktop the method is welcome is the same
        // one that raises and dismisses it here.
        #[cfg(target_os = "android")]
        crate::android::soft_input(area.is_some());
        self.ime_area = area;
    }

    /// Take the size the window last settled at, if it moved since the
    /// previous frame. One layout per frame drawn, however many configures
    /// the compositor sent between them.
    pub(super) fn apply_resize(&mut self, renderer: &eui_render::Renderer) {
        let Some(size) = self.pending_resize.take() else { return };
        let scale = self.scale();
        self.config.width = size.width.max(1);
        self.config.height = size.height.max(1);
        if let Some(surface) = &self.surface {
            surface.configure(renderer.device(), &self.config);
        }
        let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
        if let Some((c, _)) = &mut self.chrome {
            c.resized(w, h, scale);
        }
        let (cw, ch) = self.content_size();
        self.send_to_tab(Input::Resized(cw, ch, self.app_scale()));
    }

    /// Draw the window: the chrome, then the active application over it.
    /// Tell the page that this window has drawn, once.
    ///
    /// A `CustomEvent` on the canvas rather than a callback through
    /// `wasm_bindgen`, so that `start`'s signature stays the three arguments
    /// an embed already passes and a page that does not care listens for
    /// nothing.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn announce_first_frame(&self) {
        use winit::platform::web::WindowExtWebSys;
        let Some(canvas) = self.window.canvas() else { return };
        let Ok(event) = web_sys::CustomEvent::new("eui:frame") else { return };
        let _ = canvas.dispatch_event(&event);
    }

    pub(super) fn redraw(&mut self, renderer: &mut eui_render::Renderer) {
        // A lost device is not this frame's problem: every pipeline, buffer
        // and texture built on it is invalid, so there is nothing to draw
        // and nothing to retry. One device stands behind every tab, so
        // every session ends, each with the same reason -- which is what
        // 08 §10 promises a failure does, and the window itself stays up.
        if let Some(e) = renderer.trouble() {
            if !self.gpu_gone {
                self.gpu_gone = true;
                eprintln!("eui: {e}");
                let reason = e.to_string();
                for tab in &mut self.tabs {
                    tab.gpu_gone(&reason);
                }
                self.rebuild_chrome();
            }
            return;
        }
        self.frames = self.frames.saturating_add(1);
        // The page has been waiting to know this, and cannot find it out for
        // itself: an embed shows a still of the application until the session
        // draws, and a canvas revealed before that is the empty rectangle the
        // still exists to prevent. There is no way to ask a `<canvas>` whether
        // anything has been drawn into it — a WebGL context without
        // `preserveDrawingBuffer` reads back blank, and WebGPU offers nothing
        // at all — so the client says so once, and the embed listens.
        //
        // The *first* frame is the wrong one to say it on, and saying it there
        // was worse than the timer it replaced: a window paints its own
        // background before a socket has answered anything, so a session that
        // never connects would still uncover an empty canvas — promptly.
        // A frame drawn while the link is up is a frame with an application
        // in it.
        //
        // `Asking` counts too, and leaving it out was a real fault rather
        // than a nicety. The consent sheet goes up *before* anything is
        // dialled — `Hello` carries the grant, so the question has to be
        // answered first — and it is drawn on this canvas like everything
        // else. Waiting for `Up` therefore kept the canvas at zero opacity
        // underneath the poster for exactly as long as the person was being
        // asked something, which is to say for ever: they are looking at a
        // still image and a note that says "Connecting…", the question is
        // invisible beneath it, and there is no way to answer a question you
        // cannot see. Reported as "l'app demande les droits, mais impossible
        // d'accepter ou pas", which is precisely what it looks like from the
        // outside.
        //
        // Both states mean the same thing to the page: there is something on
        // this canvas that the reader is meant to look at.
        #[cfg(target_arch = "wasm32")]
        if !self.announced && self.tabs.get(self.active).is_some_and(|t| matches!(t.link, Link::Up | Link::Asking | Link::Static)) {
            self.announced = true;
            self.announce_first_frame();
        }
        self.settle_chrome_mode(renderer);
        // Timed apart from the frame, for `EUI_TRACE`: reconfiguring a
        // surface rebuilds its swapchain, and during a drag that is every
        // frame.
        let resizing = crate::time::Instant::now();
        let resized = self.pending_resize.is_some();
        self.apply_resize(renderer);
        let resize_ms = resizing.elapsed().as_secs_f64() * 1e3;
        let (w, h) = (self.config.width, self.config.height);
        if w == 0 || h == 0 {
            return;
        }
        let t0 = crate::time::Instant::now();
        let top = self.content_origin();
        let (app_w, app_h) = (w, h.saturating_sub(top));

        // Painted before the surface texture is acquired, so a slow layout
        // does not hold a swapchain image while it runs.
        let chrome_list = self.chrome.as_mut().map(|(c, _)| c.paint(w, h));
        let app = if self.showing_blank() {
            None
        } else {
            self.tabs.get_mut(self.active).map(|t| {
                // A paint lays out, and a layout may bring an island or a
                // row with a picture into view: the next pump asks.
                t.owes_asking = true;
                (t.backend.paint(app_w, app_h.max(1)), t)
            })
        };
        let painted = t0.elapsed();

        // Suspended: the work above is thrown away rather than skipped,
        // because the paint is what settles hover and hands the driver its
        // clock. Only the picture has nowhere to go.
        let Some(surface) = &self.surface else { return };
        let acquiring = crate::time::Instant::now();
        // A suboptimal frame is still drawn, as it always was: skipping it
        // to reconfigure is a window that never paints wherever the
        // compositor keeps saying so.
        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            // Reconfigured, and asked again: a frame given up here with
            // nothing behind it is a window that waits for the next event to
            // show what it already has.
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                surface.configure(renderer.device(), &self.config);
                self.window.request_redraw();
                return;
            }
            // Minimised or covered: nothing to draw into, and nothing wrong.
            // Not asked again here, which would spin while it stays covered;
            // `WindowEvent::Occluded(false)` asks when it is uncovered.
            wgpu::CurrentSurfaceTexture::Occluded => return,
            other => {
                eprintln!("eui: surface: {other:?}");
                return;
            }
        };
        let acquire_ms = acquiring.elapsed().as_secs_f64() * 1e3;
        // The sRGB sibling where the surface itself is not sRGB, so the
        // hardware encodes what the shader wrote; the surface's own format
        // when it already is. `view_formats` above declared this.
        let format = if self.config.format.is_srgb() { self.config.format } else { self.config.format.add_srgb_suffix() };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor { format: Some(format), ..Default::default() });
        let now = self.epoch.elapsed().as_secs_f64();
        let at = crate::time::Instant::now();

        // The chrome first, clearing the whole window; then the application
        // over the part of it below the chrome, which is why the second
        // list must not clear.
        let mut stats = eui_render::RenderStats::default();
        if let (Some(list), Some((chrome, tex))) = (chrome_list, self.chrome.as_mut()) {
            let target = eui_render::Target::whole(&view, format, (w, h), now).aged(chrome.list_age(at));
            let (atlas, images) = chrome.atlases_mut();
            stats = renderer.render(tex, target, &list, atlas, images);
        }
        let mut landed = Vec::new();
        if let Some(((list, l), tab)) = app {
            let target = eui_render::Target {
                view: &view,
                format,
                size: (app_w, app_h.max(1)),
                origin: (0, top.min(h)),
                // With a chrome above it the application must not clear:
                // `LoadOp` has no sub-rect, so a clear here would take the
                // strip with it.
                clear: self.chrome.is_none(),
                now,
                age: tab.backend.list_age(at),
                // Where it was laid out, at its own size: a page on its way
                // somewhere says otherwise here (03 §5).
                shift: (0.0, 0.0),
                scale: 1.0,
                alpha: 1.0,
            };
            landed = l;
            // A scene's mesh and module cross into this process once, on
            // the frame their hash first appears, and are uploaded before
            // the frame that samples them is drawn. Everything else about a
            // scene -- the clock, the uniforms, the turning -- stays on this
            // side and costs the worker nothing.
            for (hash, asset) in tab.backend.take_scene_assets() {
                match asset {
                    crate::driver::SceneAsset::Mesh(m) => renderer.load_mesh(&mut tab.textures, hash, &m.vertices, &m.indices),
                    crate::driver::SceneAsset::Shader(src) => {
                        // Verified again, here, on a module the worker
                        // already approved (11 §4). That is not belt and
                        // braces for its own sake: the worker is the process
                        // that reads what a server sent, so a worker that has
                        // been taken over must not be able to *call* a module
                        // verified. wgpu re-parses the WGSL either way, which
                        // buys memory safety; it knows nothing of bounded
                        // loops, of there being no compute stage, or of the
                        // one binding a scene has. Measured at 81 µs for a
                        // real module, which is a price worth paying once per
                        // hash for a promise that would otherwise rest on the
                        // sandbox holding.
                        //
                        // Then compiled inside a validation scope, because
                        // wgpu's default for an uncaptured error is a panic
                        // -- in this process, which holds the display for
                        // every session. A module refused at either step
                        // leaves its node drawing its own background, and the
                        // session carries on.
                        #[cfg(feature = "scene")]
                        match eui_shader::verify(&src) {
                            Ok(_) => {
                                if let Err(e) = renderer.load_shader(hash, &src) {
                                    eprintln!("eui: {e}");
                                }
                            }
                            Err(e) => eprintln!("eui: a shader the worker passed was refused here: {e}"),
                        }
                        #[cfg(not(feature = "scene"))]
                        {
                            let _ = (hash, src);
                            eprintln!("eui: scene shader ignored (built without `scene` feature)");
                        }
                    }
                }
            }
            let tex = &mut tab.textures;
            if let Some(st) = tab.backend.with_atlases(|atlas, images| renderer.render(tex, target, &list, atlas, images)) {
                stats.quads += st.quads;
                stats.runs += st.runs;
                stats.passes += st.passes;
                stats.submits += st.submits;
                stats.instance_bytes += st.instance_bytes;
                stats.atlas_bytes += st.atlas_bytes;
                stats.upload_skipped &= st.upload_skipped;
                stats.gpu_ms = st.gpu_ms.or(stats.gpu_ms);
            }
        }
        // Told before the present, so the compositor's frame callback is
        // what paces the next redraw. Without it a Wayland window presented
        // faster than the compositor took frames, and FIFO paced it instead
        // by blocking `get_current_texture`: 419 frames of 1043 waited over
        // 5 ms there, 9.4 s of a 12.5 s window drag (2026-10-13), with the
        // configures of the drag queued behind them.
        self.window.pre_present_notify();
        renderer.queue().present(frame);
        // Still moving? Ask for the next frame here, not on a timer.
        //
        // A deadline of `now + 16 ms` is armed at the *start* of a paint,
        // and the present at the end of it waits for the display. By the
        // time this returns, the deadline is already in the past, so the
        // loop asked for the frame again, and again, and the one it got
        // landed on the refresh after the one it wanted: 34 frames of 60
        // with a page sliding, and six hundred passes a second to get them
        // (measured on a 60 Hz screen, 2026-09-14). Asking now hands the
        // pacing to the compositor's own frame callback, which is the
        // clock an animation should be keeping anyway.
        //
        // Only for a frame that is due within a refresh: a caret's blink is
        // half a second away and a spin asks for thirty a second, and
        // neither wants to be woken sixty times for it.
        let by_now = crate::time::Instant::now();
        let soon = self.tabs.get(self.active).and_then(|t| t.backend.next_frame_at()).is_some_and(|at| at.saturating_duration_since(by_now) <= std::time::Duration::from_millis(20));
        if soon {
            self.window.request_redraw();
        }
        crate::driver::trace(|| {
            format!(
                "frame: {}layout+paint {:.1} ms, acquire {:.1} ms, render+present {:.1} ms, {} quads in {} runs, {} passes, {} submits, uploaded {} B instances + {} B atlas{}{}",
                if resized { format!("resize {resize_ms:.1} ms, ") } else { String::new() },
                painted.as_secs_f64() * 1e3,
                acquire_ms,
                t0.elapsed().as_secs_f64() * 1e3 - painted.as_secs_f64() * 1e3 - acquire_ms,
                stats.quads,
                stats.runs,
                stats.passes,
                stats.submits,
                stats.instance_bytes,
                stats.atlas_bytes,
                if stats.upload_skipped { " (the same lists again)" } else { "" },
                stats.gpu_ms.map_or(String::new(), |ms| format!(", gpu {ms:.2} ms"))
            )
        });

        if let Some(t) = self.tabs.get_mut(self.active) {
            // A scroll that landed during this paint reports its offset now.
            t.send(landed);
            // A batch may have added a sound, or taken the last one away.
            let proxy = Arc::clone(&self.proxy);
            t.sync_audio(&proxy);
        }
        // Hover settles at paint; so does what the pointer is over.
        self.sync_cursor();
        // A screen reader that is listening gets the tree as painted; one
        // that is not costs nothing here. And one that has the tree already
        // is handed nothing new: the driver says whether the tree, its boxes
        // or the focus moved since the serial the adapter was given, and a
        // frame that only turned a spinner or blinked a caret did not.
        #[cfg(has_a11y)]
        if let (Some(a), Some(t)) = (&mut self.access, self.tabs.get_mut(self.active)) {
            let backend = &mut t.backend;
            let seen = &mut self.access_seen;
            let tab = t.id;
            a.update_if_active(|| {
                let since = seen.filter(|(id, _, _)| *id == tab).map_or(0, |(_, serial, _)| serial);
                match backend.access_tree_since(since) {
                    Some((serial, snap)) => {
                        *seen = Some((tab, serial, snap.focus));
                        crate::a11y::to_update(&snap)
                    }
                    None => crate::a11y::unchanged(seen.map_or(0, |(_, _, focus)| focus)),
                }
            });
        }
    }

    /// An assistive technology's request, turned into what a keyboard user
    /// could do: focus, or focus and press. It reaches the active tab only.
    #[cfg(has_a11y)]
    pub(super) fn access_event(&mut self, event: accesskit_winit::Event) {
        use accesskit_winit::WindowEvent as A;
        let active = self.active;
        match event.window_event {
            A::InitialTreeRequested => {
                if let (Some(a), Some(t)) = (&mut self.access, self.tabs.get_mut(active)) {
                    let backend = &mut t.backend;
                    let seen = &mut self.access_seen;
                    let tab = t.id;
                    a.update_if_active(|| {
                        // Whole, whatever was sent before: the adapter asking
                        // for its first tree has none.
                        let (serial, snap) = backend.access_tree_since(0).unwrap_or((0, crate::a11y::AccessSnapshot { nodes: Vec::new(), focus: 0, scale: 1.0 }));
                        *seen = Some((tab, serial, snap.focus));
                        crate::a11y::to_update(&snap)
                    });
                }
            }
            A::ActionRequested(req) => {
                let Some(t) = self.tabs.get_mut(active) else { return };
                // 03 §6: focus, click, and the two custom moves. AccessKit has
                // no drag vocabulary — ARIA deprecated `grabbed` and
                // `dropeffect`, and nothing replaced them — so a move arrives
                // as the custom action the node offered, by the index it was
                // published under.
                let out = match req.action {
                    accesskit::Action::Click => t.backend.access_action(req.target_node.0, 1),
                    accesskit::Action::Focus => t.backend.access_action(req.target_node.0, 0),
                    accesskit::Action::CustomAction => match req.data {
                        Some(accesskit::ActionData::CustomAction(i @ (2 | 3))) => t.backend.access_action(req.target_node.0, i as u8),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                t.send(out);
                if t.backend.needs_redraw() {
                    self.window.request_redraw();
                }
            }
            A::AccessibilityDeactivated => {}
        }
    }

    /// The desktop changed its palette. One wake can stand for several
    /// changes, so the flag is cleared before the read, not after.
    pub(super) fn theme_wake(&mut self) {
        crate::driver::trace(|| "desktop theme wake".into());
        self.theme_pending.store(false, std::sync::atomic::Ordering::SeqCst);
        #[cfg(has_desktop_theme)]
        self.follow_desktop_theme();
        // A desktop with no palette to publish can still have changed its
        // mind about light and dark — that is what the portal's
        // `SettingChanged` is — and `follow_desktop_theme` has nothing to
        // compare in that case and returns having done nothing.
        if let Some(m) = platform_mode(&self.window) {
            self.follow_platform_mode(m);
        }
    }

    /// One event for this window. `false` when it should close.
    pub(super) fn event(&mut self, renderer: &mut eui_render::Renderer, event: WindowEvent) -> bool {
        #[cfg(has_a11y)]
        if let Some(a) = &mut self.access {
            a.process_event(&self.window, &event);
        }
        // The window's own units: what the chrome is drawn and clicked in,
        // and what winit hands out. The page's are these divided by its
        // zoom, which is what `to_app` below is for.
        let scale = self.scale();
        let zoom = self.zoom();
        let top = self.chrome.as_ref().map_or(0.0, |(c, _)| c.content_top());
        // A move waits for the next event that is not one (`pending_move`);
        // a frame is such an event, so what it draws has seen the pointer
        // where it is.
        if !matches!(event, WindowEvent::CursorMoved { .. }) {
            self.flush_move();
        }
        match event {
            WindowEvent::CloseRequested => return false,
            WindowEvent::RedrawRequested => self.redraw(renderer),
            // Uncovered: draw what the window has, because the frames asked
            // for while it was covered were never drawn. wgpu's Metal backend
            // hands out no texture while macOS calls the window occluded
            // (`CurrentSurfaceTexture::Occluded` below), and macOS still calls
            // it that for a moment after `set_visible(true)` — so the first
            // frame of every window was thrown away there, and with nothing
            // else asking, the window stayed empty until it was clicked or
            // resized. The same for one brought back from the Dock.
            WindowEvent::Occluded(false) => self.window.request_redraw(),
            // Kept, not acted on. A compositor sends a configure for every
            // step of a drag — 73 a second, measured on Hyprland — and each
            // one that is laid out before the next arrives is a whole tree
            // walked for a picture nobody sees. Only the last size before a
            // frame is real, so the work is moved to the frame.
            WindowEvent::Resized(size) => {
                self.pending_resize = Some(size);
                self.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let size = self.window.inner_size();
                let scale = scale_factor as f32;
                if let Some((c, _)) = &mut self.chrome {
                    c.resized(size.width as f32 / scale, size.height as f32 / scale, scale);
                }
                let (cw, ch) = self.content_size();
                self.send_to_tab(Input::Resized(cw, ch, scale * zoom));
            }
            // Spec 03 §3.2, the drop half. winit reports a file over the
            // window without telling us where — no platform gives a
            // position with these — so the last pointer we saw is the
            // position, which is what it is on every desktop that has a
            // pointer at all. The chrome strip takes none of it: a file
            // let go over the address bar is not for the page.
            WindowEvent::HoveredFile(_) => {
                // One of these per file, and only on entering the window:
                // no backend sends another as the hand moves. So this is
                // where the poll starts, and `serve_hover` is what keeps
                // the zone lit under the file rather than lit wherever it
                // first crossed the edge.
                let live = self.platform_pointer();
                // Armed only where there is something to poll. X11 keeps
                // the old behaviour — the zone lights where the pointer
                // last was and stays there — because winit discards the
                // `XdndPosition` that would fix it and there is no second
                // way to ask.
                self.hovering = live.is_some();
                self.hover_at = live;
                let at = live.or(self.pointer_at).and_then(|(x, y)| Self::page_point(x, y, top, zoom));
                self.files_dragged(at);
            }
            WindowEvent::HoveredFileCancelled => {
                self.hovering = false;
                self.hover_at = None;
                self.files_dragged(None);
            }
            WindowEvent::DroppedFile(path) => {
                // One event per file, so one call per file: a hand that
                // let go of six gives six of these, and each is a whole
                // arrival — an id, an event and its own bytes.
                // Windows sends no `DragLeave` after a drop and macOS's
                // exit is not promised either, so the poll is stopped
                // here rather than waited on.
                self.hovering = false;
                self.hover_at = None;
                let at = self.pointer_from_platform().and_then(|(x, y)| Self::page_point(x, y, top, zoom));
                if let Some(at) = at {
                    self.file_dropped_at(at, path);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32 / scale, position.y as f32 / scale);
                self.pointer_at = Some((x, y));
                if y < top {
                    // Over the chrome: the application is told the pointer
                    // left, so it does not keep a hover lit under a strip
                    // it cannot see.
                    if self.pointer_in_app {
                        self.pointer_in_app = false;
                        self.send_to_tab(Input::PointerOut);
                    }
                    self.chrome_input(Input::PointerMove(x, y), renderer);
                } else {
                    self.pointer_in_app = true;
                    let (x, y) = Self::to_app(x, y, top, zoom);
                    self.send_to_tab(Input::PointerMove(x, y));
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // The fourth button is a back, not a press on a node: 06 §1
                // defines buttons 0, 1 and 2 and nothing else, so widening
                // `pointer_down` to carry this would be inventing a button
                // the protocol does not have.
                if button == MouseButton::Back {
                    if state == ElementState::Pressed {
                        self.back();
                    }
                    return true;
                }
                let b = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    _ => return true,
                };
                let down = state == ElementState::Pressed;
                let i = if down { Input::PointerDown(b) } else { Input::PointerUp(b) };
                if self.pointer_in_app {
                    // A press in the application takes the keyboard back
                    // from the address bar and the find bar, as clicking a
                    // page does.
                    if down {
                        if let Some((c, _)) = &mut self.chrome {
                            c.leave_address();
                            c.leave_find_focus();
                        }
                    }
                    self.send_to_tab(i);
                } else {
                    return self.chrome_input(i, renderer);
                }
            }
            // Spec 06 §5: contacts become the pointer. The window decides
            // only which half of itself the gesture belongs to; what it
            // *is* — a tap, a drag, a scroll — is the driver's to work out,
            // because it turns on whether the node under the finger asked
            // to hear moves, and only the driver knows the tree.
            WindowEvent::Touch(t) => {
                use winit::event::TouchPhase as P;
                let (x, y) = (t.location.x as f32 / scale, t.location.y as f32 / scale);
                // A gesture belongs for its whole length to the half it
                // started in: a finger that begins on the tab strip and
                // slides into the page is still pressing a tab.
                if matches!(t.phase, P::Started) {
                    self.pointer_in_app = y >= top;
                    // A touch in the page takes the keyboard back from the
                    // address bar and the find bar, as a click does.
                    if self.pointer_in_app {
                        if let Some((c, _)) = &mut self.chrome {
                            c.leave_address();
                            c.leave_find_focus();
                        }
                    }
                }
                if !self.pointer_in_app {
                    // The chrome has no gestures — a tab is pressed and
                    // released — so the pointer events it already
                    // understands are the whole of it.
                    return match t.phase {
                        P::Started => self.chrome_input(Input::PointerMove(x, y), renderer) && self.chrome_input(Input::PointerDown(0), renderer),
                        P::Moved => self.chrome_input(Input::PointerMove(x, y), renderer),
                        P::Ended => self.chrome_input(Input::PointerUp(0), renderer),
                        P::Cancelled => true,
                    };
                }
                self.pointer_at = Some((x, y));
                let (x, y) = Self::to_app(x, y, top, zoom);
                self.send_to_tab(match t.phase {
                    P::Started => Input::TouchDown(t.id, x, y),
                    P::Moved => Input::TouchMove(t.id, x, y),
                    P::Ended => Input::TouchUp(t.id, x, y),
                    P::Cancelled => Input::TouchCancel(t.id),
                });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                crate::driver::trace(|| format!("raw wheel {delta:?}"));
                // A pixel delta is a finger on a trackpad: it has moved a
                // distance on the glass, and the page should move the same
                // distance whatever it is drawn at, so it is divided by the
                // zoom of the half it lands in. A line delta is a notch,
                // which asks for a *line* — and a line of a zoomed page is
                // taller, so it is not divided. Built inside the branch
                // because the chrome is never zoomed.
                let scale = if self.pointer_in_app { scale * zoom } else { scale };
                let i = match delta {
                    MouseScrollDelta::LineDelta(x, y) => Input::WheelStep(-x, -y),
                    MouseScrollDelta::PixelDelta(p) => Input::Wheel(-p.x as f32 / scale, -p.y as f32 / scale),
                };
                if self.pointer_in_app {
                    self.send_to_tab(i);
                } else {
                    return self.chrome_input(i, renderer);
                }
            }
            // The chords below are the *window's*, not the page's, and which
            // modifier carries them is a platform's own business. On a Mac
            // they are Command's: Control there belongs to the application,
            // and a terminal drawn in a page needs it — `Ctrl+W` is a word,
            // not a window, and `Option+Left` is a word, not a page. Taking
            // those on macOS made an embedded terminal unusable for exactly
            // the keys a terminal is used with.
            WindowEvent::ModifiersChanged(m) => {
                let s = m.state();
                // OR-ed with the keys held, not replaced by what the
                // compositor reports: see `held`.
                self.modifiers = u32::from(s.shift_key()) | (u32::from(s.control_key()) << 1) | (u32::from(s.alt_key()) << 2) | (u32::from(s.super_key()) << 3) | self.held;
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let down = event.state == ElementState::Pressed;
                // The modifier keys are read off the key events too, not
                // only off `ModifiersChanged`. On Wayland under Hyprland
                // the change arrives *after* the key it applies to often
                // enough to matter: `EUI_TRACE=1` showed `Alt` pressed, then
                // `ArrowDown · mods 0`, then the same chord a moment later
                // with `mods 4` — the same Option+↓ walked the workspaces
                // one time and scrolled the terminal's history the next.
                // A press sets the bit before the next key is read and a
                // release clears it; `ModifiersChanged`, when it comes, says
                // the same thing.
                if let Key::Named(m) = &event.logical_key {
                    let bit = match m {
                        NamedKey::Shift => 0b0001,
                        NamedKey::Control => 0b0010,
                        NamedKey::Alt | NamedKey::AltGraph => 0b0100,
                        NamedKey::Super | NamedKey::Meta => 0b1000,
                        _ => 0,
                    };
                    if bit != 0 && down {
                        self.held |= bit;
                        self.modifiers |= bit;
                        if !self.held_by.contains(&(event.physical_key, bit)) {
                            self.held_by.push((event.physical_key, bit));
                        }
                    }
                }
                // A release clears what *that key* set when it went down,
                // whatever it is called now; and a modifier released under
                // its own name clears its bit, as before.
                if !down {
                    let mut gone = match &event.logical_key {
                        Key::Named(NamedKey::Shift) => 0b0001,
                        Key::Named(NamedKey::Control) => 0b0010,
                        Key::Named(NamedKey::Alt | NamedKey::AltGraph) => 0b0100,
                        Key::Named(NamedKey::Super | NamedKey::Meta) => 0b1000,
                        _ => 0,
                    };
                    for (_, bit) in self.held_by.iter().filter(|(k, _)| *k == event.physical_key) {
                        gone |= bit;
                    }
                    self.held_by.retain(|(k, _)| *k != event.physical_key);
                    // Another key still holding the same bit (both Shifts
                    // down) keeps it.
                    let still: u32 = self.held_by.iter().fold(0, |acc, (_, b)| acc | b);
                    gone &= !still;
                    self.held &= !gone;
                    self.modifiers &= !gone;
                }
                // What the key types, from the keyboard state this window
                // keeps itself (`eui-wayland`'s `Keys`, on Wayland; `None`
                // anywhere else). Every key goes through it, modifiers
                // included, because the state is *moved by the keys*: a
                // Shift it never saw pressed is a Shift it never applies.
                // That is the point of it. winit's `text` below is filled
                // from a state winit moves only on `ModifiersChanged`, and
                // under Hyprland that arrives after the key it applies to
                // — `held` repaired the bitset, but a fast `Shift`+`1` still
                // went out *named* `1`, and a terminal writes the name.
                #[cfg(target_os = "linux")]
                let typed: Option<String> = self.keys.as_mut().and_then(|k| crate::scancode::scancode_of(event.physical_key).and_then(|s| k.typed(s, down, event.repeat)));
                #[cfg(not(target_os = "linux"))]
                let typed: Option<String> = None;
                // Only when no control, alt or super is held: with those,
                // the character is the control byte or nothing, and the
                // letter is what a chord is named by. Empty is a modifier,
                // a dead key mid-sequence, or a key that types nothing —
                // all of which winit's own answer is left to.
                let typed = typed.filter(|t| !t.is_empty() && self.modifiers & 0b1110 == 0);
                // 06 §1's `key` is the W3C key value, and for a printable
                // that value is **what was typed** — `A` for Shift+a, `é`
                // for a dead key and an e. winit's `logical_key` is not
                // always that: on some backends and layouts it is the
                // unshifted character, so an application reading key names
                // (a terminal, an editor — anything 03 §3.1's `typing` is
                // for, which is told in the same breath that it will never
                // receive `text_input`) saw every capital arrive lowercase
                // and every composed character not arrive at all.
                //
                // `text` is only consulted when no control, alt or super is
                // held: with those, `text` is the control byte or nothing,
                // and the letter is what a chord is named by.
                let name = match &event.logical_key {
                    Key::Named(n) => named(*n),
                    Key::Character(c) => match (&typed, &event.text) {
                        (Some(typed), _) => typed.clone(),
                        (None, Some(typed)) if self.modifiers & 0b1110 == 0 && !typed.is_empty() => typed.to_string(),
                        // No text with the event — a repeat, or a backend
                        // that only fills it on the first press — so the
                        // shift has to be applied here or a held key types
                        // `Aaaa`. Only for a single character, and only
                        // when the layout's own uppercase is a single
                        // character too: `ß` uppercases to `SS`, which is
                        // not a key name.
                        _ if self.modifiers & 0b0001 != 0 && self.modifiers & 0b1110 == 0 => {
                            let said = c.to_string();
                            let up: String = said.to_uppercase();
                            if said.chars().count() == 1 && up.chars().count() == 1 {
                                up
                            } else {
                                said
                            }
                        }
                        _ => c.to_string(),
                    },
                    _ => return true,
                };
                // `EUI_TRACE=1`: every key as the window saw it, with the
                // repeat flag winit gave it. A page that receives six
                // hundred `ArrowDown` in twenty seconds is either a held key
                // or a repeat the backend never stopped, and from the
                // server's log the two are the same line; this one says
                // which, and whether the release ever arrived.
                // `state`: the modifiers this window's own keyboard state has
                // in force, xkbcommon's mask — 1 Shift, 2 Caps Lock, 4
                // Control, 8 Alt — so a capital that came out small says
                // whether it was the Shift or a lock.
                #[cfg(target_os = "linux")]
                let state = self.keys.as_mut().and_then(|k| k.mods());
                #[cfg(not(target_os = "linux"))]
                let state: Option<u32> = None;
                crate::driver::trace(|| {
                    format!(
                        "key {name} · down {down} · repeat {} · mods {} · xkb {} · state {}",
                        event.repeat,
                        self.modifiers,
                        typed.as_deref().unwrap_or("-"),
                        state.map_or("-".to_owned(), |m| m.to_string())
                    )
                });
                // Going back (06 §1.3). The window takes it before the
                // application hears a keystroke, because 08 §7 says an
                // application never sees one it did not ask for, and
                // `BrowserBack` would otherwise reach it as a key named
                // after a browser this client is not.
                //
                // On Android the system back arrives here and nowhere else:
                // winit maps `KEYCODE_BACK` to `NamedKey::BrowserBack` and
                // reports the event **handled**, so the platform's own
                // "leave the app" is already suppressed by the time this
                // runs. A session that does not take back therefore has to
                // be let go of deliberately, or there is no way out of the
                // application at all.
                // …and the page is asked first about the chord, though not
                // about the button: `BrowserBack` is a button that means one
                // thing, while `Alt+←` is a key an application may have
                // claimed (03 §3.1) — a terminal walks its tabs with it.
                let chord_back = name == "ArrowLeft" && self.modifiers & BACK_MOD != 0 && !self.tabs.get(self.active).is_some_and(|t| t.backend.claims_left());
                if down && (name == "BrowserBack" || chord_back) {
                    if self.back() {
                        return true;
                    }
                    if name == "BrowserBack" {
                        request_exit();
                        return true;
                    }
                }
                // Escape leaves the address bar when editing it, or closes the
                // find-in-page bar while its input has focus (so Escape still
                // reaches page dialogs/fields after clicking into the page).
                if down && name == "Escape" && !self.showing_blank() {
                    if self.chrome.as_ref().is_some_and(|(c, _)| c.is_editing_address()) {
                        if let Some((c, _)) = &mut self.chrome {
                            c.leave_address();
                        }
                        self.rebuild_chrome();
                        return true;
                    }
                    if self.chrome.as_ref().is_some_and(|(c, _)| c.is_find_focused()) {
                        return self.chrome_action(crate::chrome::Action::FindClose, renderer);
                    }
                }
                // Ctrl/⌘ +, − and 0: the zoom of the page below. The shell's
                // own, like the two below it, and never the application's.
                //
                // No `self.chrome.is_some()` guard, unlike those: a window
                // opened straight onto one address has no strip but is
                // still a page somebody may find too small.
                //
                // `=` and `_` are not padding. On a US layout `+` is
                // Shift+`=` and `−` is unshifted, so what arrives is `=`
                // as often as `+`; every browser accepts both, and a
                // person who holds Shift gets `_`. The release is left to
                // fall through to the page, as Ctrl+T's and Ctrl+W's are.
                if down && self.modifiers & SHELL_MOD != 0 && self.modifiers & 0b0001 == 0 {
                    match name.as_str() {
                        "+" | "=" => return self.set_zoom(zoom_step(self.zoom(), true)),
                        "-" | "_" => return self.set_zoom(zoom_step(self.zoom(), false)),
                        "0" => return self.set_zoom(1.0),
                        _ => {}
                    }
                }
                // Ctrl+T, Ctrl+W: the shell's own, and never the
                // application's — a page must not be able to eat them.
                if down && self.chrome.is_some() && self.shell_chord() {
                    match name.as_str() {
                        "t" | "T" => {
                            return self.chrome_action(crate::chrome::Action::NewTab, renderer);
                        }
                        "w" | "W" => {
                            return self.close_tab(self.active);
                        }
                        _ => {}
                    }
                }
                // 03 §3.7: Ctrl+F / ⌘+F opens the find-in-page bar (unless a
                // focused node claimed `f`), and F3 / Shift+F3 steps matches.
                if down && self.chrome.is_some() && !self.showing_blank() {
                    if self.modifiers & SHELL_MOD != 0 && self.modifiers & 0b0001 == 0 && matches!(name.as_str(), "f" | "F") {
                        let claimed = self.tabs.get(self.active).is_some_and(|t| t.backend.claims_find());
                        if !claimed {
                            if let Some((c, _)) = &mut self.chrome {
                                c.open_find();
                            }
                            self.rebuild_chrome();
                            return true;
                        }
                    }
                    if name == "F3" && self.chrome.as_ref().is_some_and(|(c, _)| c.is_finding()) {
                        return self.chrome_action(crate::chrome::Action::FindStep(self.modifiers & 1 == 0), renderer);
                    }
                }
                // While an empty tab or the address bar has focus, the keys
                // are the chrome's.
                let to_chrome = self.chrome_has_keys();
                if down && self.modifiers & 0b1110 == 0 {
                    // The window's own reading first, for the reason above:
                    // a field is as wrong about a fast `Shift`+`1` as a
                    // terminal is.
                    let text = typed.clone().or_else(|| event.text.as_ref().map(ToString::to_string));
                    if let Some(text) = text {
                        if types_text(&event.logical_key) {
                            let i = Input::Text(text);
                            if to_chrome {
                                self.chrome_input(i, renderer);
                            } else {
                                self.send_to_tab(i);
                            }
                        }
                    }
                }
                // Ctrl+V / ⌘V: the person's own clipboard into the field they
                // are editing. The window reads it; the driver never can.
                //
                // The address bar is a field like any other. It was excluded
                // here, which made the one field a person meets before any
                // application has loaded the one field they could not paste
                // an address into.
                //
                // Whether a paste lands is the driver's to say: it drops
                // one that reaches no editable field, and never reports
                // it. The window used to decide instead, by asking
                // whether an input method had somewhere to sit -- which
                // wants the focused field to have a box *this frame*, so
                // a field focused but not laid out refused the paste with
                // no way of knowing why.
                #[cfg(has_clipboard)]
                if down && self.shell_chord() && (name == "v" || name == "V") {
                    let text = self.clipboard().and_then(|c| c.get_text().ok());
                    crate::driver::trace(|| {
                        format!("paste: modifiers {:04b}, {} chars, to the {}", self.modifiers, text.as_ref().map_or(0, String::len), if to_chrome { "address bar" } else { "page" })
                    });
                    if let Some(text) = text {
                        if to_chrome {
                            if !self.chrome_input(Input::Paste(text), renderer) {
                                return false;
                            }
                        } else {
                            self.send_to_tab(Input::Paste(text));
                        }
                    }
                }
                let i = Input::Key { key: name, modifiers: self.modifiers, down };
                if to_chrome {
                    return self.chrome_input(i, renderer);
                }
                self.send_to_tab(i);
            }
            WindowEvent::Ime(Ime::Preedit(text, _)) => self.send_to_tab(Input::ImePreedit(text)),
            WindowEvent::Ime(Ime::Commit(text)) => self.send_to_tab(Input::ImeCommit(text)),
            WindowEvent::CursorLeft { .. } => {
                self.pointer_at = None;
                self.pointer_in_app = false;
                self.send_to_tab(Input::PointerOut);
                self.chrome_input(Input::PointerOut, renderer);
            }
            WindowEvent::Focused(false) => {
                // Whatever was held, its release goes to somebody else now.
                self.held = 0;
                self.held_by.clear();
                self.send_to_tab(Input::Unfocused)
            }
            // Its twin was ignored until `location` arrived: nothing the
            // client did cared that the window had come back, and now
            // something does (06 §3).
            WindowEvent::Focused(true) => self.send_to_tab(Input::Refocused),
            WindowEvent::ThemeChanged(t) => self.set_mode(t),
            _ => {}
        }
        true
    }

    /// Whether the keyboard belongs to the chrome: an empty tab, whose page
    /// is the chrome's own, or an address bar being edited.
    pub(super) fn chrome_has_keys(&self) -> bool {
        self.tabs.is_empty() || self.chrome.as_ref().is_some_and(|(c, _)| c.holds_keys())
    }

    /// An input for the chrome, and whatever it turned out to mean.
    /// `false` when the window should close.
    pub(super) fn chrome_input(&mut self, i: Input, renderer: &eui_render::Renderer) -> bool {
        let Some((c, _)) = &mut self.chrome else { return true };
        let actions = c.input(i);
        let redraw = c.needs_redraw();
        // A copy or a cut out of the address bar. The window owns the
        // clipboard on both sides: the chrome asks, it never reaches it.
        #[cfg(has_clipboard)]
        {
            let copied = c.take_clipboard();
            if let Some(text) = copied {
                if let Some(clip) = self.clipboard() {
                    let _ = clip.set_text(text);
                }
            }
        }
        if redraw {
            self.window.request_redraw();
        }
        self.sync_cursor();
        for a in actions {
            if !self.chrome_action(a, renderer) {
                return false;
            }
        }
        true
    }

    /// The platform took the native window away — Android does this every
    /// time the application goes to the background. The surface it was
    /// drawing into is gone with it, so it is dropped here rather than
    /// discovered dead at the next frame, and the finger that was on the
    /// glass is told the gesture ended: nothing else will ever say so.
    pub(super) fn suspend(&mut self, renderer: &eui_render::Renderer) {
        if self.surface.is_none() {
            return;
        }
        crate::driver::trace(|| "suspended: the surface goes".into());
        // The input goes with the window: a finger on the glass will never
        // be seen to lift, and a press left outstanding is a button that
        // fires when the application comes back. `Unfocused` is the right
        // word for it — the window cannot name the contact, only say that
        // it no longer has the input.
        self.send_to_tab(Input::Unfocused);
        self.pointer_at = None;
        self.pointer_in_app = false;
        // A frame may still be in flight; the surface must not go under it.
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
        self.surface = None;
    }

    /// The native window came back. A new surface is made from the same
    /// instance and configured as the old one was, and the window is asked
    /// to redraw: nothing else will ask, because from the application's
    /// side nothing happened.
    pub(super) fn resume(&mut self, shared: &Shared) {
        if self.surface.is_some() {
            return;
        }
        let surface = match shared.instance.create_surface(Arc::clone(&self.window)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("eui: cannot make the surface again after a suspend: {e}");
                return;
            }
        };
        if !shared.adapter.is_surface_supported(&surface) {
            eprintln!("eui: the surface this window came back with is not supported by the adapter it opened on");
            return;
        }
        // The window may have been resized, or turned, while it was away.
        let size = self.window.inner_size();
        self.config.width = size.width.max(1);
        self.config.height = size.height.max(1);
        // A new surface need not advertise the format the old one took.
        let caps = surface.get_capabilities(&shared.adapter);
        if !caps.formats.contains(&self.config.format) {
            if let Some(f) = caps.formats.iter().copied().find(wgpu::TextureFormat::is_srgb).or_else(|| caps.formats.first().copied()) {
                self.config.format = f;
            }
        }
        surface.configure(shared.renderer.device(), &self.config);
        self.surface = Some(surface);
        let scale = self.scale();
        if let Some((c, _)) = &mut self.chrome {
            c.resized(size.width as f32 / scale, size.height as f32 / scale, scale);
        }
        let (cw, ch) = self.content_size();
        self.send_to_tab(Input::Resized(cw, ch, self.app_scale()));
        self.window.request_redraw();
        crate::driver::trace(|| "resumed: a new surface".into());
    }

    /// Take this window down, in the order the platforms insist on.
    ///
    /// Not left to the drop glue: that runs in field order, which puts the
    /// window first, and both of the steps below have to happen while it is
    /// still alive.
    pub(super) fn close(self, renderer: &eui_render::Renderer) {
        #[cfg(all(has_a11y, target_os = "linux"))]
        let Shell { window, surface, tabs, access, dnd, .. } = self;
        #[cfg(all(has_a11y, not(target_os = "linux")))]
        let Shell { window, surface, tabs, access, .. } = self;
        #[cfg(all(not(has_a11y), target_os = "linux"))]
        let Shell { window, surface, tabs, dnd, .. } = self;
        #[cfg(all(not(has_a11y), not(target_os = "linux")))]
        let Shell { window, surface, tabs, .. } = self;
        // The thread holds this window's `wl_surface` pointer and reads it
        // on every event the compositor sends. Stopped and joined here,
        // before the window it points into can go — and before the tabs,
        // because a drop still in flight would be talking to one.
        #[cfg(target_os = "linux")]
        drop(dnd);
        for t in tabs {
            t.close("the window closed");
        }
        // The adapter holds the window's platform handle and talks to it as
        // it goes; on macOS a window dropped first leaves it calling into a
        // dead view.
        #[cfg(has_a11y)]
        drop(access);
        // Dropping a surface with a frame still in flight is the classic
        // hang. Wait for the device to go idle, let the surface go, and only
        // then the window it was made from.
        let _ = renderer.device().poll(wgpu::PollType::wait_indefinitely());
        drop(surface);
        drop(window);
    }

    /// What this window wants of the loop before it parks: `None` to sleep
    /// until something happens, or the instant it wants to be woken at.
    ///
    /// Only the active tab is ticked. A background application is mounted
    /// and idle — it is not being clicked, and nothing it could animate is
    /// on the glass — so four open tabs cost what one does at rest. A frame
    /// the server sends of its own accord still lands: the transport wakes
    /// the loop and the batch is applied wherever it belongs. What a
    /// background tab does not get is a clock, which is the expensive half.
    pub(super) fn park(&mut self, now: crate::time::Instant) -> Option<crate::time::Instant> {
        let t = self.tabs.get_mut(self.active)?;
        crate::driver::trace(|| format!("about_to_wait: due={:?}", t.backend.next_frame_at().map(|d| d.saturating_duration_since(crate::time::Instant::now()))));
        // A running transition is the only thing that ever wakes the loop by
        // itself; at rest `ControlFlow::Wait` sleeps until the OS or the
        // transport speaks.
        let mut requested = false;
        if t.backend.tick(now) {
            self.window.request_redraw();
            requested = true;
        }
        // A frame already due does not park the loop. It used to: `Wait`
        // sleeps until the OS or the transport speaks, and when the driver
        // said a frame was due *now* while `tick` had not yet agreed — the
        // two read their own clocks, and in the sandboxed configuration the
        // worker's answer is a round trip behind — nothing was scheduled
        // and nothing asked for a redraw. The loop then slept until the
        // next pointer event, which is why an animation ran only while the
        // mouse moved and stopped the moment it was still. Come back in a
        // millisecond instead: it costs a wake-up while a frame is pending
        // and nothing at all at rest, where `next_frame_at` is `None`.
        //
        // But once a redraw *has* been asked for, the frame is the OS's to
        // deliver, at its display's pace, and the due time — which the
        // paint will move on — says nothing until then. Polling it every
        // millisecond meanwhile was a thousand wake-ups a second on macOS,
        // where the redraw comes with the next display refresh rather
        // than at once: a spinner alone kept a core a fifth busy.
        //
        // That last paragraph assumes something it does not say: that the
        // loop passes through here *again* once the redraw is delivered, and
        // re-arms then. True on Linux, and on Android, whose backend forces a
        // zero timeout when a redraw was asked for during `AboutToWait`. On
        // **iOS it is false**: `AboutToWait` is the last event of a pass.
        // winit's UIKit backend dispatches the queued redraws, then
        // `AboutToWait`, then parks the waker at `f64::MAX`
        // (`ios/app_state.rs`, `events_cleared_transition`). The redraw asked
        // for here is honoured — CoreAnimation's commit observer calls
        // `drawRect:` later in the same pass — but nothing comes back to read
        // the deadline that paint sets, so a window that threw its own away
        // paints one more frame and then sleeps for ever. Which is exactly
        // what an iOS spinner did: one frame, then still.
        //
        // Nor can it fall through to the arms below. `tick` has already taken
        // `next_due` by the time this runs, so `due` is `None` here and there
        // is no deadline left to return. Come back and look once the paint
        // has set one, for the same reason and at the same cost as the arm
        // below: a wake-up while a frame is pending, nothing at rest.
        let due = self.tabs.get(self.active).and_then(|t| t.backend.next_frame_at());
        let next = match due {
            _ if requested && cfg!(target_os = "ios") => Some(now + std::time::Duration::from_millis(1)),
            _ if requested => None,
            Some(at) if at > now => Some(at),
            Some(_) => Some(now + std::time::Duration::from_millis(1)),
            None => None,
        };
        // A file held over the window is the one thing here that has to be
        // looked at rather than waited for: winit announces the arrival
        // and then says nothing until the drop, so a loop that parked on
        // `Wait` would leave the zone lit where the file first crossed the
        // edge. This is the only deadline in this function that is not
        // about drawing, and it is armed exactly while a drag is in flight
        // — `HoveredFile` to `DroppedFile`, on the backends that send
        // them, which is never Wayland.
        if self.hovering {
            let poll = now + HOVER_POLL;
            return Some(next.map_or(poll, |at| at.min(poll)));
        }
        next
    }
}

/// How often to ask where a file being dragged has got to.
///
/// Fifty a second: fast enough that the zone lights as the file crosses
/// into it rather than after it, slow enough to be a rounding error beside
/// what the compositor is already doing to drag an icon around. It costs
/// one cursor query per tick while a file is over the window and nothing
/// whatsoever otherwise — `serve_hover` returns at its first line, and
/// `park` arms no deadline.
pub(super) const HOVER_POLL: std::time::Duration = std::time::Duration::from_millis(20);
