//! Window-side handle: either a confined child [`Worker`] or an in-process [`Driver`].

use super::*;

// --------------------------------------------------------------- window

/// The window's handle on a worker process.
pub struct Worker {
    pub(super) child: Child,
    pub(super) input: BufWriter<std::process::ChildStdin>,
    pub(super) output: BufReader<std::process::ChildStdout>,
    pub(super) status: Status,
    /// When the last reply's `next_due_ms` was taken, to turn it back into
    /// an instant.
    pub(super) due: Option<Instant>,
    pub(super) dead: Option<String>,
    /// 01 §2.7: frames islands' sockets owe, gathered from every reply.
    ///
    /// A reply can carry these whatever the request was — an island's button
    /// is clicked by an `Input`, its tree arrives on an `IslandFrame`, and
    /// either may raise one — so they accumulate here and the window drains
    /// them once per pump, rather than each call having to remember to look.
    pub(super) island_out: Vec<(u16, Vec<u8>)>,
    /// 01 §2.7: islands the driver ended, gathered from every reply for the
    /// same reason as `island_out`.
    pub(super) islands_ended: Vec<u16>,
    /// Bytes written to and read from the pipe since the worker started,
    /// framing included. What the process boundary costs is a number the
    /// budgets ask for (10 §1), and only this side can count it.
    pub(super) traffic: (u64, u64),
    /// The last `Paint` reply, while the driver said the list may be
    /// drawn again. While that holds, the next `Paint` is answered from
    /// here and the pipe is not touched: the list cannot have changed,
    /// because the only thing that moves is a clock the vertex stage
    /// reads. Any request but a tick clears it -- a request is the one way
    /// the tree can come to paint differently, and every one of them
    /// passes through [`Worker::call`]. A tick is a clock, and while the
    /// list is repeated the window keeps that clock itself.
    pub(super) repeat: Option<Repeat>,
    /// When a list with a new serial last arrived: its own clock starts
    /// there, and the window measures its age from it.
    pub(super) received: Instant,
    /// The list the last `Paint` reply carried, for a [`Payload::PaintAgain`]
    /// to be answered with.
    pub(super) last_list: Option<Arc<DrawList>>,
}

/// A `Paint` reply the window may hand back for the next paint, with
/// everything that happens once taken out of it: frames bound for the
/// server, a clipboard hand-off, an IME rect and the atlas rows are all
/// answers to something that already happened, and replaying them would
/// say it twice. What is left is the list, that a redraw is wanted, and
/// when.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Repeat {
    pub(super) reply: Reply,
    /// The last moment the list is right; `None` for as long as nothing
    /// reaches the driver.
    pub(super) until: Option<Instant>,
}

impl Repeat {
    /// What a paint reply leaves behind for the paints after it, if the
    /// driver said it may be drawn again.
    pub(super) fn of(reply: &Reply, received: Instant) -> Option<Self> {
        let Payload::Paint { list, .. } = &reply.payload else {
            return None;
        };
        if !list.gpu_only || reply.status.closed.is_some() {
            return None;
        }
        let until = (list.repeat_until_ms != u32::MAX).then(|| received + Duration::from_millis(u64::from(list.repeat_until_ms)));
        let reply = Reply {
            // What is *state* is carried; only what happens once is taken
            // out. The palette was the first to be carried — a default put
            // the strip into the light for as long as a spinner repeated
            // this list — and the cursor was the same bug seen from the
            // pointer: `..Status::default()` is `cursor: 0`, the arrow, so
            // every repeated frame set the arrow and every real reply set
            // the beam back, and a pointer resting on a field flickered for
            // as long as anything on the page kept animating. `claims_left`
            // and `takes_back` went the same way — a repeat said the page
            // claimed nothing, and the window took `Alt+←` for itself while
            // a spinner turned. Audio, video and the location want are
            // states too, and a repeat must not say they stopped.
            status: Status {
                needs_redraw: reply.status.needs_redraw,
                next_due_ms: reply.status.next_due_ms,
                mode: reply.status.mode,
                cursor: reply.status.cursor,
                claims_left: reply.status.claims_left,
                claims_find: reply.status.claims_find,
                find_status: reply.status.find_status,
                takes_back: reply.status.takes_back,
                audio: reply.status.audio,
                video: reply.status.video,
                wants_location: reply.status.wants_location,
                wants_midi: reply.status.wants_midi,
                ..Status::default()
            },
            // No atlas rows and no scene assets: both were delivered on the
            // frame that produced them and marked clean there. Replaying a
            // mesh would re-upload it sixty times a second for as long as
            // the scene turns, which is exactly the cost this whole path
            // exists to avoid.
            payload: Payload::Paint { list: Arc::clone(list), glyphs: Vec::new(), images: Vec::new(), scenes: Vec::new() },
        };
        Some(Self { reply, until })
    }

    /// The reply for a paint at `now`, unless the list has run out.
    pub(super) fn answer(&self, now: Instant) -> Option<Reply> {
        let left = match self.until {
            Some(u) if now >= u => return None,
            Some(u) => Some(u.saturating_duration_since(now)),
            None => None,
        };
        let mut reply = self.reply.clone();
        // Due at its cadence, and no later than the list runs out.
        if let Some(left) = left {
            let left = u32::try_from(left.as_millis()).unwrap_or(u32::MAX);
            reply.status.next_due_ms = Some(reply.status.next_due_ms.map_or(left, |ms| ms.min(left)));
        }
        Some(reply)
    }

    /// Whether the window can answer `request` from this, or the driver
    /// must be asked and the list forgotten.
    pub(super) fn survives(request: &Request) -> bool {
        matches!(request, Request::Paint(..) | Request::Tick)
    }
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker").field("pid", &self.child.id()).field("dead", &self.dead).finish()
    }
}

impl Worker {
    /// Start `program` as a worker and configure it. `sandbox` receives
    /// what the worker managed to enforce.
    pub fn spawn(program: PathBuf, w: f32, h: f32, scale: f32, granted: u32) -> Result<(Self, Result<String, String>), String> {
        let mut cmd = Command::new(&program);
        cmd.arg(WORKER_ARG).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).env_clear();
        // Set on an environment just cleared: nothing the window inherited
        // can take it away (see `sandbox::ARENA_TUNABLE`).
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        cmd.env("GLIBC_TUNABLES", crate::sandbox::ARENA_TUNABLE);
        for var in ["EUI_TRACE", "EUI_SECCOMP_LOG", "RUST_BACKTRACE"] {
            if let Ok(v) = std::env::var(var) {
                cmd.env(var, v);
            }
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot start the worker {}: {e}", program.display()))?;
        let input = child.stdin.take().ok_or("worker has no stdin")?;
        let output = child.stdout.take().ok_or("worker has no stdout")?;
        let mut worker = Self {
            child,
            input: BufWriter::new(input),
            output: BufReader::new(output),
            status: Status::default(),
            due: None,
            dead: None,
            island_out: Vec::new(),
            islands_ended: Vec::new(),
            traffic: (0, 0),
            repeat: None,
            received: Instant::now(),
            last_list: None,
        };
        let reply = worker.call(&Request::Config { w, h, scale, granted });
        match reply.map(|r| r.payload) {
            Some(Payload::Sandbox(s)) => Ok((worker, s)),
            _ => Err(worker.dead.take().unwrap_or_else(|| "the worker did not answer its configuration".into())),
        }
    }

    /// Send one request and wait for its reply. `None` once the worker is
    /// gone; [`Self::status`] then says why.
    pub fn call(&mut self, request: &Request) -> Option<Reply> {
        if self.dead.is_some() {
            return None;
        }
        // A repeat of a paint the driver said may be drawn again: the same
        // list, with the clock moved on. Nothing crosses the pipe and the
        // driver is not woken, so a spinner costs a draw and no more.
        if matches!(request, Request::Paint(..)) {
            let now = Instant::now();
            if let Some(reply) = self.repeat.as_ref().and_then(|r| r.answer(now)) {
                // A cached list describes the *list*. It says nothing about
                // the session, and it must not be allowed to: the status it
                // carries was taken when the list was made, and reinstating
                // it walks the window's idea of the session backwards.
                //
                // `audio` and `video` are where that has a physical cost.
                // The window opens a device when they turn true and drops it
                // when they turn false, so a stale `false` tore the output
                // down and the next real reply built it again — four times a
                // second, in step with the level reports that were causing
                // the paints. Every rebuild starts on an empty ring, which
                // is why the meters working made the sound break up: 133
                // underruns and six and a half seconds of silence written
                // into a chime, with the ring reading `0/200 ms` every time.
                let mut status = reply.status.clone();
                status.audio = self.status.audio;
                status.video = self.status.video;
                self.keep(status);
                self.due = Some(now);
                crate::driver::trace(|| "paint: the last list again, the pipe untouched".to_owned());
                return Some(reply);
            }
        }
        if !Repeat::survives(request) {
            // Anything else may change what the tree paints.
            self.repeat = None;
        }
        let encoded = request.encode();
        let result = write_message(&mut self.input, &encoded).and_then(|()| read_message(&mut self.output, MAX_REPLY));
        let result = result.and_then(|b| {
            // Four bytes of length either way, the same framing both ends
            // agreed on above.
            self.traffic.0 = self.traffic.0.saturating_add(encoded.len() as u64 + 4);
            self.traffic.1 = self.traffic.1.saturating_add(b.len() as u64 + 4);
            Reply::decode(&b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        });
        match result {
            Ok(reply) => {
                let now = Instant::now();
                self.island_out.extend(reply.status.island_outbound.iter().cloned());
                self.islands_ended.extend(reply.status.islands_ended.iter().copied());
                self.keep(reply.status.clone());
                self.due = Some(now);
                let reply = match reply {
                    Reply { status, payload: Payload::PaintAgain { glyphs, images, scenes } } => {
                        // The list the window already holds. Its clock is the
                        // one it started with — `received` stays where the
                        // list arrived — so a repeat made from it runs out
                        // when the driver said it would, not that long after
                        // this answer.
                        let Some(list) = self.last_list.clone() else {
                            self.dead = Some("the worker repeated a list it never sent".into());
                            self.status.closed = self.dead.clone();
                            return None;
                        };
                        let reply = Reply { status, payload: Payload::Paint { list, glyphs, images, scenes } };
                        self.repeat = Repeat::of(&reply, self.received);
                        reply
                    }
                    reply => {
                        if let Payload::Paint { list, .. } = &reply.payload {
                            self.received = now;
                            self.last_list = Some(Arc::clone(list));
                            self.repeat = Repeat::of(&reply, now);
                        }
                        reply
                    }
                };
                Some(reply)
            }
            Err(e) => {
                // A dead worker is usually a killed one; give the kernel a
                // moment to say so, since the signal is the whole story.
                let mut status = None;
                for _ in 0..20 {
                    if let Ok(Some(st)) = self.child.try_wait() {
                        status = Some(st);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let why = match status {
                    Some(st) => format!("the worker exited: {st}"),
                    None => format!("the worker stopped answering: {e}"),
                };
                eprintln!("eui: {why}");
                self.status.closed = Some(why.clone());
                self.status.needs_redraw = false;
                self.status.next_due_ms = None;
                self.dead = Some(why);
                None
            }
        }
    }

    /// The status after a reply, keeping what the window has not collected
    /// yet. Everything else in a status is the driver's state now, and the
    /// new answer replaces it; a dialog and a chunk of a file are *events*,
    /// and a second call before the window looked must not drop them.
    pub(super) fn keep(&mut self, mut status: Status) {
        if !self.status.files.is_empty() {
            let mut files = std::mem::take(&mut self.status.files);
            files.append(&mut status.files);
            status.files = files;
        }
        if !self.status.writes.is_empty() {
            let mut writes = std::mem::take(&mut self.status.writes);
            writes.append(&mut status.writes);
            status.writes = writes;
        }
        // A notification is an event like a dialog: a reply that came back
        // between the batch and the window's next look must not take it
        // with it (02 §5.2).
        if !self.status.notes.is_empty() {
            let mut notes = std::mem::take(&mut self.status.notes);
            notes.append(&mut status.notes);
            status.notes = notes;
        }
        if status.opening.is_none() {
            status.opening = self.status.opening.take();
        }
        if status.clipboard.is_none() {
            status.clipboard = self.status.clipboard.take();
        }
        // The answer to the consent sheet, carried the same way and for the
        // same reason — and its absence here was a bug with a long shadow.
        //
        // A status is *replaced* by every reply, and a reply comes back from
        // every call. The window reads the answer in `serve_links`, but
        // between the click and that read it asks the worker several more
        // things — the clipboard, the IME area, whether a redraw is wanted,
        // the cursor — and each of those replies carried `consent: None` and
        // took the answer with it. The window then saw nobody had answered,
        // and wrote "asked 871, granted 0" into the grants store: the
        // person pressed Allow and the session started with nothing, which
        // is a blank window and a grant that looks like a refusal for ever.
        //
        // In-process there is no status to replace — `take_consent` asks the
        // driver, which is still holding it — which is why `EUI_SANDBOX=0`
        // looked like a cure and why every test of the sheet passed.
        if status.consent.is_none() {
            status.consent = self.status.consent.take();
        }
        // Scans asked for, accumulated like the file asks above. Same
        // one-shot shape, same hazard; not reported, and not reproduced
        // here either — fixed because leaving one half of a pattern right
        // is how the other half gets found the hard way.
        if !self.status.nfc.is_empty() {
            let mut nfc = std::mem::take(&mut self.status.nfc);
            nfc.append(&mut status.nfc);
            status.nfc = nfc;
        }
        self.status = status;
    }

    /// State after the last reply.
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// `(sent, received)` bytes over the pipe since the worker started.
    pub fn traffic(&self) -> (u64, u64) {
        self.traffic
    }

    /// Kill the worker, for the test that checks a dead one is reported
    /// rather than fatal.
    #[doc(hidden)]
    pub fn kill_for_test(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Closing its stdin ends the loop; then reap it.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Where the window's driver runs.
///
/// Both variants keep the driver behind a lock, because two threads reach
/// it: the window's loop, and the audio thread that keeps the device fed
/// (03 §7). The audio side holds the lock for the microseconds a mix
/// takes; a paint holds it for a frame.
#[derive(Debug, Clone)]
pub enum Backend {
    /// In this process.
    Local(Arc<Mutex<Driver>>),
    /// In a worker process, with the atlases it last sent.
    Remote {
        /// The worker.
        worker: Arc<Mutex<Worker>>,
        /// The glyph atlas, as the worker last painted it.
        atlas: Arc<Mutex<Atlas>>,
        /// The image atlas.
        images: Arc<Mutex<ImageAtlas>>,
        /// Scene meshes and modules that arrived with a paint and have not
        /// been handed to the renderer yet. Unlike the atlases, these are
        /// not state the window keeps: they are taken once and uploaded.
        pending_scenes: Arc<Mutex<Vec<(Hash, crate::driver::SceneAsset)>>>,
    },
}

/// What the window's audio thread holds: a way to ask for frames, and
/// nothing else. `Send`, unlike anything that draws.
#[derive(Debug, Clone)]
pub enum AudioTap {
    /// The driver in this process.
    Local(Arc<Mutex<Driver>>),
    /// The driver in the worker.
    Remote(Arc<Mutex<Worker>>),
}

impl AudioTap {
    /// Mix into `out`, `channels` samples a frame at `rate`. Returns the
    /// encoded frames the mix produced — a sound's `ended` — to send.
    /// Silence, and nothing to send, when the driver cannot be reached.
    pub fn fill(&self, out: &mut [f32], channels: u16, rate: u32) -> Vec<Vec<u8>> {
        match self {
            AudioTap::Local(d) => match d.lock() {
                Ok(mut d) => d.fill_audio(out, channels, rate).iter().map(Frame::encode).collect(),
                Err(_) => {
                    silence(out);
                    Vec::new()
                }
            },
            AudioTap::Remote(w) => {
                let channels = channels.clamp(1, 2);
                let frames = u32::try_from(out.len() / usize::from(channels)).unwrap_or(0);
                let request = Request::Audio { frames, channels: channels as u8, rate };
                // Counted while waiting, dropped the instant the lock is
                // held: the window stands aside for a fill that has not
                // started, not for one that is running.
                AUDIO_WAITING.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let guard = w.lock();
                AUDIO_WAITING.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                let reply = match guard {
                    Ok(mut w) => w.call(&request),
                    Err(_) => None,
                };
                match reply {
                    Some(Reply { status, payload: Payload::Pcm(pcm) }) if pcm.len() == out.len() => {
                        out.copy_from_slice(&pcm);
                        status.outbound
                    }
                    _ => {
                        silence(out);
                        Vec::new()
                    }
                }
            }
        }
    }
}

pub(super) fn silence(out: &mut [f32]) {
    for s in out.iter_mut() {
        *s = 0.0;
    }
}

/// How many audio fills are waiting for the worker right now.
///
/// A hint, not a lock. The filler and the window share one pipe behind one
/// `Mutex`, and `std::sync::Mutex` promises nothing about who gets it next:
/// the window's loop re-takes it in a tight sequence — a pointer move and a
/// paint, hundreds of times a second — and the filler waits its turn among
/// them. Measured on 16 September 2026: 5 228 round trips in three seconds,
/// and the worst fill waited **145 ms** against a ring holding 200. Fifty-
/// five milliseconds of margin, and crossing it is an audible crackle.
///
/// So the window stands aside while a fill is waiting. It costs a yield on
/// a path that was about to block anyway, and it cannot deadlock: the count
/// is dropped the moment the fill *has* the lock, not when it finishes, and
/// the wait below is bounded whatever happens to the filler.
///
/// Global rather than per-window on purpose. Two windows do not share a
/// worker, so the only cost of the wrong one standing aside is that yield,
/// and the alternative is threading a handle through every call site for a
/// hint that is allowed to be wrong.
pub(super) static AUDIO_WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Stand aside if a sound is waiting for the pipe.
///
/// Bounded: a filler that died holding the count cannot stop the window, it
/// can only cost it this many yields once.
pub(super) fn let_audio_through() {
    use std::sync::atomic::Ordering;
    for _ in 0..64 {
        if AUDIO_WAITING.load(Ordering::Relaxed) == 0 {
            return;
        }
        std::thread::yield_now();
    }
}

impl Backend {
    /// A driver in a worker process when one can be started, else in this
    /// process; the string says which and, for a worker, what its sandbox
    /// enforced. `EUI_SANDBOX=0` asks for this process outright.
    pub fn open(w: f32, h: f32, scale: f32, granted: u32) -> (Self, String) {
        if std::env::var("EUI_SANDBOX").is_ok_and(|v| v == "0") {
            return (Backend::local(Driver::new(w, h, scale, granted)), "driver in this process (EUI_SANDBOX=0)".into());
        }
        // Neither phone will start a second binary: Android refuses to
        // `exec` one out of an application's own storage (W^X, API 29 on),
        // and iOS has no `fork` or `exec` at all. So there is no process to
        // put the driver in, and no point discovering that by trying. The
        // application sandbox confines the process; what it does not do is
        // hold the decoder apart from the renderer beside it, which is what
        // 08 §10 is for. Said plainly rather than left to look like a
        // worker that failed to start.
        #[cfg(no_subprocess)]
        {
            let why = if cfg!(target_arch = "wasm32") {
                "driver in this process: a page has one thread and one module; the engine confines the module, nothing confines the decoder from the renderer beside it (08 §10)"
            } else if cfg!(target_os = "ios") {
                "driver in this process: iOS has no second process to run it in; the app sandbox confines the process, nothing confines the decoder (08 §10)"
            } else {
                "driver in this process: Android has no second binary to run it in; the app sandbox confines the process, nothing confines the decoder (08 §10)"
            };
            // The tail, not a `return`: everything below this block is
            // `cfg(not(no_subprocess))` and is not compiled here.
            (Backend::local(Driver::new(w, h, scale, granted)), why.into())
        }
        #[cfg(not(no_subprocess))]
        let program = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => return (Backend::local(Driver::new(w, h, scale, granted)), format!("driver in this process: cannot find this binary ({e})")),
        };
        #[cfg(not(no_subprocess))]
        Self::open_with(program, w, h, scale, granted)
    }

    /// [`Self::open`] with the worker binary named.
    pub fn open_with(program: PathBuf, w: f32, h: f32, scale: f32, granted: u32) -> (Self, String) {
        match Worker::spawn(program, w, h, scale, granted) {
            Ok((worker, sandbox)) => {
                let pid = worker.child.id();
                let how = match sandbox {
                    Ok(s) => format!("driver in worker {pid}: {s}"),
                    Err(e) => format!("driver in worker {pid}, unconfined: {e}"),
                };
                let backend = Backend::Remote {
                    worker: Arc::new(Mutex::new(worker)),
                    atlas: Arc::new(Mutex::new(Atlas::new())),
                    images: Arc::new(Mutex::new(ImageAtlas::new())),
                    pending_scenes: Arc::new(Mutex::new(Vec::new())),
                };
                (backend, how)
            }
            Err(e) => (Backend::local(Driver::new(w, h, scale, granted)), format!("driver in this process: {e}")),
        }
    }

    /// Wrap a driver of this process.
    pub fn local(driver: Driver) -> Self {
        Backend::Local(Arc::new(Mutex::new(driver)))
    }

    /// Run `f` against the driver when it is in this process.
    pub(super) fn with_local<T>(&self, f: impl FnOnce(&mut Driver) -> T) -> Option<T> {
        match self {
            Backend::Local(d) => d.lock().ok().map(|mut d| f(&mut d)),
            Backend::Remote { .. } => None,
        }
    }

    /// Run `f` against the worker when the driver is in one.
    pub(super) fn with_worker<T>(&self, f: impl FnOnce(&mut Worker) -> T) -> Option<T> {
        match self {
            Backend::Remote { worker, .. } => {
                let_audio_through();
                worker.lock().ok().map(|mut w| f(&mut w))
            }
            Backend::Local(_) => None,
        }
    }

    /// `(sent, received)` bytes over the pipe since the worker started, or
    /// `None` when the driver is in this process and nothing crosses one.
    pub fn traffic(&self) -> Option<(u64, u64)> {
        match self {
            Backend::Local(_) => None,
            Backend::Remote { worker, .. } => worker.lock().ok().map(|w| w.traffic()),
        }
    }

    /// What the window's audio thread holds.
    pub fn audio_tap(&self) -> AudioTap {
        match self {
            Backend::Local(d) => AudioTap::Local(Arc::clone(d)),
            Backend::Remote { worker, .. } => AudioTap::Remote(Arc::clone(worker)),
        }
    }

    /// End the session with a reason, and show it.
    ///
    /// For a session the window refuses to open — a manifest that did not
    /// verify — this is what puts the reason where somebody can read it.
    /// The tab used to keep its silence and an empty page, which on a
    /// desktop merely sent you to the terminal and on a phone left nothing
    /// at all: a blank window that knew exactly what was wrong.
    pub fn close(&mut self, why: String) {
        self.with_local(|d| d.close(why.clone()));
        self.with_worker(|w| {
            w.call(&Request::Close(why));
        });
    }

    /// Change the grant before the session opens.
    pub fn grant(&mut self, granted: u32) {
        self.with_local(|d| d.grant(granted));
        self.with_worker(|w| {
            w.call(&Request::Grant(granted));
        });
    }

    // ------------------------------------------------- 01 §2.7, islands

    /// The islands this tree asks for that are not open: the **server id**
    /// of the node carrying the prop, and the path.
    pub fn islands_wanted(&mut self) -> Vec<(u32, String)> {
        if let Some(v) = self.with_local(|d| d.islands_wanted().into_iter().filter_map(|(ix, path)| Some((d.session().node(ix)?.id, path))).collect::<Vec<_>>()) {
            return v;
        }
        match self.with_worker(|w| w.call(&Request::IslandsWanted).map(|r| r.payload)) {
            Some(Some(Payload::Islands(v))) => v,
            _ => Vec::new(),
        }
    }

    /// Open an island for the node with this id. `None` past the ceiling or
    /// for a path this client will not dial.
    pub fn open_island(&mut self, node: u32, path: &str) -> Option<u16> {
        if let Some(o) = self.with_local(|d| d.session().lookup(node).and_then(|ix| d.open_island(ix, path))) {
            return o;
        }
        match self.with_worker(|w| w.call(&Request::OpenIsland(node, path.to_owned())).map(|r| r.payload)) {
            Some(Some(Payload::Owner(o))) => o,
            _ => None,
        }
    }

    /// A frame that arrived on an island's socket. What it owes back comes
    /// out of [`Backend::take_island_outbound`], never the page's outbound.
    pub fn island_frame(&mut self, owner: u16, bytes: Vec<u8>) {
        if let Some(out) = self.with_local(|d| {
            match Frame::decode(&bytes) {
                // An island sends what any session sends, and only a `Batch`
                // changes its tree. A frame that is not one is not the
                // page's business either way.
                Ok(Frame::Batch(b)) => {
                    if let Err(e) = d.apply_region(owner, &b) {
                        eprintln!("eui: island {owner}: {e:?}");
                        d.island_ended(owner);
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    eprintln!("eui: island {owner}: bad frame: {e:?}");
                    d.island_ended(owner);
                }
            }
        }) {
            return out;
        }
        self.with_worker(|w| {
            w.call(&Request::IslandFrame(owner, bytes));
        });
    }

    /// Everything islands' sockets owe, whichever call raised it.
    ///
    /// One drain rather than a return value on each call, because an island's
    /// event can come out of an `Input`, a `Paint` or its own frame, and a
    /// path that has to be remembered at three call sites is a path that will
    /// be forgotten at one of them.
    pub fn take_island_outbound(&mut self) -> Vec<(u16, Vec<u8>)> {
        if let Some(v) = self.with_local(|d| d.take_island_pending().iter().map(|(o, f)| (*o, f.encode())).collect::<Vec<_>>()) {
            return v;
        }
        self.with_worker(|w| std::mem::take(&mut w.island_out)).unwrap_or_default()
    }

    /// Islands the driver ended on its own account since the last call —
    /// their host went, the tree stopped asking, a frame would not apply,
    /// the session started over. The window drops their sockets, and must
    /// do so before it opens another island, which may be given the same
    /// owner.
    pub fn take_islands_ended(&mut self) -> Vec<u16> {
        if let Some(v) = self.with_local(Driver::take_islands_ended) {
            return v;
        }
        // Every reply carries them, computed after the request it answers,
        // so a host pruned by a page frame is reported by that frame's reply.
        self.with_worker(|w| std::mem::take(&mut w.islands_ended)).unwrap_or_default()
    }

    /// An island's session ended, or could not be opened. 01 §2.7: the page
    /// stands, keeps its nodes, and keeps the children that island's node
    /// was rendered with.
    pub fn island_ended(&mut self, owner: u16) {
        self.with_local(|d| d.island_ended(owner));
        self.with_worker(|w| {
            w.call(&Request::IslandEnded(owner));
        });
    }

    /// Name the tree just fed in as one fetched over HTTPS (01 §2.6).
    pub fn fetched_tree(&mut self, tree: [u8; 32]) {
        self.with_local(|d| d.fetched_tree(tree));
        self.with_worker(|w| {
            w.call(&Request::Fetched(tree));
        });
    }

    /// The opening frame, encoded.
    pub fn hello(&mut self) -> Vec<u8> {
        if let Some(b) = self.with_local(|d| d.hello().encode()) {
            return b;
        }
        match self.with_worker(|w| w.call(&Request::Hello).map(|r| r.payload)) {
            Some(Some(Payload::Hello(b))) => b,
            _ => Vec::new(),
        }
    }

    /// A frame from the server, as received. Returns encoded frames to send
    /// back.
    pub fn frame(&mut self, bytes: Vec<u8>) -> Vec<Vec<u8>> {
        if let Some(out) = self.with_local(|d| match Frame::decode(&bytes) {
            Ok(f) => d.handle_frame(f).iter().map(Frame::encode).collect(),
            Err(e) => {
                d.close(format!("bad frame: {e}"));
                Vec::new()
            }
        }) {
            return out;
        }
        self.with_worker(|w| w.call(&Request::Frame(bytes)).map(|r| r.status.outbound).unwrap_or_default()).unwrap_or_default()
    }

    /// Something the viewer did. Returns encoded frames to send.
    pub fn input(&mut self, input: Input) -> Vec<Vec<u8>> {
        if let Some(out) = self.with_local(|d| d.input(input.clone()).iter().map(Frame::encode).collect::<Vec<_>>()) {
            return out;
        }
        self.with_worker(|w| w.call(&Request::Input(input)).map(|r| r.status.outbound).unwrap_or_default()).unwrap_or_default()
    }

    /// Verified bytes for a hash.
    ///
    /// Moved, not copied: the closure `with_local` takes may not run, so
    /// handing it the bytes meant cloning them first in case the worker
    /// needed them instead — a second copy of every asset, up to 16 MiB,
    /// on the window's thread.
    pub fn asset_ready(&mut self, hash: Hash, bytes: Vec<u8>) {
        if let Backend::Local(d) = self {
            if let Ok(mut d) = d.lock() {
                d.asset_ready(hash, bytes);
            }
            return;
        }
        self.with_worker(|w| {
            w.call(&Request::AssetReady(hash, bytes));
        });
    }

    /// A hash that could not be fetched.
    pub fn asset_failed(&mut self, hash: Hash, why: String) {
        if self.with_local(|d| d.asset_failed(hash, why.clone())).is_some() {
            return;
        }
        self.with_worker(|w| {
            w.call(&Request::AssetFailed(hash, why));
        });
    }

    /// Hashes the tree needs and nobody fetched yet, and the largest any of
    /// them may be before its fetch is abandoned (01 §2.2): what is left of
    /// the session's asset budget once what the tree names is counted.
    pub fn pending_assets(&mut self) -> (Vec<Hash>, usize) {
        if let Some(h) = self.with_local(|d| {
            let hs = d.pending_assets();
            let room = if hs.is_empty() { 0 } else { d.asset_room() };
            (hs, room)
        }) {
            return h;
        }
        match self.with_worker(|w| w.call(&Request::PendingAssets).map(|r| r.payload)) {
            Some(Some(Payload::Assets(hs, room))) => (hs, usize::try_from(room).unwrap_or(usize::MAX)),
            _ => (Vec::new(), 0),
        }
    }

    /// Lay out and paint for a `w × h` device-pixel target. Returns the
    /// draw list and the encoded frames a scroll landing during the paint
    /// emitted, to send after drawing.
    pub fn paint(&mut self, w: u32, h: u32) -> (Arc<DrawList>, Vec<Vec<u8>>) {
        if let Some(out) = self.with_local(|d| {
            let list = d.paint(w, h);
            (list, d.take_pending().iter().map(Frame::encode).collect::<Vec<_>>())
        }) {
            return out;
        }
        let Backend::Remote { worker, atlas, images, pending_scenes } = self else {
            return (Arc::new(DrawList::default()), Vec::new());
        };
        let request = Request::Paint(w, h);
        let reply = match worker.lock() {
            Ok(mut worker) => worker.call(&request),
            Err(_) => None,
        };
        match reply {
            Some(Reply { status, payload: Payload::Paint { list, glyphs, images: image_rects, scenes: scene_assets } }) => {
                // Only what changed crosses the pipe.
                if let Ok(mut a) = atlas.lock() {
                    for (size, y0, y1, px) in glyphs {
                        if !a.set_rows(size, y0, y1, &px) {
                            eprintln!("eui: the worker sent glyph atlas rows of the wrong size");
                        }
                    }
                }
                if !image_rects.is_empty() {
                    if let Ok(mut i) = images.lock() {
                        for (rect, px) in image_rects {
                            if !i.set_region(rect, &px) {
                                eprintln!("eui: the worker sent an image atlas rectangle off the sheet or of the wrong size");
                            }
                        }
                    }
                }
                if !scene_assets.is_empty() {
                    if let Ok(mut q) = pending_scenes.lock() {
                        q.extend(scene_assets);
                    }
                }
                (list, status.outbound)
            }
            _ => (Arc::new(DrawList::default()), Vec::new()),
        }
    }

    /// Scene meshes and modules waiting for the GPU, taken once.
    ///
    /// The window asks for these before it draws: they are the only part of
    /// a scene that has to cross into this process at all, and they cross
    /// once per content hash rather than once per frame.
    pub fn take_scene_assets(&mut self) -> Vec<(Hash, crate::driver::SceneAsset)> {
        if let Some(out) = self.with_local(crate::driver::Driver::take_scene_assets) {
            return out;
        }
        match self {
            Backend::Remote { pending_scenes, .. } => pending_scenes.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default(),
            Backend::Local(_) => Vec::new(),
        }
    }

    /// How old the list last handed out is, in seconds — its own clock,
    /// which the vertex stage animates from (03 §5).
    pub fn list_age(&self, now: Instant) -> f32 {
        if let Some(age) = self.with_local(|d| d.list_age(now)) {
            return age;
        }
        self.with_worker(|w| now.saturating_duration_since(w.received).as_secs_f32()).unwrap_or(0.0)
    }

    /// The atlases the last draw list refers to, for the renderer's upload.
    pub fn with_atlases<T>(&mut self, f: impl FnOnce(&mut Atlas, &mut ImageAtlas) -> T) -> Option<T> {
        match self {
            Backend::Local(d) => d.lock().ok().map(|mut d| {
                let (a, i) = d.atlases_mut();
                f(a, i)
            }),
            Backend::Remote { atlas, images, .. } => {
                let (Ok(mut a), Ok(mut i)) = (atlas.lock(), images.lock()) else {
                    return None;
                };
                Some(f(&mut a, &mut i))
            }
        }
    }

    /// Advance the clock; true when a transition frame is due.
    pub fn tick(&mut self, now: Instant) -> bool {
        if let Some(due) = self.with_local(|d| d.tick(now)) {
            return due;
        }
        self.with_worker(|w| {
            // Nothing can be due before the worker said something would be:
            // skip the round trip at rest.
            let Some(ms) = w.status.next_due_ms else {
                return false;
            };
            // While the last list is being drawn again the clock is the
            // window's to keep: the driver would only say what the reply
            // already did, and the round trip is the one cost a repeated
            // frame has left.
            if w.repeat.as_ref().is_some_and(|r| r.until.is_none_or(|u| now < u)) {
                return w.due.is_some_and(|d| now >= d + Duration::from_millis(u64::from(ms)));
            }
            matches!(w.call(&Request::Tick).map(|r| r.payload), Some(Payload::Tick(true)))
        })
        .unwrap_or(false)
    }

    /// When the next transition frame is due, `None` at rest.
    pub fn next_frame_at(&self) -> Option<Instant> {
        if let Some(at) = self.with_local(|d| d.next_frame_at()) {
            return at;
        }
        self.with_worker(|w| {
            let ms = w.status.next_due_ms?;
            Some(w.due.unwrap_or_else(Instant::now) + Duration::from_millis(u64::from(ms)))
        })
        .flatten()
    }

    /// A frame should be drawn.
    pub fn needs_redraw(&self) -> bool {
        self.with_local(|d| d.needs_redraw()).or_else(|| self.with_worker(|w| w.status.needs_redraw)).unwrap_or(false)
    }

    /// Why the session ended, if it did.
    pub fn closed(&self) -> Option<String> {
        self.with_local(|d| d.closed().map(ToString::to_string)).or_else(|| self.with_worker(|w| w.status.closed.clone())).flatten()
    }

    /// Where an input method's candidate window goes: `x, y, w, h` in
    /// logical px, if a field has focus.
    pub fn ime_area(&self) -> Option<[f32; 4]> {
        self.with_local(|d| d.ime_area().map(|r| [r.x, r.y, r.w, r.h])).or_else(|| self.with_worker(|w| w.status.ime)).flatten()
    }

    /// The pointer's shape over what it is on.
    pub fn cursor(&self) -> eui_proto::Cursor {
        self.with_local(|d| d.cursor()).or_else(|| self.with_worker(|w| eui_proto::Cursor::from_u8(w.status.cursor).unwrap_or(eui_proto::Cursor::Default))).unwrap_or(eui_proto::Cursor::Default)
    }

    /// The palette this session is in.
    pub fn mode(&mut self) -> eui_proto::ThemeMode {
        self.with_local(|d| d.mode()).or_else(|| self.with_worker(|w| eui_proto::ThemeMode::from_u8(w.status.mode).unwrap_or_default())).unwrap_or_default()
    }

    /// Text the viewer copied since the last call.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.with_local(|d| d.take_clipboard()).or_else(|| self.with_worker(|w| w.status.clipboard.take())).flatten()
    }

    /// The address the viewer asked to open since the last call, checked.
    pub fn take_open(&mut self) -> Option<String> {
        self.with_local(|d| d.take_open()).or_else(|| self.with_worker(|w| w.status.opening.take())).flatten()
    }

    /// The lines a batch asked to say to the person since the last call,
    /// with the capability already checked (02 §5.2).
    pub fn take_notes(&mut self) -> Vec<crate::driver::Note> {
        self.with_local(Driver::take_notes).or_else(|| self.with_worker(|w| std::mem::take(&mut w.status.notes))).unwrap_or_default()
    }

    /// Spec 01 §2.1: raise the consent sheet, before anything is dialled.
    pub fn ask_consent(&mut self, asked: u32, name: &str) {
        if self.with_local(|d| d.ask_consent(asked, name)).is_some() {
            return;
        }
        self.with_worker(|w| {
            w.call(&Request::AskConsent { asked, name: name.to_owned() });
        });
    }

    /// What the person answered, once they have. Taken, so the window can
    /// ask on every pass and act once.
    pub fn take_consent(&mut self) -> Option<u32> {
        if let Some(said) = self.with_local(Driver::take_consent) {
            return said;
        }
        self.with_worker(|w| w.status.consent.take()).flatten()
    }

    /// Dialogs the tree asked for since the last call (spec 03 §3.2).
    pub fn take_file_asks(&mut self) -> Vec<FileAsk> {
        if let Some(asks) = self.with_local(|d| d.take_file_asks()) {
            return asks;
        }
        self.with_worker(|w| std::mem::take(&mut w.status.files)).unwrap_or_default()
    }

    /// Scans the tree asked for and the window has not started (03 §3.3).
    pub fn take_nfc_asks(&mut self) -> Vec<crate::driver::NfcAsk> {
        if let Some(asks) = self.with_local(|d| d.take_nfc_asks()) {
            return asks;
        }
        self.with_worker(|w| std::mem::take(&mut w.status.nfc)).unwrap_or_default()
    }

    /// A reader read a tag. Answers with the frames the event produced, for
    /// a driver in this process; a worker sends its own.
    pub fn scanned(&mut self, token: u32, uid: &str, records: &[crate::driver::NfcRecord]) -> Vec<Frame> {
        if let Some(out) = self.with_local(|d| d.scanned(token, uid, records)) {
            return out;
        }
        let records: Vec<(String, String)> = records.iter().map(|r| (r.kind.clone(), r.payload.clone())).collect();
        let _ = self.with_worker(|w| w.call(&Request::Scanned { token, uid: uid.to_owned(), records }));
        Vec::new()
    }

    /// A scan ended with nothing read.
    pub fn scan_ended(&mut self, token: u32) {
        if self.with_local(|d| d.scan_ended(token)).is_some() {
            return;
        }
        let _ = self.with_worker(|w| w.call(&Request::ScanEnded(token)));
    }

    /// Bytes a save is owed, for the window to put on disk.
    pub fn take_writes(&mut self) -> Vec<FileWrite> {
        if let Some(writes) = self.with_local(|d| d.take_writes()) {
            return writes;
        }
        self.with_worker(|w| std::mem::take(&mut w.status.writes)).unwrap_or_default()
    }

    /// A file is over the page, or is not: the frames that light the box.
    pub fn file_dragged(&mut self, at: Option<(f32, f32)>) -> Vec<Vec<u8>> {
        if let Some(out) = self.with_local(|d| d.file_dragged(at).iter().map(Frame::encode).collect::<Vec<_>>()) {
            return out;
        }
        match self.with_worker(|w| w.call(&Request::FileDragged { at })) {
            Some(Some(reply)) => reply.status.outbound,
            _ => Vec::new(),
        }
    }

    /// Files were let go over the page: an upload id each, and the frames
    /// that tell the server what is coming — the same arrival a dialog
    /// gives.
    pub fn file_dropped(&mut self, at: (f32, f32), files: Vec<(String, u64)>) -> (Vec<u32>, Vec<Vec<u8>>) {
        if let Some(out) = self.with_local(|d| {
            let (ids, frames) = d.file_dropped(at, files.clone());
            (ids, frames.iter().map(Frame::encode).collect::<Vec<_>>())
        }) {
            return out;
        }
        match self.with_worker(|w| w.call(&Request::FileDropped { at, files })) {
            Some(Some(reply)) => {
                let ids = match reply.payload {
                    Payload::Uploads(ids) => ids,
                    _ => Vec::new(),
                };
                (ids, reply.status.outbound)
            }
            _ => (Vec::new(), Vec::new()),
        }
    }

    /// The person chose files: an upload id each, and the frames that tell
    /// the server what is coming.
    pub fn picked(&mut self, token: u32, files: Vec<(String, u64)>) -> (Vec<u32>, Vec<Vec<u8>>) {
        if let Some(out) = self.with_local(|d| {
            let (ids, frames) = d.picked(token, files.clone());
            (ids, frames.iter().map(Frame::encode).collect::<Vec<_>>())
        }) {
            return out;
        }
        match self.with_worker(|w| w.call(&Request::Picked { token, files })) {
            Some(Some(reply)) => {
                let ids = match reply.payload {
                    Payload::Uploads(ids) => ids,
                    _ => Vec::new(),
                };
                (ids, reply.status.outbound)
            }
            _ => (Vec::new(), Vec::new()),
        }
    }

    /// A dialog was dismissed without choosing.
    pub fn dismissed(&mut self, token: u32) {
        if self.with_local(|d| d.dialog_dismissed(token)).is_some() {
            return;
        }
        self.with_worker(|w| {
            w.call(&Request::Dismissed(token));
        });
    }

    /// Bytes of an upload, framed for the wire.
    pub fn upload_chunk(&mut self, id: u32, bytes: Vec<u8>, last: bool) -> Vec<Vec<u8>> {
        if let Some(out) = self.with_local(|d| d.upload_chunk(id, &bytes, last).iter().map(Frame::encode).collect::<Vec<_>>()) {
            return out;
        }
        self.with_worker(|w| w.call(&Request::UploadChunk { id, bytes, last }).map(|r| r.status.outbound).unwrap_or_default()).unwrap_or_default()
    }

    /// The window could not read what was picked.
    pub fn upload_failed(&mut self, id: u32, why: String) -> Vec<Vec<u8>> {
        if let Some(out) = self.with_local(|d| d.upload_failed(id, why.clone()).iter().map(Frame::encode).collect::<Vec<_>>()) {
            return out;
        }
        self.with_worker(|w| w.call(&Request::UploadFailed(id, why)).map(|r| r.status.outbound).unwrap_or_default()).unwrap_or_default()
    }

    /// The person chose where a save goes; the server is asked for it.
    pub fn saving(&mut self, token: u32, name: String) -> Vec<Vec<u8>> {
        if let Some(out) = self.with_local(|d| d.saving(token, name.clone()).iter().map(Frame::encode).collect::<Vec<_>>()) {
            return out;
        }
        self.with_worker(|w| w.call(&Request::Saving { token, name }).map(|r| r.status.outbound).unwrap_or_default()).unwrap_or_default()
    }

    /// The viewer's desktop palette (05 §5), or none. Returns encoded
    /// frames to send: the viewport, when the palette's mode differs.
    pub fn desktop_theme(&mut self, mode: Option<ThemeMode>, colors: Vec<(eui_theme::Role, u32)>) -> Vec<Vec<u8>> {
        let wire: Vec<(u16, u32)> = colors.iter().map(|(r, c)| (r.id(), *c)).collect();
        if let Some(out) = self.with_local(|d| d.set_desktop_theme(mode, colors).iter().map(Frame::encode).collect::<Vec<_>>()) {
            return out;
        }
        self.with_worker(|w| w.call(&Request::DesktopTheme(mode, wire)).map(|r| r.status.outbound).unwrap_or_default()).unwrap_or_default()
    }

    /// The accessibility tree as painted.
    pub fn access_tree(&mut self) -> AccessSnapshot {
        if let Some(s) = self.with_local(|d| d.access_snapshot()) {
            return s;
        }
        match self.with_worker(|w| w.call(&Request::AccessTree).map(|r| r.payload)) {
            Some(Some(Payload::Access(s))) => s,
            _ => AccessSnapshot { nodes: Vec::new(), focus: 0, scale: 1.0 },
        }
    }

    /// The accessibility tree, unless it is the one the driver built at
    /// accessibility serial `since`: `None` then, and the snapshot with the
    /// serial it was built at otherwise. `0` is never a serial, so it always
    /// gets the tree.
    ///
    /// With a screen reader listening the window asked for the whole tree on
    /// every frame — a walk, a string per label and value, and on Linux the
    /// lot over the worker pipe — sixty times a second for a spinner. The
    /// tree only changes when the tree, the layout or the focus did, and
    /// the driver counts those.
    pub fn access_tree_since(&mut self, since: u64) -> Option<(u64, AccessSnapshot)> {
        if let Some(s) = self.with_local(|d| (d.access_serial() != since).then(|| (d.access_serial(), d.access_snapshot()))) {
            return s;
        }
        match self.with_worker(|w| w.call(&Request::AccessTreeSince(since)).map(|r| r.payload)) {
            Some(Some(Payload::AccessSince(serial, s))) => Some((serial, s)),
            Some(Some(Payload::None)) => None,
            _ => Some((0, AccessSnapshot { nodes: Vec::new(), focus: 0, scale: 1.0 })),
        }
    }

    /// An assistive technology's action on a node: focus, click, or one of
    /// the two moves of 03 §6. Returns encoded frames to send.
    pub fn access_action(&mut self, id: u64, action: u8) -> Vec<Vec<u8>> {
        if let Some(out) = self.with_local(|d| {
            let Some(ix) = d.node_for_accessibility(id) else {
                return Vec::new();
            };
            d.access_act(ix, action).iter().map(Frame::encode).collect::<Vec<_>>()
        }) {
            return out;
        }
        self.with_worker(|w| w.call(&Request::AccessAction(id, action)).map(|r| r.status.outbound).unwrap_or_default()).unwrap_or_default()
    }

    /// Whether this session would do anything with a back (06 §1.3).
    ///
    /// Asked on every `Alt+Left` and every press of a phone's back button,
    /// and answered without a round trip either way: the worker put it in
    /// its last reply, and a driver in this process answers from the tree.
    pub fn takes_back(&self) -> bool {
        self.with_local(|d| d.takes_back()).or_else(|| self.with_worker(|w| w.status.takes_back)).unwrap_or(false)
    }

    /// Whether the page has claimed `ArrowLeft`, and so whether `Alt+←` is
    /// the page's rather than the window's.
    pub fn claims_left(&self) -> bool {
        self.with_local(|d| d.claims("ArrowLeft")).or_else(|| self.with_worker(|w| w.status.claims_left)).unwrap_or(false)
    }

    /// Whether the page has claimed `f` (03 §3.1, §3.7), and so whether
    /// `Ctrl+F` / `⌘+F` belongs to the page rather than opening the find bar.
    pub fn claims_find(&self) -> bool {
        self.with_local(|d| d.claims("f")).or_else(|| self.with_worker(|w| w.status.claims_find)).unwrap_or(false)
    }

    /// Current find-in-page `(current_1based, total)` match status.
    pub fn find_status(&self) -> (usize, usize) {
        self.with_local(|d| d.find_status()).or_else(|| self.with_worker(|w| (w.status.find_status.0 as usize, w.status.find_status.1 as usize))).unwrap_or((0, 0))
    }

    /// 03 §3.7: set the find-in-page query and return `(current_1based, total)`.
    /// Also returns any outbound `scroll` frames emitted when revealing the
    /// first match.
    pub fn find_set(&mut self, query: &str) -> ((usize, usize), Vec<Vec<u8>>) {
        if let Some(res) = self.with_local(|d| {
            let st = d.find_set(query);
            let out = d.take_pending().iter().map(Frame::encode).collect();
            (st, out)
        }) {
            return res;
        }
        self.with_worker(|w| match w.call(&Request::FindSet(query.to_owned())) {
            Some(Reply { status, payload: Payload::FindStatus(c, t) }) => ((c as usize, t as usize), status.outbound),
            _ => ((0, 0), Vec::new()),
        })
        .unwrap_or(((0, 0), Vec::new()))
    }

    /// 03 §3.7: step to the next (`forward == true`) or previous match and
    /// return `(current_1based, total)` plus any outbound `scroll` frames.
    pub fn find_step(&mut self, forward: bool) -> ((usize, usize), Vec<Vec<u8>>) {
        if let Some(res) = self.with_local(|d| {
            let st = d.find_step(forward);
            let out = d.take_pending().iter().map(Frame::encode).collect();
            (st, out)
        }) {
            return res;
        }
        self.with_worker(|w| match w.call(&Request::FindStep(forward)) {
            Some(Reply { status, payload: Payload::FindStatus(c, t) }) => ((c as usize, t as usize), status.outbound),
            _ => ((0, 0), Vec::new()),
        })
        .unwrap_or(((0, 0), Vec::new()))
    }

    /// 03 §3.7: clear find-in-page highlights.
    pub fn find_clear(&mut self) {
        if self.with_local(Driver::find_clear).is_some() {
            return;
        }
        let _ = self.with_worker(|w| w.call(&Request::FindClear));
    }

    /// True while the platform's positioning should be running (06 §1.2).
    ///
    /// Asked on every pass of the loop, and it is a comparison either way:
    /// the worker already answered it in its last reply, and a driver in
    /// this process answers from a list it keeps.
    pub fn wants_location(&self) -> bool {
        self.with_local(|d| d.wants_location()).or_else(|| self.with_worker(|w| w.status.wants_location)).unwrap_or(false)
    }

    /// True while the person's MIDI instruments should be open (06 §1.4).
    pub fn wants_midi(&self) -> bool {
        self.with_local(|d| d.wants_midi()).or_else(|| self.with_worker(|w| w.status.wants_midi)).unwrap_or(false)
    }

    /// Hand the driver where the machine is. The radio is the window's; the
    /// rounding and the rate are the driver's.
    pub fn located(&mut self, latitude: f64, longitude: f64, accuracy_m: f64) {
        if self.with_local(|d| d.located(crate::driver::Fix { latitude, longitude, accuracy_m })).is_some() {
            return;
        }
        let _ = self.with_worker(|w| w.call(&Request::Located { latitude, longitude, accuracy_m }));
    }

    /// True while a picture is playing (03 §8).
    pub fn video_playing(&self) -> bool {
        self.with_local(|d| d.video_playing()).or_else(|| self.with_worker(|w| w.status.video)).unwrap_or(false)
    }

    /// True while any sound is loaded: the window opens its audio device
    /// only then, and closes it when nothing is left.
    pub fn audio_playing(&self) -> bool {
        self.with_local(|d| d.audio_playing()).or_else(|| self.with_worker(|w| w.status.audio)).unwrap_or(false)
    }

    /// Run `f` against the driver when it is in this process — tests, and
    /// the window's own diagnostics.
    pub fn driver<T>(&self, f: impl FnOnce(&Driver) -> T) -> Option<T> {
        match self {
            Backend::Local(d) => d.lock().ok().map(|d| f(&d)),
            Backend::Remote { .. } => None,
        }
    }

    /// What the last reply said, when the driver is in a worker.
    pub fn worker_status(&self) -> Option<Status> {
        self.with_worker(|w| w.status.clone())
    }
}
