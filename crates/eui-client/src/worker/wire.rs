use super::*;

// ----------------------------------------------------------------- wire

pub(in crate::worker) struct W(pub(in crate::worker) Vec<u8>);

impl W {
    pub(in crate::worker) fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub(in crate::worker) fn bool(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }
    pub(in crate::worker) fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(in crate::worker) fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(in crate::worker) fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(in crate::worker) fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(in crate::worker) fn f4(&mut self, v: [f32; 4]) {
        for x in v {
            self.f32(x);
        }
    }
    pub(in crate::worker) fn bytes(&mut self, b: &[u8]) {
        self.u32(u32::try_from(b.len()).unwrap_or(u32::MAX));
        self.0.extend_from_slice(b);
    }
    pub(in crate::worker) fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    pub(in crate::worker) fn hash(&mut self, h: &Hash) {
        self.0.extend_from_slice(h);
    }
    pub(in crate::worker) fn opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(s) => {
                self.bool(true);
                self.str(s);
            }
            None => self.bool(false),
        }
    }
}

pub(in crate::worker) struct R<'a> {
    pub(in crate::worker) b: &'a [u8],
    pub(in crate::worker) i: usize,
}

pub(in crate::worker) type Wire<T> = Result<T, &'static str>;

impl<'a> R<'a> {
    pub(in crate::worker) fn take(&mut self, n: usize) -> Wire<&'a [u8]> {
        let end = self.i.checked_add(n).ok_or("length overflow")?;
        let s = self.b.get(self.i..end).ok_or("truncated")?;
        self.i = end;
        Ok(s)
    }
    pub(in crate::worker) fn u8(&mut self) -> Wire<u8> {
        Ok(*self.take(1)?.first().ok_or("truncated")?)
    }
    pub(in crate::worker) fn bool(&mut self) -> Wire<bool> {
        Ok(self.u8()? != 0)
    }
    pub(in crate::worker) fn u32(&mut self) -> Wire<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes(b.try_into().map_err(|_| "u32")?))
    }
    pub(in crate::worker) fn u64(&mut self) -> Wire<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes(b.try_into().map_err(|_| "u64")?))
    }
    pub(in crate::worker) fn f32(&mut self) -> Wire<f32> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes(b.try_into().map_err(|_| "f32")?))
    }
    pub(in crate::worker) fn f64(&mut self) -> Wire<f64> {
        let b = self.take(8)?;
        Ok(f64::from_le_bytes(b.try_into().map_err(|_| "f64")?))
    }
    pub(in crate::worker) fn f4(&mut self) -> Wire<[f32; 4]> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }
    pub(in crate::worker) fn bytes(&mut self) -> Wire<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    pub(in crate::worker) fn str(&mut self) -> Wire<String> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| "utf-8")
    }
    pub(in crate::worker) fn hash(&mut self) -> Wire<Hash> {
        self.take(32)?.try_into().map_err(|_| "hash")
    }
    pub(in crate::worker) fn opt_str(&mut self) -> Wire<Option<String>> {
        Ok(if self.bool()? { Some(self.str()?) } else { None })
    }
    pub(in crate::worker) fn done(&self) -> Wire<()> {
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
pub(in crate::worker) fn owner16(v: u32) -> Wire<u16> {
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
    pub(in crate::worker) fn encode(&self) -> Vec<u8> {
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

    pub(in crate::worker) fn decode(b: &[u8]) -> Wire<Self> {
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

pub(in crate::worker) fn put_input(w: &mut W, i: &Input) {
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

pub(in crate::worker) fn get_input(r: &mut R<'_>) -> Wire<Input> {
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
    pub(in crate::worker) fn encode(&self) -> Vec<u8> {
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

    pub(in crate::worker) fn decode(b: &[u8]) -> Wire<Self> {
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
pub(in crate::worker) fn put_quad(w: &mut W, q: &Quad) {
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

pub(in crate::worker) fn get_quad(r: &mut R<'_>) -> Wire<Quad> {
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
pub(in crate::worker) fn put_paint_rest(w: &mut W, glyphs: &[(u32, u32, u32, Vec<u8>)], images: &[([u32; 4], Vec<u8>)], scenes: &[(Hash, crate::driver::SceneAsset)]) {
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

pub(in crate::worker) fn put_list(w: &mut W, list: &DrawList) {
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
pub(in crate::worker) type PaintRest = (Vec<(u32, u32, u32, Vec<u8>)>, Vec<([u32; 4], Vec<u8>)>, Vec<(Hash, crate::driver::SceneAsset)>);

/// The rows and scene assets of a `Paint` or `PaintAgain` reply, as
/// [`put_paint_rest`] wrote them.
pub(in crate::worker) fn get_paint_rest(r: &mut R<'_>) -> Wire<PaintRest> {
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

pub(in crate::worker) fn get_list(r: &mut R<'_>) -> Wire<DrawList> {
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

pub(in crate::worker) fn put_access(w: &mut W, s: &AccessSnapshot) {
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
pub(in crate::worker) fn put_state(w: &mut W, st: &AccessState) {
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

pub(in crate::worker) fn get_state(r: &mut R<'_>) -> Wire<AccessState> {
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

pub(in crate::worker) fn get_access(r: &mut R<'_>) -> Wire<AccessSnapshot> {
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

pub(in crate::worker) fn write_message(out: &mut impl Write, payload: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "message too long"))?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(payload)?;
    out.flush()
}

pub(in crate::worker) fn read_message(input: &mut impl Read, max: usize) -> std::io::Result<Vec<u8>> {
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
