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

pub(crate) mod inspection;
use inspection::Inspection;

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

// ----------------------------------------------------------------- wire

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f4(&mut self, v: [f32; 4]) {
        for x in v {
            self.f32(x);
        }
    }
    fn bytes(&mut self, b: &[u8]) {
        self.u32(u32::try_from(b.len()).unwrap_or(u32::MAX));
        self.0.extend_from_slice(b);
    }
    fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    fn hash(&mut self, h: &Hash) {
        self.0.extend_from_slice(h);
    }
    fn opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(s) => {
                self.bool(true);
                self.str(s);
            }
            None => self.bool(false),
        }
    }
}

struct R<'a> {
    b: &'a [u8],
    i: usize,
}

type Wire<T> = Result<T, &'static str>;

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Wire<&'a [u8]> {
        let end = self.i.checked_add(n).ok_or("length overflow")?;
        let s = self.b.get(self.i..end).ok_or("truncated")?;
        self.i = end;
        Ok(s)
    }
    fn u8(&mut self) -> Wire<u8> {
        Ok(*self.take(1)?.first().ok_or("truncated")?)
    }
    fn bool(&mut self) -> Wire<bool> {
        Ok(self.u8()? != 0)
    }
    fn u32(&mut self) -> Wire<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes(b.try_into().map_err(|_| "u32")?))
    }
    fn u64(&mut self) -> Wire<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes(b.try_into().map_err(|_| "u64")?))
    }
    fn f32(&mut self) -> Wire<f32> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes(b.try_into().map_err(|_| "f32")?))
    }
    fn f64(&mut self) -> Wire<f64> {
        let b = self.take(8)?;
        Ok(f64::from_le_bytes(b.try_into().map_err(|_| "f64")?))
    }
    fn f4(&mut self) -> Wire<[f32; 4]> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }
    fn bytes(&mut self) -> Wire<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn str(&mut self) -> Wire<String> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| "utf-8")
    }
    fn hash(&mut self) -> Wire<Hash> {
        self.take(32)?.try_into().map_err(|_| "hash")
    }
    fn opt_str(&mut self) -> Wire<Option<String>> {
        Ok(if self.bool()? { Some(self.str()?) } else { None })
    }
    fn done(&self) -> Wire<()> {
        if self.i == self.b.len() {
            Ok(())
        } else {
            Err("trailing bytes")
        }
    }
}

/// An owner index off the pipe, refused rather than truncated.
///
/// It travels as a `u32` because every other number here does, and it comes
/// from a peer process: a value that cannot be an owner is a malformed
/// request, not a number to wrap.
fn owner16(v: u32) -> Wire<u16> {
    u16::try_from(v).map_err(|_| "an island owner is a u16")
}

/// What the window asks the worker.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Apply a local theme or shared style preview.
    Preview(u64, [u8; 4]),
    /// Native inspector query. A point overrides the id.
    Inspect(u64, Option<(f32, f32)>, u32),
    /// Create the driver for a window of this size and scale, granting
    /// these capabilities. First, and once.
    Config {
        /// Logical width.
        w: f32,
        /// Logical height.
        h: f32,
        /// Device px per logical px.
        scale: f32,
        /// Capability bits.
        granted: u32,
    },
    /// Change the grant before the session opens.
    Grant(u32),
    /// Name the tree just fed in as one fetched over HTTPS (01 §2.6), so a
    /// later `Hello` can offer its hash instead of a session.
    Fetched([u8; 32]),
    /// 01 §2.7: the islands this tree asks for that are not open — the
    /// **server id** of the node carrying the prop, and the path.
    ///
    /// An id and not an index, because a `NodeIx` is the worker's own
    /// arena's and means nothing on this side of the pipe.
    IslandsWanted,
    /// Open an island for the node with this id, at this path.
    OpenIsland(u32, String),
    /// A frame that arrived on an island's socket, applied under its owner.
    IslandFrame(u16, Vec<u8>),
    /// An island's session ended, or could not be opened. The page stands.
    IslandEnded(u16),
    /// End the session with a reason, and show it. The window uses this
    /// where it refuses to open one at all — a manifest that did not check
    /// out — so that the reason is on the glass and not only on a stderr
    /// that a phone does not have.
    Close(String),
    /// The opening frame, encoded.
    Hello,
    /// A frame from the server, as received.
    Frame(Vec<u8>),
    /// Something the viewer did.
    Input(Input),
    /// Bytes for a hash the worker asked for, verified by the window.
    AssetReady(Hash, Vec<u8>),
    /// A hash the window could not fetch.
    AssetFailed(Hash, String),
    /// Hashes the tree needs and nobody fetched yet.
    PendingAssets,
    /// Lay out and paint for a target this many device pixels.
    Paint(u32, u32),
    /// The clock moved: is a transition frame due?
    Tick,
    /// The accessibility tree as painted.
    AccessTree,
    /// The same, unless nothing it is built from has changed since the
    /// driver's accessibility serial was this ([`Driver::access_serial`]):
    /// answered with [`Payload::AccessSince`], or with nothing at all.
    AccessTreeSince(u64),
    /// An assistive technology's action on a node: `true` click, `false`
    /// focus.
    /// An assistive technology acted on a node. The byte is the action:
    /// `0` focus, `1` click, `2` move before, `3` move after (03 §6). It was
    /// a boolean while there were two of them.
    AccessAction(u64, u8),
    /// The viewer's desktop palette (05 §5): its mode if it has one, and
    /// colours by role id. Empty means none: the theme's own colours.
    DesktopTheme(Option<ThemeMode>, Vec<(u16, u32)>),
    /// Spec 01 §2.1: raise the consent sheet before the session is
    /// dialled. The answer comes back in [`Status::consent`].
    AskConsent {
        /// What the manifest asks for that the command line did not give.
        asked: u32,
        /// What the manifest calls the application.
        name: String,
    },
    /// A file is over a node carrying `drop`, or has left it. `None` when
    /// the drag ended or went away (spec 03 §3.2).
    FileDragged {
        /// Where the pointer is, in page coordinates.
        at: Option<(f32, f32)>,
    },
    /// Files were let go over the page: name and size each, exactly as
    /// [`Self::Picked`]. The bytes follow as [`Request::UploadChunk`].
    FileDropped {
        /// Where they were let go, in page coordinates.
        at: (f32, f32),
        /// What was dropped.
        files: Vec<(String, u64)>,
    },
    /// The person chose files in the dialog `token` opened: name and size
    /// each. The bytes follow as [`Request::UploadChunk`].
    Picked {
        /// The [`FileAsk::token`] the dialog was opened for.
        token: u32,
        /// What they chose, in the order the dialog gave them.
        files: Vec<(String, u64)>,
    },
    /// A dialog was dismissed without choosing.
    Dismissed(u32),
    /// Bytes of an upload, in order.
    UploadChunk {
        /// The upload id the driver minted.
        id: u32,
        /// The next bytes of the file.
        bytes: Vec<u8>,
        /// Whether the file ends here.
        last: bool,
    },
    /// The window could not read what was picked.
    UploadFailed(u32, String),
    /// A reader read a tag for a scan the tree asked for (03 §3.3).
    Scanned {
        /// The scan, by the token the driver minted.
        token: u32,
        /// The tag's own identifier, as the platform spells it.
        uid: String,
        /// `(kind, payload)` per record.
        records: Vec<(String, String)>,
    },
    /// A scan ended without reading anything.
    ScanEnded(u32),
    /// Where the machine is, as the platform reported it (06 §1.2). The
    /// radio belongs to the window; the rounding belongs to the driver.
    Located {
        /// Degrees north, WGS 84.
        latitude: f64,
        /// Degrees east, WGS 84.
        longitude: f64,
        /// The radius the platform claims, in metres.
        accuracy_m: f64,
    },
    /// The person chose where a save should go, and what it is called.
    Saving {
        /// The [`FileAsk::token`] the dialog was opened for.
        token: u32,
        /// The name they gave it.
        name: String,
    },
    /// Spec 03 §7: mix `frames` frames of `channels` samples at `rate`.
    /// The window's audio thread asks; nothing else does.
    Audio {
        /// Frames wanted.
        frames: u32,
        /// Samples per frame, 1 or 2.
        channels: u8,
        /// Frames a second the device runs at.
        rate: u32,
    },
}

impl Request {
    fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::new());
        match self {
            Request::Config { w: width, h, scale, granted } => {
                w.u8(0);
                w.f32(*width);
                w.f32(*h);
                w.f32(*scale);
                w.u32(*granted);
            }
            Request::Grant(g) => {
                w.u8(1);
                w.u32(*g);
            }
            Request::Fetched(tree) => {
                w.u8(26);
                w.bytes(tree);
            }
            Request::IslandsWanted => w.u8(27),
            Request::OpenIsland(node, path) => {
                w.u8(28);
                w.u32(*node);
                w.str(path);
            }
            Request::IslandFrame(owner, b) => {
                w.u8(29);
                w.u32(u32::from(*owner));
                w.bytes(b);
            }
            Request::IslandEnded(owner) => {
                w.u8(30);
                w.u32(u32::from(*owner));
            }
            Request::Hello => w.u8(2),
            Request::Preview(id, options) => {
                w.u8(42);
                w.u64(*id);
                for opt in options {
                    w.u8(*opt);
                }
            }
            Request::Inspect(id, point, offset) => {
                w.u8(41);
                w.u64(*id);
                w.bool(point.is_some());
                if let Some((x, y)) = point {
                    w.f32(*x);
                    w.f32(*y);
                }
                w.u32(*offset);
            }
            Request::Frame(b) => {
                w.u8(3);
                w.bytes(b);
            }
            Request::Input(i) => {
                w.u8(4);
                put_input(&mut w, i);
            }
            Request::AssetReady(h, b) => {
                w.u8(5);
                w.hash(h);
                w.bytes(b);
            }
            Request::AssetFailed(h, why) => {
                w.u8(6);
                w.hash(h);
                w.str(why);
            }
            Request::PendingAssets => w.u8(7),
            Request::Paint(pw, ph) => {
                w.u8(8);
                w.u32(*pw);
                w.u32(*ph);
            }
            Request::Tick => w.u8(9),
            Request::AccessTree => w.u8(10),
            Request::AccessTreeSince(since) => {
                w.u8(40);
                w.u64(*since);
            }
            Request::AccessAction(id, action) => {
                w.u8(11);
                w.u64(*id);
                w.u8(*action);
            }
            Request::Audio { frames, channels, rate } => {
                w.u8(13);
                w.u32(*frames);
                w.u8(*channels);
                w.u32(*rate);
            }
            Request::AskConsent { asked, name } => {
                w.u8(25);
                w.u32(*asked);
                w.str(name);
            }
            Request::FileDragged { at } => {
                w.u8(23);
                match at {
                    Some((x, y)) => {
                        w.u8(1);
                        w.f32(*x);
                        w.f32(*y);
                    }
                    None => w.u8(0),
                }
            }
            Request::FileDropped { at, files } => {
                w.u8(24);
                w.f32(at.0);
                w.f32(at.1);
                w.u32(u32::try_from(files.len()).unwrap_or(u32::MAX));
                for (name, size) in files {
                    w.str(name);
                    w.u64(*size);
                }
            }
            Request::Picked { token, files } => {
                w.u8(14);
                w.u32(*token);
                w.u32(u32::try_from(files.len()).unwrap_or(u32::MAX));
                for (name, size) in files {
                    w.str(name);
                    w.u64(*size);
                }
            }
            Request::Dismissed(token) => {
                w.u8(15);
                w.u32(*token);
            }
            Request::UploadChunk { id, bytes, last } => {
                w.u8(16);
                w.u32(*id);
                w.bytes(bytes);
                w.bool(*last);
            }
            Request::UploadFailed(id, why) => {
                w.u8(17);
                w.u32(*id);
                w.str(why);
            }
            Request::Scanned { token, uid, records } => {
                w.u8(21);
                w.u32(*token);
                w.str(uid);
                w.u32(records.len() as u32);
                for (kind, payload) in records {
                    w.str(kind);
                    w.str(payload);
                }
            }
            Request::ScanEnded(token) => {
                w.u8(22);
                w.u32(*token);
            }
            Request::Located { latitude, longitude, accuracy_m } => {
                w.u8(20);
                w.f64(*latitude);
                w.f64(*longitude);
                w.f64(*accuracy_m);
            }
            Request::Close(why) => {
                w.u8(19);
                w.str(why);
            }
            Request::Saving { token, name } => {
                w.u8(18);
                w.u32(*token);
                w.str(name);
            }
            Request::DesktopTheme(mode, colors) => {
                w.u8(12);
                w.u8(mode.map_or(255, |m| m as u8));
                w.u32(u32::try_from(colors.len()).unwrap_or(u32::MAX));
                for (role, rgba) in colors {
                    w.u32(u32::from(*role));
                    w.u32(*rgba);
                }
            }
        }
        w.0
    }

    fn decode(b: &[u8]) -> Wire<Self> {
        let mut r = R { b, i: 0 };
        let out = match r.u8()? {
            0 => Request::Config { w: r.f32()?, h: r.f32()?, scale: r.f32()?, granted: r.u32()? },
            1 => Request::Grant(r.u32()?),
            2 => Request::Hello,
            42 => Request::Preview(r.u64()?, [r.u8()?, r.u8()?, r.u8()?, r.u8()?]),
            41 => Request::Inspect(r.u64()?, if r.bool()? { Some((r.f32()?, r.f32()?)) } else { None }, r.u32()?),
            26 => Request::Fetched(r.bytes()?.try_into().map_err(|_| "a tree hash is thirty-two bytes")?),
            27 => Request::IslandsWanted,
            28 => Request::OpenIsland(r.u32()?, r.str()?),
            29 => Request::IslandFrame(owner16(r.u32()?)?, r.bytes()?.to_vec()),
            30 => Request::IslandEnded(owner16(r.u32()?)?),
            3 => Request::Frame(r.bytes()?.to_vec()),
            4 => Request::Input(get_input(&mut r)?),
            5 => Request::AssetReady(r.hash()?, r.bytes()?.to_vec()),
            6 => Request::AssetFailed(r.hash()?, r.str()?),
            7 => Request::PendingAssets,
            8 => Request::Paint(r.u32()?, r.u32()?),
            9 => Request::Tick,
            10 => Request::AccessTree,
            40 => Request::AccessTreeSince(r.u64()?),
            11 => Request::AccessAction(r.u64()?, r.u8()?),
            12 => {
                let mode = match r.u8()? {
                    255 => None,
                    m => Some(ThemeMode::from_u8(m).map_err(|_| "theme mode")?),
                };
                let n = r.u32()? as usize;
                let mut colors = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    colors.push((u16::try_from(r.u32()?).map_err(|_| "role")?, r.u32()?));
                }
                Request::DesktopTheme(mode, colors)
            }
            13 => Request::Audio { frames: r.u32()?, channels: r.u8()?, rate: r.u32()? },
            14 => {
                let token = r.u32()?;
                let n = r.u32()? as usize;
                let mut files = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    files.push((r.str()?, r.u64()?));
                }
                Request::Picked { token, files }
            }
            25 => Request::AskConsent { asked: r.u32()?, name: r.str()? },
            23 => {
                let at = if r.u8()? == 1 { Some((r.f32()?, r.f32()?)) } else { None };
                Request::FileDragged { at }
            }
            24 => {
                let at = (r.f32()?, r.f32()?);
                let n = r.u32()?;
                let mut files = Vec::new();
                for _ in 0..n {
                    files.push((r.str()?, r.u64()?));
                }
                Request::FileDropped { at, files }
            }
            15 => Request::Dismissed(r.u32()?),
            16 => Request::UploadChunk { id: r.u32()?, bytes: r.bytes()?.to_vec(), last: r.bool()? },
            17 => Request::UploadFailed(r.u32()?, r.str()?),
            18 => Request::Saving { token: r.u32()?, name: r.str()? },
            19 => Request::Close(r.str()?),
            20 => Request::Located { latitude: r.f64()?, longitude: r.f64()?, accuracy_m: r.f64()? },
            21 => {
                let token = r.u32()?;
                let uid = r.str()?;
                let n = r.u32()? as usize;
                let mut records = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    records.push((r.str()?, r.str()?));
                }
                Request::Scanned { token, uid, records }
            }
            22 => Request::ScanEnded(r.u32()?),
            _ => return Err("unknown request"),
        };
        r.done()?;
        Ok(out)
    }
}

fn put_input(w: &mut W, i: &Input) {
    match i {
        Input::PointerMove(x, y) => {
            w.u8(0);
            w.f32(*x);
            w.f32(*y);
        }
        Input::PointerDown(b) => {
            w.u8(1);
            w.u8(*b);
        }
        Input::PointerUp(b) => {
            w.u8(2);
            w.u8(*b);
        }
        Input::Wheel(x, y) => {
            w.u8(3);
            w.f32(*x);
            w.f32(*y);
        }
        Input::WheelStep(x, y) => {
            w.u8(4);
            w.f32(*x);
            w.f32(*y);
        }
        Input::Text(s) => {
            w.u8(5);
            w.str(s);
        }
        Input::ImePreedit(s) => {
            w.u8(6);
            w.str(s);
        }
        Input::ImeCommit(s) => {
            w.u8(7);
            w.str(s);
        }
        Input::Paste(s) => {
            w.u8(8);
            w.str(s);
        }
        Input::Key { key, modifiers, down } => {
            w.u8(9);
            w.str(key);
            w.u32(*modifiers);
            w.bool(*down);
        }
        Input::Resized(x, y, s) => {
            w.u8(10);
            w.f32(*x);
            w.f32(*y);
            w.f32(*s);
        }
        Input::Mode(m) => {
            w.u8(11);
            w.u8(*m as u8);
        }
        Input::Covered(px) => {
            w.u8(20);
            w.f32(*px);
        }
        Input::Midi(messages) => {
            w.u8(21);
            w.u32(messages.len() as u32);
            for m in messages {
                for v in m {
                    w.u32(*v);
                }
            }
        }
        Input::Unfocused => w.u8(12),
        Input::Refocused => w.u8(18),
        Input::Back => w.u8(19),
        Input::PointerOut => w.u8(13),
        Input::TouchDown(id, x, y) => {
            w.u8(14);
            w.u64(*id);
            w.f32(*x);
            w.f32(*y);
        }
        Input::TouchMove(id, x, y) => {
            w.u8(15);
            w.u64(*id);
            w.f32(*x);
            w.f32(*y);
        }
        Input::TouchUp(id, x, y) => {
            w.u8(16);
            w.u64(*id);
            w.f32(*x);
            w.f32(*y);
        }
        Input::TouchCancel(id) => {
            w.u8(17);
            w.u64(*id);
        }
    }
}

fn get_input(r: &mut R<'_>) -> Wire<Input> {
    Ok(match r.u8()? {
        0 => Input::PointerMove(r.f32()?, r.f32()?),
        1 => Input::PointerDown(r.u8()?),
        2 => Input::PointerUp(r.u8()?),
        3 => Input::Wheel(r.f32()?, r.f32()?),
        4 => Input::WheelStep(r.f32()?, r.f32()?),
        5 => Input::Text(r.str()?),
        6 => Input::ImePreedit(r.str()?),
        7 => Input::ImeCommit(r.str()?),
        8 => Input::Paste(r.str()?),
        9 => Input::Key { key: r.str()?, modifiers: r.u32()?, down: r.bool()? },
        10 => Input::Resized(r.f32()?, r.f32()?, r.f32()?),
        11 => Input::Mode(ThemeMode::from_u8(r.u8()?).map_err(|_| "theme mode")?),
        12 => Input::Unfocused,
        13 => Input::PointerOut,
        14 => Input::TouchDown(r.u64()?, r.f32()?, r.f32()?),
        15 => Input::TouchMove(r.u64()?, r.f32()?, r.f32()?),
        16 => Input::TouchUp(r.u64()?, r.f32()?, r.f32()?),
        17 => Input::TouchCancel(r.u64()?),
        18 => Input::Refocused,
        19 => Input::Back,
        20 => Input::Covered(r.f32()?),
        21 => {
            let n = r.u32()? as usize;
            if n > eui_proto::limits::MAX_MIDI_QUEUE {
                return Err("too many MIDI messages");
            }
            let mut messages = Vec::with_capacity(n);
            for _ in 0..n {
                messages.push([r.u32()?, r.u32()?, r.u32()?, r.u32()?]);
            }
            Input::Midi(messages)
        }
        _ => return Err("unknown input"),
    })
}

/// What every reply carries: the driver's state the window asks about
/// between requests, so those questions never cross the pipe.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    /// Frames to send to the server, encoded.
    pub outbound: Vec<Vec<u8>>,
    /// 01 §2.7: frames an **island's** socket owes, each tagged with the
    /// owner that owes it.
    ///
    /// A field of its own rather than a tag inside `outbound`, for the
    /// reason the driver keeps two queues: an island's event names a node
    /// the page's server never created, so the one thing this must not be
    /// able to do is reach the page's socket by being forgotten about. A
    /// separate field cannot be forgotten — it has to be read to be sent.
    pub island_outbound: Vec<(u16, Vec<u8>)>,
    /// 01 §2.7: islands the driver ended on its own account, whose sockets
    /// the window must drop ([`crate::Driver::take_islands_ended`]).
    pub islands_ended: Vec<u16>,
    /// A frame should be drawn.
    pub needs_redraw: bool,
    /// Why the session ended, if it did.
    pub closed: Option<String>,
    /// Where an input method's candidate window goes, logical px.
    pub ime: Option<[f32; 4]>,
    /// Text the viewer copied, for the system clipboard.
    pub clipboard: Option<String>,
    /// An address the viewer asked to open, for the platform's opener.
    pub opening: Option<String>,
    /// Milliseconds until the next transition frame, if one is due.
    pub next_due_ms: Option<u32>,
    /// The pointer's shape over what it is on, as [`eui_proto::Cursor`]'s
    /// wire byte.
    pub cursor: u8,
    /// The palette this session is in, as [`eui_proto::ThemeMode`]'s wire
    /// byte. The viewer can change it from inside the application, where
    /// nothing else in this reply would show it.
    pub mode: u8,
    /// A sound is loaded: the window keeps its audio device open (03 §7).
    pub audio: bool,
    /// A picture is playing (03 §8).
    pub video: bool,
    /// Dialogs the tree asked for and the window has not opened yet
    /// (spec 03 §3.2).
    pub files: Vec<FileAsk>,
    /// Scans the tree asked for and the window has not started (03 §3.3).
    pub nfc: Vec<crate::driver::NfcAsk>,
    /// Bytes a save is owed, for the window to put on disk.
    pub writes: Vec<FileWrite>,
    /// Lines a batch asked to say to the person, for the window to hand
    /// the machine's notifier (02 §5.2). The worker has no session bus and
    /// no `exec`; the decision is the driver's and the platform call is
    /// the window's.
    pub notes: Vec<crate::driver::Note>,
    /// A node is asking where the machine is, the capability is granted and
    /// the window has the input — so the platform's positioning should be
    /// running, and should not be a moment longer than this stays true.
    pub wants_location: bool,
    /// The same for MIDI instruments (06 §1.4).
    pub wants_midi: bool,
    /// Spec 01 §2.1: the person answered the consent sheet, and this is
    /// the mask they settled on. `None` while there is nothing to report —
    /// which is every pass but the one.
    pub consent: Option<u32>,
    /// The root holds a `back` handler, so this session would do something
    /// with a back (06 §1.3).
    ///
    /// Here rather than asked for, because the window has to decide on every
    /// `Alt+Left` and every press of a phone's back button whether the
    /// gesture is the page's or the platform's, and a question asked that
    /// often must not be a round trip.
    pub takes_back: bool,
    /// The page has **claimed** `ArrowLeft` (03 §3.1), so the window's own
    /// `Alt+←` is not the window's on this page.
    ///
    /// Beside `takes_back` and for the same reason: the decision is taken
    /// on every press of that chord, and a terminal drawn in a page walks
    /// its tabs with it. A page that claims nothing leaves the chord to the
    /// shell around it, which is what a browser's back has always been.
    pub claims_left: bool,
    /// A focused editor or terminal claims the unshifted palette shortcut.
    pub claims_k: bool,
}

/// What a reply carries besides its [`Status`], by request.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    /// A bounded structural snapshot for the local inspector.
    Inspection(Option<Box<Inspection>>),
    /// Nothing more.
    None,
    /// `Config`: what the sandbox enforced, or why it could not.
    Sandbox(Result<String, String>),
    /// `Hello`: the frame, encoded.
    Hello(Vec<u8>),
    /// `PendingAssets`.
    /// The hashes, and how large the fetch of one may be before it is
    /// abandoned (01 §2.2) — the asset store's room, measured in the worker
    /// because the worker holds the store, and carried back because the
    /// window is what fetches.
    Assets(Vec<Hash>, u64),
    /// `IslandsWanted`: the node id and path of each island not yet open.
    Islands(Vec<(u32, String)>),
    /// `OpenIsland`: the owner its batches apply under, or `None` past the
    /// ceiling or for a path this client will not dial.
    Owner(Option<u16>),
    /// `Paint`: the draw list, and what changed in each atlas since the
    /// last paint — bands of `(edge length, y0, y1, bytes)` for the glyph
    /// atlas, which grows, and rectangles of `([x, y, w, h], bytes)` for
    /// the image atlas, whose rows are 8 KiB each and whose pictures are
    /// narrower than that.
    Paint {
        /// The frame. Shared, so a reply drawn again is not copied again.
        list: Arc<DrawList>,
        /// Coverage rows.
        glyphs: Vec<(u32, u32, u32, Vec<u8>)>,
        /// RGBA rectangles, tightly packed.
        images: Vec<([u32; 4], Vec<u8>)>,
        /// Scene meshes and modules the worker checked since the last
        /// paint, for the window to upload and compile.
        ///
        /// On the frame their hash first appears and on no other -- the
        /// discipline the dirty atlas rows above already follow. A scene
        /// that turns therefore costs this field nothing per frame, which
        /// is what lets `gpu_only` repeat one without the pipe.
        scenes: Vec<(Hash, crate::driver::SceneAsset)>,
    },
    /// `Paint`, when the driver answered with the very list it answered the
    /// last `Paint` with: everything but the list, which the window already
    /// holds. Only ever on the pipe — [`Worker::call`] puts the list back
    /// and hands its caller a [`Payload::Paint`].
    ///
    /// A pointer moving over a page with a spinner on it was a paint request
    /// per frame, each answered with the whole list — ten thousand quads of
    /// it on a large page — only for the window to find it had the same
    /// serial as the one it was already drawing.
    PaintAgain {
        /// Coverage rows, as in `Paint`.
        glyphs: Vec<(u32, u32, u32, Vec<u8>)>,
        /// RGBA rectangles, as in `Paint`.
        images: Vec<([u32; 4], Vec<u8>)>,
        /// Scene assets, as in `Paint`.
        scenes: Vec<(Hash, crate::driver::SceneAsset)>,
    },
    /// `Tick`: a transition frame is due.
    Tick(bool),
    /// `AccessTree`.
    Access(AccessSnapshot),
    /// `AccessTreeSince`, when something changed: the tree, and the serial
    /// it was built at.
    AccessSince(u64, AccessSnapshot),
    /// `Audio`: interleaved `f32` frames, `channels` per frame.
    Pcm(Vec<f32>),
    /// `Picked`: the upload id for each file, in the order they came.
    Uploads(Vec<u32>),
}

/// One reply.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// State after the request.
    pub status: Status,
    /// The request's own answer.
    pub payload: Payload,
}

impl Reply {
    fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::new());
        let s = &self.status;
        w.u32(u32::try_from(s.island_outbound.len()).unwrap_or(u32::MAX));
        for (owner, f) in &s.island_outbound {
            w.u32(u32::from(*owner));
            w.bytes(f);
        }
        w.u32(u32::try_from(s.islands_ended.len()).unwrap_or(u32::MAX));
        for owner in &s.islands_ended {
            w.u32(u32::from(*owner));
        }
        w.u32(u32::try_from(s.outbound.len()).unwrap_or(u32::MAX));
        for f in &s.outbound {
            w.bytes(f);
        }
        w.bool(s.needs_redraw);
        w.opt_str(s.closed.as_deref());
        match s.ime {
            Some(r) => {
                w.bool(true);
                w.f4(r);
            }
            None => w.bool(false),
        }
        w.opt_str(s.clipboard.as_deref());
        w.opt_str(s.opening.as_deref());
        match s.next_due_ms {
            Some(ms) => {
                w.bool(true);
                w.u32(ms);
            }
            None => w.bool(false),
        }
        w.u8(s.cursor);
        w.u8(s.mode);
        w.bool(s.audio);
        w.bool(s.video);
        w.bool(s.wants_location);
        w.bool(s.wants_midi);
        w.bool(s.takes_back);
        w.bool(s.claims_left);
        w.bool(s.claims_k);
        match s.consent {
            Some(mask) => {
                w.bool(true);
                w.u32(mask);
            }
            None => w.bool(false),
        }
        w.u32(u32::try_from(s.files.len()).unwrap_or(u32::MAX));
        for a in &s.files {
            w.u32(a.token);
            w.u32(a.node);
            match &a.want {
                FileWant::Open { accept, multiple, max, source } => {
                    w.u8(0);
                    w.str(accept);
                    w.bool(*multiple);
                    w.u64(*max);
                    w.u8(source.to_u8());
                }
                FileWant::Save { name } => {
                    w.u8(1);
                    w.str(name);
                }
            }
        }
        w.u32(u32::try_from(s.nfc.len()).unwrap_or(u32::MAX));
        for a in &s.nfc {
            w.u32(a.token);
            w.u32(a.node);
            w.str(&a.prompt);
        }
        w.u32(u32::try_from(s.writes.len()).unwrap_or(u32::MAX));
        for f in &s.writes {
            w.u32(f.token);
            w.u8(f.flag as u8);
            w.bytes(&f.bytes);
        }
        w.u32(u32::try_from(s.notes.len()).unwrap_or(u32::MAX));
        for n in &s.notes {
            w.str(&n.title);
            w.str(&n.body);
            w.str(&n.tag);
        }
        match &self.payload {
            Payload::Inspection(info) => {
                w.u8(21);
                w.bool(info.is_some());
                if let Some(info) = info {
                    info.put(&mut w);
                }
            }
            Payload::None => w.u8(0),
            Payload::Sandbox(r) => {
                w.u8(1);
                match r {
                    Ok(s) => {
                        w.bool(true);
                        w.str(s);
                    }
                    Err(e) => {
                        w.bool(false);
                        w.str(e);
                    }
                }
            }
            Payload::Hello(b) => {
                w.u8(2);
                w.bytes(b);
            }
            Payload::Assets(hs, room) => {
                w.u8(3);
                w.u32(u32::try_from(hs.len()).unwrap_or(u32::MAX));
                for h in hs {
                    w.hash(h);
                }
                w.u64(*room);
            }
            Payload::Islands(v) => {
                w.u8(10);
                w.u32(u32::try_from(v.len()).unwrap_or(u32::MAX));
                for (node, path) in v {
                    w.u32(*node);
                    w.str(path);
                }
            }
            Payload::Owner(o) => {
                w.u8(11);
                w.u32(o.map_or(u32::MAX, u32::from));
            }
            Payload::Paint { list, glyphs, images, scenes } => {
                w.u8(4);
                put_list(&mut w, list);
                put_paint_rest(&mut w, glyphs, images, scenes);
            }
            Payload::PaintAgain { glyphs, images, scenes } => {
                w.u8(12);
                put_paint_rest(&mut w, glyphs, images, scenes);
            }
            Payload::Tick(due) => {
                w.u8(5);
                w.bool(*due);
            }
            Payload::Access(snap) => {
                w.u8(6);
                put_access(&mut w, snap);
            }
            Payload::AccessSince(serial, snap) => {
                w.u8(20);
                w.u64(*serial);
                put_access(&mut w, snap);
            }
            Payload::Uploads(ids) => {
                w.u8(8);
                w.u32(u32::try_from(ids.len()).unwrap_or(u32::MAX));
                for id in ids {
                    w.u32(*id);
                }
            }
            Payload::Pcm(samples) => {
                w.u8(7);
                w.u32(u32::try_from(samples.len()).unwrap_or(u32::MAX));
                for s in samples {
                    w.f32(*s);
                }
            }
        }
        w.0
    }

    fn decode(b: &[u8]) -> Wire<Self> {
        let mut r = R { b, i: 0 };
        let n = r.u32()? as usize;
        let mut island_outbound = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            island_outbound.push((owner16(r.u32()?)?, r.bytes()?.to_vec()));
        }
        let n = r.u32()? as usize;
        let mut islands_ended = Vec::with_capacity(n.min(eui_proto::limits::MAX_ISLANDS));
        for _ in 0..n {
            islands_ended.push(owner16(r.u32()?)?);
        }
        let n = r.u32()? as usize;
        let mut outbound = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            outbound.push(r.bytes()?.to_vec());
        }
        let needs_redraw = r.bool()?;
        let closed = r.opt_str()?;
        let ime = if r.bool()? { Some(r.f4()?) } else { None };
        let clipboard = r.opt_str()?;
        let opening = r.opt_str()?;
        let next_due_ms = if r.bool()? { Some(r.u32()?) } else { None };
        let cursor = r.u8()?;
        let mode = r.u8()?;
        let audio = r.bool()?;
        let video = r.bool()?;
        let wants_location = r.bool()?;
        let wants_midi = r.bool()?;
        let takes_back = r.bool()?;
        let claims_left = r.bool()?;
        let claims_k = r.bool()?;
        let consent = if r.bool()? { Some(r.u32()?) } else { None };
        let n = r.u32()? as usize;
        let mut files = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            let (token, node) = (r.u32()?, r.u32()?);
            let want = match r.u8()? {
                0 => FileWant::Open { accept: r.str()?, multiple: r.bool()?, max: r.u64()?, source: crate::driver::PickSource::from_u8(r.u8()?) },
                1 => FileWant::Save { name: r.str()? },
                _ => return Err("file ask"),
            };
            files.push(FileAsk { token, node, want });
        }
        let n = r.u32()? as usize;
        let mut nfc = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            nfc.push(crate::driver::NfcAsk { token: r.u32()?, node: r.u32()?, prompt: r.str()? });
        }
        let n = r.u32()? as usize;
        let mut writes = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            let token = r.u32()?;
            let flag = eui_proto::Chunked::from_u8(r.u8()?).map_err(|_| "chunk flag")?;
            writes.push(FileWrite { token, flag, bytes: r.bytes()?.to_vec() });
        }
        let n = r.u32()? as usize;
        let mut notes = Vec::with_capacity(n.min(crate::driver::MAX_PENDING_NOTES));
        for _ in 0..n {
            notes.push(crate::driver::Note { title: r.str()?, body: r.str()?, tag: r.str()? });
        }
        let status = Status {
            outbound,
            island_outbound,
            islands_ended,
            needs_redraw,
            closed,
            ime,
            clipboard,
            opening,
            next_due_ms,
            cursor,
            mode,
            audio,
            video,
            wants_location,
            wants_midi,
            takes_back,
            claims_left,
            claims_k,
            consent,
            files,
            nfc,
            writes,
            notes,
        };
        let payload = match r.u8()? {
            0 => Payload::None,
            1 => Payload::Sandbox(if r.bool()? { Ok(r.str()?) } else { Err(r.str()?) }),
            2 => Payload::Hello(r.bytes()?.to_vec()),
            21 => Payload::Inspection(r.bool()?.then(|| Inspection::read(&mut r)).transpose()?),
            3 => {
                let n = r.u32()? as usize;
                let mut hs = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    hs.push(r.hash()?);
                }
                Payload::Assets(hs, r.u64()?)
            }
            10 => {
                let n = r.u32()? as usize;
                // 10 §1 bounds the islands a page may open; this is the
                // list of ones it *asks* for, which a tree could make long.
                let mut v = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    v.push((r.u32()?, r.str()?));
                }
                Payload::Islands(v)
            }
            11 => {
                // `u32::MAX` is "no owner": an `Option<u16>` over a wire
                // that carries numbers, with a sentinel that cannot be one.
                let v = r.u32()?;
                Payload::Owner(if v == u32::MAX { None } else { Some(owner16(v)?) })
            }
            4 => {
                let list = get_list(&mut r)?;
                let (glyphs, images, scenes) = get_paint_rest(&mut r)?;
                Payload::Paint { list: Arc::new(list), glyphs, images, scenes }
            }
            12 => {
                let (glyphs, images, scenes) = get_paint_rest(&mut r)?;
                Payload::PaintAgain { glyphs, images, scenes }
            }
            5 => Payload::Tick(r.bool()?),
            6 => Payload::Access(get_access(&mut r)?),
            20 => Payload::AccessSince(r.u64()?, get_access(&mut r)?),
            8 => {
                let n = r.u32()? as usize;
                let mut ids = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    ids.push(r.u32()?);
                }
                Payload::Uploads(ids)
            }
            7 => {
                let n = r.u32()? as usize;
                let mut samples = Vec::with_capacity(n.min(1 << 20));
                for _ in 0..n {
                    samples.push(r.f32()?);
                }
                Payload::Pcm(samples)
            }
            _ => return Err("unknown payload"),
        };
        r.done()?;
        Ok(Reply { status, payload })
    }
}

/// A quad on the pipe: a byte naming which of its parts are not all zero,
/// then those parts. A glyph is a rect, its params, a fill and its uvs --
/// 65 bytes rather than 132; a plain box, 49. The zero parts are exactly
/// the ones the renderer ignores for that quad.
///
/// The rect is always sent: a quad with no area is never pushed, so its bit
/// said nothing, and it is the bit a bounce's height (03 §5) rides on --
/// the byte had no ninth.
fn put_quad(w: &mut W, q: &Quad) {
    let parts = [q.rect, q.params, q.fill, q.stroke, q.uv, q.extra, q.spin];
    let mut mask = 0u8;
    for (i, part) in parts.iter().enumerate().skip(1) {
        if *part != [0.0; 4] {
            mask |= 1 << i;
        }
    }
    if q.bounce != 0.0 {
        mask |= 1;
    }
    if q.from != [0; 8] {
        mask |= 1 << 7;
    }
    w.u8(mask);
    w.f4(q.rect);
    for (i, part) in parts.iter().enumerate().skip(1) {
        if mask & (1 << i) != 0 {
            w.f4(*part);
        }
    }
    if mask & 1 != 0 {
        w.f32(q.bounce);
    }
    if mask & (1 << 7) != 0 {
        for pair in q.from.chunks_exact(2) {
            if let [lo, hi] = *pair {
                w.u32(u32::from(lo) | (u32::from(hi) << 16));
            }
        }
    }
}

fn get_quad(r: &mut R<'_>) -> Wire<Quad> {
    let mask = r.u8()?;
    let mut parts = [[0.0f32; 4]; 7];
    for (i, part) in parts.iter_mut().enumerate() {
        if i == 0 || mask & (1 << i) != 0 {
            *part = r.f4()?;
        }
    }
    let bounce = if mask & 1 != 0 { r.f32()? } else { 0.0 };
    let mut from = [0u16; 8];
    if mask & (1 << 7) != 0 {
        for pair in from.chunks_exact_mut(2) {
            let v = r.u32()?;
            if let [lo, hi] = pair {
                #[expect(clippy::cast_possible_truncation, reason = "two sixteen-bit halves of one word")]
                {
                    *lo = v as u16;
                    *hi = (v >> 16) as u16;
                }
            }
        }
    }
    let [rect, params, fill, stroke, uv, extra, spin] = parts;
    Ok(Quad { rect, params, fill, stroke, uv, extra, spin, from, bounce })
}

/// What follows the list in a `Paint` reply, and is all of a `PaintAgain`:
/// the atlas rows and the scene assets that changed since the last paint.
fn put_paint_rest(w: &mut W, glyphs: &[(u32, u32, u32, Vec<u8>)], images: &[([u32; 4], Vec<u8>)], scenes: &[(Hash, crate::driver::SceneAsset)]) {
    w.u32(u32::try_from(glyphs.len()).unwrap_or(u32::MAX));
    for (size, y0, y1, px) in glyphs {
        w.u32(*size);
        w.u32(*y0);
        w.u32(*y1);
        w.bytes(px);
    }
    w.u32(u32::try_from(images.len()).unwrap_or(u32::MAX));
    for (rect, px) in images {
        for v in rect {
            w.u32(*v);
        }
        w.bytes(px);
    }
    w.u32(u32::try_from(scenes.len()).unwrap_or(u32::MAX));
    for (h, asset) in scenes {
        w.hash(h);
        match asset {
            crate::driver::SceneAsset::Mesh(m) => {
                w.u8(0);
                w.u32(u32::try_from(m.vertices.len()).unwrap_or(u32::MAX));
                w.bytes(bytemuck::cast_slice(&m.vertices));
                w.bytes(bytemuck::cast_slice(&m.indices));
            }
            crate::driver::SceneAsset::Shader(src) => {
                w.u8(1);
                w.str(src);
            }
        }
    }
}

fn put_list(w: &mut W, list: &DrawList) {
    w.u32(u32::try_from(list.quads.len()).unwrap_or(u32::MAX));
    for q in &list.quads {
        put_quad(w, q);
    }
    w.u32(u32::try_from(list.runs.len()).unwrap_or(u32::MAX));
    for r in &list.runs {
        w.u32(r.clip);
        w.u32(r.chain);
        w.u32(r.first);
        w.u32(r.count);
        w.u32(r.scene);
    }
    w.u32(u32::try_from(list.clips.len()).unwrap_or(u32::MAX));
    for c in &list.clips {
        for v in c {
            w.u32(*v);
        }
    }
    w.f4(list.clear);
    w.u32(u32::try_from(list.scrollers.len()).unwrap_or(u32::MAX));
    for s in &list.scrollers {
        w.f4([s.from[0], s.from[1], s.to[0], s.to[1]]);
        w.f32(s.t0);
        w.f32(s.dur);
        w.u32(s.curve);
    }
    // Sixteen floats a slot and at most fifteen slots, so a page transition
    // costs the pipe 960 bytes once and nothing at all per frame after it:
    // the list does not change while it runs, so the window redraws the one
    // it already has.
    w.u32(u32::try_from(list.xforms.len()).unwrap_or(u32::MAX));
    for x in &list.xforms {
        w.f4(x.from);
        w.f4(x.to);
        w.f4(x.clock);
        w.f4(x.pivot);
    }
    w.bool(list.wants_frame);
    w.bool(list.gpu_only);
    w.u32(list.repeat_until_ms);
    w.u64(list.serial);
    match &list.backdrop {
        None => w.u32(0),
        Some(b) => {
            // The count doubles as the tag: a backdrop always has at least
            // one standard deviation in it, or `paint` would not have made
            // one.
            w.u32(u32::try_from(b.sigmas.len()).unwrap_or(u32::MAX));
            for v in b.rect {
                w.u32(v);
            }
            w.u32(b.first);
            for s in &b.sigmas {
                w.f32(*s);
            }
        }
    }
    // The scenes: two hashes and a handful of floats each, and nothing that
    // grows with the geometry. A cube that turns costs the pipe these bytes
    // once, because a `gpu_only` frame does not send the list again at all.
    w.u32(u32::try_from(list.scenes.len()).unwrap_or(u32::MAX));
    for s in &list.scenes {
        w.u64(s.id);
        w.f4(s.rect);
        w.hash(&s.shader);
        w.hash(&s.mesh);
        w.f4([s.uniforms[0], s.uniforms[1], s.uniforms[2], s.uniforms[3]]);
        w.f4([s.uniforms[4], s.uniforms[5], s.uniforms[6], s.uniforms[7]]);
        w.f4(s.clear);
        w.u32(s.flags);
        w.u32(s.fps);
    }
}

/// What a paint reply carries after its list: glyph rows, image rectangles, scene
/// assets.
type PaintRest = (Vec<(u32, u32, u32, Vec<u8>)>, Vec<([u32; 4], Vec<u8>)>, Vec<(Hash, crate::driver::SceneAsset)>);

/// The rows and scene assets of a `Paint` or `PaintAgain` reply, as
/// [`put_paint_rest`] wrote them.
fn get_paint_rest(r: &mut R<'_>) -> Wire<PaintRest> {
    let n = r.u32()? as usize;
    let mut glyphs = Vec::with_capacity(n.min(16));
    for _ in 0..n {
        glyphs.push((r.u32()?, r.u32()?, r.u32()?, r.bytes()?.to_vec()));
    }
    let n = r.u32()? as usize;
    let mut images = Vec::with_capacity(n.min(16));
    for _ in 0..n {
        images.push(([r.u32()?, r.u32()?, r.u32()?, r.u32()?], r.bytes()?.to_vec()));
    }
    let n = r.u32()? as usize;
    let mut scenes = Vec::with_capacity(n.min(16));
    for _ in 0..n {
        let hash = r.hash()?;
        scenes.push(match r.u8()? {
            0 => {
                let count = r.u32()? as usize;
                let vertex_bytes: &[u8] = r.bytes()?;
                let index_bytes: &[u8] = r.bytes()?;
                // Read element by element rather than cast in
                // place: a slice out of the pipe's buffer is not
                // aligned to four bytes, and `cast_slice` is
                // entitled to refuse it. Copying is what this
                // path was going to do anyway.
                let stride = eui_render::scene::VERTEX_BYTES as usize;
                if !vertex_bytes.len().is_multiple_of(stride) || !index_bytes.len().is_multiple_of(4) {
                    return Err("mesh");
                }
                let vertices: Vec<eui_render::scene::Vertex> = vertex_bytes
                    .chunks_exact(stride)
                    .map(|c| {
                        let mut v = [0f32; 8];
                        for (slot, b) in v.iter_mut().zip(c.chunks_exact(4)) {
                            *slot = b.try_into().map(f32::from_le_bytes).unwrap_or(0.0);
                        }
                        eui_render::scene::Vertex { pos: [v[0], v[1], v[2]], normal: [v[3], v[4], v[5]], uv: [v[6], v[7]] }
                    })
                    .collect();
                let indices: Vec<u32> = index_bytes.chunks_exact(4).map(|c| c.try_into().map(u32::from_le_bytes).unwrap_or(u32::MAX)).collect();
                // The worker is the untrusted side of this pipe.
                // Re-check what the window is about to hand a
                // GPU: the index bound is the one wgpu does not
                // make, and on a GLES backend does not make at
                // all.
                if vertices.len() != count || !indices.len().is_multiple_of(3) || indices.iter().any(|i| *i as usize >= vertices.len()) {
                    return Err("mesh");
                }
                (hash, crate::driver::SceneAsset::Mesh(crate::mesh::Mesh { vertices, indices }))
            }
            1 => (hash, crate::driver::SceneAsset::Shader(r.str()?)),
            _ => return Err("scene asset"),
        });
    }
    Ok((glyphs, images, scenes))
}

fn get_list(r: &mut R<'_>) -> Wire<DrawList> {
    let n = r.u32()? as usize;
    let mut quads = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        quads.push(get_quad(r)?);
    }
    let n = r.u32()? as usize;
    let mut runs = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        runs.push(Run { clip: r.u32()?, chain: r.u32()?, first: r.u32()?, count: r.u32()?, scene: r.u32()? });
    }
    let n = r.u32()? as usize;
    let mut clips = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        clips.push([r.u32()?, r.u32()?, r.u32()?, r.u32()?]);
    }
    let clear = r.f4()?;
    let n = r.u32()? as usize;
    let mut scrollers = Vec::with_capacity(n.min(1 << 8));
    for _ in 0..n {
        let [fx, fy, tx, ty] = r.f4()?;
        scrollers.push(Scroller { from: [fx, fy], to: [tx, ty], t0: r.f32()?, dur: r.f32()?, curve: r.u32()?, pad: 0 });
    }
    let n = r.u32()? as usize;
    let mut xforms = Vec::with_capacity(n.min(1 << 8));
    for _ in 0..n {
        xforms.push(Xform { from: r.f4()?, to: r.f4()?, clock: r.f4()?, pivot: r.f4()? });
    }
    let wants_frame = r.bool()?;
    let gpu_only = r.bool()?;
    let repeat_until_ms = r.u32()?;
    let serial = r.u64()?;
    let n = r.u32()? as usize;
    let backdrop = if n == 0 {
        None
    } else {
        let rect = [r.u32()?, r.u32()?, r.u32()?, r.u32()?];
        let first = r.u32()?;
        let mut sigmas = Vec::with_capacity(n.min(1 << 8));
        for _ in 0..n {
            sigmas.push(r.f32()?);
        }
        Some(Backdrop { rect, first, sigmas })
    };
    // `departures` does not cross: it says where a page that asked to leave
    // painted itself, and the only reader is the driver that recorded it —
    // on this side of the pipe. The window draws the quads; it never has to
    // know which of them were a page.
    // The worker is the untrusted side of this pipe by construction, so
    // what it says about a scene is read the way every other field here is:
    // masked to what is known, clamped to what is drawable, and checked
    // again at the point of use in `render`.
    let n = r.u32()?;
    let mut scenes = Vec::with_capacity((n as usize).min(64));
    for _ in 0..n {
        let id = r.u64()?;
        let rect = r.f4()?;
        let shader = r.hash()?;
        let mesh = r.hash()?;
        let (a, b) = (r.f4()?, r.f4()?);
        let clear = r.f4()?;
        let flags = r.u32()? & (eui_render::SCENE_DEPTH | eui_render::SCENE_ANIMATED);
        // Clamped rather than trusted: the pacing this drives is the window's
        // own loop, and a worker that asked for a million frames a second
        // would be asking the window to spin.
        let fps = r.u32()?.min(60);
        if !rect.iter().chain(a.iter()).chain(b.iter()).chain(clear.iter()).all(|v| v.is_finite()) {
            return Err("scene");
        }
        let uniforms = [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]];
        scenes.push(eui_render::SceneDraw { id, rect, shader, mesh, uniforms, clear, flags, fps });
    }
    Ok(DrawList { quads, runs, clips, clear, wants_frame, gpu_only, repeat_until_ms, serial, cpu_bound: false, departures: Vec::new(), xforms, scrollers, backdrop, scenes })
}

fn put_access(w: &mut W, s: &AccessSnapshot) {
    w.u32(u32::try_from(s.nodes.len()).unwrap_or(u32::MAX));
    for n in &s.nodes {
        w.u64(n.id);
        w.u8(n.role as u8);
        w.f4(n.bounds);
        w.str(&n.label);
        w.str(&n.value);
        w.u8(u8::from(n.click) | (u8::from(n.focus) << 1) | (u8::from(n.move_prev) << 2) | (u8::from(n.move_next) << 3));
        w.u32(u32::try_from(n.children.len()).unwrap_or(u32::MAX));
        for c in &n.children {
            w.u64(*c);
        }
        w.u64(n.active_descendant);
        put_state(w, &n.state);
    }
    w.u64(s.focus);
    w.f32(s.scale);
}

/// The declared state of one node. The booleans and the two tri-states pack
/// into a bitfield; the numbers follow, each behind its own presence bit,
/// because `0` is a value a slider may really sit at.
fn put_state(w: &mut W, st: &AccessState) {
    let mut flags: u32 = 0;
    let mut set = |on: bool, bit: u32| {
        if on {
            flags |= 1 << bit;
        }
    };
    set(st.disabled, 0);
    set(st.read_only, 1);
    set(st.required, 2);
    set(st.invalid, 3);
    set(st.busy, 4);
    set(st.modal, 5);
    set(st.checked.is_some(), 6);
    set(matches!(st.checked, Some(Checked::Yes)), 7);
    set(matches!(st.checked, Some(Checked::Mixed)), 8);
    set(st.expanded.is_some(), 9);
    set(st.expanded == Some(true), 10);
    set(st.selected.is_some(), 11);
    set(st.selected == Some(true), 12);
    set(st.value_now.is_some(), 13);
    set(st.value_min.is_some(), 14);
    set(st.value_max.is_some(), 15);
    w.u32(flags);
    w.str(&st.description);
    w.str(&st.placeholder);
    for v in [st.value_now, st.value_min, st.value_max] {
        w.f32(v.unwrap_or(0.0) as f32);
    }
    w.u32(st.pos_in_set);
    w.u32(st.set_size);
    w.u32(st.level);
    w.u8(st.orientation);
    w.u8(st.live);
}

fn get_state(r: &mut R<'_>) -> Wire<AccessState> {
    let flags = r.u32()?;
    let on = |bit: u32| flags & (1 << bit) != 0;
    let description = r.str()?;
    let placeholder = r.str()?;
    let nums = [r.f32()?, r.f32()?, r.f32()?];
    let some = |present: bool, v: f32| if present { Some(f64::from(v)) } else { None };
    Ok(AccessState {
        description,
        placeholder,
        checked: on(6).then(|| {
            if on(8) {
                Checked::Mixed
            } else if on(7) {
                Checked::Yes
            } else {
                Checked::No
            }
        }),
        expanded: on(9).then(|| on(10)),
        selected: on(11).then(|| on(12)),
        disabled: on(0),
        read_only: on(1),
        required: on(2),
        invalid: on(3),
        busy: on(4),
        modal: on(5),
        value_now: some(on(13), nums[0]),
        value_min: some(on(14), nums[1]),
        value_max: some(on(15), nums[2]),
        pos_in_set: r.u32()?,
        set_size: r.u32()?,
        level: r.u32()?,
        orientation: r.u8()?,
        live: r.u8()?,
    })
}

fn get_access(r: &mut R<'_>) -> Wire<AccessSnapshot> {
    let n = r.u32()? as usize;
    let mut nodes = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let id = r.u64()?;
        let role = AccessRole::from_u8(r.u8()?).ok_or("role")?;
        let bounds = r.f4()?;
        let label = r.str()?;
        let value = r.str()?;
        let actions = r.u8()?;
        let k = r.u32()? as usize;
        let mut children = Vec::with_capacity(k.min(1 << 16));
        for _ in 0..k {
            children.push(r.u64()?);
        }
        // Read in the order `put_access` writes: this and `get_state` below
        // are one codec, and a field added to one and not the other desyncs
        // the stream without a compile error.
        let active_descendant = r.u64()?;
        let state = get_state(r)?;
        nodes.push(AccessNode {
            id,
            role,
            bounds,
            label,
            value,
            click: actions & 1 != 0,
            focus: actions & 2 != 0,
            move_prev: actions & 4 != 0,
            move_next: actions & 8 != 0,
            children,
            active_descendant,
            state,
        });
    }
    Ok(AccessSnapshot { nodes, focus: r.u64()?, scale: r.f32()? })
}

fn write_message(out: &mut impl Write, payload: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "message too long"))?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(payload)?;
    out.flush()
}

fn read_message(input: &mut impl Read, max: usize) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > max {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "message too long"));
    }
    let mut buf = vec![0u8; len];
    input.read_exact(&mut buf)?;
    Ok(buf)
}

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
                    Request::Preview(id, options) => {
                        d.preview(id, options);
                        Payload::None
                    }
                    Request::Inspect(id, point, offset) => Payload::Inspection(Inspection::query(d, id, point, offset)),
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
                // An inspector read cannot consume pending app events.
                let status = if matches!(payload, Payload::Inspection(_)) { Status::default() } else { status_of(d) };
                Reply { status, payload }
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
        claims_k: d.claims("k"),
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

// --------------------------------------------------------------- window

/// The window's handle on a worker process.
pub struct Worker {
    child: Child,
    input: BufWriter<std::process::ChildStdin>,
    output: BufReader<std::process::ChildStdout>,
    status: Status,
    /// When the last reply's `next_due_ms` was taken, to turn it back into
    /// an instant.
    due: Option<Instant>,
    dead: Option<String>,
    /// 01 §2.7: frames islands' sockets owe, gathered from every reply.
    ///
    /// A reply can carry these whatever the request was — an island's button
    /// is clicked by an `Input`, its tree arrives on an `IslandFrame`, and
    /// either may raise one — so they accumulate here and the window drains
    /// them once per pump, rather than each call having to remember to look.
    island_out: Vec<(u16, Vec<u8>)>,
    /// 01 §2.7: islands the driver ended, gathered from every reply for the
    /// same reason as `island_out`.
    islands_ended: Vec<u16>,
    /// Bytes written to and read from the pipe since the worker started,
    /// framing included. What the process boundary costs is a number the
    /// budgets ask for (10 §1), and only this side can count it.
    traffic: (u64, u64),
    /// The last `Paint` reply, while the driver said the list may be
    /// drawn again. While that holds, the next `Paint` is answered from
    /// here and the pipe is not touched: the list cannot have changed,
    /// because the only thing that moves is a clock the vertex stage
    /// reads. Any request but a tick clears it -- a request is the one way
    /// the tree can come to paint differently, and every one of them
    /// passes through [`Worker::call`]. A tick is a clock, and while the
    /// list is repeated the window keeps that clock itself.
    repeat: Option<Repeat>,
    /// When a list with a new serial last arrived: its own clock starts
    /// there, and the window measures its age from it.
    received: Instant,
    /// The list the last `Paint` reply carried, for a [`Payload::PaintAgain`]
    /// to be answered with.
    last_list: Option<Arc<DrawList>>,
}

/// A `Paint` reply the window may hand back for the next paint, with
/// everything that happens once taken out of it: frames bound for the
/// server, a clipboard hand-off, an IME rect and the atlas rows are all
/// answers to something that already happened, and replaying them would
/// say it twice. What is left is the list, that a redraw is wanted, and
/// when.
#[derive(Debug, Clone, PartialEq)]
struct Repeat {
    reply: Reply,
    /// The last moment the list is right; `None` for as long as nothing
    /// reaches the driver.
    until: Option<Instant>,
}

impl Repeat {
    /// What a paint reply leaves behind for the paints after it, if the
    /// driver said it may be drawn again.
    fn of(reply: &Reply, received: Instant) -> Option<Self> {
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
                claims_k: reply.status.claims_k,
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
    fn answer(&self, now: Instant) -> Option<Reply> {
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
    fn survives(request: &Request) -> bool {
        matches!(request, Request::Paint(..) | Request::Tick | Request::Inspect(..))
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
        for var in ["EUI_DEVTOOLS", "EUI_TRACE", "EUI_SECCOMP_LOG", "RUST_BACKTRACE"] {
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
            // The snapshot is out of band. Keep the paint deadline, queued
            // actions and status from the previous application request.
            Ok(reply) if matches!(request, Request::Inspect(..)) => Some(reply),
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
    fn keep(&mut self, mut status: Status) {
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

fn silence(out: &mut [f32]) {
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
static AUDIO_WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Stand aside if a sound is waiting for the pipe.
///
/// Bounded: a filler that died holding the count cannot stop the window, it
/// can only cost it this many yields once.
fn let_audio_through() {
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
    fn with_local<T>(&self, f: impl FnOnce(&mut Driver) -> T) -> Option<T> {
        match self {
            Backend::Local(d) => d.lock().ok().map(|mut d| f(&mut d)),
            Backend::Remote { .. } => None,
        }
    }

    /// Run `f` against the worker when the driver is in one.
    fn with_worker<T>(&self, f: impl FnOnce(&mut Worker) -> T) -> Option<T> {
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

    pub(crate) fn preview(&mut self, id: u64, options: [u8; 4]) -> Vec<Vec<u8>> {
        if self.with_local(|d| d.preview(id, options)).is_some() {
            return Vec::new();
        }
        self.with_worker(|w| w.call(&Request::Preview(id, options)).map(|r| r.status.outbound).unwrap_or_default()).unwrap_or_default()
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

    pub(crate) fn claims_k(&self) -> bool {
        self.with_local(|d| d.claims("k")).or_else(|| self.with_worker(|w| w.status.claims_k)).unwrap_or(false)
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
            Request::Preview(42, [2, 3, 0, 0]),
            Request::Inspect(17, Some((4.0, 12.0)), 0),
            Request::Inspect(0, None, 8),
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
            claims_k: true,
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
        assert!(again.status.claims_left && again.status.takes_back, "and what the page claimed");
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
            claims_k: true,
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
            Payload::Inspection(None),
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
        ];
        for payload in all {
            let reply = Reply { status: status.clone(), payload };
            assert_eq!(Reply::decode(&reply.encode()), Ok(reply));
        }
        assert!(Reply::decode(&[1, 2, 3]).is_err());
    }

    #[test]
    fn inspector_reads_the_last_layout_through_the_worker_pipe() {
        let mut script = Vec::new();
        let mount = counter_server::Counter::default().first();
        for r in [
            Request::Config { w: 400.0, h: 300.0, scale: 1.0, granted: 0 },
            Request::Frame(Frame::Batch(mount).encode()),
            Request::Paint(400, 300),
            Request::Inspect(4, None, 0),
            Request::Inspect(4, None, 8),
            Request::Inspect(u64::from(u32::MAX), None, 0),
        ] {
            write_message(&mut script, &r.encode()).unwrap();
        }
        let mut output = Vec::new();
        serve(&mut std::io::Cursor::new(script), &mut output, Ok("test".into())).unwrap();
        let mut pipe = std::io::Cursor::new(output);
        let mut next = || Reply::decode(&read_message(&mut pipe, MAX_REPLY).unwrap()).unwrap();
        for _ in 0..3 {
            next();
        }
        let reply = next();
        assert_eq!(reply.status, Status::default());
        let Payload::Inspection(Some(info)) = reply.payload else { panic!("missing component") };
        assert_eq!(info.selected.id, 4);
        assert!(info.rect.is_some());
        assert_eq!(info.children.len(), 1);
        assert!(matches!(next().payload,Payload::Inspection(Some(i)) if i.children.is_empty() && i.total==1));
        assert_eq!(next().payload, Payload::Inspection(None));
        assert!(Repeat::survives(&Request::Inspect(0, None, 0)));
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
}
