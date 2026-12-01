//! Conformance vectors for 03 §3.6 (selecting and copying text) and 03 §3.7
//! (find in page).
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::arithmetic_side_effects)]

use eui_client::{Driver, Input};
use eui_proto::*;
use eui_theme::Role;

fn mount(d: &mut Driver, styles: Vec<StyleRecord>, nodes: Vec<FlatNode>, handlers: Vec<(EventKind, Handler)>) {
    let mut ops: Vec<Op> = vec![Op::DefAtom { id: 1, value: "clicked".into() }];
    ops.extend(styles.into_iter().enumerate().map(|(i, r)| Op::DefStyle { id: i as u32 + 1, record: r }));
    ops.push(Op::Mount(Subtree { nodes, props: Vec::new(), handlers }));
    let _ = d.handle_frame(Frame::Welcome(Welcome { version: PROTOCOL_VERSION, session: [1; 16], start: Start::Fresh }));
    let _ = d.handle_frame(Frame::Batch(Batch { seq: 1, ops }));
    let _ = d.paint(600, 400);
}

fn box_node(id: u32, style: u32, children: u32, handlers: (u32, u32)) -> FlatNode {
    FlatNode { kind: NodeKind::Box, id, style, key: 0, text: None, props: (0, 0), handlers, child_count: children }
}

fn text_node(id: u32, style: u32, s: &str) -> FlatNode {
    FlatNode { kind: NodeKind::Text, id, style, key: 0, text: Some(TextRef::Inline(s.to_owned())), props: (0, 0), handlers: (0, 0), child_count: 0 }
}

#[test]
fn drag_selects_and_copies_text_without_click_or_wire_frames() {
    let mut d = Driver::new(600.0, 400.0, 1.0, 0);
    let col = StyleRecord { display: Display::Column, padding: [3; 4], ..Default::default() };
    let txt = StyleRecord { fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };
    mount(&mut d, vec![col, txt], vec![box_node(1, 1, 1, (0, 1)), text_node(2, 2, "Hello world from EUI")], vec![(EventKind::Click, Handler::Server(1))]);

    let ix = d.session().lookup(2).unwrap();
    let r = d.layout().rect(ix).unwrap();
    let y = r.y + r.h * 0.5;

    // Drag across the text node from its left edge past the middle.
    let f1 = d.input(Input::PointerMove(r.x + 1.0, y));
    let f2 = d.input(Input::PointerDown(0));
    let f3 = d.input(Input::PointerMove(r.x + r.w * 0.55, y));
    let f4 = d.input(Input::PointerUp(0));

    assert!(f1.is_empty() && f2.is_empty() && f3.is_empty());
    // No Click event should fire on lift after a text selection drag.
    assert!(f4.iter().all(|f| !matches!(f, Frame::Event(e) if e.event == EventKind::Click)), "expected no click after drag selection, got {f4:?}");

    let sel = d.selected_text().expect("expected non-empty text selection");
    assert!(sel.starts_with("Hello"), "unexpected selection: {sel:?}");

    // Ctrl+C copies to clipboard with zero wire frames.
    let copy_frames = d.input(Input::Key { key: "c".into(), modifiers: 2, down: true });
    assert!(copy_frames.is_empty());
    assert_eq!(d.take_clipboard().as_deref(), Some(sel.as_str()));

    // Painting includes a selection highlight quad.
    let list = d.paint(600, 400);
    let has_sel_quad = list.quads.iter().any(|q| q.params[2] == 0.0 && q.rect[2] > 5.0 && (q.fill[3] - 0.3).abs() < 0.02);
    assert!(has_sel_quad, "expected selection highlight quad in painted draw list");
}

#[test]
fn multi_node_selection_and_select_all_copy_in_document_order() {
    let mut d = Driver::new(600.0, 400.0, 1.0, 0);
    let col = StyleRecord { display: Display::Column, padding: [3; 4], gap: 2, ..Default::default() };
    let txt = StyleRecord { fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };
    mount(&mut d, vec![col, txt], vec![box_node(1, 1, 3, (0, 0)), text_node(2, 2, "First line"), text_node(3, 2, "Second line"), text_node(4, 2, "Third line")], Vec::new());

    let r1 = d.layout().rect(d.session().lookup(2).unwrap()).unwrap();
    let r3 = d.layout().rect(d.session().lookup(4).unwrap()).unwrap();

    // Drag from start of First line to end of Third line.
    let _ = d.input(Input::PointerMove(r1.x + 1.0, r1.y + r1.h * 0.5));
    let _ = d.input(Input::PointerDown(0));
    let _ = d.input(Input::PointerMove(r3.x + r3.w + 4.0, r3.y + r3.h * 0.5));
    let _ = d.input(Input::PointerUp(0));

    assert_eq!(d.selected_text().as_deref(), Some("First line\nSecond line\nThird line"));

    // Escape clears selection.
    let esc = d.input(Input::Key { key: "Escape".into(), modifiers: 0, down: true });
    assert!(esc.is_empty());
    assert_eq!(d.selected_text(), None);

    // Ctrl+A selects all laid-out text nodes in document order.
    let sel_all = d.input(Input::Key { key: "a".into(), modifiers: 2, down: true });
    assert!(sel_all.is_empty());
    assert_eq!(d.selected_text().as_deref(), Some("First line\nSecond line\nThird line"));

    let _ = d.input(Input::Key { key: "c".into(), modifiers: 2, down: true });
    assert_eq!(d.take_clipboard().as_deref(), Some("First line\nSecond line\nThird line"));
}

#[test]
fn double_click_selects_word_in_plain_text() {
    let mut d = Driver::new(600.0, 400.0, 1.0, 0);
    let col = StyleRecord { display: Display::Column, align_items: AlignItems::Start, padding: [3; 4], ..Default::default() };
    let txt = StyleRecord { fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };
    mount(&mut d, vec![col, txt], vec![box_node(1, 1, 1, (0, 0)), text_node(2, 2, "alpha beta gamma")], Vec::new());

    let r = d.layout().rect(d.session().lookup(2).unwrap()).unwrap();
    // Click twice near the middle ("beta").
    let x = r.x + r.w * 0.45;
    let y = r.y + r.h * 0.5;
    let _ = d.input(Input::PointerMove(x, y));
    let _ = d.input(Input::PointerDown(0));
    let _ = d.input(Input::PointerUp(0));
    let _ = d.input(Input::PointerDown(0));
    let _ = d.input(Input::PointerUp(0));

    assert_eq!(d.selected_text().as_deref(), Some("beta"));
}

#[test]
fn find_in_page_matches_steps_scrolls_and_tracks_batches() {
    let mut d = Driver::new(400.0, 120.0, 1.0, 0);
    let scroll_style = StyleRecord { display: Display::Column, width: Dim::Px(400), height: Dim::Px(120), overflow: Overflow::Scroll, gap: 2, ..Default::default() };
    let row_style = StyleRecord { height: Dim::Px(40), fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };

    let mut nodes = vec![FlatNode { kind: NodeKind::Scroll, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 0), child_count: 10 }];
    for i in 0..10u32 {
        let label = match i {
            0 => "Header Alpha",
            4 => "Middle alpha entry",
            9 => "Bottom ALPHA line",
            _ => "Unrelated row",
        };
        nodes.push(text_node(i + 2, 2, label));
    }
    mount(&mut d, vec![scroll_style, row_style], nodes, Vec::new());

    // Case-insensitive search finds all 3 matches in document order.
    assert_eq!(d.find_set("alpha"), (1, 3));
    assert_eq!(d.find_status(), (1, 3));
    assert_eq!(d.find_query(), "alpha");

    // Step forward twice -> reaches row 9 (off-screen), which scrolls into view.
    assert_eq!(d.find_step(true), (2, 3));
    assert_eq!(d.find_step(true), (3, 3));
    let scroller = d.session().lookup(1).unwrap();
    assert!(d.session().node(scroller).unwrap().scroll.1 > 0, "expected scroller to reveal off-screen match");

    // Wrapping forward and backward.
    assert_eq!(d.find_step(true), (1, 3));
    assert_eq!(d.find_step(false), (3, 3));

    // Painted draw list contains active and inactive warning-coloured highlight quads.
    let list = d.paint(400, 120);
    let has_active_find = list.quads.iter().any(|q| q.params[2] == 0.0 && (q.fill[3] - 0.65).abs() < 0.02);
    assert!(has_active_find, "expected active find highlight quad in draw list");

    // Server batch replaces one matching node's text -> matches recompute automatically.
    let _ = d.handle_frame(Frame::Batch(Batch { seq: 2, ops: vec![Op::SetText { node: 2, text: TextRef::Inline("Header Omega".into()) }] }));
    let _ = d.paint(400, 120);
    assert_eq!(d.find_status().1, 2);

    // Clear resets everything cleanly.
    d.find_clear();
    assert_eq!(d.find_status(), (0, 0));
    assert_eq!(d.find_query(), "");
}

#[test]
fn replacing_selected_node_clears_selection_even_if_slot_reused() {
    let mut d = Driver::new(600.0, 400.0, 1.0, 0);
    let col = StyleRecord { display: Display::Column, padding: [3; 4], ..Default::default() };
    let txt = StyleRecord { fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };
    mount(&mut d, vec![col, txt], vec![box_node(1, 1, 1, (0, 0)), text_node(2, 2, "Original secret text")], Vec::new());

    // Select all text on node 2.
    let _ = d.input(Input::Key { key: "a".into(), modifiers: 2, down: true });
    assert_eq!(d.selected_text().as_deref(), Some("Original secret text"));

    // Remove node 2 and insert a brand new node 3 that reuses the freed arena slot.
    let _ = d.handle_frame(Frame::Batch(Batch {
        seq: 2,
        ops: vec![
            Op::RemoveChild { parent: 1, index: 0, count: 1 },
            Op::InsertChild { parent: 1, index: 0, subtree: Subtree { nodes: vec![text_node(3, 2, "Replacement text")], props: Vec::new(), handlers: Vec::new() } },
        ],
    }));
    let _ = d.paint(600, 400);

    // Selection must have been cleared rather than silently latching onto node 3.
    assert_eq!(d.selected_text(), None);
}

#[test]
fn cancel_press_disarms_text_selection() {
    let mut d = Driver::new(600.0, 400.0, 1.0, 0);
    let col = StyleRecord { display: Display::Column, padding: [3; 4], ..Default::default() };
    let txt = StyleRecord { fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };
    mount(&mut d, vec![col, txt], vec![box_node(1, 1, 1, (0, 0)), text_node(2, 2, "Drag cancel check")], Vec::new());

    let r = d.layout().rect(d.session().lookup(2).unwrap()).unwrap();
    let y = r.y + r.h * 0.5;

    // Press on the text, then lose focus (which triggers cancel_press), then move pointer.
    let _ = d.input(Input::PointerMove(r.x + 2.0, y));
    let _ = d.input(Input::PointerDown(0));
    let _ = d.input(Input::Unfocused);
    let _ = d.input(Input::PointerMove(r.x + r.w * 0.8, y));

    assert_eq!(d.selected_text(), None, "unfocusing/cancelling press must not leave selection armed");
}

#[test]
fn small_click_jitter_still_clicks_without_selecting() {
    let mut d = Driver::new(600.0, 400.0, 1.0, 0);
    let col = StyleRecord { display: Display::Column, padding: [3; 4], ..Default::default() };
    let txt = StyleRecord { fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };
    mount(&mut d, vec![col, txt], vec![box_node(1, 1, 1, (0, 1)), text_node(2, 2, "Clickable button label")], vec![(EventKind::Click, Handler::Server(1))]);

    let r = d.layout().rect(d.session().lookup(2).unwrap()).unwrap();
    let y = r.y + r.h * 0.5;

    let _ = d.input(Input::PointerMove(r.x + 10.0, y));
    let _ = d.input(Input::PointerDown(0));
    // 2 px jitter is well under the 6 px slop.
    let _ = d.input(Input::PointerMove(r.x + 12.0, y + 1.0));
    let up = d.input(Input::PointerUp(0));

    assert!(up.iter().any(|f| matches!(f, Frame::Event(e) if e.event == EventKind::Click)), "expected Click despite 2px jitter, got {up:?}");
    assert_eq!(d.selected_text(), None);
}

#[test]
fn find_reveal_emits_scroll_event_when_scroller_handles_scroll() {
    let mut d = Driver::new(400.0, 120.0, 1.0, 0);
    let scroll_style = StyleRecord { display: Display::Column, width: Dim::Px(400), height: Dim::Px(120), overflow: Overflow::Scroll, gap: 2, ..Default::default() };
    let row_style = StyleRecord { height: Dim::Px(40), fg: ColorRef::role(Role::TextDefault.id()), ..Default::default() };

    let mut nodes = vec![FlatNode { kind: NodeKind::Scroll, id: 1, style: 1, key: 0, text: None, props: (0, 0), handlers: (0, 1), child_count: 10 }];
    for i in 0..10u32 {
        let label = if i == 9 { "Target needle at bottom" } else { "Filler row" };
        nodes.push(text_node(i + 2, 2, label));
    }
    mount(&mut d, vec![scroll_style, row_style], nodes, vec![(EventKind::Scroll, Handler::Server(1))]);
    let _ = d.take_pending();

    // Finding the off-screen match scrolls the container and queues a Scroll event.
    assert_eq!(d.find_set("needle"), (1, 1));
    let out = d.take_pending();
    assert!(out.iter().any(|f| matches!(f, Frame::Event(e) if e.event == EventKind::Scroll && e.node == 1)), "expected Scroll frame on reveal, got {out:?}");
}
