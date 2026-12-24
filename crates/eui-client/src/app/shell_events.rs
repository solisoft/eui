use super::*;

impl Shell {
    /// Hand a back to the page, and say whether it took it (06 §1.3).
    ///
    /// Asked of `Status` rather than of the driver, so the question does not
    /// cross the worker pipe on every keystroke — which is the whole reason
    /// that struct exists.
    ///
    /// `false` means the page has nowhere to go back to, and the caller then
    /// does whatever the platform would have: nothing on a desktop, and
    /// leaving the application on a phone.
    pub(in crate::app) fn back(&mut self) -> bool {
        let Some(t) = self.tabs.get_mut(self.active) else { return false };
        if !t.backend.takes_back() {
            return false;
        }
        let out = t.backend.input(Input::Back);
        t.send(out);
        true
    }

    pub(in crate::app) fn send_to_tab(&mut self, i: Input) {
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
    pub(in crate::app) fn flush_move(&mut self) {
        if let Some((x, y)) = self.pending_move.take() {
            self.deliver(Input::PointerMove(x, y));
        }
    }

    /// One input to the active tab, and what it asked the window to do.
    pub(in crate::app) fn deliver(&mut self, i: Input) {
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
    pub(in crate::app) fn set_mode(&mut self, theme: winit::window::Theme) {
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
    pub(in crate::app) fn follow_platform_mode(&mut self, mode: eui_proto::ThemeMode) {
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
    pub(in crate::app) fn ime_target(&self) -> (Option<[f32; 4]>, f32) {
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
    pub(in crate::app) fn settle_chrome_mode(&mut self, renderer: &eui_render::Renderer) {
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
    pub(in crate::app) fn settle_covered(&mut self) {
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
    pub(in crate::app) fn platform_covered(&self) -> f32 {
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
    pub(in crate::app) fn settle_ime(&mut self) {
        let (area, top) = self.ime_target();
        self.sync_ime(area, top);
    }

    /// An input method is welcome exactly while a field has focus, and its
    /// candidate window sits under that field. Told only on a change: every
    /// toggle is a protocol round trip with the input method, and inputs
    /// arrive hundreds of times a second.
    pub(in crate::app) fn sync_ime(&mut self, area: Option<[f32; 4]>, top: f32) {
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
    pub(in crate::app) fn apply_resize(&mut self, renderer: &eui_render::Renderer) {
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
        self.resize_content();
    }

    /// Draw the window: the chrome, then the active application over it.
    /// Tell the page that this window has drawn, once.
    ///
    /// A `CustomEvent` on the canvas rather than a callback through
    /// `wasm_bindgen`, so that `start`'s signature stays the three arguments
    /// an embed already passes and a page that does not care listens for
    /// nothing.
    #[cfg(target_arch = "wasm32")]
    pub(in crate::app) fn announce_first_frame(&self) {
        use winit::platform::web::WindowExtWebSys;
        let Some(canvas) = self.window.canvas() else { return };
        let Ok(event) = web_sys::CustomEvent::new("eui:frame") else { return };
        let _ = canvas.dispatch_event(&event);
    }

    pub(in crate::app) fn redraw(&mut self, renderer: &mut eui_render::Renderer) {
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
        let (app_w, app_h) = (self.pane_width(), h.saturating_sub(top));
        let window_density = self.scale();
        let side = self.side_index();
        if self.palette.as_ref().is_some_and(|(p, _)| self.tabs.get(self.active).is_none_or(|t| p.tab != t.id)) {
            self.commands_close(false);
        }

        // Painted before the surface texture is acquired, so a slow layout
        // does not hold a swapchain image while it runs.
        let chrome_list = self.chrome.as_mut().map(|(c, _)| c.paint(w, h));
        let inspector_view = self.inspector.as_ref().map(|_| {
            let scale = self.scale();
            let zoom = self.zoom();
            let hover = self.pointer_at.and_then(|(x, y)| Self::page_point(x, y, top as f32 / scale, zoom));
            (scale, zoom, hover, crate::time::Instant::now())
        });
        let app = if self.showing_blank() {
            None
        } else {
            self.tabs.get_mut(self.active).map(|t| {
                // A paint lays out, and a layout may bring an island or a
                // row with a picture into view: the next pump asks.
                t.owes_asking = true;
                let (mut list, out) = t.backend.paint(app_w, app_h.max(1));
                if !t.answered && matches!(t.link, Link::Trying { .. }) && list.quads.is_empty() {
                    commands::skeleton(Arc::make_mut(&mut list), app_w, app_h, window_density);
                }
                ((list, out), t)
            })
        };
        let overlay = if let (Some((panel, _)), Some((_, tab)), Some((window_scale, zoom, hover, paint_start))) = (&mut self.inspector, &app, inspector_view) {
            panel.traffic = tab.traffic;
            let paint_ms = paint_start.elapsed().as_secs_f64() * 1000.0;
            Some(panel.paint(&tab.backend, tab.id, (w, app_h.max(1), window_scale), zoom, hover, paint_ms))
        } else {
            None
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
            Self::upload_scenes(renderer, tab);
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
        if let Some(t) = side.filter(|_| w > app_w).and_then(|i| self.tabs.get_mut(i)) {
            let size = (w - app_w, app_h.max(1));
            t.owes_asking = true;
            let (list, out) = t.backend.paint(size.0, size.1);
            t.send(out);
            Self::upload_scenes(renderer, t);
            let mut target = eui_render::Target::whole(&view, format, size, now).aged(t.backend.list_age(at));
            target.origin = (app_w, top.min(h));
            target.clear = false;
            t.backend.with_atlases(|atlas, images| renderer.render(&mut t.textures, target, &list, atlas, images));
        }
        if let (Some(list), Some((panel, tex))) = (overlay, &mut self.inspector) {
            let mut target = eui_render::Target::whole(&view, format, (w, app_h.max(1)), now);
            target.origin = (0, top.min(h));
            target.clear = false;
            let (atlas, images) = panel.driver.atlases_mut();
            renderer.render(tex, target, &list, atlas, images);
        }
        if let Some((p, tex)) = &mut self.palette {
            let list = p.paint(w, h, window_density);
            let mut target = eui_render::Target::whole(&view, format, (w, h), now);
            target.clear = false;
            let (atlas, images) = p.driver.atlases_mut();
            renderer.render(tex, target, &list, atlas, images);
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
    pub(in crate::app) fn access_event(&mut self, event: accesskit_winit::Event) {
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
    pub(in crate::app) fn theme_wake(&mut self) {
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
    pub(in crate::app) fn event(&mut self, renderer: &mut eui_render::Renderer, event: WindowEvent) -> bool {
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
        if self.palette.is_some() {
            match &event {
                WindowEvent::CursorMoved { position, .. } => {
                    self.pointer_at = Some((position.x as f32 / scale, position.y as f32 / scale));
                    return true;
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    if *state == ElementState::Pressed {
                        self.inspector_button = Some(*button);
                        let apply = *button == MouseButton::Left && self.pointer_at.is_some_and(|(x, y)| self.palette.as_mut().is_some_and(|(p, _)| p.pick(x, y)));
                        self.commands_close(apply);
                    }
                    return true;
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let dy = match delta {
                        MouseScrollDelta::LineDelta(_, y) => *y,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32,
                    };
                    self.commands_change(if dy < 0. { "ArrowDown" } else { "ArrowUp" });
                    return true;
                }
                WindowEvent::Ime(Ime::Commit(text)) => {
                    for c in text.chars() {
                        self.commands_change(&c.to_string());
                    }
                    return true;
                }
                WindowEvent::Ime(_) | WindowEvent::Touch(_) => return true,
                WindowEvent::Focused(false) => self.commands_close(false),
                _ => {}
            }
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
                if self.inspector_at(x, y, top) || (y >= top && x * scale >= self.pane_width() as f32) {
                    if self.pointer_in_app {
                        self.pointer_in_app = false;
                        self.send_to_tab(Input::PointerOut);
                    }
                    if self.inspector.as_ref().is_some_and(|(p, _)| p.picking) {
                        self.window.request_redraw();
                    }
                    return true;
                }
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
                if state == ElementState::Released && self.inspector_button == Some(button) {
                    self.inspector_button = None;
                    return true;
                }
                if let Some((x, y)) = self.pointer_at.filter(|&(x, y)| self.inspector_at(x, y, top)) {
                    if state == ElementState::Pressed {
                        self.inspector_button = Some(button);
                        if button == MouseButton::Left {
                            if let Some((panel, _)) = &mut self.inspector {
                                panel.click(x, y - top, zoom);
                                if let (Some((id, options)), Some(tab)) = (panel.change.take(), self.tabs.get_mut(self.active)) {
                                    let out = tab.backend.preview(id, options);
                                    tab.send(out);
                                }
                            }
                            self.window.request_redraw();
                        }
                        return true;
                    }
                }
                if self.pointer_at.is_some_and(|(x, y)| y >= top && x * scale >= self.pane_width() as f32) {
                    if state == ElementState::Pressed {
                        self.inspector_button = Some(button);
                        if let Some(i) = self.side_index().filter(|_| button == MouseButton::Left) {
                            self.chrome_action(crate::chrome::Action::Select(i), renderer);
                        }
                    }
                    return true;
                }
                // Picking or moving the panel can uncover a stationary
                // pointer. Re-enter the page before its next press.
                if self.inspector.is_some() && state == ElementState::Pressed && !self.pointer_in_app && !self.showing_blank() {
                    if let Some((x, y)) = self.pointer_at.and_then(|(x, y)| Self::page_point(x, y, top, zoom)) {
                        self.pointer_in_app = true;
                        self.send_to_tab(Input::PointerMove(x, y));
                    }
                }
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
                    // from the address bar, as clicking a page does.
                    if down {
                        if let Some((c, _)) = &mut self.chrome {
                            c.leave_address();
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
                    // address bar, as a click does.
                    if self.pointer_in_app {
                        if let Some((c, _)) = &mut self.chrome {
                            c.leave_address();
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
                if self.pointer_at.is_some_and(|(x, y)| y >= top && x * scale >= self.pane_width() as f32) {
                    return true;
                }
                if self.pointer_at.is_some_and(|(x, y)| self.inspector_at(x, y, top)) {
                    let dy = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32,
                    };
                    if let Some((panel, _)) = &mut self.inspector {
                        if dy != 0.0 && !panel.picking {
                            panel.scroll(dy < 0.0);
                            self.window.request_redraw();
                        }
                    }
                    return true;
                }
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
                // Keep Ctrl+Shift+C available to editors and terminals unless
                // the viewer explicitly opened DevTools. Consume the paired
                // release even when the press just closed the panel.
                if self.inspector_key == Some(event.physical_key) {
                    if !down {
                        self.inspector_key = None;
                    }
                    return true;
                }
                let toggle = name.eq_ignore_ascii_case("k") && (self.modifiers == SHELL_MOD || self.modifiers == (SHELL_MOD | 1));
                if self.palette.is_some() {
                    if down {
                        if toggle || matches!(name.as_str(), "Escape" | "Enter") {
                            self.inspector_key = Some(event.physical_key);
                            self.commands_close(name == "Enter");
                        } else if self.modifiers & 14 == 0 {
                            self.commands_change(&name);
                        }
                    }
                    return true;
                }
                if toggle && down && !event.repeat && !self.chrome_has_keys() && !self.showing_blank() && self.tabs.get(self.active).is_some_and(|t| self.modifiers & 1 != 0 || !t.backend.claims_k()) {
                    self.inspector_key = Some(event.physical_key);
                    self.commands_open(renderer);
                    return true;
                }
                if down && !event.repeat && !self.showing_blank() && !self.tabs.is_empty() && inspector_shortcut(&name, self.modifiers, self.inspector.is_some()) {
                    self.inspector_key = Some(event.physical_key);
                    if let Some((panel, _)) = &mut self.inspector {
                        if name.eq_ignore_ascii_case("c") || (name == "Escape" && panel.picking) {
                            panel.toggle_pick();
                        } else {
                            self.inspector = None;
                            for tab in &mut self.tabs {
                                let out = tab.backend.preview(u64::MAX, [0; 4]);
                                tab.send(out);
                            }
                        }
                    } else {
                        self.inspector = Some((Box::new(crate::chrome::inspector::Inspector::new()), renderer.session()));
                    }
                    if let Some((x, y)) = self.pointer_at {
                        if y >= top {
                            self.pointer_in_app = !self.inspector_at(x, y, top);
                            if self.pointer_in_app {
                                let (x, y) = Self::to_app(x, y, top, zoom);
                                self.send_to_tab(Input::PointerMove(x, y));
                            } else {
                                self.send_to_tab(Input::PointerOut);
                            }
                        }
                    }
                    self.window.request_redraw();
                    return true;
                }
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
                // Escape leaves the address bar and puts the address back,
                // which is the only way out for someone who clicked into it
                // and changed nothing.
                if down && name == "Escape" && self.chrome.as_ref().is_some_and(|(c, _)| c.holds_keys()) && !self.showing_blank() {
                    if let Some((c, _)) = &mut self.chrome {
                        c.leave_address();
                    }
                    self.rebuild_chrome();
                    return true;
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
                self.inspector_button = None;
                self.inspector_key = None;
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
    pub(in crate::app) fn chrome_has_keys(&self) -> bool {
        self.tabs.is_empty() || self.chrome.as_ref().is_some_and(|(c, _)| c.holds_keys())
    }

    /// An input for the chrome, and whatever it turned out to mean.
    /// `false` when the window should close.
    pub(in crate::app) fn chrome_input(&mut self, i: Input, renderer: &eui_render::Renderer) -> bool {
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
    pub(in crate::app) fn suspend(&mut self, renderer: &eui_render::Renderer) {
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
    pub(in crate::app) fn resume(&mut self, shared: &Shared) {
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
        self.resize_content();
        self.window.request_redraw();
        crate::driver::trace(|| "resumed: a new surface".into());
    }

    /// Take this window down, in the order the platforms insist on.
    ///
    /// Not left to the drop glue: that runs in field order, which puts the
    /// window first, and both of the steps below have to happen while it is
    /// still alive.
    pub(in crate::app) fn close(self, renderer: &eui_render::Renderer) {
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
    /// Only visible tabs are ticked. A background application is mounted
    /// and idle — it is not being clicked, and nothing it could animate is
    /// on the glass — so four open tabs cost what one does at rest. A frame
    /// the server sends of its own accord still lands: the transport wakes
    /// the loop and the batch is applied wherever it belongs. What a
    /// background tab does not get is a clock, which is the expensive half.
    pub(in crate::app) fn park(&mut self, now: crate::time::Instant) -> Option<crate::time::Instant> {
        let side_due = self.side_index().and_then(|i| {
            let t = self.tabs.get_mut(i)?;
            if t.backend.tick(now) {
                self.window.request_redraw();
            }
            t.backend.next_frame_at()
        });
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
        let due = self.tabs.get(self.active).and_then(|t| t.backend.next_frame_at()).into_iter().chain(side_due).min();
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
