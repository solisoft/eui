//! What build this is, baked in at compile time — and, on Windows, the
//! executable's icon.
//!
//! A person looking at a window cannot tell one build from another, and a
//! demo downloaded from the wrong run looks exactly like the right one --
//! which cost an afternoon of chasing bugs that had already been fixed.
//! So the client carries its own short commit and says it.
//!
//! CI hands it over in `GITHUB_SHA`; a build from a working tree asks git;
//! anything else — a source tarball with no repository — says so rather
//! than inventing a number.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    println!("cargo:rerun-if-changed=build.rs");
    let id = std::env::var("GITHUB_SHA").ok().map(|sha| sha.chars().take(7).collect::<String>()).or_else(git_short_sha).unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=EUI_BUILD={id}");
    stamp(&id);
    platform_parts();
    windows_icon();
}

/// One line that says which client this is, in a form a script can find in
/// the file without running it: `eui-build: eui 0.7.1, protocol 7, commit
/// 6563617;`. `eui --version` prints it, and `scripts/install.sh` reads it
/// out of the binary it is about to replace -- a binary that predates
/// `--version` would take the flag for an address and open a window.
///
/// The protocol is read from `eui-proto`'s source because a build script
/// cannot see the crate's constants; `the_stamp_names_the_protocol_this_build_speaks`
/// holds the two to the same number.
fn stamp(id: &str) {
    let proto = concat!(env!("CARGO_MANIFEST_DIR"), "/../eui-proto/src/lib.rs");
    println!("cargo:rerun-if-changed={proto}");
    let protocol = std::fs::read_to_string(proto)
        .ok()
        .and_then(|src| src.lines().find_map(|l| l.trim().strip_prefix("pub const PROTOCOL_VERSION: u32 = ").and_then(|v| v.strip_suffix(';')).map(str::to_owned)))
        .unwrap_or_else(|| "unknown".to_owned());
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    println!("cargo:rustc-env=EUI_STAMP=eui-build: eui {version}, protocol {protocol}, commit {id};");
}

/// Three of the client's parts are a feature *and* a platform: the system
/// clipboard, the platform file dialogs and the accessibility adapter each
/// rest on a crate with no phone behind it (`arboard`, `rfd`,
/// `accesskit_winit`). Cargo can leave the crates out for those targets —
/// they are declared under a `cfg(not(any(android, ios)))` table — but a
/// `#[cfg(feature = ...)]` in the source would go on compiling the code
/// that calls them.
///
/// So the source asks about `has_clipboard`, `has_files` and `has_a11y`
/// rather than about the features, and those are set here: the feature is
/// on and the target has something to put behind it. On a desktop they
/// follow the features exactly, which is why `--no-default-features` still
/// means what it always did.
///
/// `no_subprocess` is the other one. Neither phone will start a second
/// binary — Android refuses to `exec` one out of an application's own
/// storage, and iOS has no `fork` or `exec` at all — so the confined worker
/// of 08 §10 cannot exist there and the code that would try is not
/// compiled. Asking about the capability rather than naming the two
/// platforms at each site is what keeps the third one honest.
fn platform_parts() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let phone = os == "android" || os == "ios";
    // The third platform with none of these behind it, and the one that is
    // not a machine at all: a page. No adapter for an assistive technology,
    // no system clipboard a canvas may take, no file dialog, and no second
    // process — the same four answers as a phone, for different reasons.
    // Asked here rather than at each site, which is the whole point of the
    // three cfgs above.
    let page = arch == "wasm32";
    for (feature, cfg) in [("A11Y", "has_a11y"), ("CLIPBOARD", "has_clipboard"), ("FILES", "has_files")] {
        println!("cargo:rustc-check-cfg=cfg({cfg})");
        if !phone && !page && std::env::var_os(format!("CARGO_FEATURE_{feature}")).is_some() {
            println!("cargo:rustc-cfg={cfg}");
        }
    }
    println!("cargo:rustc-check-cfg=cfg(no_subprocess)");
    if phone || page {
        println!("cargo:rustc-cfg=no_subprocess");
    }
    // A launcher entry to install an application into: the freedesktop
    // one, the macOS Applications folder, the Windows Start menu. Neither
    // phone has anywhere a process may write an entry the system will read
    // — an application is installed there by being packaged — and a page
    // is already inside one.
    println!("cargo:rustc-check-cfg=cfg(has_launchers)");
    if !phone && !page {
        println!("cargo:rustc-cfg=has_launchers");
    }
    // The person's MIDI instruments (06 §1.4): the platform's own MIDI
    // service — the ALSA sequencer, CoreMIDI, Windows MM — which a phone
    // does not offer this process and a page reaches through Web MIDI.
    println!("cargo:rustc-check-cfg=cfg(has_midi_in)");
    if !phone && !page && std::env::var_os("CARGO_FEATURE_MIDI").is_some() {
        println!("cargo:rustc-cfg=has_midi_in");
    }
    // One process for every window rather than for every launch: a Unix
    // socket a later `eui` hands its addresses to (`instance.rs`). A phone
    // and a page launch nothing twice; Windows has no `UnixListener`, and
    // the named pipe that would stand in for one is not written yet.
    println!("cargo:rustc-check-cfg=cfg(has_instance)");
    if !phone && !page && std::env::var("CARGO_CFG_TARGET_FAMILY").unwrap_or_default().split(',').any(|f| f == "unix") {
        println!("cargo:rustc-cfg=has_instance");
    }
    // Sound output device (03 §7): a desktop or phone built with `audio`.
    println!("cargo:rustc-check-cfg=cfg(has_audio)");
    if !page && std::env::var_os("CARGO_FEATURE_AUDIO").is_some() {
        println!("cargo:rustc-cfg=has_audio");
    }
    // The socket and the two devices this process opens for itself. A page
    // is handed a WebSocket that has already done its TLS, and an audio
    // graph it may not write samples into; neither is a thing to ask the
    // platform for, so the code that asks is not compiled.
    // The pinned publisher key of 01 §2.1: a signature to check and a
    // place to remember it. A page has neither — no `ring`, and no store
    // but the one the tab can clear — so the check is not compiled and the
    // session says `Unverified` rather than implying a pin it never made.
    for cfg in ["has_native_net", "has_desktop_theme", "has_pins"] {
        println!("cargo:rustc-check-cfg=cfg({cfg})");
        if !page {
            println!("cargo:rustc-cfg={cfg}");
        }
    }
}

/// The icon Windows draws for the file itself.
///
/// It reaches a `.exe` as a linked resource and by no other route: winit's
/// window icon dresses the running window, while Explorer, the desktop and
/// the taskbar's pinned list draw what the linker embedded. The usual route
/// is `rc.exe`, which exists only on Windows and only with the SDK on the
/// path; what `rc.exe` produces is a `.res`, and `link.exe` takes one as an
/// ordinary input. So `scripts/make-icons.py` writes the `.res` from the
/// same SVG as every other icon, it is committed, and this names it.
/// Nothing is compiled here and no compiler is looked for.
///
/// Only the MSVC toolchain links a `.res`: a `windows-gnu` build would need
/// it turned into an object by `windres` first, and is told so rather than
/// failed.
fn windows_icon() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let res = std::path::Path::new(&root).join("../../assets/icon/eui.res");
    println!("cargo:rerun-if-changed={}", res.display());
    if !res.is_file() {
        println!("cargo:warning=no {} — run scripts/make-icons.py; eui.exe keeps the default icon", res.display());
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        println!("cargo:warning=eui.exe keeps the default icon: only the MSVC toolchain links a .res");
        return;
    }
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

/// The working tree's short commit, with a `+` when it has uncommitted
/// changes -- a build from a dirty tree is not the commit it names.
fn git_short_sha() -> Option<String> {
    let head = Command::new("git").args(["rev-parse", "--short", "HEAD"]).output().ok()?;
    if !head.status.success() {
        return None;
    }
    let sha = String::from_utf8(head.stdout).ok()?.trim().to_owned();
    if sha.is_empty() {
        return None;
    }
    let dirty = Command::new("git").args(["status", "--porcelain"]).output().ok().is_some_and(|o| !o.stdout.is_empty());
    Some(if dirty { format!("{sha}+") } else { sha })
}
