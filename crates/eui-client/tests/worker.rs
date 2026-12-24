//! The process boundary of spec 08 §10, end to end: a real worker process
//! (this crate's `eui` binary), the counter server on a loopback socket,
//! the real transport. A click leaves as an event frame, the new value
//! comes back as a batch, and the draw list that crosses the pipe is the
//! one an in-process driver paints. On Linux the worker is confined and
//! the self-tests show what that refuses.
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::arithmetic_side_effects)]

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eui_client::worker::Backend;
use eui_client::{connect, Driver, Incoming, Input};

fn eui_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eui"))
}

fn start_server() -> String {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            counter_server::serve(listener).await;
        });
    });
    format!("ws://{}", rx.recv().unwrap())
}

/// Pump incoming messages through the backend until `until` holds.
fn pump(backend: &mut Backend, conn: &eui_client::Connection, wake: &mpsc::Receiver<()>, mut until: impl FnMut(&mut Backend) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !until(backend) {
        assert!(Instant::now() < deadline, "timed out waiting on the server; closed={:?} quads={}", backend.closed(), backend.paint(320, 240).0.quads.len());
        let _ = wake.recv_timeout(Duration::from_millis(50));
        while let Ok(msg) = conn.rx.try_recv() {
            match msg {
                Incoming::Message(bytes) => {
                    for out in backend.frame(bytes) {
                        conn.tx.send(out).unwrap();
                    }
                }
                Incoming::Closed(e) => panic!("connection closed: {e}"),
                Incoming::Asset(hash, Ok(bytes)) => backend.asset_ready(hash, bytes),
                Incoming::Asset(hash, Err(why)) => backend.asset_failed(hash, why),
            }
        }
    }
}

fn open(backend: &mut Backend, url: &str) -> (eui_client::Connection, mpsc::Receiver<()>) {
    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    let hello = backend.hello();
    let conn = connect(url, hello, None, false, move || {
        let _ = wake_tx.send(());
    })
    .expect("connect");
    (conn, wake_rx)
}

/// The value text is painted as glyph quads; the draw list changes when
/// the value does (the digits share a width, so it is the atlas
/// coordinates that differ). Two paints that differ mean a batch landed.
fn quads(backend: &mut Backend) -> Vec<eui_render::Quad> {
    backend.paint(320, 240).0.quads.clone()
}

/// The consent sheet, answered, through a real worker.
///
/// Every other test of the sheet drives an in-process driver, and that is
/// the half that worked: reported as a blank window after Allow, and gone
/// the moment `EUI_SANDBOX=0` puts the driver back in this process. So the
/// fault is in what crosses the pipe, and nothing here was crossing it.
#[test]
fn a_session_starts_through_a_worker_once_the_sheet_is_answered() {
    use eui_proto::caps;

    std::env::set_var("EUI_ALLOW_INSECURE_LOOPBACK", "1");
    let url = start_server();
    let (mut backend, how) = Backend::open_with(eui_binary(), 320.0, 240.0, 1.0, 0);
    assert!(matches!(backend, Backend::Remote { .. }), "a worker started: {how}");

    // As the window does it: the manifest's already-settled grant first,
    // then the question for the rest.
    let asked = caps::CAMERA | caps::FS_PICK;
    backend.grant(0);
    backend.ask_consent(asked, "counter");
    let _ = backend.paint(320, 240);

    // Where Allow is. The sheet is the client's own tree, so an in-process
    // driver given the same question lays it out in the same place.
    let mut probe = Driver::new(320.0, 240.0, 1.0, 0);
    probe.ask_consent(asked, "counter");
    let _ = probe.paint(320, 240);
    let ix = probe.session().lookup(10).expect("the sheet has no Allow");
    let r = probe.layout().rect(ix).expect("Allow was not laid out");
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);

    let _ = backend.input(Input::PointerMove(x, y));
    let _ = backend.input(Input::PointerDown(0));
    let _ = backend.input(Input::PointerUp(0));

    // What the window really does between the click and reading the answer:
    // `send_to_tab` asks the clipboard, the IME area, whether a redraw is
    // wanted, then the cursor, and the answer is only read a pass later in
    // `serve_links`. Every one of those is another reply, and a reply used
    // to replace the whole status — so the answer was gone before anyone
    // looked, and the window recorded a refusal.
    let _ = backend.take_clipboard();
    let _ = backend.needs_redraw();
    let _ = backend.paint(320, 240);

    assert_eq!(backend.take_consent(), Some(asked), "the answer was lost between the click and the read");

    // And what `consent_answered` does with it before dialling.
    backend.grant(asked);

    // What the window does next, and what a person sees if it does not work.
    let (conn, wake) = open(&mut backend, &url);
    pump(&mut backend, &conn, &wake, |b| quads(b).len() > 5);
}

/// A paint answered from the cache must not walk the session backwards.
///
/// The cached reply carries the status the driver had when the list was
/// made, and reinstating it undoes whatever has happened since. `audio` and
/// `video` are where that costs something physical: the window opens a
/// device when they turn true and drops it when they turn false, so a stale
/// `false` tore the output down and the next real reply built it again —
/// four times a second, each rebuild starting on an empty ring.
#[test]
fn a_cached_paint_does_not_forget_that_a_sound_is_playing() {
    std::env::set_var("EUI_ALLOW_INSECURE_LOOPBACK", "1");
    let url = start_server();
    let (mut backend, _) = Backend::open_with(eui_binary(), 320.0, 240.0, 1.0, 0);
    let (conn, wake) = open(&mut backend, &url);
    pump(&mut backend, &conn, &wake, |b| quads(b).len() > 5);

    // Whatever the session says about sound right now is the truth, and a
    // repeat of the same paint has no standing to contradict it.
    let before = backend.audio_playing();
    for _ in 0..8 {
        let _ = backend.paint(320, 240);
        assert_eq!(backend.audio_playing(), before, "a repeated paint changed what the window thinks about the sound");
    }
}

#[test]
fn the_counter_runs_through_a_worker_process() {
    std::env::set_var("EUI_ALLOW_INSECURE_LOOPBACK", "1");
    let url = start_server();
    let (mut backend, how) = Backend::open_with(eui_binary(), 320.0, 240.0, 1.0, 0);
    eprintln!("{how}");
    assert!(matches!(backend, Backend::Remote { .. }), "a worker started: {how}");
    #[cfg(target_os = "linux")]
    assert!(how.contains("landlock") && how.contains("seccomp"), "confined on Linux: {how}");
    let (conn, wake) = open(&mut backend, &url);
    // The mount arrives and paints.
    pump(&mut backend, &conn, &wake, |b| quads(b).len() > 5);
    let before = quads(&mut backend);
    assert!(backend.closed().is_none());
    // Click "+": the button is the second child of the row that is the
    // root's third child; an in-process driver tells us where it is.
    let mut probe = Driver::new(320.0, 240.0, 1.0, 0);
    let (probe_conn, probe_wake) = {
        let (tx, rx) = mpsc::channel::<()>();
        let c = connect(&url, probe.hello().encode(), None, false, move || {
            let _ = tx.send(());
        })
        .unwrap();
        (c, rx)
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while probe.session().root().is_none() {
        assert!(Instant::now() < deadline);
        let _ = probe_wake.recv_timeout(Duration::from_millis(50));
        while let Ok(Incoming::Message(b)) = probe_conn.rx.try_recv() {
            probe.handle_frame(eui_proto::Frame::decode(&b).unwrap());
        }
    }
    let _ = probe.paint(320, 240);
    let root = probe.session().root().unwrap();
    let row = probe.session().children(root)[2];
    let plus = probe.session().children(row)[1];
    let r = probe.layout().rect(plus).unwrap();
    // Picking the button reads the worker's layout without activating it.
    if let Backend::Remote { worker, .. } = &backend {
        use eui_client::worker::{Payload, Request};
        let at = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let reply = worker.lock().unwrap().call(&Request::Inspect(0, Some(at), 0)).unwrap();
        assert!(matches!(reply.payload, Payload::Inspection(Some(_))));
        assert!(reply.status.outbound.is_empty());
    }
    assert_eq!(quads(&mut backend), before);
    backend.input(Input::PointerMove(r.x + r.w / 2.0, r.y + r.h / 2.0));
    backend.input(Input::PointerDown(0));
    let out = backend.input(Input::PointerUp(0));
    assert_eq!(out.len(), 1, "the click left as one event frame");
    assert!(matches!(eui_proto::Frame::decode(&out[0]), Ok(eui_proto::Frame::Event(_))));
    for f in out {
        conn.tx.send(f).unwrap();
    }
    pump(&mut backend, &conn, &wake, |b| quads(b) != before);
    let after = quads(&mut backend);
    // The same session in this process paints the same list.
    let (mut local, _) = Backend::open_with(PathBuf::from("/nonexistent/eui"), 320.0, 240.0, 1.0, 0);
    assert!(matches!(local, Backend::Local(_)));
    let (lconn, lwake) = open(&mut local, &url);
    pump(&mut local, &lconn, &lwake, |b| quads(b).len() > 5);
    assert_eq!(quads(&mut local), before, "in-process and worker paint the same mount");
    local.input(Input::PointerMove(r.x + r.w / 2.0, r.y + r.h / 2.0));
    local.input(Input::PointerDown(0));
    for f in local.input(Input::PointerUp(0)) {
        lconn.tx.send(f).unwrap();
    }
    pump(&mut local, &lconn, &lwake, |b| quads(b) == after);
    // The accessibility tree crosses too.
    let tree = backend.access_tree();
    assert!(tree.nodes.iter().any(|n| n.role == eui_client::a11y::AccessRole::Button && n.label == "+"), "{tree:?}");
}

#[test]
fn a_hostile_frame_ends_the_session_and_the_window_stands() {
    let (mut backend, _) = Backend::open_with(eui_binary(), 100.0, 100.0, 1.0, 0);
    assert!(matches!(backend, Backend::Remote { .. }));
    let _ = backend.hello();
    assert!(backend.closed().is_none());
    // Garbage where a frame should be: the driver refuses it, the session
    // is closed, and the worker is still there to say so.
    let out = backend.frame(vec![0xff; 40]);
    assert!(out.is_empty());
    let why = backend.closed().expect("closed");
    assert!(why.contains("bad frame"), "{why}");
    // 01 §4: a window that stopped talking says so — the driver replaces
    // the tree with its own notice, so the worker still has something to
    // paint and the pipe still carries a list.
    let (list, _) = backend.paint(100, 100);
    assert!(!list.quads.is_empty(), "the notice is painted, and nothing panicked");
    let tree = backend.access_tree();
    assert!(tree.nodes.iter().any(|n| n.label == "The application stopped"), "{tree:?}");
}

#[test]
fn a_dead_worker_is_reported_not_fatal() {
    let (mut backend, _) = Backend::open_with(eui_binary(), 100.0, 100.0, 1.0, 0);
    let Backend::Remote { worker, .. } = &mut backend else { panic!("a worker") };
    // Take the worker down from outside, as a crash would: the pipe closes
    // when the last handle to it goes.
    if let Ok(mut w) = worker.lock() {
        w.kill_for_test();
    }
    let _ = backend.hello();
    let (list, _) = backend.paint(100, 100);
    assert!(list.quads.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn the_sandbox_refuses_files_sockets_and_processes() {
    use std::process::Command;
    let run = |what: &str| Command::new(eui_binary()).arg(eui_client::worker::SELFTEST_ARG).arg(what).output().unwrap();
    let none = run("none");
    let report = String::from_utf8_lossy(&none.stderr);
    assert!(none.status.success(), "{report}");
    // Landlock reports what the *kernel* would take: a build asking for a
    // newer ABI than the kernel implements gets "partly enforced", which
    // is an honest answer and not a failure. The behavioural half below is
    // the real check either way; seccomp is not negotiable.
    assert!(report.contains("landlock: files and sockets denied") || report.contains("landlock: partly enforced"), "{report}");
    assert!(report.contains("seccomp"), "{report}");
    for what in ["fs", "net", "exec"] {
        let out = run(what);
        let err = String::from_utf8_lossy(&out.stderr);
        // Refused by Landlock (exit 0, "refused") or killed by seccomp (a
        // signal): either way it did not go through.
        assert_ne!(out.status.code(), Some(3), "{what} went through: {err}");
        assert!(!err.contains("went through"), "{what}: {err}");
        eprintln!("{what}: {:?} {}", out.status, err.trim());
    }
}

/// A decode thread that frees what it grew is not killed for it.
///
/// Stopping a long sound frees its buffer on the decode thread that made
/// it, and glibc trims that thread's heap — the first time only after
/// opening `/proc/sys/vm/overcommit_memory` to ask whether it may. Behind
/// the filter that `openat` killed the worker: Play, Stop, on Beethoven's
/// Fifth, and the window had lost its application (two runs in three of
/// this test, before `sandbox::ARENA_TUNABLE` set the trim threshold).
/// The self-test does what the stop did, many times over.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn a_decode_thread_gives_memory_back_without_being_killed() {
    use std::process::Command;
    for _ in 0..20 {
        let out = Command::new(eui_binary()).arg(eui_client::worker::SELFTEST_ARG).arg("shrink").output().unwrap();
        assert!(out.status.success(), "{:?}: {}", out.status, String::from_utf8_lossy(&out.stderr));
    }
}

/// Every thread the worker started before the door closed has finished
/// starting when it closes.
///
/// `spawn` returns once a thread exists, not once it runs. A thread still
/// starting when the filter lands names itself (`prctl(PR_SET_NAME)`) or
/// makes its first allocation (glibc opening `/sys/devices/system/cpu/online`
/// to size its arenas) behind it, and the worker is killed for a call it
/// never meant to make. That was a race, lost a few times in a hundred on a
/// loaded machine: CI's parallel test run, a window starting its GPU. So
/// load is what this makes — a crowd of workers locking down at once — and
/// every one of them has to live.
#[cfg(target_os = "linux")]
#[test]
fn every_thread_has_started_before_the_sandbox_closes() {
    use std::process::{Command, Stdio};
    const WORKERS: usize = 128;
    let children: Vec<_> = (0..WORKERS).map(|_| Command::new(eui_binary()).arg(eui_client::worker::SELFTEST_ARG).arg("none").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()).collect();
    let killed: Vec<_> = children.into_iter().map(|mut c| c.wait().unwrap()).filter(|s| !s.success()).collect();
    assert!(killed.is_empty(), "{} of {WORKERS} workers died locking down: {killed:?}", killed.len());
}

/// One application dying takes its own worker with it and nothing else.
///
/// This is the property the shell rests on: several tabs in one window,
/// each with its own confined worker, and a crash in one of them — a
/// seccomp kill, a panic, an OOM — that the others never learn about. They
/// share a process, so it has to be *shown* that they share no fate.
#[test]
fn a_crashed_worker_leaves_its_neighbours_untouched() {
    let (mut doomed, _) = Backend::open_with(eui_binary(), 100.0, 100.0, 1.0, 0);
    let (mut bystander, _) = Backend::open_with(eui_binary(), 100.0, 100.0, 1.0, 0);
    let (Backend::Remote { .. }, Backend::Remote { .. }) = (&doomed, &bystander) else {
        eprintln!("no worker on this platform; skipping");
        return;
    };
    let _ = doomed.hello();
    let _ = bystander.hello();
    assert!(doomed.closed().is_none() && bystander.closed().is_none());

    // Take one worker down from outside, as a crash would.
    let Backend::Remote { worker, .. } = &mut doomed else { panic!("a worker") };
    if let Ok(mut w) = worker.lock() {
        w.kill_for_test();
    }
    let (dead_list, _) = doomed.paint(100, 100);
    assert!(dead_list.quads.is_empty(), "the dead one paints nothing");

    // The other one is asked for everything a live tab is asked for. None
    // of it goes through the dead one's pipe, and none of it panics.
    assert!(bystander.closed().is_none(), "the survivor was not closed by its neighbour's death");
    let _ = bystander.input(Input::PointerMove(10.0, 10.0));
    let (list, _) = bystander.paint(100, 100);
    let _ = list;
    let _ = bystander.access_tree();
    assert!(bystander.worker_status().is_some(), "the survivor's worker is still answering");
    assert!(bystander.closed().is_none(), "and it still has a session");
}

/// What the audio filler actually waits for, in milliseconds.
///
/// A measurement rather than an assertion, and ignored by default: the
/// number it prints is the machine's, and pinning it would be a test that
/// fails on somebody else's laptop for no fault of theirs.
///
///     cargo test -p eui-client --test worker -- --ignored --nocapture
///
/// Measured here on 16 September 2026, before the window learned to stand
/// aside: 5 228 round trips in 3 s and a worst fill of **145 ms** against a
/// ring that holds 200 — 55 ms of margin under a moving mouse, which is the
/// reported stutter waiting for a slower machine or a heavier tree. After:
/// 10, 27, 27 and 33 ms over four runs, for about 8 % fewer round trips.
///
/// It is not throughput — each call costs 0.57 ms. It is fairness:
/// `std::sync::Mutex` makes no promise about who gets it next, and the
/// window's loop re-takes it in a tight sequence while the filler waits its
/// turn.
#[ignore = "a measurement, not a threshold: run it by hand"]
#[test]
fn how_long_an_audio_fill_waits_behind_a_painting_window() {
    use std::sync::atomic::{AtomicBool, Ordering};

    std::env::set_var("EUI_ALLOW_INSECURE_LOOPBACK", "1");
    let url = start_server();
    let (mut backend, _) = Backend::open_with(eui_binary(), 1200.0, 900.0, 2.0, 0);
    let (conn, wake) = open(&mut backend, &url);
    pump(&mut backend, &conn, &wake, |b| quads(b).len() > 5);

    let Backend::Remote { worker, .. } = &backend else { panic!("not a worker") };
    let tap = eui_client::worker::AudioTap::Remote(std::sync::Arc::clone(worker));

    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let painting = {
        let stop = std::sync::Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut worst = Duration::ZERO;
            let mut chunk = vec![0.0f32; 44_100 * 2 / 5];
            while !stop.load(Ordering::SeqCst) {
                let t = Instant::now();
                let _ = tap.fill(&mut chunk, 2, 44_100);
                worst = worst.max(t.elapsed());
                std::thread::sleep(Duration::from_millis(25));
            }
            worst
        })
    };

    // The window, painting as hard as it can.
    // Pointer moves, not paints: a paint is answered from the repeat cache
    // without touching the pipe, so painting alone measures nothing. An
    // input always crosses it and clears that cache, which is what a window
    // under a moving mouse really does.
    let t0 = Instant::now();
    let mut paints = 0u32;
    let mut x = 0.0f32;
    while t0.elapsed() < Duration::from_secs(3) {
        x = (x + 1.0) % 1000.0;
        let _ = backend.input(Input::PointerMove(x, 300.0));
        let _ = backend.paint(1200, 900);
        paints += 1;
    }
    stop.store(true, Ordering::SeqCst);
    let worst = painting.join().unwrap();
    eprintln!("MEASURED: {paints} paints in 3 s; worst audio fill waited {} ms (the ring holds 200)", worst.as_millis());
}

/// A picture is decoded inside the confined worker, off the request that
/// delivered it, and lands on a later tick or paint.
///
/// This is the case that could not be tested in-process: the decode pool is
/// threads, the worker's seccomp filter kills a process that creates one,
/// so the pool has to be running before the door closes. If it were not,
/// this worker would die on `SIGSYS` the moment the picture arrived. And
/// it has to be collected: a still page's list is repeated by the window
/// without asking the worker, so a list painted while a decode is in
/// flight must not be repeatable past the next look for it.
#[test]
fn a_picture_is_decoded_in_the_confined_worker_and_lands_later() {
    use eui_proto::*;
    const AVATAR: &[u8] = include_bytes!("../../../examples/demo-app/public/images/avatar.png");
    let h = *blake3::hash(AVATAR).as_bytes();
    let (mut backend, how) = Backend::open_with(eui_binary(), 100.0, 100.0, 1.0, 0);
    assert!(matches!(backend, Backend::Remote { .. }), "{how}");
    let _ = backend.hello();
    let _ = backend.frame(Frame::Welcome(Welcome { version: 1, session: [0; 16], start: Start::Fresh }).encode());
    let mut tree = Subtree::default();
    tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 1 });
    tree.nodes.push(FlatNode { kind: NodeKind::Image, id: 2, style: 0, key: 0, text: None, props: (0, 1), handlers: (0, 0), child_count: 0 });
    tree.props.push((1, Value::Asset(h)));
    let ops =
        vec![Op::DefAtom { id: 1, value: "src".into() }, Op::DefStyle { id: 1, record: StyleRecord { display: Display::Row, align_items: AlignItems::Start, ..Default::default() } }, Op::Mount(tree)];
    let _ = backend.frame(Frame::Batch(Batch { seq: 1, ops }).encode());
    assert_eq!(backend.pending_assets().0, vec![h]);
    backend.asset_ready(h, AVATAR.to_vec());
    let textured = |b: &mut Backend| b.paint(100, 100).0.quads.iter().any(|q| q.params[2] as u32 == eui_render::TEXTURED_RGBA);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(backend.closed().is_none(), "the worker died: {:?}", backend.closed());
        if textured(&mut backend) {
            break;
        }
        assert!(Instant::now() < deadline, "the picture never landed");
        assert!(backend.next_frame_at().is_some() || textured(&mut backend), "a decode in flight asks to be woken to collect it");
        std::thread::sleep(Duration::from_millis(5));
        backend.tick(Instant::now());
    }
}

/// A window resized after its session is up tells the server, through the
/// worker as through an in-process driver: the paint hands the `Viewport`
/// over, or the worker says when to come back for it. Reported as a page that stayed laid out for the width it
/// connected at (609 px) after its window grew, until a reload.
#[test]
fn a_resize_after_the_mount_reaches_the_server_through_the_worker() {
    std::env::set_var("EUI_ALLOW_INSECURE_LOOPBACK", "1");
    let url = start_server();
    let (mut backend, how) = Backend::open_with(eui_binary(), 609.0, 800.0, 1.0, 0);
    assert!(matches!(backend, Backend::Remote { .. }), "a worker started: {how}");
    let (conn, wake) = open(&mut backend, &url);
    pump(&mut backend, &conn, &wake, |b| quads(b).len() > 5);

    let mut sent: Vec<eui_proto::Frame> = backend.input(Input::Resized(1270.0, 800.0, 1.0)).iter().map(|f| eui_proto::Frame::decode(f).unwrap()).collect();
    sent.extend(backend.paint(1270, 800).1.iter().map(|f| eui_proto::Frame::decode(f).unwrap()));
    // It goes with the first paint when none has gone for a period (01 §3);
    // if it has not, the worker must say when to come back for it.
    if !sent.iter().any(|f| matches!(f, eui_proto::Frame::Viewport(_))) {
        assert!(backend.next_frame_at().is_some(), "the worker must ask to be woken for the held viewport; sent so far: {sent:?}");
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while !sent.iter().any(|f| matches!(f, eui_proto::Frame::Viewport(_))) {
        assert!(Instant::now() < deadline, "no Viewport left the worker: {sent:?}");
        std::thread::sleep(Duration::from_millis(20));
        sent.extend(backend.paint(1270, 800).1.iter().map(|f| eui_proto::Frame::decode(f).unwrap()));
    }
    let Some(eui_proto::Frame::Viewport(v)) = sent.iter().find(|f| matches!(f, eui_proto::Frame::Viewport(_))) else { unreachable!() };
    assert_eq!(v.width, 1270);
}
