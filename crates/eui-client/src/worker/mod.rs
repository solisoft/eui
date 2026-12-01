//! Spec 08 §10: the process boundary.
//!
//! Everything that reads bytes a server chose runs in a **worker** process:
//! the frame decoder, the tree, layout, text shaping, PNG decoding, the
//! bytecode VM — the whole [`Driver`]. The **window** process keeps what
//! needs the platform: winit, the GPU, TLS, the pin store, the clipboard,
//! the accessibility adapter. Between them, two pipes carry a small
//! request/reply protocol: the window forwards raw frames and inputs, the
//! worker answers with outbound frames and, on request, a draw list and
//! the atlas bitmaps behind it. The window never decodes a frame.
//!
//! On Linux the worker confines itself with [`crate::sandbox`] before it
//! reads a byte. Elsewhere it is still its own process: a crash or a
//! runaway allocation in the decoder takes the worker, not the window,
//! which reports the session ended and stays standing.
//!
//! [`Backend`] is what the window talks to: the same calls whether the
//! driver is in this process (`EUI_SANDBOX=0`, or when a worker cannot be
//! started) or across the boundary. The wire between the two is private
//! to this crate and unversioned: both ends are always the same binary.

use crate::time::{Duration, Instant};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use eui_proto::{Frame, ThemeMode};
use eui_render::{Atlas, Backdrop, DrawList, ImageAtlas, Quad, Run, Scroller, Xform};

use crate::a11y::{AccessNode, AccessRole, AccessSnapshot, AccessState, Checked};
use crate::assets::Hash;
use crate::driver::{Driver, FileAsk, FileWant, FileWrite, Input};

/// The argument that turns a binary into a worker.
pub const WORKER_ARG: &str = "--eui-worker";
/// The argument that runs one sandbox self-test and exits.
pub const SELFTEST_ARG: &str = "--eui-worker-selftest";

/// A message a reply can be at most: a draw list of the largest tree plus
/// both atlases, with room. The window enforces it on what the worker
/// says; the worker trusts the window.
const MAX_REPLY: usize = 64 << 20;

mod backend;
mod wire;

#[cfg(test)]
use backend::Repeat;
pub use backend::{AudioTap, Backend, Worker};
#[cfg(test)]
use wire::{get_quad, put_quad, R, W};
use wire::{read_message, write_message};
pub use wire::{Payload, Reply, Request, Status};

// --------------------------------------------------------------- worker

/// The worker's side: the driver, and the loop that answers requests until
/// the window closes the pipe. `sandbox` is what [`crate::sandbox::lock_down`]
/// said, reported back with the first reply.
pub fn serve(input: &mut impl Read, output: &mut impl Write, sandbox: Result<String, String>) -> std::io::Result<()> {
    let mut driver: Option<Driver> = None;
    let mut sandbox = Some(sandbox);
    // The list the last `Paint` reply carried. Held, so a list the driver
    // hands back again is recognised by address — and cannot share one with
    // a list made since, because this keeps it alive.
    let mut sent: Option<Arc<DrawList>> = None;
    loop {
        let bytes = match read_message(input, usize::MAX) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        let request = Request::decode(&bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let reply = match (&mut driver, request) {
            (_, Request::Config { w, h, scale, granted }) => {
                let mut d = Driver::new(w, h, scale, granted);
                // Both atlases start "dirty" so a first upload happens; the
                // window's own copies do the same, so nothing is owed yet.
                let (atlas, images) = d.atlases_mut();
                atlas.mark_clean();
                images.mark_clean();
                driver = Some(d);
                let status = driver.as_mut().map(status_of).unwrap_or_default();
                Reply { status, payload: Payload::Sandbox(sandbox.take().unwrap_or_else(|| Err("reported already".into()))) }
            }
            (None, _) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "a request before Config")),
            (Some(d), request) => {
                let payload = match request {
                    Request::Config { .. } => Payload::None,
                    Request::Close(why) => {
                        d.close(why);
                        Payload::None
                    }
                    Request::Located { latitude, longitude, accuracy_m } => {
                        d.located(crate::driver::Fix { latitude, longitude, accuracy_m });
                        Payload::None
                    }
                    Request::Scanned { token, uid, records } => {
                        let records: Vec<crate::driver::NfcRecord> = records.into_iter().map(|(kind, payload)| crate::driver::NfcRecord { kind, payload }).collect();
                        d.scanned(token, &uid, &records);
                        Payload::None
                    }
                    Request::ScanEnded(token) => {
                        d.scan_ended(token);
                        Payload::None
                    }
                    Request::Fetched(tree) => {
                        d.fetched_tree(tree);
                        Payload::None
                    }
                    Request::Grant(g) => {
                        d.grant(g);
                        Payload::None
                    }
                    Request::Hello => Payload::Hello(d.hello().encode()),
                    Request::Frame(b) => {
                        match Frame::decode(&b) {
                            Ok(f) => {
                                let out = d.handle_frame(f);
                                d.pending_mut().extend(out);
                            }
                            Err(e) => d.close(format!("bad frame: {e}")),
                        }
                        Payload::None
                    }
                    Request::Input(i) => {
                        let out = d.input(i);
                        d.pending_mut().extend(out);
                        Payload::None
                    }
                    Request::AssetReady(h, b) => {
                        d.asset_ready(h, b);
                        Payload::None
                    }
                    Request::AssetFailed(h, why) => {
                        d.asset_failed(h, why);
                        Payload::None
                    }
                    Request::PendingAssets => {
                        let hs = d.pending_assets();
                        // The walk is paid for only when something is owed.
                        let room = if hs.is_empty() { 0 } else { d.asset_room() };
                        Payload::Assets(hs, room as u64)
                    }
                    Request::IslandsWanted => Payload::Islands(d.islands_wanted().into_iter().filter_map(|(ix, path)| Some((d.session().node(ix)?.id, path))).collect()),
                    Request::OpenIsland(node, path) => Payload::Owner(d.session().lookup(node).and_then(|ix| d.open_island(ix, &path))),
                    Request::IslandFrame(owner, bytes) => {
                        match eui_proto::Frame::decode(&bytes) {
                            // An island sends what any session sends, and
                            // only a `Batch` changes its tree. Anything else
                            // is the island's server saying something a
                            // client answers the same way it always did —
                            // except that it must not reach the page's
                            // driver as though the page had said it.
                            Ok(eui_proto::Frame::Batch(b)) => {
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
                        Payload::None
                    }
                    Request::IslandEnded(owner) => {
                        d.island_ended(owner);
                        Payload::None
                    }
                    Request::Paint(w, h) => {
                        // The window answers ticks itself while it draws
                        // the last list again, so the clock here has to be
                        // moved on before the paint that ends that.
                        d.tick(Instant::now());
                        let list = d.paint(w, h);
                        let (atlas, images) = d.atlases_mut();
                        let glyphs: Vec<(u32, u32, u32, Vec<u8>)> = atlas.dirty_bands().iter().map(|&(y0, y1)| (atlas.size(), y0, y1, atlas.rows(y0, y1).to_vec())).collect();
                        atlas.mark_clean();
                        // A rectangle apiece, not the rows it sits on: a
                        // video's frame crosses as its own texels.
                        let rects: Vec<([u32; 4], Vec<u8>)> = images.dirty_regions().iter().map(|&r| (r, images.region_bytes(r))).collect();
                        images.mark_clean();
                        let images = rects;
                        let scenes = d.take_scene_assets();
                        if sent.as_ref().is_some_and(|s| Arc::ptr_eq(s, &list)) {
                            Payload::PaintAgain { glyphs, images, scenes }
                        } else {
                            sent = Some(Arc::clone(&list));
                            Payload::Paint { list, glyphs, images, scenes }
                        }
                    }
                    Request::Tick => Payload::Tick(d.tick(Instant::now())),
                    Request::AccessTree => Payload::Access(d.access_snapshot()),
                    Request::AccessTreeSince(since) => match d.access_serial() {
                        now if now == since => Payload::None,
                        now => Payload::AccessSince(now, d.access_snapshot()),
                    },
                    Request::AccessAction(id, action) => {
                        if let Some(ix) = d.node_for_accessibility(id) {
                            let out = d.access_act(ix, action);
                            d.pending_mut().extend(out);
                        }
                        Payload::None
                    }
                    Request::Audio { frames, channels, rate } => {
                        let channels = u16::from(channels).clamp(1, 2);
                        let n = (frames as usize).saturating_mul(usize::from(channels)).min(1 << 20);
                        let mut pcm = vec![0.0f32; n];
                        let out = d.fill_audio(&mut pcm, channels, rate);
                        d.pending_mut().extend(out);
                        Payload::Pcm(pcm)
                    }
                    Request::Picked { token, files } => {
                        let (ids, out) = d.picked(token, files);
                        d.pending_mut().extend(out);
                        Payload::Uploads(ids)
                    }
                    Request::FileDragged { at } => {
                        let out = d.file_dragged(at);
                        d.pending_mut().extend(out);
                        Payload::None
                    }
                    Request::FileDropped { at, files } => {
                        let (ids, out) = d.file_dropped(at, files);
                        d.pending_mut().extend(out);
                        Payload::Uploads(ids)
                    }
                    Request::FindSet(q) => {
                        let (cur, total) = d.find_set(&q);
                        Payload::FindStatus(u32::try_from(cur).unwrap_or(u32::MAX), u32::try_from(total).unwrap_or(u32::MAX))
                    }
                    Request::FindStep(fwd) => {
                        let (cur, total) = d.find_step(fwd);
                        Payload::FindStatus(u32::try_from(cur).unwrap_or(u32::MAX), u32::try_from(total).unwrap_or(u32::MAX))
                    }
                    Request::FindClear => {
                        d.find_clear();
                        Payload::None
                    }
                    Request::AskConsent { asked, name } => {
                        d.ask_consent(asked, &name);
                        Payload::None
                    }
                    Request::Dismissed(token) => {
                        d.dialog_dismissed(token);
                        Payload::None
                    }
                    Request::UploadChunk { id, bytes, last } => {
                        let out = d.upload_chunk(id, &bytes, last);
                        d.pending_mut().extend(out);
                        Payload::None
                    }
                    Request::UploadFailed(id, why) => {
                        let out = d.upload_failed(id, why);
                        d.pending_mut().extend(out);
                        Payload::None
                    }
                    Request::Saving { token, name } => {
                        let out = d.saving(token, name);
                        d.pending_mut().extend(out);
                        Payload::None
                    }
                    Request::DesktopTheme(mode, colors) => {
                        let colors = colors.into_iter().filter_map(|(id, c)| eui_theme::Role::from_id(id).ok().map(|r| (r, c))).collect();
                        let out = d.set_desktop_theme(mode, colors);
                        d.pending_mut().extend(out);
                        Payload::None
                    }
                };
                Reply { status: status_of(d), payload }
            }
        };
        write_message(output, &reply.encode())?;
    }
}

/// The driver's state the window will ask about, taken now. Outbound
/// frames are whatever accumulated since the last reply: what a frame or
/// an input produced, and what a paint's scroll landing emitted.
fn status_of(d: &mut Driver) -> Status {
    let now = Instant::now();
    Status {
        outbound: d.take_pending().iter().map(Frame::encode).collect(),
        island_outbound: d.take_island_pending().iter().map(|(o, f)| (*o, f.encode())).collect(),
        islands_ended: d.take_islands_ended(),
        needs_redraw: d.needs_redraw(),
        closed: d.closed().map(|c| format!("{c:?}")),
        ime: d.ime_area().map(|r| [r.x, r.y, r.w, r.h]),
        clipboard: d.take_clipboard(),
        opening: d.take_open(),
        next_due_ms: d.next_frame_at().map(|at| u32::try_from(at.saturating_duration_since(now).as_millis()).unwrap_or(u32::MAX)),
        cursor: d.cursor().to_u8(),
        mode: d.mode() as u8,
        audio: d.audio_playing(),
        video: d.video_playing(),
        wants_location: d.wants_location(),
        wants_midi: d.wants_midi(),
        takes_back: d.takes_back(),
        claims_left: d.claims("ArrowLeft"),
        claims_find: d.claims("f"),
        find_status: {
            let (c, t) = d.find_status();
            (u32::try_from(c).unwrap_or(u32::MAX), u32::try_from(t).unwrap_or(u32::MAX))
        },
        consent: d.take_consent(),
        files: d.take_file_asks(),
        nfc: d.take_nfc_asks(),
        writes: d.take_writes(),
        notes: d.take_notes(),
    }
}

/// Leave SIGINT, SIGTERM and SIGHUP to the window process: a worker that
/// died on a terminal's Ctrl+C would take the session with it while the
/// window was still shutting down in order.
#[cfg(unix)]
fn ignore_terminal_signals() {
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        let _ = signal_hook::flag::register(sig, std::sync::Arc::clone(&flag));
    }
}

#[cfg(not(unix))]
fn ignore_terminal_signals() {}

/// Build and drop a driver so that everything that initialises itself
/// lazily has done so before the sandbox closes — the text engine's font
/// loader starts a thread pool, and asks the system for its core count.
///
/// The decode threads are among them (`decode.rs`): a driver starts the
/// process's pool, and after the lock-down a thread cannot be created — the
/// filter kills the worker on the `clone3` — so it must be started here.
fn warm_up() {
    drop(Driver::new(1.0, 1.0, 1.0, 0));
}

/// A worker must run under [`crate::sandbox::ARENA_TUNABLE`], and glibc
/// reads it only when the process starts. The window sets it; a worker
/// launched some other way — a self-test, a host that spawns its own —
/// runs itself again with it set. Nothing is confined yet at this point.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn arena_limit_or_exec(args: &[String]) {
    use std::os::unix::process::CommandExt;
    let tunable = crate::sandbox::ARENA_TUNABLE;
    if std::env::var("GLIBC_TUNABLES").is_ok_and(|v| v == tunable) {
        return;
    }
    if let Ok(me) = std::env::current_exe() {
        let err = Command::new(me).args(args).env("GLIBC_TUNABLES", tunable).exec();
        eprintln!("eui worker: could not restart under {tunable}: {err}");
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn arena_limit_or_exec(_args: &[String]) {}

/// The worker binary's entry: `Some(exit code)` when `args` name a worker
/// role, `None` when this is an ordinary launch. A host binary that embeds
/// the client calls this first thing in `main`, so the process it spawns
/// for the worker — itself — takes the role.
pub fn entry(args: &[String]) -> Option<i32> {
    let first = args.first().map(String::as_str)?;
    if first == WORKER_ARG || first == SELFTEST_ARG {
        arena_limit_or_exec(args);
    }
    match first {
        WORKER_ARG => {
            // A terminal's Ctrl+C reaches the whole process group; the
            // worker leaves when its window does, not before.
            ignore_terminal_signals();
            warm_up();
            let sandbox = crate::sandbox::lock_down();
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            let mut input = BufReader::new(stdin.lock());
            let mut output = BufWriter::new(stdout.lock());
            Some(match serve(&mut input, &mut output, sandbox) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("eui worker: {e}");
                    1
                }
            })
        }
        SELFTEST_ARG => Some(selftest(args.get(1).map(String::as_str).unwrap_or(""))),
        _ => None,
    }
}

/// Lock down, then try one thing the worker must not be able to do. Exit
/// `0` when the attempt was refused, `3` when it went through; a seccomp
/// kill ends the process on a signal before either.
fn selftest(what: &str) -> i32 {
    warm_up();
    match crate::sandbox::lock_down() {
        Ok(s) => eprintln!("sandbox: {s}"),
        Err(e) => eprintln!("sandbox: {e}"),
    }
    let attempt: Result<(), String> = match what {
        "none" => Ok(()),
        "fs" => std::fs::read("/etc/hostname").map(|_| ()).map_err(|e| e.to_string()),
        "net" => std::net::TcpStream::connect("127.0.0.1:9").map(|_| ()).map_err(|e| e.to_string()),
        "exec" => Command::new("/bin/true").status().map(|_| ()).map_err(|e| e.to_string()),
        // Not a refusal but a survival: what a sound does when it stops.
        // A decode thread grows its arena and frees it all, and glibc
        // trims the heap — which, the first time, it does only after
        // asking `/proc/sys/vm/overcommit_memory` whether it may, unless
        // `sandbox::ARENA_TUNABLE` has told it never to.
        "shrink" => {
            let grown = crate::decode::on_pool(|| {
                let blocks: Vec<Vec<u8>> = (0..256).map(|_| vec![1u8; 64 * 1024]).collect();
                drop(std::hint::black_box(blocks));
            });
            return if grown {
                eprintln!("freed and still here");
                0
            } else {
                eprintln!("no decode thread to grow");
                4
            };
        }
        other => {
            eprintln!("unknown self-test {other:?}");
            return 2;
        }
    };
    match (what, attempt) {
        ("none", _) => 0,
        (_, Err(e)) => {
            eprintln!("refused: {e}");
            0
        }
        (_, Ok(())) => {
            eprintln!("went through");
            3
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn requests_round_trip() {
        let all = vec![
            Request::Config { w: 1.5, h: 2.5, scale: 2.0, granted: 7 },
            Request::Grant(3),
            Request::Hello,
            Request::Frame(vec![1, 2, 3]),
            Request::Input(Input::PointerMove(1.0, 2.0)),
            Request::Input(Input::Key { key: "Enter".into(), modifiers: 2, down: true }),
            Request::Input(Input::Mode(ThemeMode::Dark)),
            Request::Input(Input::Unfocused),
            Request::Input(Input::Midi(vec![[3, 0x90, 60, 100], [0, 0x80, 60, 0]])),
            Request::AssetReady([7; 32], vec![9; 10]),
            Request::AssetFailed([8; 32], "gone".into()),
            Request::PendingAssets,
            Request::Paint(640, 480),
            Request::Tick,
            Request::AccessTree,
            Request::AccessTreeSince(7),
            Request::AccessAction(42, 1),
            Request::DesktopTheme(Some(ThemeMode::Dark), vec![(1, 0x101a26ff), (9, 0xf7a96aff)]),
            Request::DesktopTheme(None, Vec::new()),
            Request::Audio { frames: 512, channels: 2, rate: 48_000 },
            Request::FindSet("alpha".into()),
            Request::FindStep(true),
            Request::FindStep(false),
            Request::FindClear,
        ];
        for r in all {
            assert_eq!(Request::decode(&r.encode()), Ok(r));
        }
    }

    /// The window may draw a repeatable frame again, but it must not *do* it
    /// again: the frames bound for the server, the clipboard hand-off, the
    /// IME rect and the atlas rows all answer something that happened once.
    #[test]
    fn a_repeated_frame_carries_the_list_and_nothing_that_happens_once() {
        let list = |gpu_only: bool| DrawList {
            quads: vec![Quad { rect: [1.0; 4], params: [8.0; 4], fill: [3.0; 4], stroke: [4.0; 4], uv: [5.0; 4], extra: [0.0; 4], spin: [2.0, 3.0, 0.0, 0.0], from: [0; 8], bounce: 0.0 }],
            runs: vec![Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }],
            clips: vec![[0, 0, 10, 10]],
            clear: [0.5; 4],
            wants_frame: true,
            gpu_only,
            repeat_until_ms: u32::MAX,
            serial: 7,
            cpu_bound: false,
            departures: Vec::new(),
            xforms: Vec::new(),
            scrollers: Vec::new(),
            backdrop: None,
            scenes: Vec::new(),
        };
        let status = Status {
            outbound: vec![vec![1, 2]],
            needs_redraw: true,
            clipboard: Some("copied".into()),
            ime: Some([1.0; 4]),
            next_due_ms: Some(16),
            // States, not events: a repeat must say the same thing about
            // them as the frame it repeats.
            cursor: eui_proto::Cursor::Text.to_u8(),
            claims_left: true,
            claims_find: true,
            find_status: (2, 5),
            takes_back: true,
            audio: true,
            ..Status::default()
        };
        let paint = |l: DrawList, st: Status| Reply {
            status: st,
            payload: Payload::Paint {
                list: Arc::new(l),
                glyphs: vec![(2, 1, 2, vec![0, 1])],
                images: vec![([0, 0, 1, 2], vec![7; 8])],
                scenes: vec![([9; 32], crate::driver::SceneAsset::Shader("@fragment fn fs_main() {}".into()))],
            },
        };
        let t0 = Instant::now();

        let repeat = Repeat::of(&paint(list(true), status.clone()), t0).expect("a list the driver said may be drawn again");
        let again = repeat.answer(t0 + Duration::from_millis(5)).expect("and it is, for as long as nothing reaches the driver");
        let Payload::Paint { list: kept, glyphs, images, scenes } = &again.payload else { panic!("still a paint") };
        // The beam stays a beam: a pointer resting on a field must not see
        // the arrow for every frame a spinner elsewhere repeats.
        assert_eq!(again.status.cursor, eui_proto::Cursor::Text.to_u8(), "a repeated frame keeps the pointer's shape");
        assert!(again.status.claims_left && again.status.claims_find && again.status.takes_back, "and what the page claimed");
        assert_eq!(again.status.find_status, (2, 5), "and the find-in-page match count");
        assert!(again.status.audio, "and that a sound is still loaded");
        assert_eq!(**kept, list(true), "the list itself is what gets drawn again");
        assert!(glyphs.is_empty() && images.is_empty(), "the atlas rows already landed");
        // The easiest line in this file to leave out, and the most
        // expensive: replaying a scene's mesh would re-upload it on every
        // frame for as long as the scene turns.
        assert!(scenes.is_empty(), "and so did the scene's mesh and module");
        assert!(again.status.outbound.is_empty(), "the server must not be told twice");
        assert!(again.status.clipboard.is_none(), "nor the clipboard written twice");
        assert!(again.status.ime.is_none());
        assert!(again.status.needs_redraw, "but a redraw is still wanted");
        assert_eq!(again.status.next_due_ms, Some(16), "and still due when it was");
        assert!(repeat.answer(t0 + Duration::from_secs(3600)).is_some(), "an hour on, still the same list: nothing has reached the driver");

        assert!(Repeat::of(&paint(list(false), status.clone()), t0).is_none(), "anything else owed and the driver must be asked");
        let closed = Status { closed: Some("gone".into()), ..status.clone() };
        assert!(Repeat::of(&paint(list(true), closed), t0).is_none(), "a closed session is not repeated");
        assert!(Repeat::of(&Reply { status: Status::default(), payload: Payload::None }, t0).is_none(), "and only a paint is");

        // A tick is the clock, which the window keeps itself while it
        // repeats; anything else may change what the tree paints.
        assert!(Repeat::survives(&Request::Tick), "a tick does not evict the list");
        assert!(Repeat::survives(&Request::Paint(1, 1)));
        assert!(!Repeat::survives(&Request::Input(Input::PointerMove(1.0, 1.0))), "an input does");
        assert!(!Repeat::survives(&Request::Frame(vec![])), "so does a frame");

        // A list with a timer in it runs out: due no later than that, and
        // then the driver is asked.
        let timed = DrawList { repeat_until_ms: 100, ..list(true) };
        let repeat = Repeat::of(&paint(timed, status), t0).expect("repeatable until the timer");
        assert_eq!(repeat.until, Some(t0 + Duration::from_millis(100)));
        let late = repeat.answer(t0 + Duration::from_millis(90)).expect("still on");
        assert_eq!(late.status.next_due_ms, Some(10), "due when the list runs out, not a cadence later");
        assert!(repeat.answer(t0 + Duration::from_millis(100)).is_none(), "and then it is the driver's turn");
    }

    /// Every pattern of zero and non-zero parts survives the pipe, and a
    /// glyph's worth costs what it should. Bit 0 is a bounce's height
    /// (03 §5): the rect, which it used to name, is always there.
    #[test]
    fn a_quad_crosses_the_pipe_sparsely_and_whole() {
        let full = Quad { rect: [1.0; 4], params: [2.0; 4], fill: [3.0; 4], stroke: [4.0; 4], uv: [5.0; 4], extra: [6.0; 4], spin: [7.0; 4], from: [1, 2, 3, 4, 5, 6, 7, 8], bounce: 9.5 };
        for mask in 0u8..=255 {
            let mut q = full;
            let parts: [&mut [f32; 4]; 6] = [&mut q.params, &mut q.fill, &mut q.stroke, &mut q.uv, &mut q.extra, &mut q.spin];
            for (i, part) in parts.into_iter().enumerate() {
                if mask & (1 << (i + 1)) == 0 {
                    *part = [0.0; 4];
                }
            }
            if mask & 1 == 0 {
                q.bounce = 0.0;
            }
            if mask & (1 << 7) == 0 {
                q.from = [0; 8];
            }
            let mut w = W(Vec::new());
            put_quad(&mut w, &q);
            let bytes = w.0;
            let mut r = R { b: &bytes, i: 0 };
            assert_eq!(get_quad(&mut r).unwrap(), q, "mask {mask:#b}");
            let parts = usize::from((mask & 126).count_ones() as u8);
            assert_eq!(bytes.len(), 1 + 16 + 16 * parts + if mask & 1 != 0 { 4 } else { 0 } + if mask & 128 != 0 { 16 } else { 0 });
        }
        // A glyph: rect, params, fill, uv.
        let glyph = Quad { rect: [1.0; 4], params: [0.0, 0.0, 1.0, 1.0], fill: [1.0; 4], uv: [0.5; 4], ..Quad::default() };
        let mut w = W(Vec::new());
        put_quad(&mut w, &glyph);
        assert_eq!(w.0.len(), 65);
    }

    #[test]
    fn replies_round_trip() {
        let status = Status {
            outbound: vec![vec![1], vec![2, 3]],
            // 01 §2.7: tagged with the owner that owes them, and carried in
            // a field of their own so that they cannot become the page's.
            island_outbound: vec![(1, vec![4, 5]), (7, vec![6])],
            islands_ended: vec![2, 8],
            needs_redraw: true,
            closed: Some("x".into()),
            ime: Some([1.0, 2.0, 3.0, 4.0]),
            clipboard: Some("c".into()),
            opening: Some("https://example.test/a".into()),
            next_due_ms: Some(16),
            cursor: 1,
            mode: 1,
            audio: true,
            video: false,
            wants_location: true,
            wants_midi: true,
            takes_back: true,
            claims_left: true,
            claims_find: true,
            find_status: (2, 5),
            consent: Some(eui_proto::caps::FS_PICK | eui_proto::caps::CLIPBOARD_READ),
            files: vec![
                FileAsk { token: 3, node: 9, want: FileWant::Open { accept: "csv".into(), multiple: true, max: 1 << 20, source: crate::driver::PickSource::Held } },
                FileAsk { token: 4, node: 10, want: FileWant::Save { name: "export.csv".into() } },
                FileAsk { token: 5, node: 11, want: FileWant::Open { accept: "jpg".into(), multiple: false, max: 1 << 23, source: crate::driver::PickSource::Camera } },
            ],
            nfc: vec![crate::driver::NfcAsk { token: 6, node: 12, prompt: "Hold it near the label".into() }],
            writes: vec![FileWrite { token: 4, flag: eui_proto::Chunked::Last, bytes: vec![7, 7, 7] }],
            notes: vec![
                crate::driver::Note { title: "Nouveau message".into(), body: "Ana: on déjeune ?".into(), tag: "thread-7".into() },
                crate::driver::Note { title: "Sans corps".into(), body: String::new(), tag: String::new() },
            ],
        };
        let list = DrawList {
            quads: vec![Quad { rect: [1.0; 4], params: [2.0; 4], fill: [3.0; 4], stroke: [4.0; 4], uv: [5.0; 4], extra: [6.0; 4], spin: [0.0; 4], from: [1, 2, 3, 4, 5, 65535, 7, 8], bounce: 12.0 }],
            runs: vec![Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }],
            clips: vec![[0, 0, 10, 10]],
            clear: [0.5; 4],
            wants_frame: true,
            gpu_only: true,
            repeat_until_ms: 250,
            serial: 0x1234_5678_9abc,
            cpu_bound: false,
            departures: Vec::new(),
            xforms: vec![Xform { from: [320.0, 0.0, 1.0, 1.0], to: [0.0, 0.0, 1.0, 1.0], clock: [-0.02, 0.18, 1.0, 0.0], pivot: [160.0, 240.0, 0.0, 0.0] }],
            scrollers: vec![Scroller { from: [0.0, -40.0], to: [0.0, 0.0], t0: -0.05, dur: 0.1, curve: 2, pad: 0 }],
            backdrop: None,
            scenes: vec![eui_render::SceneDraw {
                id: 0x9876_5432,
                rect: [10.0, 20.0, 80.0, 60.0],
                shader: [3; 32],
                mesh: [4; 32],
                uniforms: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
                clear: [0.0, 0.0, 0.0, 0.0],
                flags: eui_render::SCENE_DEPTH,
                fps: 30,
            }],
        };
        let snap = AccessSnapshot {
            nodes: vec![
                AccessNode {
                    id: 1,
                    role: AccessRole::Button,
                    bounds: [1.0, 2.0, 3.0, 4.0],
                    label: "Go".into(),
                    value: String::new(),
                    click: true,
                    focus: true,
                    move_prev: false,
                    move_next: false,
                    children: vec![],
                    // Non-zero on one node and 0 on the other, so the round
                    // trip covers a set the field is on *and* the absent
                    // case — a dropped field would survive a fixture that
                    // was 0 everywhere.
                    active_descendant: 7,
                    // And a placeholder beside a description, the two strings
                    // the state carries, so one read in the other's place shows.
                    state: AccessState { description: "Where it goes".into(), placeholder: "Search mail".into(), ..AccessState::default() },
                },
                AccessNode {
                    id: 0,
                    role: AccessRole::Window,
                    bounds: [0.0; 4],
                    label: "EUI".into(),
                    value: String::new(),
                    click: false,
                    focus: false,
                    move_prev: false,
                    move_next: false,
                    children: vec![1],
                    active_descendant: 0,
                    state: AccessState::default(),
                },
            ],
            focus: 1,
            scale: 2.0,
        };
        let all = vec![
            Payload::None,
            Payload::Sandbox(Ok("ok".into())),
            Payload::Sandbox(Err("no".into())),
            Payload::Hello(vec![1, 2]),
            Payload::Assets(vec![[1; 32], [2; 32]], 12_345),
            Payload::Paint {
                list: Arc::new(list),
                glyphs: vec![(2, 1, 2, vec![0, 1]), (2, 0, 1, vec![3, 4])],
                images: vec![([0, 0, 1, 2], vec![7; 8]), ([2040, 2040, 8, 1], vec![1; 32])],
                scenes: vec![(
                    [4; 32],
                    crate::driver::SceneAsset::Mesh(crate::mesh::Mesh {
                        vertices: vec![eui_render::scene::Vertex { pos: [0.0, 0.0, 0.0], normal: [0.0, 0.0, 1.0], uv: [0.0, 0.0] }; 3],
                        indices: vec![0, 1, 2],
                    }),
                )],
            },
            Payload::PaintAgain { glyphs: vec![(2, 1, 2, vec![0, 1])], images: vec![([4, 4, 1, 1], vec![9; 4])], scenes: vec![([5; 32], crate::driver::SceneAsset::Shader("fn main() {}".into()))] },
            Payload::Tick(true),
            Payload::Access(snap.clone()),
            Payload::AccessSince(9, snap),
            Payload::Pcm(vec![0.0, 0.25, -0.5, 1.0]),
            Payload::FindStatus(2, 5),
        ];
        for payload in all {
            let reply = Reply { status: status.clone(), payload };
            assert_eq!(Reply::decode(&reply.encode()), Ok(reply));
        }
        assert!(Reply::decode(&[1, 2, 3]).is_err());
    }

    #[test]
    fn the_loop_answers_over_buffers() {
        // A worker over in-memory pipes: configure, hello, paint.
        let mut script = Vec::new();
        for r in [Request::Config { w: 100.0, h: 50.0, scale: 1.0, granted: 0 }, Request::Hello, Request::Paint(100, 50)] {
            let bytes = r.encode();
            script.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            script.extend_from_slice(&bytes);
        }
        let mut input = std::io::Cursor::new(script);
        let mut output = Vec::new();
        serve(&mut input, &mut output, Ok("test".into())).unwrap();
        let mut replies = Vec::new();
        let mut cursor = std::io::Cursor::new(output);
        while let Ok(b) = read_message(&mut cursor, MAX_REPLY) {
            replies.push(Reply::decode(&b).unwrap());
        }
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0].payload, Payload::Sandbox(Ok("test".into())));
        assert!(matches!(&replies[1].payload, Payload::Hello(b) if Frame::decode(b).is_ok()));
        assert!(matches!(&replies[2].payload, Payload::Paint { .. }));
    }

    /// The driver answering a paint with the list it answered the last one
    /// with is said in a few bytes, not the list again: a pointer that moved
    /// without changing anything no longer costs the pipe a whole list.
    #[test]
    fn the_same_list_again_is_not_sent_again() {
        let mut script = Vec::new();
        let welcome = Frame::Welcome(eui_proto::Welcome { version: 1, session: [0; 16], start: eui_proto::Start::Fresh }).encode();
        for r in [Request::Config { w: 100.0, h: 50.0, scale: 1.0, granted: 0 }, Request::Frame(welcome), Request::Paint(100, 50), Request::Paint(100, 50)] {
            let bytes = r.encode();
            script.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            script.extend_from_slice(&bytes);
        }
        let mut input = std::io::Cursor::new(script);
        let mut output = Vec::new();
        serve(&mut input, &mut output, Ok("test".into())).unwrap();
        let mut sizes = Vec::new();
        let mut replies = Vec::new();
        let mut cursor = std::io::Cursor::new(output);
        while let Ok(b) = read_message(&mut cursor, MAX_REPLY) {
            sizes.push(b.len());
            replies.push(Reply::decode(&b).unwrap());
        }
        assert_eq!(replies.len(), 4);
        assert!(matches!(&replies[2].payload, Payload::Paint { .. }), "the first paint carries its list");
        assert!(matches!(&replies[3].payload, Payload::PaintAgain { .. }), "the second is the same list, said once: {:?}", replies[3].payload);
        assert!(sizes[3] < sizes[2], "and it is smaller than the list: {sizes:?}");
    }

    #[test]
    fn find_and_claims_find_cross_the_worker_pipe() {
        use eui_proto::{Batch, Display, EventKind, FlatNode, Handler, NodeKind, Op, StyleRecord, Subtree, TextRef, Value};
        let welcome = Frame::Welcome(eui_proto::Welcome { version: eui_proto::PROTOCOL_VERSION, session: [1; 16], start: eui_proto::Start::Fresh }).encode();
        let batch = Frame::Batch(Batch {
            seq: 1,
            ops: vec![
                Op::DefAtom { id: 1, value: "keys".into() },
                Op::DefAtom { id: 2, value: "k".into() },
                Op::DefStyle { id: 1, record: StyleRecord { display: Display::Column, ..Default::default() } },
                Op::Mount(Subtree {
                    nodes: vec![
                        FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 1), handlers: (0, 1), child_count: 2 },
                        FlatNode { kind: NodeKind::Text, id: 2, style: 1, key: 0, text: Some(TextRef::Inline("Hello alpha".into())), props: (0, 0), handlers: (0, 0), child_count: 0 },
                        FlatNode { kind: NodeKind::Text, id: 3, style: 1, key: 0, text: Some(TextRef::Inline("Second ALPHA".into())), props: (0, 0), handlers: (0, 0), child_count: 0 },
                    ],
                    props: vec![(1, Value::List(vec![Value::Str("f".into())]))],
                    handlers: vec![(EventKind::KeyDown, Handler::Server(2))],
                }),
            ],
        })
        .encode();
        let mut script = Vec::new();
        for r in [
            Request::Config { w: 400.0, h: 200.0, scale: 1.0, granted: 0 },
            Request::Frame(welcome),
            Request::Frame(batch),
            Request::Paint(400, 200),
            Request::Input(Input::Key { key: "Tab".into(), modifiers: 0, down: true }),
            Request::FindSet("alpha".into()),
            Request::FindStep(true),
            Request::FindClear,
        ] {
            let bytes = r.encode();
            script.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            script.extend_from_slice(&bytes);
        }
        let mut input = std::io::Cursor::new(script);
        let mut output = Vec::new();
        serve(&mut input, &mut output, Ok("test".into())).unwrap();
        let mut replies = Vec::new();
        let mut cursor = std::io::Cursor::new(output);
        while let Ok(b) = read_message(&mut cursor, MAX_REPLY) {
            replies.push(Reply::decode(&b).unwrap());
        }
        assert_eq!(replies.len(), 8);
        assert!(replies[4].status.claims_find, "focused node claiming 'f' must set Status.claims_find");
        assert_eq!(replies[5].payload, Payload::FindStatus(1, 2));
        assert_eq!(replies[5].status.find_status, (1, 2));
        assert_eq!(replies[6].payload, Payload::FindStatus(2, 2));
        assert_eq!(replies[6].status.find_status, (2, 2));
        assert_eq!(replies[7].status.find_status, (0, 0));
    }
}
