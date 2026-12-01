//! Focus management, keyboard dispatch, text editing, and IME.

use super::*;

pub(super) fn prev_char(s: &str, at: usize) -> usize {
    s[..at.min(s.len())].char_indices().next_back().map_or(0, |(i, _)| i)
}

pub(super) fn next_char(s: &str, at: usize) -> usize {
    let at = at.min(s.len());
    s[at..].chars().next().map_or(at, |c| at.saturating_add(c.len_utf8()))
}

/// The start of the word before `at`: back over spaces, then over the word.
pub(super) fn word_left(s: &str, at: usize) -> usize {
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
pub(super) fn word_right(s: &str, at: usize) -> usize {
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
pub(super) fn line_bounds(s: &str, at: usize) -> (usize, usize) {
    let at = at.min(s.len());
    let start = s[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = s[at..].find('\n').map_or(s.len(), |i| at + i);
    (start, end)
}

impl Driver {
    /// Move focus to `new`, blurring (and committing) the old node. `visible`
    /// says whether the ring is drawn: keyboard and server yes, pointer no.
    pub(super) fn set_focus(&mut self, new: Option<NodeIx>, visible: bool) -> Vec<Frame> {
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
    pub(super) fn focus_order(&self) -> Vec<NodeIx> {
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
    pub(super) fn modal_root(&self) -> Option<NodeIx> {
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
    pub(super) fn autofocus_target(&self) -> Option<NodeIx> {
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
    pub(super) fn take_autofocus(&mut self) -> Vec<Frame> {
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
    pub(super) fn move_focus(&mut self, backwards: bool) -> Vec<Frame> {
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
    pub(super) fn activate(&mut self, f: NodeIx) -> Vec<Frame> {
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

    pub(super) fn ancestor_where(&self, from: NodeIx, pred: impl Fn(NodeKind) -> bool) -> Option<NodeIx> {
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
    pub(super) fn dismiss_overlays(&mut self, pressed: NodeIx) -> Vec<Frame> {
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
    pub(super) fn under(&self, top: NodeIx, ix: NodeIx) -> bool {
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
    pub(super) fn ancestor_keyed(&self, from: NodeIx) -> Option<NodeIx> {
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
    pub(super) fn key_claim(&self, f: NodeIx, key: &str) -> Claim {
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

    /// Where the caret sits in the local edit of node `id`, in bytes, or
    /// `None` when that node is not being edited.
    ///
    /// The caret is the client's (03 §3) and never crosses the wire, so a
    /// test of a key that moves it has nothing else to look at.
    pub fn caret_in(&self, id: u32) -> Option<usize> {
        self.edits.get(&id).map(|e| e.caret)
    }

    pub(super) fn is_editable(&self, ix: NodeIx) -> bool {
        matches!(self.session.node(ix).map(|n| n.kind), Some(NodeKind::Input | NodeKind::TextArea))
    }

    /// The edit of an editable node, seeded from its text on first use with
    /// the caret at the end.
    pub(super) fn edit_mut(&mut self, f: NodeIx) -> Option<&mut Edit> {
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
    pub(super) fn paste(&mut self, t: &str) -> Vec<Frame> {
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

    pub(super) fn text_input(&mut self, t: &str) -> Vec<Frame> {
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
    pub(super) fn byte_at_pointer(&mut self, e: NodeIx, x: f32, y: f32) -> Option<usize> {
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

    /// What the painter needs to draw the focused field's caret and
    /// selection, with the scroll that keeps the caret in view — updated
    /// here, once per paint.
    pub(super) fn editing(&mut self) -> Option<Editing> {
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
    pub(super) fn caret_blink(&mut self, at: (NodeIx, usize, usize, usize)) -> bool {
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

    pub(super) fn editing_of(&mut self, f: NodeIx) -> Option<Editing> {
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
    pub(super) fn preedit(&mut self, t: String) {
        let Some(f) = self.focused.filter(|f| self.is_editable(*f)) else {
            return;
        };
        self.preedit = t;
        let _ = self.edit_mut(f);
        self.show_edit(f);
        self.note_typing(f);
    }

    /// Put the field's value, with any composition at the caret, into the tree.
    pub(super) fn show_edit(&mut self, f: NodeIx) {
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
    pub(super) fn takes_typing(&self, ix: NodeIx) -> bool {
        self.session.atom_id("typing").and_then(|atom| self.session.node(ix).and_then(|n| n.prop(atom))) == Some(&Value::Bool(true))
    }

    pub(super) fn key(&mut self, key: &str, modifiers: u32, down: bool) -> Vec<Frame> {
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
        // 03 §3.6: copy, select-all and clear for non-editable text selections
        // when no editable node is focused and the focused node did not claim
        // the key.
        if down && !claimed {
            let primary = (modifiers & 2 != 0 || modifiers & 8 != 0) && (modifiers & 4 == 0);
            if primary && matches!(key, "c" | "C") {
                if let Some(text) = self.selected_text() {
                    self.clipboard = Some(text);
                    return Vec::new();
                }
            }
            if primary && matches!(key, "a" | "A") && self.select_all_text() {
                return Vec::new();
            }
            if key == "Escape" && self.text_sel.is_some() {
                self.clear_text_selection();
                if self.focused.is_none() {
                    return Vec::new();
                }
            }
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
    pub(super) fn edit_key(&mut self, f: NodeIx, key: &str, modifiers: u32) -> bool {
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
    pub(super) fn reseed_edit(&mut self, ix: NodeIx, value: String) {
        let id = self.session.node(ix).map(|n| n.id).unwrap_or(0);
        let Some(edit) = self.edits.get_mut(&id) else {
            return;
        };
        let end = value.len();
        *edit = Edit { seed: value.clone(), value, caret: end, anchor: end, scroll_x: 0.0, typed_at: None };
    }

    pub(super) fn note_typing(&mut self, f: NodeIx) {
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
    pub(super) fn idle_changes(&mut self) -> Vec<Frame> {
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
    pub(super) fn commit_edit(&mut self, f: NodeIx) -> Vec<Frame> {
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
}
