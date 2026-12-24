//! The session driver: everything the client does that is not a window or a
//! socket. Frames in, frames out; input in, events out; a draw list when
//! asked. Pure enough to be tested without a display or a network.

mod devtools;

use crate::time::{Duration, Instant};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
struct ScoreEdits {
    /// Each item touched, and its heads as they were at the last report.
    #[cfg_attr(not(feature = "score"), allow(dead_code))]
    base: std::collections::BTreeMap<usize, Vec<(i64, i64)>>,
    /// The source as the client last wrote it: what a server's `src` is
    /// compared with to tell that it has replaced it.
    src: String,
}

/// A hold on a score's selected note (03 §1.4): what was pressed, and where
/// the hand has gone since the last frame.
#[cfg(feature = "score")]
#[derive(Debug, Clone)]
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
    item: eui_score::edit::Item,
    /// Its head nearest the line pressed: the one that moves.
    head: usize,
}

#[cfg(not(feature = "score"))]
#[derive(Debug, Clone)]
struct ScoreDrag {
    #[allow(dead_code)]
    at: Option<(f32, f32)>,
}

/// Notes a score played on an `audio` node in place of the server's.
#[derive(Debug)]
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
#[cfg_attr(not(feature = "score"), allow(dead_code))]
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

fn prev_char(s: &str, at: usize) -> usize {
    s[..at.min(s.len())].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char(s: &str, at: usize) -> usize {
    let at = at.min(s.len());
    s[at..].chars().next().map_or(at, |c| at.saturating_add(c.len_utf8()))
}

/// The start of the word before `at`: back over spaces, then over the word.
fn word_left(s: &str, at: usize) -> usize {
    let mut i = at.min(s.len());
    while i > 0 && s[..i].ends_with(char::is_whitespace) {
        i = prev_char(s, i);
    }
    while i > 0 && !s[..i].ends_with(char::is_whitespace) {
        i = prev_char(s, i);
    }
    i
}

/// The end of the word after `at`: over the word, then over the spaces.
fn word_right(s: &str, at: usize) -> usize {
    let mut i = at.min(s.len());
    while i < s.len() && !s[i..].starts_with(char::is_whitespace) {
        i = next_char(s, i);
    }
    while i < s.len() && s[i..].starts_with(char::is_whitespace) {
        i = next_char(s, i);
    }
    i
}

/// The start and end of the line holding `at`.
fn line_bounds(s: &str, at: usize) -> (usize, usize) {
    let at = at.min(s.len());
    let start = s[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = s[at..].find('\n').map_or(s.len(), |i| at + i);
    (start, end)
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
    /// Clipping and culling depend on the target even when layout is unchanged.
    target: (u32, u32),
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
    recorder: Option<Box<devtools::Recorder>>,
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
    scores: crate::score::Scores,
    /// Spec 03 §1.5: the formulas of the session's `math` nodes, set here
    /// and not on the server.
    maths: crate::math::Maths,
    /// What each formula's paths were built from — the formula and its
    /// colour — so a frame that changed neither builds nothing.
    math_painted: HashMap<u32, (usize, u64)>,
    /// Each score's page as the painter draws it, by node id, and each
    /// formula's paths (03 §1.5) the same way.
    score_paint: Vec<(u32, Arc<Vec<Value>>)>,
    /// What each of those was built from — the engraving, the page and what
    /// colours it — so a frame that changed none of it builds nothing.
    score_painted: HashMap<u32, (u64, usize, u64)>,
    /// Spec 06 §1.5: the engraving each score last reported in
    /// `score_info`, by node id, so each is reported once.
    score_infos: HashMap<u32, u64>,
    /// 03 §1.4, protocol 10: what each score the client edits has changed
    /// and not yet reported, by owner and node id.
    score_edits: HashMap<(u16, u32), ScoreEdits>,
    /// When those settle (06 §2: `edit_after` after the last edit).
    score_edit_due: Option<Instant>,
    /// The head each score's arrows move, by owner and node id: the item,
    /// and the pitch of the head last pressed or moved in it (03 §1.4).
    score_heads: HashMap<(u16, u32), (usize, i64)>,
    /// The modifier keys held, as the key events left them (06 §1 bits):
    /// a pointer event carries none, and a drag with Shift moves by
    /// semitones.
    held: u32,
    /// Notes an edited score played on an `audio` node, by its id, until
    /// the server plays one of its own there (03 §1.4 `voice`).
    local_notes: HashMap<u32, LocalNotes>,
    /// The `notes_seq` the last of those was given: counted down from -1,
    /// so it is never one a server sent.
    #[cfg_attr(not(feature = "score"), allow(dead_code))]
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
    movies: HashMap<Hash, Option<Arc<eui_video::Movie>>>,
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
    mixer: eui_audio::Mixer,
    ///
    /// Held only while an `audio` node names the hash. The mixer let go of
    /// a source when its node went, and this map did not: a playlist kept
    /// every track it had played, decoded, for the life of the tab.
    sounds: HashMap<Hash, Option<Arc<eui_audio::Sound>>>,
    /// What all the sounds and all the pictures held may weigh together:
    /// [`MAX_SOUND_BYTES`] and [`MAX_MOVIE_BYTES`], lowered only by tests.
    sound_budget: usize,
    movie_budget: usize,
    /// The `position` prop each video node last carried, for the same
    /// reason as the audio one.
    video_at: HashMap<u32, i64>,
    /// The `position` prop each audio node last carried: a seek happens
    /// when the value changes, not on every render.
    audio_at: HashMap<u32, i64>,
    /// The asset each sounding node was loaded from. A node keeps its id
    /// when its `src` changes — a tracker renders a new wav into the same
    /// node — and without this the mixer would go on playing the first
    /// sound it was ever given. Beside the asset, the key its sound was
    /// decoded under: a MIDI file played with a bank is another sound than
    /// the same file on the client's own voices (03 §7).
    audio_src: HashMap<u32, (Hash, Hash)>,
    /// SoundFont banks by the hash of their parts' hashes, `None` once one
    /// would not load — the client's own voices play instead (03 §7).
    banks: HashMap<Hash, Option<Arc<eui_audio::midi::Bank>>>,
    /// The MIDI files written from nodes' `notes`, by their hash: what
    /// the decoder is handed in place of a fetched asset.
    note_files: HashMap<Hash, Arc<Vec<u8>>>,
    /// The `notes_seq` each node last played: `notes` play when it
    /// changes, as a seek happens when `position` does.
    audio_seq: HashMap<u32, i64>,
    /// The tree changed, so the audio nodes must be looked at again.
    audio_dirty: bool,
    /// When `time_update` was last sent, for the rate limit of 03 §7.
    /// `level` rides the same clock rather than bringing one of its own.
    audio_reported: Option<Instant>,
    /// The last `level` sent for a node. A meter that has not moved costs
    /// nothing, and a sound that stopped still gets its one last zero.
    audio_level: HashMap<u32, (i64, i64)>,
    /// The viewer's desktop palette by role, on top of the theme (05 §5),
    /// and the mode it is for: in the other mode the theme's own colours
    /// show, so a light/dark switch still switches something.
    desktop_colors: Vec<(eui_theme::Role, u32)>,
    desktop_mode: Option<ThemeMode>,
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
        let mut driver = Self::unrecorded(w, h, scale, granted);
        if std::env::var("EUI_DEVTOOLS").as_deref() == Ok("1") {
            driver.recorder = Some(Box::new(devtools::Recorder::new()));
        }
        driver
    }

    pub(crate) fn unrecorded(w: f32, h: f32, scale: f32, granted: u32) -> Self {
        let theme = Theme::default();
        let viewer = Viewer::default();
        let resolved = theme.resolve(viewer);
        Self {
            recorder: None,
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
            windows: HashMap::new(),
            scores: crate::score::Scores::default(),
            maths: crate::math::Maths::default(),
            math_painted: HashMap::new(),
            score_paint: Vec::new(),
            score_painted: HashMap::new(),
            score_infos: HashMap::new(),
            score_edits: HashMap::new(),
            score_edit_due: None,
            score_heads: HashMap::new(),
            held: 0,
            local_notes: HashMap::new(),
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
            movies: HashMap::new(),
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
            video_clock: None,
            video_due: None,
            viewport_due: None,
            viewport_unanswered: None,
            viewport_sent: None,
            mixer: eui_audio::Mixer::new(48_000),
            sounds: HashMap::new(),
            sound_budget: MAX_SOUND_BYTES,
            movie_budget: MAX_MOVIE_BYTES,
            audio_at: HashMap::new(),
            audio_src: HashMap::new(),
            banks: HashMap::new(),
            note_files: HashMap::new(),
            audio_seq: HashMap::new(),
            video_at: HashMap::new(),
            audio_dirty: false,
            audio_reported: None,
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
            let heard = if node.kind == NodeKind::Audio && self.mixer.playing(node.id) { self.mixer.position_ms(node.id).map(|at| at as i64 - i64::from(self.audio_latency_ms)) } else { None };
            let stamped: Vec<Value> = played
                .iter()
                .map(|m| {
                    let t = heard.unwrap_or(since_epoch) - i64::from(m[0]);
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
        self.scores.engraved
    }

    /// Formulas typeset in this session (03 §1.5): how a test tells a
    /// formula that was redrawn from one that was set again.
    pub fn maths_typeset(&self) -> u64 {
        self.maths.typeset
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
        if let Some(r) = &mut self.recorder {
            r.frame("in", &frame);
        }
        let out = self.handle_frame_inner(frame);
        if let Some(r) = &mut self.recorder {
            r.sent(&out);
        }
        out
    }

    fn handle_frame_inner(&mut self, frame: Frame) -> Vec<Frame> {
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

    // ------------------------------------------------- 01 §2.7, islands

    /// The islands this tree asks for that are not open yet: the node
    /// carrying the prop and the path it names.
    ///
    /// In tree order, so a client that stops at `MAX_ISLANDS` opens the ones
    /// nearest the top of the page. That is an arbitrary rule, but an
    /// arbitrary rule that gives the same answer on every run beats one that
    /// depends on the order a hash map happens to iterate in.
    pub fn islands_wanted(&mut self) -> Vec<(NodeIx, String)> {
        self.sync_islands();
        if self.island_watch_stale {
            self.rebuild_island_watch();
        }
        // An island the tree no longer asks for is closed: its host lost the
        // prop, or names another path now. Its content goes with it — it is
        // the old path's — and so does its slot.
        let gone: Vec<u16> = self.islands.iter().filter(|i| !self.island_watch.iter().any(|(ix, p)| *ix == i.at && *p == i.path)).map(|i| i.owner).collect();
        for owner in gone {
            self.session.close_island(owner);
            self.forget_island(owner);
            self.invalidate();
        }
        if self.island_watch.is_empty() {
            return Vec::new();
        }
        // 01 §2.7: "a client MAY defer opening until the node is first laid
        // out, and SHOULD for one that is not visible — a comment thread
        // below the fold on a page nobody scrolls should cost what the rest
        // of the page costs, which is nothing."
        //
        // Not laid out is not the same as not there: a node the layout has
        // not reached yet has no rect at all, and opening a session for it
        // would be guessing. Both cases wait, and both are asked again on
        // the next pump — a scroll that brings one into view is a frame, and
        // a frame is a pump.
        self.ensure_layout();
        let viewport = Rect::new(0.0, 0.0, self.size.w.max(0.0), self.size.h.max(0.0));
        let open: Vec<NodeIx> = self.islands.iter().map(|i| i.at).collect();
        let watch = self.island_watch.clone();
        watch.into_iter().filter(|(ix, _)| !open.contains(ix)).filter(|(ix, _)| self.layout.rect(*ix).is_some_and(|r| overlaps(r, viewport))).collect()
    }

    /// Is this what 01 §2.7 calls an island's address — an **absolute path
    /// on the same origin**?
    ///
    /// A `MUST`, and not a nicety: a tree that could open a socket elsewhere
    /// would make every page a way to reach any host its reader can reach,
    /// and the tree is the one thing on the page that came from the network.
    ///
    /// `//host/path` is the shape that makes this worth a function. It is a
    /// protocol-relative URL — a different origin — and it starts with a
    /// slash, so the obvious spelling of this check lets it through.
    fn is_same_origin_path(path: &str) -> bool {
        path.starts_with('/') && !path.starts_with("//") && !path.contains('\\') && !path.contains("://")
    }

    fn rebuild_island_watch(&mut self) {
        self.island_watch.clear();
        self.island_watch_stale = false;
        let Some(atom) = self.session.atoms().island else { return };
        let Some(root) = self.session.root() else { return };
        let found: Vec<(NodeIx, String)> = self
            .session
            .preorder(root)
            .filter_map(|ix| {
                let node = self.session.node(ix)?;
                let path = match node.prop(atom)? {
                    Value::Str(s) => s.clone(),
                    Value::Atom(id) => self.session.atom(*id)?.to_owned(),
                    _ => return None,
                };
                Some((ix, path))
            })
            .collect();
        for (ix, path) in found {
            if Self::is_same_origin_path(&path) {
                self.island_watch.push((ix, path));
            } else {
                // Said once, and then the node is left as the page rendered
                // it. A refusal nobody can see is a refusal nobody fixes.
                eprintln!("eui: refusing island {path:?} — an island is an absolute path on this origin (01 §2.7)");
            }
        }
    }

    /// Open an island's session for the node at `ix`. `None` past
    /// `MAX_ISLANDS`, or for a path that is not this origin's.
    ///
    /// The owner it returns is what that island's batches are applied under
    /// and what an event raised inside it is reported with.
    pub fn open_island(&mut self, ix: NodeIx, path: &str) -> Option<u16> {
        if !Self::is_same_origin_path(path) {
            return None;
        }
        let owner = self.session.open_island(ix)?;
        self.islands.push(Island { at: ix, owner, path: path.to_owned(), live: true });
        Some(owner)
    }

    /// The owner already open for `path`, if any.
    ///
    /// 01 §2.7: one session per **distinct path**. Two islands naming the
    /// same path share one; two naming the same component with different
    /// queries do not, because the query is what tells the application which
    /// island it is rendering — so the whole path is the key, query and all.
    pub fn island_for_path(&self, path: &str) -> Option<u16> {
        self.islands.iter().find(|i| i.live && i.path == path).map(|i| i.owner)
    }

    /// How many islands are open, against `MAX_ISLANDS`.
    pub fn islands_open(&self) -> usize {
        self.islands.len()
    }

    /// Apply a batch that arrived on an island's socket.
    pub fn apply_region(&mut self, owner: u16, batch: &Batch) -> Result<(), eui_tree::ApplyError> {
        if let Some(r) = &mut self.recorder {
            r.event(format_args!("in Island {owner} Batch {}", batch.ops.len()));
        }
        let out = self.session.apply_region(owner, batch);
        if out.is_ok() {
            self.invalidate();
            self.island_watch_stale = true;
            self.resize_watch_stale = true;
            self.media_watch_stale = true;
            // An island's batch releases nodes exactly as the page's does,
            // and the pointer may well be standing on one of them.
            self.reanchor_hover();
            let overtaken = self.overtaken_score_edits();
            self.pending.extend(overtaken);
        }
        out
    }

    /// An island's session ended, or could not be opened.
    ///
    /// 01 §2.7: it **leaves the page alone**. The node keeps the children it
    /// has — which, until that session spoke, are the ones the cached render
    /// put there — and nothing else is torn down. A live part failing must
    /// never be able to take a still page with it, so this releases no node,
    /// poisons nothing and does not touch the root: it forgets the island,
    /// and the page carries on being a page.
    ///
    /// It is kept, not forgotten: the content it last showed is drawn with
    /// its tables, so its slot stays until the host goes or stops asking,
    /// and the host is not offered again meanwhile. Forgetting it here used
    /// to have `islands_wanted` offer the host straight back, so a failing
    /// island was redialled on every pump and each attempt took a slot that
    /// never came back — the ninth, on a page open long enough, opened
    /// nothing at all.
    ///
    /// Reported through [`Driver::take_islands_ended`] too, since this is
    /// also how a frame that would not apply ends an island, and the window
    /// holds the socket.
    pub fn island_ended(&mut self, owner: u16) {
        let mut was_live = false;
        for i in self.islands.iter_mut().filter(|i| i.owner == owner) {
            was_live |= i.live;
            i.live = false;
        }
        if was_live {
            self.islands_ended.push(owner);
            self.island_out.retain(|(o, _)| *o != owner);
        }
    }

    /// Islands the driver has ended since the last call, whose sockets the
    /// window must now drop — before it opens another, which may be given
    /// the same owner.
    pub fn take_islands_ended(&mut self) -> Vec<u16> {
        self.sync_islands();
        std::mem::take(&mut self.islands_ended)
    }

    /// Forget the islands the session no longer holds: their host went — a
    /// page `Mount`, a `Replace`, a removal — and took their content and
    /// their slot with it (`Session::prune_sets`).
    fn sync_islands(&mut self) {
        let gone: Vec<u16> = self.islands.iter().filter(|i| !self.session.island_is_open(i.owner)).map(|i| i.owner).collect();
        for owner in gone {
            self.forget_island(owner);
        }
    }

    /// Drop the entry for `owner` and anything still queued for its socket,
    /// and tell the window, if the socket was still open.
    fn forget_island(&mut self, owner: u16) {
        if self.islands.iter().any(|i| i.owner == owner && i.live) {
            self.islands_ended.push(owner);
        }
        self.islands.retain(|i| i.owner != owner);
        self.island_out.retain(|(o, _)| *o != owner);
    }

    /// Which island a node belongs to, or `None` for one of the page's.
    ///
    /// This is how an event raised inside an island goes to **its own**
    /// socket: §2.7 says its ops address its own nodes and its events carry
    /// its own ids, so sending one to the page's server would be naming a
    /// node that server never created.
    pub fn owner_of(&self, ix: NodeIx) -> Option<u16> {
        match self.session.node(ix).map(|n| n.owner) {
            Some(0) | None => None,
            Some(o) => Some(o),
        }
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
        if let Some(r) = &mut self.recorder {
            r.input(&input);
        }
        let out = self.input_at_inner(input, now);
        if let Some(r) = &mut self.recorder {
            r.sent(&out);
        }
        out
    }

    fn input_at_inner(&mut self, input: Input, now: Instant) -> Vec<Frame> {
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
            let mut measurer = Measurer { text: &mut self.text, assets: &self.assets, videos: &self.video_sizes, scores: &mut self.scores, maths: &mut self.maths };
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

    // -------------------------------------------------------------- assets

    /// Hashes the tree needs and the client has not fetched: images'
    /// `src` props, font roles' faces, and chunks defined by hash. The caller
    /// fetches them from the session's origin and calls [`Self::asset_ready`].
    pub fn pending_assets(&mut self) -> Vec<Hash> {
        // Anything whose retry has come round is wanted again. `want` is
        // the only way into the queue, and it refuses what is already
        // held or finally failed, so this cannot ask twice for one that
        // arrived in the meantime.
        if !self.asset_retry.is_empty() {
            let now = self.now;
            let due: Vec<Hash> = self.asset_retry.iter().filter(|(_, at)| *at <= now).map(|(h, _)| *h).collect();
            self.asset_retry.retain(|(_, at)| *at > now);
            for h in due {
                // Still marked wanted from the fetch that failed, which is
                // what spaces the retries: the tree walk below cannot ask
                // for it early. It has to be unmarked now, or `want` takes
                // it for a fetch still in flight — which it did, so every
                // retry scheduled was a no-op and a hash that lost one race
                // sat in limbo for the rest of the session, neither held
                // nor failed nor asked for.
                self.assets.unwant(&h);
                self.assets.want(h);
            }
        }
        // A font role's faces come from the session's tables rather than
        // from the tree: a role is bound once and used by however many
        // styles, and a face nothing happens to reference this frame is
        // still the face the next frame draws in.
        let faces: Vec<Hash> = self.session.fonts().flat_map(|(_, faces)| faces.iter().copied()).collect();
        for h in faces {
            self.assets.want(h);
        }
        // What the grant actually guards is **a program the server wrote**,
        // not the node kind (08 §4). A scene that names no `shader` draws
        // with the client's own module, so nothing third-party is compiled
        // and there is nothing for a person to consent to; its mesh is
        // vertices, checked in the worker like any other asset. A scene that
        // names one is the case the capability exists for, and without the
        // grant the module is not even fetched -- an absent code path rather
        // than a check that fails, which is what 08 §3 asks for.
        let shader_atom = self.session.atoms().shader;
        let font_atom = self.session.atoms().soundfont;
        let modules = self.granted & caps::SCENE != 0;
        if self.media_watch_stale {
            self.rebuild_media_watch();
        }
        let (session, assets) = (&self.session, &mut self.assets);
        for n in self.media_watch.iter().filter_map(|ix| session.node(*ix)) {
            // Checked again: an index in the list may have been released and
            // given to something else since the walk.
            if !matches!(n.kind, NodeKind::Image | NodeKind::Audio | NodeKind::Video | NodeKind::Scene) {
                continue;
            }
            let scene = n.kind == NodeKind::Scene;
            for (a, v) in &n.props {
                // A bank comes in parts, a list of assets (03 §7).
                if let (Value::List(parts), true) = (v, n.kind == NodeKind::Audio && Some(*a) == font_atom) {
                    for part in parts {
                        if let Value::Asset(h) = part {
                            assets.want(*h);
                        }
                    }
                    continue;
                }
                let Value::Asset(h) = v else { continue };
                let module = scene && Some(*a) == shader_atom;
                if !module || modules {
                    assets.want(*h);
                }
            }
        }
        self.assets.take_pending()
    }

    /// Walk the tree for the nodes that can name an asset. Called when a
    /// batch has changed the tree, never per wake or per frame.
    fn rebuild_media_watch(&mut self) {
        self.media_watch.clear();
        self.media_watch_stale = false;
        let Some(root) = self.session.root() else { return };
        let session = &self.session;
        self.media_watch.extend(session.preorder(root).filter(|ix| session.node(*ix).is_some_and(|n| matches!(n.kind, NodeKind::Image | NodeKind::Audio | NodeKind::Video | NodeKind::Scene))));
    }

    /// Pack the pictures this tree needs that the sheet does not hold.
    ///
    /// The sheet is one texture and it fills (`ImageAtlas`); it can now
    /// empty itself to make room, which means a picture that *was* packed
    /// may be gone by the time the next frame wants it. Nothing else would
    /// put it back: an image is packed when its bytes arrive and never
    /// again, and the painter only reads the sheet — it cannot reach the
    /// asset store from there. So the driver checks, once per change,
    /// which pictures the tree names and which of those the sheet is
    /// missing, and packs them from the bytes it already holds. No fetch,
    /// no decode: they are decoded in the store.
    ///
    /// Twice at most. A pass that empties the sheet halfway through drops
    /// what the first half packed, and the second pass puts back whatever
    /// is still wanted. If a single frame needs more pictures than the
    /// sheet can hold at once, it converges on the last ones it packed,
    /// which is the most that can be true.
    fn repack_images(&mut self) {
        if !self.repack {
            return;
        }
        self.repack = false;
        if self.media_watch_stale {
            self.rebuild_media_watch();
        }
        let hashes: Vec<Hash> = self
            .media_watch
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| matches!(n.kind, NodeKind::Image | NodeKind::Video))
            .flat_map(|n| {
                n.props
                    .iter()
                    .filter_map(|(_, v)| match v {
                        Value::Asset(h) => Some(*h),
                        _ => None,
                    })
                    .collect::<Vec<Hash>>()
            })
            .collect();
        if hashes.iter().all(|h| self.images.get(h).is_some()) {
            return;
        }
        for _ in 0..2 {
            for h in &hashes {
                if self.images.get(h).is_some() {
                    continue;
                }
                // Already the size the sheet takes: the store keeps a
                // picture shrunk (`assets::Decoded`).
                let Some(img) = self.assets.image(h) else {
                    continue;
                };
                self.images.insert(*h, img.width, img.height, &img.rgba);
            }
            if hashes.iter().all(|h| self.images.get(h).is_some()) {
                break;
            }
        }
    }

    /// Deliver verified bytes for a hash. Images are decoded and packed for
    /// the renderer; the tree is relaid out because an image now has a size.
    pub fn asset_ready(&mut self, hash: Hash, bytes: Vec<u8>) {
        self.touched = true;
        // Its count of failures is spent: `asset_tries` holds only what is
        // still owed another go, or it grows by every hash that ever lost a
        // race.
        self.asset_tries.remove(&hash);
        // A scene's two assets are checked here, in the worker, and only
        // what passes is handed on. This is the division 08 §10 asks for:
        // the parse that meets bytes a server chose happens under seccomp,
        // and the window receives a mesh whose indices are already known to
        // be in range and a module that has already passed the verifier.
        //
        // The window will parse the WGSL again -- wgpu's front end is naga
        // too -- and that duplication is deliberate: it means a worker that
        // has been taken over cannot mark a module verified that is not.
        if crate::mesh::looks_like_mesh(&bytes) {
            match crate::mesh::decode(&bytes) {
                Ok(m) => self.scene_assets.push((hash, SceneAsset::Mesh(m))),
                Err(e) => self.assets.fail(hash, e.to_string()),
            }
        } else if eui_shader::looks_like_shader(&bytes) {
            match eui_shader::verify_asset(&bytes) {
                Ok((_, source)) => self.scene_assets.push((hash, SceneAsset::Shader(source.to_owned()))),
                // The reason is kept for the blank page and the log. It is
                // never sent back: a compiler's diagnostic names the
                // compiler, and through it the machine (08 §8).
                Err(e) => self.assets.fail(hash, e.to_string()),
            }
        }
        let bytes = self.assets.hold(hash, bytes);
        // A picture is decoded off this thread and lands at the next tick
        // or paint ([`Self::take_decoded`]); a sound or a moving picture is
        // handed over the first time a node asks for it, from the sync.
        if crate::assets::looks_like_image(&bytes) {
            self.decoder.submit(hash, Arc::clone(&bytes), crate::decode::Work::Image);
        }
        self.load_font(hash);
        // It may be a sound or a picture a node is waiting for.
        self.audio_dirty = true;
        self.video_dirty = true;
        self.fit_store();
        self.invalidate();
    }

    /// Collect what the decode threads finished and put it where it goes:
    /// a picture into the store and the sheet, a sound beside the mixer, a
    /// moving picture beside its players. The nodes that name what landed
    /// are marked for layout — only those: a picture that arrives changes
    /// the size of the nodes that show it, and nothing else measures
    /// differently for it. Returns whether anything landed.
    ///
    /// It used to be `invalidate_all` and a cleared paint cache, for every
    /// asset and every moving picture: a page of thumbnails re-measured
    /// every node on the page once per thumbnail.
    fn take_decoded(&mut self) -> bool {
        let done = self.decoder.take();
        self.land(done)
    }

    /// Wait for every decode in flight and put what it made where it goes.
    ///
    /// For what has no clock to wait on: a test that hands a picture over and
    /// looks at the next frame, and the off-screen snapshot, which paints
    /// once and must paint what it was given. A window never calls this —
    /// it is woken when a decode lands ([`Self::next_frame_at`]).
    ///
    /// The sounds and moving pictures the tree names are handed over first,
    /// as the next paint's sync would, so what this waits for is everything
    /// the tree is waiting for.
    pub fn finish_decoding(&mut self) {
        self.sync_audio();
        self.sync_video();
        let done = self.decoder.wait(Duration::from_secs(30));
        self.land(done);
    }

    fn land(&mut self, done: Vec<(Hash, crate::decode::Done)>) -> bool {
        use crate::decode::Done;
        if done.is_empty() {
            return false;
        }
        for (hash, what) in done {
            let short = crate::assets::hex(&hash);
            let short = short.get(..8).unwrap_or("");
            match what {
                Done::Image(result) => {
                    self.assets.decoded(hash, result);
                    if let Some(img) = self.assets.image(&hash) {
                        // Shrunk already when it was bigger than the sheet:
                        // the atlas refuses what will not fit and remembers
                        // the refusal, so a picture handed over whole would
                        // be drawn as nothing, for ever, in silence.
                        self.images.insert(hash, img.width, img.height, &img.rgba);
                        trace(|| format!("asset {short} decoded, {}x{}", img.width, img.height));
                    }
                    self.repack = true;
                    self.fit_store();
                    // It has a size now, and the nodes showing it change shape.
                    self.dirty_naming(&hash);
                }
                Done::Sound(result) => {
                    // Checked again on arrival: another sound may have
                    // landed while this one was decoding.
                    let held: usize = self.sounds.values().flatten().map(|s| s.bytes()).sum();
                    let sound = match result {
                        Ok(s) if held.saturating_add(s.bytes()) <= self.sound_budget => {
                            trace(|| format!("audio: {short} decoded, {} ms, {} kB", s.duration_ms(), s.bytes() / 1024));
                            Some(Arc::new(s))
                        }
                        Ok(_) => {
                            eprintln!("eui: audio {short}: past the session's room for sounds");
                            None
                        }
                        Err(e) => {
                            eprintln!("eui: audio {short}: {e}");
                            None
                        }
                    };
                    self.sounds.insert(hash, sound);
                    self.audio_dirty = true;
                }
                Done::Bank(result) => {
                    let bank = match result {
                        Ok(b) => {
                            trace(|| format!("audio: soundfont {short} parsed, {} presets", b.presets()));
                            Some(Arc::new(b))
                        }
                        Err(e) => {
                            eprintln!("eui: soundfont {short}: {e}; the client's own voices play instead");
                            None
                        }
                    };
                    self.banks.insert(hash, bank);
                    self.audio_dirty = true;
                }
                Done::Movie(result) => {
                    let held: usize = self.movies.values().flatten().map(|m| m.bytes()).sum();
                    let movie = match result {
                        Ok(m) if held.saturating_add(m.bytes()) <= self.movie_budget => {
                            trace(|| format!("video: {short} decoded, {}×{}, {} frames, {} ms, {} kB", m.width(), m.height(), m.frames().len(), m.duration_ms(), m.bytes() / 1024));
                            self.video_sizes.insert(hash, (m.width() as f32, m.height() as f32));
                            Some(Arc::new(m))
                        }
                        Ok(_) => {
                            eprintln!("eui: video {short}: past the session's room for moving pictures");
                            None
                        }
                        Err(e) => {
                            eprintln!("eui: video {short}: {e}");
                            None
                        }
                    };
                    self.movies.insert(hash, movie);
                    self.video_dirty = true;
                    self.dirty_naming(&hash);
                }
            }
        }
        self.touched = true;
        self.invalidate();
        true
    }

    /// Mark every node that names `hash` as changed, so the layout measures
    /// it again — and, through the marks on its ancestors, whatever it
    /// pushes around — while every other node keeps its memoised measure.
    ///
    /// Rewriting the prop with the value it already holds is the tree's one
    /// public way to say "this node changed": nothing the node carries is
    /// different, but what its value *means* — a picture's size — is.
    fn dirty_naming(&mut self, hash: &Hash) {
        let Some(root) = self.session.root() else { return };
        let naming: Vec<(NodeIx, u32)> = self
            .session
            .preorder(root)
            .filter_map(|ix| {
                let n = self.session.node(ix)?;
                n.props.iter().find(|(_, v)| matches!(v, Value::Asset(h) if h == hash)).map(|(a, _)| (ix, *a))
            })
            .collect();
        for (ix, atom) in naming {
            let _ = self.session.set_prop_local(ix, atom, Value::Asset(*hash));
        }
    }

    /// If this hash is a face some role is waiting on, read it and bind the
    /// role to the family it calls itself.
    ///
    /// The face is parsed here, in the worker, under the same seccomp and
    /// Landlock the tree is: a font file is a table of offsets a server
    /// chose, and it meets the parser where a parser taken over reaches
    /// nothing (08 §10). The bytes are shared with the asset store rather
    /// than copied — a face is most of a megabyte and there is no reason to
    /// hold it twice.
    ///
    /// A face the shaper cannot read fails the hash rather than the session:
    /// the role stays unbound, the text draws in sans, and the reason is
    /// kept for the log. That is the same answer a picture that will not
    /// decode gets, and for the same reason — a server does not get to
    /// blank a page by sending nonsense.
    fn load_font(&mut self, hash: Hash) {
        let roles: Vec<u8> = self.session.fonts().filter(|(_, faces)| faces.contains(&hash)).map(|(role, _)| role).collect();
        if roles.is_empty() {
            return;
        }
        let Some(bytes) = self.assets.raw(&hash) else { return };
        if !crate::assets::looks_like_font(&bytes) {
            self.assets.fail(hash, "not a font face this client reads".to_owned());
            return;
        }
        match self.text.add_font(bytes as std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>) {
            // `bind_role` drops what the engine shaped under the old
            // binding; below, the layout and the paint cache are dropped,
            // so the page is measured and painted again in the face that
            // just arrived. The glyph
            // atlas needs no flush: a `GlyphKey` carries the face's own id,
            // and a face just loaded has one nothing else holds.
            Some(family) => {
                for role in roles {
                    self.text.bind_role(role, &family);
                }
                // Every text in the role measures differently now, and
                // nothing marked it: the one case where every memoised
                // measure is suspect.
                self.layout.invalidate_all();
                self.paint_cache.clear();
            }
            None => self.assets.fail(hash, "font face could not be read".to_owned()),
        }
    }

    /// Every hash the session names right now: each node's asset props —
    /// pictures, sounds, moving pictures, scene meshes and modules — and
    /// the faces of every font role. What the store must not let go of.
    ///
    /// A chunk defined by hash is not in it: a chunk is verified once and
    /// kept verified, so its file is dead weight afterwards, and one let go
    /// before it was ever run is asked for again by the handler that runs it.
    fn live_assets(&self) -> HashSet<Hash> {
        let mut live: HashSet<Hash> = self.session.fonts().flat_map(|(_, faces)| faces.iter().copied()).collect();
        if let Some(root) = self.session.root() {
            for n in self.session.preorder(root).filter_map(|ix| self.session.node(ix)) {
                live.extend(n.props.iter().flat_map(|(_, v)| {
                    match v {
                        Value::Asset(h) => vec![*h],
                        // A bank's parts (03 §7).
                        Value::List(items) => items
                            .iter()
                            .filter_map(|i| match i {
                                Value::Asset(h) => Some(*h),
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    }
                }));
            }
        }
        live
    }

    /// Spec 10, *Assets*: bring the store back within its budget, if it is
    /// past it, by letting go of what the tree does not name. The walk only
    /// happens when it is over, which is never on a page that fits.
    fn fit_store(&mut self) {
        if !self.assets.over_budget() {
            return;
        }
        let live = self.live_assets();
        let gone = self.assets.evict(&live);
        trace(|| format!("assets: {gone} let go, {} kB held of {} kB", self.assets.held() / 1024, self.assets.budget() / 1024));
    }

    /// 01 §2.2's "remaining asset budget": how large an asset the next
    /// fetch may bring back before it is abandoned mid-stream. Everything
    /// the tree does not name can be let go to make room, so it is the
    /// budget less what the tree names. A walk of the tree — asked for only
    /// when there is something to fetch.
    pub fn asset_room(&self) -> usize {
        self.assets.room(&self.live_assets()).min(crate::assets::MAX_ASSET_BYTES)
    }

    /// Lower the asset store's budget (spec 10, *Assets*), so a test can
    /// reach it with a few small pictures.
    #[doc(hidden)]
    pub fn set_asset_budget(&mut self, bytes: usize) {
        self.assets.set_budget(bytes);
    }

    /// The scene assets checked since the last call, for the window to
    /// upload. Taken rather than borrowed, so each is handed over once.
    pub fn take_scene_assets(&mut self) -> Vec<(Hash, SceneAsset)> {
        std::mem::take(&mut self.scene_assets)
    }

    /// Record that a hash could not be fetched.
    /// A fetch that failed, and may be tried again.
    ///
    /// A failure used to be final: `want` skips anything in the failed map,
    /// so one bad fetch meant that picture was gone for the rest of the
    /// session. Every asset used to be its own thread and its own request,
    /// so a page that mounts seventeen pictures opened seventeen
    /// connections at once — against a server with one worker, some of them
    /// lost, and the holes they left were permanent and different on every
    /// load. The fetches go through a pool of four now
    /// (`transport::FETCHES_PER_ORIGIN`), and a server that stops talking
    /// times out (`assets::READ_IDLE`) — a failure like the others.
    ///
    /// Two more tries, spaced, before it is final. A genuinely broken
    /// asset — the wrong hash, too large, not an image — fails the same
    /// way three times and settles; a connection that lost a race gets
    /// another go.
    pub fn asset_failed(&mut self, hash: Hash, why: String) {
        self.touched = true;
        let tries = self.asset_tries.entry(hash).or_insert(0);
        *tries += 1;
        if *tries <= ASSET_TRIES {
            let wait = Duration::from_millis(200 * u64::from(*tries));
            let at = self.now + wait;
            self.asset_retry.push((hash, at));
            self.next_due = Some(self.next_due.map_or(at, |d| d.min(at)));
            return;
        }
        eprintln!("eui: asset {}: {why}", crate::assets::hex(&hash));
        // Final: the store remembers it now, and the count is not needed.
        self.asset_tries.remove(&hash);
        self.assets.fail(hash, why);
    }

    /// The asset store.
    pub fn assets(&self) -> &AssetStore {
        &self.assets
    }

    // ---------------------------------------------------------- the finger

    /// A finger landed. It is reported as the pointer arriving and pressing
    /// (spec 06 §5), and what happens to the moves after that depends on
    /// what it landed on: a node that asked to hear `pointer_move` — a
    /// slider, a split bar — has taken a drag and keeps every move; a
    /// scrollbar thumb likewise. Anything else leaves the gesture undecided
    /// until the finger either lifts (a tap) or wanders past the slop (a
    /// scroll).
    ///
    /// A second finger while one is down is ignored: version 1 has no
    /// gesture that wants two, and a stray palm must not move the view.
    fn touch_down(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
        if self.touch.id.is_some() {
            return Vec::new();
        }
        self.touch = Touch { id: Some(id), from: (x, y), last: (x, y), at: Some(self.now), speed: (0.0, 0.0), phase: TouchPhase::Undecided, hold: None, edge: false };
        // The pointer arrives before it presses, so the press lands on the
        // node under the finger and not on wherever the last one was.
        let mut out = self.pointer_move(x, y);
        out.extend(self.pointer_down(0));
        // Taken as a drag, and by whom: the thumb is the client's own, the
        // rest is whatever asked for moves.
        // 06 §5 step 2, as amended: a grip takes the contact at once. It is
        // what lets a finger carry a row out of a list it could otherwise only
        // scroll — a draggable row carries a *prop*, not a `pointer_move`
        // handler, precisely so that the stroke stays the list's.
        // 03 §3.4: a track takes the stroke because it declared `track`, where
        // it used to take it because it declared `pointer_move`. The prop
        // replaces the handler in the one place the handler was being used as
        // a prop -- otherwise a slider on a phone scrolls the page.
        let taken = self.pointer.dragging_thumb.is_some()
            || self.track.as_ref().is_some_and(|d| d.holding)
            || self.pointer.pressed_on.is_some_and(|ix| self.target(ix, EventKind::PointerMove).is_some() || self.on_drag_handle(ix));
        // 06 §5: a contact that lands on the leading edge of a page that can
        // be gone back from is the navigator's, whatever it landed on.
        //
        // This is the one place a gesture outranks the tree, and it costs
        // what it costs: a slider or a split bar within the strip loses its
        // stroke. That is why the strip is twenty pixels and not a thumb's
        // width — wide enough to be found without looking, narrow enough that
        // what it takes is an edge nobody puts a control against. An
        // application that wants the whole edge says so by not taking back.
        self.touch.edge = x <= TOUCH_EDGE && self.takes_back();
        if taken && !self.touch.edge {
            self.touch.phase = TouchPhase::Dragging;
        } else if self.touch.edge {
            // No hold on the edge: a long press there would be a menu on
            // whatever the strip happens to cover, and the strip is not
            // aimed at anything.
        } else {
            // 06 §5.1: undecided is also held. The clock runs from where the
            // contact landed, and a frame is owed when it elapses.
            self.touch.hold = Some(self.now + Duration::from_millis(TOUCH_HOLD_MS));
            self.next_due = Some(self.now + Duration::from_millis(TOUCH_HOLD_MS));
        }
        trace(|| format!("touch {id} down at {x},{y}: {:?}", self.touch.phase));
        out
    }

    /// The finger moved. While the gesture is undecided the pointer is left
    /// where it landed — a tap that wobbles five pixels should still click
    /// what it was aimed at — and the move is only a measurement, until it
    /// crosses the slop and becomes a scroll.
    fn touch_move(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
        if self.touch.id != Some(id) {
            return Vec::new();
        }
        let (dx, dy) = (x - self.touch.last.0, y - self.touch.last.1);
        self.touch.sample(x, y, self.now);
        match self.touch.phase {
            TouchPhase::Dragging => self.pointer_move(x, y),
            TouchPhase::Scrolling => self.wheel(-dx, -dy),
            TouchPhase::Popping => {
                self.hold_pop(x);
                Vec::new()
            }
            // The edge, decided before the slop below and by the same
            // measure: inwards is a back, along is a scroll, and a lift
            // inside the slop is still the tap it was aimed at.
            TouchPhase::Undecided if self.touch.edge && self.touch.wandered(x, y) > TOUCH_SLOP => {
                let (fx, fy) = (x - self.touch.from.0, y - self.touch.from.1);
                if fx > 0.0 && fx.abs() > fy.abs() {
                    trace(|| format!("touch {id} became a back at {x},{y}"));
                    self.touch.phase = TouchPhase::Popping;
                    self.touch.hold = None;
                    // Given back exactly as a scroll gives it back: whatever
                    // it landed on hears `pointer_up` and no `click`.
                    let out = self.cancel_press();
                    self.hold_pop(x);
                    return out;
                }
                self.touch.edge = false;
                self.touch.phase = TouchPhase::Scrolling;
                self.touch.hold = None;
                let mut out = self.cancel_press();
                out.extend(self.wheel(-fx, -fy));
                out
            }
            TouchPhase::Undecided if self.touch.wandered(x, y) > TOUCH_SLOP => {
                trace(|| format!("touch {id} became a scroll at {x},{y}"));
                self.touch.phase = TouchPhase::Scrolling;
                // 06 §5.1: a contact that wandered is not a held one.
                self.touch.hold = None;
                // The press is given back before the view moves: what it
                // landed on hears `pointer_up` and no `click`, because
                // none was meant. A button under a scrolling thumb must
                // not fire when the thumb lifts.
                let mut out = self.cancel_press();
                // From where it landed, not from the last sample: the slop
                // is part of the gesture, and swallowing it makes the view
                // lag the finger by eight pixels for the whole stroke.
                let (fx, fy) = (x - self.touch.from.0, y - self.touch.from.1);
                out.extend(self.wheel(-fx, -fy));
                out
            }
            TouchPhase::Undecided | TouchPhase::Off => Vec::new(),
        }
    }

    /// The finger left the glass.
    fn touch_up(&mut self, id: u64, x: f32, y: f32) -> Vec<Frame> {
        if self.touch.id != Some(id) {
            return Vec::new();
        }
        self.touch.sample(x, y, self.now);
        let phase = self.touch.phase;
        let speed = self.touch.speed;
        let mut out = match phase {
            // The drag ends where the finger did.
            TouchPhase::Dragging => {
                let mut out = self.pointer_move(x, y);
                out.extend(self.pointer_up(0));
                out
            }
            // A tap: the release is taken at the point it landed on, so
            // press and release resolve to the same handler and a `click`
            // follows even though the finger moved a little.
            TouchPhase::Undecided => self.pointer_up(0),
            // A stroke that was carrying the view: no press is outstanding,
            // and the view goes on if the finger was still moving.
            TouchPhase::Scrolling => self.fling(speed),
            // Past halfway, or still moving inwards when it left the glass:
            // the page goes, and the server is told. Otherwise it springs
            // back and **nothing is reported at all** — an abandoned gesture
            // is not an event, for the same reason a dismissed dialog is not.
            TouchPhase::Popping => {
                let k = self.pop_fraction(x);
                if k > 0.5 || speed.0 > POP_FLING {
                    self.release_pop(true);
                    self.go_back()
                } else {
                    self.release_pop(false);
                    Vec::new()
                }
            }
            TouchPhase::Off => Vec::new(),
        };
        self.touch.end();
        // A finger leaves no hover behind. Without this the node it lifted
        // from stays lit, which on a touch screen is a highlight nothing
        // will ever put out.
        out.extend(self.clear_hover());
        trace(|| format!("touch {id} up at {x},{y} after {phase:?}"));
        out
    }

    /// The window took the gesture away. Whatever was pressed hears
    /// `pointer_up`; nothing clicks, and nothing flings.
    fn touch_cancel(&mut self, id: u64) -> Vec<Frame> {
        if self.touch.id != Some(id) {
            return Vec::new();
        }
        self.touch.end();
        // 06 §5 step 7 and §6.1 step 5: a gesture the platform took away ends
        // the drag it had become, with the sentinel slot.
        let mut out = self.finish_drag(true);
        out.extend(self.track_cancel());
        out.extend(self.cancel_press());
        self.pointer.dragging_thumb = None;
        out.extend(self.clear_hover());
        out
    }

    /// End a press without a click. The node that took it hears
    /// `pointer_up` — a button lit under the finger puts itself out — and
    /// no `click` follows, because the finger turned out to be carrying the
    /// view rather than pressing what it landed on.
    fn cancel_press(&mut self) -> Vec<Frame> {
        let Some(pressed) = self.pointer.pressed_on.take() else {
            return Vec::new();
        };
        let mut out = self.flush_coalesced_move();
        let (x, y) = (self.pointer.x, self.pointer.y);
        let payload = self.button_payload(pressed, EventKind::PointerUp, x, y, 0);
        out.extend(self.emit(pressed, EventKind::PointerUp, payload));
        out
    }

    /// A finger that leaves the glass still moving carries the view on.
    ///
    /// The speed it lifted at gives a distance — `speed * tau` — and the
    /// glide the scroller already runs for a wheel notch (04 §7) does the
    /// drawing, over three tau so that it arrives rather than stops. Below
    /// a tenth of a pixel per millisecond there is nothing to carry: the
    /// finger was placed and lifted, and the view stays where it was put.
    fn fling(&mut self, speed: (f32, f32)) -> Vec<Frame> {
        let clamp = |v: f32| v.clamp(-TOUCH_MAX_SPEED, TOUCH_MAX_SPEED);
        let (vx, vy) = (clamp(speed.0), clamp(speed.1));
        if vx.abs() < 0.1 && vy.abs() < 0.1 {
            return Vec::new();
        }
        // The view travels against the finger, as it did during the stroke.
        let (dx, dy) = (-vx * TOUCH_FLING_TAU_MS, -vy * TOUCH_FLING_TAU_MS);
        let Some(scroller) = self.scroller_under_pointer_for(dx, dy) else {
            return Vec::new();
        };
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let (max_x, max_y) = ((content.w - view.w).max(0.0), (content.h - view.h).max(0.0));
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let from = ((sx as f32).clamp(0.0, max_x), (sy as f32).clamp(0.0, max_y));
        let to = ((from.0 + dx).clamp(0.0, max_x), (from.1 + dy).clamp(0.0, max_y));
        if (to.0 - from.0).abs() < 0.5 && (to.1 - from.1).abs() < 0.5 {
            return Vec::new();
        }
        trace(|| format!("fling {vx:.2},{vy:.2} px/ms: {from:?} -> {to:?}"));
        let ms = (TOUCH_FLING_TAU_MS * 3.0) as u64;
        let gpu = self.glide_on_gpu(scroller, from, to);
        // `smooth: false` — it is already moving when the finger lets go,
        // so it eases out and never in.
        self.scroll_anim = Some(ScrollAnim { smooth: false, node: scroller, from, to, start: self.now, duration: Duration::from_millis(ms), gpu, armed: false });
        self.next_due = Some(self.now);
        self.redraw = true;
        Vec::new()
    }

    /// Move focus to `new`, blurring (and committing) the old node. `visible`
    /// says whether the ring is drawn: keyboard and server yes, pointer no.
    fn set_focus(&mut self, new: Option<NodeIx>, visible: bool) -> Vec<Frame> {
        let mut out = Vec::new();
        let moved = new != self.focused;
        // 06 §2: a score's edits are reported when focus leaves it.
        if moved && !self.score_edits.is_empty() {
            out.extend(self.flush_score_edits());
        }
        if moved {
            if let Some(old) = self.focused.take() {
                self.preedit.clear();
                self.show_edit(old);
                out.extend(self.commit_edit(old));
                out.extend(self.emit(old, EventKind::Blur, Value::Null));
            }
            if let Some(n) = new {
                self.focused = Some(n);
                out.extend(self.emit(n, EventKind::Focus, Value::Null));
            }
        }
        // Whatever took focus is brought into view, however it took it: the
        // `Tab` that walked past the fold and the tap that raised a phone's
        // keyboard are the same problem, and a node already on the screen
        // scrolls nothing.
        if moved {
            if let Some(n) = new {
                out.extend(self.reveal(n));
            }
        }
        if self.focus_visible != (visible && new.is_some()) || new != self.focused {
            self.redraw = true;
        }
        self.focus_visible = visible && new.is_some();
        out
    }

    /// Spec 03 §3: editable nodes and nodes with their own `click` handler,
    /// in document order, skipping what is not laid out.
    fn focus_order(&self) -> Vec<NodeIx> {
        let mut order = Vec::new();
        let Some(root) = self.session.root() else {
            return order;
        };
        // A modal owns the keyboard while it is up. Tab used to walk the whole
        // tree from the root, so it left an open dialog and wandered the page
        // behind it — and a server cannot fix that, because it does not own
        // Tab. The innermost laid-out node carrying `modal` becomes the root
        // of the walk instead, which nests: a dialog opened over a dialog
        // traps inside the second.
        let mut stack = vec![self.modal_root().unwrap_or(root)];
        while let Some(ix) = stack.pop() {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            // 03 §3: what can be typed into can be reached with `Tab` — a
            // field, something clickable, and anything that asked for keys.
            // A pattern editor that only the mouse can focus is not one.
            let focusable = matches!(node.kind, NodeKind::Input | NodeKind::TextArea)
                || node.handler(EventKind::Click).is_some()
                || node.handler(EventKind::KeyDown).is_some()
                || node.handler(EventKind::KeyUp).is_some()
                || node.handler(EventKind::FilePick).is_some()
                || node.handler(EventKind::FileSave).is_some()
                // 03 §3.5: an address is a stop. A link the pointer can
                // follow and the keyboard cannot is not a link, and by
                // 03 §6's ceiling rule it would put the assistive action
                // out of reach too.
                || self.session.atom_id("open").is_some_and(|a| node.prop(a).is_some_and(|v| matches!(v, Value::Str(_))))
                // 03 §3: a thing that can be moved can be reached without a
                // pointer. Without this a draggable row with no `click` is
                // unreachable by keyboard — and by 03 §6's ceiling rule, that
                // would forbid the assistive action too.
                || self.session.atoms().drag.is_some_and(|a| node.prop(a).is_some_and(|v| !matches!(v, Value::Bool(false))))
                // 03 §3.4: a track's handle is the stop, not the track. A
                // range then has two, and the arrows always mean the one the
                // ring is on -- no modifier, and no "the handle moved last".
                || self.session.atoms().track_part.is_some_and(|a| node.prop(a).is_some_and(|v| matches!(v, Value::Str(s) if s == "thumb")));
            if focusable && self.layout.rect(ix).is_some() && !self.layout.is_virtual(ix) {
                order.push(ix);
            }
            stack.extend(self.session.children(ix).iter().rev());
        }
        order
    }

    /// The innermost laid-out node declaring itself modal, if any. Preorder,
    /// so a modal inside a modal comes later and wins.
    fn modal_root(&self) -> Option<NodeIx> {
        let atom = self.session.atom_id("modal")?;
        let root = self.session.root()?;
        let mut found = None;
        for ix in self.session.preorder(root) {
            if self.layout.rect(ix).is_some() && !self.layout.is_virtual(ix) && self.session.node(ix).and_then(|n| n.prop(atom)) == Some(&Value::Bool(true)) {
                found = Some(ix);
            }
        }
        found
    }

    /// The first laid-out node asking to be focused when it appears. A dialog
    /// that opens with focus still behind it has nothing for `Escape` to fire
    /// from, and nothing for the trap above to hold.
    fn autofocus_target(&self) -> Option<NodeIx> {
        let atom = self.session.atom_id("autofocus")?;
        let from = self.modal_root().or_else(|| self.session.root())?;
        self.session.preorder(from).find(|ix| self.layout.rect(*ix).is_some() && !self.layout.is_virtual(*ix) && self.session.node(*ix).and_then(|n| n.prop(atom)) == Some(&Value::Bool(true)))
    }

    /// Put focus where a newly-arrived surface asked for it.
    ///
    /// Only when focus is not already where it belongs, so a batch that
    /// arrives while someone is tabbing through an open dialog does not yank
    /// them back to its first field. A modal claims focus whenever focus is
    /// outside it; a page with no modal claims it only when nothing has it.
    fn take_autofocus(&mut self) -> Vec<Frame> {
        if self.session.atom_id("autofocus").is_none() {
            return Vec::new();
        }
        self.ensure_layout();
        let Some(target) = self.autofocus_target() else {
            return Vec::new();
        };
        let settled = match self.modal_root() {
            Some(m) => self.focused.is_some_and(|f| self.session.preorder(m).any(|x| x == f)),
            None => self.focused.is_some(),
        };
        if settled {
            return Vec::new();
        }
        self.set_focus(Some(target), true)
    }

    /// `Tab` / `Shift+Tab`: the next or previous focusable node, wrapping.
    fn move_focus(&mut self, backwards: bool) -> Vec<Frame> {
        self.ensure_layout();
        let order = self.focus_order();
        if order.is_empty() {
            return self.set_focus(None, false);
        }
        let at = self.focused.and_then(|f| order.iter().position(|&o| o == f));
        let next = match (at, backwards) {
            (None, false) => 0,
            (None, true) => order.len().saturating_sub(1),
            (Some(i), false) => (i.saturating_add(1)) % order.len(),
            (Some(i), true) => i.checked_sub(1).unwrap_or(order.len().saturating_sub(1)),
        };
        let target = order.get(next).copied();
        self.set_focus(target, true)
    }

    /// `Enter` / `Space` on a focused activatable node: a click at its centre.
    fn activate(&mut self, f: NodeIx) -> Vec<Frame> {
        let r = self.layout.rect(f).unwrap_or_default();
        let p = Value::List(vec![Value::Float(f64::from(r.w / 2.0)), Value::Float(f64::from(r.h / 2.0))]);
        let out = self.emit(f, EventKind::Click, p);
        // The consent sheet is answerable from the keyboard, like anything
        // else with a click handler: it is the one page a person may reach
        // before they have decided to trust the application at all.
        self.consent_click(f);
        self.offer_files(f);
        self.offer_scan(f);
        self.offer_open(f);
        out
    }

    fn ancestor_where(&self, from: NodeIx, pred: impl Fn(NodeKind) -> bool) -> Option<NodeIx> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if pred(node.kind) {
                return Some(ix);
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// Spec 03 §1: a press outside an open overlay dismisses it.
    ///
    /// The client owns the hand, so the client owns this. Nothing new is
    /// invented on the wire: an overlay that carries a `blur` handler hears
    /// `blur`, which already means "this stopped being the thing being
    /// used", and one that carries none hears nothing at all. So an
    /// application opts in per panel and says for itself what closing means
    /// — no application can get it wrong by forgetting, and none is closed
    /// behind its back.
    ///
    /// **Outside is outside the overlay's parent**, not outside the overlay.
    /// A panel and the control that raised it are siblings under one box —
    /// that is what `stack` plus an absolute overlay is — and a press on the
    /// control is a press on the widget, not outside it. Were it the overlay
    /// alone, a select would shut on the press and its own click would open
    /// it again, and no select could ever be closed by clicking it.
    fn dismiss_overlays(&mut self, pressed: NodeIx) -> Vec<Frame> {
        let Some(root) = self.session.root() else {
            return Vec::new();
        };
        let mut shut = Vec::new();
        for ix in self.session.preorder(root) {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            if node.kind != NodeKind::Overlay || node.handler(EventKind::Blur).is_none() {
                continue;
            }
            // An overlay the layout never placed is not on the screen, so
            // there is nothing a press can be outside of.
            if self.layout.rect(ix).is_none() || self.layout.is_virtual(ix) {
                continue;
            }
            let widget = if node.parent == ix { ix } else { node.parent };
            if !self.under(widget, pressed) {
                shut.push(ix);
            }
        }
        let mut out = Vec::new();
        for ix in shut {
            out.extend(self.emit(ix, EventKind::Blur, Value::Null));
        }
        out
    }

    /// Whether `ix` is `top` or stands somewhere under it.
    fn under(&self, top: NodeIx, ix: NodeIx) -> bool {
        let mut cur = Some(ix);
        while let Some(at) = cur {
            if at == top {
                return true;
            }
            let Some(node) = self.session.node(at) else {
                return false;
            };
            cur = if node.parent.is_some() && node.parent != at { Some(node.parent) } else { None };
        }
        false
    }

    /// The nearest node on the path — itself first — that asked for keys.
    fn ancestor_keyed(&self, from: NodeIx) -> Option<NodeIx> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if node.handler(EventKind::KeyDown).is_some() || node.handler(EventKind::KeyUp).is_some() {
                return Some(ix);
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// What a key means on the way to `f`, per 03 §3.1. One walk, because the
    /// two questions it answers are one question asked at one node: does
    /// anybody hear this key, and does the client's own meaning still stand.
    ///
    /// They used to be two predicates over two different nodes — `wants_key`
    /// walked the path, `claims_key` looked only at `f` — and a node could
    /// therefore be sent a key whose meaning it had not taken, or take a
    /// meaning at a node that was never sent it.
    fn key_claim(&self, f: NodeIx, key: &str) -> Claim {
        let Some(target) = self.ancestor_keyed(f) else {
            return Claim::Ignored;
        };
        let named = self.session.atom_id("keys").and_then(|atom| self.session.node(target).and_then(|n| n.prop(atom)).cloned());
        match named {
            // It said what it wants, so it hears that and nothing else — and
            // what it named is its to mean, however far up the path it is.
            // That is what lets a combobox claim `Enter` on behalf of the
            // field inside it.
            Some(Value::List(want)) => {
                if want.iter().any(|k| matches!(k, Value::Str(s) if s == key)) {
                    Claim::Claimed
                } else {
                    Claim::Ignored
                }
            }
            // It named nothing, so it hears everything — but the old
            // all-or-nothing meaning is kept narrow, to the node itself. A
            // dialog carrying a bare `key_down` used to swallow `Enter` from
            // every button inside it.
            //
            // And nothing typed into a field below it (03 §3.1, protocol
            // 9): a page's shortcuts sit on its root, and a `Backspace` at
            // the start of a title is not "delete the selected note". A
            // widget wrapped around a field names what it wants.
            _ => {
                if target == f {
                    Claim::Claimed
                } else if self.is_editable(f) {
                    Claim::Ignored
                } else {
                    Claim::Reported
                }
            }
        }
    }

    /// Hit node under the pointer, without requiring it to be a scroller.
    fn hit_under_pointer(&mut self) -> Option<NodeIx> {
        let settled = self.pointer.over.filter(|o| self.session.node(*o).is_some());
        match settled {
            Some(o) if !self.layout_valid => Some(o),
            _ => {
                self.ensure_layout();
                self.hit_now(self.pointer.x, self.pointer.y)
            }
        }
    }

    /// Whether `ix` can still move in the direction `(dx, dy)`. A zero delta
    /// means "overflows at all". A nested list that cannot move must not eat
    /// the wheel: the page underneath should.
    fn scroller_accepts(&self, ix: NodeIx, dx: f32, dy: f32) -> bool {
        let Some(content) = self.layout.content_size(ix) else {
            return false;
        };
        let Some(view) = self.layout.rect(ix) else {
            return false;
        };
        let max_x = (content.w - view.w).max(0.0);
        let max_y = (content.h - view.h).max(0.0);
        let (sx, sy) = self.session.node(ix).map(|n| n.scroll).unwrap_or((0, 0));
        if dx == 0.0 && dy == 0.0 {
            return max_x > 0.5 || max_y > 0.5;
        }
        (dx < 0.0 && sx > 0) || (dx > 0.0 && (sx as f32) + 0.5 < max_x) || (dy < 0.0 && sy > 0) || (dy > 0.0 && (sy as f32) + 0.5 < max_y)
    }

    /// Nearest `scroll`/`list` ancestor of `from` that [`Self::scroller_accepts`].
    fn scroller_from(&self, from: NodeIx, dx: f32, dy: f32) -> Option<NodeIx> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let Some(node) = self.session.node(ix) else {
                break;
            };
            if matches!(node.kind, NodeKind::Scroll | NodeKind::List) && self.scroller_accepts(ix, dx, dy) {
                return Some(ix);
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    /// Spec 03 §3: the scroller under the pointer that can still move in
    /// `(dx, dy)`, else its ancestor that can. A nested list that fits its
    /// rows must not swallow the page's wheel.
    fn scroller_under_pointer_for(&mut self, dx: f32, dy: f32) -> Option<NodeIx> {
        let hit = self.hit_under_pointer()?;
        self.ensure_layout();
        self.scroller_from(hit, dx, dy)
    }

    /// The scroller whose scrollbar strip the pointer is in, if the hit node
    /// is inside a scroller that overflows and `x` lies in its right strip.
    fn scroller_strip_at(&self, hit: NodeIx, x: f32) -> Option<NodeIx> {
        let scroller = self.ancestor_where(hit, |k| matches!(k, NodeKind::Scroll | NodeKind::List))?;
        let rect = self.layout.rect(scroller)?;
        let content = self.layout.content_size(scroller)?;
        (content.h > rect.h + 0.5 && x >= rect.x + rect.w - SCROLLBAR_WIDTH).then_some(scroller)
    }

    /// Move the thumb so the pointer keeps its grip on it.
    fn drag_thumb(&mut self, scroller: NodeIx, grip: f32, y: f32) -> Vec<Frame> {
        let rect = self.layout.rect(scroller).unwrap_or_default();
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let track = (rect.h - 4.0).max(1.0);
        let len = (track * rect.h / content.h.max(1.0)).max(24.0).min(track);
        let travel = (track - len).max(1.0);
        let max = (content.h - rect.h).max(0.0);
        let target = ((y - grip - rect.y - 2.0) / travel * max).clamp(0.0, max);
        let sy = self.session.node(scroller).map_or(0, |n| n.scroll.1);
        self.scroll_by(scroller, 0.0, target - sy as f32)
    }

    /// Scroll `scroller` by a delta at once, clamped; reports the offset.
    fn scroll_by(&mut self, scroller: NodeIx, dx: f32, dy: f32) -> Vec<Frame> {
        self.scroll_anim = None;
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let max_x = (content.w - view.w).max(0.0) as i64;
        let max_y = (content.h - view.h).max(0.0) as i64;
        let (sx, sy) = (sx.clamp(0, max_x), sy.clamp(0, max_y));
        let nx = (sx + dx.round() as i64).clamp(0, max_x);
        let ny = (sy + dy.round() as i64).clamp(0, max_y);
        if (nx, ny) == (sx, sy) {
            return Vec::new();
        }
        self.session.set_scroll(scroller, nx, ny);
        self.invalidate_scroll();
        self.scroll_touched = Some(Instant::now());
        self.scrolled = Some((scroller, Instant::now()));
        self.emit(scroller, EventKind::Scroll, Value::List(vec![Value::Int(nx), Value::Int(ny)]))
    }

    /// A soft keyboard came up, went away, or changed size ([`Input::Covered`]).
    ///
    /// The field that has focus is the one the keyboard was raised for, so
    /// it is the one it lands on: revealed again here, because the covering
    /// arrives *after* the focus that caused it and the reveal done then
    /// was measured against a window with nothing over it.
    fn set_covered(&mut self, px: f32) -> Vec<Frame> {
        let px = if px.is_finite() { px.clamp(0.0, self.window_h) } else { 0.0 };
        if (self.covered - px).abs() < 0.5 {
            return Vec::new();
        }
        trace(|| format!("{px:.0} px of the window's bottom are covered"));
        self.covered = px;
        self.size = Size::new(self.size.w, (self.window_h - px).max(0.0));
        self.invalidate();
        match self.focused {
            Some(f) => self.reveal(f),
            None => Vec::new(),
        }
    }

    /// Bring `ix` where it can be seen: every `scroll` or `list` between it
    /// and the root moves just far enough, and no further, to put the node's
    /// rectangle inside what that scroller actually shows.
    ///
    /// *Actually shows* is the scroller's own rectangle with whatever a soft
    /// keyboard is over taken off the bottom ([`Input::Covered`]). A phone
    /// raises the keyboard **because** a field took focus, which means the
    /// field it was raised for is the one it lands on top of; without this,
    /// the typing lands somewhere the person cannot see.
    ///
    /// Innermost scroller first, and the node's rectangle is read again
    /// after each one: scrolling a pane moves what is inside the pane, and
    /// the next scroller out has to be told where the node ended up.
    ///
    /// Moved at once rather than eased. A scroll in flight is a scroll that
    /// has not happened yet, and the keystroke after this one must not have
    /// to race it to decide what is on the screen.
    fn reveal(&mut self, ix: NodeIx) -> Vec<Frame> {
        self.ensure_layout();
        let mut out = Vec::new();
        // `size` is already the window less whatever covers it, so the page
        // ends where the keyboard begins and a scroller's own rectangle is
        // the whole of the question.
        let mut cur = self.session.node(ix).and_then(|n| n.parent.is_some().then_some(n.parent));
        while let Some(s) = cur {
            let Some(node) = self.session.node(s) else { break };
            let up = node.parent.is_some().then_some(node.parent);
            if matches!(node.kind, NodeKind::Scroll | NodeKind::List) {
                if let (Some(r), Some(v)) = (self.layout.rect(ix), self.layout.rect(s)) {
                    let (top, bottom) = (v.y, (v.y + v.h).min(self.size.h));
                    // Never so far that the top of the node leaves to bring
                    // its bottom in: a field taller than what is left of the
                    // window is read from its first line, not its last.
                    let dy = if r.y < top {
                        r.y - top - REVEAL_MARGIN
                    } else if r.y + r.h > bottom {
                        (r.y + r.h - bottom + REVEAL_MARGIN).min((r.y - top).max(0.0))
                    } else {
                        0.0
                    };
                    let (left, right) = (v.x, v.x + v.w);
                    let dx = if r.x < left {
                        r.x - left
                    } else if r.x + r.w > right {
                        (r.x + r.w - right).min((r.x - left).max(0.0))
                    } else {
                        0.0
                    };
                    if dx != 0.0 || dy != 0.0 {
                        out.extend(self.scroll_by(s, dx, dy));
                        self.ensure_layout();
                    }
                }
            }
            cur = up;
        }
        out
    }

    /// Spec 03 §3: `ArrowUp`/`ArrowDown` land on the previous/next row of a
    /// list (a 40 px step where there are no rows), `PageUp`/`PageDown` move
    /// a viewport, `Home`/`End` the whole way — on the scroller under the
    /// pointer, else the focused node's, else the page's first. `None` when
    /// there is nothing to scroll.
    fn scroll_key(&mut self, key: &str) -> Option<Vec<Frame>> {
        let dy = match key {
            "ArrowDown" | "PageDown" | "End" => 1.0,
            "ArrowUp" | "PageUp" | "Home" => -1.0,
            _ => return None,
        };
        self.ensure_layout();
        let scroller = self.scroller_under_pointer_for(0.0, dy).or_else(|| self.focused.and_then(|f| self.scroller_from(f, 0.0, dy))).or_else(|| {
            let root = self.session.root()?;
            self.session.preorder(root).find(|ix| self.session.node(*ix).is_some_and(|n| matches!(n.kind, NodeKind::Scroll | NodeKind::List)) && self.scroller_accepts(*ix, 0.0, dy))
        })?;
        let view = self.layout.rect(scroller)?;
        let content = self.layout.content_size(scroller)?;
        let max_y = (content.h - view.h).max(0.0);
        let here = (self.session.node(scroller).map_or(0, |n| n.scroll.1) as f32).clamp(0.0, max_y);
        // Presses chain onto a scroll in flight, as wheel notches do.
        let base = self.scroll_anim.filter(|a| a.node == scroller).map_or(here, |a| a.to.1);
        // Rows to land on: a virtualised list's own, else the scroller's
        // laid-out children — but only where there are rows to speak of. A
        // page whose content is a single column has exactly one "row top",
        // at 0, and an `ArrowUp` that honoured it would be `Home`: that is
        // not a row above, it is the beginning of the document.
        let mut tops: Vec<f32> = match self.layout.row_tops(scroller) {
            Some(t) => t.to_vec(),
            None => self.session.children(scroller).iter().filter_map(|c| self.layout.rect(*c)).map(|r| r.y - view.y + here).collect(),
        };
        if tops.len() < 2 {
            tops.clear();
        }
        // And a row is only the next one if it is one press away: an arrow
        // never travels further than `PageUp` would, so a row beyond a
        // viewport — a card three screens tall — is the plain step instead.
        let near = |t: f32| (t - base).abs() <= view.h;
        let target = match key {
            "ArrowDown" => tops.iter().copied().find(|t| *t > base + 0.5).filter(|t| near(*t)).unwrap_or(base + 40.0),
            "ArrowUp" => tops.iter().rev().copied().find(|t| *t < base - 0.5).filter(|t| near(*t)).unwrap_or(base - 40.0),
            "PageDown" => base + view.h,
            "PageUp" => base - view.h,
            "Home" => 0.0,
            "End" => max_y,
            _ => return None,
        };
        Some(self.ease_to(scroller, target.clamp(0.0, max_y)))
    }

    /// Ease `scroller` to a vertical offset over `motion.slow`, in and out,
    /// from wherever a scroll in flight has got to: a key press reads as
    /// the view settling on the row, not snapping to it.
    fn ease_to(&mut self, scroller: NodeIx, target_y: f32) -> Vec<Frame> {
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let (max_x, max_y) = ((content.w - view.w).max(0.0), (content.h - view.h).max(0.0));
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let here = ((sx as f32).clamp(0.0, max_x), (sy as f32).clamp(0.0, max_y));
        let in_flight = self.scroll_anim.filter(|a| a.node == scroller);
        let from = in_flight.map_or(here, |a| a.at(self.now));
        let to = (from.0, target_y.clamp(0.0, max_y));
        if (to.1 - from.1).abs() < 0.5 {
            return Vec::new();
        }
        // From rest, the view departs and arrives gently over motion.slow.
        // A press that lands while the view is already moving — a key held
        // down — must not start it over from rest each time: it keeps the
        // momentum, easing out to the new row over motion.base like a wheel
        // notch, so a burst of presses reads as one continuous glide.
        let (smooth, ms) = if in_flight.is_some() { (false, self.resolved.motion.get(1).copied().unwrap_or(180)) } else { (true, self.resolved.motion.get(2).copied().unwrap_or(320)) };
        let gpu = self.glide_on_gpu(scroller, from, to);
        self.scroll_anim = Some(ScrollAnim { smooth, node: scroller, from, to, start: self.now, duration: Duration::from_millis(u64::from(ms)), gpu, armed: false });
        self.next_due = Some(self.now);
        self.redraw = true;
        Vec::new()
    }

    /// Whether the page has claimed this key at the focused node.
    ///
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

    /// A notched wheel: 100 logical px per notch — what browsers scroll per
    /// click of a wheel — eased out over `motion.fast` so a step starts at
    /// once and settles quickly. Notches accumulate onto the running target,
    /// so a fast spin covers ground without waiting for each step to land.
    fn wheel_step(&mut self, lines_x: f32, lines_y: f32) -> Vec<Frame> {
        let Some(scroller) = self.scroller_under_pointer_for(lines_x, lines_y) else {
            return Vec::new();
        };
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let (max_x, max_y) = ((content.w - view.w).max(0.0), (content.h - view.h).max(0.0));
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let here = ((sx as f32).clamp(0.0, max_x), (sy as f32).clamp(0.0, max_y));
        let (from, base) = match self.scroll_anim.filter(|a| a.node == scroller) {
            Some(a) => (a.at(self.now), a.to),
            None => (here, here),
        };
        let to = ((base.0 + lines_x * 100.0).clamp(0.0, max_x), (base.1 + lines_y * 100.0).clamp(0.0, max_y));
        trace(|| format!("wheel step {lines_x},{lines_y}: {from:?} -> {to:?} (max {max_x},{max_y})"));
        if to == from {
            return Vec::new();
        }
        let ms = self.resolved.motion.first().copied().unwrap_or(100);
        let gpu = self.glide_on_gpu(scroller, from, to);
        self.scroll_anim = Some(ScrollAnim { smooth: false, node: scroller, from, to, start: self.now, duration: Duration::from_millis(u64::from(ms)), gpu, armed: false });
        self.next_due = Some(self.now);
        self.redraw = true;
        Vec::new()
    }

    fn wheel(&mut self, dx: f32, dy: f32) -> Vec<Frame> {
        // A Magic Mouse on Wayland interleaves each notch with a stream of
        // zero-valued pixel events; they must not cancel the notch's motion.
        if dx == 0.0 && dy == 0.0 {
            return Vec::new();
        }
        self.scroll_anim = None;
        let Some(scroller) = self.scroller_under_pointer_for(dx, dy) else {
            return Vec::new();
        };
        // Whole pixels move the view; the fraction waits for the next event.
        let (ax, ay) = (self.wheel_rest.0 + dx, self.wheel_rest.1 + dy);
        // Ten events of 0.7 px are 7 px, not 6.999: snap before truncating.
        let whole = |v: f32| {
            if (v - v.round()).abs() < 1e-3 {
                v.round()
            } else {
                v.trunc()
            }
        };
        let (dx, dy) = (whole(ax), whole(ay));
        self.wheel_rest = (ax - dx, ay - dy);
        trace(|| format!("wheel {dx},{dy} (rest {:.2},{:.2})", self.wheel_rest.0, self.wheel_rest.1));
        let (sx, sy) = self.session.node(scroller).map(|n| n.scroll).unwrap_or((0, 0));
        let content = self.layout.content_size(scroller).unwrap_or_default();
        let view = self.layout.rect(scroller).unwrap_or_default();
        let max_x = (content.w - view.w).max(0.0) as i64;
        let max_y = (content.h - view.h).max(0.0) as i64;
        // A virtualised list's content height drifts a little as different
        // rows get measured, so the stored offset can sit past the current
        // bound. Normalise before applying the delta: "already at the end"
        // must stay a no-op rather than an event.
        let (sx, sy) = (sx.clamp(0, max_x), sy.clamp(0, max_y));
        let nx = (sx + dx as i64).clamp(0, max_x);
        let ny = (sy + dy as i64).clamp(0, max_y);
        if (nx, ny) == (sx, sy) {
            return Vec::new();
        }
        self.session.set_scroll(scroller, nx, ny);
        self.scroll_touched = Some(Instant::now());
        self.scrolled = Some((scroller, Instant::now()));
        self.invalidate_scroll();
        self.emit(scroller, EventKind::Scroll, Value::List(vec![Value::Int(nx), Value::Int(ny)]))
    }

    /// The bar the scroller that last moved is wearing, and how far in.
    /// Empty once it has faded, which is what stops the frames.
    fn scrollbars(&mut self) -> Vec<(NodeIx, f32)> {
        let Some((ix, at)) = self.scrolled else {
            return Vec::new();
        };
        if self.session.node(ix).is_none() {
            self.scrolled = None;
            return Vec::new();
        }
        let since = self.now.saturating_duration_since(at);
        if since <= BAR_HOLD {
            return vec![(ix, 1.0)];
        }
        let gone = (since - BAR_HOLD).as_secs_f32() / BAR_FADE.as_secs_f32();
        if gone >= 1.0 {
            self.scrolled = None;
            return Vec::new();
        }
        vec![(ix, 1.0 - gone)]
    }

    /// Where the caret sits in the local edit of node `id`, in bytes, or
    /// `None` when that node is not being edited.
    ///
    /// The caret is the client's (03 §3) and never crosses the wire, so a
    /// test of a key that moves it has nothing else to look at.
    pub fn caret_in(&self, id: u32) -> Option<usize> {
        self.edits.get(&id).map(|e| e.caret)
    }

    fn is_editable(&self, ix: NodeIx) -> bool {
        matches!(self.session.node(ix).map(|n| n.kind), Some(NodeKind::Input | NodeKind::TextArea))
    }

    /// The edit of an editable node, seeded from its text on first use with
    /// the caret at the end.
    fn edit_mut(&mut self, f: NodeIx) -> Option<&mut Edit> {
        if !self.is_editable(f) {
            return None;
        }
        let id = self.session.node(f).map(|n| n.id).unwrap_or(0);
        let seed = self.session.text_of(f).unwrap_or("").to_owned();
        let len = seed.len();
        Some(self.edits.entry(id).or_insert_with(|| Edit { seed: seed.clone(), value: seed, caret: len, anchor: len, scroll_x: 0.0, typed_at: None }))
    }

    /// 03 §3.1: a paste reaches a node that declared `typing`, though its
    /// typing does not.
    ///
    /// The difference is not a technicality. Typing is a stream of keys the
    /// application already hears as `key_down` and means to interpret
    /// itself; a paste is the person handing over a piece of text, and the
    /// client has no buffer of this node's to put it in. Dropping it left a
    /// terminal — the thing `typing` most exists for — unable to receive
    /// text somebody deliberately gave it.
    fn paste(&mut self, t: &str) -> Vec<Frame> {
        let Some(f) = self.focused else {
            return Vec::new();
        };
        if self.edit_mut(f).is_some() {
            return self.text_input(t);
        }
        if !self.takes_typing(f) {
            return Vec::new();
        }
        self.emit(f, EventKind::TextInput, Value::Str(t.to_owned()))
    }

    fn text_input(&mut self, t: &str) -> Vec<Frame> {
        let Some(f) = self.focused else {
            return Vec::new();
        };
        let Some(edit) = self.edit_mut(f) else {
            return Vec::new();
        };
        edit.insert(t);
        self.show_edit(f);
        self.note_typing(f);
        self.emit(f, EventKind::TextInput, Value::Str(t.to_owned()))
    }

    /// The byte offset in `e`'s value under the pointer, from the shaped text.
    fn byte_at_pointer(&mut self, e: NodeIx, x: f32, y: f32) -> Option<usize> {
        if !self.preedit.is_empty() {
            return None;
        }
        let rect = self.layout.rect(e)?;
        let style = eui_layout::Style::resolve(&self.session.style_of(e), &self.resolved);
        let text = self.session.text_of(e).unwrap_or("").to_owned();
        let secret = self.session.is_secret(e);
        let display = if secret { eui_tree::secret_display(&text) } else { text.clone() };
        let scroll_x = self.edits.get(&self.session.node(e)?.id).map_or(0.0, |ed| ed.scroll_x);
        let inner_w = (rect.w - style.inset_h()).max(0.0);
        let shaped = self.text.shape(&display, style.font, Some(inner_w), style.line_clamp);
        let lx = x - (rect.x + style.border.l + style.padding.l) - style.text_pad_x(inner_w, shaped.metrics.width) + scroll_x;
        let ly = y - (rect.y + style.border.t + style.padding.t);
        let at = shaped.byte_at(lx, ly).min(display.len());
        Some(if secret { eui_tree::secret_unoffset(&text, at) } else { at.min(text.len()) })
    }

    // -------------------------------------------------------------- files

    /// Dialogs the tree asked for since the last call (spec 03 §3.2). The
    /// window opens them; nothing else may.
    pub fn take_file_asks(&mut self) -> Vec<FileAsk> {
        std::mem::take(&mut self.file_asks)
    }

    /// Scans the tree asked for and the window has not started (03 §3.3).
    pub fn take_nfc_asks(&mut self) -> Vec<NfcAsk> {
        std::mem::take(&mut self.nfc_asks)
    }

    /// A tag was read for the scan `token` opened.
    ///
    /// A scan ends when it reads something: the token is spent here, so a
    /// platform that delivers twice is answered once. A token nobody
    /// started is ignored — the window is trusted, but a bug in it must not
    /// put an event on the wire that no node asked for.
    pub fn scanned(&mut self, token: u32, uid: &str, records: &[NfcRecord]) -> Vec<Frame> {
        let Some(id) = self.scans.remove(&token) else { return Vec::new() };
        let Some(ix) = self.session.lookup(id) else { return Vec::new() };
        self.touched = true;
        let listed = records.iter().map(|r| Value::List(vec![Value::Str(r.kind.clone()), Value::Str(r.payload.clone())])).collect();
        self.emit(ix, EventKind::NfcTag, Value::List(vec![Value::Str(uid.to_owned()), Value::List(listed)]))
    }

    /// The scan `token` opened ended without reading anything.
    ///
    /// Nothing is reported, for the reason a dismissed dialog is not
    /// (06 §3): an application learns that someone held their phone up and
    /// thought better of it only if it is told, and it is not told.
    pub fn scan_ended(&mut self, token: u32) {
        if self.scans.remove(&token).is_some() {
            self.touched = true;
        }
    }

    /// Bytes a save is owed, for the window to append to the file the
    /// person named.
    pub fn take_writes(&mut self) -> Vec<FileWrite> {
        std::mem::take(&mut self.writes)
    }

    /// A token nothing else will carry.
    fn mint(&mut self) -> u32 {
        let t = self.next_token;
        self.next_token = self.next_token.saturating_add(1);
        t
    }

    /// Spec 03 §3.2: the person activated a node. If it carries `pick` or
    /// `save`, declares the handler that answers it, and the capability
    /// behind it was granted, the window is asked for the platform's own
    /// dialog.
    ///
    /// Three conditions, and every one of them is checked here rather than
    /// where the dialog opens: a dialog the person did not ask for is the
    /// whole of what makes a file picker dangerous.
    /// Spec 03 §3.3: the person activated a node carrying `nfc`. If it also
    /// declares a **server** handler for `nfc_tag` and the `nfc` capability
    /// was granted, the window is asked to start a scan.
    ///
    /// The three conditions are 03 §3.2's, word for word, and for the same
    /// reason: a scan the person did not ask for is the whole of what makes
    /// a reader dangerous. A tree that merely arrives starts nothing.
    fn offer_scan(&mut self, from: NodeIx) {
        let Some((ix, handler)) = self.target(from, EventKind::NfcTag) else { return };
        // A local chunk cannot be handed a tag: what a reader saw is the
        // server's, as both ends of a transfer are.
        if !matches!(handler, Handler::Server(_)) {
            return;
        }
        let Some(atom) = self.session.atom_id("nfc") else { return };
        let Some(node) = self.session.node(ix) else { return };
        let id = node.id;
        let prompt = match node.prop(atom) {
            Some(Value::Str(p)) => p.clone(),
            Some(Value::Null) | None => return,
            Some(_) => String::new(),
        };
        if self.granted & caps::NFC == 0 {
            eprintln!("eui: node {id} carries `nfc`, which needs a capability the person did not grant; nothing scans");
            return;
        }
        // One scan at a time per node, as one dialog is.
        if self.scans.values().any(|n| *n == id) {
            return;
        }
        let token = self.mint();
        self.scans.insert(token, id);
        self.nfc_asks.push(NfcAsk { token, node: id, prompt });
        self.touched = true;
    }

    /// Spec 03 §3.5: the person activated a node carrying `open`.
    ///
    /// The three conditions of §3.2, again and for the same reason: the
    /// node carries the prop, the capability was granted, and *the person
    /// activated it*. There is no op that opens an address and no event
    /// that reports one, so a tree that merely arrives opens nothing.
    ///
    /// The scheme is the whole of the danger. A platform opener is a URI
    /// dispatcher, not a browser: handed `file:`, `smb:` or whatever an
    /// application registered for itself, it runs that instead, with a
    /// string a server chose. So exactly one scheme is accepted here, and
    /// the check is a comparison rather than a parse.
    fn offer_open(&mut self, from: NodeIx) {
        let Some(atom) = self.session.atom_id("open") else { return };
        let Some(ix) = self.ancestor_where_prop(from, atom) else { return };
        let Some(node) = self.session.node(ix) else { return };
        let id = node.id;
        let Some(Value::Str(url)) = node.prop(atom) else { return };
        let url = url.clone();
        if self.granted & caps::NET_OPEN == 0 {
            eprintln!("eui: node {id} carries `open`, which needs a capability the person did not grant; nothing opens");
            return;
        }
        let Some(host) = https_host(&url) else {
            eprintln!("eui: node {id} carries an `open` that is not an https address; nothing opens");
            return;
        };
        // The person is told where they are going, by the client and not by
        // the application: the text on the node is the server's to write,
        // and this line is not.
        eprintln!("eui: opening {host} in your browser, because you activated node {id}");
        self.opening = Some(url);
    }

    /// Spec 02 §5.2: a batch asked to say one line to the person.
    ///
    /// Unlike every other op this one is *declined* rather than refused: a
    /// session whose person said no to notifications goes on running and
    /// draws everything it drew before, because a notification is not part
    /// of the document. Nothing is reported either way, so an application
    /// cannot tell a machine with no notifier from a person who said no
    /// (08 §8) -- which is the same answer `open` gives, for the same
    /// reason.
    fn note(&mut self, title: &str, body: &str, tag: &str) {
        if self.granted & caps::NOTIFICATIONS == 0 {
            if !self.said_no_notify {
                self.said_no_notify = true;
                eprintln!("eui: the application asked to notify you, which needs a capability you did not grant; nothing is shown");
            }
            return;
        }
        // A platform draws the title and nothing else when there is no
        // body, and a blank rectangle when there is no title. The second is
        // not worth raising.
        let title = one_line(title, false);
        if title.is_empty() {
            eprintln!("eui: the application asked to notify you with no title; nothing is shown");
            return;
        }
        // The window may not have looked since the last batch -- it looks
        // when it pumps, and a session that arrived in the background can
        // pump late. A queue is not a backlog: what is stale here is the
        // notification nobody has seen yet, so the oldest goes.
        while self.notes.len() >= MAX_PENDING_NOTES {
            self.notes.remove(0);
        }
        self.notes.push(Note { title, body: one_line(body, true), tag: one_line(tag, false) });
    }

    /// The nearest node at or above `from` carrying `atom`.
    fn ancestor_where_prop(&self, from: NodeIx, atom: u32) -> Option<NodeIx> {
        let mut cur = Some(from);
        while let Some(ix) = cur {
            let node = self.session.node(ix)?;
            if node.prop(atom).is_some() {
                return Some(ix);
            }
            cur = if node.parent.is_some() { Some(node.parent) } else { None };
        }
        None
    }

    fn offer_files(&mut self, from: NodeIx) {
        for (kind, prop) in [(EventKind::FilePick, "pick"), (EventKind::FileSave, "save")] {
            let Some((ix, handler)) = self.target(from, kind) else { continue };
            // A local chunk cannot be given a file and cannot answer with
            // one: both ends of a transfer are the server's.
            if !matches!(handler, Handler::Server(_)) {
                continue;
            }
            let Some(atom) = self.session.atom_id(prop) else { continue };
            let Some(node) = self.session.node(ix) else { continue };
            let id = node.id;
            let Some(value) = node.prop(atom).cloned() else { continue };
            // One dialog at a time per node: a second click while the
            // first is open must not stack two of them.
            if self.asks.values().any(|a| a.node == id) {
                continue;
            }
            let want = match kind {
                EventKind::FilePick => {
                    let (accept, flags, max) = match &value {
                        Value::Str(a) => (a.clone(), 0, DEFAULT_UPLOAD_BYTES),
                        Value::List(l) => {
                            let accept = match l.first() {
                                Some(Value::Str(a)) => a.clone(),
                                _ => String::new(),
                            };
                            let flags = match l.get(1) {
                                Some(Value::Int(f)) => *f,
                                _ => 0,
                            };
                            let max = match l.get(2) {
                                Some(Value::Int(m)) if *m > 0 => (*m as u64).min(MAX_UPLOAD_BYTES),
                                _ => DEFAULT_UPLOAD_BYTES,
                            };
                            (accept, flags, max)
                        }
                        _ => (String::new(), 0, DEFAULT_UPLOAD_BYTES),
                    };
                    // Bit 1 asks for the camera, bit 2 for a recording.
                    // Both together is a contradiction and the camera wins,
                    // because a client that guessed would guess differently
                    // from the next one.
                    //
                    // Either one gets exactly one file: neither platform
                    // photographs or records several things in one sheet,
                    // and a `multiple` the sheet cannot honour is a promise
                    // to the server that the client would then break.
                    let source = if flags & 2 != 0 {
                        PickSource::Camera
                    } else if flags & 4 != 0 {
                        PickSource::Microphone
                    } else {
                        PickSource::Held
                    };
                    FileWant::Open { accept, multiple: flags & 1 != 0 && source == PickSource::Held, max, source }
                }
                _ => {
                    let name = match &value {
                        Value::Str(n) => basename(n).to_owned(),
                        Value::List(l) => match l.first() {
                            Some(Value::Str(n)) => basename(n).to_owned(),
                            _ => String::new(),
                        },
                        _ => String::new(),
                    };
                    FileWant::Save { name: if name.is_empty() { "download".into() } else { name } }
                }
            };
            // The capability is whatever *this* sheet needs, which for a
            // `pick` is not known until its flags have been read: taking a
            // photograph and reading a folder are not the same grant, and
            // reading the prop is what says which one was asked for.
            let cap = match &want {
                FileWant::Open { source, .. } => source.capability(),
                FileWant::Save { .. } => caps::FS_SAVE,
            };
            if self.granted & cap == 0 {
                eprintln!("eui: node {id} carries `{prop}`, which needs a capability the person did not grant; nothing opens");
                continue;
            }
            let token = self.mint();
            let ask = FileAsk { token, node: id, want };
            self.asks.insert(token, ask.clone());
            self.file_asks.push(ask);
            self.touched = true;
        }
    }

    /// The node under `at` that would take a dropped file: it carries the
    /// `drop` prop and a **server** handler for `file_pick`. Both, or
    /// nothing — the same rule the dialog follows, for the same reason
    /// (spec 03 §3.2): a local chunk cannot be given a file, because both
    /// ends of a transfer are the server's.
    fn file_drop_target(&mut self, at: (f32, f32)) -> Option<(NodeIx, u32, u64)> {
        let hit = self.hit_now(at.0, at.1)?;
        let (ix, handler) = self.target(hit, EventKind::FilePick)?;
        if !matches!(handler, Handler::Server(_)) {
            return None;
        }
        let atom = self.session.atom_id("drop")?;
        let node = self.session.node(ix)?;
        let id = node.id;
        let value = node.prop(atom).cloned()?;
        // `drop` is the shape of `pick` (spec 03 §3.2) and only its ceiling
        // matters here: a dialog's `accept` filters what can be chosen, and
        // nothing filters what a hand lets go of. The application refuses
        // what it does not want, and says why.
        let max = match &value {
            Value::List(l) => match l.get(2) {
                Some(Value::Int(m)) if *m > 0 => (*m as u64).min(MAX_UPLOAD_BYTES),
                _ => DEFAULT_UPLOAD_BYTES,
            },
            _ => DEFAULT_UPLOAD_BYTES,
        };
        Some((ix, id, max))
    }

    /// A file is being dragged over the window, or has left it. `at` is
    /// where the pointer is, `None` when the drag ended or went away.
    ///
    /// Reports `file_drag` on the node that would take it — once on
    /// entering, once on leaving — so the box can show it would. Nothing
    /// is read and nothing is transferred: this is the announcement, and
    /// [`Self::file_dropped`] is the act.
    pub fn file_dragged(&mut self, at: Option<(f32, f32)>) -> Vec<Frame> {
        let found = at.and_then(|p| self.file_drop_target(p));
        let now = found.as_ref().map(|(_, id, _)| *id);
        if now == self.drop_over {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(old) = self.drop_over.take() {
            if let Some(ix) = self.session.lookup(old) {
                out.extend(self.emit(ix, EventKind::FileDrag, Value::List(vec![Value::Bool(false)])));
            }
        }
        if let Some((ix, id, _)) = found {
            // Without the grant there is no drop to come, so there is no
            // point lighting a box that will take nothing.
            if self.granted & caps::FS_PICK != 0 {
                self.drop_over = Some(id);
                out.extend(self.emit(ix, EventKind::FileDrag, Value::List(vec![Value::Bool(true)])));
            }
        }
        self.touched = true;
        out
    }

    /// Files were let go over the window at `at`: one `file_pick` event
    /// each and an upload id each, exactly as the dialog gives
    /// ([`Self::picked`]) — a drop and a pick differ in the gesture and in
    /// nothing after it.
    ///
    /// Needs `fs.pick`. A window that drops without it gets nothing and the
    /// application is told nothing, which is the same silence a capability
    /// that was not granted gives everywhere else (spec 08 §3).
    pub fn file_dropped(&mut self, at: (f32, f32), files: Vec<(String, u64)>) -> (Vec<u32>, Vec<Frame>) {
        let mut out = self.file_dragged(None);
        if self.granted & caps::FS_PICK == 0 {
            eprintln!("eui: a file was dropped, which needs `fs.pick`; the person did not grant it, so nothing arrives");
            return (Vec::new(), out);
        }
        let Some((ix, node, max)) = self.file_drop_target(at) else { return (Vec::new(), out) };
        self.touched = true;
        let mut ids = Vec::new();
        for (name, size) in files {
            let id = self.mint();
            let name = basename(&name).to_owned();
            let payload = Value::List(vec![Value::Int(i64::from(id)), Value::Str(name), Value::Int(i64::try_from(size).unwrap_or(i64::MAX))]);
            out.extend(self.emit(ix, EventKind::FilePick, payload));
            if size > max {
                out.push(Frame::Upload(Transfer { id, seq: 0, flag: Chunked::Abort, bytes: format!("file is {size} bytes; this one accepts {max}").into_bytes() }));
            } else {
                self.uploads.insert(id, Upload { node, seq: 0, sent: 0, max });
            }
            ids.push(id);
        }
        (ids, out)
    }

    /// The person chose files in the dialog `token` opened: one `file_pick`
    /// event each, and an upload id each for the window to stream against.
    ///
    /// A file past the ceiling the node asked for gets its event and an
    /// immediate abort, so the application can say why rather than watch
    /// nothing happen; its id accepts no chunks.
    pub fn picked(&mut self, token: u32, files: Vec<(String, u64)>) -> (Vec<u32>, Vec<Frame>) {
        let Some(ask) = self.asks.remove(&token) else { return (Vec::new(), Vec::new()) };
        let FileWant::Open { max, .. } = ask.want else { return (Vec::new(), Vec::new()) };
        self.touched = true;
        let Some(ix) = self.session.lookup(ask.node) else { return (Vec::new(), Vec::new()) };
        let (mut ids, mut out) = (Vec::new(), Vec::new());
        for (name, size) in files {
            let id = self.mint();
            let name = basename(&name).to_owned();
            let payload = Value::List(vec![Value::Int(i64::from(id)), Value::Str(name), Value::Int(i64::try_from(size).unwrap_or(i64::MAX))]);
            out.extend(self.emit(ix, EventKind::FilePick, payload));
            if size > max {
                out.push(Frame::Upload(Transfer { id, seq: 0, flag: Chunked::Abort, bytes: format!("file is {size} bytes; this one accepts {max}").into_bytes() }));
            } else {
                self.uploads.insert(id, Upload { node: ask.node, seq: 0, sent: 0, max });
            }
            ids.push(id);
        }
        (ids, out)
    }

    /// The dialog `token` opened was dismissed. A cancel is not an event:
    /// nothing happened, and the application hears nothing.
    pub fn dialog_dismissed(&mut self, token: u32) {
        if self.asks.remove(&token).is_some() {
            self.touched = true;
        }
    }

    /// Bytes of an upload, in order, framed for the wire. `last` closes it.
    pub fn upload_chunk(&mut self, id: u32, bytes: &[u8], last: bool) -> Vec<Frame> {
        let Some(up) = self.uploads.get(&id) else { return Vec::new() };
        self.touched = true;
        let (mut seq, sent, max) = (up.seq, up.sent, up.max);
        let total = sent.saturating_add(bytes.len() as u64);
        if total > max {
            self.uploads.remove(&id);
            return vec![Frame::Upload(Transfer { id, seq, flag: Chunked::Abort, bytes: format!("more than the {max} bytes this one accepts").into_bytes() })];
        }
        let mut out = Vec::new();
        let mut rest = bytes;
        loop {
            let take = rest.len().min(MAX_TRANSFER_CHUNK_BYTES);
            let (head, tail) = rest.split_at(take);
            let done = last && tail.is_empty();
            out.push(Frame::Upload(Transfer { id, seq, flag: if done { Chunked::Last } else { Chunked::More }, bytes: head.to_vec() }));
            seq = seq.saturating_add(1);
            rest = tail;
            if rest.is_empty() {
                break;
            }
        }
        if last {
            self.uploads.remove(&id);
        } else if let Some(up) = self.uploads.get_mut(&id) {
            up.seq = seq;
            up.sent = total;
        }
        out
    }

    /// The window could not read what the person picked. The server is told
    /// so it can stop waiting for bytes that are not coming.
    pub fn upload_failed(&mut self, id: u32, why: String) -> Vec<Frame> {
        if self.uploads.remove(&id).is_none() {
            return Vec::new();
        }
        self.touched = true;
        let mut bytes = why.into_bytes();
        bytes.truncate(eui_proto::limits::MAX_ABORT_REASON);
        vec![Frame::Upload(Transfer { id, seq: 0, flag: Chunked::Abort, bytes })]
    }

    /// The person chose where what this node offers should go. The server
    /// is asked for it; the path stays with the window.
    pub fn saving(&mut self, token: u32, name: String) -> Vec<Frame> {
        let Some(ask) = self.asks.remove(&token) else { return Vec::new() };
        if !matches!(ask.want, FileWant::Save { .. }) {
            return Vec::new();
        }
        self.touched = true;
        let Some(ix) = self.session.lookup(ask.node) else { return Vec::new() };
        self.saves.insert(ask.node, Save { token, seq: 0, written: 0 });
        self.emit(ix, EventKind::FileSave, Value::Str(basename(&name).to_owned()))
    }

    /// A chunk of what a save is owed (spec 01 §6).
    ///
    /// The client writes a file only where the person just said, and only
    /// for the node they activated: a blob for anything else is a server
    /// trying to put bytes on a disk nobody offered it, and ends the
    /// session.
    fn blob(&mut self, t: Transfer) -> Vec<Frame> {
        let Some(save) = self.saves.get_mut(&t.id) else {
            self.closed = Some(Close::Protocol("a blob for a save nobody asked for"));
            return vec![Frame::Error { code: 104, message: "blob for a save nobody asked for".into() }];
        };
        let token = save.token;
        if t.seq != save.seq {
            self.saves.remove(&t.id);
            self.writes.push(FileWrite { token, flag: Chunked::Abort, bytes: b"the server sent the chunks out of order".to_vec() });
            return Vec::new();
        }
        match t.flag {
            Chunked::Abort => {
                self.saves.remove(&t.id);
                self.writes.push(FileWrite { token, flag: Chunked::Abort, bytes: t.bytes });
            }
            flag => {
                let written = save.written.saturating_add(t.bytes.len() as u64);
                if written > MAX_SAVE_BYTES {
                    self.saves.remove(&t.id);
                    self.writes.push(FileWrite { token, flag: Chunked::Abort, bytes: format!("more than the {MAX_SAVE_BYTES} bytes one save may write").into_bytes() });
                    return Vec::new();
                }
                save.written = written;
                save.seq = save.seq.saturating_add(1);
                if matches!(flag, Chunked::Last) {
                    self.saves.remove(&t.id);
                }
                self.writes.push(FileWrite { token, flag, bytes: t.bytes });
            }
        }
        Vec::new()
    }

    /// Text the person copied or cut since the last call, for the clipboard.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.clipboard.take()
    }

    /// The address the person asked to open since the last call, already
    /// checked: `https:`, a host, and nothing that is not a URL.
    ///
    /// The window hands this to the platform. Nothing goes back to the
    /// server -- not that it opened, not that it failed, not when. An
    /// answer would be a probe for whether there is a browser here at all,
    /// and a clock beside it (08 §8).
    pub fn take_open(&mut self) -> Option<String> {
        self.opening.take()
    }

    /// The lines a batch asked to say to the person since the last call,
    /// already decided on: the capability is granted, the batch was within
    /// its four, and every one of them has a title.
    ///
    /// The window hands these to the machine's notifier. Nothing goes back
    /// to the server -- not that one was shown, not that it was clicked,
    /// not that this machine has no notifier at all (08 §8).
    pub fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    /// What the painter needs to draw the focused field's caret and
    /// selection, with the scroll that keeps the caret in view — updated
    /// here, once per paint.
    fn editing(&mut self) -> Option<Editing> {
        let Some(f) = self.focused.filter(|f| self.is_editable(*f)) else {
            self.ime_spot = None;
            self.caret_due = None;
            return None;
        };
        let out = self.editing_of(f);
        if out.is_none() {
            self.ime_spot = None;
            self.caret_due = None;
        }
        out
    }

    /// Spec 03 §3: the caret blinks. Half a period on, half off — and the
    /// clock starts again every time the caret moves, so it is up for the
    /// whole of that first half and typing is never interrupted by a bar
    /// that happens not to be there.
    ///
    /// The `until` this puts on the frame is what makes the window come
    /// back: a focused field costs two paints a second, which is what a
    /// blinking caret costs anywhere.
    fn caret_blink(&mut self, at: (NodeIx, usize, usize, usize)) -> bool {
        if self.caret_was != Some(at) {
            self.caret_was = Some(at);
            self.caret_since = self.now;
        }
        let elapsed = self.now.saturating_duration_since(self.caret_since).as_secs_f32();
        if elapsed >= CARET_BLINK_FOR {
            self.caret_due = None;
            return true;
        }
        let into = elapsed.rem_euclid(CARET_BLINK);
        self.caret_due = Some(self.now + Duration::from_secs_f32((CARET_BLINK - into).max(0.001)));
        elapsed.rem_euclid(CARET_BLINK * 2.0) < CARET_BLINK
    }

    fn editing_of(&mut self, f: NodeIx) -> Option<Editing> {
        let rect = self.layout.rect(f)?;
        let style = eui_layout::Style::resolve(&self.session.style_of(f), &self.resolved);
        let text = self.session.text_of(f).unwrap_or("").to_owned();
        let secret = self.session.is_secret(f);
        let display = if secret { eui_tree::secret_display(&text) } else { text.clone() };
        let shaped = self.text.shape(&display, style.font, Some((rect.w - style.inset_h()).max(0.0)), style.line_clamp);
        let pre = self.preedit.len();
        let id = self.session.node(f)?.id;
        let edit = self.edits.get_mut(&id)?;
        let shown = |o: usize| {
            let at = if o > edit.caret { o.saturating_add(pre) } else { o };
            if secret {
                eui_tree::secret_offset(&text, at)
            } else {
                at
            }
        };
        let caret = {
            let at = edit.caret.saturating_add(pre);
            if secret {
                eui_tree::secret_offset(&text, at)
            } else {
                at
            }
        };
        let inner_w = (rect.w - style.inset_h()).max(0.0);
        let inner_h = (rect.h - style.inset_v()).max(0.0);
        let cx = shaped.caret(caret).0;
        if cx - edit.scroll_x > inner_w {
            edit.scroll_x = cx - inner_w;
        } else if cx < edit.scroll_x {
            edit.scroll_x = cx;
        }
        if shaped.metrics.width <= inner_w {
            edit.scroll_x = 0.0;
        }
        let pad = style.text_pad_x(inner_w, shaped.metrics.width);
        let (cx, cy) = shaped.caret(caret);
        let origin_x = rect.x + style.border.l + style.padding.l - edit.scroll_x + pad;
        let origin_y = rect.y + style.border.t + style.padding.t + if inner_h > shaped.metrics.height { (inner_h - shaped.metrics.height) * 0.5 } else { 0.0 };
        let above = style.font.size * 0.9;
        let below = style.font.size * 0.25;
        self.ime_spot = Some(eui_layout::Rect::new(origin_x + cx, origin_y + cy - above, 1.0, above + below));
        let r = edit.selection();
        let (start, end) = (shown(r.start), shown(r.end));
        let caret_on = self.caret_blink((f, start, end, caret));
        Some(Editing { node: f, start, end, caret, scroll_x: self.edits.get(&id).map_or(0.0, |e| e.scroll_x), caret_on })
    }

    /// Spec 06 §3: a composition is local. The field shows its buffer plus
    /// the preedit; nothing leaves the client until the method commits.
    fn preedit(&mut self, t: String) {
        let Some(f) = self.focused.filter(|f| self.is_editable(*f)) else {
            return;
        };
        self.preedit = t;
        let _ = self.edit_mut(f);
        self.show_edit(f);
        self.note_typing(f);
    }

    /// Put the field's value, with any composition at the caret, into the tree.
    fn show_edit(&mut self, f: NodeIx) {
        let id = self.session.node(f).map(|n| n.id).unwrap_or(0);
        let Some(edit) = self.edits.get(&id) else {
            return;
        };
        let mut value = edit.value.clone();
        value.insert_str(edit.caret.min(value.len()), &self.preedit);
        self.session.set_text_local(f, value);
        self.invalidate();
    }

    /// Where an input method should put its candidate window: the box of the
    /// focused node that takes typing, if any.
    ///
    /// That is an `input` or a `textarea`, and also any node carrying
    /// `typing` (03 §3.1) — the node that owns its own caret. The second is
    /// what raises the soft keyboard on a phone: there, the keyboard *is*
    /// this call (`set_ime_allowed` is `becomeFirstResponder` on iOS), so a
    /// code editor or a pattern grid built out of a box and `key_down` could
    /// be looked at and never typed into. It reads as the view being
    /// read-only, because nothing anywhere reports an error: the keys the
    /// application is waiting for are simply never pressed.
    ///
    /// Nothing else changes for such a node. iOS sends typing as ordinary
    /// key events — one `Key::Character` per character, `Backspace` named —
    /// so what arrives once the keyboard is up is the `key_down` the view
    /// already handles, and the client still owns no caret here.
    pub fn ime_area(&self) -> Option<eui_layout::Rect> {
        let f = self.focused.filter(|f| self.is_editable(*f) || self.takes_typing(*f))?;
        if self.is_editable(f) {
            return self.ime_spot.or_else(|| self.layout.rect(f));
        }
        self.layout.rect(f)
    }

    /// Does this node declare `typing`?
    ///
    /// Opt-in, and deliberately not inferred from holding a `key_down`: a
    /// page that handles a shortcut at its root would then raise the phone's
    /// keyboard on any focus at all and have no way to decline it.
    fn takes_typing(&self, ix: NodeIx) -> bool {
        self.session.atom_id("typing").and_then(|atom| self.session.node(ix).and_then(|n| n.prop(atom))) == Some(&Value::Bool(true))
    }

    fn key(&mut self, key: &str, modifiers: u32, down: bool) -> Vec<Frame> {
        let bit = match key {
            "Shift" => 1,
            "Control" => 2,
            "Alt" => 4,
            "Meta" | "Super" => 8,
            _ => 0,
        };
        self.held = if down { modifiers | bit } else { modifiers & !bit };
        // Shift pressed or let go in the middle of a score drag changes what
        // the hand's travel means: the note goes again from where it was.
        if bit == 1 {
            if let Some(drag) = self.pointer.score_drag.as_mut() {
                drag.at = Some((self.pointer.x, self.pointer.y));
                self.redraw = true;
            }
        }
        // Navigation keys belong to the client and are never reported —
        // except that `Tab` and `Shift+Tab` belong to a focused node that
        // declared `typing` (03 §3.1). A terminal means the tab character by
        // `Tab`, and the node that already said it takes typed text without
        // being a field is the one that means it.
        //
        // `Ctrl+Shift+Tab` is the way out and nothing may take it: it moves
        // focus backwards whatever the tree says, which is what keeps a
        // surface that holds both tabs from stranding anyone in it.
        // 03 §1.4, protocol 10: the arrows move a score's selected note, and
        // are consumed while there is one to move.
        if let Some(out) = self.score_key(key, modifiers, down) {
            return out;
        }
        if key == "Tab" {
            let shift = modifiers & 1 != 0;
            let ctrl = modifiers & 2 != 0;
            let held = !(ctrl && shift) && self.focused.is_some_and(|f| self.takes_typing(f));
            if !held {
                return if down { self.move_focus(shift) } else { Vec::new() };
            }
        }
        // Spec 03 §3: the scrolling keys belong to the client only while
        // nothing that wants keys has focus. A field has them; so does a
        // pattern editor, a grid or a game that asked for `key_down` — an
        // application that cannot use the arrows is not much of one, and a
        // scroller anywhere in the tree used to be enough to take them.
        // 03 §3.4: a focused track handle takes the arrows, the page keys and
        // the ends, and they are consumed -- only the `change` is reported.
        // Before the scrolling keys, or a slider near the bottom of a page
        // would scroll it instead of moving.
        if down {
            if let Some(out) = self.track_key(key, modifiers) {
                return out;
            }
        }
        // Whether the *key* was claimed, not merely whether somebody up the
        // path listens for keys at all.
        //
        // `ancestor_keyed(f).is_some()` was too blunt: it withheld every
        // scrolling key the moment any ancestor carried a `key_down`
        // handler, however narrow that handler's `keys` prop was. An
        // application that puts its shortcuts on the root — which is the
        // only place a page-wide shortcut can live, since there is no
        // global key handler (06 §5) — therefore lost the arrows, the page
        // keys and the ends everywhere, and its pages could not be
        // scrolled from the keyboard at all.
        //
        // 03 §3.1 is explicit that the two are different: a node carrying
        // `keys` "is sent **only** the keys it names, and **only those**
        // are withheld from the client's own meaning". `key_claim` already
        // answers exactly that question; this asks it instead.
        //
        // An editable node still keeps them unconditionally: inside one,
        // the arrows and the ends are editing the text and no prop may
        // take them away.
        let claimed = self.focused.is_some_and(|f| self.is_editable(f) || self.key_claim(f, key) == Claim::Claimed);
        if down && modifiers & 0b1110 == 0 && matches!(key, "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown" | "Home" | "End") && !claimed {
            if let Some(out) = self.scroll_key(key) {
                return out;
            }
        }
        // 06 §6.1 step 5: `Escape` puts down what is in the hand. It is
        // tested before focus, because a pointer drag leaves focus wherever it
        // was — usually nowhere — and the guard below would swallow the key.
        if down && key == "Escape" && self.pointer.drag.is_some_and(|d| d.grabbed) {
            return self.finish_drag(true);
        }
        // The same for a hand on a track: the gesture did not happen.
        if down && key == "Escape" && self.track.as_ref().is_some_and(|d| d.holding) {
            self.pointer.pressed_on = None;
            return self.track_cancel();
        }
        // 03 §3: a thing that can be moved is picked up with `Space` and put
        // down with it, and the arrows move it in between. Nothing is claimed
        // until it is grabbed, and `Space` is claimed only where there is no
        // `click` to stand for. It reports what a pointer drag reports and
        // nothing else, so a server needs no second path for the keyboard.
        if down {
            if let Some(out) = self.drag_key(key, modifiers) {
                return out;
            }
        }
        let Some(f) = self.focused else {
            return Vec::new();
        };
        if key == "Escape" {
            if !down {
                return Vec::new();
            }
            // 03 §3: Escape shuts what is open before it lets go of focus.
            // It used to return here always, so no dialog, sheet, menu or
            // popover could close on it — the server never learned the key
            // had been pressed. Now anything on the path that asked for keys
            // hears it, and focus stays where it is so the surface can put it
            // back where it belongs; with nothing listening, Escape means what
            // it always meant.
            if self.key_claim(f, key) == Claim::Ignored {
                return self.set_focus(None, false);
            }
            return self.emit(f, EventKind::KeyDown, Value::List(vec![Value::Str(key.to_owned()), Value::Int(i64::from(modifiers))]));
        }
        let claim = self.key_claim(f, key);
        let mut out = Vec::new();
        // 03 §3.1: whether the client's own editing had a use for this key.
        // It is the whole of the rule inside a field — a key the client used
        // is one it *keeps*, and a key it could not use is one it yields, so
        // `Backspace` reaches the application exactly when there was nothing
        // to delete. Reporting it either way would leave the application
        // unable to tell the two apart, which is the same as not reporting it.
        let mut used = false;
        if down {
            let editable = self.is_editable(f);
            match key {
                // The first tier: editing the text is never withheld. A field
                // you cannot type into is not a field, and no prop may make
                // one — so this arm runs before the claim is consulted, and
                // `edit_key` declines when it has nothing to do.
                _ if editable && self.edit_key(f, key, modifiers) => used = true,
                "Enter" if self.session.node(f).map(|n| n.kind) == Some(NodeKind::Input) => {
                    // The value goes either way. A server that claimed `Enter`
                    // — to take the highlighted suggestion rather than the text
                    // that was typed — still needs to know what was typed, and
                    // needs it *before* the key that acts on it. What a claim
                    // withholds is the `submit`, exactly as a claim on a button
                    // withholds the `click` it stands for.
                    out.extend(self.commit_edit(f));
                    if claim != Claim::Claimed {
                        out.extend(self.emit(f, EventKind::Submit, Value::Null));
                    }
                }
                // A node that handles keys is not activated by `Enter` or
                // `Space`: it asked for the keys, and in a tracker `Space`
                // is what starts the song, not a click on the pattern.
                "Enter" | " " if !editable && claim != Claim::Claimed => {
                    out.extend(self.activate(f));
                }
                _ => {}
            }
        }
        let kind = if down { EventKind::KeyDown } else { EventKind::KeyUp };
        if claim != Claim::Ignored && !used {
            out.extend(self.emit(f, kind, Value::List(vec![Value::Str(key.to_owned()), Value::Int(i64::from(modifiers))])));
        }
        out
    }

    /// Whether the node that would handle this key actually asked for it.
    ///
    /// Spec 03 §3: the caret, the selection and the clipboard belong to the
    /// client. True when the key was an editing key and has been applied.
    fn edit_key(&mut self, f: NodeIx, key: &str, modifiers: u32) -> bool {
        let (shift, ctrl) = (modifiers & 1 != 0, modifiers & (2 | 8) != 0);
        let multiline = self.session.node(f).map(|n| n.kind) == Some(NodeKind::TextArea);
        let secret = self.session.is_secret(f);
        let Some(edit) = self.edit_mut(f) else {
            return false;
        };
        // 03 §3.1, the third tier: a key the client's own editing would not
        // act on is not the client's to keep. `Backspace` with nothing before
        // the caret is not editing — it is a gesture the field has no answer
        // for, so the field is not the one to answer it, and a tag list above
        // can take it as "remove the last".
        //
        // A fingerprint rather than a predicate per arm, because a
        // fingerprint cannot drift out of step with the arms it guards: every
        // arm that changes the value changes its length.
        let before = (edit.value.len(), edit.caret, edit.anchor);
        let mut copied = None;
        let mut hid = false;
        match key {
            "Backspace" => edit.delete(false),
            "Delete" => edit.delete(true),
            "ArrowLeft" => {
                let r = edit.selection();
                let at = if ctrl {
                    word_left(&edit.value, edit.caret)
                } else if !shift && !r.is_empty() {
                    r.start
                } else {
                    prev_char(&edit.value, edit.caret)
                };
                edit.place(at, shift);
            }
            "ArrowRight" => {
                let r = edit.selection();
                let at = if ctrl {
                    word_right(&edit.value, edit.caret)
                } else if !shift && !r.is_empty() {
                    r.end
                } else {
                    next_char(&edit.value, edit.caret)
                };
                edit.place(at, shift);
            }
            "Home" => {
                let at = if ctrl { 0 } else { line_bounds(&edit.value, edit.caret).0 };
                edit.place(at, shift);
            }
            "End" => {
                let at = if ctrl { edit.value.len() } else { line_bounds(&edit.value, edit.caret).1 };
                edit.place(at, shift);
            }
            "a" | "A" if ctrl => {
                edit.anchor = 0;
                edit.caret = edit.value.len();
            }
            "c" | "C" if ctrl => {
                let r = edit.selection();
                if !r.is_empty() {
                    if secret {
                        hid = true;
                    } else {
                        copied = Some(edit.value[r].to_owned());
                    }
                }
            }
            "x" | "X" if ctrl => {
                let r = edit.selection();
                if !r.is_empty() {
                    if !secret {
                        copied = Some(edit.value[r].to_owned());
                    }
                    edit.delete(false);
                }
            }
            // Up and down a textarea are the caret's, not the scroller's.
            //
            // They were nobody's: the arms below `ArrowLeft` stopped at the
            // ends of *a* line and there was no way to leave one, so a
            // letter of more than one line could be typed and never
            // navigated -- the keys fell through to the scroller, the view
            // moved and the caret stayed. Logical lines, like `Home` and
            // `End` beside them: the column is kept where the next line is
            // long enough to hold it, and the first and last lines lead to
            // the ends of the text, which is where every editor puts them.
            "ArrowUp" | "ArrowDown" if multiline => {
                let (start, end) = line_bounds(&edit.value, edit.caret);
                let col = edit.caret.saturating_sub(start);
                let mut at = if key == "ArrowUp" {
                    if start == 0 {
                        0
                    } else {
                        let (above, above_end) = line_bounds(&edit.value, start - 1);
                        above + col.min(above_end - above)
                    }
                } else if end >= edit.value.len() {
                    edit.value.len()
                } else {
                    let (below, below_end) = line_bounds(&edit.value, end + 1);
                    below + col.min(below_end - below)
                };
                // A column counted in bytes can land inside a character
                // when the line above is not the same text.
                while at > 0 && at < edit.value.len() && !edit.value.is_char_boundary(at) {
                    at -= 1;
                }
                edit.place(at, shift);
            }
            "Enter" if multiline => edit.insert("\n"),
            _ => return false,
        }
        let moved = (edit.value.len(), edit.caret, edit.anchor) != before;
        let took = copied.is_some();
        if took {
            self.clipboard = copied;
        }
        // Nothing moved and nothing was taken: the key was one of ours by
        // name and none of ours in this position. Declining also skips the
        // invalidate, so a dead key no longer costs a frame.
        // A secret field still consumes copy: the key is ours, the clipboard
        // is not.
        if !moved && !took && !hid {
            return false;
        }
        self.show_edit(f);
        self.note_typing(f);
        true
    }

    /// The field owes the server a `change` exactly while it disagrees with
    /// it — 06 §2's idle commit is armed here and nowhere else.
    ///
    /// Only when something is listening: a field nobody asked about must not
    /// wake the process 300 ms after it was typed into, and `emit` would drop
    /// the event anyway (spec 10 §1).
    /// The value under a local edit changed out from under it, so the buffer
    /// has to agree — otherwise the next keystroke writes the old value back
    /// over the new one. Three things can do it: a server's `SetText`, a local
    /// chunk's, and the undo that takes a provisional one back.
    ///
    /// The caret lands at the end and the seed advances, so the change owes no
    /// `change` of its own: this is the server, or a handler acting for it,
    /// saying what the field now holds.
    fn reseed_edit(&mut self, ix: NodeIx, value: String) {
        let id = self.session.node(ix).map(|n| n.id).unwrap_or(0);
        let Some(edit) = self.edits.get_mut(&id) else {
            return;
        };
        let end = value.len();
        *edit = Edit { seed: value.clone(), value, caret: end, anchor: end, scroll_x: 0.0, typed_at: None };
    }

    fn note_typing(&mut self, f: NodeIx) {
        let now = self.now;
        let listening = self.target(f, EventKind::Change).is_some();
        if let Some(edit) = self.edit_mut(f) {
            edit.typed_at = (listening && edit.value != edit.seed).then_some(now);
        }
    }

    /// 06 §2: a field that has gone quiet says what is in it, without waiting
    /// for a blur that may never come — a search box is typed into and looked
    /// at, not tabbed out of.
    ///
    /// Run from `paint`, like `wake_events` and for the same reason: nothing
    /// is arriving, so there is no input to hang it off.
    fn idle_changes(&mut self) -> Vec<Frame> {
        let now = self.now;
        let due: Vec<u32> = self.edits.iter().filter(|(_, e)| e.typed_at.is_some_and(|t| now.saturating_duration_since(t) >= CHANGE_IDLE)).map(|(id, _)| *id).collect();
        if due.is_empty() {
            return Vec::new();
        }
        // A composition in progress is input. `show_edit` puts the preedit in
        // the tree but not in `value`, so committing here would send a value
        // with the composing text missing. The deadline is pushed *forward*
        // rather than left in the past: a deadline already behind us makes
        // every pass due, which is a spin.
        if !self.preedit.is_empty() {
            for id in due {
                if let Some(edit) = self.edits.get_mut(&id) {
                    edit.typed_at = Some(now);
                }
            }
            return Vec::new();
        }
        let mut out = Vec::new();
        for id in due {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            out.extend(self.commit_edit(ix));
        }
        out
    }

    /// `change`, if the field's value differs from what the server has.
    fn commit_edit(&mut self, f: NodeIx) -> Vec<Frame> {
        let id = self.session.node(f).map(|n| n.id).unwrap_or(0);
        let Some(edit) = self.edits.get_mut(&id) else {
            return Vec::new();
        };
        // Either way the field no longer owes one: it has just been told, or
        // it had nothing to tell.
        edit.typed_at = None;
        if edit.value == edit.seed {
            return Vec::new();
        }
        edit.seed = edit.value.clone();
        let value = edit.value.clone();
        self.emit(f, EventKind::Change, Value::Str(value))
    }

    // --------------------------------------------------------------- paint

    /// Lay out if needed and produce this frame's draw list for a
    /// `w × h` device-pixel target. Clears the redraw flag.
    pub fn paint(&mut self, device_w: u32, device_h: u32) -> Arc<DrawList> {
        let Some(mut recorder) = self.recorder.take() else {
            return self.paint_inner(device_w, device_h);
        };
        let before = self.relayouts;
        let queued = self.pending.len();
        let start = Instant::now();
        let list = self.paint_inner(device_w, device_h);
        let elapsed = start.elapsed();
        // Worker replies from input and handle_frame have already been
        // observed before the worker queues and drains them. Only include
        // messages that paint itself added here.
        recorder.sent(self.pending.get(queued..).unwrap_or_default());
        if recorder.record(self, elapsed, self.relayouts.saturating_sub(before)) {
            self.recorder = Some(recorder);
        }
        list
    }

    fn paint_inner(&mut self, device_w: u32, device_h: u32) -> Arc<DrawList> {
        // A frame owed to a spin alone, with nothing having reached the
        // driver since the last one, is the last list again: the vertex
        // stage turns the node from the clock the window passes it (03 §5),
        // so walking the tree would produce the same quads. Where the
        // driver shares the window's process — every platform but Linux —
        // this is what keeps a spinner from costing a layout and a paint
        // thirty times a second.
        // A drag is never a spin: the hand may be at the edge of a list, and
        // 06 §6.4's scrolling is this frame's to do. Nothing has touched the
        // tree — the hand is not the tree — so without this the view would sit
        // still for exactly as long as the pointer did.
        let dragging = self.pointer.drag.is_some_and(|d| d.grabbed) || self.touch.hold.is_some();
        // What finished decoding goes in first: it touches the tree, so the
        // list below is a new one.
        self.take_decoded();
        if !self.touched && !dragging {
            if let Some(c) = &self.cached {
                if c.target == (device_w, device_h) && c.until.is_none_or(|u| self.now < u) {
                    self.redraw = false;
                    // Due at its cadence, and no later than the list runs
                    // out: the settle, the timer or the report it is
                    // waiting on is a real paint's to make.
                    self.next_due = match (c.cadence, c.until) {
                        (Some(cadence), Some(until)) => Some((self.now + cadence).min(until)),
                        (Some(cadence), None) => Some(self.now + cadence),
                        (None, until) => until,
                    };
                    self.spin_repeats = self.spin_repeats.saturating_add(1);
                    return Arc::clone(&c.list);
                }
            }
        }
        self.show_stopped();
        self.note_style_changes();
        // Before the entrances: the page leaving takes its painting from the
        // list that still had it, and the page arriving has not been laid out
        // yet, so the two must not be resolved in the other order.
        self.note_exits();
        self.note_entrances();
        // Before the layout measures anything: a picture's size comes from
        // the sheet, and the sheet may have emptied itself since the last
        // frame to make room.
        self.repack_images();
        // Spec 03 §7 and §8: the tree says what should be playing, and a
        // picture that just decoded has a size the layout must know before
        // it measures anything.
        self.sync_audio();
        self.sync_video();
        let moved = self.advance_videos();
        self.pending.extend(moved);
        // A drag captured the pointer and coalesced its moves: the server
        // hears one a frame rather than one per OS sample, and it hears it
        // here. Held back until the button came up instead, anything whose
        // shape only the server knows could not follow the hand -- a
        // slider hides that by moving its own thumb locally, a split pane
        // has nothing to hide it with and sat where it started.
        // 06 §2: a value the brake held goes out now, and it is the latest
        // -- never a backlog, because the comparison is against `sent`.
        let told = self.flush_track_change(false);
        self.pending.extend(told);
        let dragged = self.flush_drag_move();
        self.pending.extend(dragged);
        let scored = self.flush_score_move();
        self.pending.extend(scored);
        self.apply_score_drag();
        // A scroll in flight moves the view before layout; what it emits when
        // it lands is picked up by the next input or frame turn.
        let landed = self.advance_scroll();
        self.pending.extend(landed);
        let t_layout = Instant::now();
        let relaid = !self.layout_valid;
        // A hover left for this frame is settled on a fresh layout first;
        // what its local handlers restyle is laid out again below — cheap,
        // since only the restyled nodes lost their memoised measures.
        if self.pointer.hover_pending {
            self.ensure_layout();
            let (x, y) = (self.pointer.x, self.pointer.y);
            let settled = self.hover(x, y);
            self.pending.extend(settled);
        }
        self.ensure_layout();
        self.place_tracks();
        // 06 §5.1: a contact held still long enough to mean something. It
        // sends nothing while it is being held, so the clock is read here.
        let held = self.touch_hold();
        self.pending.extend(held);
        // 06 §6.4: a drag held at the edge of a list moves it. After layout,
        // because the band is measured against the boxes this frame placed.
        let carried = self.autoscroll();
        self.pending.extend(carried);
        let now = self.now;
        if let Some(due) = self.viewport_due {
            if now >= due {
                // One in flight at a time: until the server has answered the
                // last size, or has had long enough to, this one waits.
                let held = self.viewport_unanswered.map(|at| at + VIEWPORT_ANSWER_WAIT).filter(|until| now < *until);
                if let Some(until) = held {
                    self.viewport_due = Some(until);
                } else {
                    self.viewport_due = None;
                    self.viewport_unanswered = Some(now);
                    self.viewport_sent = Some(now);
                    self.pending.push(Frame::Viewport(self.viewport()));
                    trace(|| format!("viewport sent: {:.0}x{:.0}", self.size.w, self.size.h));
                }
            }
        }
        let ticks = self.time_updates();
        self.pending.extend(ticks);
        let woken = self.wake_events();
        self.pending.extend(woken);
        let settled = self.idle_changes();
        self.pending.extend(settled);
        let edited = self.idle_score_edits();
        self.pending.extend(edited);
        let placed = self.location_events();
        self.pending.extend(placed);
        // Spec 04 §7.1: a windowed list whose visible rows changed asks for
        // them — once the view has been still for a moment, not per frame
        // of a glide or a drag: a request a frame is a server render a
        // frame, and rows that will be scrolled past before they arrive.
        let settled = self.scroll_anim.is_none() && self.scroll_touched.is_none_or(|t| now.saturating_duration_since(t) >= WINDOW_SETTLE);
        let mut settle_due = None;
        let resized = self.resize_events();
        self.pending.extend(resized);
        // 03 §5.3: after the layout, so a node that pairs leaves behind the
        // box it actually occupied on the frame it was last seen.
        self.note_paired_boxes();
        // 03 §1.4: the scores' pages for the painter, and 06 §1.5: what each
        // engraving came to, for the server.
        let scored = self.settle_scores();
        self.pending.extend(scored);
        // 03 §1.5: the formulas' paths for the painter.
        self.settle_maths();
        if settled {
            let asked = self.window_events();
            self.pending.extend(asked);
        } else {
            // Still moving. A drag that has outrun the rows it holds would
            // show placeholders until it stopped; it asks for the rows it
            // is about to need instead, throttled, and the settle below
            // then finds nothing new to ask.
            let outran = self.window_outrun_events(now);
            self.pending.extend(outran);
            if self.scroll_anim.is_none() && !self.layout.windowed_lists().is_empty() {
                // Come back when it has.
                settle_due = Some(self.scroll_touched.map_or(now, |t| t + WINDOW_SETTLE));
            }
        }
        let layout_ms = t_layout.elapsed().as_secs_f64() * 1e3;
        self.redraw = false;
        let now = self.now;
        // A transition that has run its course paints its final colours
        // this frame -- the record's own, with no clock on them.
        self.anims.retain(|(ix, a)| !a.done(now) && self.session.node(*ix).is_some());
        self.movers.retain(|(ix, m)| !m.done(now) && self.session.node(*ix).is_some());
        let movers: Vec<(NodeIx, eui_render::Mover)> = self.movers.iter().map(|(ix, m)| (*ix, m.to_paint(now))).collect();
        let anims: Vec<(NodeIx, GpuAnim)> = self.anims.iter().map(|(ix, a)| (*ix, a.to_gpu(now))).collect();
        // A glide the vertex stage carries (04 §7): the content starts as
        // far from where the layout put it as the landing is from where
        // the glide began.
        let glides: Vec<(NodeIx, Glide)> = self
            .scroll_anim
            .filter(|a| a.gpu && a.armed)
            .map(|a| {
                let from = (a.to.0.round() - a.from.0, a.to.1.round() - a.from.1);
                (a.node, Glide { from, t0: -now.saturating_duration_since(a.start).as_secs_f32(), dur: a.duration.as_secs_f32(), smooth: a.smooth })
            })
            .into_iter()
            .collect();
        let editing = self.editing();
        // Hold, then fade: while it is held there is nothing to redraw
        // until the fade starts, so come back then rather than every frame
        // of the wait.
        let bars = self.scrollbars();
        if let Some((_, at)) = self.scrolled {
            let due = if self.now.saturating_duration_since(at) <= BAR_HOLD { at + BAR_HOLD } else { self.now + SPIN_FRAME };
            self.next_due = Some(self.next_due.map_or(due, |d| d.min(due)));
        }
        trace(|| format!("paint: focused={:?} editing={editing:?}", self.focused.and_then(|f| self.session.node(f)).map(|n| n.id)));
        // A sheet that grew or emptied itself part way through the paint has
        // moved every glyph packed before it, and the quads already built
        // this frame name where those used to be. Painted once more, then:
        // the generation is new, so nothing cached is reused, and what the
        // frame needs is packed afresh. Once, because a frame that needs
        // more glyphs than the largest sheet holds would only empty it
        // again, and its last glyphs are the most it can show.
        let mut tries = 0;
        let mut list = loop {
            let generation = self.atlas.generation();
            let list = paint(&mut Scene {
                session: &self.session,
                layout: &self.layout,
                theme: &self.resolved,
                text: &mut self.text,
                atlas: &mut self.atlas,
                images: &self.images,
                scale: self.scale,
                size: (device_w, device_h),
                focus: if self.focus_visible { self.focused } else { None },
                anims: &anims,
                movers: &movers,
                glides: &glides,
                cache: &mut self.paint_cache,
                editing,
                now: self.now.saturating_duration_since(self.epoch).as_secs_f32(),
                // 08 §3: without the grant the painter never builds a scene, so
                // there is no target, no fetch and nothing compiled -- not a
                // check that fails, a path that is not taken.
                scenes_allowed: self.granted & caps::SCENE != 0,
                scrollbar_hot: self.pointer.dragging_thumb.map(|(s, _)| s).or(self.pointer.over_scrollbar),
                scrollbars: &bars,
                scores: &self.score_paint,
            });
            tries += 1;
            if self.atlas.generation() == generation || tries > 1 {
                break list;
            }
            self.paint_cache.clear();
        };
        self.splice_departing(&mut list, now, (device_w, device_h));
        if list.wants_frame && self.next_due.is_none() {
            self.next_due = Some(now + SPIN_FRAME);
        }
        // What the accessibility tree is built from: the tree, its boxes, and
        // the focus. A frame that moved none of them — a transition drawn on
        // the CPU, a caret blinking — leaves the tree a screen reader has.
        if relaid || self.session.is_dirty() || self.focused != self.access_focus {
            self.access_serial = self.access_serial.wrapping_add(1).max(1);
            self.access_focus = self.focused;
        }
        self.session.clear_all_dirty();
        let text_stats = self.text.stats();
        trace(|| {
            let st = self.layout.stats();
            let layout =
                if relaid { format!("layout {layout_ms:.1} ms ({} measures, {} memo hits, {} rows measured)", st.measures, st.memo_hits, st.rows_measured) } else { "layout cached".to_owned() };
            let was = self.last_text_stats;
            let (pc, pw) = (self.paint_cache.stats(), self.last_paint_stats);
            format!(
                "paint: {layout}, paint {:.1} ms, {} quads, text this frame: {} hits, {} misses, {} reused, {} evicted; retained: {} as were, {} moved, {} rebuilt",
                t_layout.elapsed().as_secs_f64() * 1e3 - layout_ms,
                list.quads.len(),
                text_stats.hits.saturating_sub(was.hits),
                text_stats.misses.saturating_sub(was.misses),
                text_stats.reused.saturating_sub(was.reused),
                text_stats.evictions.saturating_sub(was.evictions),
                pc.hits.saturating_sub(pw.hits),
                pc.translated.saturating_sub(pw.translated),
                pc.rebuilt.saturating_sub(pw.rebuilt),
            )
        });
        self.last_text_stats = text_stats;
        self.last_paint_stats = self.paint_cache.stats();
        let moving = !self.nothing_on_the_clock();
        self.next_due = if self.anims.is_empty() && !moving && self.scroll_anim.is_none() && !list.wants_frame {
            None
        } else if self.scroll_anim.is_some() {
            // A glide at sixty, not a hundred and twenty-five. Every frame
            // of it lays the page out again — the rows a windowed list
            // shows move with the offset — and presents; on a display that
            // refreshes at 120 Hz an 8 ms cadence asked for both twice as
            // often as the eye needs, and a glide through the docs dialog
            // was a fifth of a core on macOS.
            Some(now + Duration::from_millis(16))
        } else if self.anims.is_empty() && !moving {
            // Only a spin: half the frames a transition gets. A revolution
            // is 1.2 s (03 §5), which is 12° a frame at thirty — smooth —
            // and thirty frames is half the work of sixty, on a display
            // that would otherwise be asked for a hundred and twenty.
            //
            // A scene is the exception, and it earns it: 33 ms of a cube
            // turning is visibly stepped in a way a spinner at the same
            // cadence is not. The interval comes off the list itself, so
            // the window can keep it while repeating a `gpu_only` frame
            // without asking the driver anything.
            let scene_frame = list.scenes.iter().filter(|s| s.flags & eui_render::SCENE_ANIMATED != 0 && s.fps > 0).map(|s| Duration::from_millis(1000 / u64::from(s.fps.clamp(1, 60)))).min();
            Some(now + scene_frame.map_or(SPIN_FRAME, |d| d.min(SPIN_FRAME)))
        } else {
            Some(now + Duration::from_millis(16))
        };
        let wake_due = self.wakes.iter().map(|(_, _, at)| *at).min();
        // The same for a node that asked where the machine is: without it
        // the list outlives the interval, the cached frame is handed back
        // instead of a real paint, and the event that was due is never
        // looked for. A clock nobody winds is not a clock.
        let locate_due = self.fix.and_then(|_| self.locators.iter().map(|(_, _, at)| *at).min());
        // And the same again for a field that has been typed into (06 §2).
        // This one is the easiest of the three to get half right: a keystroke
        // sets `touched`, this frame clears it, and 300 ms later the field is
        // untouched — so the deadline has to reach `until` as well as
        // `next_due`, or the cached list is handed back and the `change` is
        // never looked for. `others` feeds both, which is the whole of it.
        let change_due = self.edits.values().filter_map(|e| e.typed_at).min().map(|t| t + CHANGE_IDLE);
        let others = [settle_due, self.video_due, self.viewport_due, wake_due, locate_due, change_due, self.caret_due, self.score_edit_due];
        for due in others.into_iter().flatten() {
            self.next_due = Some(self.next_due.map_or(due, |d| d.min(due)));
        }
        // What this list cannot say for itself. A transition of the blur
        // is interpolated here, frame by frame, and a scroll in flight
        // moves the offset the layout bakes in: either one makes the next
        // frame a different list. Otherwise the list is the frame until
        // the last transition in it ends or the next timer fires -- the
        // colours between are the vertex stage's, from the list's own
        // clock, as a spin's angle is -- so the window can draw it again
        // without asking for it, at the transition's cadence, the spin's,
        // or not at all. Anything that reaches the driver puts an end to
        // that, because it may change what the tree paints.
        let cpu_owed = self.anims.iter().any(|(_, a)| !a.gpu()) || self.scroll_anim.is_some_and(|a| !a.gpu) || list.cpu_bound;
        let motion_end = self
            .anims
            .iter()
            .map(|(_, a)| a.start + a.duration)
            .chain(self.movers.iter().filter(|(_, m)| m.held.is_none()).map(|(_, m)| m.start + m.duration))
            .chain(self.departing.as_ref().filter(|d| d.go.held.is_none()).map(|d| d.go.start + d.go.duration))
            .chain(self.scroll_anim.map(|a| a.start + a.duration))
            .max();
        // A sound or a picture playing reports its position four times a
        // second (03 §7, §8), from a paint: the list holds until the next
        // report, whenever the window next draws it, and no frame is asked
        // for on its account -- that would be a wake-up a playing tab did
        // not have before.
        let report_due = (!self.mixer.is_empty() || !self.players.is_empty()).then(|| self.audio_reported.map_or(now, |t| t + Duration::from_millis(250)));
        // A decode in flight reaches the driver on its own, not through a
        // request, so nothing would end the repeat when it lands: the list
        // holds only until the next time the driver looks for it. Without
        // this a worker's picture, handed over while the page was still,
        // was never collected — every paint after it was the last list
        // again, answered by the window without asking.
        let decode_due = self.decoder.busy().then(|| now + crate::decode::DECODE_POLL);
        let until = others.into_iter().flatten().chain(report_due).chain(motion_end).chain(decode_due).min();
        let cadence = if !self.anims.is_empty() || moving || self.scroll_anim.is_some() { Some(Duration::from_millis(16)) } else { list.wants_frame.then_some(SPIN_FRAME) };
        list.gpu_only = !cpu_owed;
        list.repeat_until_ms = until.map_or(u32::MAX, |u| u32::try_from(u.saturating_duration_since(now).as_millis()).unwrap_or(u32::MAX));
        list.serial = next_serial();
        let list = Arc::new(list);
        self.cached = (!cpu_owed).then(|| Cached { target: (device_w, device_h), list: Arc::clone(&list), painted_at: now, until, cadence });
        self.touched = false;
        list
    }

    /// Spec 03 §8: look at the tree's `video` nodes and make the players
    /// agree with what they say. Walks the tree only after something
    /// changed it, like [`Self::sync_audio`].
    fn sync_video(&mut self) {
        if !self.video_dirty {
            return;
        }
        self.video_dirty = false;
        if self.session.root().is_none() {
            self.players.clear();
            self.movies.clear();
            self.framed.clear();
            self.video_sizes.clear();
            return;
        }
        let known = *self.session.atoms();
        let (a_src, a_playing, a_loop, a_position) = (known.src, known.playing, known.loop_, known.position);
        let mut live: Vec<u32> = Vec::new();
        let mut work: Vec<(u32, Hash, bool, bool, Option<i64>)> = Vec::new();
        for ix in self.session.media().iter().copied() {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            if node.kind != NodeKind::Video {
                continue;
            }
            let prop = |a: Option<u32>| a.and_then(|a| node.prop(a));
            let Some(Value::Asset(hash)) = prop(a_src) else {
                continue;
            };
            live.push(node.id);
            work.push((
                node.id,
                *hash,
                matches!(prop(a_playing), Some(Value::Bool(true))),
                matches!(prop(a_loop), Some(Value::Bool(true))),
                match prop(a_position) {
                    Some(Value::Int(ms)) => Some(*ms),
                    _ => None,
                },
            ));
        }
        self.players.retain(|id, _| live.contains(id));
        // What no node names any more goes: the frames, the size the layout
        // measured it by, and the note that a frame of it is in the sheet.
        // A picture a node still names stays, decoded or refused, so a tree
        // that keeps naming it does not decode it every time it changes.
        let named: HashSet<Hash> = work.iter().map(|w| w.1).collect();
        self.movies.retain(|h, _| named.contains(h));
        self.video_sizes.retain(|h, _| named.contains(h));
        self.framed.retain(|h, _| named.contains(h));
        for (id, hash, playing, looping, position) in work {
            let Some(movie) = self.movie(&hash) else {
                continue;
            };
            let entry = self.players.entry(id).or_insert_with(|| (hash, eui_video::Player::new()));
            // A node pointed at another picture starts that one over.
            if entry.0 != hash {
                *entry = (hash, eui_video::Player::new());
            }
            entry.1.playing = playing;
            entry.1.looping = looping;
            if let Some(ms) = position {
                let seen = self.video_at.get(&id).copied();
                if seen != Some(ms) {
                    self.video_at.insert(id, ms);
                    entry.1.seek(&movie, ms.max(0) as u64);
                }
            }
        }
        self.video_at.retain(|id, _| self.players.contains_key(id));
    }

    /// The decoded picture for a hash, if it has been: the first call hands
    /// it to be decoded and returns `None`. A failure is remembered so a tree
    /// that keeps naming it does not re-decode it every frame.
    fn movie(&mut self, hash: &Hash) -> Option<Arc<eui_video::Movie>> {
        if let Some(known) = self.movies.get(hash) {
            return known.clone();
        }
        // What the pictures already held leave of the session's room. A
        // picture refused for want of it is remembered as refused while a
        // node names it, like one that will not decode; the next tree that
        // names it after it was let go tries again.
        let held: usize = self.movies.values().flatten().map(|m| m.bytes()).sum();
        let work = crate::decode::Work::Movie { max: self.movie_budget.saturating_sub(held) };
        if !self.decoder.decoding(hash, work) {
            let bytes = self.assets.raw(hash)?;
            // Off this thread: a GIF is every frame composed, and this is
            // called from the paint. It lands in `take_decoded`, which marks
            // the node that names it and syncs the players again.
            self.decoder.submit(*hash, bytes, work);
        }
        None
    }

    /// Spec 03 §8: move every player to `now`, put the frame each one
    /// makes due into the atlas, and say when the next frame is. Returns
    /// the frames a picture's end produced.
    fn advance_videos(&mut self) -> Vec<Frame> {
        if self.players.is_empty() {
            self.video_clock = None;
            return Vec::new();
        }
        let now = self.now;
        let elapsed = self.video_clock.map_or(0, |t| now.saturating_duration_since(t).as_millis().min(u128::from(u64::MAX)) as u64);
        self.video_clock = Some(now);
        let mut out = Vec::new();
        let mut soonest: Option<u64> = None;
        let mut ids: Vec<u32> = self.players.keys().copied().collect();
        ids.sort_unstable();
        // Several nodes may name the same picture — a feed of cards with
        // one animation on them. They share the decoded frames and the
        // atlas region, so the first of them decides which frame is up;
        // otherwise they would overwrite each other's frame every paint.
        let mut uploaded: Vec<Hash> = Vec::new();
        for id in ids {
            let Some((hash, player)) = self.players.get_mut(&id) else {
                continue;
            };
            let (hash, mut player) = (*hash, player.clone());
            let Some(movie) = self.movies.get(&hash).cloned().flatten() else {
                continue;
            };
            let changed = player.advance(&movie, elapsed);
            let ended = player.take_ended();
            let index = player.index();
            if let Some(next) = player.next_frame_in_ms(&movie) {
                soonest = Some(soonest.map_or(next, |s: u64| s.min(next)));
            }
            if let Some(slot) = self.players.get_mut(&id) {
                slot.1 = player;
            }
            // The first frame of a picture is packed; the ones after it
            // overwrite the same region, so a video costs one region.
            let first_for_picture = !uploaded.contains(&hash);
            uploaded.push(hash);
            let fresh = self.framed.get(&hash) != Some(&index);
            if first_for_picture && (changed || fresh) {
                if let Some(frame) = movie.frames().get(index) {
                    let packed = self.images.get(&hash).is_some();
                    let ok = if packed { self.images.update(&hash, &frame.rgba) } else { self.images.insert(hash, movie.width(), movie.height(), &frame.rgba).is_some() };
                    if ok {
                        self.framed.insert(hash, index);
                        self.redraw = true;
                    }
                }
            }
            if ended {
                if let Some(ix) = self.session.lookup(id) {
                    out.extend(self.emit(ix, EventKind::Ended, Value::Null));
                }
            }
        }
        // Sleep exactly until the next frame is due, and not a moment less.
        self.video_due = soonest.map(|ms| now + Duration::from_millis(ms.max(1)));
        out
    }

    /// Where a video node's picture is, in milliseconds from its start.
    /// The client owns this clock; the server sees it only through
    /// `time_update`.
    pub fn video_position_ms(&self, node: u32) -> Option<u64> {
        self.players.get(&node).map(|(_, p)| p.position_ms())
    }

    /// True while any picture is loaded.
    pub fn video_playing(&self) -> bool {
        self.players.values().any(|(_, p)| p.playing)
    }

    /// Spec 03 §7: look at the tree's `audio` nodes — what they name,
    /// what they should be doing — and make the mixer agree. Cheap when
    /// nothing changed: the walk happens only after a batch or a local
    /// handler touched the tree.
    fn sync_audio(&mut self) {
        if !self.audio_dirty {
            return;
        }
        self.audio_dirty = false;
        if self.session.root().is_none() {
            self.mixer.retain(&[]);
            self.audio_at.clear();
            self.audio_src.clear();
            self.audio_seq.clear();
            self.note_files.clear();
            self.sounds.clear();
            return;
        }
        let known = *self.session.atoms();
        let (a_src, a_playing, a_volume, a_loop, a_position) = (known.src, known.playing, known.volume, known.loop_, known.position);
        let (a_font, a_notes, a_seq) = (known.soundfont, known.notes, known.notes_seq);
        let mut live: Vec<u32> = Vec::new();
        let mut work: Vec<Sounding> = Vec::new();
        let mut notes_named: HashSet<Hash> = HashSet::new();
        let mut waiting: Vec<Vec<Hash>> = Vec::new();
        for ix in self.session.media().iter().copied() {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            if node.kind != NodeKind::Audio {
                continue;
            }
            let prop = |a: Option<u32>| a.and_then(|a| node.prop(a));
            let font: Vec<Hash> = match prop(a_font) {
                Some(Value::List(parts)) => parts
                    .iter()
                    .filter_map(|v| match v {
                        Value::Asset(h) => Some(*h),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            // A node is a sound or a player of commands, not both (03 §7):
            // with an `src`, its `notes` are not looked at.
            // An edited score's note (03 §1.4 `voice`) plays here in place of
            // the node's own commands, until the server plays one of its own.
            let server_seq = match prop(a_seq) {
                Some(Value::Int(n)) => Some(*n),
                _ => None,
            };
            let local = self.local_notes.get(&node.id).filter(|l| l.server_seq == server_seq).map(|l| (Value::List(l.list.clone()), l.seq));
            let commands = local.as_ref().map(|(v, _)| v).or_else(|| prop(a_notes));
            let (asset, seq) = match (prop(a_src), commands) {
                (Some(Value::Asset(hash)), _) => (*hash, None),
                (None | Some(Value::Null), Some(Value::List(list))) => {
                    let Some(file) = notes_file(list) else {
                        trace(|| format!("audio: node {} has notes that are not MIDI commands", node.id));
                        continue;
                    };
                    let hash = *blake3::hash(&file).as_bytes();
                    self.note_files.entry(hash).or_insert_with(|| Arc::new(file));
                    notes_named.insert(hash);
                    let seq = local.as_ref().map_or(server_seq.unwrap_or(0), |(_, seq)| *seq);
                    (hash, Some(seq))
                }
                // Nothing to play yet. A bank it names is parsed all the
                // same, so the first note does not wait for 30 MB.
                _ => {
                    if !font.is_empty() {
                        waiting.push(font);
                    }
                    continue;
                }
            };
            let control = Control {
                // Commands play when they arrive; `playing` is a recording's.
                playing: seq.is_some() || matches!(prop(a_playing), Some(Value::Bool(true))),
                volume: match prop(a_volume) {
                    Some(Value::Int(v)) => (*v as f32 / 100.0).clamp(0.0, 1.0),
                    Some(Value::Float(v)) => (*v as f32).clamp(0.0, 1.0),
                    _ => 1.0,
                },
                looping: seq.is_none() && matches!(prop(a_loop), Some(Value::Bool(true))),
            };
            let position = match prop(a_position) {
                Some(Value::Int(ms)) if seq.is_none() => Some(*ms),
                _ => None,
            };
            live.push(node.id);
            work.push(Sounding { id: node.id, asset, key: asset, bank: None, font, control, position, seq });
        }
        self.note_files.retain(|h, _| notes_named.contains(h));
        self.mixer.retain(&live);
        self.audio_at.retain(|id, _| live.contains(id));
        self.audio_src.retain(|id, _| live.contains(id));
        self.audio_seq.retain(|id, _| live.contains(id));
        self.audio_level.retain(|id, _| live.contains(id));
        // A MIDI file with a bank that has been parsed is decoded under a
        // key of its own; until the bank is there, it is the file alone,
        // played on the client's voices.
        let mut banks_named: HashSet<Hash> = HashSet::new();
        for parts in waiting {
            let key = bank_key(&parts);
            banks_named.insert(key);
            let _ = self.bank(key, &parts);
        }
        for w in &mut work {
            if w.font.is_empty() {
                continue;
            }
            let bank_key = bank_key(&w.font);
            banks_named.insert(bank_key);
            let Some(bank) = self.bank(bank_key, &w.font) else {
                continue;
            };
            let midi = w.seq.is_some() || self.assets.raw(&w.asset).is_some_and(|b| eui_audio::midi::is_midi(&b));
            if midi {
                let mut h = blake3::Hasher::new();
                h.update(&w.asset);
                h.update(&bank_key);
                w.key = *h.finalize().as_bytes();
                w.bank = Some(bank);
            }
        }
        // Parsed once a session: a bank no node names is kept while there
        // are no more than two, so a player that leaves the tree and comes
        // back does not parse its 30 MB again.
        if self.banks.len() > 2 {
            self.banks.retain(|k, _| banks_named.contains(k));
        }
        // A decoded sound lives as long as a node names it. The mixer has
        // already let go of the sources whose nodes went; this lets go of
        // the samples behind them, which were most of the memory.
        let named: HashSet<Hash> = work.iter().map(|w| w.key).collect();
        self.sounds.retain(|h, _| named.contains(h));
        for Sounding { id, asset, key, bank, control, position, seq, .. } in work {
            let had = self.audio_src.get(&id).copied();
            // Load when the node is new to the mixer, and again when it is
            // pointed at a different asset: same node, another sound. A
            // player of commands loads when its `notes_seq` moves.
            let fresh = match seq {
                Some(seq) => self.audio_seq.get(&id) != Some(&seq),
                None => !self.mixer.has(id) || had.map(|h| h.1) != Some(key),
            };
            if fresh {
                match self.sound(&key, &asset, bank) {
                    Some(sound) => {
                        // The same file, its bank arrived: carry on from
                        // where the client's own voices had got to.
                        let carry = if seq.is_none() && had.is_some_and(|h| h.0 == asset) { self.mixer.position_ms(id) } else { None };
                        if !self.mixer.load(id, sound) {
                            trace(|| format!("audio: node {id} refused, {} sources already", self.mixer.len()));
                            continue;
                        }
                        self.audio_src.insert(id, (asset, key));
                        if let Some(seq) = seq {
                            self.audio_seq.insert(id, seq);
                        }
                        match carry {
                            Some(ms) => self.mixer.seek(id, ms),
                            // A new sound starts at its own beginning; the
                            // position the tree carries is applied below
                            // only when it changed, which a fresh source
                            // has not.
                            None => {
                                self.audio_at.remove(&id);
                            }
                        }
                    }
                    // Not fetched yet, or it failed: the node stays silent.
                    None => continue,
                }
            }
            self.mixer.control(id, control);
            if let Some(ms) = position {
                if self.audio_at.get(&id) != Some(&ms) {
                    self.audio_at.insert(id, ms);
                    self.mixer.seek(id, ms.max(0) as u64);
                }
            }
        }
    }

    /// The decoded sound under `key`, if it has been: the first call hands
    /// `asset`'s bytes to be decoded — with `bank`, when it is a MIDI file
    /// to be played on one — and returns `None`. A sound that will not
    /// decode is remembered as such, so a tree that keeps naming it does
    /// not re-decode it every frame.
    fn sound(&mut self, key: &Hash, asset: &Hash, bank: Option<Arc<eui_audio::midi::Bank>>) -> Option<Arc<eui_audio::Sound>> {
        if let Some(known) = self.sounds.get(key) {
            return known.clone();
        }
        let held: usize = self.sounds.values().flatten().map(|s| s.bytes()).sum();
        let work = crate::decode::Work::Sound { max: self.sound_budget.saturating_sub(held) };
        if !self.decoder.decoding(key, work) {
            let bytes = self.note_files.get(asset).cloned().or_else(|| self.assets.raw(asset))?;
            // Off this thread, and out from under the lock the audio
            // callback takes: a sound playing while another decodes keeps
            // playing. It lands in `take_decoded`, which syncs the mixer.
            self.decoder.submit_with(*key, bytes, work, bank);
        }
        None
    }

    /// The bank whose parts are `parts`, once parsed. The first call with
    /// every part fetched hands their concatenation to the decoder; a
    /// part that failed, or a bank past [`eui_audio::midi::MAX_SOUNDFONT_BYTES`],
    /// is remembered as no bank, and the client's voices play.
    fn bank(&mut self, key: Hash, parts: &[Hash]) -> Option<Arc<eui_audio::midi::Bank>> {
        if let Some(known) = self.banks.get(&key) {
            return known.clone();
        }
        if self.decoder.decoding(&key, crate::decode::Work::Bank) {
            return None;
        }
        // A part that failed is not a bank that failed: the store asks
        // for it again (`asset_retry`), and a bank remembered as none on
        // its first miss would stay none after the retry brought it.
        if let Some(why) = parts.iter().find_map(|p| self.assets.failure(p)) {
            trace(|| format!("audio: soundfont waits, a part failed ({why}); the client's own voices play meanwhile"));
            return None;
        }
        let mut bytes = Vec::new();
        for part in parts {
            let Some(raw) = self.assets.raw(part) else {
                trace(|| format!("audio: soundfont waits for part {}", &crate::assets::hex(part)[..8]));
                return None;
            };
            if bytes.len().saturating_add(raw.len()) > eui_audio::midi::MAX_SOUNDFONT_BYTES {
                eprintln!("eui: soundfont: past {} MiB; the client's own voices play instead", eui_audio::midi::MAX_SOUNDFONT_BYTES >> 20);
                self.banks.insert(key, None);
                return None;
            }
            bytes.extend_from_slice(&raw);
        }
        trace(|| format!("audio: soundfont of {} parts, {} kB, handed to the decoder", parts.len(), bytes.len() / 1024));
        self.decoder.submit(key, Arc::new(bytes), crate::decode::Work::Bank);
        None
    }

    /// Mix the sounds that are playing into `out`, `channels` samples a
    /// frame at `rate` frames a second. Called by the window's audio
    /// thread — the only part of the driver another thread reaches — and
    /// returns the frames a source's end produced, to send.
    pub fn fill_audio(&mut self, out: &mut [f32], channels: u16, rate: u32) -> Vec<Frame> {
        if self.mixer.rate() != rate {
            self.mixer.set_rate(rate);
        }
        let ended = self.mixer.fill(out, channels);
        let mut frames = Vec::new();
        for id in ended {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            frames.extend(self.emit(ix, EventKind::Ended, Value::Null));
        }
        frames
    }

    /// Bytes of decoded sound and of decoded moving pictures this session
    /// holds, in that order: what spec 10's two session ceilings are
    /// measured against.
    pub fn media_bytes(&self) -> (usize, usize) {
        (self.sounds.values().flatten().map(|s| s.bytes()).sum(), self.movies.values().flatten().map(|m| m.bytes()).sum())
    }

    /// Lower the two session ceilings on decoded media, so a test can reach
    /// them with a sound of a few hundred bytes rather than 256 MiB of one.
    #[doc(hidden)]
    pub fn set_media_budgets(&mut self, sound: usize, movie: usize) {
        self.sound_budget = sound.min(MAX_SOUND_BYTES);
        self.movie_budget = movie.min(MAX_MOVIE_BYTES);
    }

    /// True while any sound is playing: the window keeps its device open
    /// and its buffer fed only then.
    pub fn audio_playing(&self) -> bool {
        !self.mixer.is_empty()
    }

    /// Spec 03 §7 and §8: `time_update` for the sounds and pictures whose
    /// node asks for it, at most four a second — a progress bar's input.
    fn time_updates(&mut self) -> Vec<Frame> {
        if self.mixer.is_empty() && self.players.is_empty() {
            return Vec::new();
        }
        let now = self.now;
        if self.audio_reported.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(250)) {
            return Vec::new();
        }
        let playing: Vec<u32> = self
            .session
            .media()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.kind == NodeKind::Audio && n.handler(EventKind::TimeUpdate).is_some())
            .map(|n| n.id)
            .filter(|id| self.mixer.playing(*id))
            .collect();
        // The same for pictures: the node asks, the client answers.
        let moving: Vec<(u32, u64, u64)> = {
            self.session
                .media()
                .iter()
                .filter_map(|ix| self.session.node(*ix))
                .filter(|n| n.kind == NodeKind::Video && n.handler(EventKind::TimeUpdate).is_some())
                .filter_map(|n| {
                    let (hash, player) = self.players.get(&n.id)?;
                    let movie = self.movies.get(hash)?.as_ref()?;
                    player.playing.then(|| (n.id, player.position_ms(), movie.duration_ms()))
                })
                .collect()
        };
        // Not `playing`: a source that paused or ended owes its meter one
        // last zero. `fill` skips a stopped source, so its peak drains to
        // nothing and the bar falls once, which is what an instrument does.
        let metered: Vec<u32> = self
            .session
            .media()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.kind == NodeKind::Audio && n.handler(EventKind::Level).is_some())
            .map(|n| n.id)
            .filter(|id| self.mixer.has(*id))
            .collect();
        if playing.is_empty() && moving.is_empty() && metered.is_empty() {
            return Vec::new();
        }
        self.audio_reported = Some(now);
        let mut out = Vec::new();
        for id in playing {
            let (Some(ix), Some(at), Some(len)) = (self.session.lookup(id), self.mixer.position_ms(id), self.mixer.duration_ms(id)) else {
                continue;
            };
            out.extend(self.emit(ix, EventKind::TimeUpdate, Value::List(vec![Value::Int(at as i64), Value::Int(len as i64)])));
        }
        for (id, at, len) in moving {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            out.extend(self.emit(ix, EventKind::TimeUpdate, Value::List(vec![Value::Int(at as i64), Value::Int(len as i64)])));
        }
        // Drain every metered source even when nothing is sent for it:
        // a peak left in place is a spike that surfaces later, under a
        // sound that was never that loud.
        for id in metered {
            let Some(peak) = self.mixer.take_peak(id) else {
                continue;
            };
            let pair = (level_pct(peak.0), level_pct(peak.1));
            if self.audio_level.get(&id) == Some(&pair) {
                continue;
            }
            self.audio_level.insert(id, pair);
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            out.extend(self.emit(ix, EventKind::Level, Value::List(vec![Value::Int(pair.0), Value::Int(pair.1)])));
        }
        out
    }

    /// Spec 06 §1.1: the nodes that asked to be woken.
    ///
    /// A node carrying a `wake` prop (milliseconds) and a `wake` handler
    /// is sent one `wake` event every period for as long as it carries
    /// both — the only event nobody caused, and the only way an
    /// application can watch something that moves without it. The period
    /// has a floor and the count a ceiling ([`MIN_WAKE_MS`],
    /// [`MAX_WAKES`]): a server that asks for a thousand clocks gets four,
    /// slowly.
    ///
    /// A clock already running keeps its phase across re-renders: only a
    /// node that was not waking before, or whose period changed, is armed
    /// afresh.
    fn wake_events(&mut self) -> Vec<Frame> {
        if self.wake_dirty {
            self.wake_dirty = false;
            self.collect_wakes();
        }
        if self.wakes.is_empty() {
            return Vec::new();
        }
        let now = self.now;
        let mut out = Vec::new();
        let mut due: Vec<u32> = Vec::new();
        for (id, period, at) in self.wakes.iter_mut() {
            if *at <= now {
                due.push(*id);
                // From now, not from the missed instant: a window that was
                // not painted for a second does not owe five events.
                *at = now + *period;
            }
        }
        for id in due {
            let Some(ix) = self.session.lookup(id) else {
                continue;
            };
            out.extend(self.emit(ix, EventKind::Wake, Value::Null));
        }
        out
    }

    /// Spec 06 §1.2: the nodes that asked where the machine is, answered on
    /// their own interval from the freshest fix the window handed over.
    ///
    /// Four things must all hold, and every one of them is checked here:
    /// the `location` capability was granted, the window has the input, a
    /// fix exists, and the node's interval has elapsed. Without the first
    /// there is no list to walk — a capability that was not granted has no
    /// code path, and the tree is not even read for it.
    fn location_events(&mut self) -> Vec<Frame> {
        if self.granted & caps::LOCATION == 0 {
            self.locators.clear();
            return Vec::new();
        }
        if self.locate_dirty {
            self.locate_dirty = false;
            self.collect_locators();
        }
        if self.locators.is_empty() || !self.in_front {
            return Vec::new();
        }
        let Some(fix) = self.fix else { return Vec::new() };
        let now = self.now;
        let mut due: Vec<u32> = Vec::new();
        for (id, period, at) in self.locators.iter_mut() {
            if *at <= now {
                due.push(*id);
                // From now, as a wake is: a window that was not painted for
                // a minute does not owe sixty fixes.
                *at = now + *period;
            }
        }
        let [lat, lon, accuracy] = fix.coarse();
        let mut out = Vec::new();
        for id in due {
            let Some(ix) = self.session.lookup(id) else { continue };
            out.extend(self.emit(ix, EventKind::Location, Value::List(vec![Value::Float(lat), Value::Float(lon), Value::Float(accuracy)])));
        }
        out
    }

    /// Walk the tree for the nodes that asked where the machine is. The
    /// twin of [`Self::collect_wakes`], down to keeping the phase of the
    /// ones already running.
    fn collect_locators(&mut self) {
        if self.session.root().is_none() {
            self.locators.clear();
            return;
        }
        let Some(atom) = self.session.atoms().locate else {
            self.locators.clear();
            return;
        };
        let now = self.now;
        let asked: Vec<(u32, Duration)> = self
            .session
            .locators()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.handler(EventKind::Location).is_some())
            .filter_map(|n| match n.prop(atom) {
                Some(Value::Int(ms)) if *ms > 0 => Some((n.id, Duration::from_millis((*ms as u64).max(MIN_LOCATE_MS)))),
                _ => None,
            })
            .take(MAX_LOCATORS)
            .collect();
        let old = std::mem::take(&mut self.locators);
        self.locators = asked
            .into_iter()
            .map(|(id, period)| {
                let kept = old.iter().find(|(o, p, _)| *o == id && *p == period).map(|(_, _, at)| *at);
                (id, period, kept.unwrap_or(now))
            })
            .collect();
    }

    /// Walk the tree for the nodes that ask to be woken, keeping the phase
    /// of the ones already running.
    fn collect_wakes(&mut self) {
        if self.session.root().is_none() {
            self.wakes.clear();
            return;
        }
        let Some(atom) = self.session.atoms().wake else {
            self.wakes.clear();
            return;
        };
        let now = self.now;
        let asked: Vec<(u32, Duration)> = self
            .session
            .wakers()
            .iter()
            .filter_map(|ix| self.session.node(*ix))
            .filter(|n| n.handler(EventKind::Wake).is_some())
            .filter_map(|n| match n.prop(atom) {
                Some(Value::Int(ms)) if *ms > 0 => Some((n.id, Duration::from_millis((*ms as u64).max(MIN_WAKE_MS)))),
                _ => None,
            })
            .take(MAX_WAKES)
            .collect();
        let old = std::mem::take(&mut self.wakes);
        self.wakes = asked
            .into_iter()
            .map(|(id, period)| {
                let kept = old.iter().find(|(o, p, _)| *o == id && *p == period).map(|(_, _, at)| *at);
                (id, period, kept.unwrap_or(now + period))
            })
            .collect();
    }

    /// Spec 04 §7.1: for every windowed list laid out this frame, the rows
    /// in view plus a viewport of margin; emitted as `window` when the
    /// range differs from the one last reported for that node.
    /// A score's content box: its origin and its width, where the music is
    /// laid out and where a press is measured from.
    fn score_box(&self, ix: NodeIx) -> Option<(f32, f32, f32)> {
        let rect = self.layout.rect(ix)?;
        let node = self.session.node(ix)?;
        let (l, t, r) = match self.layout.style_for(node.owner, node.style) {
            Some(st) => (st.border.l + st.padding.l, st.border.t + st.padding.t, st.border.r + st.padding.r),
            None => (0.0, 0.0, 0.0),
        };
        Some((rect.x + l, rect.y + t, (rect.w - l - r).max(0.0)))
    }

    /// Spec 03 §1.4 and 06 §1.5, after a layout: each score's page as the
    /// painter draws it, rebuilt only when its engraving, its page or what
    /// colours it changed; and a `score_info` for each engraving a score with
    /// that handler has not reported yet.
    fn settle_scores(&mut self) -> Vec<Frame> {
        let mut out = Vec::new();
        let known = *self.session.atoms();
        let mut seen: Vec<u32> = Vec::with_capacity(self.session.scores().len());
        for ix in self.session.scores().to_vec() {
            let Some(id) = self.session.node(ix).map(|n| n.id) else { continue };
            let Some((_, _, width)) = self.score_box(ix) else { continue };
            let Some(props) = self.session.score_props(ix) else { continue };
            let page_index = props.page_index;
            let engraving = self.scores.engraving(&props, width);
            drop(props);
            seen.push(id);
            let node = self.session.node(ix);
            let prop = |a: Option<u32>| a.and_then(|a| node.and_then(|n| n.prop(a)));
            let (ink, marks, lit) = (prop(known.colour).cloned().unwrap_or_else(|| Value::Str("text.default".into())), prop(known.marks).cloned(), prop(known.lit).cloned());
            // 03 §1.4: the note of a chord the arrows move is the one that
            // shows, on a score the client edits.
            let active = self.editing_score(ix).map(|(_, selected)| (selected, node.and_then(|n| self.score_heads.get(&(n.owner, n.id))).filter(|(item, _)| *item == selected).map(|(_, d)| *d)));
            let looks = {
                use std::hash::{Hash as _, Hasher as _};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{ink:?}{marks:?}{lit:?}{active:?}").hash(&mut h);
                h.finish()
            };
            let page = engraving.page_shown(page_index);
            let built_from = (engraving.serial, page, looks);
            if self.score_painted.get(&id) != Some(&built_from) {
                let paths = Arc::new(crate::score::page_paths(&engraving, page_index, &ink, marks.as_ref(), lit.as_ref(), active));
                self.score_paint.retain(|(n, _)| *n != id);
                self.score_paint.push((id, paths));
                self.score_painted.insert(id, built_from);
            }
            // 06 §1.5: music with edits not yet reported is not the
            // server's to hear about; its engraving is reported once they
            // are, and the server's own `src` for it is the same engraving.
            let edited = node.is_some_and(|n| self.score_edits.contains_key(&(n.owner, n.id)));
            if !edited && self.score_infos.get(&id) != Some(&engraving.serial) && self.target(ix, EventKind::ScoreInfo).is_some() {
                self.score_infos.insert(id, engraving.serial);
                out.extend(self.emit(ix, EventKind::ScoreInfo, crate::score::info_payload(&engraving)));
            }
        }
        // A formula's paths share the list (03 §1.5): `settle_maths` keeps
        // those.
        self.score_paint.retain(|(n, _)| seen.contains(n) || self.math_painted.contains_key(n));
        self.score_painted.retain(|n, _| seen.contains(n));
        self.score_infos.retain(|n, _| seen.contains(n));
        out
    }

    /// Spec 03 §1.5: each `math` node's formula as the painter draws it, in
    /// its colour, built again only when the formula or the colour changed.
    /// The formula is the one layout measured: the same props at the
    /// node's own font size find it kept.
    fn settle_maths(&mut self) {
        let known = *self.session.atoms();
        let mut seen: Vec<u32> = Vec::with_capacity(self.session.maths().len());
        for ix in self.session.maths().to_vec() {
            let Some(node) = self.session.node(ix) else { continue };
            let id = node.id;
            let ink = known.colour.and_then(|a| node.prop(a)).cloned().unwrap_or_else(|| Value::Str("text.default".into()));
            let size = eui_layout::Style::resolve(&self.session.style_of(ix), &self.resolved).font.size;
            let Some(formula) = self.session.math_props(ix, size).and_then(|p| self.maths.formula(&p)) else { continue };
            seen.push(id);
            let looks = {
                use std::hash::{Hash as _, Hasher as _};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{ink:?}").hash(&mut h);
                h.finish()
            };
            let built_from = (Arc::as_ptr(&formula) as usize, looks);
            if self.math_painted.get(&id) != Some(&built_from) {
                let paths = Arc::new(crate::math::paths(&formula, &ink));
                self.score_paint.retain(|(n, _)| *n != id);
                self.score_paint.push((id, paths));
                self.math_painted.insert(id, built_from);
            }
        }
        let scores = self.session.scores().iter().filter_map(|ix| self.session.node(*ix).map(|n| n.id)).collect::<Vec<_>>();
        self.score_paint.retain(|(n, _)| seen.contains(n) || scores.contains(n));
        self.math_painted.retain(|n, _| seen.contains(n));
    }

    /// Spec 06 §1.5: where in the music a press, a move while pressed or a
    /// release on a score landed, for the nearest `score_pick` handler. A
    /// score with no music — refused, or not engraved — sends nothing.
    fn score_pick(&mut self, from: NodeIx, phase: i64, x: f32, y: f32, button: u8) -> Vec<Frame> {
        let Some((target, _)) = self.target(from, EventKind::ScorePick) else {
            return Vec::new();
        };
        if self.session.node(target).map(|n| n.kind) != Some(NodeKind::Score) {
            return Vec::new();
        }
        let Some((bx, by, width)) = self.score_box(target) else {
            return Vec::new();
        };
        let Some(props) = self.session.score_props(target) else {
            return Vec::new();
        };
        let page_index = props.page_index;
        let engraving = self.scores.engraving(&props, width);
        drop(props);
        let (lx, ly) = (x - bx, y - by);
        let Some(p) = crate::score::pick(&engraving, page_index, lx, ly) else {
            return Vec::new();
        };
        let payload = crate::score::pick_payload(phase, button, &p, lx, ly);
        self.emit(target, EventKind::ScorePick, payload)
    }

    // ------------------------------------------- a score that edits itself
    //
    // 03 §1.4, protocol 10. A score carrying `edit: ["pitch"]`, a `selected`
    // item and a `score_edit` handler moves that item's pitch under a drag
    // and the arrows without asking, rewrites its own `src`, and reports the
    // pitches once they settle (06 §1.5, §2).

    /// The prop `name` of `ix`, when the server has named it at all.
    fn named_prop(&self, ix: NodeIx, name: &str) -> Option<&Value> {
        let atom = self.session.atom_id(name)?;
        self.session.node(ix)?.prop(atom)
    }

    /// The score at or above `ix` that edits its own pitches, and the item
    /// it has selected.
    fn editing_score(&self, ix: NodeIx) -> Option<(NodeIx, usize)> {
        let s = self.ancestor_where(ix, |k| matches!(k, NodeKind::Score))?;
        self.session.handler(s, EventKind::ScoreEdit)?;
        let pitch = match self.named_prop(s, "edit")? {
            Value::List(what) => what.iter().any(|v| match v {
                Value::Str(t) => t == "pitch",
                Value::Atom(a) => self.session.atom(*a) == Some("pitch"),
                _ => false,
            }),
            _ => false,
        };
        let selected = match self.named_prop(s, "selected")? {
            Value::Int(n) => usize::try_from(*n).ok()?,
            _ => return None,
        };
        pitch.then_some((s, selected))
    }

    /// The score the arrows move: the one with focus, or the first that
    /// edits under the node with focus — the one a press on the score
    /// focused (03 §3).
    #[cfg(feature = "score")]
    fn focused_score(&self) -> Option<(NodeIx, usize)> {
        let f = self.focused?;
        if let Some(found) = self.editing_score(f) {
            return Some(found);
        }
        let mut stack = vec![f];
        while let Some(ix) = stack.pop() {
            if self.session.node(ix).map(|n| n.kind) == Some(NodeKind::Score) {
                if let Some(found) = self.editing_score(ix) {
                    return Some(found);
                }
            }
            stack.extend(self.session.children(ix).iter().rev().copied());
        }
        None
    }

    /// The source of `s` and its note `item`, when that note can be moved
    /// here: not a rest, and not in a source the client may not edit.
    #[cfg(feature = "score")]
    fn score_note(&self, s: NodeIx, item: usize) -> Option<(String, eui_score::edit::Item)> {
        let src = self.session.score_props(s)?.src.into_owned();
        let it = eui_score::edit::item(&src, item).ok()??;
        Some((src, it))
    }

    /// Where in the music of `s` the point `(x, y)` is (06 §1.5).
    /// Where in the music of `s` the point `(x, y)` is (06 §1.5), and half
    /// a staff space in px as it is drawn.
    #[cfg(feature = "score")]
    fn score_pick_at(&mut self, s: NodeIx, x: f32, y: f32) -> Option<(crate::score::Pick, f32)> {
        let (bx, by, width) = self.score_box(s)?;
        let props = self.session.score_props(s)?;
        let page_index = props.page_index;
        let engraving = self.scores.engraving(&props, width);
        drop(props);
        let half = (engraving.laid.as_ref().ok()?.sp / 2.0) as f32;
        Some((crate::score::pick(&engraving, page_index, x - bx, y - by)?, half))
    }

    /// A press that the score takes for itself: on its selected note, near
    /// enough to be on it. The head goes to the line under the hand at once,
    /// and the moves that follow are the client's.
    #[cfg(feature = "score")]
    fn score_press(&mut self, ix: NodeIx, x: f32, y: f32) -> Option<Vec<Frame>> {
        let (s, selected) = self.editing_score(ix)?;
        let (p, half) = self.score_pick_at(s, x, y)?;
        if p.near != selected as i64 || p.gap > 2.0 || half <= 0.0 {
            return None;
        }
        let (_, it) = self.score_note(s, selected)?;
        // A click selects; it does not move. The head nearest the line
        // pressed is the one a drag will carry.
        let pressed = eui_score::edit::at_position(it.clef, it.fifths, p.pos).0;
        let head = it.heads.iter().enumerate().min_by_key(|(_, h)| (h.0 - pressed).abs()).map_or(0, |(k, _)| k);
        if let (Some(n), Some(&(d, _))) = (self.session.node(s), it.heads.get(head)) {
            self.score_heads.insert((n.owner, n.id), (it.item, d));
        }
        self.pointer.score_drag = Some(ScoreDrag { node: s, at: None, y, half, item: it, head });
        let takes_keys = self.ancestor_keyed(s);
        Some(self.set_focus(takes_keys, false))
    }

    /// Which head of a chord a press on a score chose, kept for the arrows
    /// (03 §1.4) — a press the server answers by selecting the note too, or
    /// the arrows would move the top head of a chord the hand pointed into.
    #[cfg(feature = "score")]
    fn score_remember_press(&mut self, ix: NodeIx, x: f32, y: f32) {
        let Some(s) = self.ancestor_where(ix, |k| matches!(k, NodeKind::Score)) else {
            return;
        };
        let Some((p, _)) = self.score_pick_at(s, x, y) else {
            return;
        };
        let Ok(item) = usize::try_from(p.near) else {
            return;
        };
        if p.gap > 2.0 {
            return;
        }
        let Some((_, it)) = self.score_note(s, item) else {
            return;
        };
        let pressed = eui_score::edit::at_position(it.clef, it.fifths, p.pos).0;
        let Some(&(d, _)) = it.heads.get(eui_score::edit::nearest_head(&it, pressed)) else {
            return;
        };
        if let Some(n) = self.session.node(s) {
            // A head chosen in a chord is drawn as chosen: a frame is owed.
            if self.score_heads.insert((n.owner, n.id), (item, d)) != Some((item, d)) {
                self.touched = true;
                self.redraw = true;
            }
        }
    }

    /// The hand's last place under a score drag, applied once a frame: the
    /// held head moves by the lines and spaces travelled since the press.
    #[cfg(feature = "score")]
    fn apply_score_drag(&mut self) {
        let Some(drag) = self.pointer.score_drag.as_mut() else {
            return;
        };
        let Some((_, y)) = drag.at.take() else {
            return;
        };
        let drag = drag.clone();
        let Some(&(from, _)) = drag.item.heads.get(drag.head) else {
            return;
        };
        // Half spaces travelled, up positive: the hand alone decides — a
        // step of the key each, or with Shift held a semitone each.
        let by = ((drag.y - y) / drag.half).round() as i64;
        let Some(&start) = drag.item.heads.get(drag.head) else {
            return;
        };
        // The held head alone, moved: its new pitch is the one the arrows
        // go on from.
        let alone = eui_score::edit::Item { heads: vec![start], spans: Vec::new(), ..drag.item.clone() };
        let (moved, to) = if self.held & 1 != 0 {
            (eui_score::edit::dragged_chromatic(&drag.item, drag.head, start, by), eui_score::edit::dragged_chromatic(&alone, 0, start, by))
        } else {
            (eui_score::edit::dragged(&drag.item, drag.head, from, by), eui_score::edit::dragged(&alone, 0, from, by))
        };
        let (Some(heads), Some(&(to, _))) = (moved, to.as_deref().and_then(|v| v.first())) else {
            return;
        };
        if let Some(n) = self.session.node(drag.node) {
            self.score_heads.insert((n.owner, n.id), (drag.item.item, to));
        }
        let Some((src, now)) = self.score_note(drag.node, drag.item.item) else {
            return;
        };
        self.score_put(drag.node, &now, &src, heads);
    }

    /// `ArrowUp` and `ArrowDown` on a score that edits (03 §1.4): consumed,
    /// down and up alike, whenever there is a note to move. `None` leaves
    /// the key to be reported as before.
    #[cfg(feature = "score")]
    fn score_key(&mut self, key: &str, modifiers: u32, down: bool) -> Option<Vec<Frame>> {
        let by = match key {
            "ArrowUp" => 1,
            "ArrowDown" => -1,
            _ => return None,
        };
        let (s, selected) = self.focused_score()?;
        let (src, it) = self.score_note(s, selected)?;
        if down {
            use eui_score::edit::Move;
            // `2` control, `8` super: ⌘ on macOS (06 §1).
            let how = if modifiers & (2 | 8) != 0 {
                Move::Octave(by)
            } else if modifiers & 1 != 0 {
                Move::Semitone(by)
            } else {
                Move::Step(by)
            };
            // One head: the one last pressed or moved in this chord, else
            // the top one, the tune.
            let key = self.session.node(s).map(|n| (n.owner, n.id));
            let head = match key.and_then(|k| self.score_heads.get(&k)) {
                Some(&(item, d)) if item == it.item => eui_score::edit::nearest_head(&it, d),
                _ => it.heads.len().saturating_sub(1),
            };
            let one = eui_score::edit::Item { heads: it.heads.get(head).copied().into_iter().collect(), spans: Vec::new(), ..it.clone() };
            if let (Some(heads), Some(&(to, _))) = (eui_score::edit::moved_head(&it, head, how), eui_score::edit::moved(&one, how).as_deref().and_then(|v| v.first())) {
                if let Some(k) = key {
                    self.score_heads.insert(k, (it.item, to));
                }
                self.score_put(s, &it, &src, heads);
            }
        }
        Some(Vec::new())
    }

    /// Write `heads` into the source of `s`, draw it, sound it, and owe the
    /// server a report.
    #[cfg(feature = "score")]
    fn score_put(&mut self, s: NodeIx, it: &eui_score::edit::Item, src: &str, heads: Vec<(i64, i64)>) {
        if heads == it.heads {
            return;
        }
        let Some(node) = self.session.node(s) else {
            return;
        };
        let key = (node.owner, node.id);
        let Some(a_src) = self.session.atoms().src else {
            return;
        };
        let new = eui_score::edit::rewrite(src, it, &heads);
        self.score_keep_place(s, it.item, &new);
        let entry = self.score_edits.entry(key).or_insert_with(|| ScoreEdits { base: std::collections::BTreeMap::new(), src: String::new() });
        entry.base.entry(it.item).or_insert_with(|| it.heads.clone());
        entry.src.clone_from(&new);
        self.session.set_prop_local(s, a_src, Value::Str(new));
        self.touched = true;
        self.invalidate();
        let after = match self.named_prop(s, "edit_after") {
            Some(Value::Int(ms)) => Duration::from_millis(u64::try_from((*ms).clamp(300, 60_000)).unwrap_or(2000)),
            _ => EDIT_AFTER,
        };
        let due = self.now + after;
        self.score_edit_due = Some(due);
        self.next_due = Some(self.next_due.map_or(due, |d| d.min(due)));
        self.score_blip(s, &heads);
        trace(|| format!("score: item {} now {heads:?}, {} reported in {after:?}", it.item, self.score_edits.len()));
    }

    /// The edited system stays where it is drawn (03 §1.4): when the new
    /// source would put it higher — less ink above it than before — it is
    /// drawn that much lower; when the ink needs more room, it goes down.
    /// The score never jumps up under the hand.
    #[cfg(feature = "score")]
    fn score_keep_place(&mut self, s: NodeIx, item: usize, new: &str) {
        let Some((_, _, width)) = self.score_box(s) else {
            return;
        };
        let Some(props) = self.session.score_props(s) else {
            return;
        };
        if props.a4 {
            return;
        }
        let shown = self.scores.engraving(&props, width);
        let next = eui_tree::ScoreProps { src: std::borrow::Cow::Borrowed(new), staff_space: props.staff_space, a4: props.a4, page_height: props.page_height, page_index: props.page_index };
        let raw = self.scores.engraving(&next, width);
        if let (Some(was), Some(now)) = (crate::score::item_top(&shown, item), crate::score::item_top(&raw, item)) {
            if was > now {
                self.scores.lower(new, was - now);
            }
        }
    }

    /// Sound an edited note on the `audio` node `voice` names (03 §1.4):
    /// a program change, then each head for 450 ms.
    #[cfg(feature = "score")]
    fn score_blip(&mut self, s: NodeIx, heads: &[(i64, i64)]) {
        let Some(Value::List(voice)) = self.named_prop(s, "voice") else {
            return;
        };
        let (key, program) = match voice.as_slice() {
            [Value::Str(k), Value::Int(p)] => (k.clone(), *p),
            [Value::Atom(k), Value::Int(p)] => (self.session.atom(*k).unwrap_or_default().to_owned(), *p),
            _ => return,
        };
        let Some(audio) = self.session.atom_id(&key).and_then(|a| self.session.lookup_key(a)) else {
            return;
        };
        let Some(node) = self.session.node(audio) else {
            return;
        };
        if node.kind != NodeKind::Audio {
            return;
        }
        let server_seq = match self.session.atoms().notes_seq.and_then(|a| node.prop(a)) {
            Some(Value::Int(n)) => Some(*n),
            _ => None,
        };
        let id = node.id;
        let mut list = vec![Value::List(vec![Value::Int(0), Value::Int(192), Value::Int(program.clamp(0, 127)), Value::Int(0)])];
        for &(d, alter) in heads {
            let k = eui_score::edit::midi(d, alter);
            list.push(Value::List(vec![Value::Int(0), Value::Int(144), Value::Int(k), Value::Int(100)]));
            list.push(Value::List(vec![Value::Int(450), Value::Int(128), Value::Int(k), Value::Int(0)]));
        }
        self.local_seq = self.local_seq.saturating_sub(1);
        self.local_notes.insert(id, LocalNotes { list, seq: self.local_seq, server_seq });
        self.audio_dirty = true;
    }

    /// One score's edits as `score_edit` entries: each head whose pitch is
    /// not what it was at the last report.
    #[cfg(feature = "score")]
    fn score_edit_entries(e: &ScoreEdits) -> Vec<Value> {
        let mut out = Vec::new();
        for (item, base) in &e.base {
            let Ok(Some(now)) = eui_score::edit::item(&e.src, *item) else {
                continue;
            };
            for (head, &(d, alter)) in now.heads.iter().enumerate() {
                if base.get(head) == Some(&(d, alter)) {
                    continue;
                }
                out.push(Value::List(vec![Value::Int(*item as i64), Value::Int(head as i64), Value::Int(d.rem_euclid(7)), Value::Int(alter), Value::Int(eui_score::edit::octave(d))]));
            }
        }
        out
    }

    #[cfg(not(feature = "score"))]
    fn score_press(&mut self, _ix: NodeIx, _x: f32, _y: f32) -> Option<Vec<Frame>> {
        None
    }

    #[cfg(not(feature = "score"))]
    fn score_remember_press(&mut self, _ix: NodeIx, _x: f32, _y: f32) {}

    #[cfg(not(feature = "score"))]
    fn apply_score_drag(&mut self) {}

    #[cfg(not(feature = "score"))]
    fn score_key(&mut self, _key: &str, _modifiers: u32, _down: bool) -> Option<Vec<Frame>> {
        None
    }

    #[cfg(not(feature = "score"))]
    fn score_edit_entries(_e: &ScoreEdits) -> Vec<Value> {
        Vec::new()
    }

    /// Report every score's edits now (06 §2).
    fn flush_score_edits(&mut self) -> Vec<Frame> {
        self.score_edit_due = None;
        let pending: Vec<((u16, u32), ScoreEdits)> = self.score_edits.drain().collect();
        let mut out = Vec::new();
        for ((owner, id), e) in pending {
            out.extend(self.report_score_edits(owner, id, &e));
        }
        out
    }

    fn report_score_edits(&mut self, owner: u16, id: u32, e: &ScoreEdits) -> Vec<Frame> {
        let entries = Self::score_edit_entries(e);
        if entries.is_empty() {
            return Vec::new();
        }
        let Some(ix) = self.session.lookup_in(owner, id) else {
            return Vec::new();
        };
        trace(|| format!("score: node {id} reports {} head(s)", entries.len()));
        self.emit_one(ix, EventKind::ScoreEdit, Value::List(entries))
    }

    /// Edits that have stood still for `edit_after`, reported from `paint`.
    fn idle_score_edits(&mut self) -> Vec<Frame> {
        match self.score_edit_due {
            Some(due) if self.now >= due => self.flush_score_edits(),
            _ => Vec::new(),
        }
    }

    /// After a batch: a score whose source the server replaced has its
    /// unreported edits reported at once (03 §1.4), against the music the
    /// client had drawn.
    fn overtaken_score_edits(&mut self) -> Vec<Frame> {
        if self.score_edits.is_empty() {
            return Vec::new();
        }
        let gone: Vec<(u16, u32)> = self
            .score_edits
            .iter()
            .filter(|((owner, id), e)| {
                let now = self.session.lookup_in(*owner, *id).and_then(|ix| self.session.score_props(ix)).map(|p| p.src.into_owned());
                now.as_deref() != Some(e.src.as_str())
            })
            .map(|(k, _)| *k)
            .collect();
        let mut out = Vec::new();
        for key in gone {
            if let Some(e) = self.score_edits.remove(&key) {
                out.extend(self.report_score_edits(key.0, key.1, &e));
            }
        }
        if self.score_edits.is_empty() {
            self.score_edit_due = None;
        }
        out
    }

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

mod audio;
mod consent;
mod dragging;
mod transitions;
mod vm_host;

use self::audio::{bank_key, notes_file, Sounding};
use self::consent::{basename, cap_in_words, https_host, level_pct, one_line, Consent, ATOM_EVENT, ATOM_LABEL, ATOM_ROLE, CONSENT_ALLOW, CONSENT_DENY, CONSENT_MARK, CONSENT_ROW, CONSENT_TEXT};
use self::vm_host::{SessionHost, Undo, MAX_PROVISIONAL};

/// Layout's view of text and assets: shaping from the text engine, image
/// sizes from the store. An image not yet fetched has no size, and gets one
/// the moment it arrives.
struct Measurer<'a> {
    text: &'a mut TextEngine,
    assets: &'a AssetStore,
    videos: &'a HashMap<Hash, (f32, f32)>,
    scores: &'a mut crate::score::Scores,
    maths: &'a mut crate::math::Maths,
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
        self.scores.engraving(score, width).height(score.page_index)
    }
    fn math_box(&mut self, math: &eui_tree::MathProps<'_>) -> Option<(f32, f32, f32)> {
        self.maths.formula(math).map(|f| crate::math::extent(&f))
    }
}

#[cfg(test)]
mod provisional_tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use eui_proto::{Dim, Display, FlatNode, Op, Start, StyleRecord, Subtree, Welcome};

    /// The counter of `tests/driver.rs`: a `LocalThenServer` click that
    /// bumps a root prop and writes it into a text node.
    fn counter() -> Driver {
        const COUNT: u32 = 1;
        const INC: u32 = 2;
        const VALUE_KEY: u32 = 3;
        let chunk = eui_vm::Asm::new(2).load(COUNT).push_int(1).op(0x10).op(0x06).store(COUNT).op(0x1A).set_text(VALUE_KEY).ret();
        let mut tree = Subtree::default();
        tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 1, style: 1, key: 0, text: None, props: (0, 1), handlers: (0, 0), child_count: 2 });
        tree.props.push((COUNT, Value::Int(41)));
        tree.nodes.push(FlatNode { kind: NodeKind::Text, id: 2, style: 0, key: VALUE_KEY, text: Some(TextRef::Inline("41".into())), props: (0, 0), handlers: (0, 0), child_count: 0 });
        tree.nodes.push(FlatNode { kind: NodeKind::Box, id: 3, style: 2, key: 0, text: None, props: (0, 0), handlers: (0, 1), child_count: 0 });
        tree.handlers.push((EventKind::Click, Handler::LocalThenServer { chunk: 1, name: INC }));
        let batch = Batch {
            seq: 1,
            ops: vec![
                Op::DefAtom { id: COUNT, value: "count".into() },
                Op::DefAtom { id: INC, value: "increment".into() },
                Op::DefAtom { id: VALUE_KEY, value: "value".into() },
                Op::DefStyle { id: 1, record: StyleRecord { display: Display::Column, ..Default::default() } },
                Op::DefStyle { id: 2, record: StyleRecord { width: Dim::Px(40), height: Dim::Px(20), ..Default::default() } },
                Op::DefChunkBytes { id: 1, bytes: chunk },
                Op::Mount(tree),
            ],
        };
        let mut d = Driver::new(400.0, 300.0, 1.0, 0);
        d.handle_frame(Frame::Welcome(Welcome { version: 1, session: [0; 16], start: Start::Fresh }));
        d.handle_frame(Frame::Batch(batch));
        let _ = d.paint(400, 300);
        d
    }

    /// 07 §6 against a server that never answers: a hundred clicks used to
    /// leave two hundred undo entries, each with a copy of the text. One per
    /// node and field is all a batch needs — the oldest — and it still puts
    /// the server's value back.
    #[test]
    fn the_undo_list_holds_one_entry_per_field_and_still_takes_back_the_oldest() {
        let mut d = counter();
        let button = d.session().lookup(3).unwrap();
        let r = d.layout.rect(button).unwrap();
        d.input(Input::PointerMove(r.x + r.w / 2.0, r.y + r.h / 2.0));
        for _ in 0..100 {
            d.input(Input::PointerDown(0));
            d.input(Input::PointerUp(0));
        }
        let value = d.session().lookup(2).unwrap();
        assert_eq!(d.session().text_of(value), Some("141"));
        assert_eq!(d.provisional.len(), 2, "the text and the count, once each");
        d.handle_frame(Frame::Batch(Batch { seq: 2, ops: vec![Op::SetStyle { node: 3, style: 2 }] }));
        assert_eq!(d.session().text_of(value), Some("41"), "the value the server's tree has");
        assert!(d.provisional.is_empty());
    }

    /// `asset_tries` holds only what is between tries: a hash that arrives,
    /// or fails for good, is taken out — it used to keep every hash that
    /// ever failed once. And the store forgets its failures wholesale past
    /// its ceiling.
    #[test]
    fn failed_assets_are_not_counted_for_ever() {
        let mut d = counter();
        for n in 0..200u8 {
            let h = [n; 32];
            for _ in 0..=ASSET_TRIES {
                d.asset_failed(h, "gone".into());
            }
        }
        assert!(d.asset_tries.is_empty(), "{} still counted", d.asset_tries.len());
        d.asset_failed([8; 32], "lost a race".into());
        assert_eq!(d.asset_tries.len(), 1, "owed another go");
        d.asset_ready([8; 32], vec![1, 2, 3]);
        assert!(d.asset_tries.is_empty());
        let mut store = crate::assets::AssetStore::default();
        for n in 0..=crate::assets::MAX_FAILED {
            let mut h = [0u8; 32];
            h[..8].copy_from_slice(&(n as u64).to_le_bytes());
            store.fail(h, "gone".into());
        }
        assert!(store.failure(&[0u8; 32]).is_none(), "forgotten past the ceiling");
    }

    /// A view that touches more fields than the ceiling between two batches
    /// stops being recorded rather than growing without end.
    #[test]
    fn the_undo_list_has_a_ceiling() {
        let mut d = counter();
        let undo: Vec<Undo> = (0..(MAX_PROVISIONAL as u32 + 50)).map(|i| Undo::Prop(NodeIx::NONE, i, None)).collect();
        d.keep_provisional(undo);
        assert_eq!(d.provisional.len(), MAX_PROVISIONAL);
    }
}
