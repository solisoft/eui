//! From a laid-out tree to a flat list of quads.
//!
//! Everything the renderer draws is a rounded rectangle: a box's background
//! and border, a divider, a glyph (a rectangle textured from the atlas). One
//! shape means one pipeline and one draw call per scissor region.

use eui_layout::{Layout, Rect, Style};
use eui_proto::{ColorRef, Display, NodeKind, Value};
use eui_text::TextEngine;
use eui_theme::{Resolved, Role};
use eui_tree::{Node, NodeIx, Session};

use crate::atlas::{Atlas, ImageAtlas};
use crate::retained::{PaintCache, TextKey};

/// Flag bit: sample the glyph atlas for alpha.
pub const TEXTURED: u32 = 1;
/// Flag bit: sample the image atlas for colour and alpha.
pub const TEXTURED_RGBA: u32 = 2;
/// Flag bit: fill over the frame's blurred backdrop rather than over what
/// happens to be in the target (03 §2).
pub const BLURRED: u32 = 4;
/// Flag bit: the quad belongs to a spinning node (03 §5), and the vertex
/// stage turns it from the clock in the uniforms. The draw list therefore
/// does not change from one spin frame to the next, which is what lets the
/// window redraw one without repainting anything.
pub const SPINNING: u32 = 8;
/// The quad is mid-transition (03 §5): its fill, stroke and opacity are
/// `mix(from, to, k)` for a `k` the vertex stage eases from the list's age,
/// `spin[2]` (when the transition began, seconds before the paint) and
/// `spin[3]` (how long it takes). The endpoints are in the instance, so the
/// list does not change while it runs.
pub const ANIMATED: u32 = 16;
/// The transition decelerates (an entrance) rather than easing along the
/// theme's standard curve.
pub const DECELERATE: u32 = 32;
/// The quad is a scene's picture: sample the target the scene was rendered
/// into, which the run binds to group 2 where a blur would otherwise sit.
///
/// A scene composites as one textured quad and nothing else, which is what
/// buys it the whole of the 2D world for free -- the scissor of the scroller
/// it sits in, the rounded corner of its own style, the opacity and the
/// slide of the page it is on, all of them applied by the vertex stage to a
/// quad that knows nothing about any of it. The alternative, a 3D pass
/// inlined into the main one, would have had to reimplement every one of
/// those inside each shader a server wrote.
///
/// Not `TEXTURED_RGBA`: that samples the image atlas, which the worker
/// fills and a scene's target is not in. And unlike the atlas, a scene's
/// target is **premultiplied**, because the pass that drew it blended that
/// way -- treating it as straight alpha, the way the atlas path does, puts
/// a black fringe around everything translucent.
pub const SCENE: u32 = 64;
/// The quad's fill is a linear gradient (02 §5.3), not `fill`: `fill` holds
/// the first stop, `from` the second and the third as 16-bit normals (the
/// second repeated when there are two), and `uv` the three positions along
/// the gradient line as fractions and the angle code (`0..=359` degrees,
/// `360..=363` the corners). None of those fields means anything else on an
/// untextured box, and `from` means the transition's colours only on a quad
/// that eases them — which a gradient's never does (03 §5), so an
/// `ANIMATED` gradient quad eases its opacity alone.
pub const GRADIENT: u32 = 128;
/// The quad belongs to a pulsing node (03 §5): the vertex stage multiplies
/// its opacity by the factor the clock gives, [`pulse_factor`].
pub const PULSING: u32 = 1 << 16;
/// Bits 8-11 of the flags: which of the list's `scrollers` carries the
/// quad — a scroll in flight (04 §7) the vertex stage moves from the
/// offset the layout baked to the one on screen — or zero for none.
pub const SCROLLER_SHIFT: u32 = 8;
/// The mask those bits make.
pub const SCROLLER_MASK: u32 = 15 << SCROLLER_SHIFT;
/// How many scrollers a list can carry: fifteen slots, two per glide
/// (the content and its thumb).
pub const MAX_SCROLLERS: usize = 15;
/// Bits 12-15 of the flags: which of the list's `xforms` carries the quad
/// — the page it is on, or the shared element it belongs to (03 §5) — or
/// zero for none.
///
/// A second slot rather than a wider first one. Widening would have bought
/// more scrollers, and scrollers were never the shortage: `carry` refuses a
/// quad that already has a slot, and the inner node is stamped first, so a
/// page containing a list mid-glide could not itself have moved however many
/// slots there were. Two fields compose — the scroller within the page, the
/// page within the frame — and a third level is refused, which is a limit
/// that can be stated rather than a bug that turns up in one application.
pub const XFORM_SHIFT: u32 = 12;
/// The mask those bits make.
pub const XFORM_MASK: u32 = 15 << XFORM_SHIFT;
/// How many transforms a list can carry: fifteen slots. Two go to a page
/// change — the one arriving and the one leaving — and the rest to the
/// shared elements flying between them.
pub const MAX_XFORMS: usize = 15;
/// [`Xform::curve`] for a transform the hand is driving rather than the
/// clock: the fraction is [`Xform::k`], written straight in.
pub const CURVE_HELD: u32 = 4;

/// The caret and selection of the focused editable node, as byte offsets
/// into the text the node shows, plus how far the text is scrolled left to
/// keep the caret in view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Editing {
    /// The field.
    pub node: NodeIx,
    /// Selection start, `<= end`; equal to `end` when nothing is selected.
    pub start: usize,
    /// Selection end.
    pub end: usize,
    /// Where the caret is drawn.
    pub caret: usize,
    /// Logical px the text is shifted left.
    pub scroll_x: f32,
    /// Whether the caret is in the "on" half of its blink. The selection
    /// never blinks — only the bar does, and only when there is one.
    pub caret_on: bool,
}

/// Which kind of highlight is painted behind a range of glyphs (03 §3.6, §3.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightKind {
    /// Non-editable text selection (03 §3.6): `accent.base` at 30 % opacity.
    Selection,
    /// Find-in-page match (03 §3.7): `warning.base` at 30 % opacity.
    FindMatch,
    /// Active find-in-page match (03 §3.7): `warning.base` at 65 % opacity.
    FindCurrent,
}

/// A highlighted byte range in a text node — a non-editable selection or a
/// find-in-page match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextHighlight {
    /// The node carrying the text.
    pub node: NodeIx,
    /// Start byte offset, `<= end`.
    pub start: usize,
    /// End byte offset.
    pub end: usize,
    /// Which highlight colour and opacity to paint.
    pub kind: HighlightKind,
}

/// A node's resolved paint colours, linear RGBA; `None` draws nothing.
/// What a transition interpolates — and, since 03 §5's entrance animates a
/// frost as well as a fade, the blur radius rides here too.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Colors {
    /// Background.
    pub bg: Option<[f32; 4]>,
    /// Foreground, inherited by text.
    pub fg: Option<[f32; 4]>,
    /// Border.
    pub border: Option<[f32; 4]>,
    /// Opacity, `0..=1`.
    pub opacity: f32,
    /// Backdrop blur, device-independent px, before the device scale.
    pub blur: f32,
}

/// One instance. Layout matches the vertex buffer in `shader.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Quad {
    /// `x, y, w, h` in device pixels.
    pub rect: [f32; 4],
    /// `radius, border width, flags, opacity`.
    pub params: [f32; 4],
    /// Fill, linear premultiplied-ready RGBA.
    pub fill: [f32; 4],
    /// Border colour.
    pub stroke: [f32; 4],
    /// Atlas `u0, v0, u1, v1`.
    pub uv: [f32; 4],
    /// `angle` in radians about the rect's centre (a canvas segment), the
    /// shadow's blur, the backdrop's standard deviation in device px, then
    /// the opacity a transition started from (`ANIMATED`).
    pub extra: [f32; 4],
    /// Where this quad's centre sits relative to the centre of the spinning
    /// node it belongs to, device px, when `SPINNING` is set; zero
    /// otherwise. The vertex stage turns the offset and adds it back, so
    /// the node's centre never has to be sent: it is this quad's centre
    /// minus this offset. Then, for `ANIMATED`, when the transition began
    /// -- seconds relative to the paint, so at or below zero -- and how
    /// long it takes.
    pub spin: [f32; 4],
    /// The fill and the stroke a transition started from, as four 16-bit
    /// unsigned normals each (`ANIMATED`); zero otherwise. Sixteen bits of
    /// linear colour are more than the eye or the target has, at half the
    /// bytes of floats. On a `GRADIENT` quad, its second and last stops.
    pub from: [u16; 8],
    /// The height, device px, of the bouncing node this quad belongs to
    /// (03 §5 `bounce`) — summed over bouncing ancestors, since they bounce
    /// in step — or zero. The vertex stage lifts the quad by this times
    /// the fraction the clock gives, [`bounce_lift`]. The one field that
    /// grew the instance: a bounce is relative to the *node's* height, which
    /// no quad of it carries, and nothing else on every kind of quad was
    /// free (128 bytes to 132).
    pub bounce: f32,
}

impl Default for Quad {
    fn default() -> Self {
        bytemuck::Zeroable::zeroed()
    }
}

/// Tailwind's `animate-pulse` at `now` seconds on the client's clock
/// (03 §5): the factor a pulsing node's opacity is multiplied by, falling
/// from 1 to 0.5 over the first second of two and back over the second,
/// each half along `cubic-bezier(0.4, 0, 0.6, 1)`. Double precision in, so
/// the phase is as exact after a day as at the start.
#[must_use]
pub fn pulse_factor(now: f64) -> f32 {
    const CURVE: eui_theme::Curve = eui_theme::Curve::new(0.4, 0.0, 0.6, 1.0);
    #[expect(clippy::cast_possible_truncation, reason = "a fraction of one")]
    let p = (now / 2.0).rem_euclid(1.0) as f32;
    if p < 0.5 {
        1.0 - 0.5 * CURVE.at(p * 2.0)
    } else {
        0.5 + 0.5 * CURVE.at(p * 2.0 - 1.0)
    }
}

/// Tailwind's `animate-bounce` at `now` seconds (03 §5): how far above its
/// laid-out place a bouncing node is drawn, as a fraction of its height —
/// a quarter at the top of the second, falling along
/// `cubic-bezier(0.8, 0, 1, 1)` to nothing at the half, and rising along
/// `cubic-bezier(0, 0, 0.2, 1)` back to a quarter.
#[must_use]
pub fn bounce_lift(now: f64) -> f32 {
    const FALL: eui_theme::Curve = eui_theme::Curve::new(0.8, 0.0, 1.0, 1.0);
    const RISE: eui_theme::Curve = eui_theme::Curve::new(0.0, 0.0, 0.2, 1.0);
    #[expect(clippy::cast_possible_truncation, reason = "a fraction of one")]
    let p = now.rem_euclid(1.0) as f32;
    if p < 0.5 {
        0.25 * (1.0 - FALL.at(p * 2.0))
    } else {
        0.25 * RISE.at(p * 2.0 - 1.0)
    }
}

/// A gradient's stops resolved for one viewer (02 §5.3): three colours,
/// linear, the second repeated when there were two; their positions along
/// the gradient line as fractions; and the angle code.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientPaint {
    /// First, middle and last stop, linear RGBA.
    pub colors: [[f32; 4]; 3],
    /// Where each sits on the gradient line, `0..=1`.
    pub at: [f32; 3],
    /// `0..=359` degrees, or `360..=363` a corner.
    pub angle: u16,
}

impl GradientPaint {
    /// Make `q` a gradient quad: the stops go where [`GRADIENT`] says.
    pub fn wear(&self, q: &mut Quad) {
        let [first, mid, last] = self.colors;
        q.fill = first;
        q.from = [pack4(mid), pack4(last)].concat().try_into().unwrap_or([0; 8]);
        q.uv = [self.at[0], self.at[1], self.at[2], f32::from(self.angle)];
        q.params[2] = (flags_of(q) | GRADIENT) as f32;
    }
}

/// A gradient `bg` resolved against `owner`'s tables and the theme; `None`
/// for one that is not defined, or a stop that resolves to nothing.
pub fn resolve_gradient(session: &Session, theme: &Resolved, owner: u16, c: ColorRef) -> Option<GradientPaint> {
    let g = session.gradient_in(owner, u32::from(c.gradient_id()?))?;
    let stop = |c: ColorRef| -> Option<[f32; 4]> {
        let rgba = if c.is_literal() { session.color_in(owner, u32::from(c.index()))? } else { theme.color_by_id(c.index())? };
        Some(linear(rgba))
    };
    let stops = g.stops();
    let first = stops.first()?;
    let last = stops.last()?;
    let mid = stops.get(1).filter(|_| stops.len() == 3).unwrap_or(last);
    let frac = |at: u8| f32::from(at) / 255.0;
    Some(GradientPaint { colors: [stop(first.color)?, stop(mid.color)?, stop(last.color)?], at: [frac(first.at), frac(mid.at), frac(last.at)], angle: g.angle })
}

/// A linear colour as the 16-bit normals `Quad::from` carries.
#[must_use]
pub fn pack4(c: [f32; 4]) -> [u16; 4] {
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to the unit interval and scaled to fit")]
    let n = |v: f32| (v.clamp(0.0, 1.0) * 65535.0).round() as u16;
    [n(c[0]), n(c[1]), n(c[2]), n(c[3])]
}

/// The colour `pack4` packed, for a test that wants to read it back.
#[must_use]
pub fn unpack4(p: [u16; 4]) -> [f32; 4] {
    let f = |v: u16| f32::from(v) / 65535.0;
    [f(p[0]), f(p[1]), f(p[2]), f(p[3])]
}

/// A scroll in flight, as the list carries it (04 §7): the device-pixel
/// shift its quads start from and end at, and the clock. The layout baked
/// the offset the glide lands on, so the shift ends at zero; the vertex
/// stage eases from the list's age, and the list is the same list for the
/// whole glide.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Scroller {
    /// The shift at the start, device px.
    pub from: [f32; 2],
    /// The shift at the end: zero, the baked position.
    pub to: [f32; 2],
    /// When it began, seconds relative to the paint.
    pub t0: f32,
    /// How long it takes, seconds.
    pub dur: f32,
    /// `0` the theme's standard curve (a wheel notch, already in motion),
    /// `2` the smooth one (a key press: from rest to rest).
    pub curve: u32,
    /// Padding.
    pub pad: u32,
}

/// One subtree on the move, as the list carries it: a page arriving or
/// leaving (03 §5), or a shared element flying between its two boxes.
///
/// The same bargain a [`Scroller`] strikes, one level out. The layout ran
/// once, where the subtree lands; the quads carry a slot; the vertex stage
/// reads both ends and a clock out of here and puts them where they have got
/// to. So a frame owed to a page transition alone is the previous draw list
/// drawn again — nothing laid out, nothing painted, nothing uploaded, and
/// across a worker's pipe nothing sent.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Xform {
    /// Where it starts: `dx`, `dy` in device px, a uniform scale, and the
    /// opacity everything under it is drawn at.
    pub from: [f32; 4],
    /// Where it ends, the same four.
    pub to: [f32; 4],
    /// When it began, seconds relative to the paint; how long it takes; the
    /// curve; and the fraction to use outright when the curve is
    /// [`CURVE_HELD`].
    pub clock: [f32; 4],
    /// What the scale is about, in device px: the subtree's own centre, so a
    /// page shrinking for a fade-through goes towards its middle. Two spare.
    pub pivot: [f32; 4],
}

impl Default for Xform {
    fn default() -> Self {
        bytemuck::Zeroable::zeroed()
    }
}

impl Xform {
    /// A transform that is standing still at `k`, for a gesture driving it
    /// from the hand instead of from the clock (06 §5).
    #[must_use]
    pub fn held(from: [f32; 4], to: [f32; 4], pivot: (f32, f32), k: f32) -> Self {
        Self { from, to, clock: [0.0, 0.0, CURVE_HELD as f32, k], pivot: [pivot.0, pivot.1, 0.0, 0.0] }
    }

    /// Where this transform stands at `age` seconds after the paint, as the
    /// vertex stage will read it: what the cull has to allow for, and what a
    /// released gesture carries on from.
    #[must_use]
    pub fn at(&self, age: f32) -> [f32; 4] {
        let k = if self.clock[2] >= CURVE_HELD as f32 {
            self.clock[3].clamp(0.0, 1.0)
        } else {
            let curve = match self.clock[2] as u32 {
                1 => eui_theme::Curve::DECELERATE,
                2 => eui_theme::Curve::SMOOTH,
                3 => eui_theme::Curve::ACCELERATE,
                _ => eui_theme::Curve::STANDARD,
            };
            curve.at((age - self.clock[0]) / self.clock[1].max(1e-3))
        };
        let mut out = [0.0; 4];
        for ((o, a), b) in out.iter_mut().zip(self.from).zip(self.to) {
            *o = a + (b - a) * k;
        }
        out
    }
}

/// Where a subtree that asked to leave (03 §5) painted itself in this list.
///
/// A client keeps the quads rather than the tree, so it needs to know which
/// ones they were. Recorded while the list is built, because afterwards the
/// node is gone and nothing can be walked to find out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Departure {
    /// The node's server id: what a release is reported by.
    pub id: u32,
    /// The first quad it pushed, and how many.
    pub first: u32,
    /// How many.
    pub count: u32,
    /// The clip its quads were drawn under.
    pub clip: u32,
    /// Whether that span is the whole of what it painted.
    ///
    /// An overlay met inside the subtree is not painted there — it is put by
    /// for the top layer and drawn after everything (03 §1), outside this
    /// span. A page with a menu open is therefore not all here, and a client
    /// that kept only this would slide the page out and leave the menu
    /// hanging in the air. Better to let such a page go at once, which is the
    /// same licence §5 gives for reduced motion.
    pub whole: bool,
}

/// A subtree on the move, as the painter is told of it (03 §5): a page
/// arriving or leaving, or a shared element flying between its two boxes.
///
/// The counterpart to [`Glide`], one level out. Offsets are logical px, as
/// everything the painter is handed is; the pivot is the node's own box, and
/// the painter turns both into the device pixels the vertex stage wants.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mover {
    /// Where it starts: `dx`, `dy` in logical px, a uniform scale, and the
    /// opacity everything painted for it is drawn at.
    pub from: [f32; 4],
    /// Where it ends, the same four.
    pub to: [f32; 4],
    /// When it began, seconds relative to this paint: at or below zero.
    pub t0: f32,
    /// How long it takes, seconds.
    pub dur: f32,
    /// `0` standard, `1` decelerate (arriving), `3` accelerate (leaving).
    pub curve: u32,
    /// The fraction the hand is holding it at, when a gesture is driving it
    /// rather than the clock (06 §5). The clock is then not read at all.
    pub held: Option<f32>,
}

/// A scroll in flight, as the painter is told of it: which way the content
/// stands from where the layout put it when the glide began, in logical
/// px, and the clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
    /// Baked offset less the offset on screen at the start: the content
    /// begins this far from where the layout put it.
    pub from: (f32, f32),
    /// When it began, seconds relative to this paint.
    pub t0: f32,
    /// How long it takes, seconds.
    pub dur: f32,
    /// From rest to rest (a key press) rather than easing out (a notch).
    pub smooth: bool,
}

/// One running transition (03 §5), as the painter is told of it: where it
/// started, where it ends, and when. The vertex stage interpolates between
/// the two from the list's age, so the quads a node paints carry both and
/// the list stays the same list until the transition is over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuAnim {
    /// The colours it left.
    pub from: Colors,
    /// The colours it reaches.
    pub to: Colors,
    /// The colours at this paint, for what cannot be interpolated on the
    /// GPU: a blur, whose backdrop textures are sized from it, and a quad
    /// that two transitions would pull at once.
    pub at: Colors,
    /// When it began, seconds relative to this paint: at or below zero.
    pub t0: f32,
    /// How long it takes, seconds.
    pub dur: f32,
    /// Decelerates (an entrance) rather than easing along the standard
    /// curve.
    pub decelerate: bool,
    /// Painted at `at`, frame by frame, as every transition once was: the
    /// blur it animates sizes the backdrop's textures, which the vertex
    /// stage cannot do. Such a list is not drawn again.
    pub baked: bool,
}

impl GpuAnim {
    /// The eased fraction at this paint, for a quad that has to be baked
    /// after all.
    fn k(t0: f32, dur: f32, decelerate: bool) -> f32 {
        let curve = if decelerate { eui_theme::Curve::DECELERATE } else { eui_theme::Curve::STANDARD };
        curve.at(-t0 / dur.max(1e-3))
    }
}

/// The endpoints a colour transitions between, as the quad carries them:
/// `(to, from)`. An absent side fades through transparent -- the other
/// side's colour at no alpha -- so a background arriving from none washes
/// in rather than from some arbitrary colour, and one leaving washes out.
fn endpoints(from: Option<[f32; 4]>, to: Option<[f32; 4]>) -> (Option<[f32; 4]>, Option<[f32; 4]>) {
    match (from, to) {
        (None, None) => (None, None),
        (Some(a), Some(b)) => (Some(b), Some(a)),
        (None, Some(b)) => (Some(b), Some([b[0], b[1], b[2], 0.0])),
        (Some(a), None) => (Some([a[0], a[1], a[2], 0.0]), Some(a)),
    }
}

fn lerp4(a: [f32; 4], b: [f32; 4], k: f32) -> [f32; 4] {
    [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k, a[3] + (b[3] - a[3]) * k]
}

/// One `draw` call: a span of instances, the scissor rect they are clipped
/// to, and the blurred backdrop they may sample.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// Index into [`DrawList::clips`].
    pub clip: u32,
    /// Index into [`Backdrop::sigmas`] — which blur this run's quads see
    /// their backdrop through. `0` for a run with no blurred quad in it,
    /// which binds a blur no fragment then samples.
    pub chain: u32,
    /// First instance.
    pub first: u32,
    /// How many instances.
    pub count: u32,
    /// Which of the list's `scenes` this run samples, plus one, or `0` for
    /// a run that samples none. Not folded into `chain`: a run can sit
    /// inside a blurred subtree and draw a scene, and the two bindings are
    /// the same slot on the pipeline but never the same texture.
    pub scene: u32,
}

/// One 3D scene to render off-screen before the frame is drawn, and the
/// quad in the list that then samples it.
///
/// This is all that crosses the worker/window pipe for a scene per frame:
/// two hashes and a handful of floats. The geometry and the shader travel
/// once, by the asset path, the way a picture already does -- which is what
/// makes an animating scene cost the pipe nothing, and lets `gpu_only`
/// repeat a frame of it without waking the worker at all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneDraw {
    /// The node's protocol id, which keys the target it is drawn into. An
    /// id rather than a position in this list, so that a row scrolling
    /// through a virtualised list keeps its texture instead of reallocating
    /// one every frame.
    pub id: u64,
    /// Where it lands, in device pixels: `x, y, w, h`. The target is sized
    /// from this, rounded up to a quantum so that a node being dragged
    /// wider does not reallocate on every frame.
    pub rect: [f32; 4],
    /// BLAKE3 of the WGSL module, or all zero for the client's own.
    pub shader: [u8; 32],
    /// BLAKE3 of the mesh, or all zero for the client's own.
    pub mesh: [u8; 32],
    /// The author's half of the uniform block: `params` then `tint`. The
    /// client fills the rest -- the matrix, the clock and the size -- so a
    /// server never sends a matrix and can never send a degenerate one.
    pub uniforms: [f32; 8],
    /// What the target is cleared to, linear premultiplied RGBA.
    pub clear: [f32; 4],
    /// `SCENE_DEPTH`, `SCENE_ANIMATED`.
    pub flags: u32,
    /// Frames a second this scene asks for while it animates, 1 to 60; `0`
    /// for one that does not animate.
    ///
    /// Here rather than in the driver because the pacing has to be readable
    /// from the list alone: a `gpu_only` frame is the *same list* redrawn
    /// with a later clock, and the window decides when to redraw it without
    /// asking the worker anything.
    pub fps: u32,
}

/// The scene tests depth, so what is behind stays behind.
pub const SCENE_DEPTH: u32 = 1;
/// The scene moves by its own clock, so the window may redraw it without
/// waking the worker -- the same bargain a `spin` already strikes.
pub const SCENE_ANIMATED: u32 = 2;
/// Draw the scene four times over and resolve.
///
/// The one thing the 2D pipeline's signed distance cannot smooth: a quad's
/// own edge is antialiased by construction, and a triangle's inside the
/// target is not. A client that cannot multisample this format ignores the
/// flag rather than refusing the scene -- a slightly jagged cube is better
/// than none, and the alternative is a validation error on a machine the
/// author never had.
pub const SCENE_MSAA: u32 = 4;

/// What the frame's blurred quads see behind them (03 §2).
///
/// One snapshot serves them all: the frame as it stood when the first of
/// them was about to be painted. Two frosted panels that overlap therefore
/// both show what is under the pair, not one through the other.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Backdrop {
    /// The region to snapshot, device pixels, `x, y, w, h`, already clipped
    /// to the framebuffer. It is the union of the blurred rects grown by
    /// three standard deviations, which is where a Gaussian stops mattering.
    pub rect: [u32; 4],
    /// The first instance that may sample it: `quads[..first]` *is* the
    /// backdrop, and nothing in it is blurred.
    pub first: u32,
    /// One standard deviation in device pixels per blur, in the order the
    /// radii were first met. A [`Run`]'s `chain` indexes this.
    pub sigmas: Vec<f32>,
}

/// A frame's worth of quads, in paint order, grouped by scissor rect.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct DrawList {
    /// Instances in paint order.
    pub quads: Vec<Quad>,
    /// Runs, in order.
    pub runs: Vec<Run>,
    /// Scissor rects in device pixels, `x, y, w, h`.
    pub clips: Vec<[u32; 4]>,
    /// The clear colour, linear RGBA.
    pub clear: [f32; 4],
    /// Something on screen animates by itself (a `spin`): the next frame
    /// is due at once rather than when an input arrives.
    pub wants_frame: bool,
    /// Set by the driver when everything that moves in this list moves in
    /// the vertex stage — a `spin`, and nothing else owed: no transition
    /// interpolated on the CPU, no scroll to carry, no timer about to
    /// fire, nothing dirty. Such a frame draws this very list again with
    /// nothing but the clock moved on, and the window may redraw it
    /// without asking the driver for anything, until `repeat_until_ms`.
    pub gpu_only: bool,
    /// How long after this paint the list may be repeated, in
    /// milliseconds; `u32::MAX` for as long as nothing reaches the driver.
    /// Meaningful when `gpu_only` is set.
    pub repeat_until_ms: u32,
    /// Which paint this list came from: two lists with the same serial are
    /// the same list, and the renderer need not upload the second. Zero is
    /// no serial — a list built by hand, uploaded whenever it is drawn.
    pub serial: u64,
    /// Some quad had to be interpolated on the CPU after all — two
    /// timelines met on one node — so this list is right for this frame
    /// only. Not sent over the pipe: the driver reads it before handing
    /// the list on.
    pub cpu_bound: bool,
    /// The scenes this list wants rendered before it is drawn. Empty for
    /// every frame of every application that has none, which is nearly all
    /// of them: an empty vector allocates nothing.
    pub scenes: Vec<SceneDraw>,
    /// The scrolls in flight this list carries (04 §7), by slot less one:
    /// a quad's flags name the slot that moves it.
    /// Where each subtree that asked to leave painted itself, so a client
    /// can keep those quads when the tree lets it go (03 §5).
    pub departures: Vec<Departure>,
    /// The subtrees this list has on the move (03 §5), in slot order from
    /// slot one: the pages of a transition, and the shared elements flying
    /// between them.
    pub xforms: Vec<Xform>,
    /// The scrolls this list has in flight (04 §7), in slot order from slot
    /// one.
    pub scrollers: Vec<Scroller>,
    /// Set when some node wears a `blur`: the extra passes the frame needs
    /// before its own. `None` is the ordinary single-pass frame.
    pub backdrop: Option<Backdrop>,
}

/// Inputs to one paint.
pub struct Scene<'a> {
    /// The tree.
    pub session: &'a Session,
    /// Its layout for this frame.
    pub layout: &'a Layout,
    /// The viewer's theme.
    pub theme: &'a Resolved,
    /// Shaping and rasterisation.
    pub text: &'a mut TextEngine,
    /// The glyph atlas.
    pub atlas: &'a mut Atlas,
    /// The image atlas, filled by the client as assets arrive.
    pub images: &'a ImageAtlas,
    /// The node wearing the focus ring, when focus is keyboard-visible.
    pub focus: Option<NodeIx>,
    /// Nodes mid-transition (03 §5): where each is going, where it came
    /// from, and when, for the vertex stage to interpolate.
    pub anims: &'a [(NodeIx, GpuAnim)],
    /// Subtrees on the move (03 §5): the page arriving, the page leaving,
    /// and any shared element flying between them.
    pub movers: &'a [(NodeIx, Mover)],
    /// Scrollers mid-glide (04 §7): how far their content stands from
    /// where the layout put it, and when, likewise.
    pub glides: &'a [(NodeIx, Glide)],
    /// What text nodes painted last frame, for the ones that did not
    /// change since.
    pub cache: &'a mut PaintCache,
    /// The field being edited: its caret and selection (03 §3).
    pub editing: Option<Editing>,
    /// Highlighted ranges on text nodes: non-editable selections (03 §3.6) and
    /// find-in-page matches (03 §3.7).
    pub highlights: &'a [TextHighlight],
    /// Seconds on the client's clock, for `spin` (03 §5).
    pub now: f32,
    /// Whether this session was granted `scene` (08 §3).
    ///
    /// Not a check at the draw site so much as the absence of one: with the
    /// grant withheld the painter never builds a `SceneDraw`, so no target
    /// is made, no module is fetched and nothing is compiled. A `scene`
    /// node then paints its own background, which is what any node with no
    /// content already does.
    pub scenes_allowed: bool,
    /// The scroller whose scrollbar the pointer is on or dragging: its
    /// thumb paints wider and darker.
    pub scrollbar_hot: Option<NodeIx>,
    /// The scrollers whose bars are up, and how far in (0..1).
    ///
    /// 03 §2 says a scroller whose content overflows *wears* a thumb; when
    /// it wears one is the client's to decide, and this is that decision
    /// arriving. A bar is feedback about a movement, so a page nobody is
    /// scrolling has none — and the one being scrolled fades back out on
    /// its own. A scroller absent from this list draws no bar at all,
    /// unless the pointer is on it.
    pub scrollbars: &'a [(NodeIx, f32)],
    /// Device pixels per logical pixel.
    pub scale: f32,
    /// Framebuffer size in device pixels.
    pub size: (u32, u32),
    /// Each `score` the client engraved (03 §1.4), by node id: the page it
    /// draws as canvas paths (§1.1, kinds `1` and `5`), already in their
    /// colours. A score absent from it paints its background and nothing
    /// else — one whose source was refused, or not yet engraved.
    pub scores: &'a [(u32, std::sync::Arc<Vec<Value>>)],
}

/// Build the draw list for a scene.
pub fn paint(scene: &mut Scene<'_>) -> DrawList {
    let mut list = DrawList { clear: linear(scene.theme.color(Role::SurfaceBase)), ..Default::default() };
    list.clips.push([0, 0, scene.size.0, scene.size.1]);
    let Some(root) = scene.session.root() else {
        return list;
    };
    // Sized from the last frame, which is nearly always this frame's size:
    // a list that grows by doubling to ten thousand quads copies itself
    // fourteen times on the way, every frame.
    let (quads, runs, clips) = scene.cache.last_counts();
    list.quads.reserve(quads);
    list.runs.reserve(runs);
    list.clips.reserve(clips);
    scene.cache.begin();
    let anims = by_node(scene.anims);
    let movers = by_node(scene.movers);
    let mut highlights: Vec<(u32, usize)> = scene.highlights.iter().enumerate().filter(|(_, h)| h.start < h.end).map(|(i, h)| (h.node.raw(), i)).collect();
    highlights.sort_by_key(|(n, _)| *n);
    let mut p = Painter {
        scene,
        list,
        clip: 0,
        chain: 0,
        scene_slot: 0,
        run_start: 0,
        inherited_fg: vec![],
        deferred: Vec::new(),
        in_top: false,
        own: None,
        fade: None,
        slack: (0.0, 0.0),
        blur: None,
        anims,
        movers,
        highlights,
    };
    p.node(root);
    // 03 §2.4: an `overlay` is a layer above the normal flow — it paints
    // after everything, clipped by the window and by nothing else, so a
    // dialog inside a card and a popover inside a scroller are both whole.
    p.in_top = true;
    let mut next = 0;
    while let Some(top) = p.deferred.get(next).copied() {
        next += 1;
        p.set_clip(0);
        p.node(top);
    }
    p.close_run();
    p.settle_backdrop();
    p.scene.cache.end();
    p.scene.cache.note_counts(p.list.quads.len(), p.list.runs.len(), p.list.clips.len());
    p.list
}

/// An index over a scene's `(node, value)` pairs, sorted by node, so the
/// painter asks each node about them in a binary search rather than a scan.
/// A page transition carries every node on the page, and a scan per node was
/// nodes × transitions. Nothing to sort — every frame of nearly every
/// application — allocates nothing.
fn by_node<T>(pairs: &[(NodeIx, T)]) -> Vec<(u32, usize)> {
    let mut ix: Vec<(u32, usize)> = pairs.iter().enumerate().map(|(i, (n, _))| (n.raw(), i)).collect();
    // Stable, so of two entries for one node the first in the scene's order
    // is the one found, as `find` found it.
    ix.sort_by_key(|(n, _)| *n);
    ix
}

/// The first of `pairs` that `index` (from [`by_node`]) says is `ix`'s.
fn lookup<T: Copy>(index: &[(u32, usize)], pairs: &[(NodeIx, T)], ix: NodeIx) -> Option<T> {
    if index.is_empty() {
        return None;
    }
    let at = index.partition_point(|(n, _)| *n < ix.raw());
    let (n, i) = index.get(at)?;
    (*n == ix.raw()).then(|| pairs.get(*i).map(|(_, v)| *v)).flatten()
}

struct Painter<'s, 'a> {
    scene: &'s mut Scene<'a>,
    list: DrawList,
    clip: u32,
    /// Which blur the quads being pushed now sample; `0` is none.
    chain: u32,
    /// Which scene the quads being pushed now sample, plus one; `0` is
    /// none. A run binds one texture to group 2, so this ends a run exactly
    /// as a change of scissor or of blur does.
    scene_slot: u32,
    run_start: u32,
    inherited_fg: Vec<[f32; 4]>,
    /// Overlays met during the walk, kept for the top layer.
    deferred: Vec<NodeIx>,
    /// True once the top layer is being painted, so the overlays in it
    /// are drawn instead of deferred again.
    in_top: bool,
    /// The transition of the node whose own quads are being pushed, if it
    /// has one: every quad it paints gets the opacity endpoints and the
    /// timeline, and constant colours unless the site that pushed it knew
    /// better.
    own: Option<Own>,
    /// The entrance (03 §5) this node sits inside, if any. `opacity` is
    /// otherwise a property of one node's own quads, but an entrance is
    /// the node *and everything painted for it* arriving — a dialog whose
    /// panel faded up while its words were already at full strength would
    /// read as the text arriving on its own. Nested entrances on one
    /// timeline fold into one; on different timelines they cannot both be
    /// the vertex stage's, and the quads under them are baked instead.
    fade: Option<FadeCtx>,
    /// Inside a scroller mid-glide: how far, in device px, its content may
    /// move on screen from where the layout put it, so the cull keeps the
    /// quads that will slide into view.
    slack: (f32, f32),
    /// The backdrop being accumulated, once some node has asked for one:
    /// the region as `x0, y0, x1, y1` in device pixels, the first blurred
    /// instance, and the standard deviations met.
    blur: Option<([f32; 4], u32, Vec<f32>)>,
    /// [`Scene::anims`] and [`Scene::movers`] indexed by node ([`by_node`]).
    anims: Vec<(u32, usize)>,
    movers: Vec<(u32, usize)>,
    /// Non-empty [`Scene::highlights`] sorted by node id for O(log M) lookup.
    highlights: Vec<(u32, usize)>,
}

/// A node's own transition, as its quads carry it.
#[derive(Debug, Clone, Copy)]
struct Own {
    t0: f32,
    dur: f32,
    decelerate: bool,
    opacity_from: f32,
    opacity_to: f32,
    /// The foreground it left, for its glyphs and caret; `None` when the
    /// foreground does not move.
    fg_from: Option<[f32; 4]>,
}

/// An entrance above the node being painted: how dim everything under it
/// starts and ends, and when.
#[derive(Debug, Clone, Copy)]
struct FadeCtx {
    from: f32,
    to: f32,
    /// The product at this paint, for a quad that has to be baked.
    at: f32,
    t0: f32,
    dur: f32,
    decelerate: bool,
    /// Two timelines met: what is under this is painted at `at`, on the
    /// CPU, and the list is right for this frame only.
    conflict: bool,
}

impl Painter<'_, '_> {
    fn close_run(&mut self) {
        let end = self.list.quads.len() as u32;
        if end > self.run_start {
            self.list.runs.push(Run { clip: self.clip, chain: self.chain, first: self.run_start, count: end - self.run_start, scene: self.scene_slot });
            self.run_start = end;
        }
    }

    fn set_clip(&mut self, clip: u32) {
        if clip != self.clip {
            self.close_run();
            self.clip = clip;
        }
    }

    /// Draws that follow sample blur `chain`. A run binds one blur, so a
    /// change of chain ends the run exactly as a change of scissor does.
    fn set_chain(&mut self, chain: u32) {
        if chain != self.chain {
            self.close_run();
            self.chain = chain;
        }
    }

    /// Draws that follow sample scene `slot`, or none for zero.
    fn set_scene_slot(&mut self, slot: u32) {
        if slot != self.scene_slot {
            self.close_run();
            self.scene_slot = slot;
        }
    }

    /// Register a node's blur: grow the region it needs snapshotted, and
    /// find (or add) the chain for its standard deviation. Returns the
    /// chain index to bind while its quad is drawn.
    ///
    /// The region is grown by three standard deviations, past which a
    /// Gaussian contributes less than half a per cent and the clamped
    /// sampler's edge repeat is not visible.
    fn note_blur(&mut self, sigma: f32, dev: [f32; 4]) -> u32 {
        let reach = sigma * 3.0;
        let (x0, y0) = (dev[0] - reach, dev[1] - reach);
        let (x1, y1) = (dev[0] + dev[2] + reach, dev[1] + dev[3] + reach);
        let first = self.list.quads.len() as u32;
        let (rect, _, sigmas) = self.blur.get_or_insert(([x0, y0, x1, y1], first, Vec::new()));
        rect[0] = rect[0].min(x0);
        rect[1] = rect[1].min(y0);
        rect[2] = rect[2].max(x1);
        rect[3] = rect[3].max(y1);
        match sigmas.iter().position(|s| *s == sigma) {
            Some(i) => i as u32,
            None => {
                sigmas.push(sigma);
                (sigmas.len() - 1) as u32
            }
        }
    }

    /// Turn the accumulated region into the frame's [`Backdrop`], clipped to
    /// the framebuffer. A region that falls entirely outside it leaves the
    /// frame single-pass, and the quads that asked keep their flag over a
    /// blur of nothing — which is what a node off screen deserves.
    fn settle_backdrop(&mut self) {
        let Some((r, first, sigmas)) = self.blur.take() else {
            return;
        };
        let (w, h) = (self.scene.size.0 as f32, self.scene.size.1 as f32);
        let x0 = r[0].max(0.0).min(w);
        let y0 = r[1].max(0.0).min(h);
        let x1 = r[2].max(0.0).min(w);
        let y1 = r[3].max(0.0).min(h);
        let rect = [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32];
        if rect[2] == 0 || rect[3] == 0 {
            return;
        }
        self.list.backdrop = Some(Backdrop { rect, first, sigmas });
    }

    fn color(&self, c: ColorRef, inherit: Option<[f32; 4]>) -> Option<[f32; 4]> {
        resolve_color(self.scene.session, self.scene.theme, c).or(inherit)
    }

    fn device(&self, r: Rect) -> [f32; 4] {
        let s = self.scene.scale;
        let x0 = (r.x * s).round();
        let y0 = (r.y * s).round();
        let x1 = ((r.x + r.w) * s).round();
        let y1 = ((r.y + r.h) * s).round();
        [x0, y0, x1 - x0, y1 - y0]
    }

    fn visible(&self, rect: [f32; 4]) -> bool {
        let Some(c) = self.list.clips.get(self.clip as usize) else {
            return false;
        };
        let (cx, cy, cw, ch) = (c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32);
        let (sx, sy) = self.slack;
        rect[0] < cx + cw + sx && rect[0] + rect[2] > cx - sx && rect[1] < cy + ch + sy && rect[1] + rect[3] > cy - sy
    }

    /// Give a scroller mid-glide its slots: one for its content, one for
    /// its thumb, which travels the other way. `None` when the list has
    /// no room left, and the glide is painted where the layout put it.
    fn note_glide(&mut self, g: Glide) -> Option<u32> {
        if self.list.scrollers.len() + 2 > MAX_SCROLLERS {
            return None;
        }
        let scale = self.scene.scale;
        let curve = if g.smooth { 2 } else { 0 };
        self.list.scrollers.push(Scroller { from: [g.from.0 * scale, g.from.1 * scale], to: [0.0; 2], t0: g.t0, dur: g.dur, curve, pad: 0 });
        self.list.scrollers.push(Scroller { t0: g.t0, dur: g.dur, curve, ..Scroller::default() });
        u32::try_from(self.list.scrollers.len() - 1).ok()
    }

    /// Give a subtree on the move its slot, in device pixels about its own
    /// centre. `None` when the list has no room left, and it is painted
    /// where the layout put it — the same answer [`Self::note_glide`] gives,
    /// and for the same reason: a transition is a rendering of a change the
    /// client already made, so declining to render it changes nothing but
    /// how it looked.
    fn note_xform(&mut self, m: Mover, rect: Rect) -> Option<u32> {
        if self.list.xforms.len() >= MAX_XFORMS {
            return None;
        }
        let s = self.scene.scale;
        let dev = self.device(rect);
        let px = [dev[0] + dev[2] / 2.0, dev[1] + dev[3] / 2.0, 0.0, 0.0];
        let dev_of = |v: [f32; 4]| [v[0] * s, v[1] * s, v[2], v[3]];
        let clock = match m.held {
            Some(k) => [0.0, 0.0, CURVE_HELD as f32, k],
            None => [m.t0, m.dur, m.curve as f32, 0.0],
        };
        self.list.xforms.push(Xform { from: dev_of(m.from), to: dev_of(m.to), clock, pivot: px });
        u32::try_from(self.list.xforms.len()).ok()
    }

    /// Mark every quad pushed since `first` as carried by the transform in
    /// `slot`.
    ///
    /// The outer field, so this composes with [`Self::carry`] rather than
    /// fighting it: a list mid-glide on a page mid-slide keeps both, the
    /// scroller within the page and the page within the frame. A quad
    /// already carried by an outer transform keeps the one it has, which is
    /// what makes a shared element fly out of the page it is on instead of
    /// with it.
    fn carry_outer(&mut self, first: usize, slot: u32) {
        for q in self.list.quads.iter_mut().skip(first) {
            let flags = flags_of(q);
            if flags & XFORM_MASK == 0 {
                q.params[2] = (flags | (slot << XFORM_SHIFT)) as f32;
            }
        }
    }

    /// Mark every quad pushed since `first` as carried by `slot`.
    fn carry(&mut self, first: usize, slot: u32) {
        for q in self.list.quads.iter_mut().skip(first) {
            let flags = flags_of(q);
            if flags & SCROLLER_MASK == 0 {
                q.params[2] = (flags | (slot << SCROLLER_SHIFT)) as f32;
            }
        }
    }

    /// Give a quad the node's own transition: the opacity it started
    /// from, the timeline, and the colours it started from -- constant
    /// unless the site knows the endpoints, as the background and the
    /// glyphs do.
    fn animate(&self, q: &mut Quad, fill_from: Option<[f32; 4]>, stroke_from: Option<[f32; 4]>) {
        let Some(own) = self.own else { return };
        let fill_from = fill_from.unwrap_or(q.fill);
        let stroke_from = stroke_from.unwrap_or(q.stroke);
        // The quad's opacity is the node's, or a fraction of it (a
        // selection at a third): keep the fraction at both ends.
        let ratio = if own.opacity_to > 0.0 { q.params[3] / own.opacity_to } else { 1.0 };
        q.extra[3] = own.opacity_from * ratio;
        q.spin[2] = own.t0;
        q.spin[3] = own.dur;
        // A gradient's colours do not ease (03 §5), and its `from` holds
        // its stops: only the opacity and the clock go on.
        if flags_of(q) & GRADIENT == 0 {
            q.from = [pack4(fill_from), pack4(stroke_from)].concat().try_into().unwrap_or([0; 8]);
        }
        let flags = flags_of(q) | ANIMATED | if own.decelerate { DECELERATE } else { 0 };
        q.params[2] = flags as f32;
    }

    fn push(&mut self, mut q: Quad) {
        if self.own.is_some() && flags_of(&q) & ANIMATED == 0 {
            self.animate(&mut q, None, None);
        }
        if let Some(f) = self.fade {
            let flags = flags_of(&q);
            let animated = flags & ANIMATED != 0;
            let same_timeline = q.spin[2] == f.t0 && q.spin[3] == f.dur && (flags & DECELERATE != 0) == f.decelerate;
            if animated && same_timeline && !f.conflict {
                // The node's own transition and the entrance above it run
                // together: one timeline, both ends scaled.
                q.extra[3] *= f.from;
                q.params[3] *= f.to;
            } else if animated || f.conflict {
                // Two timelines would pull one quad two ways. The vertex
                // stage takes one; this quad is painted at now instead, and
                // the list is right for this frame only.
                if animated {
                    bake(&mut q);
                }
                q.params[3] *= f.at;
                self.list.cpu_bound = true;
            } else {
                q.extra[3] = q.params[3] * f.from;
                q.params[3] *= f.to;
                q.spin[2] = f.t0;
                q.spin[3] = f.dur;
                if flags & GRADIENT == 0 {
                    q.from = [pack4(q.fill), pack4(q.stroke)].concat().try_into().unwrap_or([0; 8]);
                }
                q.params[2] = (flags | ANIMATED | if f.decelerate { DECELERATE } else { 0 }) as f32;
            }
        }
        // A rotated quad's `rect` is not its bounding box; the scissor
        // handles it, the cull does not.
        if (q.extra[0] != 0.0 || self.visible(q.rect)) && q.rect[2] > 0.0 && q.rect[3] > 0.0 {
            self.list.quads.push(q);
        }
    }

    fn node(&mut self, ix: NodeIx) {
        let Some(rect) = self.scene.layout.rect(ix) else {
            return;
        };
        // An overlay met in the flow is not painted here; it is put by for
        // the top layer, which paints it whole.
        if !self.in_top && self.scene.session.node(ix).is_some_and(|n| n.kind == NodeKind::Overlay) {
            self.deferred.push(ix);
            return;
        }
        let record = self.scene.session.style_of(ix);
        let spinning = record.animation & eui_proto::ANIMATION_SPIN != 0;
        let pulsing = record.animation & eui_proto::ANIMATION_PULSE != 0;
        let bouncing = record.animation & eui_proto::ANIMATION_BOUNCE != 0;
        let first = self.list.quads.len();
        let mover = lookup(&self.movers, self.scene.movers, ix);
        // A page arriving from off the trailing edge is outside every clip
        // there is, and would be culled before it could slide in. The cull is
        // loosened by however far this subtree still has to travel, exactly
        // as a glide loosens it (04 §7) — and restored afterwards, because
        // the slack belongs to the subtree and not to the frame.
        let held_slack = self.slack;
        if let Some(m) = mover {
            let s = self.scene.scale;
            let far = |a: f32, b: f32| a.abs().max(b.abs()) * s;
            self.slack = (self.slack.0.max(far(m.from[0], m.to[0])), self.slack.1.max(far(m.from[1], m.to[1])));
        }
        let deferred_before = self.deferred.len();
        self.node_inner(ix, rect, &record);
        self.slack = held_slack;
        if record.animation & eui_proto::ANIMATION_EXIT != 0 {
            if let Some(node) = self.scene.session.node(ix) {
                let first = u32::try_from(first).unwrap_or(u32::MAX);
                let count = u32::try_from(self.list.quads.len()).unwrap_or(u32::MAX).saturating_sub(first);
                self.list.departures.push(Departure { id: node.id, first, count, clip: self.clip, whole: self.deferred.len() == deferred_before });
            }
        }
        if let Some(m) = mover {
            if let Some(slot) = self.note_xform(m, rect) {
                self.carry_outer(first, slot);
            }
        }
        if spinning {
            // Spec 03 §5 `spin`: everything painted for the node turns about
            // its centre, one revolution per 1.2 s. The angle is not applied
            // here. Baking it made every frame a different draw list, so a
            // spinner repainted the whole tree and pushed it across the
            // worker pipe sixty times a second to move eighteen pixels. What
            // is recorded instead is where each quad sits relative to the
            // node's centre; the vertex stage turns it from the clock, and
            // the list comes out identical frame after frame.
            let dev = self.device(rect);
            let (cx, cy) = (dev[0] + dev[2] / 2.0, dev[1] + dev[3] / 2.0);
            for q in self.list.quads.iter_mut().skip(first) {
                q.spin[0] = q.rect[0] + q.rect[2] / 2.0 - cx;
                q.spin[1] = q.rect[1] + q.rect[3] / 2.0 - cy;
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "params[2] is a small flag bitfield carried as a float")]
                let flags = q.params[2] as u32 | SPINNING;
                q.params[2] = flags as f32;
            }
            self.list.wants_frame = true;
        }
        if pulsing || bouncing {
            // 03 §5 `pulse` and `bounce`: like the spin above, nothing of
            // either is baked. The quads say they pulse, and how tall the
            // node that bounces them is; the factor and the lift are the
            // vertex stage's, from the clock, so the list is the same list
            // for every frame of them. Outside the spin, so a spinner that
            // bounces turns about its centre and then rises.
            let height = self.device(rect)[3];
            for q in self.list.quads.iter_mut().skip(first) {
                if pulsing {
                    q.params[2] = (flags_of(q) | PULSING) as f32;
                }
                if bouncing {
                    q.bounce += height;
                }
            }
            self.list.wants_frame = true;
        }
    }

    fn node_inner(&mut self, ix: NodeIx, rect: Rect, record: &eui_proto::StyleRecord) {
        // Cull before resolving a style or touching text: a virtualised list
        // has thousands of rows with rects and no business being painted.
        // Only a scroll container may hold visible content outside its own
        // box's intersection with the clip, and it clips itself.
        if !self.visible(self.device(rect)) {
            return;
        }
        let session: &Session = self.scene.session;
        let Some(node) = session.node(ix) else { return };
        // The layout resolved this style id already; a 10 000-row table has
        // four of them.
        let style = self.scene.layout.style_for(node.owner, node.style).unwrap_or_else(|| Style::resolve(record, self.scene.theme));
        if style.display == Display::None {
            return;
        }
        let scale = self.scene.scale;
        // A transition on this node (03 §5). Its quads carry both ends and
        // the vertex stage moves between them -- unless it has to be baked,
        // in which case they carry where it stands now, as they always did.
        let anim = lookup(&self.anims, self.scene.anims, ix);
        let opacity = match anim {
            Some(a) if a.baked => a.at.opacity,
            Some(a) => a.to.opacity,
            None => f32::from(record.opacity) / 255.0,
        };
        let saved_own = self.own;
        self.own = anim.filter(|a| !a.baked).map(|a| Own { t0: a.t0, dur: a.dur, decelerate: a.decelerate, opacity_from: a.from.opacity, opacity_to: a.to.opacity, fg_from: None });
        let dev = self.device(rect);
        let radius = self.scene.theme.radius(record.radius).unwrap_or(0.0) * scale;

        // 03 §1: a `sizer` is "an invisible box that only imposes
        // constraints". It had no arm anywhere in this file, so it fell
        // through to the ordinary box and drew its background, its border
        // and its shadow like one — which is not a smaller kind of
        // invisible, it is visible. Its children still paint: what the word
        // means is that the node itself is not there to be seen, not that
        // nothing inside it is.
        let invisible = node.kind == NodeKind::Sizer;

        // Spec 03 §2: the shadow first — one quad per layer, in order, each
        // black, offset, grown (or shrunk) by its spread and then by its
        // blur, and fading across the blur (`extra[1]` is the blur for the
        // fragment stage). The spread moves the corner radius with the edge,
        // as CSS does, so a negative one tucks the layer under the box.
        if let Some(layers) = self.scene.theme.shadow.get(usize::from(record.shadow)).filter(|_| record.shadow != 0 && !invisible) {
            let [x, y, w, h] = dev;
            for &(dy, blur, spread, alpha) in layers.iter().filter(|l| l.3 > 0.0) {
                let (dy, blur, spread) = (dy * scale, blur * scale, spread * scale);
                // A spread cannot take the box below nothing.
                let spread = spread.max(-0.5 * w.min(h));
                let grow = spread + blur;
                self.push(Quad {
                    rect: [x - grow, y + dy - grow, w + 2.0 * grow, h + 2.0 * grow],
                    params: [(radius + spread).max(0.0) + blur, 0.0, 0.0, opacity],
                    fill: [0.0, 0.0, 0.0, alpha],
                    stroke: [0.0; 4],
                    uv: [0.0; 4],
                    extra: [0.0, blur, 0.0, 0.0],
                    spin: [0.0; 4],
                    ..Quad::default()
                });
            }
        }

        // Background and border. A uniform border is one stroked quad; a
        // border that differs per side — a tab's underline, a banner's left
        // bar — is the fill plus up to four thin quads, square-cornered.
        // 02 §5.3: a gradient is the fill, and does not ease (03 §5); the
        // quad is dressed in it once it is built, below.
        let gradient = if invisible { None } else { resolve_gradient(self.scene.session, self.scene.theme, node.owner, record.bg) };
        let (fill, fill_from) = if invisible {
            (None, None)
        } else if let Some(g) = gradient {
            (Some(g.colors[0]), None)
        } else {
            match anim {
                Some(a) if a.baked => (a.at.bg, None),
                Some(a) => endpoints(a.from.bg, a.to.bg),
                None => (self.color(record.bg, None), None),
            }
        };
        let b = style.border;
        let uniform = b.t == b.r && b.r == b.b && b.b == b.l;
        let border_w = b.t.max(b.r).max(b.b).max(b.l) * scale;
        let (stroke, stroke_from) = if border_w > 0.0 && !invisible {
            match anim {
                Some(a) if a.baked => (a.at.border, None),
                Some(a) => endpoints(a.from.border, a.to.border),
                None => (self.color(record.border_color, None), None),
            }
        } else {
            (None, None)
        };
        // 03 §2: a `blur` shows the backdrop through the border box, and the
        // background is composited over that. It is therefore worth a quad
        // even when `bg` is none — a pane of clear frosted glass.
        let sigma = if invisible { 0.0 } else { anim.map_or_else(|| f32::from(record.blur), |a| a.at.blur) * scale };
        let frosted = sigma > 0.0 && dev[2] > 0.0 && dev[3] > 0.0 && self.visible(dev);
        let (chain, flags) = if frosted { (self.note_blur(sigma, dev), BLURRED as f32) } else { (0, 0.0) };
        if uniform {
            if fill.is_some() || stroke.is_some() || frosted {
                self.set_chain(chain);
                let mut q = Quad {
                    rect: dev,
                    params: [radius, if stroke.is_some() { border_w } else { 0.0 }, flags, opacity],
                    fill: fill.unwrap_or([0.0; 4]),
                    stroke: stroke.unwrap_or([0.0; 4]),
                    uv: [0.0; 4],
                    extra: [0.0, 0.0, sigma, 0.0],
                    ..Quad::default()
                };
                if let Some(g) = gradient {
                    g.wear(&mut q);
                }
                self.animate(&mut q, fill_from, stroke_from);
                self.push(q);
                self.set_chain(0);
            }
        } else {
            if fill.is_some() || frosted {
                self.set_chain(chain);
                let mut q = Quad { rect: dev, params: [radius, 0.0, flags, opacity], fill: fill.unwrap_or([0.0; 4]), extra: [0.0, 0.0, sigma, 0.0], ..Quad::default() };
                if let Some(g) = gradient {
                    g.wear(&mut q);
                }
                self.animate(&mut q, fill_from, None);
                self.push(q);
                self.set_chain(0);
            }
            if let Some(stroke) = stroke {
                let [x, y, w, h] = dev;
                let (t, r, bo, l) = ((b.t * scale).round(), (b.r * scale).round(), (b.b * scale).round(), (b.l * scale).round());
                let edges = [[x, y, w, t], [x, y + h - bo, w, bo], [x, y, l, h], [x + w - r, y, r, h]];
                for rect in edges.into_iter().filter(|e| e[2] > 0.0 && e[3] > 0.0) {
                    let mut q = Quad { rect, params: [0.0, 0.0, 0.0, opacity], fill: stroke, ..Quad::default() };
                    self.animate(&mut q, stroke_from, None);
                    self.push(q);
                }
            }
        }

        // Spec 03 §3: a 2 px ring in `focus.ring`, outside the border box.
        // The ring is the viewer's, not the node's: it does not fade with
        // a transition on the node.
        if self.scene.focus == Some(ix) {
            let ring = 2.0 * scale;
            let [x, y, w, h] = dev;
            let own = self.own.take();
            self.push(Quad {
                rect: [x - ring, y - ring, w + 2.0 * ring, h + 2.0 * ring],
                params: [radius + ring, ring, 0.0, 1.0],
                fill: [0.0; 4],
                stroke: linear(self.scene.theme.color(Role::FocusRing)),
                ..Quad::default()
            });
            self.own = own;
        }

        // Foreground colour inherits down the tree; text.default is the floor.
        let parent_fg = self.inherited_fg.last().copied().unwrap_or_else(|| linear(self.scene.theme.color(Role::TextDefault)));
        let resolved_fg = self.color(record.fg, Some(parent_fg)).unwrap_or(parent_fg);
        let (fg, fg_from) = match anim {
            Some(a) if a.baked => (a.at.fg.unwrap_or(resolved_fg), None),
            Some(a) => {
                let (to, from) = endpoints(a.from.fg, a.to.fg);
                (to.unwrap_or(resolved_fg), from)
            }
            None => (resolved_fg, None),
        };
        if let Some(own) = &mut self.own {
            own.fg_from = fg_from;
        }
        self.inherited_fg.push(fg);

        let virtual_ = self.scene.layout.is_virtual(ix);
        match node.kind {
            // 03 §1.2: a scene is rendered into a target of its own before
            // the frame, and composited here as one textured quad. The quad
            // is what gives it the corner radius, the opacity, the scissor
            // of any scroller it sits in and the transform of any page it is
            // on -- none of which its shader knows about, and none of which
            // it could be trusted to apply for itself.
            NodeKind::Scene => {
                let well = self.scene.session.atoms();
                let prop = |id: Option<u32>| id.and_then(|id| node.props.iter().find(|(k, _)| *k == id).map(|(_, v)| v));
                let hash = |v: Option<&Value>| match v {
                    Some(Value::Asset(h)) => *h,
                    // All zero is the client's own: a scene with no module
                    // named draws the built-in cube, which is what makes the
                    // renderer testable without a server.
                    _ => [0u8; 32],
                };
                let mut uniforms = [0.0f32; 8];
                if let Some(Value::List(vs)) = prop(well.uniforms) {
                    for (slot, v) in uniforms.iter_mut().zip(vs) {
                        *slot = match v {
                            Value::Float(f) => *f as f32,
                            Value::Int(i) => *i as f32,
                            _ => 0.0,
                        };
                    }
                }
                let playing = matches!(prop(well.playing), Some(Value::Bool(true)));
                // Only emitted when it is on screen: a scene culled by its
                // scroller must not cost a render target, or a virtualised
                // list of them would ask for one per row.
                //
                // And only with the grant **when it names a module** (08 §4).
                // What a person consents to is running a program the server
                // wrote, not seeing a picture the client drew for itself: a
                // scene with no `shader` compiles nothing third-party, so
                // withholding it would have been a toll on nothing. The mesh
                // is not the hazard either -- it is vertices, checked in the
                // worker like every other asset.
                let module = hash(prop(well.shader));
                let allowed = module == [0u8; 32] || self.scene.scenes_allowed;
                if allowed && self.visible(dev) {
                    let msaa = match prop(well.msaa) {
                        Some(Value::Int(n)) => *n >= 4,
                        // Absent is on: a scene is a picture of edges, and
                        // the author who has to ask for them is the author
                        // who ships without them.
                        _ => true,
                    };
                    let flags = SCENE_DEPTH | if playing { SCENE_ANIMATED } else { 0 } | if msaa { SCENE_MSAA } else { 0 };
                    // A spinner is content at thirty (03 §5); a scene is
                    // not, and 33 ms of a cube turning is visibly stepped.
                    // Sixty unless the server asks for less -- it may slow
                    // a scene down, never speed the client up.
                    let fps = if playing {
                        match prop(well.fps) {
                            Some(Value::Int(n)) => (*n).clamp(1, 60) as u32,
                            _ => 60,
                        }
                    } else {
                        0
                    };
                    let slot = self.list.scenes.len() as u32;
                    self.list.scenes.push(SceneDraw { id: u64::from(node.id), rect: dev, shader: hash(prop(well.shader)), mesh: hash(prop(well.mesh)), uniforms, clear: [0.0; 4], flags, fps });
                    self.set_scene_slot(slot + 1);
                    self.push(Quad { rect: dev, params: [radius, 0.0, SCENE as f32, opacity], uv: [0.0, 0.0, 1.0, 1.0], ..Quad::default() });
                    self.set_scene_slot(0);
                    // A scene that moves by its own clock is a frame the
                    // window can repeat without waking the worker -- the
                    // same bargain a `spin` strikes (10 §1).
                    if playing {
                        self.list.wants_frame = true;
                    }
                }
            }
            // A video's current frame lives in the image atlas under the
            // picture's own hash, rewritten as it plays: to the painter it
            // is a picture.
            NodeKind::Image | NodeKind::Video => {
                let hash = node.props.iter().find_map(|(_, v)| match v {
                    Value::Asset(h) => Some(*h),
                    _ => None,
                });
                if let Some(region) = hash.and_then(|h| self.scene.images.get(&h)) {
                    let n = self.scene.images.size() as f32;
                    let (rx, ry, rw, rh) = (region.x as f32, region.y as f32, region.w as f32, region.h as f32);
                    self.push(Quad {
                        rect: dev,
                        params: [radius, 0.0, TEXTURED_RGBA as f32, opacity],
                        fill: [1.0, 1.0, 1.0, 1.0],
                        stroke: [0.0; 4],
                        uv: [rx / n, ry / n, (rx + rw) / n, (ry + rh) / n],
                        extra: [0.0; 4],
                        spin: [0.0; 4],
                        ..Quad::default()
                    });
                }
            }
            NodeKind::Divider => {
                let mut q = Quad {
                    rect: dev,
                    params: [0.0, 0.0, 0.0, opacity],
                    fill: self.color(record.bg, None).unwrap_or_else(|| linear(self.scene.theme.color(Role::BorderDefault))),
                    stroke: [0.0; 4],
                    uv: [0.0; 4],
                    extra: [0.0; 4],
                    spin: [0.0; 4],
                    ..Quad::default()
                };
                q.rect[3] = q.rect[3].max(1.0);
                self.push(q);
            }
            NodeKind::Canvas => self.canvas(node, rect, &style, opacity),
            NodeKind::Score => {
                if let Some((_, paths)) = self.scene.scores.iter().find(|(id, _)| *id == node.id) {
                    let paths = std::sync::Arc::clone(paths);
                    self.draw_paths(&paths, rect, &style, opacity);
                }
            }
            NodeKind::Icon if !virtual_ => self.icon(node, rect, &style, fg, opacity),
            NodeKind::Text | NodeKind::Input | NodeKind::TextArea if !virtual_ => {
                self.text(ix, rect, &style, fg, opacity, record.text_decoration);
            }
            _ => {}
        }

        // Children, with a scissor for scrolling containers.
        if !virtual_ {
            // A node mid-entrance dims everything below it by as much as it
            // is dimmed itself. `anim` is set only while one runs, so this
            // is `None` for every node of every ordinary frame.
            let saved_fade = self.fade;
            if record.animation & eui_proto::ANIMATION_ENTER != 0 {
                if let Some(a) = anim {
                    let (from, to, at) = if a.baked { (a.at.opacity, a.at.opacity, a.at.opacity) } else { (a.from.opacity, a.to.opacity, a.at.opacity) };
                    self.fade = Some(match self.fade {
                        None => FadeCtx { from, to, at, t0: a.t0, dur: a.dur, decelerate: a.decelerate, conflict: a.baked },
                        // Two entrances on one timeline -- grafted in one
                        // batch, over one duration -- are one entrance.
                        Some(f) if !f.conflict && !a.baked && f.t0 == a.t0 && f.dur == a.dur && f.decelerate == a.decelerate => FadeCtx { from: f.from * from, to: f.to * to, at: f.at * at, ..f },
                        Some(f) => FadeCtx { at: f.at * at, conflict: true, ..f },
                    });
                }
            }
            // A scroller clips because it scrolls. Anything else clips
            // because it said so: `overflow: clip` is in the protocol and
            // was read nowhere -- the whole repository consulted
            // `style.overflow` once, in the layout, and only to ask whether
            // it was `Scroll`. A box that asked to be trimmed was not, and
            // its content spilled over whatever came after it.
            let clips = matches!(node.kind, NodeKind::Scroll | NodeKind::List) || record.overflow == eui_proto::Overflow::Clip;
            let saved = self.clip;
            // 04 §7: a scroll in flight. The layout put the content where
            // the glide lands; the vertex stage slides it there from where
            // it was, so what is pushed here is the landing picture, with
            // the cull loosened by the distance and every quad of it named
            // to the slot that moves it.
            let glide = if clips { self.scene.glides.iter().find(|(n, _)| *n == ix).map(|(_, g)| *g) } else { None };
            let slot = glide.and_then(|g| self.note_glide(g));
            let saved_slack = self.slack;
            if let (Some(g), Some(_)) = (glide, slot) {
                self.slack = ((g.from.0 * scale).abs(), (g.from.1 * scale).abs());
            }
            let first_carried = self.list.quads.len();
            if clips {
                let parent = self.list.clips.get(saved as usize).copied().unwrap_or([0, 0, 0, 0]);
                // Loosened by the *ancestor's* glide, never by this node's
                // own: a scroller's viewport has to stay tight or its
                // content would spill out of it.
                let inner = intersect(parent, loosen(dev, saved_slack));
                self.list.clips.push(inner);
                self.set_clip(self.list.clips.len() as u32 - 1);
            }
            if style.display == Display::Stack {
                // In z order: copied and sorted only when they are not
                // already, which they almost always are.
                let z = |c: &NodeIx| session.style_of(*c).z;
                if node.children.iter().zip(node.children.iter().skip(1)).all(|(a, b)| z(a) <= z(b)) {
                    for &c in &node.children {
                        self.node(c);
                    }
                } else {
                    let mut children: Vec<NodeIx> = node.children.clone();
                    children.sort_by_key(z);
                    for c in children {
                        self.node(c);
                    }
                }
            } else {
                for &c in &node.children {
                    self.node(c);
                }
            }
            if node.kind == NodeKind::List {
                self.placeholders(ix, rect, &style, opacity);
            }
            self.fade = saved_fade;
            if let Some(slot) = slot {
                self.carry(first_carried, slot);
            }
            self.slack = saved_slack;
            if clips {
                self.set_clip(saved);
                self.scrollbar(ix, rect, opacity, glide.zip(slot));
            }
        }
        self.own = saved_own;
        self.inherited_fg.pop();
    }

    /// Spec 04 §7.1: a windowed list's rows in view that have no child yet
    /// — asked for, on their way — are drawn as placeholders, a rounded
    /// block in `surface.sunken` inset by `space.2`, so a fast scroll shows
    /// where the rows are rather than nothing.
    fn placeholders(&mut self, ix: NodeIx, rect: Rect, style: &Style, opacity: f32) {
        let layout = self.scene.layout;
        let (Some(tops), Some(placed)) = (layout.row_tops(ix), layout.placed_rows(ix)) else {
            return;
        };
        let Some(node) = self.scene.session.node(ix) else {
            return;
        };
        let sy = node.scroll.1 as f32;
        // Mid-glide the view passes over every row between where it was
        // and where it lands: a placeholder for each of those it does not
        // hold, not just the ones at the landing.
        let (lo, hi) = self.scene.glides.iter().find(|(n, _)| *n == ix).map_or((sy, sy), |(_, g)| ((sy - g.from.1).min(sy), (sy - g.from.1).max(sy)));
        let (x0, y0) = (rect.x + style.border.l + style.padding.l, rect.y + style.border.t + style.padding.t);
        let inner_w = (rect.w - style.inset_h()).max(0.0);
        let view_h = rect.h;
        let inset = self.scene.theme.space.get(2).copied().unwrap_or(8.0);
        let radius = self.scene.theme.radius.get(2).copied().unwrap_or(6.0);
        let fill = linear(self.scene.theme.color(Role::SurfaceSunken));
        let n = tops.len().saturating_sub(1);
        let first = tops.partition_point(|t| *t <= lo).saturating_sub(1);
        for row in first..n {
            let top = tops.get(row).copied().unwrap_or(0.0);
            if top - hi > view_h {
                break;
            }
            if placed.binary_search(&(row as u32)).is_ok() {
                continue;
            }
            let h = tops.get(row + 1).copied().unwrap_or(top) - top;
            let r = Rect::new(x0 + inset, y0 + top - sy + inset / 2.0, (inner_w - 2.0 * inset).max(0.0), (h - inset).max(0.0));
            let q = self.device(r);
            self.push(Quad { rect: q, params: [radius * self.scene.scale, 0.0, 0.0, opacity], fill, stroke: [0.0; 4], uv: [0.0; 4], extra: [0.0; 4], spin: [0.0; 4], ..Quad::default() });
        }
    }

    /// Spec 03 §2: a scroller whose content overflows wears a thumb along
    /// its right edge — as long as view ÷ content, never under 24 px —
    /// painted after its children so it sits on top of them.
    fn scrollbar(&mut self, ix: NodeIx, rect: Rect, opacity: f32, glide: Option<(Glide, u32)>) {
        let Some(mut t) = scrollbar_thumb(self.scene.session, self.scene.layout, ix, rect) else {
            return;
        };
        // Mid-glide the thumb travels the other way from the content, by
        // its own ratio: the slot after the content's carries it.
        let first = self.list.quads.len();
        let thumb_slot = glide.and_then(|(g, slot)| {
            let landing = self.scene.session.node(ix)?.scroll.1 as f32;
            let start = scrollbar_thumb_at(self.scene.session, self.scene.layout, ix, rect, landing - g.from.1)?;
            let record = self.list.scrollers.get_mut(slot as usize)?;
            record.from = [0.0, (start.y - t.y) * self.scene.scale];
            Some(slot + 1)
        });
        let hot = self.scene.scrollbar_hot == Some(ix);
        // Under the pointer it is always up: the pointer is on it to use it.
        let fade = if hot { 1.0 } else { self.scene.scrollbars.iter().find(|(n, _)| *n == ix).map_or(0.0, |(_, f)| *f) };
        if fade <= 0.0 {
            return;
        }
        let mut color = linear(self.scene.theme.color(if hot { Role::TextDefault } else { Role::TextMuted }));
        color[3] *= (if hot { 0.7 } else { 0.45 }) * fade;
        if hot {
            // Under the pointer the thumb fills its strip.
            t.x -= 1.0;
            t.w += 2.0;
        }
        let q = self.device(t);
        self.push(Quad { rect: q, params: [q[2] / 2.0, 0.0, 0.0, opacity], fill: color, stroke: [0.0; 4], uv: [0.0; 4], extra: [0.0; 4], spin: [0.0; 4], ..Quad::default() });
        if let Some(slot) = thumb_slot {
            self.carry(first, slot);
        }
    }

    /// `decoration` is 02 §3's `text_decoration` byte, which the layout's
    /// `Style` has no field for — it changes nothing about a box, only what
    /// is drawn over the run.
    fn text(&mut self, ix: NodeIx, rect: Rect, style: &Style, fg: [f32; 4], opacity: f32, decoration: u8) {
        let Some(node) = self.scene.session.node(ix) else {
            return;
        };
        // 03 §3: an empty field shows its placeholder where the value would
        // be, in `text.muted` whatever its own `fg`. It is never the value:
        // the caret and the selection below are offsets into the text,
        // which is empty, so they sit at the hint's start and select nothing.
        let hint = self.scene.session.shown_placeholder(ix);
        let Some(text) = self.scene.session.text_of(ix).or(hint.map(|_| "")) else {
            return;
        };
        let secret = self.scene.session.is_secret(ix);
        let masked = secret.then(|| eui_tree::secret_display(text));
        let shown = hint.or(masked.as_deref()).unwrap_or(text);
        // The caret keeps the node's own colour: one in the muted grey of a
        // hint reads as a field that is disabled.
        let ink = fg;
        let fg = match hint {
            Some(_) => {
                let mut muted = linear(self.scene.theme.color(Role::TextMuted));
                muted[3] *= fg[3];
                muted
            }
            None => fg,
        };
        // The hint's colour is not the node's, so it does not ease with it.
        let fg_from = if hint.is_some() { None } else { self.own.and_then(|o| o.fg_from) };
        let scale = self.scene.scale;
        let editing = self.scene.editing.filter(|e| e.node == ix);
        let hl_range = if self.highlights.is_empty() {
            0..0
        } else {
            let start = self.highlights.partition_point(|(n, _)| *n < ix.raw());
            let mut end = start;
            while self.highlights.get(end).is_some_and(|(n, _)| *n == ix.raw()) {
                end += 1;
            }
            start..end
        };
        let has_highlights = !hl_range.is_empty();
        // The quads of last frame, if this node did not change and paints
        // under the same key: pushed as they were, or moved by the whole
        // pixels its box moved by. A node mid-transition, being edited, or
        // carrying highlights is built afresh: its quads carry more than the
        // key says.
        let dev = self.device(rect);
        #[expect(clippy::cast_possible_truncation, reason = "device pixels, already rounded")]
        let key = TextKey {
            id: node.id,
            style: node.style,
            dev: [dev[0] as i32, dev[1] as i32, dev[2] as i32, dev[3] as i32],
            fg: [fg[0].to_bits(), fg[1].to_bits(), fg[2].to_bits(), fg[3].to_bits()],
            opacity: opacity.to_bits(),
            scale: scale.to_bits(),
            atlas: self.scene.atlas.generation(),
        };
        let retainable = self.own.is_none() && editing.is_none() && !has_highlights;
        if retainable && node.dirty & (eui_tree::dirty::SELF | eui_tree::dirty::PAINT) == 0 {
            if let Some(quads) = self.scene.cache.take(ix, &key) {
                for &q in &quads {
                    self.push(q);
                }
                self.scene.cache.restore(ix, quads);
                return;
            }
        }
        let max_w = (rect.w - style.inset_h()).max(0.0);
        let shaped = self.scene.text.shape(shown, style.font, Some(max_w), style.line_clamp);
        // An edited field clips to its box and scrolls its text to the caret.
        let saved = self.clip;
        if editing.is_some() {
            let parent = self.list.clips.get(saved as usize).copied().unwrap_or([0, 0, 0, 0]);
            self.list.clips.push(intersect(parent, loosen(self.device(rect), self.slack)));
            self.set_clip(self.list.clips.len() as u32 - 1);
        }
        let origin_x = rect.x + style.border.l + style.padding.l - editing.map_or(0.0, |e| e.scroll_x) + style.text_pad_x(max_w, shaped.metrics.width);
        // A single-line field taller than its line — a control at the
        // theme's control height, say — centres its text; every other
        // node's text starts at the top of its content box.
        let inner_h = (rect.h - style.inset_v()).max(0.0);
        let centred = self.scene.session.node(ix).is_some_and(|n| n.kind == NodeKind::Input) && inner_h > shaped.metrics.height;
        let origin_y = rect.y + style.border.t + style.padding.t + if centred { ((inner_h - shaped.metrics.height) / 2.0).round() } else { 0.0 };
        let (above, below) = (style.font.size * 0.9, style.font.size * 0.25);
        if has_highlights {
            for pos in hl_range {
                let Some(&(_, hi)) = self.highlights.get(pos) else { continue };
                let Some(&h) = self.scene.highlights.get(hi) else { continue };
                let mut fill = match h.kind {
                    HighlightKind::Selection => {
                        let mut c = linear(self.scene.theme.color(Role::AccentBase));
                        c[3] *= 0.3;
                        c
                    }
                    HighlightKind::FindMatch => {
                        let mut c = linear(self.scene.theme.color(Role::WarningBase));
                        c[3] *= 0.3;
                        c
                    }
                    HighlightKind::FindCurrent => {
                        let mut c = linear(self.scene.theme.color(Role::WarningBase));
                        c[3] *= 0.65;
                        c
                    }
                };
                fill[3] = fill[3].clamp(0.0, 1.0);
                let mut lines: Vec<(f32, f32, f32)> = Vec::new();
                for g in shaped.glyphs.iter().filter(|g| g.start >= h.start && g.start < h.end) {
                    match lines.iter_mut().find(|l| l.0 == g.y) {
                        Some(l) => {
                            l.1 = l.1.min(g.x);
                            l.2 = l.2.max(g.x + g.w);
                        }
                        None => lines.push((g.y, g.x, g.x + g.w)),
                    }
                }
                for (y, x0, x1) in lines {
                    let r = self.device(Rect::new(origin_x + x0, origin_y + y - above, x1 - x0, above + below));
                    self.push(Quad { rect: r, params: [0.0, 0.0, 0.0, opacity], fill, stroke: [0.0; 4], uv: [0.0; 4], extra: [0.0; 4], spin: [0.0; 4], ..Quad::default() });
                }
            }
        }
        if let Some(e) = editing {
            // Spec 03 §3: the selection in accent.base at 30 %, one rect per
            // line; then the caret in the text colour, one device px wide.
            if e.start < e.end {
                let mut accent = linear(self.scene.theme.color(Role::AccentBase));
                accent[3] *= 0.3;
                let mut lines: Vec<(f32, f32, f32)> = Vec::new(); // baseline, min x, max x
                for g in shaped.glyphs.iter().filter(|g| g.start >= e.start && g.start < e.end) {
                    match lines.iter_mut().find(|l| l.0 == g.y) {
                        Some(l) => {
                            l.1 = l.1.min(g.x);
                            l.2 = l.2.max(g.x + g.w);
                        }
                        None => lines.push((g.y, g.x, g.x + g.w)),
                    }
                }
                for (y, x0, x1) in lines {
                    let r = self.device(Rect::new(origin_x + x0, origin_y + y - above, x1 - x0, above + below));
                    self.push(Quad { rect: r, params: [0.0, 0.0, 0.0, opacity], fill: accent, stroke: [0.0; 4], uv: [0.0; 4], extra: [0.0; 4], spin: [0.0; 4], ..Quad::default() });
                }
            }
            // The bar itself, in the half of the blink it is up (03 §3).
            // The selection behind it does not blink: what is selected is a
            // fact about the text, not a hint about where typing lands.
            if e.caret_on {
                let (cx, cy) = shaped.caret(e.caret);
                // Over a hint, where the caret of an empty field stands —
                // the start of a left-aligned one, the middle of a centred
                // one — and not wherever the hint's first glyph happens to.
                let cx = if hint.is_some() { style.text_pad_x(max_w, 0.0) - style.text_pad_x(max_w, shaped.metrics.width) } else { cx };
                let x = ((origin_x + cx) * scale).round();
                let y0 = ((origin_y + cy - above) * scale).round();
                let y1 = ((origin_y + cy + below) * scale).round();
                let mut caret = Quad { rect: [x, y0, scale.max(1.0).round(), y1 - y0], params: [0.0, 0.0, 0.0, opacity], fill: ink, ..Quad::default() };
                if let Some(from) = fg_from {
                    self.animate(&mut caret, Some(from), None);
                }
                self.push(caret);
            }
        }
        // Per-glyph colour, for syntax highlighting: the `spans` prop, a flat
        // list of `[start byte, length, colour]` triples.
        let spans = self
            .scene
            .session
            .atoms()
            .spans
            .filter(|_| hint.is_none())
            .and_then(|atom| self.scene.session.node(ix).and_then(|n| n.prop(atom)))
            .and_then(|prop| match prop {
                Value::List(list) => Some(spans_of(list, |v| self.path_color(v))),
                _ => None,
            })
            .unwrap_or_default();

        let atlas_size = self.scene.atlas.size() as f32;
        // The glyphs arrive in text order and the spans are sorted, so the
        // cursor only ever moves forward: O(glyphs + spans), not the product.
        let mut cursor = 0usize;
        let mut built: Vec<Quad> = Vec::with_capacity(shaped.glyphs.len());
        for g in &shaped.glyphs {
            let Some(region) = self.scene.atlas.get(self.scene.text, g.key, scale) else {
                continue;
            };
            let span = span_at(&spans, &mut cursor, g.start);
            let gx = ((origin_x + g.x) * scale).round() + region.left as f32;
            let gy = ((origin_y + g.y) * scale).round() - region.top as f32;
            let (rx, ry, rw, rh) = (region.x as f32, region.y as f32, region.w as f32, region.h as f32);
            let mut q = Quad {
                rect: [gx, gy, rw, rh],
                params: [0.0, 0.0, TEXTURED as f32, opacity],
                fill: span.unwrap_or(fg),
                uv: [rx / atlas_size, ry / atlas_size, (rx + rw) / atlas_size, (ry + rh) / atlas_size],
                ..Quad::default()
            };
            // A glyph in the node's own colour moves with it; one a span
            // coloured keeps its colour.
            if let (Some(from), None) = (fg_from, span) {
                self.animate(&mut q, Some(from), None);
            }
            built.push(q);
        }
        // 02 §3, offset 55: `text_decoration`, bit 0 underline and bit 1
        // strikethrough. One rule per line, grouped from the same glyph runs
        // the selection above is measured from — so a decoration on text
        // that wrapped underlines each line to its own end rather than
        // drawing one bar the width of the box.
        //
        // The two offsets are fractions of the font size rather than font
        // metrics: the shaper hands back a baseline and an advance and not
        // an underline position, and a rule a fifth of the size below the
        // baseline is where every face puts one to within a pixel at the
        // sizes this scale reaches.
        if decoration != 0 && hint.is_none() && !shaped.glyphs.is_empty() {
            let mut runs: Vec<(f32, f32, f32)> = Vec::new(); // baseline, min x, max x
            for g in &shaped.glyphs {
                match runs.iter_mut().find(|r| r.0 == g.y) {
                    Some(r) => {
                        r.1 = r.1.min(g.x);
                        r.2 = r.2.max(g.x + g.w);
                    }
                    None => runs.push((g.y, g.x, g.x + g.w)),
                }
            }
            // One device pixel at 1x, growing with the scale, exactly as the
            // caret does: a rule thinner than that is lost on a 2x screen and
            // one thicker reads as a strike where an underline was meant.
            let thick = scale.round().max(1.0);
            let size = style.font.size;
            for (y, x0, x1) in runs {
                for (on, drop) in [(decoration & 1 != 0, size * 0.16), (decoration & 2 != 0, -size * 0.28)] {
                    if !on {
                        continue;
                    }
                    let rect = [((origin_x + x0) * scale).round(), ((origin_y + y + drop) * scale).round(), ((x1 - x0) * scale).round().max(1.0), thick];
                    let mut rule = Quad { rect, params: [0.0, 0.0, 0.0, opacity], fill: fg, ..Quad::default() };
                    if let Some(from) = fg_from {
                        self.animate(&mut rule, Some(from), None);
                    }
                    built.push(rule);
                }
            }
        }
        for &q in &built {
            self.push(q);
        }
        if retainable {
            self.scene.cache.keep(ix, key, built);
        }
        if editing.is_some() {
            self.set_clip(saved);
        }
    }
}

impl Painter<'_, '_> {
    /// Spec 03 §1.1: a `canvas` node's `paths`, in logical px from its
    /// content box, clipped to its border box. Everything becomes the one
    /// rounded-rectangle quad: a segment is a rotated capsule, an area is a
    /// strip per device column, an arc is a fan of capsules.
    fn canvas(&mut self, node: &Node, rect: Rect, style: &Style, opacity: f32) {
        let session: &Session = self.scene.session;
        let Some(atom) = session.atoms().paths else {
            return;
        };
        let Some(Value::List(paths)) = node.prop(atom) else {
            return;
        };
        self.draw_paths(paths, rect, style, opacity);
    }

    /// A canvas's paths (03 §1.1), in its content box: a `canvas` node's own,
    /// or the page a `score` engraved (§1.4).
    fn draw_paths(&mut self, paths: &[Value], rect: Rect, style: &Style, opacity: f32) {
        let scale = self.scene.scale;
        let dev = self.device(rect);
        let saved = self.clip;
        let parent = self.list.clips.get(saved as usize).copied().unwrap_or([0, 0, 0, 0]);
        self.list.clips.push(intersect(parent, loosen(dev, self.slack)));
        self.set_clip(self.list.clips.len() as u32 - 1);
        let (cx0, cy0) = (rect.x + style.border.l + style.padding.l, rect.y + style.border.t + style.padding.t);
        let (ox, oy) = (cx0 * scale, cy0 * scale);
        for path in paths {
            let Value::List(p) = path else { continue };
            let Some(Value::Int(kind)) = p.first() else {
                continue;
            };
            let Some(color) = p.get(1).and_then(|c| self.path_color(c)) else {
                continue;
            };
            let n: Vec<f32> = p.iter().skip(2).filter_map(num).collect();
            let at = |i: usize| n.get(i).copied().unwrap_or(0.0);
            let pt = |i: usize| (ox + at(i) * scale, oy + at(i + 1) * scale);
            match kind {
                0 => {
                    let w = at(0) * scale;
                    for i in (1..n.len().saturating_sub(2)).step_by(2) {
                        self.segment(pt(i), pt(i + 2), w, color, opacity);
                    }
                }
                1 => {
                    // Snapped like a box, but a rectangle with any size at
                    // all keeps a device pixel each way (03 §1.1): a staff
                    // line or a stem thinner than a pixel otherwise rounds
                    // to nothing at some positions and not at others.
                    let mut q = self.device(Rect::new(cx0 + at(0), cy0 + at(1), at(2), at(3)));
                    if at(2) > 0.0 && q[2] < 1.0 {
                        q[2] = 1.0;
                    }
                    if at(3) > 0.0 && q[3] < 1.0 {
                        q[3] = 1.0;
                    }
                    self.push(Quad { rect: q, params: [at(4) * scale, 0.0, 0.0, opacity], fill: color, stroke: [0.0; 4], uv: [0.0; 4], extra: [0.0; 4], spin: [0.0; 4], ..Quad::default() });
                }
                2 => {
                    let base = oy + at(0) * scale;
                    for i in (1..n.len().saturating_sub(2)).step_by(2) {
                        let ((x0, y0), (x1, y1)) = (pt(i), pt(i + 2));
                        if x1 <= x0 {
                            continue;
                        }
                        let mut x = x0.ceil();
                        while x <= x1.floor() {
                            let y = y0 + (y1 - y0) * (x - x0) / (x1 - x0);
                            self.push(Quad {
                                rect: [x, y.min(base), 1.0, (base - y).abs()],
                                params: [0.0, 0.0, 0.0, opacity],
                                fill: color,
                                stroke: [0.0; 4],
                                uv: [0.0; 4],
                                extra: [0.0; 4],
                                spin: [0.0; 4],
                                ..Quad::default()
                            });
                            x += 1.0;
                        }
                    }
                }
                3 => {
                    let (cx, cy) = pt(0);
                    let r = at(2) * scale;
                    self.push(Quad {
                        rect: [cx - r, cy - r, 2.0 * r, 2.0 * r],
                        params: [r, 0.0, 0.0, opacity],
                        fill: color,
                        stroke: [0.0; 4],
                        uv: [0.0; 4],
                        extra: [0.0; 4],
                        spin: [0.0; 4],
                        ..Quad::default()
                    });
                }
                4 => {
                    let w = at(0) * scale;
                    let (cx, cy) = pt(1);
                    let r = at(3) * scale;
                    let (a0, a1) = (at(4), at(5));
                    // 6° chords: a 14 px ring shows no facets at that pitch.
                    let steps = ((a1 - a0).abs() / 6f32.to_radians()).ceil().max(1.0) as usize;
                    let step = (a1 - a0) / steps as f32;
                    let on = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
                    for i in 0..steps {
                        let a = a0 + step * i as f32;
                        self.segment(on(a), on(a + step), w, color, opacity);
                    }
                }
                5 => self.fill(&n, (ox, oy), scale, color, opacity),
                _ => {}
            }
        }
        self.set_clip(saved);
    }

    /// Spec 03 §1.1, kind `5`: a filled outline, rasterised here into
    /// coverage and drawn from the glyph atlas like a glyph.
    ///
    /// The mask is cut to the clip the canvas just set, so a fill is never
    /// larger than what can be seen of it, and into [`FILL_TILE`] tiles so
    /// any of it fits a sheet. Every point is placed to the quarter device
    /// pixel relative to the mask's own corner: an outline repeated along a
    /// line hashes the same at the same phase, and is rasterised once.
    fn fill(&mut self, n: &[f32], (ox, oy): (f32, f32), scale: f32, color: [f32; 4], opacity: f32) {
        let Some(cmds) = fill_commands(n, |x, y| (ox + x * scale, oy + y * scale)) else {
            return;
        };
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for c in &cmds {
            for p in command_points(c) {
                b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
            }
        }
        let clip = self.list.clips.get(self.clip as usize).copied().unwrap_or([0; 4]);
        let x0 = b[0].floor().max(clip[0] as f32);
        let y0 = b[1].floor().max(clip[1] as f32);
        let x1 = b[2].ceil().min(clip[0].saturating_add(clip[2]) as f32);
        let y1 = b[3].ceil().min(clip[1].saturating_add(clip[3]) as f32);
        if !(x1 > x0 && y1 > y0) {
            return;
        }
        let quarter = |v: f32| (v * 4.0).round() / 4.0;
        let local: Vec<zeno::Command> = cmds.iter().map(|c| map_command(c, |p| zeno::Point::new(quarter(p.x - x0), quarter(p.y - y0)))).collect();
        let shape = hash_commands(&local);
        let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
        for ty in 0..h.div_ceil(FILL_TILE) {
            for tx in 0..w.div_ceil(FILL_TILE) {
                let (left, top) = (tx.saturating_mul(FILL_TILE), ty.saturating_mul(FILL_TILE));
                let (tw, th) = (w.saturating_sub(left).min(FILL_TILE), h.saturating_sub(top).min(FILL_TILE));
                let key = fnv(shape, &[left, top, tw, th]);
                let region = self.scene.atlas.get_shape(key, || {
                    let (data, _) = zeno::Mask::new(local.as_slice()).size(tw, th).offset(zeno::Vector::new(-(left as f32), -(top as f32))).render();
                    Some((tw, th, data))
                });
                let Some(region) = region else { continue };
                let size = self.scene.atlas.size() as f32;
                let (rx, ry, rw, rh) = (region.x as f32, region.y as f32, region.w as f32, region.h as f32);
                self.push(Quad {
                    rect: [x0 + left as f32, y0 + top as f32, rw, rh],
                    params: [0.0, 0.0, TEXTURED as f32, opacity],
                    fill: color,
                    uv: [rx / size, ry / size, (rx + rw) / size, (ry + rh) / size],
                    ..Quad::default()
                });
            }
        }
    }

    /// A capsule from `a` to `b`: a quad `width` tall, rotated about its
    /// centre, with a radius of half the width so the ends are round — which
    /// also covers the joins of a polyline.
    fn segment(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: [f32; 4], opacity: f32) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt();
        let w = width.max(1.0);
        let (mx, my) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let angle = if len < 1e-3 { 0.0 } else { dy.atan2(dx) };
        self.push(Quad {
            rect: [mx - (len + w) / 2.0, my - w / 2.0, len + w, w],
            params: [w / 2.0, 0.0, 0.0, opacity],
            fill: color,
            stroke: [0.0; 4],
            uv: [0.0; 4],
            extra: [angle, 0.0, 0.0, 0.0],
            spin: [0.0; 4],
            ..Quad::default()
        });
    }

    /// A named icon, stroked from the table in [`crate::icons`]. It takes the
    /// inherited `fg` like text does, and the largest square its content box
    /// holds, centred -- so an icon beside a label is the label's colour and
    /// close to its size without either being said twice.
    fn icon(&mut self, node: &Node, rect: Rect, style: &Style, fg: [f32; 4], opacity: f32) {
        let Some(atom) = self.scene.session.atoms().name else {
            return;
        };
        let Some(Value::Str(name)) = node.prop(atom) else {
            return;
        };
        let Some(paths) = crate::icons::icon(name) else {
            return;
        };
        let w = rect.w - style.border.l - style.border.r - style.padding.l - style.padding.r;
        let h = rect.h - style.border.t - style.border.b - style.padding.t - style.padding.b;
        let side = w.min(h);
        if side <= 0.0 {
            return;
        }
        let scale = self.scene.scale;
        let k = side / crate::icons::GRID;
        let ox = (rect.x + style.border.l + style.padding.l + (w - side) / 2.0) * scale;
        let oy = (rect.y + style.border.t + style.padding.t + (h - side) / 2.0) * scale;
        let stroke = (crate::icons::STROKE * k * scale).max(1.0);
        let at = |p: &(f32, f32)| (ox + p.0 * k * scale, oy + p.1 * k * scale);
        for path in paths {
            // A run of one point is a dot: a capsule of no length is a circle.
            if let [only] = path {
                let p = at(only);
                self.segment(p, p, stroke, fg, opacity);
                continue;
            }
            for pair in path.windows(2) {
                if let [a, b] = pair {
                    self.segment(at(a), at(b), stroke, fg, opacity);
                }
            }
        }
    }

    /// A path colour: resolved on the wire (`Color`), a role id, or — for a
    /// hand-written tree — a role name or `#RRGGBB[AA]`.
    fn path_color(&self, v: &Value) -> Option<[f32; 4]> {
        match v {
            Value::Color(c) => self.color(*c, None),
            Value::Int(id) => u16::try_from(*id).ok().and_then(|id| self.scene.theme.color_by_id(id)).map(linear),
            Value::Str(s) => {
                if let Some(hex) = s.strip_prefix('#') {
                    let n = u32::from_str_radix(hex, 16).ok()?;
                    return Some(linear(if hex.len() == 6 { (n << 8) | 0xFF } else { n }));
                }
                Role::from_name(s).map(|r| linear(self.scene.theme.color(r)))
            }
            _ => None,
        }
    }
}

/// 10 §1: the most commands one canvas fill (03 §1.1) may carry. Past it
/// the path is skipped, like any other bad path.
pub const MAX_FILL_COMMANDS: usize = 4096;

/// 03 §1.1: a fill is packed in tiles of at most this many device px a side.
pub const FILL_TILE: u32 = 256;

/// A fill's flat numbers as commands, each point mapped by `at`. `None` —
/// the path is skipped — for a command this client does not know, one
/// short of its numbers, more than [`MAX_FILL_COMMANDS`], a number that is
/// not finite, or nothing to fill.
fn fill_commands(n: &[f32], at: impl Fn(f32, f32) -> (f32, f32)) -> Option<Vec<zeno::Command>> {
    use zeno::Command as C;
    let pt = |i: usize| -> Option<zeno::Point> {
        let (x, y) = (*n.get(i)?, *n.get(i.checked_add(1)?)?);
        let (x, y) = at(x, y);
        (x.is_finite() && y.is_finite()).then(|| zeno::Point::new(x, y))
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < n.len() {
        if out.len() >= MAX_FILL_COMMANDS {
            return None;
        }
        let cmd = n.get(i).copied()?;
        let arg = |k: usize| i.checked_add(k);
        let (c, used) = match cmd as i64 {
            _ if cmd.fract() != 0.0 => return None,
            0 => (C::MoveTo(pt(arg(1)?)?), 2),
            1 => (C::LineTo(pt(arg(1)?)?), 2),
            2 => (C::QuadTo(pt(arg(1)?)?, pt(arg(3)?)?), 4),
            3 => (C::CurveTo(pt(arg(1)?)?, pt(arg(3)?)?, pt(arg(5)?)?), 6),
            4 => (C::Close, 0),
            _ => return None,
        };
        // A first command that is not a move begins at the content box's
        // origin, as 03 §1.1 says.
        if out.is_empty() && !matches!(c, C::MoveTo(_)) {
            let (x, y) = at(0.0, 0.0);
            out.push(C::MoveTo(zeno::Point::new(x, y)));
        }
        out.push(c);
        i = i.saturating_add(1).saturating_add(used);
    }
    out.iter().any(|c| !matches!(c, C::MoveTo(_) | C::Close)).then_some(out)
}

fn command_points(c: &zeno::Command) -> impl Iterator<Item = zeno::Point> {
    use zeno::Command as C;
    let pts: [Option<zeno::Point>; 3] = match *c {
        C::MoveTo(p) | C::LineTo(p) => [Some(p), None, None],
        C::QuadTo(a, p) => [Some(a), Some(p), None],
        C::CurveTo(a, b, p) => [Some(a), Some(b), Some(p)],
        C::Close => [None, None, None],
    };
    pts.into_iter().flatten()
}

fn map_command(c: &zeno::Command, f: impl Fn(zeno::Point) -> zeno::Point) -> zeno::Command {
    use zeno::Command as C;
    match *c {
        C::MoveTo(p) => C::MoveTo(f(p)),
        C::LineTo(p) => C::LineTo(f(p)),
        C::QuadTo(a, p) => C::QuadTo(f(a), f(p)),
        C::CurveTo(a, b, p) => C::CurveTo(f(a), f(b), f(p)),
        C::Close => C::Close,
    }
}

/// The outline as it lands on the mask, to the quarter pixel it was placed
/// at: what a tile's coverage is a function of.
fn hash_commands(cmds: &[zeno::Command]) -> u64 {
    let mut words: Vec<u32> = Vec::with_capacity(cmds.len().saturating_mul(7));
    for c in cmds {
        words.push(match c {
            zeno::Command::MoveTo(_) => 0,
            zeno::Command::LineTo(_) => 1,
            zeno::Command::QuadTo(..) => 2,
            zeno::Command::CurveTo(..) => 3,
            zeno::Command::Close => 4,
        });
        words.extend(command_points(c).flat_map(|p| [(p.x * 4.0) as i32 as u32, (p.y * 4.0) as i32 as u32]));
    }
    fnv(0xcbf2_9ce4_8422_2325, &words)
}

/// FNV-1a over words, continuing from `seed`.
fn fnv(seed: u64, words: &[u32]) -> u64 {
    words.iter().flat_map(|w| w.to_le_bytes()).fold(seed, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

fn num(v: &Value) -> Option<f32> {
    match v {
        Value::Int(n) => Some(*n as f32),
        Value::Float(f) => Some(*f as f32),
        _ => None,
    }
}

/// The `spans` prop, parsed into `(start byte, end byte, colour)`.
///
/// The server promises the triples are sorted by start and do not overlap;
/// [`span_at`] walks them on that promise. A ragged tail or a triple of the
/// wrong shape is dropped rather than rejected, because a malformed prop
/// should cost the highlighting, not the text.
/// The colour of each triple is resolved by `colour`, which is the same
/// reader a `canvas` path uses — a `Color`, a role id, a role name, or a
/// `#rrggbb`. A server writing Soli has only the name, so requiring the
/// wire's `Color` here made the prop unreachable from the language that
/// produces it.
fn spans_of<F>(list: &[Value], mut colour: F) -> Vec<(usize, usize, [f32; 4])>
where
    F: FnMut(&Value) -> Option<[f32; 4]>,
{
    list.chunks_exact(3)
        .filter_map(|c| match (c.first(), c.get(1), c.get(2)) {
            (Some(Value::Int(start)), Some(Value::Int(len)), Some(v)) if *start >= 0 && *len >= 0 => {
                let start = *start as usize;
                Some((start, start.saturating_add(*len as usize), colour(v)?))
            }
            _ => None,
        })
        .collect()
}

/// The colour of the span covering byte `at`, or `None` where no span does.
///
/// `cursor` is carried between calls and only moves forward, so walking a
/// run of glyphs in text order costs one pass over the spans rather than a
/// search per glyph.
fn span_at(spans: &[(usize, usize, [f32; 4])], cursor: &mut usize, at: usize) -> Option<[f32; 4]> {
    while spans.get(*cursor).is_some_and(|s| s.1 <= at) {
        *cursor = cursor.saturating_add(1);
    }
    spans.get(*cursor).filter(|s| at >= s.0 && at < s.1).map(|s| s.2)
}

/// A colour reference against the session's literal table and the theme,
/// linear RGBA; `None` for "none" or an unknown id.
pub fn resolve_color(session: &Session, theme: &Resolved, c: ColorRef) -> Option<[f32; 4]> {
    if c.is_none() || c.is_gradient() {
        return None;
    }
    let rgba = if c.is_literal() { session.color(u32::from(c.index()))? } else { theme.color_by_id(c.index())? };
    Some(linear(rgba))
}

/// The colours a record paints with, for a transition's endpoints.
pub fn colors_of(session: &Session, theme: &Resolved, record: &eui_proto::StyleRecord) -> Colors {
    Colors {
        bg: resolve_color(session, theme, record.bg),
        fg: resolve_color(session, theme, record.fg),
        border: resolve_color(session, theme, record.border_color),
        opacity: f32::from(record.opacity) / 255.0,
        blur: f32::from(record.blur),
    }
}

/// Width of the strip a scrollbar occupies, logical px.
pub const SCROLLBAR_WIDTH: f32 = 8.0;

/// The thumb of `ix`'s vertical scrollbar in window coordinates, or `None`
/// when the content fits. Shared with the driver, which drags it.
pub fn scrollbar_thumb(session: &Session, layout: &Layout, ix: NodeIx, rect: Rect) -> Option<Rect> {
    let offset = session.node(ix)?.scroll.1 as f32;
    scrollbar_thumb_at(session, layout, ix, rect, offset)
}

/// The thumb as it would sit at `offset` rather than at the node's own.
fn scrollbar_thumb_at(_session: &Session, layout: &Layout, ix: NodeIx, rect: Rect, offset: f32) -> Option<Rect> {
    let content = layout.content_size(ix)?;
    if content.h <= rect.h + 0.5 || rect.h <= 0.0 {
        return None;
    }
    let max = (content.h - rect.h).max(1.0);
    let track = rect.h - 4.0;
    let len = (track * rect.h / content.h).max(24.0).min(track);
    let y = rect.y + 2.0 + (track - len) * (offset.clamp(0.0, max) / max);
    Some(Rect::new(rect.x + rect.w - SCROLLBAR_WIDTH + 1.0, y, SCROLLBAR_WIDTH - 2.0, len))
}

#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "params[2] is a small flag bitfield carried as a float")]
fn flags_of(q: &Quad) -> u32 {
    q.params[2] as u32
}

/// Paint an `ANIMATED` quad where its transition stands at this paint, and
/// take the transition off it.
fn bake(q: &mut Quad) {
    let flags = flags_of(q);
    let k = GpuAnim::k(q.spin[2], q.spin[3], flags & DECELERATE != 0);
    // A gradient eases only its opacity, and its `from` is its stops.
    if flags & GRADIENT == 0 {
        let fill_from = unpack4([q.from[0], q.from[1], q.from[2], q.from[3]]);
        let stroke_from = unpack4([q.from[4], q.from[5], q.from[6], q.from[7]]);
        q.fill = lerp4(fill_from, q.fill, k);
        q.stroke = lerp4(stroke_from, q.stroke, k);
        q.from = [0; 8];
    }
    q.params[3] = q.extra[3] + (q.params[3] - q.extra[3]) * k;
    q.params[2] = (flags & !(ANIMATED | DECELERATE)) as f32;
    q.extra[3] = 0.0;
    q.spin[2] = 0.0;
    q.spin[3] = 0.0;
}

/// Loosen a node's own clip by however far a glide still has to carry it.
///
/// 04 §7: the layout puts a gliding scroller's content where the glide
/// *lands* and the vertex stage slides it there, so a node that clips its
/// own contents intersects at the landing position while its quads are
/// drawn in flight. For one near the edge of the scroller that
/// intersection is empty — the scissor collapses, `render` skips the whole
/// run, and the node blinks out for the length of the glide. A chart shows
/// it worst because it fills its card edge to edge, so there is no slack
/// of its own to hide the mismatch.
///
/// The same distance already loosens the cull (`visible`); this is the
/// other half of it. Widening both ways covers where the node is now and
/// where it is going, and the parent clip still bounds the result, so
/// nothing escapes the scroller.
fn loosen(dev: [f32; 4], slack: (f32, f32)) -> [f32; 4] {
    let (sx, sy) = slack;
    [dev[0] - sx, dev[1] - sy, dev[2] + 2.0 * sx, dev[3] + 2.0 * sy]
}

fn intersect(a: [u32; 4], b: [f32; 4]) -> [u32; 4] {
    let bx0 = b[0].max(0.0) as u32;
    let by0 = b[1].max(0.0) as u32;
    let bx1 = (b[0] + b[2]).max(0.0) as u32;
    let by1 = (b[1] + b[3]).max(0.0) as u32;
    let x0 = a[0].max(bx0);
    let y0 = a[1].max(by0);
    let x1 = (a[0].saturating_add(a[2])).min(bx1);
    let y1 = (a[1].saturating_add(a[3])).min(by1);
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

/// `0xRRGGBBAA` sRGB to linear RGBA floats.
pub fn linear(rgba: u32) -> [f32; 4] {
    let l = eui_theme::Linear::from_rgba(rgba);
    [l.r as f32, l.g as f32, l.b as f32, (rgba & 0xFF) as f32 / 255.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for the painter's colour reader. Distinguishes the forms a
    /// server may write — the wire's own `Color`, and the role *name*, which
    /// is all a Soli server has to hand.
    fn colour(v: &Value) -> Option<[f32; 4]> {
        match v {
            Value::Color(c) => Some([f32::from(c.index()), 0.0, 0.0, 1.0]),
            Value::Str(s) if s == "accent.base" => Some([9.0, 0.0, 0.0, 1.0]),
            _ => None,
        }
    }

    fn span(start: i64, len: i64, role: u16) -> [Value; 3] {
        [Value::Int(start), Value::Int(len), Value::Color(ColorRef::role(role))]
    }

    fn tone(role: u16) -> [f32; 4] {
        [f32::from(role), 0.0, 0.0, 1.0]
    }

    #[test]
    fn spans_parse_into_byte_ranges() {
        let list: Vec<Value> = [span(0, 5, 1), span(10, 5, 2)].concat();
        assert_eq!(spans_of(&list, colour), [(0, 5, tone(1)), (10, 15, tone(2))]);
    }

    #[test]
    fn a_colour_may_be_named_rather_than_encoded() {
        // The reason the prop was unreachable from Soli: a server writing the
        // language has the role's name, not the wire's `Color`.
        let list = vec![Value::Int(0), Value::Int(4), Value::Str("accent.base".into())];
        assert_eq!(spans_of(&list, colour), [(0, 4, tone(9))]);
    }

    #[test]
    fn a_malformed_prop_costs_the_highlighting_not_the_text() {
        // A ragged tail, an unreadable colour and a negative offset each drop
        // their own triple; the well-formed ones still stand.
        let mut list: Vec<Value> = span(0, 5, 1).into();
        list.extend(span(-4, 5, 2));
        list.extend([Value::Int(20), Value::Int(5), Value::Str("no such role".into())]);
        list.extend(span(30, 5, 4));
        list.push(Value::Int(40)); // ragged tail
        assert_eq!(spans_of(&list, colour), [(0, 5, tone(1)), (30, 35, tone(4))]);
    }

    #[test]
    fn the_cursor_pairs_glyphs_with_spans_in_one_pass() {
        let spans = spans_of(&[span(0, 5, 1), span(10, 5, 2), span(20, 5, 3)].concat(), colour);
        let mut cursor = 0;
        let got: Vec<_> = [0, 3, 7, 12, 22].iter().map(|at| span_at(&spans, &mut cursor, *at)).collect();
        assert_eq!(
            got,
            [
                Some(tone(1)), // inside the first span
                Some(tone(1)), // still inside it
                None,          // in the gap between spans
                Some(tone(2)), // the cursor advanced past the first
                Some(tone(3)),
            ]
        );
        // Every span was passed exactly once: the walk is O(glyphs + spans).
        assert_eq!(cursor, 2);
    }

    #[test]
    fn no_spans_leaves_every_glyph_to_the_node_colour() {
        let mut cursor = 0;
        assert_eq!(span_at(&[], &mut cursor, 7), None);
        assert_eq!(cursor, 0);
    }

    /// The painter's per-node question about transitions is a binary search
    /// over an index, and it answers exactly what the scan it replaced did:
    /// the first entry for the node in the scene's order, or none.
    #[test]
    fn a_node_finds_its_transition_by_index_as_the_scan_did() {
        let n = NodeIx::from_raw;
        let pairs = [(n(9), 'a'), (n(3), 'b'), (n(9), 'c'), (n(1), 'd'), (n(3), 'e')];
        let index = by_node(&pairs);
        for raw in 0..12 {
            let scan = pairs.iter().find(|(k, _)| *k == n(raw)).map(|(_, v)| *v);
            assert_eq!(lookup(&index, &pairs, n(raw)), scan, "node {raw}");
        }
        let none: [(NodeIx, char); 0] = [];
        assert!(by_node(&none).capacity() == 0, "no transitions, no allocation");
        assert_eq!(lookup(&by_node(&none), &none, n(1)), None);
    }
}
