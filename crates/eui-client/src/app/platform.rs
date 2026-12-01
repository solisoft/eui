//! Desktop opener and native notification dispatch.

use super::*;

/// Hand an address to the platform's opener.
///
/// The one place this client starts another program, and it starts exactly
/// one: the opener, with one argument that has already been checked to be
/// an `https:` URL (`driver::https_host`). It is spawned and forgotten --
/// the status is not waited on and not reported, because there is nobody
/// to report it to.
pub(super) fn open_in_browser(url: &str) {
    #[cfg(target_os = "linux")]
    let opener = "xdg-open";
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(target_os = "windows")]
    let opener = "explorer";
    // Nowhere else is there an opener to start, and nothing follows here on
    // those targets: the block below is not compiled for them.
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = url;
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        use std::process::{Command, Stdio};
        let spawned = Command::new(opener).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if spawned.is_err() {
            eprintln!("eui: no {opener} on this machine; the address was not opened");
        }
    }
}

/// Notification ids by tag, so a second notification carrying a tag still
/// on screen replaces the first (02 §5.2).
///
/// The freedesktop way, which is the only one every daemon implements: the
/// id comes back from the daemon, and `replaces_id` on the next call is
/// that id. The hint some desktops take instead (`x-canonical-private-
/// synchronous`) is honoured by two of them and ignored by the rest.
///
/// Filled by the thread that reads `--print-id` and read by the next
/// notification with the same tag, so two of a tag raised before the first
/// id came back stack rather than replace. That is the right way for this
/// to be wrong: a person sees one notification too many, never one too few.
#[cfg(all(not(no_subprocess), target_os = "linux"))]
pub(super) static TAGGED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, u32>>> = std::sync::OnceLock::new();

/// The map, made on first use. A `OnceLock` rather than a `LazyLock`
/// because this crate builds on Rust 1.75 and that is 1.80.
#[cfg(all(not(no_subprocess), target_os = "linux"))]
pub(super) fn tagged() -> &'static std::sync::Mutex<std::collections::HashMap<String, u32>> {
    TAGGED.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Tags remembered before the map is emptied. A session that notifies with
/// a thousand distinct tags is not replacing anything, and the ids of the
/// ones it has stopped showing are worth nothing.
#[cfg(all(not(no_subprocess), target_os = "linux"))]
pub(super) const MAX_TAGS: usize = 64;

/// A notifier child still waiting on its notification, and the tag it was
/// shown under (empty for none).
#[cfg(all(not(no_subprocess), any(target_os = "linux", target_os = "macos")))]
pub(super) type Waiter = (String, Arc<std::sync::Mutex<std::process::Child>>);

/// The children still waiting, oldest first.
///
/// They used to be counted on to end by themselves, "bounded by how long a
/// daemon keeps one up" — which, on a daemon that keeps a notification
/// with an action until it is dismissed (GNOME; mako with no timeout), is
/// for ever: a chat left a process and a thread behind per message. And one
/// whose notification had been *replaced* by a newer one of its tag waited
/// on a notification that no longer existed.
#[cfg(all(not(no_subprocess), any(target_os = "linux", target_os = "macos")))]
pub(super) static WAITERS: std::sync::OnceLock<std::sync::Mutex<Vec<Waiter>>> = std::sync::OnceLock::new();

/// The most children left waiting at once. Past it the oldest is stopped:
/// its notification stays on screen, and a click on it no longer raises the
/// window, which is the cheapest thing to lose.
#[cfg(all(not(no_subprocess), any(target_os = "linux", target_os = "macos")))]
pub(super) const MAX_WAITERS: usize = 16;

/// Keep `child` as the waiter for `tag`, stopping the one it replaces — the
/// previous waiter of the same tag — and the oldest past [`MAX_WAITERS`].
#[cfg(all(not(no_subprocess), any(target_os = "linux", target_os = "macos")))]
pub(super) fn keep_waiter(tag: &str, child: std::process::Child) -> Arc<std::sync::Mutex<std::process::Child>> {
    let child = Arc::new(std::sync::Mutex::new(child));
    let mut stale = Vec::new();
    if let Ok(mut held) = WAITERS.get_or_init(|| std::sync::Mutex::new(Vec::new())).lock() {
        if !tag.is_empty() {
            held.retain(|(t, c)| {
                if t == tag {
                    stale.push(Arc::clone(c));
                }
                t != tag
            });
        }
        while held.len() >= MAX_WAITERS {
            stale.push(held.remove(0).1);
        }
        held.push((tag.to_owned(), Arc::clone(&child)));
    }
    // Outside the list's lock: a waiter's own thread takes it on the way out.
    for c in stale {
        if let Ok(mut c) = c.lock() {
            let _ = c.kill();
        }
    }
    child
}

/// Take `child` off the list: its notification ended, one way or another.
#[cfg(all(not(no_subprocess), any(target_os = "linux", target_os = "macos")))]
pub(super) fn drop_waiter(child: &Arc<std::sync::Mutex<std::process::Child>>) {
    if let Some(Ok(mut held)) = WAITERS.get().map(|w| w.lock()) {
        held.retain(|(_, c)| !Arc::ptr_eq(c, child));
    }
}

/// Say one line to the person through the machine's own notifier
/// (02 §5.2).
///
/// The second place this client starts another program, and the same shape
/// as the first: one program, arguments that were checked before they got
/// here, nothing the session can observe. The driver decided — the
/// capability is granted, the batch was within its four, the line carries
/// no control character — and the platform is the window's.
///
/// The child outlives this call. `notify-send` given an action waits for
/// the notification to be clicked or to expire, and that wait is the whole
/// mechanism by which a click reaches the loop: it prints the action's name
/// and exits, and the thread turns that into a [`Wake::Raise`]. A daemon
/// with no actions at all does the rest of this correctly and simply never
/// prints one.
#[cfg(not(no_subprocess))]
pub(super) fn show_note(note: &crate::driver::Note, window: WindowId, proxy: &Proxy) {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (window, proxy);
        eprintln!("eui: this platform has no notifier this client can reach; \"{}\" was not shown", note.title);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::process::{Command, Stdio};

        #[cfg(target_os = "linux")]
        let mut cmd = {
            let mut c = Command::new("notify-send");
            // `--print-id` writes the daemon's id on the first line, before
            // the wait; `--action` puts a name on the second, after it.
            c.arg("--app-name=eui").arg("--print-id").arg("--action=default=Open");
            if !note.tag.is_empty() {
                if let Some(id) = tagged().lock().ok().and_then(|m| m.get(&note.tag).copied()) {
                    c.arg(format!("--replace-id={id}"));
                }
            }
            // `--` because a title is the server's string: one beginning
            // with a dash is a title, never a flag.
            c.arg("--").arg(&note.title);
            if !note.body.is_empty() {
                c.arg(&note.body);
            }
            c
        };
        // `display notification` takes AppleScript rather than arguments,
        // so the two characters that could end a string in that language
        // are escaped. Nothing else can: the driver took the control
        // characters out, and a script this short has nowhere for a
        // newline to hide. There is no tag here and no click: `osascript`
        // neither replaces a notification nor reports one.
        #[cfg(target_os = "macos")]
        let mut cmd = {
            let script = format!("display notification \"{}\" with title \"{}\"", applescript(&note.body), applescript(&note.title));
            let mut c = Command::new("osascript");
            c.arg("-e").arg(script);
            c
        };
        let Ok(mut child) = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
            eprintln!("eui: no notifier on this machine; \"{}\" was not shown", note.title);
            return;
        };
        let proxy = Arc::clone(proxy);
        #[cfg(target_os = "linux")]
        let tag = note.tag.clone();
        let out = child.stdout.take();
        // One child per tag, and at most `MAX_WAITERS` of them: a newer
        // notification of a tag replaces the older on screen, so the older
        // one's wait is stopped here rather than left on a notification that
        // no longer exists.
        #[cfg(target_os = "linux")]
        let child = keep_waiter(&tag, child);
        #[cfg(target_os = "macos")]
        let child = keep_waiter("", child);
        // A thread each, because the wait *is* the click; each ends when its
        // notification does, or when `keep_waiter` stops it.
        let spawned = std::thread::Builder::new().name("eui-notify".into()).spawn(move || {
            use std::io::BufRead;
            let Some(out) = out else {
                drop_waiter(&child);
                return;
            };
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                let line = line.trim();
                #[cfg(target_os = "linux")]
                if !tag.is_empty() {
                    if let Ok(id) = line.parse::<u32>() {
                        if let Ok(mut map) = tagged().lock() {
                            if map.len() >= MAX_TAGS {
                                map.clear();
                            }
                            map.insert(tag.clone(), id);
                        }
                        continue;
                    }
                }
                if line == "default" {
                    let _ = proxy.send_event(Wake::Raise(window));
                }
            }
            drop_waiter(&child);
            if let Ok(mut c) = child.lock() {
                let _ = c.wait();
            }
        });
        if spawned.is_err() {
            eprintln!("eui: no thread to wait on the notification; a click on it will not raise the window");
        }
    }
}

/// A string as AppleScript will read it back: the two characters that
/// would end it, escaped.
#[cfg(all(target_os = "macos", not(no_subprocess)))]
pub(super) fn applescript(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
