//! 03 §3.6: selecting and copying text on any `text` node.
//!
//! Purely client-owned: nothing crosses the wire and no event is emitted.

use super::*;
use eui_render::{HighlightKind, TextHighlight};

/// Non-editable text selection anchored and focused on `text` nodes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TextSelection {
    /// Where the selection started: `(node, byte_offset)`.
    pub(super) anchor: (NodeIx, usize),
    /// Persistent identity `(owner, id)` of `anchor.0`, so arena slot reuse
    /// cannot silently retarget the selection to a new node.
    pub(super) anchor_id: (u16, u32),
    /// The moving end of the selection.
    pub(super) focus: (NodeIx, usize),
    /// Persistent identity `(owner, id)` of `focus.0`.
    pub(super) focus_id: (u16, u32),
    /// Pointer coordinates at press, used to tell a drag from a click.
    pub(super) press: (f32, f32),
    /// True while the primary button is held down.
    pub(super) dragging: bool,
    /// True once the selection became active (dragged past slop, double-clicked
    /// a word, or `Ctrl+A`).
    pub(super) active: bool,
}

/// Logical px of pointer travel before a press on text becomes a selection drag.
const SELECT_SLOP: f32 = 6.0;

/// Clamp `at` to a valid UTF-8 character boundary within `s`.
fn clamp_char_boundary(s: &str, at: usize) -> usize {
    let mut i = at.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Word boundaries around byte `at` in `s`, for double-click word selection.
fn word_bounds_at(s: &str, at: usize) -> (usize, usize) {
    if s.is_empty() {
        return (0, 0);
    }
    let at = clamp_char_boundary(s, at);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    // Choose a reference character at or immediately before `at`.
    let probe = s.get(at..).and_then(|t| t.chars().next()).or_else(|| s.get(..at).and_then(|t| t.chars().next_back()));
    let Some(ch) = probe else {
        return (at, at);
    };
    let target_word = is_word(ch);
    let mut start = at;
    while start > 0 {
        let p = prev_char(s, start);
        let c = s.get(p..start).and_then(|t| t.chars().next()).unwrap_or(' ');
        if is_word(c) != target_word {
            break;
        }
        start = p;
    }
    let mut end = at;
    while end < s.len() {
        let n = next_char(s, end);
        let c = s.get(end..n).and_then(|t| t.chars().next()).unwrap_or(' ');
        if is_word(c) != target_word {
            break;
        }
        end = n;
    }
    (start, end)
}

impl Driver {
    /// Find the closest laid-out `text` node when a drag moves into margins or
    /// past the end of a line, preferring nodes whose vertical band contains `y`.
    fn nearest_text_node(&self, x: f32, y: f32) -> Option<NodeIx> {
        let root = self.session.root()?;
        let mut best: Option<(NodeIx, f32, f32)> = None;
        for ix in self.session.preorder(root) {
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            if node.kind != NodeKind::Text {
                continue;
            }
            if self.layout.is_virtual(ix) {
                continue;
            }
            let Some(r) = self.layout.rect(ix) else {
                continue;
            };
            let dy = if y < r.y {
                r.y - y
            } else if y > r.y + r.h {
                y - (r.y + r.h)
            } else {
                0.0
            };
            let dx = if x < r.x {
                r.x - x
            } else if x > r.x + r.w {
                x - (r.x + r.w)
            } else {
                0.0
            };
            let better = match best {
                None => true,
                Some((_, by, bx)) => dy < by || (dy == by && dx < bx),
            };
            if better {
                best = Some((ix, dy, dx));
            }
        }
        best.map(|(ix, _, _)| ix)
    }

    /// Byte offset in a laid-out `text` node under logical window point `(x, y)`.
    pub(super) fn byte_at_text(&mut self, ix: NodeIx, x: f32, y: f32) -> Option<usize> {
        let node = self.session.node(ix)?;
        if node.kind != NodeKind::Text {
            return None;
        }
        let text = self.session.text_of(ix)?.to_owned();
        let rect = self.layout.rect(ix)?;
        let style = self.layout.style_for(node.owner, node.style)?;
        let max_w = (rect.w - style.inset_h()).max(0.0);
        let shaped = self.text.shape(&text, style.font, Some(max_w), style.line_clamp);
        let origin_x = rect.x + style.border.l + style.padding.l + style.text_pad_x(max_w, shaped.metrics.width);
        let origin_y = rect.y + style.border.t + style.padding.t;
        Some(shaped.byte_at(x - origin_x, y - origin_y))
    }

    /// Arm a candidate text selection on primary press over a plain `text` node.
    pub(super) fn arm_text_selection(&mut self, ix: NodeIx, x: f32, y: f32) {
        self.clear_text_selection();
        let Some(node) = self.session.node(ix) else {
            return;
        };
        if node.kind != NodeKind::Text {
            return;
        }
        if self.target(ix, EventKind::PointerMove).is_some() {
            return;
        }
        let id = (node.owner, node.id);
        let Some(at) = self.byte_at_text(ix, x, y) else {
            return;
        };
        self.text_sel = Some(TextSelection { anchor: (ix, at), anchor_id: id, focus: (ix, at), focus_id: id, press: (x, y), dragging: true, active: false });
    }

    /// Update an armed or active text-selection drag on pointer movement.
    /// Returns `true` when the gesture is actively selecting text.
    pub(super) fn drag_text_selection(&mut self, x: f32, y: f32) -> bool {
        let Some(sel) = self.text_sel else {
            return false;
        };
        if !sel.dragging {
            return false;
        }
        // If the press was cancelled or lost without a release, stop dragging
        // so a plain mouse move never starts a selection.
        if self.pointer.pressed_on.is_none() {
            self.cancel_text_selection();
            return false;
        }
        self.ensure_layout();
        let wandered = sel.active || (x - sel.press.0).hypot(y - sel.press.1) >= SELECT_SLOP;
        if !wandered {
            return false;
        }
        let hit_text = self.hit_now(x, y).filter(|&ix| self.session.node(ix).is_some_and(|n| n.kind == NodeKind::Text)).or_else(|| self.nearest_text_node(x, y));
        let next_focus = if let Some(h) = hit_text {
            let id = self.session.node(h).map(|n| (n.owner, n.id));
            self.byte_at_text(h, x, y).zip(id).map(|(at, id)| (h, at, id))
        } else {
            self.byte_at_text(sel.focus.0, x, y).map(|at| (sel.focus.0, at, sel.focus_id))
        };
        if let Some(cur) = self.text_sel.as_mut() {
            if let Some((f_ix, f_at, f_id)) = next_focus {
                if (f_ix, f_at) != cur.focus || f_id != cur.focus_id {
                    cur.focus = (f_ix, f_at);
                    cur.focus_id = f_id;
                    if cur.focus != cur.anchor {
                        cur.active = true;
                    }
                    self.redraw = true;
                    self.cached = None;
                }
            }
            if cur.focus != cur.anchor && !cur.active {
                cur.active = true;
                self.redraw = true;
                self.cached = None;
            }
            return cur.active;
        }
        false
    }

    /// Cancel an armed or in-progress text-selection drag (e.g. when a touch
    /// gesture becomes a scroll or loses focus).
    pub(super) fn cancel_text_selection(&mut self) {
        if let Some(sel) = self.text_sel {
            if sel.dragging {
                self.clear_text_selection();
            }
        }
    }

    /// Finish a primary-button gesture on text. Returns `true` if a non-empty
    /// drag selection completed and should suppress a stray `click` on lift.
    pub(super) fn finish_text_selection(&mut self, hit: Option<NodeIx>, x: f32, y: f32) -> bool {
        let Some(mut sel) = self.text_sel else {
            return false;
        };
        if !sel.dragging {
            return false;
        }
        sel.dragging = false;
        self.text_sel = Some(sel);
        if sel.active && self.selected_text().is_some_and(|s| !s.is_empty()) {
            self.redraw = true;
            self.cached = None;
            return true;
        }
        // Not a drag: check double-click word selection on a plain text node
        // (one with no `click` or `double_click` handler on its path).
        let now = self.now;
        if let Some(ix) = hit {
            let plain_text = self.session.node(ix).is_some_and(|n| n.kind == NodeKind::Text) && self.target(ix, EventKind::Click).is_none() && self.target(ix, EventKind::DoubleClick).is_none();
            if plain_text {
                let doubled = self.pointer.last_text_click.take().is_some_and(|(n, t)| n == ix && now.duration_since(t) <= DOUBLE_CLICK);
                if doubled {
                    if let (Some(at), Some(text)) = (self.byte_at_text(ix, x, y), self.session.text_of(ix).map(str::to_owned)) {
                        let (a, b) = word_bounds_at(&text, at);
                        if a < b {
                            if let Some(id) = self.session.node(ix).map(|n| (n.owner, n.id)) {
                                self.text_sel = Some(TextSelection { anchor: (ix, a), anchor_id: id, focus: (ix, b), focus_id: id, press: (x, y), dragging: false, active: true });
                                self.redraw = true;
                                self.cached = None;
                                return false;
                            }
                        }
                    }
                } else {
                    self.pointer.last_text_click = Some((ix, now));
                }
            }
        }
        self.clear_text_selection();
        false
    }

    /// Clear any active non-editable text selection.
    pub(super) fn clear_text_selection(&mut self) {
        if self.text_sel.take().is_some() {
            self.redraw = true;
            self.cached = None;
        }
    }

    /// Drop a non-editable selection if either endpoint left the tree (checked
    /// by persistent `(owner, id)` so arena slot reuse cannot retarget it), and
    /// re-point `NodeIx` if a live node moved slots.
    pub(super) fn prune_text_selection(&mut self) {
        if let Some(mut sel) = self.text_sel {
            let find_live = |(owner, id): (u16, u32)| self.session.lookup_in(owner, id).filter(|&ix| self.session.node(ix).is_some_and(|n| n.kind == NodeKind::Text));
            match (find_live(sel.anchor_id), find_live(sel.focus_id)) {
                (Some(a_ix), Some(f_ix)) => {
                    sel.anchor.0 = a_ix;
                    sel.focus.0 = f_ix;
                    self.text_sel = Some(sel);
                }
                _ => {
                    self.text_sel = None;
                    self.cached = None;
                }
            }
        }
    }

    /// Select all laid-out `text` nodes in document order (`Ctrl+A`).
    pub(super) fn select_all_text(&mut self) -> bool {
        self.ensure_layout();
        let Some(root) = self.session.root() else {
            return false;
        };
        let mut first: Option<(NodeIx, (u16, u32))> = None;
        let mut last: Option<(NodeIx, (u16, u32), usize)> = None;
        for ix in self.session.preorder(root) {
            if self.layout.rect(ix).is_none() || self.layout.is_virtual(ix) {
                continue;
            }
            let Some(node) = self.session.node(ix) else {
                continue;
            };
            if node.kind != NodeKind::Text {
                continue;
            }
            let id = (node.owner, node.id);
            let len = self.session.text_of(ix).map_or(0, str::len);
            if len == 0 {
                continue;
            }
            if first.is_none() {
                first = Some((ix, id));
            }
            last = Some((ix, id, len));
        }
        if let (Some((a, a_id)), Some((b, b_id, b_len))) = (first, last) {
            self.text_sel = Some(TextSelection { anchor: (a, 0), anchor_id: a_id, focus: (b, b_len), focus_id: b_id, press: (0.0, 0.0), dragging: false, active: true });
            self.redraw = true;
            self.cached = None;
            true
        } else {
            false
        }
    }

    /// Byte ranges currently covered by the non-editable text selection, in
    /// document order.
    pub(super) fn selected_ranges(&self) -> Vec<(NodeIx, usize, usize)> {
        let Some(sel) = self.text_sel else {
            return Vec::new();
        };
        if !sel.active {
            return Vec::new();
        }
        if sel.anchor.0 == sel.focus.0 {
            let Some(text) = self.session.text_of(sel.anchor.0) else {
                return Vec::new();
            };
            let a = clamp_char_boundary(text, sel.anchor.1);
            let b = clamp_char_boundary(text, sel.focus.1);
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            return if lo < hi { vec![(sel.anchor.0, lo, hi)] } else { Vec::new() };
        }
        let Some(root) = self.session.root() else {
            return Vec::new();
        };
        let order: Vec<NodeIx> =
            self.session.preorder(root).filter(|&ix| self.layout.rect(ix).is_some() && !self.layout.is_virtual(ix) && self.session.node(ix).is_some_and(|n| n.kind == NodeKind::Text)).collect();
        let Some(pos_a) = order.iter().position(|&ix| ix == sel.anchor.0) else {
            return Vec::new();
        };
        let Some(pos_b) = order.iter().position(|&ix| ix == sel.focus.0) else {
            return Vec::new();
        };
        let ((start_pos, start_byte), (end_pos, end_byte)) = if pos_a <= pos_b { ((pos_a, sel.anchor.1), (pos_b, sel.focus.1)) } else { ((pos_b, sel.focus.1), (pos_a, sel.anchor.1)) };
        let mut out = Vec::new();
        for (i, &ix) in order.iter().enumerate().take(end_pos + 1).skip(start_pos) {
            let Some(text) = self.session.text_of(ix) else {
                continue;
            };
            let lo = if i == start_pos { clamp_char_boundary(text, start_byte) } else { 0 };
            let hi = if i == end_pos { clamp_char_boundary(text, end_byte) } else { text.len() };
            if lo < hi {
                out.push((ix, lo, hi));
            }
        }
        out
    }

    /// The text currently selected outside editable fields, if any (03 §3.6).
    /// Distinct `text` nodes are joined with `\n` in document order.
    pub fn selected_text(&self) -> Option<String> {
        let ranges = self.selected_ranges();
        if ranges.is_empty() {
            return None;
        }
        let mut parts: Vec<&str> = Vec::with_capacity(ranges.len());
        for (ix, lo, hi) in ranges {
            if let Some(slice) = self.session.text_of(ix).and_then(|t| t.get(lo..hi)) {
                if !slice.is_empty() {
                    parts.push(slice);
                }
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n"))
        }
    }

    /// Highlights to paint for the active non-editable text selection.
    pub(super) fn selection_highlights(&self) -> Vec<TextHighlight> {
        self.selected_ranges().into_iter().map(|(node, start, end)| TextHighlight { node, start, end, kind: HighlightKind::Selection }).collect()
    }
}
