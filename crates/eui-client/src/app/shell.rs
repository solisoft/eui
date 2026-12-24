use super::*;

impl Shell {
    pub(in crate::app) fn upload_scenes(renderer: &mut eui_render::Renderer, tab: &mut Tab) {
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
                    match eui_shader::verify(&src) {
                        Ok(_) => {
                            if let Err(e) = renderer.load_shader(hash, &src) {
                                eprintln!("eui: {e}");
                            }
                        }
                        Err(e) => eprintln!("eui: a shader the worker passed was refused here: {e}"),
                    }
                }
            }
        }
    }
}

impl Shell {
    pub(in crate::app) fn inspector_at(&self, x: f32, y: f32, top: f32) -> bool {
        y >= top && self.inspector.as_ref().is_some_and(|(p, _)| !self.showing_blank() && (p.picking || p.contains(x, y - top)))
    }

    /// Open a window, and the applications named in `launches`.
    ///
    /// With `chrome`, the window gets a tab strip and can be given more
    /// applications later; without it, it is the one chromeless window
    /// `eui <url>` and an embedding host have always had.
    ///
    /// `allowed` is what the person granted on the command line, kept for
    /// every tab this window will open rather than only the first.
    pub(in crate::app) fn open(launches: Vec<Launch>, chrome: bool, allowed: u32, event_loop: &ActiveEventLoop, proxy: Proxy, shared: &mut Option<Shared>) -> Option<Self> {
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

        // Vulkan, Metal or DX12 — not GL on a desktop while one of those
        // answers: on Linux a GL instance loads Mesa's gallium and its LLVM
        // (34 MB of the window's 64 MB PSS, measured), for a backend the
        // primary ones make unneeded. Linux falls back to GL only when none
        // gives an adapter (below).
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
                let primary = if cfg!(target_os = "android") { wgpu::Backends::PRIMARY | wgpu::Backends::GL } else { wgpu::Backends::PRIMARY };
                // GL as a second try on Linux, and only there and only
                // second: a machine whose GPU speaks OpenGL and no Vulkan —
                // a virtual machine on virgl, which is what QEMU's 3D
                // virtio-gpu is — has no adapter among the primary ones,
                // and the window would refuse to open. Where Vulkan answers,
                // the GL instance is never made, so the cost above is not
                // paid. `WGPU_BACKEND` (wgpu's own variable) chooses outright.
                let tries: Vec<wgpu::Backends> = match wgpu::Backends::from_env() {
                    Some(forced) => vec![forced],
                    None if cfg!(target_os = "linux") => vec![primary, wgpu::Backends::GL],
                    None => vec![primary],
                };
                let mut found = None;
                let mut last = String::from("no backend to try");
                for backends in tries {
                    // The display is the instance's since wgpu 29, not each
                    // surface's: given once here, from the loop that owns it.
                    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_with_display_handle(Box::new(event_loop.owned_display_handle())) });
                    let surface = match instance.create_surface(Arc::clone(&window)) {
                        Ok(s) => s,
                        Err(e) => {
                            last = format!("cannot create a surface: {e}");
                            continue;
                        }
                    };
                    // The adapter is chosen for the first window's surface,
                    // so it is asked to be compatible with it.
                    match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::LowPower,
                        compatible_surface: Some(&surface),
                        force_fallback_adapter: false,
                        apply_limit_buckets: false,
                    })) {
                        Ok(adapter) => {
                            found = Some((instance, surface, adapter));
                            break;
                        }
                        Err(e) => last = format!("no GPU adapter: {e}"),
                    }
                }
                let Some((instance, surface, adapter)) = found else {
                    eprintln!("eui: {last}");
                    return None;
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
            palette: None,
            preview_width: 0,
            split: None,
            inspector: None,
            inspector_button: None,
            inspector_key: None,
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
    pub(in crate::app) fn scale(&self) -> f32 {
        self.window.scale_factor() as f32
    }

    /// Whether what is held is the window's own modifier *and* whatever else
    /// this platform asks for — see `SHELL_NEEDS_SHIFT`.
    pub(in crate::app) fn shell_chord(&self) -> bool {
        self.modifiers & SHELL_MOD != 0 && (!SHELL_NEEDS_SHIFT || self.modifiers & 0b0001 != 0)
    }

    /// The active tab's zoom, or 1.0 when there is no tab to ask.
    pub(in crate::app) fn zoom(&self) -> f32 {
        self.tabs.get(self.active).map_or(1.0, |t| t.zoom)
    }

    /// Device pixels per logical pixel *as the application is told it*.
    ///
    /// This is the whole of the zoom. Everything downstream — the layout,
    /// the glyph raster, the paint cache key, the `Viewport` the server is
    /// sent — already turns on the scale it is handed, so a page drawn half
    /// again as large is a page told the display is half again as dense.
    pub(in crate::app) fn app_scale(&self) -> f32 {
        self.scale() * self.zoom()
    }

    /// A point in the window's logical px, as the page under the chrome
    /// sees it: the strip's height off the top, then the zoom out of both
    /// axes. The inverse of what `paint.rs` does with the same factor.
    pub(in crate::app) fn to_app(x: f32, y: f32, top: f32, zoom: f32) -> (f32, f32) {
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
    pub(in crate::app) fn pointer_from_platform(&self) -> Option<(f32, f32)> {
        self.platform_pointer().or(self.pointer_at)
    }

    /// The platform's own answer, with no fallback: `None` means there was
    /// nobody to ask, not that the pointer is nowhere.
    ///
    /// The distinction is what decides whether the hover poll is worth
    /// arming. On X11 the answer never comes, so polling for it would be
    /// a wake-up every 20 ms to compare a stale value with itself.
    pub(in crate::app) fn platform_pointer(&self) -> Option<(f32, f32)> {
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
    pub(in crate::app) fn page_point(x: f32, y: f32, top: f32, zoom: f32) -> Option<(f32, f32)> {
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
    pub(in crate::app) fn set_zoom(&mut self, z: f32) -> bool {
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
    pub(in crate::app) fn content_size(&self) -> (f32, f32) {
        let s = self.app_scale();
        let top = self.content_origin() as f32;
        let w = self.pane_width() as f32 / s;
        let h = ((self.config.height as f32 - top) / s).max(1.0);
        (w, h)
    }

    /// Where an application's list starts in the window, in device pixels.
    pub(in crate::app) fn content_origin(&self) -> u32 {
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
    pub(in crate::app) fn showing_blank(&self) -> bool {
        self.chrome.as_ref().is_some_and(|(c, _)| c.is_blank())
    }

    /// Tell the chrome what the tabs look like now, and tell the newly
    /// active application how much room it has.
    pub(in crate::app) fn rebuild_chrome(&mut self) {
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
        self.resize_content();
    }

    /// Open `url` in the active tab, or in a new one if there is none.
    pub(in crate::app) fn open_url(&mut self, url: String, renderer: &eui_render::Renderer) {
        self.go_to(url, renderer, Trail::Push);
    }

    /// Open `url` in the active tab, and what that does to the tab's trail.
    pub(in crate::app) fn go_to(&mut self, url: String, renderer: &eui_render::Renderer, trail: Trail) {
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

    /// A step back or forward through the active tab's trail. Nothing at
    /// either end: the buttons are drawn dim there and this is the guard
    /// behind them.
    pub(in crate::app) fn step(&mut self, back: bool, renderer: &eui_render::Renderer) {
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
    pub(in crate::app) fn close_tab(&mut self, n: usize) -> bool {
        if n >= self.tabs.len() {
            return true;
        }
        self.tabs.remove(n).close("closed");
        if self.tabs.is_empty() {
            return false;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.rebuild_chrome();
        true
    }

    /// Act on what the chrome said a click meant.
    pub(in crate::app) fn chrome_action(&mut self, a: crate::chrome::Action, renderer: &eui_render::Renderer) -> bool {
        use crate::chrome::Action as A;
        match a {
            A::Select(n) if n < self.tabs.len() => {
                if self.side_index() == Some(n) {
                    self.split = self.tabs.get(self.active).map(|t| t.id);
                }
                self.active = n;
                self.rebuild_chrome();
            }
            A::Select(_) => {}
            A::Close(n) => return self.close_tab(n),
            A::NewTab => {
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
        }
        true
    }

    /// Hand the palette the window is already following to one tab.
    ///
    /// [`Self::follow_desktop_theme`] only acts when the desktop *changed*,
    /// so a tab opened afterwards would never hear the colours at all.
    #[cfg(has_desktop_theme)]
    pub(in crate::app) fn theme_one(&mut self, at: usize) {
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
    pub(in crate::app) fn theme_one(&mut self, _at: usize) {}

    /// Follow the desktop's palette (05 §5): read it, hand it to every tab
    /// and to the chrome if it changed, and say so once.
    #[cfg(has_desktop_theme)]
    pub(in crate::app) fn follow_desktop_theme(&mut self) {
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
    pub(in crate::app) fn launcher_entry(&mut self, adding: bool) {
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
    pub(in crate::app) fn installed_wake(&mut self) {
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
    pub(in crate::app) fn sync_cursor(&mut self) {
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
    pub(in crate::app) fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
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
    pub(in crate::app) fn pump(&mut self) {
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
            redraw |= wants && (i == active || self.split == Some(t.id));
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
    pub(in crate::app) fn serve_links(&mut self, now: crate::time::Instant) -> Option<crate::time::Instant> {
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
    pub(in crate::app) fn serve_files(&mut self) {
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
    pub(in crate::app) fn serve_midi(&mut self) {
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
    pub(in crate::app) fn serve_location(&mut self, i: usize) {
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
    pub(in crate::app) fn start_scan(&mut self, i: usize, ask: crate::driver::NfcAsk) {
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
    pub(in crate::app) fn open_dialog(&mut self, i: usize, ask: FileAsk, proxy: &Proxy) {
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
    pub(in crate::app) fn dialog_answered(&mut self, i: usize, answer: Dialog, proxy: &Proxy) {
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
    pub(in crate::app) fn pump_uploads(&mut self, i: usize) {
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
    pub(in crate::app) fn pump_writes(&mut self, i: usize) {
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
    pub(in crate::app) fn files_dragged(&mut self, at: Option<(f32, f32)>) {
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
    pub(in crate::app) fn drain_drops(&mut self) {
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
    pub(in crate::app) fn serve_hover(&mut self) {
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
    pub(in crate::app) fn file_dropped_at(&mut self, at: (f32, f32), path: std::path::PathBuf) {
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
}
