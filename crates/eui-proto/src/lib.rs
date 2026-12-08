//! # EUI/1 wire format
//!
//! Encoding and decoding for the EUI protocol, specified normatively in
//! `spec/02-wire-format.md`.
//!
//! ## Why this crate has no dependencies
//!
//! Every byte this crate touches came off a network socket. A dependency here
//! is attack surface we did not write, cannot fuzz as a unit, and cannot audit
//! on our own schedule. There is nothing in the protocol that needs more than
//! `core` and `Vec`, so there is nothing here but `core` and `Vec`.
//!
//! ## The three ideas
//!
//! **Atoms.** Repeated strings are interned once per session and referenced by
//! varint. HTML re-emits `<div class="…">` on every row of a table; EUI sends
//! the atom once.
//!
//! **Computed styles.** A [`StyleRecord`] is 64 fixed bytes of *already
//! resolved* style. There is no cascade on the client because there is nothing
//! left to cascade — a thousand table rows share three style ids.
//!
//! **Flat subtrees.** A [`Subtree`] decodes into pre-order arrays, which is
//! what allows [`Subtree::decode`] to be iterative. A 10 000-deep hostile tree
//! costs a bounds check, not the call stack.
//!
//! ## Decoding discipline
//!
//! - No `unsafe`, enforced by `#![forbid(unsafe_code)]`.
//! - No panics on any input: every read is bounds-checked and fallible.
//! - Varints must be minimally encoded — two spellings of one number is one
//!   too many for anything that gets hashed, signed, or compared.
//! - Unknown enum discriminants are rejected, never clamped. Clamping is how
//!   two implementations quietly disagree about a layout for a year.
//! - Trailing bytes are an error, not padding.
//! - Every limit in [`limits`] is checked *before* the memory it bounds is
//!   allocated.
//!
//! ## Example
//!
//! ```
//! use eui_proto::{Batch, Frame, Op, Subtree, FlatNode, NodeKind, TextRef};
//!
//! let mut tree = Subtree::default();
//! tree.nodes.push(FlatNode {
//!     kind: NodeKind::Text,
//!     id: 1,
//!     style: 1,
//!     key: 0,
//!     text: Some(TextRef::Atom(1)),
//!     props: (0, 0),
//!     handlers: (0, 0),
//!     child_count: 0,
//! });
//!
//! let frame = Frame::Batch(Batch {
//!     seq: 1,
//!     ops: vec![
//!         Op::DefAtom { id: 1, value: "Hi".into() },
//!         Op::Mount(tree),
//!     ],
//! });
//!
//! let bytes = frame.encode();
//! assert_eq!(Frame::decode(&bytes).unwrap(), frame);
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]
// The panic lints are `warn` for the workspace and `deny` here, outside
// tests: this crate is on the path from the socket to the tree, and on iOS,
// Android, the web and `EUI_SANDBOX=0` there is no worker process around it —
// it runs inside the application, under `panic = "abort"`, so a panic a
// server can reach closes the whole app rather than one worker. Denied at the
// crate so the promise does not depend on which flags a build was run with.
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::arithmetic_side_effects))]

pub mod error;
pub mod frame;
pub mod limits;
pub mod manifest;
pub mod node;
pub mod op;
pub mod reader;
pub mod style;
pub mod writer;

pub use error::{DecodeError, Result};
pub use frame::{caps, AssetChunk, Chunked, Density, EventFrame, Frame, Hello, Offer, Resume, Start, ThemeMode, Transfer, Viewport, Welcome};
pub use manifest::{Manifest, Rotation};
pub use node::{EventKind, FlatNode, Handler, NodeKind, Subtree, TextRef, Value};
pub use op::{Batch, Op};
pub use reader::Reader;
pub use style::{
    space_steps, AlignItems, AlignSelf, ColorRef, Cursor, Dim, Display, FontFamily, FontWeight, Gradient, GradientStop, Justify, Motion, Overflow, Position, StyleRecord, TextAlign, Wrap,
    ANIMATION_BOUNCE, ANIMATION_ENTER, ANIMATION_EXIT, ANIMATION_MASK, ANIMATION_PULSE, ANIMATION_SPIN, SPACE_FALLBACK,
};
pub use writer::Writer;

/// The protocol version this crate implements.
///
/// Two since the `scene` kind (03 §1.2). Adding a node kind is a version,
/// deliberately and by the rule in `00-rationale.md`: an older client meets
/// `0x11` as a decode error and ends the session rather than showing half a
/// tree, so the price of a new primitive is a new client. Version one is
/// still spoken -- a manifest says the range it serves, a `Welcome` names
/// the lower of the two ends, and an application that asked for nothing new
/// goes on working with the clients it already had.
pub const PROTOCOL_VERSION: u32 = 12;
// 12 is a formula the client typesets: the `math` kind (03 §1.5), its source
// in `src` and `display`, `size`, `colour`, set by `eui-math` as the
// catalogue's `math()` sets it. A session below 12 is sent the catalogue's
// canvas where a view wrote a `math`: nothing is refused.
// 11 is LilyPond as it is written: a `score`'s source may use what the
// engraver reads beyond the catalogue's Soli one (03 §1.4) — variables and
// `\new Voice`, `\lyricsto`, `\partial`, grace notes, the other clefs,
// `\fixed`, `\transpose`, `\language`, fingerings, `\markup`, `\mark`,
// `\ottava`, ornaments, tremolos, `\repeat unfold` and `percent`, chord
// names, drums and a tablature. Nothing on the wire changed: a server asks
// `eui_score::protocol` what a source needs, and sends a session below it
// the paths, as it sends a session below 9 — nothing is refused.
// 10 is music the client edits: a `score` carrying `edit` moves its
// selected note's pitch itself, under a drag or the arrows (03 §1.4), and
// reports what changed once it settles, in `score_edit` (06 §1.5). A
// session below 10 is sent no `score_edit` handler, and a client below 10
// ignores the props and reports the gestures as it always did: an editor
// that keeps its own handling of them works with both.
// 9 is music the client engraves: the `score` kind (03 §1.4) and its two
// events, `score_pick` and `score_info` (06 §1.5), alongside what was
// already written down for it — canvas fills (kind 5) and `midi` (06 §1.4).
// A session below 9 is sent the catalogue's canvases where a view wrote a
// `score`, and none of the three events: nothing is refused.
// 8 is a session over a pipe (01 §7): an application on the same machine
// starts the client and speaks over its standard input and output, and its
// assets travel in the session as `Fetch` and `Asset` (`0x0D`, `0x0E`)
// because there is no origin to `GET` them from. Nothing on a socket
// changed: both kinds are refused there exactly as unknown kinds are, so a
// server at 7 and a client at 8 meet as they always did.
// 7 lets an absolute child say which edge of its parent it sits against
// across the line — `position` 3, 4 and 5 (04 §5) — where before the
// parent's `justify` placed every one: Tailwind's `right-0` on a badge whose
// stack packs from the start. A session below 7 is sent `absolute` (1) in
// their place (`StyleRecord::for_protocol`), and is drawn at the parent's
// `justify` as it always was.
// 6 also carries `DefGradient` and the gradient range of `ColorRef` (02
// §5.3), and the `animation` bits `pulse` and `bounce` (03 §5). Paid for the
// same way: a session below 6 is sent a gradient's first stop as a solid
// `bg`, and records without the two bits.
// 6 appends five steps to the `space` scale (05 §2): Tailwind's 1.5, 2.5,
// 3.5, 20 and 32, at indices 13-17. An index past the end of a scale is an
// error at style definition time, so a client at 5 would refuse the batch
// carrying one. Paid for like an event rather than like a kind: the server
// sends a session below 6 the older step each one falls back to
// (`StyleRecord::for_protocol`), and nothing raises a manifest's floor.
// 5 carries `Offer::Adopt` and `Start::Adopted` (01 §2.6): a client that
// fetched a tree over `GET /_eui/view/<component>` can offer its hash, and a
// server that renders to the same bytes keeps that tree rather than sending
// it again. Both ride on tag bytes that were previously refused — `Hello`'s
// resume tag and `Welcome`'s start byte — because neither frame can grow a
// field: their decoders end in `finish()`, so an appended field is
// `TrailingBytes` to every peer built before it. A version rather than a
// silent extension because an old *server* meeting tag `0x02` answers
// `UnknownTag` and ends the session, which is a dead socket on the one path
// that exists to make a page cheaper.
// 4 carries `DefFont` (02 §5) and the open half of `font_family`: roles
// `2..` are the application's faces. Both are a version for the same reason
// the `scene` kind was — a client at 3 meets opcode `0x15` as an unknown
// opcode and a style byte of `2` as an unknown tag, and ends the session
// rather than drawing a page in the wrong face. A server advertises 1-4 and
// asks for a *minimum* of 4 only from the applications that declare a font
// role; every other application keeps the clients it had.
//
// 3 carries `EventKind::Level` (03 §7), which `soli` gates on it.
//
// Safe to move now, and it was not this morning: the client's manifest
// check required this to be *inside* the range a server advertises, so
// claiming 3 refused every server still serving 2 — production included.
// It now asks only that the ranges meet, which is what the session always
// did (`hello.version.min(...)` on one side, any `Welcome` at or below this
// on the other). A server that speaks 2 gets a conversation in 2 and no
// level events; one that speaks 3 gets them.
//
// `manifest::check` requires this to be *inside* the range a server
// advertises — there is no negotiating down — so a client that claims a
// version no deployed server serves refuses every one of them:
//
//     manifest: the server speaks EUI 2-2, this client 3
//
// which is what every `eui` built from main did, against production and
// against a local `soli` alike. The bump belongs with a `soli` that
// advertises 2-3; published on its own it is not a new protocol, it is an
// outage. `EventKind::Level` stays defined: a tag nobody sends yet costs
// nothing, and it is what the peaks will ride on when the server side
// lands.
