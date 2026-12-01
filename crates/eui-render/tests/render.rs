//! The renderer, judged by its pixels. Headless: an adapter is requested
//! without a surface, so this runs on a machine with no display. Without any
//! adapter at all the GPU tests print a notice and pass vacuously; the paint
//! tests never need one.
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::arithmetic_side_effects)]

use eui_layout::{Env, Layout, Size};
use eui_proto::*;
use eui_render::*;
use eui_text::TextEngine;
use eui_theme::{Resolved, Role, Theme, Viewer};
use eui_tree::Session;

// ---------------------------------------------------------------- fixture

struct Fx {
    session: Session,
    layout: Layout,
    theme: Resolved,
    text: TextEngine,
    atlas: Atlas,
    images: ImageAtlas,
}

fn fixture(styles: Vec<StyleRecord>, nodes: Vec<FlatNode>, props: Vec<(u32, Value)>, atoms: &[&str], w: f32, h: f32) -> Fx {
    let mut ops: Vec<Op> = atoms.iter().enumerate().map(|(i, a)| Op::DefAtom { id: i as u32 + 1, value: (*a).to_owned() }).collect();
    ops.extend(styles.into_iter().enumerate().map(|(i, r)| Op::DefStyle { id: i as u32 + 1, record: r }));
    ops.push(Op::Mount(Subtree { nodes, props, handlers: Vec::new() }));
    let mut session = Session::new();
    session.apply(Batch { seq: 1, ops }).unwrap();
    let theme = Theme::default().resolve(Viewer::default());
    let mut text = TextEngine::new();
    let mut layout = Layout::new();
    layout.compute(&mut Env { session: &session, theme: &theme, text: &mut text }, Size::new(w, h));
    Fx { session, layout, theme, text, atlas: Atlas::new(), images: ImageAtlas::new() }
}

fn node(kind: NodeKind, id: u32, style: u32, children: u32) -> FlatNode {
    FlatNode { kind, id, style, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: children }
}

fn text(id: u32, style: u32, s: &str) -> FlatNode {
    FlatNode { kind: NodeKind::Text, id, style, key: 0, text: Some(TextRef::Inline(s.to_owned())), props: (0, 0), handlers: (0, 0), child_count: 0 }
}

fn draw(fx: &mut Fx, w: u32, h: u32, scale: f32) -> DrawList {
    draw_bars(fx, w, h, scale, &[])
}

/// The same frame, painted by a session that was never granted `scene`.
fn draw_ungranted(fx: &mut Fx, w: u32, h: u32) -> DrawList {
    paint(&mut Scene {
        session: &fx.session,
        layout: &fx.layout,
        theme: &fx.theme,
        text: &mut fx.text,
        atlas: &mut fx.atlas,
        images: &fx.images,
        scale: 1.0,
        size: (w, h),
        focus: None,
        anims: &[],
        movers: &[],
        glides: &[],
        cache: &mut PaintCache::new(),
        editing: None,
        highlights: &[],
        now: 0.0,
        scenes_allowed: false,
        scores: &[],
        scrollbar_hot: None,
        scrollbars: &[],
    })
}

/// The same, with the scrollers whose bars are up — the client's decision,
/// which a test has to make for itself.
fn draw_bars(fx: &mut Fx, w: u32, h: u32, scale: f32, bars: &[(eui_tree::NodeIx, f32)]) -> DrawList {
    paint(&mut Scene {
        session: &fx.session,
        layout: &fx.layout,
        theme: &fx.theme,
        text: &mut fx.text,
        atlas: &mut fx.atlas,
        images: &fx.images,
        scale,
        size: (w, h),
        focus: None,
        anims: &[],
        movers: &[],
        glides: &[],
        cache: &mut PaintCache::new(),
        editing: None,
        highlights: &[],
        now: 0.0,
        scenes_allowed: true,
        scores: &[],
        scrollbar_hot: None,
        scrollbars: bars,
    })
}

/// One device for every pixel test in this file, taken in turn.
///
/// A `Renderer` is a GPU device, and twenty of them at once -- one per
/// test, on the threads the harness runs them from -- is a great deal to
/// ask of a software adapter: the Windows runner answered by taking the
/// test process down with an access violation, about one run in four.
/// Production has one device per process, so the tests may too, and the
/// lock makes them queue for it rather than race.
fn gpu() -> Option<std::sync::MutexGuard<'static, Renderer>> {
    static SHARED: std::sync::OnceLock<Option<std::sync::Mutex<Renderer>>> = std::sync::OnceLock::new();
    let shared = SHARED.get_or_init(|| match Renderer::new_headless() {
        Ok(r) => Some(std::sync::Mutex::new(r)),
        Err(e) => {
            eprintln!("no GPU adapter ({e}); skipping the pixel tests");
            None
        }
    });
    // A test that fails while holding it poisons the lock; the next one
    // still wants the device, and a fresh session's textures are its own.
    shared.as_ref().map(|m| m.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

fn pixel(px: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [px[i], px[i + 1], px[i + 2], px[i + 3]]
}

fn rgba_of(c: u32) -> [u8; 4] {
    [(c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8, c as u8]
}

fn close(a: [u8; 4], b: [u8; 4], tol: u8) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| x.abs_diff(*y) <= tol)
}

// ------------------------------------------------------------- paint only

#[test]
fn paint_emits_one_quad_per_filled_box_and_one_per_glyph() {
    let bg = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), height: Dim::Px(10), ..Default::default() };
    let col = StyleRecord { display: Display::Column, ..Default::default() };
    let mut fx = fixture(vec![col, bg], vec![node(NodeKind::Box, 1, 1, 2), node(NodeKind::Box, 2, 2, 0), text(3, 0, "Hi")], vec![], &[], 200.0, 100.0);
    let list = draw(&mut fx, 200, 100, 1.0);
    // Root has no background: nothing. Box 2: one quad. "Hi": two glyphs.
    // (An empty auto-height box is 0 px tall and correctly draws nothing.)
    assert_eq!(list.quads.len(), 3, "{list:#?}");
    assert_eq!(list.quads[0].params[2] as u32, 0);
    assert_eq!(list.quads[1].params[2] as u32, TEXTURED);
    assert_eq!(list.quads[2].params[2] as u32, TEXTURED);
    assert_eq!(list.runs, vec![Run { clip: 0, chain: 0, first: 0, count: 3, scene: 0 }]);
    assert_eq!(list.clips, vec![[0, 0, 200, 100]]);
    assert_eq!(list.clear, linear(fx.theme.color(Role::SurfaceBase)));
    assert_eq!(fx.atlas.len(), 2);
}

#[test]
fn scroll_containers_open_a_scissor_run_and_cull_what_is_outside() {
    let col = StyleRecord { display: Display::Column, ..Default::default() };
    let sc = StyleRecord { display: Display::Column, height: Dim::Px(50), ..Default::default() };
    let bg = StyleRecord { bg: ColorRef::role(Role::DangerBase.id()), height: Dim::Px(20), ..Default::default() };
    let mut nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Scroll, 2, 2, 10)];
    for i in 0..10 {
        nodes.push(node(NodeKind::Box, 10 + i, 3, 0));
    }
    let mut fx = fixture(vec![col, sc, bg], nodes, vec![], &[], 200.0, 400.0);
    let list = draw(&mut fx, 200, 400, 1.0);
    assert_eq!(list.clips.len(), 2);
    assert_eq!(list.clips[1], [0, 0, 200, 50]);
    // Only the rows overlapping the 50 px viewport survive: rows at y 0, 20,
    // 40. No thumb: a bar reports a movement, and nothing here has moved.
    assert_eq!(list.quads.len(), 3, "{list:#?}");

    // Told the scroller's bar is up, it wears one — painted last, outside
    // the scissor run.
    let scroller = eui_tree::NodeIx::from_raw(1);
    let list = draw_bars(&mut fx, 200, 400, 1.0, &[(scroller, 1.0)]);
    assert_eq!(list.quads.len(), 4, "{list:#?}");
    let thumb = list.quads.last().unwrap();
    assert_eq!(thumb.rect[2], SCROLLBAR_WIDTH - 2.0);
    assert_eq!(thumb.rect[3], 24.0, "200 px of content in 50 px: the 24 px minimum");
    assert!(list.runs.iter().take(list.runs.len() - 1).all(|r| r.clip == 1));
}

#[test]
fn virtual_rows_paint_their_box_but_shape_no_text() {
    let col = StyleRecord { display: Display::Column, ..Default::default() };
    let ls = StyleRecord { display: Display::Column, height: Dim::Px(100), ..Default::default() };
    let mut nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::List, 2, 2, 500)];
    for i in 0..500 {
        nodes.push(text(10 + i, 0, "row of text"));
    }
    let props = vec![(1, Value::Int(20))];
    nodes[1].props = (0, 1);
    let mut fx = fixture(vec![col, ls], nodes, props, &["item_height"], 200.0, 400.0);
    let before = fx.text.stats().misses;
    let list = draw(&mut fx, 200, 400, 1.0);
    let shaped = fx.text.stats().misses - before;
    assert!(shaped <= 20, "painted {shaped} distinct runs for 500 rows");
    // ~5 visible rows × 11 glyphs, minus the space.
    assert!(list.quads.len() < 80, "{} quads", list.quads.len());
}

#[test]
fn a_two_x_display_snaps_to_device_pixels() {
    let col = StyleRecord { display: Display::Column, ..Default::default() };
    let bg = StyleRecord { bg: ColorRef::role(1), width: Dim::Px(33), height: Dim::Px(11), margin: [1, 0, 0, 1], ..Default::default() }; // 2 px margin
    let mut fx = fixture(vec![StyleRecord { align_items: AlignItems::Start, ..col }, bg], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 100.0, 100.0);
    let list = draw(&mut fx, 200, 200, 2.0);
    assert_eq!(list.quads[0].rect, [4.0, 4.0, 66.0, 22.0]);
    assert!(list.quads[0].rect.iter().all(|v| v.fract() == 0.0));
}

// --------------------------------------------------------------- pixels

#[test]
fn clear_colour_is_the_surface_role() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let col = StyleRecord { display: Display::Column, ..Default::default() };
    let mut fx = fixture(vec![col], vec![node(NodeKind::Box, 1, 1, 0)], vec![], &[], 64.0, 64.0);
    let list = draw(&mut fx, 64, 64, 1.0);
    let target = r.offscreen(64, 64);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    assert_eq!(px.len(), 64 * 64 * 4);
    let want = rgba_of(fx.theme.color(Role::SurfaceBase));
    assert!(close(pixel(&px, 64, 0, 0), want, 1), "{:?} vs {:?}", pixel(&px, 64, 0, 0), want);
    assert!(close(pixel(&px, 64, 63, 63), want, 1));
}

#[test]
fn a_filled_box_lands_where_layout_put_it_with_its_role_colour() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [3; 4], ..Default::default() }; // 8 px
    let bg = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(40), height: Dim::Px(20), ..Default::default() };
    let mut fx = fixture(vec![col, bg], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 100.0, 100.0);
    let list = draw(&mut fx, 100, 100, 1.0);
    let target = r.offscreen(100, 100);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    // Inside the box: accent. Just outside every edge: surface.
    assert!(close(pixel(&px, 100, 28, 18), accent, 2), "centre {:?}", pixel(&px, 100, 28, 18));
    assert!(close(pixel(&px, 100, 9, 9), accent, 2), "top-left inside");
    assert!(close(pixel(&px, 100, 47, 27), accent, 2), "bottom-right inside");
    assert!(close(pixel(&px, 100, 7, 18), surface, 2), "left of box");
    assert!(close(pixel(&px, 100, 48, 18), surface, 2), "right of box");
    assert!(close(pixel(&px, 100, 28, 7), surface, 2), "above box");
    assert!(close(pixel(&px, 100, 28, 28), surface, 2), "below box");
}

#[test]
fn rounded_corners_and_borders_render() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    // radius index 3 = lg = 12 px; border 2 px in the strong border role.
    let bg = StyleRecord {
        bg: ColorRef::role(Role::AccentBase.id()),
        border_color: ColorRef::role(Role::BorderStrong.id()),
        border_width: [2; 4],
        radius: 3,
        width: Dim::Px(60),
        height: Dim::Px(60),
        ..Default::default()
    };
    let mut fx = fixture(vec![col, bg], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 80.0, 80.0);
    let list = draw(&mut fx, 80, 80, 1.0);
    let target = r.offscreen(80, 80);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    let stroke = rgba_of(fx.theme.color(Role::BorderStrong));
    assert!(close(pixel(&px, 80, 30, 30), accent, 2), "centre is fill");
    assert!(close(pixel(&px, 80, 0, 0), surface, 2), "the corner is cut away");
    assert!(close(pixel(&px, 80, 30, 0), stroke, 8), "top edge is border: {:?}", pixel(&px, 80, 30, 0));
    assert!(close(pixel(&px, 80, 0, 30), stroke, 8), "left edge is border");
}

#[test]
fn text_puts_ink_inside_its_rect_and_nowhere_else() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [4; 4], ..Default::default() }; // 12 px
    let big = StyleRecord { font_size: 7, ..Default::default() }; // 38 px
    let mut fx = fixture(vec![col, big], vec![node(NodeKind::Box, 1, 1, 1), text(2, 2, "HHH")], vec![], &[], 200.0, 100.0);
    let list = draw(&mut fx, 200, 100, 1.0);
    assert!(list.quads.iter().all(|q| q.params[2] as u32 == TEXTURED), "only glyph quads");
    let target = r.offscreen(200, 100);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    let rect = fx.layout.rect(fx.session.lookup(2).unwrap()).unwrap();
    let mut ink_inside = 0;
    let mut ink_outside = 0;
    for y in 0..100u32 {
        for x in 0..200u32 {
            let p = pixel(&px, 200, x, y);
            let is_ink = !close(p, surface, 24);
            let inside = x as f32 >= rect.x && (x as f32) < rect.x + rect.w && y as f32 >= rect.y && (y as f32) < rect.y + rect.h;
            if is_ink && inside {
                ink_inside += 1;
            } else if is_ink {
                ink_outside += 1;
            }
        }
    }
    assert!(ink_inside > 100, "three 38 px H's leave ink: {ink_inside}");
    assert_eq!(ink_outside, 0);
    // The ink is dark: text.default on a light surface.
    let text_col = rgba_of(fx.theme.color(Role::TextDefault));
    let darkest = (0..100u32).flat_map(|y| (0..200u32).map(move |x| (x, y))).map(|(x, y)| pixel(&px, 200, x, y)).min_by_key(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])).unwrap();
    assert!(close(darkest, text_col, 12), "darkest {darkest:?} vs {text_col:?}");
}

#[test]
fn an_icon_puts_ink_in_its_own_colour_inside_its_own_rect() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [4; 4], ..Default::default() };
    // `fg` on the icon, not inherited, so the test pins the colour it takes.
    let ic = StyleRecord { width: Dim::Px(40), height: Dim::Px(40), fg: ColorRef::role(Role::DangerBase.id()), ..Default::default() };
    let mut nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Icon, 2, 2, 0)];
    nodes[1].props = (0, 1);
    let mut fx = fixture(vec![col, ic], nodes, vec![(1, Value::Str("close".into()))], &["name"], 100.0, 100.0);
    let list = draw(&mut fx, 100, 100, 1.0);
    assert!(!list.quads.is_empty(), "the icon drew something");
    let target = r.offscreen(100, 100);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    let rect = fx.layout.rect(fx.session.lookup(2).unwrap()).unwrap();
    let (mut inside, mut outside) = (0, 0);
    for y in 0..100u32 {
        for x in 0..100u32 {
            if close(pixel(&px, 100, x, y), surface, 24) {
                continue;
            }
            let in_rect = x as f32 >= rect.x && (x as f32) < rect.x + rect.w && y as f32 >= rect.y && (y as f32) < rect.y + rect.h;
            if in_rect {
                inside += 1;
            } else {
                outside += 1;
            }
        }
    }
    assert!(inside > 60, "a 40 px cross leaves ink: {inside}");
    assert_eq!(outside, 0, "and none of it outside the icon's rect");
    // The stroke is the icon's own `fg`, not the text colour it would have
    // inherited as a glyph.
    let want = rgba_of(fx.theme.color(Role::DangerBase));
    let mut best = [0u8; 4];
    let mut score = u32::MAX;
    for y in 0..100u32 {
        for x in 0..100u32 {
            let p = pixel(&px, 100, x, y);
            let d = p.iter().zip(want.iter()).map(|(a, b)| u32::from(a.abs_diff(*b))).sum::<u32>();
            if d < score {
                score = d;
                best = p;
            }
        }
    }
    assert!(close(best, want, 12), "stroke {best:?} vs danger.base {want:?}");
}

#[test]
fn an_unknown_icon_name_draws_nothing_and_keeps_its_box() {
    let col = StyleRecord { display: Display::Column, ..Default::default() };
    let ic = StyleRecord { width: Dim::Px(40), height: Dim::Px(40), ..Default::default() };
    let mut nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Icon, 2, 2, 0)];
    nodes[1].props = (0, 1);
    let mut fx = fixture(vec![col, ic], nodes, vec![(1, Value::Str("no_such_icon".into()))], &["name"], 100.0, 100.0);
    let list = draw(&mut fx, 100, 100, 1.0);
    assert!(list.quads.is_empty(), "nothing is drawn for a name this client does not know");
    let rect = fx.layout.rect(fx.session.lookup(2).unwrap()).unwrap();
    assert_eq!((rect.w, rect.h), (40.0, 40.0), "and the space it asked for is still there");
}

#[test]
fn scroll_clips_at_the_pixel_level() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let col = StyleRecord { display: Display::Column, ..Default::default() };
    let sc = StyleRecord { display: Display::Column, height: Dim::Px(30), ..Default::default() };
    let bg = StyleRecord { bg: ColorRef::role(Role::DangerBase.id()), height: Dim::Px(100), ..Default::default() };
    let mut fx = fixture(vec![col, sc, bg], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Scroll, 2, 2, 1), node(NodeKind::Box, 3, 3, 0)], vec![], &[], 50.0, 100.0);
    let list = draw(&mut fx, 50, 100, 1.0);
    let target = r.offscreen(50, 100);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let danger = rgba_of(fx.theme.color(Role::DangerBase));
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    assert!(close(pixel(&px, 50, 25, 10), danger, 2), "inside the scroll box");
    assert!(close(pixel(&px, 50, 25, 29), danger, 2), "last row inside");
    assert!(close(pixel(&px, 50, 25, 30), surface, 2), "first row outside is clipped");
    assert!(close(pixel(&px, 50, 25, 90), surface, 2));
}

#[test]
fn stack_paints_in_z_order() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let stack = StyleRecord { display: Display::Stack, ..Default::default() };
    let low = StyleRecord { bg: ColorRef::role(Role::DangerBase.id()), width: Dim::Px(40), height: Dim::Px(40), z: 0, ..Default::default() };
    let high = StyleRecord { bg: ColorRef::role(Role::SuccessBase.id()), width: Dim::Px(40), height: Dim::Px(40), z: 9, ..Default::default() };
    // The high-z child comes first in child order and must still paint on top.
    let mut fx = fixture(vec![stack, low, high], vec![node(NodeKind::Box, 1, 1, 2), node(NodeKind::Box, 2, 3, 0), node(NodeKind::Box, 3, 2, 0)], vec![], &[], 40.0, 40.0);
    let list = draw(&mut fx, 40, 40, 1.0);
    let target = r.offscreen(40, 40);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    assert!(close(pixel(&px, 40, 20, 20), rgba_of(fx.theme.color(Role::SuccessBase)), 2));
}

#[test]
fn an_image_paints_its_pixels() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    const AVATAR: &[u8] = include_bytes!("../../../examples/demo-app/public/images/avatar.png");
    // Decode by hand here to keep eui-render free of the png crate: the
    // avatar's centre 8×8 is white and its corners are transparent, which is
    // all this test needs — so build the RGBA from that knowledge.
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let i = (y * 32 + x) * 4;
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            if (12..20).contains(&x) && (12..20).contains(&y) {
                rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            } else if dx * dx + dy * dy <= 15.5 * 15.5 {
                rgba[i..i + 4].copy_from_slice(&[0x22, 0x29, 0xa8, 255]);
            }
        }
    }
    let _ = AVATAR.len();
    let hash = [7u8; 32];
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [4; 4], ..Default::default() }; // 12 px
    let img = StyleRecord { width: Dim::Px(32), height: Dim::Px(32), ..Default::default() };
    let mut nodes = vec![node(NodeKind::Box, 1, 1, 1)];
    nodes.push(FlatNode { kind: NodeKind::Image, id: 2, style: 2, key: 0, text: None, props: (0, 1), handlers: (0, 0), child_count: 0 });
    let mut fx = fixture(vec![col, img], nodes, vec![(1, Value::Asset(hash))], &["src"], 100.0, 100.0);
    fx.images.insert(hash, 32, 32, &rgba);
    let list = draw(&mut fx, 100, 100, 1.0);
    assert_eq!(list.quads.iter().filter(|q| q.params[2] as u32 == TEXTURED_RGBA).count(), 1);
    let target = r.offscreen(100, 100);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    // Centre of the image (12+16, 12+16): white. Corner (12, 12): the surface shows through.
    assert!(close(pixel(&px, 100, 28, 28), [255, 255, 255, 255], 2), "{:?}", pixel(&px, 100, 28, 28));
    assert!(close(pixel(&px, 100, 12, 12), surface, 2), "{:?}", pixel(&px, 100, 12, 12));
    // A point on the disc: ultramarine.
    assert!(close(pixel(&px, 100, 16, 28), [0x22, 0x29, 0xa8, 255], 3), "{:?}", pixel(&px, 100, 16, 28));
}

// ------------------------------------------------------------- canvas

fn canvas_fixture(paths: Value, w: f32, h: f32) -> Fx {
    // A 100 × 50 canvas at the top-left of a column (the root itself would
    // take the viewport).
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let cv = StyleRecord { width: Dim::Px(100), height: Dim::Px(50), ..Default::default() };
    let mut nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Canvas, 2, 2, 0)];
    nodes[1].props = (0, 1);
    fixture(vec![col, cv], nodes, vec![(1, paths)], &["paths"], w, h)
}

#[test]
fn canvas_paths_become_capsules_strips_circles_and_arcs() {
    let i = Value::Int;
    let paths = Value::List(vec![
        Value::List(vec![i(0), Value::Str("accent.base".into()), i(2), i(0), i(0), i(30), i(40)]),
        Value::List(vec![i(1), Value::Str("#ff0000".into()), i(10), i(10), i(20), i(5), i(0)]),
        Value::List(vec![i(2), Value::Color(ColorRef::role(Role::InfoSubtle.id())), i(50), i(0), i(50), i(10), i(40)]),
        Value::List(vec![i(3), Value::Str("info.base".into()), i(50), i(25), i(5)]),
        Value::List(vec![i(4), Value::Int(i64::from(Role::SuccessBase.id())), i(4), i(80), i(25), i(15), Value::Float(0.0), Value::Float(std::f64::consts::FRAC_PI_2)]),
        Value::List(vec![i(9), Value::Str("accent.base".into()), i(1)]),
        Value::List(vec![i(0), Value::Str("no.such.role".into()), i(1), i(0), i(0), i(9), i(9)]),
    ]);
    let mut fx = canvas_fixture(paths, 200.0, 100.0);
    let list = draw(&mut fx, 200, 100, 1.0);
    // The canvas clips to its box.
    assert_eq!(list.clips, vec![[0, 0, 200, 100], [0, 0, 100, 50]]);
    let rotated: Vec<&Quad> = list.quads.iter().filter(|q| q.extra[0] != 0.0).collect();
    // The diagonal: one capsule, length 50 plus the width, round caps.
    let seg = rotated.iter().find(|q| (q.rect[2] - 52.0).abs() < 0.01).expect("the segment");
    assert!((seg.extra[0] - 40f32.atan2(30.0)).abs() < 1e-5);
    assert_eq!(seg.params[0], 1.0, "radius is half the width");
    assert_eq!(seg.fill, linear(fx.theme.color(Role::AccentBase)));
    // The rectangle, in literal red.
    assert!(list.quads.iter().any(|q| q.rect == [10.0, 10.0, 20.0, 5.0] && q.fill == linear(0xFF00_00FF)));
    // The area: one strip per device column down to the base; the column
    // at x = 0 sits on the base line and is empty, so ten strips.
    let strips: Vec<&Quad> = list.quads.iter().filter(|q| q.rect[2] == 1.0 && q.fill == linear(fx.theme.color(Role::InfoSubtle))).collect();
    assert_eq!(strips.len(), 10);
    assert_eq!(strips[0].rect, [1.0, 49.0, 1.0, 1.0]);
    assert_eq!(strips[9].rect, [10.0, 40.0, 1.0, 10.0]);
    // The circle: a 10 × 10 quad with a 5 px radius.
    assert!(list.quads.iter().any(|q| q.rect == [45.0, 20.0, 10.0, 10.0] && q.params[0] == 5.0 && q.fill == linear(fx.theme.color(Role::InfoBase))));
    // The quarter arc at 6° pitch: fifteen capsules in success.base.
    let arc = rotated.iter().filter(|q| q.fill == linear(fx.theme.color(Role::SuccessBase))).count();
    assert_eq!(arc, 15);
    // The unknown kind and the unknown colour drew nothing.
    assert_eq!(rotated.len(), 16);
}

#[test]
fn a_canvas_line_lands_on_its_pixels() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let i = Value::Int;
    let paths = Value::List(vec![Value::List(vec![i(0), Value::Str("accent.base".into()), i(6), i(0), i(0), i(40), i(40)])]);
    let mut fx = canvas_fixture(paths, 100.0, 50.0);
    let list = draw(&mut fx, 100, 50, 1.0);
    let target = r.offscreen(100, 50);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let ground = rgba_of(fx.theme.color(Role::SurfaceBase));
    // On the diagonal: the line. Off it: the surface. The strip is one
    // strip: no gap between the two clipped halves of the capsule.
    assert!(close(pixel(&px, 100, 20, 20), accent, 2), "{:?}", pixel(&px, 100, 20, 20));
    assert!(close(pixel(&px, 100, 30, 30), accent, 2));
    assert!(close(pixel(&px, 100, 20, 35), ground, 2), "{:?}", pixel(&px, 100, 20, 35));
    assert!(close(pixel(&px, 100, 60, 10), ground, 2));
}

/// A fill's flat command list: `[5, colour, cmd, args…]`.
fn fill(colour: &str, cmds: &[f64]) -> Value {
    let mut v = vec![Value::Int(5), Value::Str(colour.into())];
    v.extend(cmds.iter().map(|&c| if c.fract() == 0.0 { Value::Int(c as i64) } else { Value::Float(c) }));
    Value::List(v)
}

/// A square from `(x, y)`, `s` a side, wound clockwise on screen — or
/// against it.
fn square(x: f64, y: f64, s: f64, clockwise: bool) -> Vec<f64> {
    let mut v = vec![0.0, x, y];
    let corners = if clockwise { [(x + s, y), (x + s, y + s), (x, y + s)] } else { [(x, y + s), (x + s, y + s), (x + s, y)] };
    for (cx, cy) in corners {
        v.extend([1.0, cx, cy]);
    }
    v.push(4.0);
    v
}

#[test]
fn a_canvas_fill_is_one_textured_quad_per_tile_from_the_glyph_atlas() {
    let paths = Value::List(vec![
        fill("#ff0000", &square(10.0, 10.0, 20.0, true)),
        // The same outline a whole pixel along: the same phase, so the
        // same coverage, rasterised once.
        fill("#ff0000", &square(40.0, 10.0, 20.0, true)),
        // An unknown command skips its own path and nothing after it.
        fill("#ff0000", &[0.0, 0.0, 0.0, 9.0, 1.0, 1.0]),
        // A command short of its numbers, likewise.
        fill("#ff0000", &[0.0, 0.0, 0.0, 3.0, 1.0, 1.0]),
        // Nothing to fill.
        fill("#ff0000", &[0.0, 5.0, 5.0, 4.0]),
        fill("info.base", &square(70.0, 10.0, 10.0, true)),
    ]);
    let mut fx = canvas_fixture(paths, 200.0, 100.0);
    let list = draw(&mut fx, 200, 100, 1.0);
    let textured: Vec<&Quad> = list.quads.iter().filter(|q| q.params[2] == TEXTURED as f32).collect();
    assert_eq!(textured.len(), 3, "{textured:#?}");
    assert_eq!(textured[0].rect, [10.0, 10.0, 20.0, 20.0]);
    assert_eq!(textured[1].rect, [40.0, 10.0, 20.0, 20.0]);
    assert_eq!(textured[0].uv, textured[1].uv, "one region for both copies");
    assert_eq!(textured[0].fill, linear(0xFF00_00FF));
    assert_eq!(textured[2].fill, linear(fx.theme.color(Role::InfoBase)));
    assert_eq!(fx.atlas.len(), 2, "two outlines, two regions");

    // Past MAX_FILL_COMMANDS the path is skipped whole.
    let mut long = vec![0.0, 0.0, 0.0];
    for k in 0..MAX_FILL_COMMANDS {
        long.extend([1.0, (k % 40) as f64, 20.0]);
    }
    let mut fx = canvas_fixture(Value::List(vec![fill("#ff0000", &long)]), 200.0, 100.0);
    assert!(draw(&mut fx, 200, 100, 1.0).quads.iter().all(|q| q.params[2] != TEXTURED as f32));
}

#[test]
fn a_canvas_hairline_keeps_a_device_pixel() {
    // 0.4 px wide at x = 10.6 rounds both edges to 11: without the floor it
    // would be a quad of no width, drawn as nothing.
    let i = Value::Int;
    let paths = Value::List(vec![
        Value::List(vec![i(1), Value::Str("#ff0000".into()), Value::Float(10.6), i(5), Value::Float(0.4), i(20), i(0)]),
        Value::List(vec![i(1), Value::Str("#00ff00".into()), i(5), Value::Float(30.6), i(40), Value::Float(0.3), i(0)]),
    ]);
    let mut fx = canvas_fixture(paths, 200.0, 100.0);
    let list = draw(&mut fx, 200, 100, 1.0);
    assert!(list.quads.iter().any(|q| q.fill == linear(0xFF00_00FF) && q.rect[2] == 1.0 && q.rect[3] == 20.0), "{:#?}", list.quads);
    assert!(list.quads.iter().any(|q| q.fill == linear(0x00FF_00FF) && q.rect[3] == 1.0 && q.rect[2] == 40.0));
}

#[test]
fn a_canvas_fill_is_cut_to_its_clip_and_tiled() {
    // The whole 100 × 50 canvas and a good deal past it, at 3×: 300 × 150
    // device px of coverage after the clip, which is two tiles across.
    let paths = Value::List(vec![fill("#ff0000", &square(-50.0, -50.0, 400.0, true))]);
    let mut fx = canvas_fixture(paths, 400.0, 200.0);
    let list = draw(&mut fx, 1200, 600, 3.0);
    let tiles: Vec<[f32; 4]> = list.quads.iter().filter(|q| q.params[2] == TEXTURED as f32).map(|q| q.rect).collect();
    assert_eq!(tiles, vec![[0.0, 0.0, 256.0, 150.0], [256.0, 0.0, 44.0, 150.0]]);
}

#[test]
fn a_canvas_fill_covers_by_the_non_zero_rule() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    // Left: a square with a square inside it wound the same way — no
    // hole. Right: the inner one wound the other way — a hole.
    let mut same = square(5.0, 5.0, 40.0, true);
    same.extend(square(15.0, 15.0, 20.0, true));
    let mut opposite = square(55.0, 5.0, 40.0, true);
    opposite.extend(square(65.0, 15.0, 20.0, false));
    let paths = Value::List(vec![fill("accent.base", &same), fill("accent.base", &opposite)]);
    let mut fx = canvas_fixture(paths, 100.0, 50.0);
    let list = draw(&mut fx, 100, 50, 1.0);
    let target = r.offscreen(100, 50);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let ground = rgba_of(fx.theme.color(Role::SurfaceBase));
    assert!(close(pixel(&px, 100, 8, 8), accent, 2), "{:?}", pixel(&px, 100, 8, 8));
    assert!(close(pixel(&px, 100, 25, 25), accent, 2), "same winding: no hole {:?}", pixel(&px, 100, 25, 25));
    assert!(close(pixel(&px, 100, 58, 8), accent, 2));
    assert!(close(pixel(&px, 100, 75, 25), ground, 2), "opposite winding: a hole {:?}", pixel(&px, 100, 75, 25));
    assert!(close(pixel(&px, 100, 50, 25), ground, 2), "between the two {:?}", pixel(&px, 100, 50, 25));
}

#[test]
fn a_canvas_cubic_stays_inside_its_hull() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    // A lens: out along a cubic from (10, 25) to (90, 25) bulging up to
    // y ≈ 10, and back along the chord.
    let paths = Value::List(vec![fill("accent.base", &[0.0, 10.0, 25.0, 3.0, 30.0, 5.0, 70.0, 5.0, 90.0, 25.0, 4.0])]);
    let mut fx = canvas_fixture(paths, 100.0, 50.0);
    let list = draw(&mut fx, 100, 50, 1.0);
    let target = r.offscreen(100, 50);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let ground = rgba_of(fx.theme.color(Role::SurfaceBase));
    // The curve's peak is at y = 10 (3/4 of the way to the control points'
    // 5, from 25): inside below it, the surface above it and past the chord.
    assert!(close(pixel(&px, 100, 50, 18), accent, 2), "{:?}", pixel(&px, 100, 50, 18));
    assert!(close(pixel(&px, 100, 50, 6), ground, 2), "{:?}", pixel(&px, 100, 50, 6));
    assert!(close(pixel(&px, 100, 50, 30), ground, 2), "{:?}", pixel(&px, 100, 50, 30));
    assert!(close(pixel(&px, 100, 12, 12), ground, 2), "{:?}", pixel(&px, 100, 12, 12));
}

#[test]
fn a_shadow_is_a_grown_black_quad_per_layer_painted_before_its_box() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [6; 4], ..Default::default() };
    let card = StyleRecord { bg: ColorRef::role(Role::SurfaceRaised.id()), width: Dim::Px(40), height: Dim::Px(20), shadow: 2, radius: 2, ..Default::default() };
    let mut fx = fixture(vec![col, card], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 200.0, 100.0);
    let r = fx.layout.rect(fx.session.lookup(2).unwrap()).unwrap();
    let list = draw(&mut fx, 200, 100, 1.0);
    // shadow-md is two layers, then the box.
    assert_eq!(list.quads.len(), 3, "{list:#?}");
    let radius = fx.theme.radius(2).unwrap();
    for (i, &(dy, blur, spread, alpha)) in fx.theme.shadow[2].iter().enumerate() {
        let q = &list.quads[i];
        let grow = spread + blur;
        assert_eq!(q.rect, [r.x - grow, r.y + dy - grow, r.w + 2.0 * grow, r.h + 2.0 * grow], "layer {i}");
        assert_eq!(q.fill, [0.0, 0.0, 0.0, alpha]);
        assert_eq!(q.extra[1], blur, "the fragment stage fades across the blur");
        assert_eq!(q.params[0], radius + spread + blur, "the corner moves with the spread");
    }
    assert_eq!(list.quads[2].rect, [r.x, r.y, r.w, r.h]);

    // shadow-sm has one layer: the empty second one is not a quad.
    let card = StyleRecord { shadow: 1, ..card };
    let mut fx = fixture(vec![col, card], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 200.0, 100.0);
    assert_eq!(draw(&mut fx, 200, 100, 1.0).quads.len(), 2);
}

/// 05 §2: shadow-lg's layers are pulled in by their negative spread, so the
/// shadow falls *under* the box — the row of pixels just above it is the
/// bare surface, and the row just below it is darker.
#[test]
fn a_negative_spread_keeps_the_shadow_under_the_box() {
    let Some(mut gr) = gpu() else { return };
    let mut st = gr.session();
    let col = StyleRecord {
        display: Display::Column,
        align_items: AlignItems::Start,
        padding: [10; 4],
        bg: ColorRef::role(Role::SurfaceBase.id()),
        width: Dim::Px(100),
        height: Dim::Px(100),
        ..Default::default()
    };
    let card = StyleRecord { bg: ColorRef::role(Role::SurfaceRaised.id()), width: Dim::Px(60), height: Dim::Px(30), shadow: 3, radius: 2, ..Default::default() };
    let mut fx = fixture(vec![col, card], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 100.0, 100.0);
    let r = fx.layout.rect(fx.session.lookup(2).unwrap()).unwrap();
    let list = draw(&mut fx, 100, 100, 1.0);
    let target = gr.offscreen(100, 100);
    gr.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = gr.read_back(&target).unwrap();
    let ground = rgba_of(fx.theme.color(Role::SurfaceBase));
    let cx = (r.x + r.w / 2.0) as u32;
    let above = pixel(&px, 100, cx, r.y as u32 - 2);
    let below = pixel(&px, 100, cx, (r.y + r.h) as u32 + 2);
    assert!(close(above, ground, 1), "above the box: {above:?} vs the surface {ground:?}");
    assert!(below[0] + 8 < ground[0] && below[1] + 8 < ground[1], "below the box: {below:?} vs the surface {ground:?}");
}

// ------------------------------------------------------------------ blur

/// Two halves, one red one blue, under a pane that may or may not frost
/// them. `blur` of zero is the ordinary single-pass frame, which is what
/// the blurred one is judged against.
fn seam(blur: u8) -> (Fx, DrawList) {
    let root = StyleRecord { display: Display::Stack, width: Dim::Px(40), height: Dim::Px(20), ..Default::default() };
    let halves = StyleRecord { display: Display::Row, width: Dim::Px(40), height: Dim::Px(20), ..Default::default() };
    let half = |role: Role| StyleRecord { bg: ColorRef::role(role.id()), width: Dim::Px(20), height: Dim::Px(20), ..Default::default() };
    let pane = StyleRecord { blur, width: Dim::Px(40), height: Dim::Px(20), ..Default::default() };
    let mut fx = fixture(
        vec![root, halves, half(Role::DangerBase), half(Role::InfoBase), pane],
        vec![node(NodeKind::Box, 1, 1, 2), node(NodeKind::Box, 2, 2, 2), node(NodeKind::Box, 3, 3, 0), node(NodeKind::Box, 4, 4, 0), node(NodeKind::Box, 5, 5, 0)],
        vec![],
        &[],
        40.0,
        20.0,
    );
    let list = draw(&mut fx, 40, 20, 1.0);
    (fx, list)
}

#[test]
fn a_frame_with_no_blur_asks_for_no_backdrop() {
    let (_, list) = seam(0);
    assert_eq!(list.backdrop, None, "the ordinary frame stays one pass");
    assert!(list.quads.iter().all(|q| q.params[2] as u32 & BLURRED == 0));
}

#[test]
fn a_blur_names_the_backdrop_its_quad_will_sample() {
    let (_, list) = seam(4);
    let b = list.backdrop.expect("a blurred node asks for a backdrop");
    assert_eq!(b.sigmas, vec![4.0], "one radius, one chain");
    // Everything before the pane is the backdrop, and the pane is not
    // behind itself: the two halves are quads 0 and 1.
    assert_eq!(b.first, 2);
    // The region wanted the pane grown by three standard deviations and got
    // the framebuffer, which is all there was to give.
    assert_eq!(b.rect, [0, 0, 40, 20]);
    let pane = &list.quads[2];
    assert_eq!(pane.params[2] as u32 & BLURRED, BLURRED, "the pane samples it");
    assert_eq!(pane.extra[2], 4.0, "at the standard deviation it asked for");
    // One radius is chain 0, which is also what a run with nothing blurred
    // in it carries, so a frame like this never has to split a run: the
    // fragment reads the binding or ignores it, and the picture is the same.
    assert_eq!(list.runs.len(), 1);
    assert_eq!(list.runs[0].chain, 0);
}

/// Two radii are two chains, and a run binds one blur — so here the runs do
/// have to split, and each pane has to end up on its own.
#[test]
fn two_radii_are_two_chains_on_runs_of_their_own() {
    let root = StyleRecord { display: Display::Stack, width: Dim::Px(40), height: Dim::Px(20), ..Default::default() };
    let pane = |blur: u8| StyleRecord { blur, width: Dim::Px(40), height: Dim::Px(20), ..Default::default() };
    let mut fx = fixture(vec![root, pane(4), pane(9)], vec![node(NodeKind::Box, 1, 1, 2), node(NodeKind::Box, 2, 2, 0), node(NodeKind::Box, 3, 3, 0)], vec![], &[], 40.0, 20.0);
    let list = draw(&mut fx, 40, 20, 1.0);
    let b = list.backdrop.clone().expect("a backdrop");
    assert_eq!(b.sigmas, vec![4.0, 9.0], "one chain per distinct radius");
    // Both panes share the one backdrop: it was taken before the first of
    // them, so the second does not see the first (03 §2.1).
    assert_eq!(b.first, 0);
    let chains: Vec<u32> = list.runs.iter().map(|r| r.chain).collect();
    assert_eq!(chains, vec![0, 1], "the second pane's run binds the second chain");
    assert!(list.runs.iter().all(|r| r.count == 1));
}

/// The one that fails if any pass of the chain is skipped: with no blur the
/// seam is a step from one role to the other, and with it each side has to
/// have taken on some of the other.
#[test]
fn a_blurred_pane_carries_each_half_across_the_seam() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let shot = |r: &mut Renderer, st: &mut SessionTextures, blur: u8| {
        let (mut fx, list) = seam(blur);
        let target = r.offscreen(40, 20);
        r.render_offscreen(st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
        r.read_back(&target).unwrap()
    };
    let sharp = shot(&mut r, &mut st, 0);
    let frosted = shot(&mut r, &mut st, 4);
    let red = rgba_of(fx_role(Role::DangerBase));
    let blue = rgba_of(fx_role(Role::InfoBase));

    // The sharp frame is the step it always was.
    assert!(close(pixel(&sharp, 40, 17, 10), red, 2), "left of the seam is red");
    assert!(close(pixel(&sharp, 40, 22, 10), blue, 2), "right of the seam is blue");

    // The frosted one has carried each half into the other. Which channel
    // moved does not matter; that both sides moved towards the other does.
    let d = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).map(|(x, y)| i32::from(*x) - i32::from(y)).map(i32::abs).sum::<i32>();
    let left = pixel(&frosted, 40, 17, 10);
    let right = pixel(&frosted, 40, 22, 10);
    assert!(d(left, red) > 8, "left of the seam took on the blue: {left:?} was {red:?}");
    assert!(d(right, blue) > 8, "right of the seam took on the red: {right:?} was {blue:?}");
    assert!(d(left, right) < d(red, blue), "and the two are closer than the roles are");

    // Far from the seam the blur has nothing to mix in, so the colour
    // survives: a chain that smeared everything would fail here.
    assert!(close(pixel(&frosted, 40, 2, 10), red, 12), "the far left is still red: {:?}", pixel(&frosted, 40, 2, 10));
    assert!(close(pixel(&frosted, 40, 37, 10), blue, 12), "the far right is still blue");
}

/// The snapshot is a sub-rect of the frame, so the fragment stage has to map
/// its own position into that rect rather than into the framebuffer. Get the
/// origin wrong and the pane shows a piece of the page from somewhere else —
/// which the seam test above cannot catch, because there the region *is* the
/// whole frame.
#[test]
fn a_pane_smaller_than_the_frame_frosts_what_is_actually_behind_it() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let stack = StyleRecord { display: Display::Stack, width: Dim::Px(80), height: Dim::Px(20), ..Default::default() };
    let row = StyleRecord { display: Display::Row, width: Dim::Px(80), height: Dim::Px(20), ..Default::default() };
    let half = |role: Role| StyleRecord { bg: ColorRef::role(role.id()), width: Dim::Px(40), height: Dim::Px(20), ..Default::default() };
    let gap = StyleRecord { width: Dim::Px(30), height: Dim::Px(20), ..Default::default() };
    let pane = StyleRecord { width: Dim::Px(20), height: Dim::Px(20), blur: 3, ..Default::default() };
    let mut fx = fixture(
        vec![stack, row, half(Role::DangerBase), half(Role::InfoBase), row, gap, pane],
        vec![
            node(NodeKind::Box, 1, 1, 2),
            node(NodeKind::Box, 2, 2, 2),
            node(NodeKind::Box, 3, 3, 0),
            node(NodeKind::Box, 4, 4, 0),
            node(NodeKind::Box, 5, 5, 2),
            node(NodeKind::Box, 6, 6, 0),
            node(NodeKind::Box, 7, 7, 0),
        ],
        vec![],
        &[],
        80.0,
        20.0,
    );
    let list = draw(&mut fx, 80, 20, 1.0);
    let b = list.backdrop.as_ref().expect("a backdrop");
    // The pane sits at x 30..50; three standard deviations is nine px, and
    // the top and bottom clip to the frame.
    assert_eq!(b.rect, [21, 0, 38, 20], "a sub-rect, not the framebuffer");

    let target = r.offscreen(80, 20);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let red = rgba_of(fx_role(Role::DangerBase));
    let blue = rgba_of(fx_role(Role::InfoBase));
    let at = |x| pixel(&px, 80, x, 10);

    // Outside the pane the page is untouched: the blur is confined to the
    // node that asked for it.
    assert!(close(at(25), red, 2), "left of the pane {:?}", at(25));
    assert!(close(at(55), blue, 2), "right of the pane {:?}", at(55));
    // Inside it, and away from the seam, the colour still has to be the one
    // that is actually there — which is what an origin off by 21 px breaks.
    assert!(close(at(32), red, 5), "inside the pane, left of the seam {:?}", at(32));
    assert!(close(at(47), blue, 5), "inside the pane, right of the seam {:?}", at(47));
    // And on the seam, half of each.
    let mid = at(40);
    for c in 0..3 {
        let (lo, hi) = (red[c].min(blue[c]), red[c].max(blue[c]));
        assert!(mid[c] > lo && mid[c] < hi, "channel {c}: {mid:?} not between {red:?} and {blue:?}");
    }
}

fn fx_role(role: Role) -> u32 {
    Theme::default().resolve(Viewer::default()).color(role)
}

/// The snapshot is the region that asked for it, not the framebuffer. This
/// is the whole memory argument in `10-budgets.md`: a small frosted node in
/// a big window costs a small texture, and a 4K frame does not quietly
/// allocate 33 MB because someone frosted a tooltip.
#[test]
fn the_backdrop_is_only_as_big_as_the_blur_reaches() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    // No `bg` at all: clear glass is still glass, and still worth a quad.
    let glass = StyleRecord { width: Dim::Px(40), height: Dim::Px(20), blur: 6, ..Default::default() };
    let mut fx = fixture(vec![col, glass], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 400.0, 300.0);
    let r = fx.layout.rect(fx.session.lookup(2).unwrap()).unwrap();
    let list = draw(&mut fx, 400, 300, 1.0);
    assert_eq!(list.quads.len(), 1, "a blurred node is painted even with no bg: {list:#?}");
    let b = list.backdrop.as_ref().expect("a blur asks for a backdrop");
    // Three standard deviations on every side, past which a Gaussian stops
    // mattering; clipped to the frame, which is why the near edges are 0.
    assert_eq!(b.rect, [0, 0, (r.x + r.w + 18.0) as u32, (r.y + r.h + 18.0) as u32]);
    assert!(b.rect[2] < 400 && b.rect[3] < 300, "not the whole framebuffer: {:?}", b.rect);
}

/// 03 §5: a node mid-transition paints both ends and the clock, and the
/// list it is in is the same list for the whole of it. A transition of the
/// blur cannot be the vertex stage's -- the backdrop is sized from it -- so
/// that one is painted where it stands, as every transition once was.
#[test]
fn a_transition_paints_both_ends_and_the_clock() {
    let col = StyleRecord { display: Display::Column, ..Default::default() };
    let bg = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), height: Dim::Px(10), ..Default::default() };
    let mut fx = fixture(vec![col, bg], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 200.0, 100.0);
    let ix = fx.session.lookup(2).unwrap();
    let accent = eui_render::linear(fx.theme.color(Role::AccentBase));
    let from = Colors { bg: Some(accent), fg: None, border: None, opacity: 1.0, blur: 0.0 };
    let to = Colors { bg: Some([0.5, 0.25, 0.125, 1.0]), fg: None, border: None, opacity: 0.5, blur: 0.0 };
    let at = Colors { bg: Some([0.6, 0.4, 0.3, 1.0]), fg: None, border: None, opacity: 0.75, blur: 0.0 };
    let mut anim = GpuAnim { from, to, at, t0: -0.04, dur: 0.18, decelerate: false, baked: false };
    let draw = |fx: &mut Fx, anims: &[(eui_tree::NodeIx, GpuAnim)]| {
        paint(&mut Scene {
            session: &fx.session,
            layout: &fx.layout,
            theme: &fx.theme,
            text: &mut fx.text,
            atlas: &mut fx.atlas,
            images: &fx.images,
            scale: 1.0,
            size: (200, 100),
            focus: None,
            anims,
            movers: &[],
            glides: &[],
            cache: &mut PaintCache::new(),
            editing: None,
            highlights: &[],
            now: 0.0,
            scenes_allowed: true,
            scores: &[],
            scrollbar_hot: None,
            scrollbars: &[],
        })
    };
    let list = draw(&mut fx, &[(ix, anim)]);
    let q = list.quads[0];
    assert_eq!(q.fill, [0.5, 0.25, 0.125, 1.0], "where it is going");
    assert_eq!(unpack4([q.from[0], q.from[1], q.from[2], q.from[3]]), pack_round(accent), "where it came from");
    assert_eq!(q.params[3], 0.5, "the opacity it reaches");
    assert_eq!(q.extra[3], 1.0, "and the one it left");
    assert_eq!((q.spin[2], q.spin[3]), (-0.04, 0.18), "when, relative to this paint");
    assert!(u32::try_from(q.params[2] as i64).is_ok_and(|f| f & ANIMATED != 0 && f & DECELERATE == 0), "marked for the vertex stage: {q:?}");
    assert!(!list.cpu_bound, "and the list is good for every frame of it");

    // The same, decelerating: an entrance's curve.
    anim.decelerate = true;
    let list = draw(&mut fx, &[(ix, anim)]);
    assert!(u32::try_from(list.quads[0].params[2] as i64).is_ok_and(|f| f & DECELERATE != 0));

    // Baked: painted at `at`, no ends, no clock.
    anim.baked = true;
    let list = draw(&mut fx, &[(ix, anim)]);
    let q = list.quads[0];
    assert_eq!(q.fill, [0.6, 0.4, 0.3, 1.0]);
    assert_eq!(q.params[3], 0.75);
    assert_eq!((q.extra[3], q.spin[2], q.spin[3], q.from), (0.0, 0.0, 0.0, [0; 8]));
    assert!(u32::try_from(q.params[2] as i64).is_ok_and(|f| f & ANIMATED == 0));
}

/// A colour through sixteen bits and back, to the precision that survives.
fn pack_round(c: [f32; 4]) -> [f32; 4] {
    unpack4(eui_render::pack4(c))
}

/// One channel of linear light as the sRGB target stores it.
fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// The vertex stage eases between the ends from the list's age: at the
/// start the colour it left, halfway the theme's curve says where, and past
/// the end the colour it reaches. The same list every time.
#[test]
fn a_transition_renders_its_midway_colour_at_half_time() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    // One plain quad, red to blue over a second, from the paint.
    let red = [1.0, 0.0, 0.0, 1.0];
    let blue = [0.0, 0.0, 1.0, 1.0];
    let flags = ANIMATED as f32;
    let from = [eui_render::pack4(red), [0; 4]].concat().try_into().unwrap();
    list.quads = vec![Quad { rect: [10.0, 10.0, 40.0, 40.0], params: [0.0, 0.0, flags, 1.0], fill: blue, extra: [0.0, 0.0, 0.0, 1.0], spin: [0.0, 0.0, 0.0, 1.0], from, ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    list.serial = 9;
    let target = r.offscreen(100, 100);
    let mut at = |r: &mut Renderer, st: &mut SessionTextures, age: f32| {
        r.render_offscreen_at(st, &target, 0.0, age, &list, &mut fx.atlas, &mut fx.images);
        let px = r.read_back(&target).unwrap();
        let i = (30 * 100 + 30) * 4;
        [px[i], px[i + 1], px[i + 2]]
    };
    let start = at(&mut r, &mut st, 0.0);
    let mid = at(&mut r, &mut st, 0.5);
    let end = at(&mut r, &mut st, 2.0);
    assert!(start[0] > 250 && start[2] < 5, "at the start, the colour it left: {start:?}");
    assert!(end[2] > 250 && end[0] < 5, "past the end, the colour it reaches: {end:?}");
    // Halfway along the theme's curve, in linear light, then to sRGB as the
    // target stores it; three levels of slack for the interpolation's
    // rounding.
    let k = eui_theme::Curve::STANDARD.at(0.5);
    let srgb = |v: f32| (linear_to_srgb(v) * 255.0).round() as i32;
    let want = [srgb(1.0 - k), 0, srgb(k)];
    for (got, want) in mid.iter().zip(want) {
        assert!((i32::from(*got) - want).abs() <= 3, "halfway: {mid:?}, wanted {want:?} at k = {k}");
    }
}

/// 04 §7: a quad carried by a scroller is drawn on its way from where the
/// glide began to where the layout put it, along the curve the record
/// names, from the list's age.
#[test]
fn a_glide_moves_a_quad_by_its_eased_offset() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let white = [1.0, 1.0, 1.0, 1.0];
    let slot = (1u32 << SCROLLER_SHIFT) as f32;
    // A 10 px bar put at y = 40, gliding there from 40 px lower over a second.
    list.quads = vec![Quad { rect: [10.0, 40.0, 40.0, 10.0], params: [0.0, 0.0, slot, 1.0], fill: white, ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    list.scrollers = vec![Scroller { from: [0.0, 40.0], to: [0.0, 0.0], t0: 0.0, dur: 1.0, curve: 0, pad: 0 }];
    let target = r.offscreen(100, 100);
    // The first row of ink in column 30.
    let mut top = |r: &mut Renderer, st: &mut SessionTextures, age: f32| -> Option<usize> {
        r.render_offscreen_at(st, &target, 0.0, age, &list, &mut fx.atlas, &mut fx.images);
        let px = r.read_back(&target).unwrap();
        (0..100).find(|y| px[(y * 100 + 30) * 4] > 128)
    };
    assert_eq!(top(&mut r, &mut st, 0.0), Some(80), "at the start, 40 px below where it was put");
    assert_eq!(top(&mut r, &mut st, 2.0), Some(40), "past the end, where it was put");
    let k = eui_theme::Curve::STANDARD.at(0.5);
    let want = (40.0 + 40.0 * (1.0 - k)).round() as usize;
    let mid = top(&mut r, &mut st, 0.5).expect("ink halfway");
    assert!(mid.abs_diff(want) <= 1, "halfway along the curve: at {mid}, wanted {want}");
}

/// 03 §5: the quads of one page carry a slot, and the vertex stage puts that
/// page where it has got to — so the page slides and the header above it does
/// not. A layer moves a whole list and cannot do that; this is what an
/// in-tree navigator needs, and what a shared element flies on.
#[test]
fn an_outer_slot_moves_one_subtree_and_leaves_its_neighbour() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let white = [1.0, 1.0, 1.0, 1.0];
    let slot = (1u32 << XFORM_SHIFT) as f32;
    // A header that stays, and a page that goes.
    list.quads = vec![
        Quad { rect: [10.0, 10.0, 40.0, 10.0], params: [0.0, 0.0, 0.0, 1.0], fill: white, ..Quad::default() },
        Quad { rect: [10.0, 40.0, 40.0, 10.0], params: [0.0, 0.0, slot, 1.0], fill: white, ..Quad::default() },
    ];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 2, scene: 0 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    // In from 60 px below, over a second, along the theme's standard curve.
    list.xforms = vec![Xform { from: [0.0, 30.0, 1.0, 1.0], to: [0.0, 0.0, 1.0, 1.0], clock: [0.0, 1.0, 0.0, 0.0], pivot: [30.0, 45.0, 0.0, 0.0] }];
    let target = r.offscreen(100, 100);
    let mut rows = |r: &mut Renderer, st: &mut SessionTextures, age: f32| -> Vec<usize> {
        r.render_offscreen_at(st, &target, 0.0, age, &list, &mut fx.atlas, &mut fx.images);
        let px = r.read_back(&target).unwrap();
        (0..100).filter(|y| px[(y * 100 + 30) * 4] > 128).collect()
    };
    let start = rows(&mut r, &mut st, 0.0);
    assert!(start.contains(&15), "the header is where it was laid out");
    assert!(!start.contains(&45) && start.contains(&75usize), "the page is 30 px down");
    let end = rows(&mut r, &mut st, 2.0);
    assert!(end.contains(&15) && end.contains(&45), "and at the end both are where the layout put them");
}

/// A gesture drives a transform from the hand rather than from the clock:
/// the fraction is written straight in, and the same list is right for every
/// frame of the drag because only four floats change.
#[test]
fn a_held_transform_takes_its_fraction_from_the_hand() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let slot = (1u32 << XFORM_SHIFT) as f32;
    list.quads = vec![Quad { rect: [10.0, 40.0, 40.0, 10.0], params: [0.0, 0.0, slot, 1.0], fill: [1.0, 1.0, 1.0, 1.0], ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    let target = r.offscreen(100, 100);
    let mut top = |r: &mut Renderer, st: &mut SessionTextures, list: &eui_render::DrawList| -> Option<usize> {
        r.render_offscreen_at(st, &target, 0.0, 9.0, list, &mut fx.atlas, &mut fx.images);
        let px = r.read_back(&target).unwrap();
        (0..100).find(|y| px[(y * 100 + 30) * 4] > 128)
    };
    // Nine seconds after the paint: a clock-driven transform would be long
    // over. This one is wherever the hand left it.
    for (k, want) in [(0.0, 80), (0.5, 60), (1.0, 40)] {
        list.xforms = vec![Xform::held([0.0, 40.0, 1.0, 1.0], [0.0, 0.0, 1.0, 1.0], (30.0, 45.0), k)];
        let at = top(&mut r, &mut st, &list).expect("ink");
        assert!(at.abs_diff(want) <= 1, "held at {k}: {at}, wanted {want}");
    }
}

/// 03 §5.3: a transform's offset moves the subtree's **centre**, and its
/// scale is taken about the pivot the painter hands in — the node's own box
/// centre. The two compose in that order, which is the whole of what a
/// shared element is made of.
///
/// Every other vector here scales by 1, so this is the only one that can
/// tell a centre convention from a corner one. The client used to hand this
/// slot the delta between the two corners, and the element then started half
/// the size difference away from the box it was supposed to fly out of.
#[test]
fn an_offset_and_a_scale_compose_about_the_pivot() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let slot = (1u32 << XFORM_SHIFT) as f32;
    // A 40x20 bar at (30, 40): its centre, and so its pivot, is (50, 50).
    list.quads = vec![Quad { rect: [30.0, 40.0, 40.0, 20.0], params: [0.0, 0.0, slot, 1.0], fill: [1.0, 1.0, 1.0, 1.0], ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    // Twice the size, centred 10 px higher: 40 tall about y = 40, so rows 20
    // to 59. A corner convention would put it at rows 30 to 69 instead.
    list.xforms = vec![Xform { from: [0.0, -10.0, 2.0, 1.0], to: [0.0, 0.0, 1.0, 1.0], clock: [0.0, 1.0, 0.0, 0.0], pivot: [50.0, 50.0, 0.0, 0.0] }];
    let target = r.offscreen(100, 100);
    let mut span = |r: &mut Renderer, st: &mut SessionTextures, age: f32| -> (usize, usize) {
        r.render_offscreen_at(st, &target, 0.0, age, &list, &mut fx.atlas, &mut fx.images);
        let px = r.read_back(&target).unwrap();
        let ink: Vec<usize> = (0..100).filter(|y| px[(y * 100 + 50) * 4] > 128).collect();
        (*ink.first().expect("ink"), *ink.last().expect("ink"))
    };
    let (top, bottom) = span(&mut r, &mut st, 0.0);
    assert!(top.abs_diff(20) <= 1 && bottom.abs_diff(59) <= 1, "scaled about the pivot and moved by the offset: {top}..{bottom}, wanted 20..59");
    let (top, bottom) = span(&mut r, &mut st, 2.0);
    assert!(top.abs_diff(40) <= 1 && bottom.abs_diff(59) <= 1, "past the end, where the layout put it: {top}..{bottom}, wanted 40..59");
}

/// 03 §5: a page slides as a layer, not as a list of moved quads. The window
/// draws the list it already had, one `render` later, with four floats
/// different — so a transition frame walks no tree, paints no quad and sends
/// nothing anywhere.
#[test]
fn a_layer_moves_the_whole_list_it_draws() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let white = [1.0, 1.0, 1.0, 1.0];
    list.quads = vec![Quad { rect: [10.0, 40.0, 40.0, 10.0], params: [0.0, 0.0, 0.0, 1.0], fill: white, ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    let target = r.offscreen(100, 100);
    let mut top = |r: &mut Renderer, st: &mut SessionTextures, layer: ((f32, f32), f32, f32)| -> Option<usize> {
        r.render_offscreen_layered(st, &target, 0.0, layer, &list, &mut fx.atlas, &mut fx.images);
        let px = r.read_back(&target).unwrap();
        (0..100).find(|y| px[(y * 100 + 30) * 4] > 128)
    };
    assert_eq!(top(&mut r, &mut st, ((0.0, 0.0), 1.0, 1.0)), Some(40), "identity leaves it where it was laid out");
    assert_eq!(top(&mut r, &mut st, ((0.0, 25.0), 1.0, 1.0)), Some(65), "the layer carries it down");
    // Off the leading edge entirely: nothing is drawn, and no viewport was
    // asked to leave its attachment to do it.
    assert_eq!(top(&mut r, &mut st, ((-400.0, 0.0), 1.0, 1.0)), None, "slid off the leading edge");
    // A scale is about the target's own centre, so a bar at y = 40 in a
    // 100 px target moves towards y = 50 rather than towards the corner.
    let half = top(&mut r, &mut st, ((0.0, 0.0), 0.5, 1.0)).expect("ink at half scale");
    assert!(half.abs_diff(45) <= 1, "scaled about the centre: at {half}, wanted 45");
}

/// The distance field works in the quad's own units, and the vertex stage
/// scales those units on their way to the screen — so every distance the
/// fragment measures comes out `scale` device pixels wide, the antialiasing
/// ramp included. Left uncorrected a page growing towards a shared element
/// gets a soft fringe the size of the growth (eight pixels of gradient at
/// eight times the size), and one shrinking gets a hard stepped one. The ramp
/// is supposed to be one device pixel at every size.
#[test]
fn the_antialias_ramp_stays_a_device_pixel_under_a_layer_scale() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    // A narrow bar across the centre, its left edge a quarter of a pixel in,
    // so there is an edge for the ramp to land on at any scale.
    // Its left edge is a thirty-second of a pixel off centre, chosen so the
    // edge lands a *quarter* of a pixel inside a pixel at eight times the
    // size too — on a half it would sit exactly on a pixel's centre, where a
    // ramp of any width at all reads the same and the test proves nothing.
    list.quads = vec![Quad { rect: [49.53125, 30.0, 2.0, 40.0], params: [0.0, 0.0, 0.0, 1.0], fill: [1.0, 1.0, 1.0, 1.0], ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    let target = r.offscreen(100, 100);
    // How many pixels across the bar's row are neither ink nor ground: the
    // width of the ramp in device pixels, counted rather than measured.
    let mut soft = |r: &mut Renderer, st: &mut SessionTextures, scale: f32| -> usize {
        r.render_offscreen_layered(st, &target, 0.0, ((0.0, 0.0), scale, 1.0), &list, &mut fx.atlas, &mut fx.images);
        let px = r.read_back(&target).unwrap();
        (0..100).filter(|x| (20..250).contains(&px[(50 * 100 + x) * 4])).count()
    };
    let plain = soft(&mut r, &mut st, 1.0);
    assert!((1..=2).contains(&plain), "unscaled the edge is one pixel of ramp: {plain}");
    let big = soft(&mut r, &mut st, 8.0);
    assert!((1..=2).contains(&big), "and eight times the size it is still one, not eight: {big}");
    // Only growth is tested, and only because only growth is visible: a page
    // shrinking to 92 % for a fade-through gets a ramp 0.92 device px wide
    // uncorrected, which no eye has ever caught. A hero flying to eight times
    // its thumbnail gets eight, which every eye does.
}

/// The layer's opacity multiplies what each quad arrived at, so a page can
/// fade out while the things inside it are still running transitions of
/// their own — the one thing the entrance's own fade cannot do without the
/// two having to share a timeline.
#[test]
fn a_layer_fades_everything_it_draws() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    list.quads = vec![Quad { rect: [10.0, 10.0, 80.0, 80.0], params: [0.0, 0.0, 0.0, 1.0], fill: [1.0, 1.0, 1.0, 1.0], ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    let target = r.offscreen(100, 100);
    let mut ink = |r: &mut Renderer, st: &mut SessionTextures, a: f32| -> u8 {
        r.render_offscreen_layered(st, &target, 0.0, ((0.0, 0.0), 1.0, a), &list, &mut fx.atlas, &mut fx.images);
        r.read_back(&target).unwrap()[(50 * 100 + 50) * 4]
    };
    let full = ink(&mut r, &mut st, 1.0);
    let half = ink(&mut r, &mut st, 0.5);
    let none = ink(&mut r, &mut st, 0.0);
    assert!(full > 250, "opaque at 1.0: {full}");
    assert!(half < full && half > 0, "part way at 0.5: {half}");
    assert_eq!(none, 0, "gone at 0.0");
}

/// Asked to, the renderer times its main pass on the GPU and reports the
/// frame before's figure -- read without waiting, so a frame never stalls
/// on it.
#[test]
fn a_timed_renderer_reports_the_previous_frames_gpu_time() {
    // Its own device, since the shared one asked for no timestamps -- but
    // taken while holding the shared lock, so the two never overlap.
    let _queue = gpu();
    let Ok(mut r) = Renderer::new_headless_timed(true) else { return };
    let mut st = r.session();
    let (mut fx, list) = spinning_bar();
    let target = r.offscreen(100, 100);
    let first = r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    assert_eq!(first.gpu_ms, None, "nothing to report on the first frame");
    // Wait for the GPU, as a test may and a frame must not, then ask again.
    let _ = r.read_back(&target);
    let mut reported = None;
    for _ in 0..5 {
        let st2 = r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
        if let Some(ms) = st2.gpu_ms {
            reported = Some(ms);
            break;
        }
        let _ = r.read_back(&target);
    }
    // An adapter without timestamps reports nothing, and that is allowed.
    if let Some(ms) = reported {
        assert!((0.0..1000.0).contains(&ms), "a frame's worth: {ms} ms");
    }
}

/// A text node that did not change paints the quads it painted last
/// frame; one whose box moved by whole pixels -- a scroll -- paints them
/// moved; one that changed, or paints under another colour, is built
/// afresh. The lists come out the same either way.
#[test]
fn retained_glyph_quads_are_replayed_until_the_node_changes() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let sc = StyleRecord { display: Display::Column, height: Dim::Px(60), ..Default::default() };
    // The scroller's own style, recoloured: a restyle that lays out alike.
    let lit = StyleRecord { fg: ColorRef::role(Role::AccentBase.id()), ..sc };
    let nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Scroll, 2, 2, 3), text(3, 0, "first line"), text(4, 0, "second line"), text(5, 0, "third line")];
    let mut fx = fixture(vec![col, sc, lit], nodes, vec![], &[], 200.0, 100.0);
    let mut cache = PaintCache::new();
    let draw = |fx: &mut Fx, cache: &mut PaintCache| {
        paint(&mut Scene {
            session: &fx.session,
            layout: &fx.layout,
            theme: &fx.theme,
            text: &mut fx.text,
            atlas: &mut fx.atlas,
            images: &fx.images,
            scale: 1.0,
            size: (200, 100),
            focus: None,
            anims: &[],
            movers: &[],
            glides: &[],
            cache,
            editing: None,
            highlights: &[],
            now: 0.0,
            scenes_allowed: true,
            scores: &[],
            scrollbar_hot: None,
            scrollbars: &[],
        })
    };
    let relayout = |fx: &mut Fx| fx.layout.compute(&mut Env { session: &fx.session, theme: &fx.theme, text: &mut fx.text }, Size::new(200.0, 100.0));
    let first = draw(&mut fx, &mut cache);
    assert_eq!(cache.stats().rebuilt, 3, "three text nodes built");
    fx.session.clear_all_dirty();
    let again = draw(&mut fx, &mut cache);
    assert_eq!(again, first, "the same list");
    assert_eq!((cache.stats().hits, cache.stats().rebuilt), (3, 3), "from the cache, all three");
    // A scroll (of five: the content is 66 px in a 60 px box): the same
    // glyphs, moved.
    let scroll = fx.session.lookup(2).unwrap();
    fx.session.set_scroll(scroll, 0, 5);
    relayout(&mut fx);
    let scrolled = draw(&mut fx, &mut cache);
    assert_eq!(cache.stats().translated, 3, "moved, not rebuilt");
    let glyph_top = |l: &DrawList| l.quads.iter().filter(|q| q.params[2] as u32 & TEXTURED != 0).map(|q| q.rect[1]).fold(f32::MAX, f32::min);
    assert_eq!(glyph_top(&scrolled), glyph_top(&first) - 5.0, "five pixels up");
    fx.session.clear_all_dirty();
    let mut fresh = PaintCache::new();
    assert_eq!(draw(&mut fx, &mut fresh), scrolled, "and exactly what a cold paint gives");
    // A change to one node rebuilds that node and no other.
    let second = fx.session.lookup(4).unwrap();
    assert!(fx.session.set_text_local(second, "second, changed".into()));
    let changed = draw(&mut fx, &mut cache);
    assert_eq!((cache.stats().hits, cache.stats().rebuilt), (5, 4), "two as they were, one afresh");
    assert_ne!(changed, scrolled);
    fx.session.clear_all_dirty();
    // A colour from the parent is in the key: a restyle above rebuilds
    // without a dirty bit on the text.
    assert_eq!(fx.session.set_style_local(scroll, 3), Some(true));
    fx.session.clear_all_dirty();
    let _ = draw(&mut fx, &mut cache);
    assert_eq!(cache.stats().rebuilt, 7, "all three, under the new colour");
    // Nothing painted for a frame is dropped.
    assert_eq!(cache.len(), 3);
}

/// A picture arriving is not a reason to lose the words.
///
/// The image texture is made full size the first time a picture is packed,
/// and the two atlas textures share a bind group, so growing one remakes
/// the other. The glyph texture that comes back is blank: unless the glyph
/// atlas is told to send everything again, every glyph uploaded before that
/// moment is gone from the GPU while the client still believes it is there
/// -- and assets arrive over the network, long after the first frames, so
/// the page renders and then loses its text.
#[test]
fn a_picture_arriving_does_not_wipe_the_glyphs_already_uploaded() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let mut fx = fixture(vec![col], vec![node(NodeKind::Box, 1, 1, 1), text(2, 0, "words")], vec![], &[], 100.0, 100.0);
    let list = draw(&mut fx, 100, 100, 1.0);
    let target = r.offscreen(100, 100);
    // Ink is what is darker than the surface it sits on.
    let ink = |r: &mut Renderer| r.read_back(&target).unwrap().chunks(4).filter(|p| p[0] < 200).count();

    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let before = ink(&mut r);
    assert!(before > 20, "the words were drawn: {before} inked texels");

    // A picture is packed, as one does when its bytes arrive: the image
    // texture grows from nothing to its full size, and the glyph texture
    // is remade with it.
    fx.images.insert([9; 32], 8, 8, &vec![255u8; 8 * 8 * 4]).expect("an 8x8 picture packs");
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    assert_eq!(ink(&mut r), before, "the same words, drawn again after the picture landed");
}

/// An entrance starts from no opacity: the quad is not there at age zero
/// and is on its way at half time, along the entrance's own curve.
#[test]
fn an_entering_quad_fades_its_opacity_from_nothing() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let white = [1.0, 1.0, 1.0, 1.0];
    let flags = (ANIMATED | DECELERATE) as f32;
    list.quads =
        vec![Quad { rect: [10.0, 10.0, 40.0, 40.0], params: [0.0, 0.0, flags, 1.0], fill: white, extra: [0.0, 0.0, 0.0, 0.0], spin: [0.0, 0.0, 0.0, 1.0], from: [65535; 8], ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 0 }];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    let target = r.offscreen(100, 100);
    let mut at = |r: &mut Renderer, st: &mut SessionTextures, age: f32| {
        r.render_offscreen_at(st, &target, 0.0, age, &list, &mut fx.atlas, &mut fx.images);
        r.read_back(&target).unwrap()[(30 * 100 + 30) * 4]
    };
    let start = at(&mut r, &mut st, 0.0);
    let mid = at(&mut r, &mut st, 0.5);
    let end = at(&mut r, &mut st, 1.5);
    assert!(start < 3, "nothing there yet: {start}");
    assert_eq!(end, 255, "and then all there");
    let k = eui_theme::Curve::DECELERATE.at(0.5);
    let want = (linear_to_srgb(k) * 255.0).round() as i32;
    assert!((i32::from(mid) - want).abs() <= 3, "halfway along the entrance curve: {mid}, wanted {want} at k = {k}");
}

#[test]
fn an_edited_field_paints_its_selection_and_caret_and_clips_scrolled_text() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let field = StyleRecord { width: Dim::Px(60), padding: [2; 4], ..Default::default() };
    let mut nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Input, 2, 2, 0)];
    nodes[1].text = Some(TextRef::Inline("hello".into()));
    let mut fx = fixture(vec![col, field], nodes, vec![], &[], 200.0, 100.0);
    let ix = fx.session.lookup(2).unwrap();
    let editing = Some(Editing { node: ix, start: 1, end: 3, caret: 3, scroll_x: 4.0, caret_on: true });
    let list = paint(&mut Scene {
        session: &fx.session,
        layout: &fx.layout,
        theme: &fx.theme,
        text: &mut fx.text,
        atlas: &mut fx.atlas,
        images: &fx.images,
        scale: 1.0,
        size: (200, 100),
        focus: None,
        anims: &[],
        movers: &[],
        glides: &[],
        cache: &mut PaintCache::new(),
        editing,
        highlights: &[],
        now: 0.0,
        scenes_allowed: true,
        scores: &[],
        scrollbar_hot: None,
        scrollbars: &[],
    });
    let boxes: Vec<&Quad> = list.quads.iter().filter(|q| q.params[2] == 0.0).collect();
    assert_eq!(boxes.len(), 2, "one selection rect, one caret: {list:#?}");
    let mut accent = linear(fx.theme.color(Role::AccentBase));
    accent[3] *= 0.3;
    assert_eq!(boxes[0].fill, accent);
    assert_eq!(boxes[1].rect[2], 1.0, "the caret is one device px wide");
    assert!(boxes[1].rect[0] > boxes[0].rect[0], "the caret sits at the selection's end");
    // The field opened its own scissor run, and its glyphs shifted left by the scroll.
    assert_eq!(list.clips.len(), 2);
    let glyph_x = list.quads.iter().find(|q| q.params[2] as u32 == TEXTURED).unwrap().rect[0];
    let r = fx.layout.rect(ix).unwrap();
    assert!(glyph_x < r.x + 4.0 + 4.0, "{glyph_x} vs {}", r.x);
}

#[test]
fn a_secret_field_paints_one_mark_per_character() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let field = StyleRecord { width: Dim::Px(160), padding: [2; 4], ..Default::default() };
    let paint_secret = |value: &str| {
        let mut n = node(NodeKind::Input, 2, 2, 0);
        n.text = Some(TextRef::Inline(value.into()));
        n.props = (0, 1);
        let mut fx = fixture(vec![col, field], vec![node(NodeKind::Box, 1, 1, 1), n], vec![(1, Value::Bool(true))], &["secret"], 200.0, 100.0);
        draw(&mut fx, 200, 100, 1.0)
    };
    let glyphs = |list: &DrawList| list.quads.iter().filter(|q| q.params[2] as u32 == TEXTURED).count();
    let hello = paint_secret("hello");
    let wide = paint_secret("WWWWW");
    assert_eq!(glyphs(&hello), 5, "one mark per character: {hello:#?}");
    assert_eq!(glyphs(&wide), 5, "W is still one mark");
    let width = |list: &DrawList| list.quads.iter().filter(|q| q.params[2] as u32 == TEXTURED).map(|q| q.rect[2]).sum::<f32>();
    assert!((width(&hello) - width(&wide)).abs() < 1.0, "marks are the same width whatever was typed");
}

/// 03 §3: `placeholder` is drawn in `text.muted` while the value is empty,
/// and only then; a secret field draws it as text, not marks; a `text`
/// node carrying the prop draws nothing of it; and an empty field with no
/// width of its own is as wide as its hint.
#[test]
fn a_placeholder_is_drawn_muted_only_while_the_field_is_empty() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let field = StyleRecord { padding: [2; 4], ..Default::default() };
    let run = |kind: NodeKind, value: Option<&str>, secret: bool| {
        let mut n = node(kind, 2, 2, 0);
        n.text = value.map(|v| TextRef::Inline(v.into()));
        let mut props = vec![(1, Value::Str("Search mail".into()))];
        if secret {
            props.push((2, Value::Bool(true)));
        }
        n.props = (0, props.len() as u32);
        let mut fx = fixture(vec![col, field], vec![node(NodeKind::Box, 1, 1, 1), n], props, &["placeholder", "secret"], 400.0, 100.0);
        let list = draw(&mut fx, 400, 100, 1.0);
        let muted = linear(fx.theme.color(Role::TextMuted));
        let glyphs: Vec<[f32; 4]> = list.quads.iter().filter(|q| q.params[2] as u32 == TEXTURED).map(|q| q.fill).collect();
        let w = fx.layout.rect(fx.session.lookup(2).unwrap()).unwrap().w;
        (glyphs, muted, w)
    };
    let (empty, muted, hinted_w) = run(NodeKind::Input, Some(""), false);
    let (as_value, _, _) = run(NodeKind::Input, Some("Search mail"), false);
    assert!(!empty.is_empty() && empty.len() == as_value.len(), "the hint's glyphs, as the same words typed: {empty:?}");
    assert!(empty.iter().all(|f| *f == muted), "all of them muted");
    let (absent, _, _) = run(NodeKind::Input, None, false);
    assert_eq!(absent.len(), empty.len(), "a field with no text at all is empty too");
    let (area, _, _) = run(NodeKind::TextArea, Some(""), false);
    assert_eq!(area.len(), empty.len(), "a textarea shows it the same way");
    let (typed, _, typed_w) = run(NodeKind::Input, Some("ab"), false);
    assert_eq!(typed.len(), 2, "a value hides it: {typed:?}");
    assert!(typed.iter().all(|f| *f != muted), "and the value is not muted");
    assert!(hinted_w > typed_w, "an empty field is measured as its hint ({hinted_w}), a filled one by its value ({typed_w})");
    let (secret, _, _) = run(NodeKind::Input, Some(""), true);
    assert_eq!(secret, empty, "a secret field's hint is text, not marks");
    let (label, _, _) = run(NodeKind::Text, Some(""), false);
    assert!(label.is_empty(), "a text node ignores the prop");
}

#[test]
fn a_focused_empty_field_puts_its_caret_where_it_would_without_a_hint() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let field = StyleRecord { width: Dim::Px(200), padding: [2; 4], text_align: TextAlign::Center, ..Default::default() };
    let caret_x = |hinted: bool| {
        let mut n = node(NodeKind::Input, 2, 2, 0);
        n.text = Some(TextRef::Inline(String::new()));
        let props = if hinted { vec![(1, Value::Str("Search mail".into()))] } else { vec![] };
        n.props = (0, props.len() as u32);
        let mut fx = fixture(vec![col, field], vec![node(NodeKind::Box, 1, 1, 1), n], props, &["placeholder"], 400.0, 100.0);
        let ix = fx.session.lookup(2).unwrap();
        let list = paint(&mut Scene {
            session: &fx.session,
            layout: &fx.layout,
            theme: &fx.theme,
            text: &mut fx.text,
            atlas: &mut fx.atlas,
            images: &fx.images,
            scale: 1.0,
            size: (400, 100),
            focus: None,
            anims: &[],
            movers: &[],
            glides: &[],
            cache: &mut PaintCache::new(),
            editing: Some(Editing { node: ix, start: 0, end: 0, caret: 0, scroll_x: 0.0, caret_on: true }),
            highlights: &[],
            now: 0.0,
            scenes_allowed: true,
            scores: &[],
            scrollbar_hot: None,
            scrollbars: &[],
        });
        let default = linear(fx.theme.color(Role::TextDefault));
        let caret = list.quads.iter().find(|q| q.params[2] == 0.0 && q.rect[2] == 1.0).expect("a caret");
        assert_eq!(caret.fill, default, "in the field's own colour, not the hint's");
        caret.rect[0]
    };
    assert_eq!(caret_x(true), caret_x(false), "the middle of a centred field, hint or none");
}

#[test]
fn centered_text_sits_in_the_middle_of_its_box() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let start = StyleRecord { width: Dim::Px(120), padding: [2; 4], ..Default::default() };
    let center = StyleRecord { width: Dim::Px(120), padding: [2; 4], text_align: TextAlign::Center, ..Default::default() };
    let glyph_x = |align: StyleRecord| {
        let mut n = node(NodeKind::Input, 2, 2, 0);
        n.text = Some(TextRef::Inline("8".into()));
        let mut fx = fixture(vec![col, align], vec![node(NodeKind::Box, 1, 1, 1), n], vec![], &[], 200.0, 100.0);
        let list = draw(&mut fx, 200, 100, 1.0);
        list.quads.iter().find(|q| q.params[2] as u32 == TEXTURED).map(|q| q.rect[0]).expect("a glyph")
    };
    let left = glyph_x(start);
    let mid = glyph_x(center);
    assert!(mid > left + 20.0, "center sits inward of start: {mid} vs {left}");
}

#[test]
fn a_centred_fields_caret_sits_in_the_middle_not_on_the_left() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let field = StyleRecord { width: Dim::Px(120), padding: [2; 4], text_align: TextAlign::Center, ..Default::default() };
    let mut n = node(NodeKind::Input, 2, 2, 0);
    n.text = Some(TextRef::Inline("".into()));
    let mut fx = fixture(vec![col, field], vec![node(NodeKind::Box, 1, 1, 1), n], vec![], &[], 200.0, 100.0);
    let ix = fx.session.lookup(2).unwrap();
    let list = paint(&mut Scene {
        session: &fx.session,
        layout: &fx.layout,
        theme: &fx.theme,
        text: &mut fx.text,
        atlas: &mut fx.atlas,
        images: &fx.images,
        scale: 1.0,
        size: (200, 100),
        focus: Some(ix),
        anims: &[],
        movers: &[],
        glides: &[],
        cache: &mut PaintCache::new(),
        editing: Some(Editing { node: ix, start: 0, end: 0, caret: 0, scroll_x: 0.0, caret_on: true }),
        highlights: &[],
        now: 0.0,
        scenes_allowed: true,
        scores: &[],
        scrollbar_hot: None,
        scrollbars: &[],
    });
    let caret = list.quads.iter().find(|q| q.params[2] == 0.0 && q.rect[2] == 1.0).expect("caret");
    let r = fx.layout.rect(ix).unwrap();
    assert!(caret.rect[0] > r.x + r.w * 0.35, "caret is centred, not on the left: {} in {:?}", caret.rect[0], r);
}

/// Spec 04 §7.1: a windowed list's rows in view without a child are drawn
/// as placeholders in `surface.sunken`; rows with a child, and rows out
/// of view, are not.
#[test]
fn a_windowed_list_paints_placeholders_for_the_rows_it_does_not_have() {
    // Atoms 1..3: item_height, count, row. A 100 px list of 40 rows of
    // 20 px, holding row 1 only.
    let mut list = node(NodeKind::List, 2, 2, 1);
    list.props = (0, 2);
    let mut present = node(NodeKind::Box, 3, 3, 0);
    present.props = (2, 1);
    let mut fx = fixture(
        vec![
            StyleRecord { display: Display::Column, ..Default::default() },
            StyleRecord { display: Display::Column, height: Dim::Px(100), ..Default::default() },
            StyleRecord { height: Dim::Px(10), bg: ColorRef::role(Role::AccentBase.id()), ..Default::default() },
        ],
        vec![node(NodeKind::Box, 1, 1, 1), list, present],
        vec![(1, Value::Int(20)), (2, Value::Int(40)), (3, Value::Int(1))],
        &["item_height", "count", "row"],
        300.0,
        200.0,
    );
    let list = draw(&mut fx, 300, 200, 1.0);
    let sunken = linear(fx.theme.color(Role::SurfaceSunken));
    let placeholders: Vec<&Quad> = list.quads.iter().filter(|q| q.fill == sunken && q.rect[3] > 5.0).collect();
    // Five rows fit in 100 px; row 1 has a child, the other four are placeholders.
    assert_eq!(placeholders.len(), 4, "{placeholders:?}");
    assert!(placeholders.iter().all(|q| q.rect[1] >= 0.0 && q.rect[1] < 100.0), "in view only");
    assert!(!placeholders.iter().any(|q| (q.rect[1] - 24.0).abs() < 1.0), "row 1 is real, not a placeholder");
    assert!(list.quads.iter().any(|q| q.fill == linear(fx.theme.color(Role::AccentBase))), "the present row painted itself");
}

/// Spec 03 §3: a single-line field taller than its line centres its text
/// and caret; a field of exactly one line does not move them.
#[test]
fn a_tall_field_centres_its_text_and_caret() {
    let caret_y = |height: u16| {
        let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
        let field = StyleRecord { width: Dim::Px(120), height: Dim::Px(height), ..Default::default() };
        let mut nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Input, 2, 2, 0)];
        nodes[1].text = Some(TextRef::Inline("hello".into()));
        let mut fx = fixture(vec![col, field], nodes, vec![], &[], 200.0, 100.0);
        let ix = fx.session.lookup(2).unwrap();
        let editing = Some(Editing { node: ix, start: 0, end: 0, caret: 5, scroll_x: 0.0, caret_on: true });
        let list = paint(&mut Scene {
            session: &fx.session,
            layout: &fx.layout,
            theme: &fx.theme,
            text: &mut fx.text,
            atlas: &mut fx.atlas,
            images: &fx.images,
            scale: 1.0,
            size: (200, 100),
            focus: None,
            anims: &[],
            movers: &[],
            glides: &[],
            cache: &mut PaintCache::new(),
            editing,
            highlights: &[],
            now: 0.0,
            scenes_allowed: true,
            scores: &[],
            scrollbar_hot: None,
            scrollbars: &[],
        });
        let caret = list.quads.iter().find(|q| q.params[2] == 0.0 && q.rect[2] == 1.0).expect("caret");
        let glyph = list.quads.iter().find(|q| q.params[2] as u32 == TEXTURED).expect("glyph");
        (caret.rect[1], glyph.rect[1])
    };
    // The default text line is 24 px: a 24 px field has nothing to centre.
    let (c24, g24) = caret_y(24);
    let (c48, g48) = caret_y(48);
    assert_eq!(c48 - c24, 12.0, "the caret moved down by half the spare height");
    assert_eq!(g48 - g24, 12.0, "and so did the text");
}

// A window's surface format is whatever the platform offers, and on Metal
// that is BGRA — never the RGBA `FORMAT` the off-screen path uses. Before
// the renderer built a pipeline per format, the Mac aborted inside
// `Surface::configure` on the first frame: "Requested format
// Rgba8UnormSrgb is not in list of supported formats". This draws the same
// scene into a BGRA target and checks it comes out as the same picture with
// the channels swapped, which is the whole of what the platform asked for.
#[test]
fn a_bgra_target_draws_the_same_picture_with_its_channels_swapped() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [3; 4], ..Default::default() };
    let bg = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(40), height: Dim::Px(20), ..Default::default() };
    let mut fx = fixture(vec![col, bg], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 100.0, 100.0);
    let list = draw(&mut fx, 100, 100, 1.0);

    // The same texture the surface would hand over, in the order Metal wants.
    let tex = r.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("bgra"),
        size: wgpu::Extent3d { width: 100, height: 100, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    r.render(&mut st, Target::whole(&view, wgpu::TextureFormat::Bgra8UnormSrgb, (100, 100), 0.0), &list, &mut fx.atlas, &mut fx.images);

    let px = read_texture(&mut r, &tex, 100, 100);
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    let bgra = |c: [u8; 4]| [c[2], c[1], c[0], c[3]];
    assert!(close(pixel(&px, 100, 28, 18), bgra(accent), 2), "centre {:?}", pixel(&px, 100, 28, 18));
    assert!(close(pixel(&px, 100, 2, 2), bgra(surface), 2), "outside {:?}", pixel(&px, 100, 2, 2));
}

/// `read_back` only knows the off-screen target; this reads any texture.
fn read_texture(r: &mut Renderer, tex: &wgpu::Texture, w: u32, h: u32) -> Vec<u8> {
    let bpr = (w * 4).div_ceil(256) * 256;
    let buffer = r.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(bpr) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = r.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: Some(h) } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    r.queue().submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    r.device().poll(wgpu::PollType::wait_indefinitely()).expect("the copy lands");
    let mapped = slice.get_mapped_range().expect("the buffer is mapped");
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for row in 0..h {
        let start = (row * bpr) as usize;
        out.extend_from_slice(&mapped[start..start + (w * 4) as usize]);
    }
    out
}

// 03 §5 `spin`. The angle is not in the draw list: the vertex stage takes
// it from the clock in the uniforms. That is what lets the window redraw a
// spinning frame without repainting — so the property worth pinning is that
// the list does not depend on the clock at all, and that the picture still
// does.
fn spinning_bar() -> (Fx, DrawList) {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    // A 40 x 10 bar, so a quarter turn about its own centre is unmistakable.
    let bar = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(40), height: Dim::Px(10), animation: 1, ..Default::default() };
    let mut fx = fixture(vec![col, bar], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 100.0, 100.0);
    let list = draw(&mut fx, 100, 100, 1.0);
    (fx, list)
}

#[test]
fn a_spinning_node_paints_the_same_list_whatever_the_clock() {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let bar = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(40), height: Dim::Px(10), animation: 1, ..Default::default() };
    let nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)];
    let at = |now: f32| {
        let mut fx = fixture(vec![col, bar], nodes.clone(), vec![], &[], 100.0, 100.0);
        paint(&mut Scene {
            session: &fx.session,
            layout: &fx.layout,
            theme: &fx.theme,
            text: &mut fx.text,
            atlas: &mut fx.atlas,
            images: &fx.images,
            scale: 1.0,
            size: (100, 100),
            focus: None,
            anims: &[],
            movers: &[],
            glides: &[],
            cache: &mut PaintCache::new(),
            editing: None,
            highlights: &[],
            now,
            scenes_allowed: true,
            scores: &[],
            scrollbar_hot: None,
            scrollbars: &[],
        })
    };
    let a = at(0.0);
    let b = at(0.31);
    let c = at(97.5);
    assert_eq!(a, b, "the clock must not reach the draw list");
    assert_eq!(a, c, "not even most of two minutes later");
    assert!(a.wants_frame, "a spinning node still asks for the next frame");
    let bar_quad = a.quads.iter().find(|q| q.rect[2] == 40.0).expect("the bar");
    assert!(u32::try_from(bar_quad.params[2] as i64).is_ok_and(|f| f & SPINNING != 0), "and it is marked for the vertex stage");
}

/// A list drawn again is already in the instance buffer: the serial says
/// so, and the renderer writes nothing. A list without one -- built by
/// hand, as here and in the snapshot tool -- is uploaded every time.
#[test]
fn the_same_serial_is_not_uploaded_twice() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let target = r.offscreen(100, 100);
    let unnumbered = r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    assert!(!unnumbered.upload_skipped && unnumbered.instance_bytes > 0, "no serial: uploaded, {unnumbered:?}");
    let unnumbered = r.render_offscreen(&mut st, &target, 0.1, &list, &mut fx.atlas, &mut fx.images);
    assert!(!unnumbered.upload_skipped, "and uploaded again, since nothing says it is the same list");
    list.serial = 42;
    let first = r.render_offscreen(&mut st, &target, 0.2, &list, &mut fx.atlas, &mut fx.images);
    assert!(!first.upload_skipped && first.instance_bytes == list.quads.len() * std::mem::size_of::<eui_render::Quad>(), "{first:?}");
    let again = r.render_offscreen(&mut st, &target, 0.3, &list, &mut fx.atlas, &mut fx.images);
    assert!(again.upload_skipped && again.instance_bytes == 0, "the same list: the clock moved, the buffer did not, {again:?}");
    assert_eq!((again.quads, again.runs, again.passes, again.submits), (first.quads, first.runs, 1, 1), "but it is drawn");
    list.serial = 43;
    let next = r.render_offscreen(&mut st, &target, 0.4, &list, &mut fx.atlas, &mut fx.images);
    assert!(!next.upload_skipped, "another serial is another list, alike or not");
    // Another session's buffer knows nothing of this one.
    let mut other = r.session();
    let elsewhere = r.render_offscreen(&mut other, &target, 0.5, &list, &mut fx.atlas, &mut fx.images);
    assert!(!elsewhere.upload_skipped);
}

#[test]
fn the_clock_turns_a_spinning_node_a_quarter_of_the_way_round() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, list) = spinning_bar();
    // One revolution per 1.2 s, so 0.3 s is a right angle: the horizontal
    // bar stands up, about a centre that does not move.
    let shot = |r: &mut Renderer, st: &mut SessionTextures, fx: &mut Fx, now: f64| {
        let target = r.offscreen(100, 100);
        r.render_offscreen(st, &target, now, &list, &mut fx.atlas, &mut fx.images);
        r.read_back(&target).unwrap()
    };
    let flat = shot(&mut r, &mut st, &mut fx, 0.0);
    let upright = shot(&mut r, &mut st, &mut fx, 0.3);
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    // The bar is 40 x 10 at the origin, so its centre is (20, 5).
    let (cx, cy) = (20, 5);
    // Lying down: far along x is bar, far along y is not.
    assert!(close(pixel(&flat, 100, cx + 15, cy), accent, 2), "flat, along x: {:?}", pixel(&flat, 100, cx + 15, cy));
    assert!(close(pixel(&flat, 100, cx, cy + 15), surface, 2), "flat, along y: {:?}", pixel(&flat, 100, cx, cy + 15));
    // Stood up: the other way about, and the same list drew both.
    assert!(close(pixel(&upright, 100, cx, cy + 15), accent, 2), "upright, along y: {:?}", pixel(&upright, 100, cx, cy + 15));
    assert!(close(pixel(&upright, 100, cx + 15, cy), surface, 2), "upright, along x: {:?}", pixel(&upright, 100, cx + 15, cy));
    // The centre is on either way: a spin turns a node, it does not move it.
    assert!(close(pixel(&flat, 100, cx, cy), accent, 2));
    assert!(close(pixel(&upright, 100, cx, cy), accent, 2));
}

// Two windows on one device: what the renderer shares between them and what
// it must not. The glyph texture is the "must not" — a session uploads only
// the atlas rows that changed since its own last frame, so if both windows
// wrote into one texture the second would overwrite the first's glyphs and
// the first would then draw whatever the second had left there. It has a
// security half too (a worker picks its own uv, so one texture is one app
// reading another's text), but this is the half a test can see.
#[test]
fn a_second_window_does_not_draw_over_the_first_windows_glyphs() {
    let Some(mut r) = gpu() else { return };
    let mut one = r.session();
    let mut two = r.session();
    let scene = |s: &str| {
        let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
        fixture(vec![col], vec![node(NodeKind::Box, 1, 1, 1), text(2, 0, s)], vec![], &[], 120.0, 40.0)
    };
    let shot = |r: &mut Renderer, st: &mut SessionTextures, fx: &mut Fx| {
        let list = draw(fx, 120, 40, 1.0);
        let target = r.offscreen(120, 40);
        r.render_offscreen(st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
        r.read_back(&target).unwrap()
    };

    let mut a = scene("Wig");
    let mut b = scene("Mox");
    let first = shot(&mut r, &mut one, &mut a);
    // The other window packs different glyphs at the same places in its own
    // atlas, and uploads them.
    let _ = shot(&mut r, &mut two, &mut b);
    // Now the first window draws again. Its atlas has not changed, so it
    // uploads nothing: everything it draws comes from the texture it left
    // behind, which is exactly what a shared one would no longer hold.
    let again = shot(&mut r, &mut one, &mut a);
    assert_eq!(first, again, "the first window's text must survive the second window's frame");
    assert!(first.chunks(4).any(|p| p[0] != first[0] || p[1] != first[1] || p[2] != first[2]), "the frame has to have drawn some text to be worth comparing");
}

/// `overflow: clip` is honoured by anything that asks for it, not only by
/// the two node kinds that scroll.
///
/// It was in the protocol and read nowhere: the whole repository consulted
/// `style.overflow` once, in the layout, and only to ask whether it was
/// `Scroll`. A box that asked to be trimmed kept the clip of whatever
/// contained it, and its content painted over what followed — in the
/// gallery, one split panel spilling onto the card below it.
#[test]
fn a_box_that_asks_to_be_clipped_is_clipped() {
    let root = StyleRecord { display: Display::Column, ..Default::default() };
    let clipper = StyleRecord { display: Display::Column, width: Dim::Px(100), height: Dim::Px(40), overflow: Overflow::Clip, ..Default::default() };
    let tall = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(100), height: Dim::Px(400), ..Default::default() };
    let nodes = vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 1), node(NodeKind::Box, 3, 3, 0)];
    let mut fx = fixture(vec![root, clipper, tall], nodes, vec![], &[], 200.0, 200.0);
    let list = draw(&mut fx, 200, 200, 1.0);

    // Clipping is a scissor, not a layout: the child keeps its 400 px. What
    // has to be true is that the run carrying it is scissored to the 40 px
    // its parent asked for, and not to the window.
    let child = list.quads.iter().position(|q| q.rect[3] > 100.0).expect("the tall child");
    let run = list.runs.iter().find(|r| child as u32 >= r.first && (child as u32) < r.first + r.count).expect("a run carrying it");
    let clip = list.clips.get(run.clip as usize).copied().expect("its clip");
    assert!(clip[3] <= 40, "the child must be trimmed to its parent's 40 px, not left at {} px", clip[3]);
}

/// 03 §1.2: a scene renders into a target of its own and the list samples
/// it through one quad.
///
/// The picture itself is not a conformance surface — two conforming clients
/// may shade a cube differently, because `sin`, the filtering and the fill
/// rule are the adapter's. What is pinned here is the mechanism: that ink
/// arrives in the middle of the node, that the clear colour survives outside
/// it, and that the quad's own rounded corner is still cut out of it. A
/// fourth assertion about the shading would be a promise this protocol does
/// not make.
#[test]
fn a_scene_draws_into_its_own_target_and_composites_as_one_quad() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let node = 7u64;
    list.scenes = vec![eui_render::SceneDraw {
        id: node,
        rect: [10.0, 10.0, 80.0, 80.0],
        shader: [0; 32],
        mesh: [0; 32],
        // No `params`; an opaque orange `tint`.
        uniforms: [0.0, 0.0, 0.0, 0.0, 0.9, 0.5, 0.15, 1.0],
        clear: [0.0, 0.0, 0.0, 0.0],
        flags: eui_render::SCENE_DEPTH | eui_render::SCENE_ANIMATED,
        fps: 60,
    }];
    let flags = eui_render::SCENE as f32;
    list.quads = vec![Quad {
        rect: [10.0, 10.0, 80.0, 80.0],
        // A big radius, so the corner test below is testing something.
        params: [20.0, 0.0, flags, 1.0],
        uv: [0.0, 0.0, 1.0, 1.0],
        ..Quad::default()
    }];
    // Slot one: the run names the scene by index plus one.
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 1 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 1.0, 1.0];
    list.wants_frame = false;
    list.serial = 11;

    let target = r.offscreen(100, 100);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let at = |x: usize, y: usize| {
        let i = (y * 100 + x) * 4;
        [px[i], px[i + 1], px[i + 2]]
    };

    // The middle of the node: the cube is there, so it is neither the page's
    // blue nor the scene's transparent clear.
    let middle = at(50, 50);
    assert!(middle[0] > 30, "the cube should have landed in the middle of the node: {middle:?}");
    assert!(middle[0] > middle[2], "and it should be the orange it was tinted, not the page behind it: {middle:?}");

    // Outside the node, the page's own clear colour, untouched.
    let outside = at(2, 2);
    assert_eq!(outside, [0, 0, 255], "outside the node the frame's clear colour stands");

    // The quad's rounded corner is cut out of the scene, which is the whole
    // point of compositing rather than drawing the scene into the frame: the
    // shader knows nothing about the radius.
    let corner = at(12, 12);
    assert_eq!(corner, [0, 0, 255], "the corner radius clips the scene: {corner:?}");
}

/// A run naming a scene that has no target draws nothing, rather than
/// sampling whatever was bound to group 2 before it.
///
/// The frame still arrives. That is the rule every other check on this path
/// follows — a clip out of range is skipped, a bad canvas path is skipped —
/// and it is what lets a scene whose shader is still compiling show its own
/// background instead of a hole or a crash.
#[test]
fn a_run_naming_a_scene_that_is_not_there_draws_nothing() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    list.quads = vec![Quad { rect: [10.0, 10.0, 80.0, 80.0], params: [0.0, 0.0, eui_render::SCENE as f32, 1.0], ..Quad::default() }];
    // Slot three, with no scenes in the list at all.
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 3 }];
    list.clips = vec![[0, 0, 100, 100]];
    list.clear = [0.0, 0.0, 1.0, 1.0];
    list.wants_frame = false;
    list.serial = 12;
    let target = r.offscreen(100, 100);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let i = (50 * 100 + 50) * 4;
    assert_eq!([px[i], px[i + 1], px[i + 2]], [0, 0, 255], "nothing was drawn, and the frame still came");
}

/// A scene is part of its own backdrop.
///
/// The snapshot pass replays the frame's early runs to build what a frosted
/// pane sees behind it. Before scenes existed it bound the empty texture to
/// every one of those runs, because none of them could want anything else —
/// and a scene under a `blur` would have shown a hole exactly where the
/// frost is. This is the vector that keeps the two features from quietly
/// cancelling each other.
#[test]
fn a_frosted_pane_over_a_scene_frosts_the_scene() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let node = 11u64;
    list.scenes = vec![eui_render::SceneDraw {
        id: node,
        rect: [0.0, 0.0, 100.0, 100.0],
        shader: [0; 32],
        mesh: [0; 32],
        // Opaque green, so what shows through the frost is unmistakably the
        // scene and not the frame's blue clear.
        uniforms: [0.0, 0.0, 0.0, 0.0, 0.1, 0.9, 0.2, 1.0],
        clear: [0.0, 0.0, 0.0, 0.0],
        flags: eui_render::SCENE_DEPTH,
        fps: 0,
    }];
    list.quads = vec![
        // The scene, filling the frame.
        Quad { rect: [0.0, 0.0, 100.0, 100.0], params: [0.0, 0.0, eui_render::SCENE as f32, 1.0], uv: [0.0, 0.0, 1.0, 1.0], ..Quad::default() },
        // A clear pane over its middle: no fill of its own, so everything it
        // shows is what the backdrop gave it.
        Quad { rect: [25.0, 25.0, 50.0, 50.0], params: [0.0, 0.0, BLURRED as f32, 1.0], fill: [0.0, 0.0, 0.0, 0.0], extra: [0.0, 0.0, 4.0, 0.0], ..Quad::default() },
    ];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 1 }, eui_render::Run { clip: 0, chain: 0, first: 1, count: 1, scene: 0 }];
    list.clips = vec![[0, 0, 100, 100]];
    // Blue, so a hole in the backdrop would be obvious.
    list.clear = [0.0, 0.0, 1.0, 1.0];
    list.backdrop = Some(eui_render::Backdrop { rect: [0, 0, 100, 100], first: 1, sigmas: vec![4.0] });
    list.wants_frame = false;
    list.serial = 13;

    let target = r.offscreen(100, 100);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let i = (50 * 100 + 50) * 4;
    let under = [px[i], px[i + 1], px[i + 2]];
    assert!(under[1] > under[2], "the frost should show the scene's green, not a hole onto the frame: {under:?}");
}

/// 03 §1.2: a `scene` node in a tree becomes one entry in the list's scenes
/// and one quad, in a run that names it.
///
/// The counting is the point. One scene and one quad, not one per frame of
/// something: a scene that turns is the *same* list redrawn with a later
/// clock, which is what lets `gpu_only` repeat it without waking the worker.
#[test]
fn a_scene_node_becomes_one_scene_and_one_quad_that_names_it() {
    let root = StyleRecord { display: Display::Stack, width: Dim::Px(100), height: Dim::Px(100), ..Default::default() };
    let box_ = StyleRecord { width: Dim::Px(60), height: Dim::Px(40), ..Default::default() };
    let mut fx = fixture(
        vec![root, box_],
        vec![node(NodeKind::Box, 1, 1, 1), FlatNode { props: (0, 3), ..node(NodeKind::Scene, 2, 2, 0) }],
        vec![(1, Value::Asset([5; 32])), (2, Value::List(vec![Value::Float(0.25), Value::Int(2), Value::Float(1.0)])), (3, Value::Bool(true))],
        &["shader", "uniforms", "playing"],
        100.0,
        100.0,
    );
    let list = draw(&mut fx, 100, 100, 1.0);

    assert_eq!(list.scenes.len(), 1, "one node, one scene");
    let s = &list.scenes[0];
    assert_eq!(s.shader, [5; 32], "the module the node named");
    assert_eq!(s.mesh, [0; 32], "no mesh named, so the client's own");
    assert_eq!(s.rect, [0.0, 0.0, 60.0, 40.0], "the box the layout gave it");
    // Ints and floats both land in the block; the rest stays zero.
    assert_eq!(s.uniforms, [0.25, 2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    assert!(s.flags & eui_render::SCENE_ANIMATED != 0, "`playing` is what asks for a clock");
    assert!(list.wants_frame, "and a scene with a clock asks for the next frame");

    let quads: Vec<_> = list.quads.iter().filter(|q| q.params[2] as u32 & eui_render::SCENE != 0).collect();
    assert_eq!(quads.len(), 1, "composited as exactly one quad");
    assert_eq!(quads[0].rect, [0.0, 0.0, 60.0, 40.0]);
    let naming: Vec<_> = list.runs.iter().filter(|r| r.scene == 1).collect();
    assert_eq!(naming.len(), 1, "one run names the scene, and it is the quad's");
    assert_eq!(naming[0].count, 1);
}

/// A scene with no `playing` draws once and asks for nothing.
///
/// This is the half of the bargain that keeps `10 §1`'s zero-wakeup line
/// true: an application with a still scene on screen is an application at
/// rest, and the client must not be the thing that wakes it.
#[test]
fn a_scene_that_is_not_playing_asks_for_no_frame() {
    let root = StyleRecord { display: Display::Stack, width: Dim::Px(100), height: Dim::Px(100), ..Default::default() };
    let box_ = StyleRecord { width: Dim::Px(60), height: Dim::Px(40), ..Default::default() };
    let mut fx =
        fixture(vec![root, box_], vec![node(NodeKind::Box, 1, 1, 1), FlatNode { props: (0, 1), ..node(NodeKind::Scene, 2, 2, 0) }], vec![(1, Value::Asset([5; 32]))], &["shader"], 100.0, 100.0);
    let list = draw(&mut fx, 100, 100, 1.0);
    assert_eq!(list.scenes.len(), 1);
    assert!(list.scenes[0].flags & eui_render::SCENE_ANIMATED == 0);
    assert!(!list.wants_frame, "a still scene wakes nothing");
}

/// 08 §4: a session that was not granted `scene` cannot run a module the
/// server wrote.
///
/// Not "the scene fails to draw" — there is nothing to fail. No `SceneDraw`
/// is built, so no target is made, no module is fetched and nothing is
/// compiled; the node paints its own background, which is what any node with
/// no content does. This is the vector that makes deny-by-default a property
/// of the code path rather than of a check somewhere in it.
#[test]
fn a_session_without_the_grant_cannot_run_a_module_the_server_wrote() {
    let root = StyleRecord { display: Display::Stack, width: Dim::Px(100), height: Dim::Px(100), ..Default::default() };
    let box_ = StyleRecord { bg: ColorRef::role(Role::SurfaceBase.id()), width: Dim::Px(60), height: Dim::Px(40), ..Default::default() };
    let mut fx = fixture(
        vec![root, box_],
        vec![node(NodeKind::Box, 1, 1, 1), FlatNode { props: (0, 2), ..node(NodeKind::Scene, 2, 2, 0) }],
        vec![(1, Value::Asset([5; 32])), (2, Value::Bool(true))],
        &["shader", "playing"],
        100.0,
        100.0,
    );
    let list = draw_ungranted(&mut fx, 100, 100);
    assert!(list.scenes.is_empty(), "no scene is built");
    assert!(list.quads.iter().all(|q| q.params[2] as u32 & eui_render::SCENE == 0), "and no quad samples one");
    assert!(list.runs.iter().all(|r| r.scene == 0), "and no run names one");
    assert!(!list.wants_frame, "and a `playing` it never read wakes nothing");
    // The node is still there, and still wearing its own background.
    assert!(list.quads.iter().any(|q| q.rect == [0.0, 0.0, 60.0, 40.0]), "the node paints as an ordinary box");
}

/// 10 §1: a scene that is not moving costs the next frame nothing.
///
/// Its target already holds the right pixels, so no pass is encoded and
/// nothing is submitted — the same bargain `uploaded == serial` strikes for
/// the instance buffer, one level up. This is the half of the scene story
/// that keeps the zero-wakeup line honest: a still scene on screen is not a
/// reason to do work, and the client must not make it one.
#[test]
fn a_still_scene_is_not_drawn_twice() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    list.scenes = vec![eui_render::SceneDraw {
        id: 21,
        rect: [0.0, 0.0, 64.0, 64.0],
        shader: [0; 32],
        mesh: [0; 32],
        uniforms: [0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.9, 1.0],
        clear: [0.0; 4],
        // Not playing: no clock, so nothing about it changes between frames.
        flags: eui_render::SCENE_DEPTH,
        fps: 0,
    }];
    list.quads = vec![Quad { rect: [0.0, 0.0, 64.0, 64.0], params: [0.0, 0.0, eui_render::SCENE as f32, 1.0], uv: [0.0, 0.0, 1.0, 1.0], ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 1 }];
    list.clips = vec![[0, 0, 64, 64]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    list.serial = 21;

    let target = r.offscreen(64, 64);
    let first = r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let again = r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    assert!(first.passes > again.passes, "the first frame drew the scene: {} then {}", first.passes, again.passes);
    assert_eq!(again.passes, 1, "the second frame is the one pass every frame has");

    // And the picture is still there, which is the point: the target was
    // kept, not skipped.
    let px = r.read_back(&target).unwrap();
    let i = (32 * 64 + 32) * 4;
    assert!(px[i + 2] > 30, "the scene is still on screen after the frame that did not redraw it");
}

/// 08 §6: a session cannot ask for more render targets than its quota.
///
/// The case is a virtualised `list` of ten thousand rows with a scene in
/// each. Past the cap a scene draws its own background, which is what one
/// whose module has not compiled yet already does — so nothing new is asked
/// of the application, and the client cannot be made to allocate without
/// bound by a tree that is cheap to send.
#[test]
fn a_session_cannot_ask_for_more_targets_than_its_quota() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    let many = eui_render::scene::MAX_TARGETS * 3;
    list.scenes = (0..many)
        .map(|i| eui_render::SceneDraw {
            id: i as u64 + 1,
            rect: [0.0, 0.0, 64.0, 64.0],
            shader: [0; 32],
            mesh: [0; 32],
            uniforms: [0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.9, 1.0],
            clear: [0.0; 4],
            flags: eui_render::SCENE_DEPTH,
            fps: 0,
        })
        .collect();
    list.quads = (0..many).map(|_| Quad { rect: [0.0, 0.0, 64.0, 64.0], params: [0.0, 0.0, eui_render::SCENE as f32, 1.0], uv: [0.0, 0.0, 1.0, 1.0], ..Quad::default() }).collect();
    list.runs = (0..many).map(|i| eui_render::Run { clip: 0, chain: 0, first: i as u32, count: 1, scene: i as u32 + 1 }).collect();
    list.clips = vec![[0, 0, 64, 64]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    list.serial = 31;

    let target = r.offscreen(64, 64);
    let stats = r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    // One pass per scene that got a target, plus the frame's own.
    assert_eq!(stats.passes, eui_render::scene::MAX_TARGETS + 1, "the quota holds: {} passes", stats.passes);
}

/// A module the server sent is what draws.
///
/// Up to here every scene test has drawn the client's own cube, which
/// proves the plumbing and not the point. This one hands the renderer a
/// module of its own — flat green, ignoring the tint entirely — and looks
/// at the pixels: the built-in shader would have drawn the red it was
/// tinted, so green is proof that the server's program ran.
#[test]
fn a_module_the_server_sent_is_what_draws() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    // The contract `eui-shader` enforces: these names, these signatures,
    // and one binding. A module shaped otherwise never reaches this point.
    let src = "
struct Scene {
    mvp: mat4x4<f32>,
    time: vec4<f32>,
    size: vec4<f32>,
    params: vec4<f32>,
    tint: vec4<f32>,
}
@group(0) @binding(0) var<uniform> u: Scene;
struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}
struct VOut { @builtin(position) pos: vec4<f32> }
@vertex fn vs_main(in: VIn) -> VOut {
    var o: VOut;
    o.pos = u.mvp * vec4<f32>(in.pos, 1.0);
    return o;
}
@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(0.0, 1.0, 0.0, 1.0); }
";
    let hash = [77u8; 32];
    r.load_shader(hash, src).expect("the module compiles");
    list.scenes = vec![eui_render::SceneDraw {
        id: 41,
        rect: [0.0, 0.0, 64.0, 64.0],
        shader: hash,
        mesh: [0; 32],
        // Red, which the module above pointedly does not use.
        uniforms: [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0],
        clear: [0.0; 4],
        flags: eui_render::SCENE_DEPTH,
        fps: 0,
    }];
    list.quads = vec![Quad { rect: [0.0, 0.0, 64.0, 64.0], params: [0.0, 0.0, eui_render::SCENE as f32, 1.0], uv: [0.0, 0.0, 1.0, 1.0], ..Quad::default() }];
    list.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 1 }];
    list.clips = vec![[0, 0, 64, 64]];
    list.clear = [0.0, 0.0, 0.0, 1.0];
    list.wants_frame = false;
    list.serial = 41;

    let target = r.offscreen(64, 64);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let i = (32 * 64 + 32) * 4;
    let middle = [px[i], px[i + 1], px[i + 2]];
    assert!(middle[1] > 200 && middle[0] < 60, "the server's shader drew, not the client's: {middle:?}");

    // Compiled modules are capped per process: past the cap the one drawn
    // longest ago goes, pipelines and all. Its source stays, because the
    // worker sends a module once and never again, so the scene that names
    // it next compiles it afresh and still draws.
    for n in 0..=eui_render::gpu::MAX_SCENE_MODULES as u8 {
        r.load_shader([n.wrapping_add(128); 32], src).expect("compiles");
    }
    let (_, empty) = spinning_bar();
    r.render_offscreen(&mut st, &target, 0.0, &empty, &mut fx.atlas, &mut fx.images);
    assert!(r.scene_modules_held() <= eui_render::gpu::MAX_SCENE_MODULES, "{} held", r.scene_modules_held());
    // The frame without scenes dropped the target too, so this one is drawn
    // afresh: black unless the module compiled again.
    list.serial = 42;
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    let px = r.read_back(&target).unwrap();
    let again = [px[i], px[i + 1], px[i + 2]];
    assert!(again[1] > 200 && again[0] < 60, "an evicted module compiles again from its source: {again:?}");
}

/// A module the driver's own front end refuses leaves the session standing.
///
/// This is the test the error scopes exist for. wgpu's default for an
/// uncaptured validation error is a panic — in the window process, which
/// holds the display, TLS and the pin store for every session — and 08 §10
/// promises that a failure ends a session with a reason and leaves the
/// window up. Here the module never even names the entry points the client
/// compiles, so the pipeline cannot be built; the renderer must say so and
/// carry on.
#[test]
fn a_module_the_driver_refuses_does_not_take_the_window_with_it() {
    let Some(mut r) = gpu() else { return };
    let refused = r.load_shader([78; 32], "@fragment fn nope() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }");
    // It may compile as a module and fail later at pipeline creation, or
    // fail here; either way it is a `Result`, and the process is alive to
    // read it.
    let _ = refused;
    let hash = [79u8; 32];
    assert!(r.load_shader(hash, "this is not WGSL at all").is_err(), "nonsense is refused as a value, not as a panic");
    // And the renderer still works afterwards.
    let mut st = r.session();
    let (mut fx, list) = spinning_bar();
    let target = r.offscreen(32, 32);
    r.render_offscreen(&mut st, &target, 0.0, &list, &mut fx.atlas, &mut fx.images);
    assert!(r.read_back(&target).is_ok(), "the renderer is still drawing");
}

/// A scene may be drawn four times over and resolved.
///
/// The one thing the 2D pipeline cannot smooth for it: a quad's own edge is
/// antialiased by the signed distance, and a triangle's inside the target is
/// not. What is checked here is the wiring, because that is what breaks — a
/// resolve target attached wrongly gives a blank texture, not a jagged one,
/// and the scene would silently disappear.
#[test]
fn a_scene_may_be_multisampled_and_still_arrives() {
    let Some(mut r) = gpu() else { return };
    let multisamples = r.can_multisample_scenes();
    let mut st = r.session();
    let (mut fx, mut list) = spinning_bar();
    list.clear = [0.0, 0.0, 0.0, 1.0];
    let draw_with = |r: &mut Renderer, st: &mut SessionTextures, fx: &mut Fx, flags: u32, id: u64| {
        let mut list2 = list.clone();
        list2.scenes =
            vec![eui_render::SceneDraw { id, rect: [0.0, 0.0, 64.0, 64.0], shader: [0; 32], mesh: [0; 32], uniforms: [0.0, 0.0, 0.0, 0.0, 0.95, 0.95, 0.95, 1.0], clear: [0.0; 4], flags, fps: 0 }];
        list2.quads = vec![Quad { rect: [0.0, 0.0, 64.0, 64.0], params: [0.0, 0.0, eui_render::SCENE as f32, 1.0], uv: [0.0, 0.0, 1.0, 1.0], ..Quad::default() }];
        list2.runs = vec![eui_render::Run { clip: 0, chain: 0, first: 0, count: 1, scene: 1 }];
        list2.clips = vec![[0, 0, 64, 64]];
        list2.clear = [0.0, 0.0, 0.0, 1.0];
        list2.wants_frame = false;
        list2.serial = id;
        let target = r.offscreen(64, 64);
        r.render_offscreen(st, &target, 0.0, &list2, &mut fx.atlas, &mut fx.images);
        r.read_back(&target).unwrap()
    };

    let hard = draw_with(&mut r, &mut st, &mut fx, eui_render::SCENE_DEPTH, 51);
    let soft = draw_with(&mut r, &mut st, &mut fx, eui_render::SCENE_DEPTH | eui_render::SCENE_MSAA, 52);

    // First and most important: the picture is still there. A resolve
    // attached wrongly loses the scene entirely, and quietly.
    let mid = (32 * 64 + 32) * 4;
    assert!(soft[mid] > 100, "the multisampled scene arrived: {}", soft[mid]);
    assert!(hard[mid] > 100, "and so did the single-sampled one");

    // Then, where the adapter can actually do it, the silhouette carries
    // values between the cube and the ground that the hard edge does not.
    if multisamples {
        let shades = |px: &[u8]| {
            let mut seen = std::collections::BTreeSet::new();
            for x in 0..64 {
                seen.insert(px[(20 * 64 + x) * 4]);
            }
            seen.len()
        };
        assert!(shades(&soft) > shades(&hard), "four samples give more shades across the edge: {} against {}", shades(&soft), shades(&hard));
    }
}

/// And the other half of that line: a scene that names **no** module draws
/// without the grant.
///
/// What a person consents to is running a program the server wrote. A scene
/// with no `shader` compiles nothing third-party — it is the client's own
/// module over the client's own cube — so asking for consent would have been
/// a toll on nothing, and the demonstration of the kind would be invisible
/// to anyone who had not read a manual.
#[test]
fn a_scene_that_names_no_module_draws_without_the_grant() {
    let root = StyleRecord { display: Display::Stack, width: Dim::Px(100), height: Dim::Px(100), ..Default::default() };
    let box_ = StyleRecord { width: Dim::Px(60), height: Dim::Px(40), ..Default::default() };
    let mut fx = fixture(
        vec![root, box_],
        // `playing` and a mesh, and pointedly no `shader`.
        vec![node(NodeKind::Box, 1, 1, 1), FlatNode { props: (0, 2), ..node(NodeKind::Scene, 2, 2, 0) }],
        vec![(1, Value::Bool(true)), (2, Value::Asset([9; 32]))],
        &["playing", "mesh"],
        100.0,
        100.0,
    );
    let list = draw_ungranted(&mut fx, 100, 100);
    assert_eq!(list.scenes.len(), 1, "it draws");
    assert_eq!(list.scenes[0].shader, [0; 32], "with the client's own module");
    assert_eq!(list.scenes[0].mesh, [9; 32], "and the shape the server sent, which is data and not a program");
    assert!(list.quads.iter().any(|q| q.params[2] as u32 & eui_render::SCENE != 0), "and a quad samples it");
}

/// 03 §1: "`sizer` — an **invisible** box that only imposes constraints."
///
/// It had no arm in `paint.rs`, so it drew its background, its border and
/// its shadow exactly like a `box`. The word in the table is the whole
/// specification of the kind, and it was the one thing the renderer did not
/// do. Its children still paint: what is invisible is the node, not what is
/// inside it.
#[test]
fn a_sizer_draws_nothing_of_its_own_and_its_children_still_draw() {
    let decorated = StyleRecord {
        bg: ColorRef::role(Role::AccentBase.id()),
        border_width: [2, 2, 2, 2],
        border_color: ColorRef::role(Role::AccentBase.id()),
        shadow: 1,
        width: Dim::Px(100),
        height: Dim::Px(40),
        ..Default::default()
    };
    let child = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(20), height: Dim::Px(10), ..Default::default() };

    // The same tree twice, differing only in the kind of the middle node.
    let count = |kind: NodeKind| {
        let mut fx = fixture(
            vec![StyleRecord { display: Display::Column, ..Default::default() }, decorated, child],
            vec![node(NodeKind::Box, 1, 1, 1), node(kind, 2, 2, 1), node(NodeKind::Box, 3, 3, 0)],
            vec![],
            &[],
            200.0,
            100.0,
        );
        draw(&mut fx, 200, 100, 1.0).quads.len()
    };

    let as_box = count(NodeKind::Box);
    let as_sizer = count(NodeKind::Sizer);
    assert!(as_box > as_sizer, "a decorated box draws more than an invisible one: {as_box} vs {as_sizer}");
    assert_eq!(as_sizer, 1, "exactly the child's quad, and nothing the sizer would have drawn");
}

// ---------------------------------------------------- gradients, 02 §5.3

/// A fixture whose batch defines `pre` — gradients, colours — before its
/// styles, as a server must (02 §5: a definition precedes its use).
fn fixture_after(pre: Vec<Op>, styles: Vec<StyleRecord>, nodes: Vec<FlatNode>, w: f32, h: f32) -> Fx {
    let mut ops = pre;
    ops.extend(styles.into_iter().enumerate().map(|(i, r)| Op::DefStyle { id: i as u32 + 1, record: r }));
    ops.push(Op::Mount(Subtree { nodes, props: vec![], handlers: Vec::new() }));
    let mut session = Session::new();
    session.apply(Batch { seq: 1, ops }).unwrap();
    let theme = Theme::default().resolve(Viewer::default());
    let mut text = TextEngine::new();
    let mut layout = Layout::new();
    layout.compute(&mut Env { session: &session, theme: &theme, text: &mut text }, Size::new(w, h));
    Fx { session, layout, theme, text, atlas: Atlas::new(), images: ImageAtlas::new() }
}

fn stop(role: Role, at: u8) -> GradientStop {
    GradientStop { color: ColorRef::role(role.id()), at }
}

/// One `w` x `h` box at the origin wearing gradient 1, drawn at 1x.
fn gradient_box(angle: u16, stops: &[GradientStop], w: u16, h: u16, extra: impl Fn(&mut StyleRecord)) -> (Fx, DrawList) {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
    let mut card = StyleRecord { bg: ColorRef::gradient(1), width: Dim::Px(w), height: Dim::Px(h), ..Default::default() };
    extra(&mut card);
    let pre = vec![Op::DefColor { id: 1, rgba: 0xFF80B5FF }, Op::DefGradient { id: 1, gradient: Gradient::new(angle, stops).unwrap() }];
    let mut fx = fixture_after(pre, vec![col, card], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], 200.0, 200.0);
    let list = draw(&mut fx, 200, 200, 1.0);
    (fx, list)
}

fn gradient_quad(list: &DrawList) -> Quad {
    *list.quads.iter().find(|q| q.params[2] as u32 & GRADIENT != 0).expect("a gradient quad")
}

#[test]
fn a_gradient_background_carries_its_stops_in_the_quad() {
    // Two stops: the second is the middle and the last, at the same place.
    let (fx, list) = gradient_box(90, &[stop(Role::AccentBase, 0), stop(Role::DangerBase, 255)], 80, 40, |_| {});
    let q = gradient_quad(&list);
    let accent = linear(fx.theme.color(Role::AccentBase));
    let danger = linear(fx.theme.color(Role::DangerBase));
    assert_eq!(q.fill, accent, "the first stop is the fill");
    let mid = unpack4([q.from[0], q.from[1], q.from[2], q.from[3]]);
    let last = unpack4([q.from[4], q.from[5], q.from[6], q.from[7]]);
    assert_eq!((mid, last), (unpack4(pack4(danger)), unpack4(pack4(danger))));
    assert_eq!(q.uv, [0.0, 1.0, 1.0, 90.0], "positions as fractions, then the angle");
    assert_eq!(q.bounce, 0.0);
    // Three, one a literal, with Tailwind's via-50%; and the corner code.
    let (_, list) = gradient_box(Gradient::TO_TOP_RIGHT, &[stop(Role::AccentBase, 26), GradientStop { color: ColorRef::literal(1), at: 128 }, stop(Role::InfoBase, 230)], 80, 40, |r| {
        r.radius = 3;
        r.border_width = [1; 4];
        r.border_color = ColorRef::role(Role::BorderDefault.id());
    });
    let q = gradient_quad(&list);
    assert_eq!(q.from[0..4], pack4(linear(0xFF80B5FF)), "the literal is the middle stop");
    assert_eq!(q.uv[3], 360.0, "to top right");
    assert!((q.uv[0] - 26.0 / 255.0).abs() < 1e-6 && (q.uv[1] - 128.0 / 255.0).abs() < 1e-6);
    assert!(q.params[0] > 0.0 && q.params[1] == 1.0, "and it keeps its radius and its border");
    // A gradient is never a colour for anything else that asks for one.
    assert_eq!(resolve_color(&fx.session, &fx.theme, ColorRef::gradient(1)), None);
}

/// Read one pixel of a list drawn at `now`.
fn shot_at(r: &mut Renderer, st: &mut SessionTextures, fx: &mut Fx, list: &DrawList, now: f64, w: u32, h: u32) -> Vec<u8> {
    let target = r.offscreen(w, h);
    r.render_offscreen(st, &target, now, list, &mut fx.atlas, &mut fx.images);
    r.read_back(&target).unwrap()
}

fn srgb_mid(a: [u8; 4], b: [u8; 4]) -> [u8; 4] {
    [((u16::from(a[0]) + u16::from(b[0])) / 2) as u8, ((u16::from(a[1]) + u16::from(b[1])) / 2) as u8, ((u16::from(a[2]) + u16::from(b[2])) / 2) as u8, 255]
}

#[test]
fn a_gradient_runs_from_its_first_stop_to_its_last_in_srgb() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let stops = [stop(Role::AccentBase, 0), stop(Role::DangerBase, 255)];
    // To the right: the left edge is the first stop, the right the last, and
    // half way is the mean of the two *sRGB* values, as CSS mixes them.
    let (mut fx, list) = gradient_box(90, &stops, 100, 20, |_| {});
    let px = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 200, 200);
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let danger = rgba_of(fx.theme.color(Role::DangerBase));
    assert!(close(pixel(&px, 200, 0, 10), accent, 3), "left: {:?} vs {accent:?}", pixel(&px, 200, 0, 10));
    assert!(close(pixel(&px, 200, 99, 10), danger, 3), "right: {:?} vs {danger:?}", pixel(&px, 200, 99, 10));
    let half = pixel(&px, 200, 50, 10);
    assert!(close(half, srgb_mid(accent, danger), 3), "half way: {half:?} vs {:?}", srgb_mid(accent, danger));
    assert!(close(pixel(&px, 200, 50, 2), half, 1) && close(pixel(&px, 200, 50, 17), half, 1), "and constant down a column");
    // To the bottom: the other axis.
    let (mut fx, list) = gradient_box(180, &stops, 20, 100, |_| {});
    let px = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 200, 200);
    assert!(close(pixel(&px, 200, 10, 0), accent, 3) && close(pixel(&px, 200, 10, 99), danger, 3));
    assert!(close(pixel(&px, 200, 2, 50), pixel(&px, 200, 17, 50), 1), "constant along a row");
    // 45 degrees on a square is to its top right corner, and the diagonal it
    // does not touch is the half-way line.
    let (mut fx, list) = gradient_box(45, &stops, 60, 60, |_| {});
    let px = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 200, 200);
    assert!(close(pixel(&px, 200, 15, 15), pixel(&px, 200, 45, 45), 2), "on the diagonal: alike");
    assert!(close(pixel(&px, 200, 59, 0), danger, 4) && close(pixel(&px, 200, 0, 59), accent, 4), "corner to corner");
}

#[test]
fn a_corner_gradient_follows_the_box_and_not_45_degrees() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let stops = [stop(Role::AccentBase, 0), stop(Role::DangerBase, 255)];
    // 02 §5.3: to top right on a 200 x 40 banner. The half-way line joins
    // the top-left and bottom-right corners, so (50, 10), a quarter of the
    // way along that diagonal, is half way — where at 45 degrees it would be
    // barely a third of the way.
    let (mut fx, list) = gradient_box(Gradient::TO_TOP_RIGHT, &stops, 200, 40, |_| {});
    let px = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 200, 200);
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let danger = rgba_of(fx.theme.color(Role::DangerBase));
    let mid = srgb_mid(accent, danger);
    assert!(close(pixel(&px, 200, 50, 10), mid, 4), "on the diagonal: {:?} vs {mid:?}", pixel(&px, 200, 50, 10));
    assert!(close(pixel(&px, 200, 150, 30), mid, 4), "the whole diagonal");
    assert!(close(pixel(&px, 200, 199, 0), danger, 4) && close(pixel(&px, 200, 0, 39), accent, 4), "and it ends in the corner it names");
    let (mut fx, list) = gradient_box(45, &stops, 200, 40, |_| {});
    let px = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 200, 200);
    assert!(!close(pixel(&px, 200, 50, 10), mid, 12), "45 degrees is another picture: {:?}", pixel(&px, 200, 50, 10));
}

#[test]
fn a_gradient_keeps_its_corners_its_border_and_its_opacity() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let stops = [stop(Role::AccentBase, 0), stop(Role::AccentBase, 255)];
    let (mut fx, list) = gradient_box(90, &stops, 100, 60, |r| {
        r.radius = 3; // 16 px
        r.border_width = [2; 4];
        r.border_color = ColorRef::role(Role::DangerBase.id());
    });
    let px = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 200, 200);
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    assert!(close(pixel(&px, 200, 1, 1), surface, 2), "the corner is rounded off: {:?}", pixel(&px, 200, 1, 1));
    assert!(close(pixel(&px, 200, 50, 0), rgba_of(fx.theme.color(Role::DangerBase)), 3), "the border is on top: {:?}", pixel(&px, 200, 50, 0));
    assert!(close(pixel(&px, 200, 50, 30), rgba_of(fx.theme.color(Role::AccentBase)), 3), "and the gradient inside");
    // Half opacity: half way to the surface, as a solid fill would be.
    let (mut fx, list) = gradient_box(90, &stops, 100, 60, |r| r.opacity = 128);
    let solid = {
        let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, ..Default::default() };
        let card = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(100), height: Dim::Px(60), opacity: 128, ..Default::default() };
        let mut sfx = fixture(vec![col, card], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 200.0, 200.0);
        let l = draw(&mut sfx, 200, 200, 1.0);
        shot_at(&mut r, &mut st, &mut sfx, &l, 0.0, 200, 200)
    };
    let px = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 200, 200);
    assert!(close(pixel(&px, 200, 50, 30), pixel(&solid, 200, 50, 30), 2), "{:?} vs {:?}", pixel(&px, 200, 50, 30), pixel(&solid, 200, 50, 30));
}

// ------------------------------------------------ pulse and bounce, 03 §5

fn animated_bar(animation: u8) -> (Fx, DrawList) {
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [8, 0, 0, 0], ..Default::default() };
    // 40 x 40 at (0, 32) — space index 8 is 32 px above it — so a bounce's
    // quarter, 10 px, stays inside the frame.
    let bar = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(40), height: Dim::Px(40), animation, ..Default::default() };
    let mut fx = fixture(vec![col, bar], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 1), text(3, 0, "Hi")], vec![], &[], 100.0, 100.0);
    let list = draw(&mut fx, 100, 100, 1.0);
    (fx, list)
}

#[test]
fn a_pulsing_or_bouncing_node_paints_the_same_list_whatever_the_clock() {
    for animation in [ANIMATION_PULSE, ANIMATION_BOUNCE, ANIMATION_PULSE | ANIMATION_BOUNCE | ANIMATION_SPIN] {
        let (_, a) = animated_bar(animation);
        assert!(a.wants_frame, "{animation}: it asks for the next frame");
        // Everything painted for the node carries it: the box and its glyphs.
        let bar = a.quads.iter().find(|q| q.rect[2] == 40.0).expect("the bar");
        let glyph = a.quads.iter().find(|q| q.params[2] as u32 & TEXTURED != 0).expect("a glyph");
        for q in [bar, glyph] {
            assert_eq!(q.params[2] as u32 & PULSING != 0, animation & ANIMATION_PULSE != 0, "{animation}");
            assert_eq!(q.bounce, if animation & ANIMATION_BOUNCE != 0 { 40.0 } else { 0.0 }, "{animation}: the node's height, for every quad of it");
        }
    }
    // The one field a bounce added to the instance: 128 bytes to 132 (the
    // gradient rides in fields a solid box leaves empty). 10 §4 prints it.
    assert_eq!(std::mem::size_of::<Quad>(), 132);
    // The factor and the lift are the clock's, not the list's.
    assert_eq!(pulse_factor(0.0), 1.0);
    assert!((pulse_factor(1.0) - 0.5).abs() < 1e-6, "half at the second");
    assert!((pulse_factor(2.0) - 1.0).abs() < 1e-6 && (pulse_factor(3.0) - 0.5).abs() < 1e-6, "every two seconds");
    assert!(pulse_factor(0.5) > 0.5 && pulse_factor(0.5) < 1.0);
    assert!((pulse_factor(0.5) - pulse_factor(1.5)).abs() < 1e-5, "down and up along the same curve");
    assert!((bounce_lift(0.0) - 0.25).abs() < 1e-6, "a quarter up at the top of the second");
    assert!(bounce_lift(0.5).abs() < 1e-6, "on the floor at the half");
    assert!(bounce_lift(0.25) > 0.2, "it falls slowly first, cubic-bezier(0.8, 0, 1, 1)");
    assert!(bounce_lift(0.75) > 0.2, "and rises fast first, cubic-bezier(0, 0, 0.2, 1)");
    assert!((bounce_lift(7.0) - 0.25).abs() < 1e-6, "once a second");
}

#[test]
fn pulse_dims_to_half_and_back_on_the_clock() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, list) = animated_bar(ANIMATION_PULSE);
    let full = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 100, 100);
    let half = shot_at(&mut r, &mut st, &mut fx, &list, 1.0, 100, 100);
    let back = shot_at(&mut r, &mut st, &mut fx, &list, 2.0, 100, 100);
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    // Inside the bar (laid out at y 32..72), clear of its text.
    let at = |px: &[u8]| pixel(px, 100, 35, 68);
    assert!(close(at(&full), accent, 2), "at 0 s, full strength: {:?}", at(&full));
    assert!(close(at(&back), accent, 2), "and again at 2 s");
    // Half opacity over the surface, blended in linear light like any other
    // opacity: somewhere strictly between, and not either end.
    let h = at(&half);
    assert!(!close(h, accent, 10) && !close(h, surface, 10), "at 1 s, half: {h:?}");
    // It is the same picture a solid half-opacity bar draws.
    let solid = {
        let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [8, 0, 0, 0], ..Default::default() };
        let bar = StyleRecord { bg: ColorRef::role(Role::AccentBase.id()), width: Dim::Px(40), height: Dim::Px(40), opacity: 128, ..Default::default() };
        let mut sfx = fixture(vec![col, bar], vec![node(NodeKind::Box, 1, 1, 1), node(NodeKind::Box, 2, 2, 0)], vec![], &[], 100.0, 100.0);
        let l = draw(&mut sfx, 100, 100, 1.0);
        shot_at(&mut r, &mut st, &mut sfx, &l, 0.0, 100, 100)
    };
    assert!(close(h, at(&solid), 2), "{h:?} vs {:?}", at(&solid));
}

#[test]
fn bounce_lifts_a_quarter_of_the_height_and_lands_at_the_half() {
    let Some(mut r) = gpu() else { return };
    let mut st = r.session();
    let (mut fx, list) = animated_bar(ANIMATION_BOUNCE);
    let accent = rgba_of(fx.theme.color(Role::AccentBase));
    let surface = rgba_of(fx.theme.color(Role::SurfaceBase));
    // Laid out at y 32..72 (space 8 above it). At 0 s it is drawn a quarter
    // of its 40 px higher, 22..62; at the half it is where the layout put it.
    let up = shot_at(&mut r, &mut st, &mut fx, &list, 0.0, 100, 100);
    let down = shot_at(&mut r, &mut st, &mut fx, &list, 0.5, 100, 100);
    assert!(close(pixel(&up, 100, 35, 26), accent, 2), "lifted into its parent's padding: {:?}", pixel(&up, 100, 35, 26));
    assert!(close(pixel(&up, 100, 35, 67), surface, 2), "and off its own bottom edge: {:?}", pixel(&up, 100, 35, 67));
    assert!(close(pixel(&down, 100, 35, 26), surface, 2), "on the floor at the half: {:?}", pixel(&down, 100, 35, 26));
    assert!(close(pixel(&down, 100, 35, 67), accent, 2));
    // Painting only: the layout has not moved.
    let bar = fx.session.lookup(2).unwrap();
    assert_eq!(fx.layout.rect(bar).unwrap().y, 32.0);
}

#[test]
fn text_highlights_paint_selection_and_find_matches() {
    use eui_render::{HighlightKind, TextHighlight};

    let root = StyleRecord { display: Display::Column, padding: [2; 4], ..Default::default() };
    let text_style = StyleRecord { fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };
    let mut fx = fixture(vec![root, text_style], vec![node(NodeKind::Box, 1, 1, 1), text(2, 2, "alpha beta alpha")], vec![], &[], 320.0, 80.0);
    let ix = fx.session.lookup(2).unwrap();
    let highlights = [
        TextHighlight { node: ix, start: 0, end: 5, kind: HighlightKind::Selection },
        TextHighlight { node: ix, start: 6, end: 10, kind: HighlightKind::FindMatch },
        TextHighlight { node: ix, start: 11, end: 16, kind: HighlightKind::FindCurrent },
    ];
    let list = paint(&mut Scene {
        session: &fx.session,
        layout: &fx.layout,
        theme: &fx.theme,
        text: &mut fx.text,
        atlas: &mut fx.atlas,
        images: &fx.images,
        scale: 1.0,
        size: (320, 80),
        focus: None,
        anims: &[],
        movers: &[],
        glides: &[],
        cache: &mut PaintCache::new(),
        editing: None,
        highlights: &highlights,
        now: 0.0,
        scenes_allowed: true,
        scores: &[],
        scrollbar_hot: None,
        scrollbars: &[],
    });
    // Expect three untextured highlight quads with the specified colours & alphas.
    let accent = eui_render::linear(fx.theme.color(Role::AccentBase));
    let warn = eui_render::linear(fx.theme.color(Role::WarningBase));
    let has_fill = |target: [f32; 4], alpha: f32| {
        list.quads.iter().any(|q| {
            q.params[2] == 0.0
                && q.rect[2] > 5.0
                && q.rect[3] > 5.0
                && (q.fill[0] - target[0]).abs() < 0.02
                && (q.fill[1] - target[1]).abs() < 0.02
                && (q.fill[2] - target[2]).abs() < 0.02
                && (q.fill[3] - alpha).abs() < 0.02
        })
    };
    assert!(has_fill(accent, 0.3), "expected Selection highlight quad in accent.base @ 30%");
    assert!(has_fill(warn, 0.3), "expected FindMatch highlight quad in warning.base @ 30%");
    assert!(has_fill(warn, 0.65), "expected FindCurrent highlight quad in warning.base @ 65%");
}
