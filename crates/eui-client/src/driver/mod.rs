//! The session driver: everything the client does that is not a window or a
//! socket. Frames in, frames out; input in, events out; a draw list when
//! asked. Pure enough to be tested without a display or a network.

use crate::time::{Duration, Instant};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[cfg(feature = "audio")]
use eui_audio::Control;
use eui_layout::{Env, FontSpec, Layout, Rect, Size, TextMeasurer, TextMetrics};
use eui_proto::limits::{DEFAULT_UPLOAD_BYTES, MAX_SAVE_BYTES, MAX_TRANSFER_CHUNK_BYTES, MAX_TREE_DEPTH, MAX_UPLOAD_BYTES};
use eui_proto::{
    caps, AlignItems, Batch, Chunked, ColorRef, Cursor, Dim, Display, EventFrame, EventKind, FlatNode, FontWeight, Frame, Handler, Hello, Justify, NodeKind, Offer, Op, Resume, Start, StyleRecord,
    Subtree, TextAlign, TextRef, ThemeMode, Transfer, Value, Viewport, PROTOCOL_VERSION,
};
use eui_render::{colors_of, paint, scrollbar_thumb, Atlas, Colors, DrawList, Editing, Glide, GpuAnim, ImageAtlas, PaintCache, Scene, SCROLLBAR_WIDTH};

use crate::assets::{AssetStore, Hash};
use eui_text::TextEngine;
use eui_theme::{Resolved, Theme, Viewer};
use eui_tree::{Chunk, NodeIx, Session};

mod anim;
mod assets;
mod drag;
mod edit;
mod files;
mod find;
mod islands;
mod media;
mod pointer;
mod render;
mod score;
mod select;
mod vm;

use edit::{next_char, prev_char};
use files::Consent;
use media::one_line;
use vm::Undo;

/// A dialog the tree asked for and the window has not opened yet
/// (spec 03 §3.2).
///
/// The driver never opens one: it has no window and, in a worker, no
/// filesystem either. It only says that a node the person just activated
/// carries `pick` or `save`, that the application declared a handler for
/// the answer, and that the capability behind it was granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAsk {
    /// The driver's own name for this dialog; every later call about it
    /// carries it back.
    pub token: u32,
    /// The node that asked, by id.
    pub node: u32,
    /// Which dialog, and what to put in it.
    pub want: FileWant,
}

/// Where the bytes an [`FileAsk`] wants are to come from.
///
/// The distinction is not cosmetic and it is not the platform's to make:
/// reading what someone already has and making something new with a camera
/// are different powers, gated by different capabilities (01 §2.1). It
/// rides on `pick` rather than on a prop of its own because everything
/// after the sheet closes is identical — a name, a size, and `Upload`
/// frames (01 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickSource {
    /// Whatever the person already has: the file system, or on a phone the
    /// photo library. Needs `fs.pick`.
    #[default]
    Held,
    /// A picture taken now. Needs `camera`, and nothing on the filesystem
    /// is read.
    Camera,
    /// A recording made now. Needs `microphone`.
    ///
    /// A *finished* recording, which is the whole reason this fits: what
    /// comes back is a file with an end, carried by `Upload` like every
    /// other file (01 §6). Listening to a microphone as it runs is a
    /// stream, has no transport in this protocol and is not this
    /// (08 §9.1).
    Microphone,
}

impl PickSource {
    /// The capability without which there is no sheet and no diagnostic.
    pub const fn capability(self) -> u32 {
        match self {
            Self::Held => caps::FS_PICK,
            Self::Camera => caps::CAMERA,
            Self::Microphone => caps::MICROPHONE,
        }
    }

    /// For the pipe between the worker and the window.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Held => 0,
            Self::Camera => 1,
            Self::Microphone => 2,
        }
    }

    /// Back from the pipe. An unknown source is `Held`, which is the one
    /// that asks for the least.
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Camera,
            2 => Self::Microphone,
            _ => Self::Held,
        }
    }
}

/// A scan the tree asked for and the window has not started yet.
///
/// The same shape as a [`FileAsk`] and for the same reason: on iOS a scan
/// **is** a system sheet, raised by `NFCNDEFReaderSession`, and it may only
/// be raised because a person did something. Android has no sheet and
/// listens while the activity is in front, but the rule is the client's
/// rather than the platform's, so both behave alike: a scan begins on an
/// activation and on nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NfcAsk {
    /// The driver's own name for this scan.
    pub token: u32,
    /// The node that asked, by id.
    pub node: u32,
    /// What to tell the person the scan is for. iOS shows it; Android has
    /// nowhere to put it and the application should say it in the tree.
    pub prompt: String,
}

/// One line a batch asked to say to the person (02 §5.2).
///
/// Held for the window rather than acted on here, like a dialog and a
/// scan: the driver may be running in the confined worker of 08 §10, which
/// has no session bus, no `exec` and nothing else a notifier needs. What
/// the driver owns is the decision -- the capability, the count, whether
/// the line is fit to hand a platform -- and the window owns the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The line.
    pub title: String,
    /// What goes under it; may be empty.
    pub body: String,
    /// The identity a later notification replaces this one by; empty when
    /// it stands alone.
    pub tag: String,
}

/// One record off a tag.
///
/// Deliberately not a general NDEF model: a client that shipped one would
/// be parsing a format a server chose, in a process that on both phones has
/// no worker to be confined to (08 §10). `kind` is `text`, `uri`, `mime:…`
/// or `raw`, and `payload` is what that kind means — UTF-8 for the first
/// three, lower-case hex for the last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NfcRecord {
    /// What `payload` is.
    pub kind: String,
    /// The record, as `kind` says to read it.
    pub payload: String,
}

/// Where the machine is, as the platform reported it.
///
/// Handed in by the window — the driver has no radio, no GPS and, in a
/// worker, no way to reach either. What it does own is the rounding: a fix
/// is coarsened on the way out (see [`COARSE_STEPS_PER_DEGREE`]) and the server is
/// never told more than that.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fix {
    /// Degrees north, WGS 84.
    pub latitude: f64,
    /// Degrees east, WGS 84.
    pub longitude: f64,
    /// The radius the platform claims, in metres.
    pub accuracy_m: f64,
}

impl Fix {
    /// This fix as a server may hear it: rounded, and honest about how
    /// rounded.
    fn coarse(self) -> [f64; 3] {
        let round = |v: f64| (v * COARSE_STEPS_PER_DEGREE).round() / COARSE_STEPS_PER_DEGREE;
        [round(self.latitude), round(self.longitude), self.accuracy_m.max(COARSE_ACCURACY_M)]
    }
}

/// Which dialog a [`FileAsk`] wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileWant {
    /// The platform's open dialog.
    Open {
        /// Extensions to offer, comma separated and without dots;
        /// empty for every file.
        accept: String,
        /// Whether more than one file may be chosen.
        multiple: bool,
        /// The ceiling one file may not pass, in bytes.
        max: u64,
        /// Where the bytes come from.
        source: PickSource,
    },
    /// The platform's save dialog.
    Save {
        /// The name to suggest.
        name: String,
    },
}

/// Bytes the server owes a save, for the window to put on disk.
///
/// The driver decodes them, as it decodes everything; it does not write
/// them. The window knows the path, because the person chose it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileWrite {
    /// The [`FileAsk::token`] of the save these bytes belong to.
    pub token: u32,
    /// Whether more follow, this is the last, or the transfer failed —
    /// in which case `bytes` is the reason and the partial file goes.
    pub flag: Chunked,
    /// The bytes to append.
    pub bytes: Vec<u8>,
}

/// An upload in flight: what the driver must know to frame its chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Upload {
    /// The node whose `pick` this answers.
    node: u32,
    /// The next chunk index to frame.
    seq: u32,
    /// Bytes framed so far.
    sent: u64,
    /// The ceiling the node asked for.
    max: u64,
}

/// A save in flight, keyed by the node the person answered.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Save {
    /// The ask the window still knows the path for.
    token: u32,
    /// The next chunk index expected: a gap ends the transfer.
    seq: u32,
    /// Bytes handed to the window so far.
    written: u64,
}

/// What the window feeds the driver.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// Pointer moved to logical `(x, y)`.
    PointerMove(f32, f32),
    /// The pointer left the window. Without this the node it was over
    /// never hears `pointer_leave`, and a local handler that lit it on
    /// enter leaves it lit — a hover that outlives the pointer.
    PointerOut,
    /// A button went down: `0` primary, `1` secondary, `2` middle.
    PointerDown(u8),
    /// A button came up.
    PointerUp(u8),
    /// Trackpad or a wheel already reported in pixels: applied at once.
    Wheel(f32, f32),
    /// Wheel notches, in lines: the driver turns each into a short eased
    /// scroll so a notched wheel reads as smoothly as a trackpad.
    WheelStep(f32, f32),
    /// A finger landed at logical `(x, y)`. `id` names the contact; only
    /// the first one on the glass is followed (spec 06 §5).
    TouchDown(u64, f32, f32),
    /// That finger moved to logical `(x, y)`.
    TouchMove(u64, f32, f32),
    /// That finger left the glass at logical `(x, y)`.
    TouchUp(u64, f32, f32),
    /// The window took the gesture away: a system edge swipe, a call
    /// arriving, the app going to the background. Whatever the finger
    /// pressed hears `pointer_up`, and no `click` follows it.
    TouchCancel(u64),
    /// Committed text.
    Text(String),
    /// An input method's composition in progress: shown in the focused
    /// field, never reported. An empty string ends the composition.
    ImePreedit(String),
    /// An input method committed `text`: the composition ends and the text
    /// is inserted as if typed.
    ImeCommit(String),
    /// The person pasted `text` into the focused field (the window read the
    /// clipboard on their `Ctrl+V`): inserted at the caret, replacing the
    /// selection, reported as one `text_input`.
    Paste(String),
    /// A named key, with modifiers, pressed or released.
    Key {
        /// W3C `KeyboardEvent.key` name.
        key: String,
        /// `1` shift, `2` control, `4` alt, `8` super.
        modifiers: u32,
        /// `true` on press.
        down: bool,
    },
    /// The person asked to go back (06 §1.3).
    ///
    /// One input for four gestures — a system back button, the mouse's
    /// fourth button, `Alt+Left`, and a swipe from the leading edge — because
    /// §5's rule that a server cannot tell a finger from a mouse holds just
    /// as well here, and 00 refuses the fingerprinting surface that telling
    /// them apart would be.
    Back,
    /// What the person's MIDI instruments sent (06 §1.4), as the window read
    /// it: each message as `[age_ms, status, data1, data2]`, the age being
    /// how long before this input it arrived. The window filters and caps;
    /// the driver stamps each with the clock of the node that hears it.
    Midi(Vec<[u32; 4]>),
    /// The window is now `w × h` logical px at `scale` device px per logical.
    ///
    /// `scale` is what the *page* is drawn at, which is the display's own
    /// density times whatever zoom the window applies: a driver has no
    /// notion of zoom and does not need one, because everything it would
    /// change is already a function of this number.
    Resized(f32, f32, f32),
    /// The bottom `px` logical px of the window are underneath something
    /// the platform put there, and a soft keyboard is the only thing that
    /// ever is.
    ///
    /// The page is laid out into what is left, exactly as though the window
    /// had got shorter — which is what Android does for itself when
    /// `adjustResize` is allowed to work, and what iOS never does. Scrolling
    /// alone cannot answer this: a field at the end of a page is at the end
    /// of its scroller's travel too, and no amount of scrolling lifts it out
    /// from under a keyboard. Shortening the page is what gives the scroller
    /// the room to.
    ///
    /// A platform whose window really does get shorter sends nothing: the
    /// `Resized` it already sends says all of it, and the bottom of a window
    /// that shrank is not covered by anything.
    Covered(f32),
    /// The viewer changed palette.
    Mode(ThemeMode),
    /// The window lost focus.
    Unfocused,
    /// The window has the input again.
    ///
    /// Its twin has been here since the beginning; this one arrived with
    /// `location`, which is the first thing the client does that must stop
    /// when the window is not in front and start again when it is.
    Refocused,
}

/// Why the driver wants the session closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Close {
    /// The server sent an `Error` frame.
    ServerError(u32, String),
    /// The server's protocol version is unusable.
    Version(u32),
    /// A frame arrived that the protocol does not allow in this direction.
    Protocol(&'static str),
    /// The transport handed over something that was not a frame, or went
    /// away; the window's reason.
    Transport(String),
}

impl std::fmt::Display for Close {
    /// The sentence a person reads when the window stops talking to its
    /// application (01 §4), not a debug print.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ServerError(code, message) => write!(f, "{message} (error {code})"),
            Self::Version(v) => write!(f, "the server speaks protocol version {v}, which this client does not"),
            Self::Protocol(why) => write!(f, "the connection broke the protocol: {why}"),
            Self::Transport(why) => write!(f, "{why}"),
        }
    }
}

/// 03 §1.4, protocol 10: one score's edits since it last reported them.
#[derive(Debug)]
#[allow(dead_code)]
struct ScoreEdits {
    /// Each item touched, and its heads as they were at the last report.
    base: std::collections::BTreeMap<usize, Vec<(i64, i64)>>,
    /// The source as the client last wrote it: what a server's `src` is
    /// compared with to tell that it has replaced it.
    src: String,
}

/// A hold on a score's selected note (03 §1.4): what was pressed, and where
/// the hand has gone since the last frame.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct ScoreDrag {
    /// The score.
    node: NodeIx,
    /// Where the hand is, until the frame applies it.
    at: Option<(f32, f32)>,
    /// Where the hand pressed, px down the window. The drag is measured
    /// from here and from nothing the music does after: a staff found anew
    /// each frame was the nearest to the hand, which in a full score is
    /// another staff a few lines down, and the note jumped there.
    y: f32,
    /// Half a staff space, px, as the music was drawn when pressed.
    half: f32,
    /// The note as it was when pressed.
    #[cfg(feature = "score")]
    item: eui_score::edit::Item,
    /// Its head nearest the line pressed: the one that moves.
    head: usize,
}

/// Notes a score played on an `audio` node in place of the server's.
#[derive(Debug)]
#[allow(dead_code)]
struct LocalNotes {
    /// The MIDI commands (03 §7 `notes`).
    list: Vec<Value>,
    /// The `notes_seq` they play under.
    seq: i64,
    /// The server's `notes_seq` when they were played: once it moves, the
    /// server has played something of its own and these are done.
    server_seq: Option<i64>,
}

/// How long a score's edits stand still before they are reported, when it
/// does not say (03 §1.4 `edit_after`).
#[cfg(feature = "score")]
const EDIT_AFTER: Duration = Duration::from_millis(2000);

#[derive(Debug, Default)]
struct Pointer {
    x: f32,
    y: f32,
    over: Option<NodeIx>,
    /// Which node `over` is an index *to*, by the identity that outlives a
    /// batch: 01 §2.7's owner and the server's id.
    ///
    /// A `NodeIx` is an address in an arena that recycles. `Session::replace`
    /// releases the old subtree before it grafts the new one, and the free
    /// list is popped in whatever order the graft asks, so after a batch the
    /// index the last hover settled on names a released slot — or, worse, a
    /// live node the pointer was never on. Held by identity, the hover can be
    /// pointed at wherever the node went instead of being guessed at.
    over_id: Option<(u16, u32)>,
    pressed_on: Option<NodeIx>,
    /// A scrollbar thumb being dragged: the scroller and where in the thumb
    /// the pointer took hold.
    dragging_thumb: Option<(NodeIx, f32)>,
    /// The pointer moved while a frame was owed; hover is settled at paint.
    hover_pending: bool,
    /// The scroller whose scrollbar strip the pointer rests on.
    over_scrollbar: Option<NodeIx>,
    /// Spec 06 §2: at most one `pointer_move` per frame per node. A slider
    /// drag stores the latest and flushes it at paint, so the server is not
    /// asked to re-render the page a hundred times a second.
    coalesced_move: Option<(NodeIx, Value)>,
    /// Spec 06 §1.5: the latest move over a pressed `score`, sent as one
    /// `score_pick` a frame like `pointer_move` above.
    score_move: Option<(NodeIx, f32, f32)>,
    /// 03 §1.4, protocol 10: a press on the selected note of a score the
    /// client edits. The gesture is the client's: nothing about it is
    /// reported.
    score_drag: Option<ScoreDrag>,
    /// When the last drag move was sent, while the server has not answered
    /// it. One move is in flight at a time: a drag that outruns the server
    /// otherwise builds a queue, and the queue is what a hand feels when
    /// it stops and the thing it was dragging goes on moving.
    move_in_flight: Option<Instant>,
    /// Last click on a plain `text` node, for double-click word selection (03 §3.6).
    last_text_click: Option<(NodeIx, Instant)>,
    /// Whether `x`/`y` mean anything: a pointer that has left the window has
    /// no position, and a panel that follows it must not be placed at one.
    inside: bool,
    /// The drag this press became, if it became one (06 §6).
    drag: Option<Drag>,
    /// The scroller a drag is currently running along the edge of, and when it
    /// was last stepped. 06 §6.4: the offset moves every frame and the
    /// `scroll` event goes once, when the movement stops.
    autoscroll: Option<(NodeIx, Instant)>,
    /// 06 §2: the handler the last `click` resolved to, and when. A second
    /// click on the same one inside [`DOUBLE_CLICK`] is a `double_click`.
    ///
    /// The **handler's** node and not the hit node, for the same reason a
    /// click is: two clicks that land on different words of one button are
    /// two clicks on that button, and a person who hit the label the first
    /// time and the icon the second has double-clicked the control.
    last_click: Option<(NodeIx, Instant)>,
}

/// How long a contact must be held still before it becomes a grab, per
/// 06 §5.1. Both phones use half a second for their own long press and a
/// person's expectation is theirs, not ours.
const TOUCH_HOLD_MS: u64 = 500;

/// How long after a click a second one on the same handler is a
/// `double_click` (06 §2).
///
/// Half a second, the same number and for the same reason as the long press
/// above: it is a property of hands. It is deliberately not a style key or a
/// prop — an application that could shorten it would be building a control
/// nobody can hit, and one that could lengthen it would make a pause between
/// two deliberate clicks mean something the person did not intend.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// How many pairs 03 §5.3 will resolve in one change.
///
/// The section requires a bound and does not name one, for the same reason
/// it does not name a duration: what matters is that a tree cannot make a
/// client do unbounded work by wearing one style. 10 §"Going somewhere"
/// names eight, and eight is what this is — it was sixteen, which the
/// painter could not have delivered: a quad's transform slot is four bits
/// (`eui_render::MAX_XFORMS` is 15) and the arriving and departing pages
/// take one each, so a seventeenth pair had nowhere to go even before the
/// count reached it. Eight is more shared elements than any change a person
/// can follow, and a ninth is painted where the layout put it rather than
/// refused.
const MAX_PAIRS: u32 = 8;

/// How many keys' boxes are kept before the map is swept of keys nothing
/// wears any more. A window left open for a day would otherwise hold a
/// rectangle for every key it had ever seen.
const MAX_PAIRED_KEYS: usize = 256;

/// How close to a scroller's edge a drag has to be held before the view
/// starts moving, in logical pixels — or a fifth of the viewport, whichever is
/// less. The fraction is what stops a short list scrolling from its middle
/// (06 §6.4).
const AUTOSCROLL_BAND: f32 = 48.0;

/// How fast it moves at the very edge, in logical pixels a second, ramping
/// from nothing at the band's inner edge.
const AUTOSCROLL_MAX: f32 = 900.0;

/// What a key means on the way to the focused node, per 03 §3.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Nobody on the path is listening for this key — or one is, and named
    /// the keys it wants, and this is not among them. It is not sent.
    Ignored,
    /// A keyed node hears it, and the client's own meaning stands as well.
    Reported,
    /// A keyed node hears it, and the client's own meaning is withheld.
    Claimed,
}

/// A drag in flight (06 §6). The client owns the whole of the hand and tells
/// the server only what changed: one `drag_start`, a `drag_over` per boundary
/// crossed, one `drop`.
///
/// The source is held by **key atom**, not by `NodeIx` or id, and that is the
/// correctness core. A move between containers is a removal and an insertion
/// (02 §5), so the node is destroyed and rebuilt under the hand and its id
/// changes; the key is the only thing that survives, and `by_key` re-resolves
/// it for free. 03 §3.4 requires a draggable node to carry one.
#[derive(Debug, Clone, Copy)]
struct Drag {
    /// The key atom of the node in the hand.
    source: u32,
    /// Where the press landed, for the slop.
    from: (f32, f32),
    /// Whether the slop has been crossed, or a handle or a hold took it
    /// straight there. Before this nothing has been emitted and the gesture
    /// is still a click if it ends here.
    grabbed: bool,
    /// The target and slot last reported, so a drag that crosses no boundary
    /// says nothing (06 §2).
    sent: Option<(u32, i64)>,
}

/// How far a finger may wander from where it landed and still be a press
/// rather than a scroll, in logical pixels. Below this a tap that wobbles
/// still clicks what it landed on; above it, the finger is carrying the
/// view and the press it began with is taken back.
/// The gap [`Driver::reveal`] leaves between what it reveals and the edge it
/// reveals it from. A field flush against the top of a soft keyboard reads
/// as half covered even when every pixel of it is there.
const REVEAL_MARGIN: f32 = 8.0;

const TOUCH_SLOP: f32 = 8.0;

/// How far in from the leading edge a contact may land and still belong to
/// the navigator rather than to what is under it, in logical px (06 §5).
///
/// Twenty, which is the width of the bezel a thumb finds without being
/// aimed, and narrow enough that what it takes from the application is a
/// strip nobody puts a control against. Wider would take sliders; narrower
/// would have to be looked at to be hit, and a gesture you have to look at
/// is a button with extra steps.
const TOUCH_EDGE: f32 = 20.0;

/// How fast a back-swipe has to be still moving when the finger leaves the
/// glass for the page to go anyway, in logical px per millisecond.
///
/// The same shape as a fling (06 §5 step 6): a stroke that was still going
/// carries on, and one that was placed and held does not. Half a pixel a
/// millisecond is a deliberate flick and not a hand coming to rest.
const POP_FLING: f32 = 0.5;

/// The time constant of a fling, in milliseconds. A finger that leaves the
/// glass at `v` logical px/ms carries the view `v * TOUCH_FLING_TAU_MS`
/// further, settling over three times that — the shape an exponential
/// decay would draw, flattened into the eased glide the scroller already
/// knows how to run (04 §7).
const TOUCH_FLING_TAU_MS: f32 = 110.0;

/// A finger that has been still for this long before it lifts is not
/// flinging, whatever the last samples said: it was placed, moved, and
/// held. Without this a stroke that ends in a pause throws the view.
const TOUCH_STILL_MS: u128 = 80;

/// The fastest fling honoured, in logical px/ms. A finger flicked off the
/// edge of the glass can report an enormous last sample; the view should
/// travel a long way, not an unbounded one.
const TOUCH_MAX_SPEED: f32 = 6.0;

/// What the finger turned out to be doing (spec 06 §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TouchPhase {
    /// Nothing on the glass.
    #[default]
    Off,
    /// Down, and not yet either a press or a scroll: the node under it did
    /// not ask for moves, and it has not wandered past the slop.
    Undecided,
    /// The node under it took the moves — a slider, a split bar, a
    /// scrollbar thumb — so every move is the pointer's and none of it
    /// scrolls.
    Dragging,
    /// It went past the slop without being taken: the finger carries the
    /// view, and the press it began with has been given back.
    Scrolling,
    /// It landed on the leading edge of a page that can be gone back from,
    /// and went inwards: the finger is carrying that page off, and the back
    /// is reported when it lets go past halfway (06 §5).
    Popping,
}

/// One finger, followed from the glass to the pointer (spec 06 §5).
///
/// The client reports contacts; the protocol has only a pointer. The
/// translation cannot be done by the window, because whether a stroke is a
/// press or a scroll depends on whether the node under it asked to hear
/// moves — which only the driver knows. So it is done here, on the near
/// side of the tree.
#[derive(Debug, Default)]
struct Touch {
    /// The contact being followed. Later fingers are ignored while it
    /// lasts: version 1 has no gesture that wants two.
    id: Option<u64>,
    /// Where it landed, in logical px — the slop is measured from here.
    from: (f32, f32),
    /// Where it last was, and when. The two a fling's speed comes from.
    last: (f32, f32),
    at: Option<Instant>,
    /// Logical px per millisecond, smoothed towards the newest sample.
    speed: (f32, f32),
    phase: TouchPhase,
    /// When an undecided contact becomes a held one (06 §5.1). Cleared the
    /// moment it wanders or lifts, because neither of those is a hold.
    hold: Option<Instant>,
    /// It landed inside the leading-edge strip of a page that can be gone
    /// back from, so a stroke inwards is a back rather than whatever is
    /// under it (06 §5).
    edge: bool,
}

impl Touch {
    /// Fold one sample into the smoothed speed. A stroke's fling is the
    /// last few milliseconds of it, not its average, so the newest sample
    /// carries most of the weight; a pause resets it to nothing.
    fn sample(&mut self, x: f32, y: f32, now: Instant) {
        if let Some(at) = self.at {
            let ms = now.saturating_duration_since(at).as_millis();
            if ms >= TOUCH_STILL_MS {
                self.speed = (0.0, 0.0);
            } else if ms > 0 {
                let dt = ms as f32;
                let v = ((x - self.last.0) / dt, (y - self.last.1) / dt);
                self.speed = (self.speed.0 * 0.3 + v.0 * 0.7, self.speed.1 * 0.3 + v.1 * 0.7);
            }
        }
        self.last = (x, y);
        self.at = Some(now);
    }

    /// How far the finger is from where it landed.
    fn wandered(&self, x: f32, y: f32) -> f32 {
        let (dx, dy) = (x - self.from.0, y - self.from.1);
        (dx * dx + dy * dy).sqrt()
    }

    /// Forget the contact; the next `TouchDown` starts over.
    fn end(&mut self) {
        *self = Self::default();
    }
}

/// Which way a track's line runs (03 §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackAxis {
    X,
    Y,
}

/// A node declaring `track`, with what its line measures.
#[derive(Debug, Clone, Copy)]
struct Track {
    node: NodeIx,
    axis: TrackAxis,
    min: i64,
    max: i64,
    step: i64,
}

impl Track {
    /// The nearest whole `step` from `min`, inside the ends. The one place
    /// a value is quantised, so the pointer, the keyboard and the server's
    /// own number all land on the same set.
    fn snap(&self, v: i64) -> i64 {
        let (lo, hi) = (self.min.min(self.max), self.min.max(self.max));
        let v = v.clamp(lo, hi);
        let step = self.step.max(1);
        let k = (v - self.min).saturating_add(step / 2).div_euclid(step);
        (self.min + k.saturating_mul(step)).clamp(lo, hi)
    }
}

/// Where a track's handles are. `hi` is `None` for a one-thumb track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrackValue {
    lo: i64,
    hi: Option<i64>,
}

/// The pieces of a track the client places.
#[derive(Debug, Default, Clone)]
struct TrackParts {
    groove: Option<NodeIx>,
    fill: Option<NodeIx>,
    thumbs: Vec<NodeIx>,
}

/// The travel a track's handles have, measured this frame.
#[derive(Debug, Clone, Copy)]
struct TrackGeom {
    /// The track's leading edge along the axis.
    start: f32,
    /// Its whole extent along the axis.
    extent: f32,
    /// Where the centres begin: half a thumb in from `start`.
    origin: f32,
    /// How far they travel: the extent less one thumb.
    span: f32,
    /// A thumb's size along the axis.
    thick: f32,
    /// The middle of the line across the axis.
    cross_mid: f32,
}

/// Which handle of a range a gesture took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handle {
    Lo,
    Hi,
}

/// The track the client is driving -- under the hand, or under the arrows.
///
/// 06 §6's argument, for a value rather than a position: the client owns
/// the gesture and the server is told the number it landed on.
#[derive(Debug, Clone)]
struct TrackDrag {
    track: Track,
    /// Chosen by the press and kept for the gesture: a handle that changed
    /// identity mid-drag would be a different thing under a finger that
    /// never left it.
    handle: Handle,
    /// Where in the thumb the pointer took hold, so nothing jumps to centre
    /// itself under the hand.
    grab: f32,
    /// What the client is drawing.
    value: TrackValue,
    /// 06 §2's "the last it sent" -- this track's `Edit::seed`.
    ///
    /// What was *sent*, never what the server last said. Re-seeding this
    /// from an answering batch is a livelock: a server that clamps 80 to 75
    /// would be told 80 again by a hand still at 80, once per round trip,
    /// for as long as the hand stayed there.
    sent: Option<TrackValue>,
    /// A hand is on it. False for a keyboard-only change, and what decides
    /// whether an answering batch may move the value (07 §6).
    holding: bool,
}

/// A field's local edit: the value the server last saw (`seed`), the value
/// typed since, and the caret and selection anchor as byte offsets into it.
/// `change` fires only when seed and value differ.
#[derive(Debug, Clone)]
struct Edit {
    seed: String,
    value: String,
    caret: usize,
    anchor: usize,
    /// Logical px the field's text is scrolled left to keep the caret in view.
    scroll_x: f32,
    /// When the value last moved away from `seed`. `None` means the field
    /// agrees with the server and owes it nothing (06 §2).
    ///
    /// Armed on *disagreement* rather than on "a key arrived", which is what
    /// makes "never report a value that has not moved" true by construction:
    /// type a character and take it back, and the deadline disarms itself.
    typed_at: Option<Instant>,
}

impl Edit {
    fn selection(&self) -> std::ops::Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    /// Replace the selection (or insert at the caret) with `text`.
    fn insert(&mut self, text: &str) {
        let r = self.selection();
        self.value.replace_range(r.clone(), text);
        self.caret = r.start.saturating_add(text.len());
        self.anchor = self.caret;
    }

    /// Delete the selection, or one char before (`forward == false`) or
    /// after the caret.
    fn delete(&mut self, forward: bool) {
        let r = self.selection();
        let r = if !r.is_empty() {
            r
        } else if forward {
            self.caret..next_char(&self.value, self.caret)
        } else {
            prev_char(&self.value, self.caret)..self.caret
        };
        self.value.replace_range(r.clone(), "");
        self.caret = r.start;
        self.anchor = self.caret;
    }

    fn place(&mut self, at: usize, extend: bool) {
        self.caret = at.min(self.value.len());
        if !extend {
            self.anchor = self.caret;
        }
    }
}

/// A page that has left the tree and is still being drawn (03 §5).
///
/// The quads it painted, not the nodes it was made of. Nothing here can be
/// laid out, hit-tested, focused, woken, played or read out, because there is
/// nothing here to do any of that to — "a departing page is inert" is a fact
/// about the representation rather than a rule anything has to enforce. The
/// memory is what was on screen, so a ten-thousand-row table costs its forty
/// visible rows.
#[derive(Debug, Clone)]
struct Departing {
    /// What it painted, exactly as it painted it.
    quads: Vec<eui_render::Quad>,
    /// The clip rectangle those quads were drawn under.
    clip: [u32; 4],
    /// Where it is going, and when.
    go: Move,
    /// Over the page arriving, or under it. A pop uncovers what was beneath,
    /// so the page leaving is on top; a push covers it, so it is not.
    over: bool,
    /// The atlas generation its glyph uvs were taken from. An atlas that
    /// grows or is cleared forgets every glyph in it and hands the same
    /// coordinates to different pixels, so a page frozen before that has to
    /// be let go rather than drawn wrong.
    atlas: u32,
    /// The framebuffer it was painted for. A window resized mid-transition
    /// has nowhere sensible to put a picture of the old one.
    size: (u32, u32),
}

/// Do two rectangles share any area at all?
///
/// Zero-area counts as touching rather than missing: a node laid out with no
/// height yet — a list whose rows have not arrived, a box sized by content
/// that has none — is on the page and about to have a size, and treating it
/// as off-screen would defer an island for ever.
fn overlaps(a: Rect, b: Rect) -> bool {
    a.x <= b.x + b.w && a.x + a.w >= b.x && a.y <= b.y + b.h && a.y + a.h >= b.y
}

/// An island's session, as the driver holds it (01 §2.7).
#[derive(Debug, Clone)]
struct Island {
    /// The page node carrying the prop. The boundary 01 §2.7 draws: that
    /// node belongs to the page, everything below it to the island.
    at: NodeIx,
    /// Its index in the session's tables, which its batches apply under.
    owner: u16,
    /// The path it was opened for, whole. Two islands naming one path share
    /// a session; two naming one component with different queries do not,
    /// because the query is what tells the application which it is
    /// rendering — so the key is the path and not the component.
    path: String,
    /// Its socket is still talking. `false` once it ended: 01 §2.7 has the
    /// page keep what it last showed, so the entry — and the session's
    /// slot and tables that content is drawn with — stays until the host
    /// goes or stops asking, and the host is not offered for a redial
    /// meanwhile.
    live: bool,
}

/// One subtree on the move (03 §5), as the driver keeps it: where it starts,
/// where it ends, and either a clock or the hand.
///
/// `from` and `to` are `dx`, `dy` in logical px, a uniform scale and an
/// opacity — the four the vertex stage interpolates. Absolute times, like
/// every other animation here: there is no delta, so a frame that is skipped
/// costs nothing and a frame that is repeated is still right.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Move {
    from: [f32; 4],
    to: [f32; 4],
    start: crate::time::Instant,
    duration: Duration,
    /// `0` standard, `1` decelerate (arriving), `3` accelerate (leaving).
    curve: u32,
    /// Set while a gesture is driving it: the fraction the hand is holding
    /// it at, and the clock is not read at all (06 §5).
    held: Option<f32>,
}

impl Move {
    fn done(&self, now: crate::time::Instant) -> bool {
        self.held.is_none() && now.saturating_duration_since(self.start) >= self.duration
    }

    fn to_paint(self, now: crate::time::Instant) -> eui_render::Mover {
        eui_render::Mover { from: self.from, to: self.to, t0: -now.saturating_duration_since(self.start).as_secs_f32(), dur: self.duration.as_secs_f32(), curve: self.curve, held: self.held }
    }
}

/// One running transition: the colours it left, the colours it reaches,
/// and when.
#[derive(Debug, Clone, Copy)]
struct Anim {
    from: Colors,
    to: Colors,
    start: Instant,
    duration: Duration,
    /// A style change eases along the theme's own curve; something
    /// arriving decelerates instead, so it reads as having come from
    /// somewhere rather than having been switched on (03 §5).
    curve: eui_theme::Curve,
}

impl Anim {
    fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.duration
    }

    /// Whether the vertex stage can run this one from the list's clock.
    /// Colours and opacity it can; a blur it cannot, because the backdrop
    /// pass sizes its textures from the radius, so a transition that moves
    /// the blur is painted here frame by frame, as every one once was.
    fn gpu(&self) -> bool {
        self.from.blur == self.to.blur
    }

    /// What the painter is told: both ends, the clock relative to this
    /// paint, and where it stands now for what has to be baked.
    fn to_gpu(self, now: Instant) -> GpuAnim {
        GpuAnim {
            from: self.from,
            to: self.to,
            at: self.at(now),
            t0: -now.saturating_duration_since(self.start).as_secs_f32(),
            dur: self.duration.as_secs_f32(),
            decelerate: self.curve == eui_theme::Curve::DECELERATE,
            baked: !self.gpu(),
        }
    }

    /// The colours at `now`, eased; exactly `to` once the time is up.
    fn at(&self, now: Instant) -> Colors {
        if self.done(now) {
            return self.to;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32().max(1e-3);
        let k = self.curve.at(t);
        Colors {
            bg: mix(self.from.bg, self.to.bg, k),
            fg: mix(self.from.fg, self.to.fg, k),
            border: mix(self.from.border, self.to.border, k),
            opacity: self.from.opacity + (self.to.opacity - self.from.opacity) * k,
            blur: self.from.blur + (self.to.blur - self.from.blur) * k,
        }
    }
}

/// The last list painted, and for how long it may be drawn again.
#[derive(Debug, Clone)]
struct Cached {
    list: Arc<DrawList>,
    /// When it was painted: the list's own clock starts here, and the
    /// window measures its age from it.
    painted_at: Instant,
    /// The last moment the list is right — the end of the last animation
    /// in it, or the next timer — `None` while nothing is owed at all.
    until: Option<Instant>,
    /// How often the window should draw it meanwhile: a transition's
    /// sixty a second, a spin's thirty, or nothing at rest.
    cadence: Option<Duration>,
}

/// A serial for each paint, so a list can say which paint it came from and
/// the renderer can tell the same list from a new one that looks alike.
/// Process-wide, seeded from the clock: a worker and the window that draws
/// its chrome each number their own lists, and neither must collide with
/// the other in a buffer that only remembers a number.
fn next_serial() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SERIAL: std::sync::OnceLock<AtomicU64> = std::sync::OnceLock::new();
    let counter = SERIAL.get_or_init(|| {
        let nanos = crate::time::SystemTime::now().duration_since(crate::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        AtomicU64::new(u64::try_from(nanos & 0xFFFF_FFFF).unwrap_or(0) << 32)
    });
    counter.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

/// `EUI_TRACE=1`: a line on stderr for the events a screen shows and a
/// test cannot — focus, caret placement, scrolls.
pub fn trace(line: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var("EUI_TRACE").as_deref() == Ok("1")) {
        let t = START.get_or_init(Instant::now).elapsed().as_secs_f64();
        eprintln!("eui {t:9.3}: {}", line());
    }
}

/// Notifications held for a window that has not looked yet (02 §5.2).
///
/// Four per batch is the protocol's ceiling; this is the one that matters
/// when a window is slow to pump and batches keep arriving. Past it the
/// oldest goes, because a person coming back to their machine wants the
/// last thing that happened and not the first.
pub(crate) const MAX_PENDING_NOTES: usize = 16;

/// How many times a failed asset fetch is tried again before it is final.
///
/// Two. A broken asset fails the same way each time and settles quickly;
/// a connection that lost a race against sixteen siblings gets another go.
const ASSET_TRIES: u8 = 2;

/// Spec 10, *Sound*: decoded samples one session holds at once, every
/// sound together — two of the longest sounds there may be.
///
/// A sound is held only while a node names it (03 §7), so this is the
/// ceiling on what the nodes of one tree can ask for at once, not on what
/// a session asks for over its life. A sound that would take the total
/// past it is refused the way a sound past its own ceiling is.
pub const MAX_SOUND_BYTES: usize = 256 * 1024 * 1024;

/// Spec 10, *Moving pictures*: decoded frames one session holds at once,
/// every picture together — two of the largest pictures there may be.
/// Held only while a `video` node names the picture, like a sound.
pub const MAX_MOVIE_BYTES: usize = 192 * 1024 * 1024;

/// How long a scroll must have been still before a windowed list asks
/// for the rows now in view (04 §7.1).
/// How often a `spin` alone asks for a frame: 30 a second. A transition
/// runs at 60, but a spinner is a mark at rest, and the machine it is on
/// should be too (10 §1).
const SPIN_FRAME: Duration = Duration::from_millis(33);
/// Half the caret's blink, in seconds: up for this long, down for this
/// long. The number every desktop uses, and the one the caret is up for
/// after each keystroke.
const CARET_BLINK: f32 = 0.53;
/// How long the caret goes on blinking with nothing happening, before it
/// settles and stays up.
///
/// A blink is a wake-up twice a second, and 10 §1's idle budget is zero of
/// them; a caret that blinked for as long as a field was focused would turn
/// every window left open on a form into a process that never sleeps. So it
/// blinks while somebody is plainly there and stops when they are not,
/// which is GTK's `gtk-cursor-blink-time` and its default to the second.
/// A caret left up is the honest resting state: it still says where typing
/// would land.
const CARET_BLINK_FOR: f32 = 10.0;
/// How long a scrollbar stays up once the scrolling stops, and how long it
/// then takes to go. A bar reports a movement, so there is nothing for one
/// to say about a page that is sitting still — and a strip of furniture
/// down the right of every scroller is a strip of furniture in every
/// screenshot of every page. Overlay bars, on Safari's timings.
const BAR_HOLD: Duration = Duration::from_millis(800);
const BAR_FADE: Duration = Duration::from_millis(400);
const WINDOW_SETTLE: Duration = Duration::from_millis(120);
/// How long a field must be quiet before it tells the server what is in it
/// (06 §2). Long enough that a word typed at speed is one event and not
/// eight; short enough that someone who stops to look at the screen has
/// already been answered.
const CHANGE_IDLE: Duration = Duration::from_millis(300);
/// How long a drag waits for the server to answer its last move before
/// sending another. A server that answers paces the drag itself, so this
/// is only for one that says nothing at all -- two frames, which is slow
/// enough not to build a queue and quick enough that a hand cannot feel
/// the wait.
const DRAG_ANSWER_WAIT: Duration = Duration::from_millis(32);
/// While a scroll is still moving, how often it may ask for rows it has
/// outrun: often enough that a drag sees rows rather than placeholders,
/// seldom enough that a drag is not a server render a frame.
const WINDOW_OUTRUN: Duration = Duration::from_millis(50);
/// How often a resize tells the server its size (01 §3): at once when nothing
/// has gone for this long, otherwise this long after the last one went -- a
/// period a later step does not push back. It used to be a wait for the resize to *stop*
/// (50 ms after the last step), so a view laid out from the width sat at its
/// old layout for the whole drag and jumped once the hand was still -- the
/// server render it waited for was 4-7 ms.
const VIEWPORT_EVERY: Duration = Duration::from_millis(32);
/// And not again until the server answered the last one, unless this has
/// passed: a view slower than [`VIEWPORT_EVERY`] would otherwise be handed a
/// queue of widths, each rendered after the window had left it.
const VIEWPORT_ANSWER_WAIT: Duration = Duration::from_millis(250);

/// Spec 06 §1.1: the fastest a node may ask to be woken. A clock is not a
/// render loop, and the budget of 10 §1 says a window at rest costs
/// nothing — so what asks for time says how much, and cannot ask for all
/// of it.
const MIN_WAKE_MS: u64 = 100;

/// How many nodes may be waking at once. Four clocks is a player, a
/// countdown and two things left over; a thousand is a server spinning
/// the client.
const MAX_WAKES: usize = 4;

/// The fastest a node may be told where the machine is.
///
/// A second, not the hundred milliseconds a clock gets. No positioning
/// hardware moves faster than this in any way that means anything, and the
/// cost of asking is a radio rather than a timer — which is battery on the
/// two platforms this exists for.
const MIN_LOCATE_MS: u64 = 1_000;

/// How many nodes may ask at once. One page wants one fix; four is the
/// same allowance a clock gets and is already generous.
const MAX_LOCATORS: usize = 2;

/// How coarse a coarse location is, as steps of a degree.
///
/// `01 §2.1` grants the power to read a **coarse** location and there is no
/// second capability for a fine one, so the client rounds before anything
/// leaves it: a thousandth of a degree is about 110 m at the equator and
/// less everywhere else. The rounding happens here rather than at the
/// platform because this is the side a server cannot argue with.
///
/// Multiply, round, divide — in that order. Dividing by `0.001` and
/// multiplying back puts the error straight back into the answer: it turns
/// 48.8583721 into 48.858000000000004, which is not three decimal places
/// and is a different number from the one anyone would write down.
const COARSE_STEPS_PER_DEGREE: f64 = 1_000.0;

/// The floor put under a reported accuracy, in metres. A fix rounded to
/// [`COARSE_DEGREES`] is not better than this, whatever the receiver said,
/// and telling a server otherwise would be a lie the client authored.
const COARSE_ACCURACY_M: f64 = 100.0;

/// A scroll offset easing from `from` to `to`, per wheel notch (03 §5's
/// `motion.base`); a notch arriving mid-way retargets from where the view is.
#[derive(Debug, Clone, Copy)]
struct ScrollAnim {
    /// Ease in and out (a key press: the view departs as gently as it
    /// arrives) rather than out only (a wheel notch, already in motion).
    smooth: bool,
    node: NodeIx,
    from: (f32, f32),
    to: (f32, f32),
    start: Instant,
    duration: Duration,
    /// The vertex stage carries it (04 §7): the layout is done once, at
    /// the landing offset, and the frames between are the same list.
    /// False for a glide too long for a virtualised list to hold both
    /// ends of, which moves the offset frame by frame as every glide
    /// once did.
    gpu: bool,
    /// The landing offset is in the tree and the layout knows the glide.
    armed: bool,
}

impl ScrollAnim {
    fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.duration
    }

    fn at(&self, now: Instant) -> (f32, f32) {
        if self.done(now) {
            return self.to;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32().max(1e-3);
        let k = if self.smooth { eui_theme::scale::ease_in_out(t) } else { eui_theme::scale::ease(t) };
        (self.from.0 + (self.to.0 - self.from.0) * k, self.from.1 + (self.to.1 - self.from.1) * k)
    }
}

/// Blend two optional colours; an absent side fades through transparent.
fn mix(a: Option<[f32; 4]>, b: Option<[f32; 4]>, k: f32) -> Option<[f32; 4]> {
    match (a, b) {
        (None, None) => None,
        (Some(a), Some(b)) => Some([a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k, a[3] + (b[3] - a[3]) * k]),
        (None, Some(b)) => Some([b[0], b[1], b[2], b[3] * k]),
        (Some(a), None) => Some([a[0], a[1], a[2], a[3] * (1.0 - k)]),
    }
}

/// A scene's asset, checked in the worker and ready for the window.
///
/// The window uploads a mesh without reading it and compiles a module
/// without trusting it. Both halves of that are load-bearing: the bytes here
/// have passed the checks no driver performs, and the window still re-parses
/// what it is given rather than believing this enum.
#[derive(Debug, Clone, PartialEq)]
pub enum SceneAsset {
    /// Geometry whose every index is already known to be in range.
    Mesh(crate::mesh::Mesh),
    /// WGSL that has passed `eui-shader`'s verifier.
    Shader(String),
}

/// The driver.
pub struct Driver {
    session: Session,
    layout: Layout,
    theme: Theme,
    resolved: Resolved,
    viewer: Viewer,
    text: TextEngine,
    atlas: Atlas,
    images: ImageAtlas,
    assets: AssetStore,
    /// Pictures, sounds and moving pictures being decoded off this thread
    /// (see `decode.rs`), collected at the next tick or paint.
    decoder: crate::decode::Decoder,
    /// Scene assets checked and waiting for the window, which owns the GPU.
    scene_assets: Vec<(Hash, SceneAsset)>,
    size: Size,
    scale: f32,
    pointer: Pointer,
    /// The finger being followed, when the window reports contacts rather
    /// than a mouse (spec 06 §5).
    touch: Touch,
    focused: Option<NodeIx>,
    /// Where focus was when the window last lost the input, so that
    /// getting it back costs nothing. See `Input::Refocused`.
    refocus: Option<NodeIx>,
    /// Focus came from the keyboard or the server: draw the ring (spec 03 §3).
    focus_visible: bool,
    /// How much of the window's bottom edge a soft keyboard is over
    /// ([`Input::Covered`]). Zero everywhere a keyboard is a piece of
    /// hardware.
    ///
    /// `size` is the window less this, because that is the part a page may
    /// use; `window_h` is what the window actually is, kept so that a
    /// keyboard arriving and leaving can be taken off and put back without
    /// asking the window its size again.
    covered: f32,
    /// The window's own height, before [`Self::covered`] is taken off it.
    window_h: f32,
    /// Running transitions (spec 03 §5), the clock they run on, and when the
    /// next frame is due — the only reason the window ever wakes itself.
    anims: Vec<(NodeIx, Anim)>,
    /// Subtrees on the move (03 §5): a page arriving or leaving, and the
    /// shared elements flying between them. The counterpart to `anims`, for
    /// the half of a lifecycle that is geometry rather than colour.
    movers: Vec<(NodeIx, Move)>,
    /// The page that has left the tree and is still on screen (03 §5).
    ///
    /// Its painting and not its tree. One at a time: a second navigation
    /// finishes the first at once, which makes the memory a constant instead
    /// of a function of how fast someone taps — the same shape as one contact
    /// at a time and one drag at a time.
    departing: Option<Departing>,
    /// A wheel notch in flight: the offset it left, the one it reaches.
    scroll_anim: Option<ScrollAnim>,
    /// When the driver was made: `spin` phases count from here.
    epoch: Instant,
    /// Frames produced outside an input: see [`Driver::take_pending`].
    pending: Vec<Frame>,
    /// Sub-pixel wheel motion not yet applied: a trackpad reports fractions
    /// of a pixel per event, and truncating each one would swallow them all.
    wheel_rest: (f32, f32),
    now: Instant,
    next_due: Option<Instant>,
    edits: HashMap<u32, Edit>,
    /// The track the client is drawing for itself, if any. While it is set
    /// and held, a server batch does not move it (07 §6).
    track: Option<TrackDrag>,
    /// The composition an input method is building in the focused field.
    preedit: String,
    /// Text the person copied or cut, for the window to hand the clipboard.
    clipboard: Option<String>,
    /// An address the person asked to open, for the window to hand the
    /// platform. At most one per input: a click opens one page.
    opening: Option<String>,
    /// Lines the server asked to say to the person, for the window to hand
    /// the machine's notifier (02 §5.2).
    notes: Vec<Note>,
    /// Whether this session has already been told that it asked to notify
    /// somebody who said no. Once is a diagnosis; once per batch is a log
    /// an application can fill up from the other end of a socket.
    said_no_notify: bool,
    /// What the caret's blink is timed from: the moment it last moved.
    caret_since: Instant,
    /// Where it was then — node, selection and offset — so that a caret that
    /// has not moved keeps the clock it already had.
    caret_was: Option<(NodeIx, usize, usize, usize)>,
    /// When the blink next turns over, `None` with no field focused.
    caret_due: Option<Instant>,
    /// The focused field's caret, as a 1 px box, for the IME cursor area.
    /// The platform draws its own caret at this origin; passing the whole
    /// field put it on the left of a centred run.
    ime_spot: Option<eui_layout::Rect>,
    /// Verified chunks by id; verification happens once per chunk. Shared,
    /// because a run borrows its chunk while it mutates the driver, and a
    /// handler runs on every hover: cloning the chunk out of the map for
    /// each run copied its code and constants every time the pointer
    /// crossed a node.
    chunks: HashMap<u32, Option<Arc<eui_vm::Chunk>>>,
    /// Effects of local-then-server handlers awaiting the server's answer.
    provisional: Vec<Undo>,
    /// Where in `provisional` the running drag's own `drag_start` began, so
    /// the end of the gesture can take back exactly what the grab put up —
    /// the ghost of 06 §6.3 — and leave anyone else's alone. `None` when no
    /// drag is grabbed, and whenever a batch has already reverted the lot.
    drag_provisional: Option<usize>,
    granted: u32,
    /// The node a dragged file is currently over, by id — so that leaving
    /// it can be reported once, and entering another lights only the new
    /// one (spec 03 §3.2).
    drop_over: Option<u32>,
    welcomed: bool,
    /// The session the server named in `Welcome`, and what to offer it if
    /// the socket breaks (spec 01 §4.1).
    ///
    /// `None` after a one-shot render, whose `Welcome` names no session:
    /// there is nothing to resume, and offering the sixteen zero bytes it
    /// carries would be claiming a session nobody has.
    session_id: Option<[u8; 16]>,
    /// The BLAKE3 of the batches this tree was built from, when it arrived as
    /// a render over HTTPS rather than down a socket (01 §2.6).
    ///
    /// It is what a later `Hello` offers in place of a session, and it is
    /// cleared by the answer either way: taken, there is a session now;
    /// refused, the tree it named is gone.
    fetched: Option<[u8; 32]>,
    /// The last batch sequence applied, which is also the last acked.
    acked: u64,
    /// Dialogs the tree asked for that the window has not been handed yet.
    file_asks: Vec<FileAsk>,
    /// Dialogs opened and not yet answered, by token.
    asks: HashMap<u32, FileAsk>,
    /// Scans the tree asked for and the window has not started.
    nfc_asks: Vec<NfcAsk>,
    /// Scans in flight, by token, so an answer can be matched to the node
    /// that asked and an answer for a scan nobody started is refused.
    scans: HashMap<u32, u32>,
    /// The next token, for a dialog or an upload. Never reused, so a chunk
    /// that arrives late cannot land in a later transfer.
    next_token: u32,
    /// Scrollers a batch's `ScrollTo` just moved, waiting for the layout
    /// that says how far they were allowed to go (spec 04 §7).
    ///
    /// The op carries absolute pixels, and a server cannot know the height
    /// the client gave the scroller — so a server that wants the foot of a
    /// list can only estimate it, and an estimate that is over would leave
    /// the view in blank space past the last row. The offset is therefore
    /// clamped to the content the way a wheel notch already is, which also
    /// means a hostile offset can move nothing it could not have reached.
    scroll_asked: Vec<u32>,
    /// Uploads in flight, by their id on the wire.
    uploads: HashMap<u32, Upload>,
    /// Saves in flight, by the node the person answered.
    saves: HashMap<u32, Save>,
    /// Bytes waiting for the window to put on disk.
    writes: Vec<FileWrite>,
    /// A `Resync` went out and its answer has not arrived: if that answer is
    /// refused too, the session ends rather than looping.
    resyncing: bool,
    layout_valid: bool,
    /// The layout went stale because a scroller scrolled, and for no other
    /// reason: the next [`Self::ensure_layout`] may carry the boxes under it
    /// rather than place the tree again ([`Layout::scroll`], which checks
    /// the tree agrees before it does).
    scroll_only: bool,
    /// Counts the paints after which the accessibility tree may read
    /// differently — the tree changed, it was laid out again, or the focus
    /// moved — and `access_focus` is the focus the last count saw. A window
    /// with a screen reader listening asks for the tree only when this has
    /// moved ([`Self::access_serial`]). Starts at one: zero is "never seen".
    access_serial: u64,
    access_focus: Option<NodeIx>,
    /// A batch undid a previewed style: the node under the pointer runs
    /// its `enter` again at the next hover settle, even though the pointer
    /// has not moved.
    hover_relight: bool,
    /// The shape last worked out for the pointer, held while a hover is
    /// owed. Not a cache — it is the answer to "what is it now?" during the
    /// one frame in which the honest answer is "the same as before, nothing
    /// about the pointer changed".
    last_cursor: Cursor,
    redraw: bool,
    closed: Option<Close>,
    /// Spec 04 §7.1: the row range last reported by each windowed list,
    /// by node id, so a range is reported once.
    windows: HashMap<u32, (u32, u32)>,
    /// Spec 03 §1.4: the engravings of the session's scores, made here and
    /// not on the server.
    #[cfg(feature = "score")]
    scores: crate::score::Scores,
    /// Each score's page as the painter draws it, by node id.
    score_paint: Vec<(u32, Arc<Vec<Value>>)>,
    /// What each of those was built from — the engraving, the page and what
    /// colours it — so a frame that changed none of it builds nothing.
    #[cfg(feature = "score")]
    score_painted: HashMap<u32, (u64, usize, u64)>,
    /// Spec 06 §1.5: the engraving each score last reported in
    /// `score_info`, by node id, so each is reported once.
    #[cfg(feature = "score")]
    score_infos: HashMap<u32, u64>,
    /// 03 §1.4, protocol 10: what each score the client edits has changed
    /// and not yet reported, by owner and node id.
    score_edits: HashMap<(u16, u32), ScoreEdits>,
    /// When those settle (06 §2: `edit_after` after the last edit).
    score_edit_due: Option<Instant>,
    /// The head each score's arrows move, by owner and node id: the item,
    /// and the pitch of the head last pressed or moved in it (03 §1.4).
    #[cfg(feature = "score")]
    score_heads: HashMap<(u16, u32), (usize, i64)>,
    /// The modifier keys held, as the key events left them (06 §1 bits):
    /// a pointer event carries none, and a drag with Shift moves by
    /// semitones.
    #[allow(dead_code)]
    held: u32,
    /// Notes an edited score played on an `audio` node, by its id, until
    /// the server plays one of its own there (03 §1.4 `voice`).
    #[allow(dead_code)]
    local_notes: HashMap<u32, LocalNotes>,
    /// The `notes_seq` the last of those was given: counted down from -1,
    /// so it is never one a server sent.
    #[cfg(feature = "score")]
    local_seq: i64,
    /// Spec 06 §2: the size last reported by each node that asked for
    /// `resize`, by node id, so a size is reported once and a node that only
    /// *moved* reports nothing.
    ///
    /// A node enters this map the first time it is laid out and no event
    /// goes with that entry: a size that was never anything else has not
    /// changed. That is the rule §2 states, and it is also the only one that
    /// makes the first frame of a page quiet.
    sizes: HashMap<u32, (f32, f32)>,
    /// 03 §5.3: where each `paired` node was laid out last frame, by its
    /// **key**, and which node that was. A node arriving under a key that
    /// just left flies from the box in here rather than from a direction.
    ///
    /// By key and not by id: the whole point is that the arriving node is a
    /// different node. The id is carried alongside so that the *departure*
    /// can be recognised — a key whose node the tree no longer has is a key
    /// that left, wherever in the released subtree it sat. Recorded each
    /// frame for the nodes that wear the motion, which is the same bargain
    /// `resize` strikes — nothing is paid by a tree that has none.
    ///
    /// Keyed by `(owner, key)`. A key is an atom id and 01 §2.7 gives an
    /// island its own atom table, so atom 7 on the page and atom 7 in an
    /// island are different names wearing the same number; a bare key would
    /// let a page's shared element pair with an island's.
    paired_boxes: HashMap<(u16, u32), (u32, Rect)>,
    /// The keys that left in the change being resolved, so an arrival pairs
    /// only with a departure and never with a node still standing somewhere
    /// else in the tree under the same key.
    departed_keys: Vec<(u16, u32)>,
    /// Which nodes wear `paired` and carry a key. Rebuilt with the `resize`
    /// watch below and for the same reason.
    paired_watch: Vec<NodeIx>,
    /// 01 §2.7: the islands this tree asks for, and the ones already open.
    island_watch: Vec<(NodeIx, String)>,
    island_watch_stale: bool,
    islands: Vec<Island>,
    /// Frames raised inside an island, each tagged with whose socket owes
    /// them (01 §2.7). Kept apart from `pending` rather than tagged inside
    /// it, so the page's path is exactly what it was and an island's event
    /// cannot reach the page's server by being forgotten about.
    island_out: Vec<(u16, Frame)>,
    /// Islands the driver ended on its own account — its host went, it
    /// stopped being asked for, its frame would not apply, the session
    /// started over — whose sockets the window still holds. Drained by
    /// [`Driver::take_islands_ended`]; a socket kept past this would feed
    /// frames to an owner index the next island may be given.
    islands_ended: Vec<u16>,
    /// Which nodes hold a `resize` handler, and whether that list is stale.
    ///
    /// Rebuilt when the tree changes rather than per frame. Walking the tree
    /// every frame to find handlers would put the cost of this event on every
    /// application whether or not it uses it — and on the ten-thousand-row
    /// table most of all, which is the one place in this client where a
    /// per-node cost has ever mattered. Tree edits are rarer than frames by
    /// orders of magnitude, so the walk goes there.
    resize_watch: Vec<NodeIx>,
    resize_watch_stale: bool,
    /// Which nodes carry a `track` prop (03 §3.4), in tree order. Found in
    /// the `resize` walk, and stale with it: [`Self::place_tracks`] runs on
    /// every real paint, and walked the whole tree to find them each time
    /// the session had defined the atom at all — which one slider anywhere
    /// is enough for.
    track_watch: Vec<NodeIx>,
    /// The nodes that can name an asset — images, sounds, videos, scenes —
    /// in tree order, and whether that list is stale. [`Self::pending_assets`]
    /// runs on every transport wake and [`Self::repack_images`] after every
    /// batch, and each walked the whole tree to find a handful of pictures.
    /// A node only becomes one by arriving in a batch — a local handler
    /// cannot write an asset (`to_wire`) — so the list is rebuilt when one
    /// lands, like the `resize` watch, and read the rest of the time.
    media_watch: Vec<NodeIx>,
    media_watch_stale: bool,
    /// When a moving scroll last asked for rows it had outrun.
    outrun_at: Option<Instant>,
    /// The last list painted, while it may be drawn again: everything
    /// that moves in it moves in the vertex stage from the clock (03 §5),
    /// so the tree need not be walked to produce the same quads. A list at
    /// rest is the same list until something reaches the driver; one with
    /// a spin in it, until a timer or a scroll is owed.
    cached: Option<Cached>,
    /// Something reached the driver since the last paint — an input, a
    /// frame, an asset, a theme — that could change what the tree paints.
    /// The clock is not that: `tick` leaves it alone.
    touched: bool,
    /// Frames answered from `cached`, for the trace and the tests.
    spin_repeats: u64,
    /// Layouts computed, for the trace and the tests: a frame that draws
    /// the last list again, or moves a scroll in the vertex stage, does
    /// not add to it.
    relayouts: u64,
    /// The text engine's counters at the last paint, so the trace can say
    /// what this frame did rather than what the session has.
    last_text_stats: eui_text::Stats,
    /// What text nodes painted last frame, for the ones that did not
    /// change since.
    paint_cache: PaintCache,
    /// Its counters at the last paint, for the trace.
    last_paint_stats: eui_render::PaintStats,
    /// When a scroll offset last changed: a windowed list asks for rows
    /// once the view has been still for a moment, not per frame of a drag.
    scroll_touched: Option<Instant>,
    /// How many times each asset's fetch has failed, and when to try the
    /// ones that are owed another go (see [`Self::asset_failed`]). Only the
    /// hashes still between tries: one that arrives or fails for good is
    /// taken out.
    asset_tries: HashMap<Hash, u8>,
    asset_retry: Vec<(Hash, Instant)>,
    /// Something changed that may have left a picture out of the sheet.
    repack: bool,
    /// The scroller that last moved and when, for the bar it wears.
    scrolled: Option<(NodeIx, Instant)>,
    /// Spec 03 §8: the moving pictures in the tree, and where each node
    /// is in its own. Decoding runs here, in the worker; the frame the
    /// clock makes due is written into the image atlas, so the painter
    /// draws a video exactly as it draws a picture.
    ///
    /// Every map keyed by hash here is held against the tree: a picture no
    /// `video` node names any more is dropped with its frames, its size
    /// and its upload mark (spec 10, *Moving pictures*). Only `players`
    /// used to be; a feed of animated avatars kept every GIF it had ever
    /// shown, whole and uncompressed, for as long as the tab was open.
    #[cfg(feature = "video")]
    movies: HashMap<Hash, Option<Arc<eui_video::Movie>>>,
    #[cfg(feature = "video")]
    players: HashMap<u32, (Hash, eui_video::Player)>,
    /// A frame is in the atlas for these hashes, so the next one is an
    /// overwrite rather than a fresh packing.
    framed: HashMap<Hash, usize>,
    /// Frame sizes, so the layout can measure a video before a frame is
    /// ever uploaded.
    video_sizes: HashMap<Hash, (f32, f32)>,
    /// The tree changed, so the video nodes must be looked at again.
    video_dirty: bool,
    /// Spec 06 §1.1: the nodes that asked to be woken, as `(node id,
    /// period, when it is next due)`. Rebuilt from the tree whenever a
    /// batch changed it, and kept otherwise so a re-render does not reset
    /// the phase of a clock that is already running.
    wakes: Vec<(u32, Duration, Instant)>,
    /// Nodes asking where the machine is, with their interval and when
    /// each is next owed one. The same shape as `wakes`, for the same
    /// reason: a clock that keeps its phase across re-renders.
    locators: Vec<(u32, Duration, Instant)>,
    /// The freshest fix the window handed over, if any.
    fix: Option<Fix>,
    /// The origin of the clock a `midi` message is stamped with on a node
    /// that is not a playing sound (06 §1.4): only differences mean anything.
    midi_epoch: Instant,
    /// How far behind the mixer the device is, in ms: what a sound's
    /// position is *heard* at. The window measures it; 0 until it says.
    audio_latency_ms: u32,
    /// Whether the window has the input. A location is not reported while
    /// it does not (06 §3): an application does not get to follow someone
    /// around because its window is open behind something else.
    in_front: bool,
    /// Whether the tree changed since the wakes were last collected.
    wake_dirty: bool,
    locate_dirty: bool,
    /// Whether the notice of [`Self::show_stopped`] has replaced the tree,
    /// so it is mounted once and not on every frame after.
    stopped: bool,
    /// Spec 01 §2.1: the person is being asked what this application may
    /// do, and nothing has been dialled yet. `None` once they have
    /// answered, and on every session that had nothing to ask.
    consent: Option<Consent>,
    /// The answer, waiting for the window to come and take it
    /// ([`Self::take_consent`]).
    consent_said: Option<u32>,
    /// When the players were last advanced.
    #[cfg(feature = "video")]
    video_clock: Option<Instant>,
    /// When the next video frame is due. Applied at the end of the paint,
    /// after the transition scheduling, which overwrites `next_due`.
    video_due: Option<Instant>,
    /// When the size a resize reached is next owed to the server
    /// ([`VIEWPORT_EVERY`]); `None` when nothing is owed.
    viewport_due: Option<Instant>,
    /// When the last `Viewport` went out, until a `Batch` answers it
    /// ([`VIEWPORT_ANSWER_WAIT`]).
    viewport_unanswered: Option<Instant>,
    /// When the last `Viewport` went, answered or not, which the next one
    /// keeps [`VIEWPORT_EVERY`] from.
    viewport_sent: Option<Instant>,
    /// Spec 03 §7: the sounds this session is playing, and the decoded
    /// bytes behind them. The mixer lives here — in the worker — because
    /// decoding runs on bytes a server chose; the window owns the device.
    #[cfg(feature = "audio")]
    mixer: eui_audio::Mixer,
    ///
    /// Held only while an `audio` node names the hash. The mixer let go of
    /// a source when its node went, and this map did not: a playlist kept
    /// every track it had played, decoded, for the life of the tab.
    #[cfg(feature = "audio")]
    sounds: HashMap<Hash, Option<Arc<eui_audio::Sound>>>,
    /// What all the sounds and all the pictures held may weigh together:
    /// [`MAX_SOUND_BYTES`] and [`MAX_MOVIE_BYTES`], lowered only by tests.
    #[allow(dead_code)]
    sound_budget: usize,
    #[allow(dead_code)]
    movie_budget: usize,
    /// The `position` prop each video node last carried, for the same
    /// reason as the audio one.
    #[cfg(feature = "video")]
    video_at: HashMap<u32, i64>,
    /// The `position` prop each audio node last carried: a seek happens
    /// when the value changes, not on every render.
    #[cfg(feature = "audio")]
    audio_at: HashMap<u32, i64>,
    /// The asset each sounding node was loaded from. A node keeps its id
    /// when its `src` changes — a tracker renders a new wav into the same
    /// node — and without this the mixer would go on playing the first
    /// sound it was ever given. Beside the asset, the key its sound was
    /// decoded under: a MIDI file played with a bank is another sound than
    /// the same file on the client's own voices (03 §7).
    #[cfg(feature = "audio")]
    audio_src: HashMap<u32, (Hash, Hash)>,
    /// SoundFont banks by the hash of their parts' hashes, `None` once one
    /// would not load — the client's own voices play instead (03 §7).
    #[cfg(feature = "audio")]
    banks: HashMap<Hash, Option<Arc<eui_audio::midi::Bank>>>,
    /// The MIDI files written from nodes' `notes`, by their hash: what
    /// the decoder is handed in place of a fetched asset.
    #[cfg(feature = "audio")]
    note_files: HashMap<Hash, Arc<Vec<u8>>>,
    /// The `notes_seq` each node last played: `notes` play when it
    /// changes, as a seek happens when `position` does.
    #[cfg(feature = "audio")]
    audio_seq: HashMap<u32, i64>,
    /// The tree changed, so the audio nodes must be looked at again.
    audio_dirty: bool,
    /// When `time_update` was last sent, for the rate limit of 03 §7.
    /// `level` rides the same clock rather than bringing one of its own.
    #[cfg(any(feature = "audio", feature = "video"))]
    audio_reported: Option<Instant>,
    /// The last `level` sent for a node. A meter that has not moved costs
    /// nothing, and a sound that stopped still gets its one last zero.
    #[cfg(feature = "audio")]
    audio_level: HashMap<u32, (i64, i64)>,
    /// The viewer's desktop palette by role, on top of the theme (05 §5),
    /// and the mode it is for: in the other mode the theme's own colours
    /// show, so a light/dark switch still switches something.
    desktop_colors: Vec<(eui_theme::Role, u32)>,
    desktop_mode: Option<ThemeMode>,
    /// 03 §3.6: non-editable text selection, owned by the client.
    text_sel: Option<select::TextSelection>,
    /// 03 §3.7: client-side find-in-page state.
    find: find::FindState,
}

impl std::fmt::Debug for Driver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Driver").field("size", &self.size).field("welcomed", &self.welcomed).field("closed", &self.closed).finish()
    }
}

impl Driver {
    /// A driver for a window of `w × h` logical px at `scale`, granting
    /// `granted` capabilities to the application.
    pub fn new(w: f32, h: f32, scale: f32, granted: u32) -> Self {
        let theme = Theme::default();
        let viewer = Viewer::default();
        let resolved = theme.resolve(viewer);
        Self {
            fetched: None,
            session: Session::new(),
            layout: Layout::new(),
            theme,
            resolved,
            viewer,
            text: TextEngine::new(),
            atlas: Atlas::new(),
            images: ImageAtlas::new(),
            assets: AssetStore::default(),
            decoder: crate::decode::Decoder::default(),
            scene_assets: Vec::new(),
            size: Size::new(w, h),
            scale,
            pointer: Pointer::default(),
            touch: Touch::default(),
            focused: None,
            refocus: None,
            focus_visible: false,
            covered: 0.0,
            window_h: h,
            anims: Vec::new(),
            movers: Vec::new(),
            departing: None,
            scroll_anim: None,
            epoch: Instant::now(),
            pending: Vec::new(),
            wheel_rest: (0.0, 0.0),
            now: Instant::now(),
            next_due: None,
            edits: HashMap::new(),
            track: None,
            preedit: String::new(),
            clipboard: None,
            opening: None,
            notes: Vec::new(),
            said_no_notify: false,
            caret_since: Instant::now(),
            caret_was: None,
            caret_due: None,
            ime_spot: None,
            chunks: HashMap::new(),
            provisional: Vec::new(),
            drag_provisional: None,
            granted: granted & caps::ALL,
            drop_over: None,
            welcomed: false,
            session_id: None,
            acked: 0,
            file_asks: Vec::new(),
            asks: HashMap::new(),
            nfc_asks: Vec::new(),
            scans: HashMap::new(),
            next_token: 1,
            scroll_asked: Vec::new(),
            uploads: HashMap::new(),
            saves: HashMap::new(),
            writes: Vec::new(),
            resyncing: false,
            hover_relight: false,
            last_cursor: Cursor::Default,
            layout_valid: false,
            scroll_only: false,
            access_serial: 1,
            access_focus: None,
            redraw: true,
            closed: None,
            desktop_colors: Vec::new(),
            desktop_mode: None,
            text_sel: None,
            find: find::FindState::default(),
            windows: HashMap::new(),
            #[cfg(feature = "score")]
            scores: crate::score::Scores::default(),
            score_paint: Vec::new(),
            #[cfg(feature = "score")]
            score_painted: HashMap::new(),
            #[cfg(feature = "score")]
            score_infos: HashMap::new(),
            score_edits: HashMap::new(),
            score_edit_due: None,
            #[cfg(feature = "score")]
            score_heads: HashMap::new(),
            held: 0,
            local_notes: HashMap::new(),
            #[cfg(feature = "score")]
            local_seq: 0,
            sizes: HashMap::new(),
            paired_boxes: HashMap::new(),
            departed_keys: Vec::new(),
            paired_watch: Vec::new(),
            island_watch: Vec::new(),
            island_watch_stale: true,
            islands: Vec::new(),
            island_out: Vec::new(),
            islands_ended: Vec::new(),
            resize_watch: Vec::new(),
            resize_watch_stale: true,
            track_watch: Vec::new(),
            media_watch: Vec::new(),
            media_watch_stale: true,
            outrun_at: None,
            cached: None,
            touched: true,
            spin_repeats: 0,
            relayouts: 0,
            last_text_stats: eui_text::Stats::default(),
            paint_cache: PaintCache::new(),
            last_paint_stats: eui_render::PaintStats::default(),
            scroll_touched: None,
            asset_tries: HashMap::new(),
            asset_retry: Vec::new(),
            repack: false,
            scrolled: None,
            #[cfg(feature = "video")]
            movies: HashMap::new(),
            #[cfg(feature = "video")]
            players: HashMap::new(),
            framed: HashMap::new(),
            video_sizes: HashMap::new(),
            video_dirty: false,
            wakes: Vec::new(),
            locators: Vec::new(),
            fix: None,
            midi_epoch: Instant::now(),
            audio_latency_ms: 0,
            in_front: true,
            wake_dirty: false,
            locate_dirty: false,
            stopped: false,
            consent: None,
            consent_said: None,
            #[cfg(feature = "video")]
            video_clock: None,
            video_due: None,
            viewport_due: None,
            viewport_unanswered: None,
            viewport_sent: None,
            #[cfg(feature = "audio")]
            mixer: eui_audio::Mixer::new(48_000),
            #[cfg(feature = "audio")]
            sounds: HashMap::new(),
            sound_budget: MAX_SOUND_BYTES,
            movie_budget: MAX_MOVIE_BYTES,
            #[cfg(feature = "audio")]
            audio_at: HashMap::new(),
            #[cfg(feature = "audio")]
            audio_src: HashMap::new(),
            #[cfg(feature = "audio")]
            banks: HashMap::new(),
            #[cfg(feature = "audio")]
            note_files: HashMap::new(),
            #[cfg(feature = "audio")]
            audio_seq: HashMap::new(),
            #[cfg(feature = "video")]
            video_at: HashMap::new(),
            audio_dirty: false,
            #[cfg(any(feature = "audio", feature = "video"))]
            audio_reported: None,
            #[cfg(feature = "audio")]
            audio_level: HashMap::new(),
        }
    }

    /// Grant capabilities before the session opens — what the manifest asked
    /// for, intersected with what the person allowed. Never more than
    /// [`caps::ALL`]; never anything implicitly.
    pub fn grant(&mut self, granted: u32) {
        self.touched = true;
        self.granted = granted & caps::ALL;
    }

    /// Hand over the freshest fix (06 §1.2).
    ///
    /// The window calls this; the driver has no radio and, in a worker, no
    /// way to reach one. Nothing is sent from here — the fix is kept and
    /// goes out on the interval the nodes asked for, coarsened on the way.
    /// A fix that arrives without the capability is dropped rather than
    /// stored: what is not kept cannot leak.
    pub fn located(&mut self, fix: Fix) {
        if self.granted & caps::LOCATION == 0 {
            return;
        }
        self.fix = Some(fix);
        self.touched = true;
    }

    /// Whether the platform should have its positioning turned on.
    ///
    /// True exactly while a node asks, the capability is granted and the
    /// window has the input — so the window can stop the radio the moment
    /// the page that wanted it goes away, rather than leaving it running
    /// for the life of the session.
    pub fn wants_location(&self) -> bool {
        self.granted & caps::LOCATION != 0 && self.in_front && !self.locators.is_empty()
    }

    /// 06 §1.4: the `midi` capability granted, the window in front, and a
    /// node holding a `midi` handler — the window opens the instruments
    /// while this is true and not a moment longer.
    pub fn wants_midi(&self) -> bool {
        self.granted & caps::MIDI != 0 && self.in_front && !self.session.players().is_empty()
    }

    /// How far behind what the mixer has made the device plays, in ms. The
    /// window's to say; a `midi` message on a playing sound is stamped with
    /// the position heard, not the position mixed.
    pub fn set_audio_latency(&mut self, ms: u32) {
        self.audio_latency_ms = ms;
    }

    /// 06 §1.4: what the person played, to every node that hears it, every
    /// message in order, at most `MAX_MIDI_PER_EVENT` to an event.
    fn midi(&mut self, messages: &[[u32; 4]]) -> Vec<Frame> {
        if !self.wants_midi() {
            return Vec::new();
        }
        // Channel messages only, and data bytes of seven bits: the window
        // filtered already, and a worker trusts nothing it is handed.
        let played: Vec<[u32; 4]> = messages.iter().copied().filter(|m| (0x80..=0xEF).contains(&m[1]) && m[2] <= 127 && m[3] <= 127).collect();
        if played.is_empty() {
            return Vec::new();
        }
        let since_epoch = i64::try_from(self.now.saturating_duration_since(self.midi_epoch).as_millis()).unwrap_or(i64::MAX);
        let mut out = Vec::new();
        for ix in self.session.players().to_vec() {
            let Some(node) = self.session.node(ix) else { continue };
            if node.handler(EventKind::Midi).is_none() {
                continue;
            }
            // The node's clock: where its sound is heard, when it is a
            // sound that is playing; the client's own otherwise.
            #[cfg(feature = "audio")]
            let origin = if node.kind == NodeKind::Audio && self.mixer.playing(node.id) {
                self.mixer.position_ms(node.id).map(|at| at as i64 - i64::from(self.audio_latency_ms)).unwrap_or(since_epoch)
            } else {
                since_epoch
            };
            #[cfg(not(feature = "audio"))]
            let origin = since_epoch;
            let stamped: Vec<Value> = played
                .iter()
                .map(|m| {
                    let t = origin - i64::from(m[0]);
                    Value::List(vec![Value::Int(t.max(0)), Value::Int(i64::from(m[1])), Value::Int(i64::from(m[2])), Value::Int(i64::from(m[3]))])
                })
                .collect();
            for chunk in stamped.chunks(eui_proto::limits::MAX_MIDI_PER_EVENT) {
                out.extend(self.emit(ix, EventKind::Midi, Value::List(chunk.to_vec())));
            }
        }
        out
    }

    /// The fix the driver is holding, for a window that wants to show one.
    pub fn fix(&self) -> Option<Fix> {
        self.fix
    }

    /// Say that the tree just fed in came as a render over HTTPS, and name
    /// it (01 §2.6).
    ///
    /// The window calls this after feeding the frames of a fetched body. It
    /// is what a later `Hello` offers, so that a server which renders to the
    /// same bytes can keep this tree rather than send it again — and with it
    /// the reader's scroll, focus and caret.
    pub fn fetched_tree(&mut self, tree: [u8; 32]) {
        self.fetched = Some(tree);
    }

    /// The opening frame.
    ///
    /// On the first socket it offers nothing. On a later one it offers
    /// whichever of two things this client actually has.
    ///
    /// A **session** (01 §4.1) — the network went away and the tree is still
    /// here, so the session id and the last batch applied go back, and the
    /// server says whether it still has the other half.
    ///
    /// A **tree** (01 §2.6) — the page came over `GET /_eui/view/<component>`
    /// and there is no session at all, so what goes back is the hash of the
    /// batches, and the server may recognise its own render rather than send
    /// it twice. The two are never both true: a tree fetched over HTTPS has
    /// no session id to offer, which is exactly why it offers a hash instead.
    ///
    /// Whether either offer is taken is the server's to say.
    pub fn hello(&self) -> Frame {
        let has_tree = self.session.root().is_some();
        let resume = match (self.session_id.filter(|_| has_tree), self.fetched.filter(|_| has_tree)) {
            (Some(session), _) => Some(Offer::Resume(Resume { session, acked: self.acked })),
            (None, Some(tree)) => Some(Offer::Adopt(tree)),
            (None, None) => None,
        };
        Frame::Hello(Hello { version: PROTOCOL_VERSION, viewport: self.viewport(), granted: self.granted, resume })
    }

    /// The session id the server named, once it has.
    pub fn session_id(&self) -> Option<[u8; 16]> {
        self.session_id
    }

    /// The last batch applied and acked.
    pub fn acked(&self) -> u64 {
        self.acked
    }

    /// Everything a session owns, dropped: the tree, the tables, focus, the
    /// edits, the verified chunks, the transfers. What survives is what
    /// belongs to the window rather than to the session — the theme, the
    /// viewer, the atlases, and assets, which are named by their content
    /// and so are the same bytes in any session.
    ///
    /// A font role is the session's: the application said what `sans` means
    /// here, and when the session goes the client's own face comes back.
    /// The faces already loaded stay in the shaper, because they are assets
    /// too and re-reading bytes the process still holds buys nothing.
    fn start_over(&mut self) {
        self.session = Session::new();
        // The tree that hash named is the tree being thrown away.
        self.fetched = None;
        self.text.clear_roles();
        self.layout = Layout::new();
        self.focused = None;
        self.focus_visible = false;
        // The arena those named is gone, and an index into it is now just a
        // number — one the tree that follows may well give to something else.
        // The hand has not moved, so the next paint settles where it is.
        self.pointer.over = None;
        self.pointer.over_id = None;
        self.pointer.hover_pending = self.pointer.inside;
        self.edits.clear();
        self.text_sel = None;
        self.find.matches.clear();
        self.find.current = 0;
        self.track = None;
        self.preedit.clear();
        self.chunks.clear();
        self.provisional.clear();
        self.drag_provisional = None;
        self.anims.clear();
        self.scroll_anim = None;
        self.windows.clear();
        self.sizes.clear();
        self.paired_boxes.clear();
        self.departed_keys.clear();
        self.paired_watch.clear();
        self.island_watch.clear();
        self.island_watch_stale = true;
        // The session they hung in is gone, and owner `1` will be handed out
        // again by the next page: every socket still open is told to go.
        self.islands_ended.extend(self.islands.iter().filter(|i| i.live).map(|i| i.owner));
        self.islands.clear();
        self.island_out.clear();
        self.resize_watch.clear();
        self.resize_watch_stale = true;
        self.track_watch.clear();
        self.media_watch.clear();
        self.media_watch_stale = true;
        self.cached = None;
        self.uploads.clear();
        self.saves.clear();
        self.file_asks.clear();
        self.asks.clear();
        // A save whose bytes will never come: the window deletes the
        // partial file rather than leaving half an export behind.
        let orphans: Vec<u32> = self.writes.iter().map(|w| w.token).collect();
        self.writes.clear();
        for token in orphans {
            self.writes.push(FileWrite { token, flag: Chunked::Abort, bytes: b"the session ended".to_vec() });
        }
        self.acked = 0;
        self.resyncing = false;
        self.invalidate();
    }

    fn viewport(&self) -> Viewport {
        Viewport {
            width: self.size.w.max(0.0) as u32,
            height: self.size.h.max(0.0) as u32,
            scale: (self.scale * 100.0).round() as u16,
            mode: self.viewer.mode,
            density: self.viewer.density,
            font_scale: (self.viewer.font_scale * 100.0).round() as u16,
        }
    }

    /// Engravings made in this session (03 §1.4): how a test tells a score
    /// that was redrawn from one that was engraved again.
    pub fn scores_engraved(&self) -> u64 {
        #[cfg(feature = "score")]
        {
            self.scores.engraved
        }
        #[cfg(not(feature = "score"))]
        {
            0
        }
    }

    /// The tree.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The last layout, valid after [`Self::paint`].
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// True when a frame should be drawn.
    pub fn needs_redraw(&self) -> bool {
        self.redraw
    }

    /// Why the session ended, if it did.
    pub fn closed(&self) -> Option<&Close> {
        self.closed.as_ref()
    }

    /// End the session from outside: the transport spoke nonsense or went
    /// away. Nothing is sent; the window reports `why`.
    pub fn close(&mut self, why: String) {
        self.touched = true;
        if self.closed.is_none() {
            self.closed = Some(Close::Transport(why));
        }
    }

    /// Frames waiting for the window to send, to add to. What
    /// [`Self::take_pending`] hands over.
    pub fn pending_mut(&mut self) -> &mut Vec<Frame> {
        self.touched = true;
        &mut self.pending
    }

    // -------------------------------------------------------------- frames

    /// Apply a frame from the server; returns frames to send back.
    pub fn handle_frame(&mut self, frame: Frame) -> Vec<Frame> {
        // The server has spoken since the drag's last move, whatever it
        // said, so the next may go. Waiting for a batch in particular
        // would hold a drag whose move changed nothing the server draws --
        // a bar already against its stop answers with silence, and the
        // hand would feel it as a bar that will not move.
        self.pointer.move_in_flight = None;
        self.touched = true;
        match frame {
            Frame::Welcome(w) => {
                if w.version == 0 || w.version > PROTOCOL_VERSION {
                    self.closed = Some(Close::Version(w.version));
                    return vec![Frame::Error { code: 100, message: format!("unsupported version {}", w.version) }];
                }
                // Spec 01 §4.1. The server decides whether the session the
                // client offered is still there, and the client believes
                // it: a tree kept against a server that has forgotten it
                // would answer clicks the server cannot place.
                match w.start {
                    Start::Resumed => {
                        if self.session_id != Some(w.session) {
                            self.closed = Some(Close::Protocol("resumed a session the client did not offer"));
                            return vec![Frame::Error { code: 103, message: "resumed a session the client did not offer".into() }];
                        }
                    }
                    // 01 §2.6. The tree this client fetched over HTTPS is the
                    // tree this session starts from: no `Mount` follows, and
                    // the scroll, focus and caret the reader had are kept
                    // precisely by not tearing them down. The session id is
                    // the server's, and it is a *new* one — the sixteen zero
                    // bytes a one-shot render carries name no session, so
                    // this is the first real one and there is nothing to
                    // check it against.
                    Start::Adopted => {
                        if self.fetched.is_none() || !self.welcomed {
                            self.closed = Some(Close::Protocol("adopted a tree the client did not offer"));
                            return vec![Frame::Error { code: 103, message: "adopted a tree the client did not offer".into() }];
                        }
                        self.fetched = None;
                    }
                    // Every first `Welcome`, and every one that refused what
                    // was offered. `start_over` is what makes the `Mount`
                    // that follows land on an empty session — without it the
                    // fresh batch is dropped as one already applied, because
                    // its sequence starts again at 1.
                    Start::Fresh => {
                        if self.welcomed {
                            self.start_over();
                        }
                        self.fetched = None;
                    }
                }
                // Sixteen zero bytes name no session (01 §2.4): a one-shot
                // render is everyone's, so there is nothing here to resume
                // and nothing to offer back.
                self.session_id = (w.session != [0u8; 16]).then_some(w.session);
                self.welcomed = true;
                Vec::new()
            }
            Frame::Blob(t) => self.blob(t),
            Frame::Batch(batch) => {
                // Whatever it carries, the server has answered: a size held
                // back for that answer goes as soon as the period allows,
                // not when the fallback wait runs out (01 §3).
                if let Some(sent) = self.viewport_unanswered.take() {
                    trace(|| format!("viewport answered after {:.1} ms", self.now.saturating_duration_since(sent).as_secs_f64() * 1e3));
                    if let Some(due) = self.viewport_due {
                        let sooner = (sent + VIEWPORT_EVERY).max(self.now);
                        if sooner < due {
                            self.viewport_due = Some(sooner);
                            self.next_due = Some(self.next_due.map_or(sooner, |d| d.min(sooner)));
                        }
                    }
                }
                let mut out = self.apply(batch);
                // 03 §1.4: a score whose source the server replaced reports
                // the edits it had not yet reported, at once.
                out.extend(self.overtaken_score_edits());
                out
            }
            Frame::Ping(n) => vec![Frame::Pong(n)],
            Frame::Pong(_) => Vec::new(),
            Frame::Error { code, message } => {
                self.closed = Some(Close::ServerError(code, message));
                Vec::new()
            }
            Frame::Hello(_) | Frame::Event(_) | Frame::Ack { .. } | Frame::Resync | Frame::Viewport(_) | Frame::Upload(_) | Frame::Fetch { .. } => {
                self.closed = Some(Close::Protocol("client-only frame from server"));
                vec![Frame::Error { code: 101, message: "client-only frame from server".into() }]
            }
            // A pipe's asset chunk is the transport's to assemble (01 §7.3);
            // one that reaches the session came some other way, which no
            // road the client has allows.
            Frame::Asset(_) => {
                self.closed = Some(Close::Protocol("an asset chunk reached the session"));
                vec![Frame::Error { code: 101, message: "an asset chunk reached the session".into() }]
            }
        }
    }

    fn apply(&mut self, batch: Batch) -> Vec<Frame> {
        // A resumed session replays what the socket dropped, and the last
        // batch before it broke may well have landed. Applying it twice is
        // not always harmless — a `SetText` is, an `Insert` is not — so a
        // sequence already applied is acked again and otherwise ignored.
        if batch.seq <= self.acked {
            return vec![Frame::Ack { seq: self.acked }];
        }
        self.revert_provisional();
        // The session takes the batch by value and moves what it carries
        // into the tree, so the few ops read again below — a `SetText` the
        // edit buffer must agree with, a `ScrollTo`, a `Notify`, a `Focus` —
        // are copied out first. They are small; the subtrees, atoms and
        // chunks are what is no longer copied.
        let seq = batch.seq;
        let after: Vec<eui_proto::Op> =
            batch.ops.iter().filter(|o| matches!(o, eui_proto::Op::SetText { .. } | eui_proto::Op::ScrollTo { .. } | eui_proto::Op::Notify { .. } | eui_proto::Op::Focus { .. })).cloned().collect();
        match self.session.apply(batch) {
            Ok(()) => {
                self.resyncing = false;
                self.audio_dirty = true;
                self.video_dirty = true;
                self.repack = true;
                self.wake_dirty = true;
                self.locate_dirty = true;
                // 06 §2: a batch may have added or removed a `resize`
                // handler, so the watch list is walked again before the
                // next frame rather than every frame. 01 §2.7: and an
                // island.
                self.resize_watch_stale = true;
                self.island_watch_stale = true;
                self.media_watch_stale = true;
                self.invalidate();
                self.note_style_changes();
                // 03 §5.3: before the entrances, because a pair is one
                // change and the node arriving has to be able to ask what
                // left under its key.
                self.note_departed_keys();
                self.note_entrances();
                // The batch put back every style a local handler had
                // previewed. Whatever the pointer is still over must light
                // again, so its `enter` runs once more at the next paint —
                // where hover settles anyway. `hovered()` does not move in
                // the meantime: the pointer never went anywhere.
                //
                // And so must whatever has focus. A field's focus ring is a
                // local style like any other, so a batch wiped it and only
                // hover was put back: on a page with a clock — a batch every
                // tick — the caret sat in a box that blinked its own border
                // off and on for as long as you looked at it. Focus has not
                // moved either; re-running its `focus` is the same repair.
                if self.session.take_restored_local() {
                    self.pointer.hover_pending = true;
                    self.hover_relight = true;
                    if let Some(f) = self.focused.filter(|f| self.session.node(*f).is_some()) {
                        let relit = self.emit(f, eui_proto::EventKind::Focus, eui_proto::Value::Null);
                        self.pending.extend(relit);
                    }
                }
                // Focus and edits follow the tree.
                if self.focused.is_some_and(|f| self.session.node(f).is_none()) {
                    self.focused = None;
                }
                self.edits.retain(|id, _| self.session.lookup(*id).is_some());
                self.prune_text_selection();
                // And so does the hover, which is on a node rather than on an
                // arena slot.
                self.reanchor_hover();
                // 03 §3.4 and 07 §6: a batch does not move a track under the
                // hand. The client draws its own value until the gesture ends
                // and adopts the server's after it, so a server that clamps is
                // obeyed at the end of the gesture rather than in the middle
                // of it -- a handle that jumped back under a finger that had
                // not moved would be the widget fighting the person using it.
                //
                // `sent` is deliberately *not* re-seeded from the batch: it is
                // what was sent, not what the server said. Re-seeding it would
                // have a hand still at 80 tell a server that clamps to 75 about
                // 80 again, once per round trip, for as long as it stayed there.
                if self.track.as_ref().is_some_and(|d| !d.holding || self.session.node(d.track.node).is_none()) {
                    self.track = None;
                }
                self.forget_released();
                // A `SetText` on a field the person is editing is the server
                // saying what that field now holds, and the client's buffer
                // has to agree — otherwise a composer that the handler
                // emptied on send goes on showing the message that was just
                // sent, because the local edit outlived the text under it.
                //
                // There is no race to lose here: the server only emits
                // `SetText` when its own value changed, and it never learns
                // a keystroke it was not told about.
                for op in &after {
                    if let eui_proto::Op::SetText { node, text } = op {
                        let value = match text {
                            eui_proto::TextRef::Inline(t) => t.clone(),
                            eui_proto::TextRef::Atom(a) => self.session.atom(*a).unwrap_or("").to_owned(),
                        };
                        if let Some(ix) = self.session.lookup(*node) {
                            self.reseed_edit(ix, value);
                        }
                    }
                }
                self.acked = seq;
                for op in &after {
                    if let eui_proto::Op::ScrollTo { node, x, y } = op {
                        trace(|| format!("batch asked {node} to {x},{y}"));
                        self.scroll_asked.push(*node);
                    }
                }
                for op in &after {
                    if let eui_proto::Op::Notify { title, body, tag } = op {
                        self.note(title, body, tag);
                    }
                }
                let mut out = vec![Frame::Ack { seq }];
                // A `Focus` op focuses the way the keyboard does, ring included.
                if after.iter().any(|o| matches!(o, eui_proto::Op::Focus { .. })) {
                    if let Some(ix) = self.session.focused() {
                        out.extend(self.set_focus(Some(ix), true));
                    }
                } else {
                    out.extend(self.take_autofocus());
                }
                out
            }
            Err(e) if self.resyncing => {
                // The fresh tree is refused too: nothing the server sends
                // again will pass, so say why and stop instead of asking
                // forever. A tree past the client's limits is the usual cause.
                let message = format!("the resynced tree was refused: {e}");
                eprintln!("eui: {message}; closing");
                self.closed = Some(Close::Protocol("resync refused"));
                vec![Frame::Error { code: 102, message }]
            }
            Err(e) => {
                // Recoverable by design: discard, ask for a fresh tree, rebuild.
                // Not an `Error` frame — that would end the session on both
                // sides, which is the opposite of what a resync is for.
                eprintln!("eui: batch {seq} rejected ({e}); resyncing");
                self.resyncing = true;
                self.invalidate();
                vec![Frame::Resync]
            }
        }
    }

    fn invalidate(&mut self) {
        self.layout_valid = false;
        self.scroll_only = false;
        self.redraw = true;
    }

    /// [`Self::invalidate`], for a scroll offset that moved and nothing else.
    /// Only a layout that was current can be carried to the new offset; one
    /// already owed for another reason stays owed for it.
    fn invalidate_scroll(&mut self) {
        if self.layout_valid {
            self.scroll_only = true;
        }
        self.layout_valid = false;
        self.redraw = true;
    }

    /// Which accessibility tree the last paint left: equal serials, equal
    /// trees. Never zero.
    pub fn access_serial(&self) -> u64 {
        self.access_serial
    }

    /// Device px per logical px: the display's density, times the window's
    /// zoom where it has one.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Which palette this session is in.
    ///
    /// The viewer may have chosen it through the application's own control
    /// — `theme.toggle()` in a local handler — and a window that draws
    /// anything of its own behind this session has to know, or it draws it
    /// in the palette nobody asked for.
    pub fn mode(&self) -> ThemeMode {
        self.viewer.mode
    }

    /// Focus `ix` as the keyboard would — ring shown — for an assistive
    /// technology's Focus action.
    pub fn focus_node(&mut self, ix: NodeIx) -> Vec<Frame> {
        self.touched = true;
        self.ensure_layout();
        if self.focus_order().contains(&ix) {
            self.set_focus(Some(ix), true)
        } else {
            Vec::new()
        }
    }

    /// 03 §6: what an assistive technology asked for. `0` focus, `1` click,
    /// `2` move before, `3` move after — and the two moves are the keyboard's
    /// `Ctrl` with an arrow, which is what keeps the ceiling rule true.
    pub fn access_act(&mut self, ix: NodeIx, action: u8) -> Vec<Frame> {
        match action {
            1 => self.activate_node(ix),
            2 | 3 => {
                let mut out = self.focus_node(ix);
                out.extend(self.move_once(ix, if action == 2 { -1 } else { 1 }));
                out
            }
            _ => self.focus_node(ix),
        }
    }

    /// Focus and press `ix`, as Tab then Enter would — an assistive
    /// technology's Click action. Nothing a keyboard could not do.
    pub fn activate_node(&mut self, ix: NodeIx) -> Vec<Frame> {
        self.touched = true;
        let mut out = self.focus_node(ix);
        if self.focused == Some(ix) && !self.is_editable(ix) {
            out.extend(self.activate(ix));
        }
        out
    }

    /// A role's colour under the viewer's current theme, `0xRRGGBBAA`.
    pub fn theme_color(&self, role: eui_theme::Role) -> u32 {
        self.resolved.color(role)
    }

    // --------------------------------------------------------------- input

    /// Feed input; returns event frames to send.
    pub fn input(&mut self, input: Input) -> Vec<Frame> {
        self.input_at(input, Instant::now())
    }

    /// [`Self::input`] with the clock named rather than read.
    ///
    /// A stroke is a shape in time — how far the finger went and how long it
    /// took — so a test of one has to be able to say when each sample
    /// happened. Sleeping between them instead makes the test a race with
    /// the machine it runs on, and it is a race that loses: the fling test
    /// did exactly that and went red on a loaded CI runner, where the sleeps
    /// stretched past the pause that means a finger was held rather than
    /// thrown.
    ///
    /// Nothing in the client calls this; `input` is what a window uses, and
    /// it reads the wall clock as it always did.
    pub fn input_at(&mut self, input: Input, now: Instant) -> Vec<Frame> {
        self.now = now;
        // A move is the one input that usually changes nothing: the pointer
        // crosses a node it is already over, a thousand times a second on a
        // gaming mouse. Marking the driver touched for each one made every
        // frame of a page with a spinner a full layout and paint, pushed
        // across the worker pipe whole, for as long as the mouse moved. So a
        // move counts only when it did something the list could show.
        if let Input::PointerMove(x, y) = input {
            let before = (self.pointer.over, self.pointer.over_scrollbar);
            let out = self.pointer_move(x, y);
            if self.moved_anything(before, &out) {
                self.touched = true;
            }
            return out;
        }
        self.touched = true;
        match input {
            Input::Back => self.go_back(),
            Input::Resized(w, h, scale) => {
                let rescaled = (self.scale - scale).abs() > f32::EPSILON;
                self.window_h = h;
                // A window that got shorter for the keyboard itself reports
                // no covering, so this takes nothing off; one that did not
                // has the covering applied over whatever size it now is.
                self.size = Size::new(w, (h - self.covered).max(0.0));
                self.scale = scale;
                // A new size is not new text. What a node measures depends
                // on the constraints it was given, and those are in the
                // memo's key, so a width that changed brings its own key
                // and one that did not keeps its answer -- a window
                // dragged wider re-measures what the width reaches and
                // leaves the rest. A new *scale* is another matter: the
                // glyphs are rasterised afresh, so nothing may be kept.
                if rescaled {
                    self.layout.invalidate_all();
                    self.paint_cache.clear();
                    // And the glyphs themselves, which are packed under the
                    // scale they were rasterised at. Kept, they would be
                    // one sheet of dead coverage per zoom level a page has
                    // been through, until the sheet fills and the next
                    // glyph is drawn as nothing.
                    self.atlas.clear();
                }
                self.invalidate();
                // The clock this input arrived on, not a fresh reading of
                // the wall: `input_at` exists so that a test can say when.
                // At the next paint when nothing went for a period, else a
                // period after the last one; armed once and left alone by
                // the steps after it, because the frame says whatever size
                // the window has when it goes (01 §3).
                let now = self.now;
                if self.viewport_due.is_none() {
                    let due = self.viewport_sent.map(|at| at + VIEWPORT_EVERY).filter(|at| *at > now).unwrap_or(now);
                    self.viewport_due = Some(due);
                    self.next_due = Some(self.next_due.map_or(due, |d| d.min(due)));
                }
                Vec::new()
            }
            Input::Covered(px) => self.set_covered(px),
            Input::Midi(messages) => self.midi(&messages),
            Input::Mode(mode) => self.set_mode(mode),
            // Handled above, where it can decide whether it touched anything.
            Input::PointerMove(x, y) => self.pointer_move(x, y),
            Input::PointerDown(button) => self.pointer_down(button),
            Input::PointerUp(button) => self.pointer_up(button),
            Input::Wheel(dx, dy) => self.wheel(dx, dy),
            Input::WheelStep(lines_x, lines_y) => self.wheel_step(lines_x, lines_y),
            Input::TouchDown(id, x, y) => self.touch_down(id, x, y),
            Input::TouchMove(id, x, y) => self.touch_move(id, x, y),
            Input::TouchUp(id, x, y) => self.touch_up(id, x, y),
            Input::TouchCancel(id) => self.touch_cancel(id),
            Input::Text(t) => self.text_input(&t),
            Input::ImePreedit(t) => {
                self.preedit(t);
                Vec::new()
            }
            Input::ImeCommit(t) => {
                self.preedit(String::new());
                self.text_input(&t)
            }
            Input::Paste(t) => self.paste(&t),
            Input::Key { key, modifiers, down } => self.key(&key, modifiers, down),
            Input::PointerOut => self.clear_hover(),
            Input::Refocused => {
                self.in_front = true;
                // Focus was dropped when the window lost the input, and
                // nothing put it back: a window that had been away
                // answered no key at all until something in it was
                // clicked, because with no focused node there is no path
                // to dispatch along (06 §2). That is most visible under a
                // compositor where focus follows the pointer, and it hits
                // every application whose shortcuts live on a `key_down`
                // at the root.
                //
                // So the node that had it gets it back, if it is still
                // there; failing that, `autofocus` is asked, which is the
                // same question the tree answers when it first arrives.
                // The ring stays off — this is a window coming back, not
                // someone tabbing — and if neither applies, nothing
                // changes and the behaviour is what it was.
                if self.focused.is_none() {
                    if let Some(back) = self.refocus.take() {
                        if self.session.node(back).is_some() {
                            return self.set_focus(Some(back), false);
                        }
                    }
                    return self.take_autofocus();
                }
                Vec::new()
            }
            Input::Unfocused => {
                // 06 §3: nothing about where the machine is while the
                // window is not the one being used. The fix is kept —
                // coming back should not cost a cold start — but no node
                // hears it, and `wants_location` goes false so the window
                // can put the radio away.
                self.in_front = false;
                // Whatever the window has lost the input to, it is not
                // holding a finger any more. The contact is forgotten here
                // rather than by a `TouchCancel`, because the window cannot
                // name the contact it never saw an id for — it only knows
                // that the input is gone.
                self.touch.end();
                // 06 §6.1 step 5: a window that loses the input has lost the
                // hand with it, and a drag it cannot see the end of must not
                // be left open.
                let mut out = self.finish_drag(true);
                out.extend(self.track_cancel());
                // Focus is dropped while the window is not the one being
                // used, but where it *was* is remembered: coming back
                // should not cost the keyboard.
                self.refocus = self.focused;
                out.extend(self.set_focus(None, false));
                if let Some(pressed) = self.pointer.pressed_on.take() {
                    let (x, y) = (self.pointer.x, self.pointer.y);
                    let payload = self.button_payload(pressed, EventKind::PointerUp, x, y, 0);
                    out.extend(self.emit(pressed, EventKind::PointerUp, payload));
                }
                out
            }
        }
    }

    /// Whether a pointer move just handled could make the next paint differ
    /// from the last: it emitted something (a local handler may have run),
    /// the tree or the layout changed, a repaint was asked for (a panel
    /// following the hand, a thumb), what the pointer is over changed, or a
    /// gesture is in flight — a press, a drag, a thumb — whose frames are
    /// the paint's to make. Anything else is the pointer crossing a node it
    /// was already over, and the last list is still the frame.
    fn moved_anything(&self, before: (Option<NodeIx>, Option<NodeIx>), out: &[Frame]) -> bool {
        !out.is_empty()
            || self.redraw
            || !self.layout_valid
            || self.session.is_dirty()
            || self.pointer.hover_pending
            || (self.pointer.over, self.pointer.over_scrollbar) != before
            || self.pointer.pressed_on.is_some()
            || self.pointer.drag.is_some()
            || self.pointer.dragging_thumb.is_some()
            || self.pointer.coalesced_move.is_some()
    }

    fn ensure_layout(&mut self) {
        if !self.layout_valid {
            let mut measurer = Measurer {
                text: &mut self.text,
                assets: &self.assets,
                videos: &self.video_sizes,
                #[cfg(feature = "score")]
                scores: &mut self.scores,
            };
            // The layout places a `position: pointer` panel where the hand is,
            // so it has to be told where that is before it walks — a chip shown
            // by the same hover that moved the pointer would otherwise land at
            // the origin for one frame.
            self.layout.set_pointer(self.pointer.inside.then_some((self.pointer.x, self.pointer.y)));
            self.layout.set_carrying(self.pointer.drag.is_some_and(|d| d.grabbed));
            // 04 §7: a scroll moves boxes and measures nothing, so when it is
            // all that happened the boxes are moved and the tree is not
            // placed again — unless the layout finds more than a scroll.
            let carried = std::mem::take(&mut self.scroll_only) && self.layout.scroll(&self.session, self.size);
            if !carried {
                self.layout.compute(&mut Env { session: &self.session, theme: &self.resolved, text: &mut measurer }, self.size);
                if !self.find.query.is_empty() {
                    self.recompute_find();
                }
            }
            self.layout_valid = true;
            self.relayouts = self.relayouts.saturating_add(1);
        }
        self.settle_scrolls();
    }

    /// Bring every offset a `ScrollTo` set inside the content it names, now
    /// that there is a layout to measure it against. `max_y` is the same
    /// number the wheel and the arrow keys are held to.
    fn settle_scrolls(&mut self) {
        if self.scroll_asked.is_empty() {
            return;
        }
        for id in std::mem::take(&mut self.scroll_asked) {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            let (Some(view), Some(content)) = (self.layout.rect(ix), self.layout.content_size(ix)) else {
                continue;
            };
            let (max_x, max_y) = ((content.w - view.w).max(0.0) as i64, (content.h - view.h).max(0.0) as i64);
            let (x, y) = self.session.node(ix).map_or((0, 0), |n| n.scroll);
            let (cx, cy) = (x.clamp(0, max_x), y.clamp(0, max_y));
            if (cx, cy) != (x, y) {
                self.session.set_scroll(ix, cx, cy);
                self.invalidate();
            }
        }
    }

    /// The window keeps a handful of chords for itself, and one of them —
    /// `Alt+←`, going back — is a key an application may mean something
    /// by: a terminal walks its tabs with it, an editor its history. 03
    /// §3.1 already decides who wins, and this is how the window can ask
    /// before it takes one: a page that claimed the key gets it, a page
    /// that did not leaves the chord to the shell around it.
    pub fn claims(&self, key: &str) -> bool {
        self.focused.is_some_and(|f| self.key_claim(f, key) == Claim::Claimed)
    }

    /// The pointer's shape over what it is on: the nearest ancestor's
    /// `cursor` style if any names one, else a text beam over an editable
    /// node, else a hand over anything with a `click` handler, else the
    /// arrow — and always the arrow on a scrollbar.
    pub fn cursor(&self) -> Cursor {
        // A hover that has not been settled yet knows nothing about what the
        // pointer is over: its index may name a node the last batch
        // released. `Default` would be an answer, and the wrong one — the
        // window would draw the arrow for exactly the frame between a batch
        // and the paint after it, so a beam over a field flickered on every
        // update of a page that updates. The honest answer is the last one
        // worked out, because the pointer has not moved since.
        if self.pointer.hover_pending {
            return self.last_cursor;
        }
        if self.pointer.dragging_thumb.is_some() || self.pointer.over_scrollbar.is_some() {
            return Cursor::Default;
        }
        // 03 §3: while a drag is live the shape is `grabbing`, over
        // everything — the hand is holding something wherever it happens to
        // be, and what it is over says nothing about that.
        if self.pointer.drag.is_some_and(|d| d.grabbed) {
            return Cursor::Grabbing;
        }
        let Some(over) = self.pointer.over else {
            return Cursor::Default;
        };
        let mut cur = Some(over);
        let mut first = true;
        while let Some(ix) = cur {
            let Some(node) = self.session.node(ix) else {
                // Unreachable: the hover is re-anchored by name on every
                // batch, so what it holds is a live index or nothing at all.
                // If this ever prints, something releases nodes without going
                // through `apply`, `apply_region` or `start_over` — and the
                // arrow it answers below is the flicker this is here to name.
                trace(|| format!("cursor: node {ix:?} under the pointer is a freed slot"));
                break;
            };
            let styled = self.session.style_of(ix).cursor;
            if styled != Cursor::Default {
                return styled;
            }
            if first && self.is_editable(ix) {
                return Cursor::Text;
            }
            // 03 §3: `grab` over a thing that can be picked up, ahead of the
            // hand a `click` would draw — a draggable row is usually both, and
            // what the pointer is about to do to it is pick it up.
            if self.session.atoms().drag.is_some_and(|a| node.prop(a).is_some_and(|v| !matches!(v, Value::Bool(false)))) {
                return Cursor::Grab;
            }
            if node.handler(EventKind::Click).is_some() {
                return Cursor::Pointer;
            }
            first = false;
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        Cursor::Default
    }

    /// The viewer's palette mode changed — from the window, or from a local
    /// handler's `theme` statement: styles re-resolve, everything relays
    /// out, and the server learns the new viewport.
    fn set_mode(&mut self, mode: ThemeMode) -> Vec<Frame> {
        if self.viewer.mode == mode {
            return Vec::new();
        }
        self.viewer.mode = mode;
        self.resolve_theme();
        self.layout.invalidate_all();
        self.paint_cache.clear();
        self.invalidate();
        vec![Frame::Viewport(self.viewport())]
    }

    /// Spec 05 §5: the viewer's desktop palette, followed. `mode` is the
    /// palette's own light/dark, which the viewer takes; `colors` its values
    /// by role, applied in that mode — the other mode is the theme's own,
    /// so the application's light/dark switch still does something. Both
    /// empty means the desktop has none and the theme's colours return.
    pub fn set_desktop_theme(&mut self, mode: Option<ThemeMode>, colors: Vec<(eui_theme::Role, u32)>) -> Vec<Frame> {
        self.touched = true;
        let same = self.desktop_colors == colors && self.desktop_mode == mode && mode.is_none_or(|m| m == self.viewer.mode);
        if same {
            return Vec::new();
        }
        self.desktop_colors = colors;
        self.desktop_mode = mode;
        let mode_changed = mode.is_some_and(|m| m != self.viewer.mode);
        if let Some(m) = mode {
            self.viewer.mode = m;
        }
        self.resolve_theme();
        self.layout.invalidate_all();
        self.paint_cache.clear();
        self.invalidate();
        if mode_changed {
            vec![Frame::Viewport(self.viewport())]
        } else {
            Vec::new()
        }
    }

    /// Resolve the theme for the viewer, the desktop's colours on top when
    /// the viewer is in the desktop's mode.
    fn resolve_theme(&mut self) {
        self.resolved = self.theme.resolve(self.viewer);
        if self.desktop_mode == Some(self.viewer.mode) {
            self.resolved.apply_overrides(&self.desktop_colors);
        }
    }

    /// Spec 04 §7.1: for every windowed list laid out this frame, the rows
    /// in view plus a viewport of margin; emitted as `window` when the
    /// range differs from the one last reported for that node.
    fn window_events(&mut self) -> Vec<Frame> {
        let lists = self.layout.windowed_lists().to_vec();
        if lists.is_empty() && self.windows.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = Vec::with_capacity(lists.len());
        for ix in lists {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            let (id, sy) = (node.id, node.scroll.1 as f32);
            let Some(range) = self.layout.row_window(ix, sy) else {
                continue;
            };
            seen.push(id);
            if self.windows.get(&id) == Some(&range) {
                continue;
            }
            self.windows.insert(id, range);
            out.extend(self.emit(ix, EventKind::Window, Value::List(vec![Value::Int(i64::from(range.0)), Value::Int(i64::from(range.1))])));
        }
        self.windows.retain(|id, _| seen.contains(id));
        out
    }

    /// Spec 06 §2: every node that asked for `resize` and whose laid-out box
    /// is a different size than the one last reported for it.
    ///
    /// Size only. A node pushed sideways by a sibling is the same node at the
    /// same size and has nothing to say, and reporting a move as a resize
    /// would make a list that scrolls into a storm of events.
    fn resize_events(&mut self) -> Vec<Frame> {
        if self.resize_watch_stale {
            self.rebuild_resize_watch();
        }
        if self.resize_watch.is_empty() {
            self.sizes.clear();
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = Vec::with_capacity(self.resize_watch.len());
        for ix in std::mem::take(&mut self.resize_watch) {
            let Some(node) = self.session.node(ix) else { continue };
            let id = node.id;
            let Some(r) = self.layout.rect(ix) else { continue };
            seen.push(id);
            let size = (r.w, r.h);
            match self.sizes.insert(id, size) {
                // First sight of this node. Recorded, and silent: §2 says a
                // size that was never anything else has not changed.
                None => {}
                Some(was) if was == size => {}
                Some(_) => {
                    out.extend(self.emit(ix, EventKind::Resize, Value::List(vec![Value::Float(f64::from(size.0)), Value::Float(f64::from(size.1))])));
                }
            }
            self.resize_watch.push(ix);
        }
        self.sizes.retain(|id, _| seen.contains(id));
        out
    }

    /// Walk the tree for the nodes holding a `resize` handler. Called when
    /// the tree has changed under us, never per frame.
    fn rebuild_resize_watch(&mut self) {
        self.resize_watch.clear();
        self.paired_watch.clear();
        self.track_watch.clear();
        self.resize_watch_stale = false;
        let Some(root) = self.session.root() else { return };
        let track = self.session.atoms().track;
        for ix in self.session.preorder(root) {
            // 03 §3.4, in the same walk again: the tracks `place_tracks`
            // lays out on every real paint.
            if track.is_some_and(|a| self.session.node(ix).is_some_and(|n| n.prop(a).is_some())) {
                self.track_watch.push(ix);
            }
            if self.session.handler(ix, EventKind::Resize).is_some() {
                self.resize_watch.push(ix);
            }
            // 03 §5.3, in the same walk: a node that pairs has to have its
            // box remembered every frame, and finding it here costs the
            // second list nothing.
            if self.session.node(ix).is_some_and(|n| n.key != 0) && self.session.style_of(ix).motion == eui_proto::Motion::Paired {
                self.paired_watch.push(ix);
            }
        }
    }

    /// Spec 04 §7.1, while the view is moving: for each windowed list whose
    /// rows within half a viewport of the view are not all among those last
    /// asked for, ask for the full window around it now — at most once per
    /// [`WINDOW_OUTRUN`]. The range is recorded as asked, so the settle that
    /// follows the drag repeats nothing.
    fn window_outrun_events(&mut self, now: Instant) -> Vec<Frame> {
        if self.outrun_at.is_some_and(|t| now.saturating_duration_since(t) < WINDOW_OUTRUN) {
            return Vec::new();
        }
        let lists = self.layout.windowed_lists().to_vec();
        let mut out = Vec::new();
        for ix in lists {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            let (id, sy) = (node.id, node.scroll.1 as f32);
            let Some(near) = self.layout.row_span(ix, sy, 0.5, 0.5) else {
                continue;
            };
            if self.windows.get(&id).is_some_and(|(a, b)| near.0 >= *a && near.1 <= *b) {
                continue;
            }
            let Some(range) = self.layout.row_window(ix, sy) else {
                continue;
            };
            self.windows.insert(id, range);
            self.outrun_at = Some(now);
            out.extend(self.emit(ix, EventKind::Window, Value::List(vec![Value::Int(i64::from(range.0)), Value::Int(i64::from(range.1))])));
        }
        out
    }

    /// How many frames were answered from the last list rather than
    /// painted.
    pub fn spin_repeats(&self) -> u64 {
        self.spin_repeats
    }

    /// How many layouts were computed so far.
    pub fn relayouts(&self) -> u64 {
        self.relayouts
    }

    /// How old the list last handed out is, in seconds: its own clock
    /// starts at the paint that produced it, and the vertex stage animates
    /// from there (03 §5). Zero until something was painted.
    pub fn list_age(&self, now: Instant) -> f32 {
        self.cached.as_ref().map_or(0.0, |c| now.saturating_duration_since(c.painted_at).as_secs_f32())
    }

    /// Frames a paint produced — a scroll that landed reports its offset —
    /// for the window to send after drawing.
    pub fn take_pending(&mut self) -> Vec<Frame> {
        std::mem::take(&mut self.pending)
    }

    /// The frames an island's own socket owes, each with the owner that owes
    /// it (01 §2.7). Empty for every page that has no island, which is
    /// almost all of them.
    pub fn take_island_pending(&mut self) -> Vec<(u16, Frame)> {
        std::mem::take(&mut self.island_out)
    }

    /// The atlases, for the renderer's upload.
    pub fn atlases_mut(&mut self) -> (&mut Atlas, &mut ImageAtlas) {
        (&mut self.atlas, &mut self.images)
    }

    /// The node under the pointer, if any.
    pub fn hovered(&self) -> Option<NodeIx> {
        self.pointer.over
    }

    /// The focused node, if any.
    pub fn focused(&self) -> Option<NodeIx> {
        self.focused
    }
}

/// Layout's view of text and assets: shaping from the text engine, image
/// sizes from the store. An image not yet fetched has no size, and gets one
/// the moment it arrives.
struct Measurer<'a> {
    text: &'a mut TextEngine,
    assets: &'a AssetStore,
    videos: &'a HashMap<Hash, (f32, f32)>,
    #[cfg(feature = "score")]
    scores: &'a mut crate::score::Scores,
}

impl TextMeasurer for Measurer<'_> {
    fn measure(&mut self, text: &str, font: FontSpec, max_width: Option<f32>, line_clamp: u8) -> TextMetrics {
        self.text.measure(text, font, max_width, line_clamp)
    }
    fn asset_size(&mut self, hash: &[u8; 32]) -> Option<(f32, f32)> {
        self.assets
            .size(hash)
            .map(|(w, h)| (w as f32, h as f32))
            // A video is measured by its frame, which no image store holds.
            .or_else(|| self.videos.get(hash).copied())
    }
    fn score_height(&mut self, score: &eui_tree::ScoreProps<'_>, width: f32) -> f32 {
        #[cfg(feature = "score")]
        {
            self.scores.engraving(score, width).height(score.page_index)
        }
        #[cfg(not(feature = "score"))]
        {
            let _ = (score, width);
            0.0
        }
    }
}
