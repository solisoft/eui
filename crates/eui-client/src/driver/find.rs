//! 03 §3.7: client-side find in page (`Ctrl+F`).
//!
//! Purely client-owned: the query never crosses the wire and no event is
//! emitted. Matches are case-insensitive substring occurrences across all
//! laid-out `text` nodes in document order.

use super::*;
use eui_render::{HighlightKind, TextHighlight};

/// State of an active or closed client-side page search.
#[derive(Debug, Default, Clone)]
pub(super) struct FindState {
    /// Current search query; empty means no active matches.
    pub(super) query: String,
    /// Matches in document order: `(node, start_byte, end_byte)`.
    pub(super) matches: Vec<(NodeIx, usize, usize)>,
    /// Index of the active match in `matches`.
    pub(super) current: usize,
}

/// Non-overlapping case-insensitive byte ranges of `needle` inside `haystack`.
///
/// Works by case-folding each character while tracking its original byte span
/// in `haystack`, so multi-byte UTF-8 characters (including characters whose
/// lowercase expansion changes byte length) always map back to valid UTF-8
/// boundaries in `haystack`.
pub(super) fn find_ranges_ci(haystack: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    let needle_chars: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    let nlen = needle_chars.len();
    if nlen == 0 {
        return Vec::new();
    }
    // Each entry holds `(orig_start_byte, orig_end_byte, folded_char)`.
    let mut folded: Vec<(usize, usize, char)> = Vec::with_capacity(haystack.len());
    for (byte_idx, ch) in haystack.char_indices() {
        let byte_end = byte_idx + ch.len_utf8();
        for lower in ch.to_lowercase() {
            folded.push((byte_idx, byte_end, lower));
        }
    }
    if folded.len() < nlen {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + nlen <= folded.len() {
        let matched = needle_chars.iter().enumerate().all(|(j, &nc)| folded.get(i + j).is_some_and(|e| e.2 == nc));
        if matched {
            if let (Some(first), Some(last)) = (folded.get(i), folded.get(i + nlen - 1)) {
                out.push((first.0, last.1));
            }
            i += nlen;
        } else {
            i += 1;
        }
    }
    out
}

impl Driver {
    /// Recompute find-in-page matches against the live laid-out tree.
    pub(super) fn recompute_find(&mut self) {
        self.find.matches.clear();
        if self.find.query.is_empty() {
            self.find.current = 0;
            return;
        }
        let Some(root) = self.session.root() else {
            self.find.current = 0;
            return;
        };
        let query = self.find.query.clone();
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
            let Some(text) = self.session.text_of(ix) else {
                continue;
            };
            for (start, end) in find_ranges_ci(text, &query) {
                self.find.matches.push((ix, start, end));
            }
        }
        if self.find.matches.is_empty() || self.find.current >= self.find.matches.len() {
            self.find.current = 0;
        }
    }

    /// Set the find-in-page query, recompute matches, jump to the first match
    /// (scrolling it into view), and return `(current_1based, total)`.
    pub fn find_set(&mut self, query: &str) -> (usize, usize) {
        self.find.query.clear();
        self.find.query.push_str(query);
        self.find.current = 0;
        self.ensure_layout();
        self.recompute_find();
        if let Some(&(ix, _, _)) = self.find.matches.first() {
            let scrolled = self.reveal(ix);
            self.pending.extend(scrolled);
        }
        self.redraw = true;
        self.cached = None;
        self.touched = true;
        self.find_status()
    }

    /// Step to the next (`forward == true`) or previous (`forward == false`)
    /// match, wrapping at both ends, scrolling it into view, and returning
    /// `(current_1based, total)`.
    pub fn find_step(&mut self, forward: bool) -> (usize, usize) {
        if self.find.matches.is_empty() {
            return (0, 0);
        }
        let len = self.find.matches.len();
        self.find.current = if forward { (self.find.current + 1) % len } else { (self.find.current + len - 1) % len };
        if let Some(&(ix, _, _)) = self.find.matches.get(self.find.current) {
            let scrolled = self.reveal(ix);
            self.pending.extend(scrolled);
        }
        self.redraw = true;
        self.cached = None;
        self.touched = true;
        self.find_status()
    }

    /// Clear the active find query and all match highlights.
    pub fn find_clear(&mut self) {
        if !self.find.query.is_empty() || !self.find.matches.is_empty() {
            self.find.query.clear();
            self.find.matches.clear();
            self.find.current = 0;
            self.redraw = true;
            self.cached = None;
            self.touched = true;
        }
    }

    /// Current find-in-page status as `(current_1based, total)` — `(0, 0)` when
    /// no matches exist.
    pub fn find_status(&self) -> (usize, usize) {
        if self.find.matches.is_empty() {
            (0, 0)
        } else {
            (self.find.current + 1, self.find.matches.len())
        }
    }

    /// Current find-in-page query string.
    pub fn find_query(&self) -> &str {
        &self.find.query
    }

    /// Highlights to paint for all find-in-page matches.
    pub(super) fn find_highlights(&self) -> Vec<TextHighlight> {
        self.find
            .matches
            .iter()
            .enumerate()
            .map(|(i, &(node, start, end))| TextHighlight { node, start, end, kind: if i == self.find.current { HighlightKind::FindCurrent } else { HighlightKind::FindMatch } })
            .collect()
    }
}
