//! Window commands. Application actions are drawn from the current accessibility
//! tree and must still match that tree at activation time.
use super::{Builder, Driver, Input};
use crate::a11y::{AccessNode, AccessRole, AccessSnapshot};
use eui_proto::{AlignItems, Batch, ColorRef, Dim, Display, FontWeight, Frame, Justify, NodeKind, Overflow, StyleRecord, ThemeMode};
use eui_theme::Role;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Look(usize, u8),
    Width(u32),
    Split(u64),
    Edit(u64, &'static str),
    Click(u64, String),
}

fn clickable(n: &AccessNode) -> bool {
    n.click && !n.state.disabled && n.role == AccessRole::Button && !n.label.trim().is_empty() && n.label.len() <= 120 && !n.label.chars().any(char::is_control)
}
impl Action {
    pub(crate) fn valid(&self, tree: &AccessSnapshot) -> bool {
        match self {
            Self::Click(id, label) => tree.nodes.iter().any(|n| n.id == *id && n.label == *label && clickable(n)),
            Self::Edit(id, _) => tree.focus == *id && tree.nodes.iter().any(|n| n.id == *id && editable(n)),
            _ => true,
        }
    }

    pub(crate) fn look(&self, mut base: [u8; 4]) -> [u8; 4] {
        if let Self::Look(slot, value) = *self {
            if slot == 4 {
                return [0; 4];
            }
            if let Some(v) = base.get_mut(slot) {
                *v = value;
            }
        }
        base
    }
}
fn editable(n: &AccessNode) -> bool {
    matches!(n.role, AccessRole::TextInput | AccessRole::MultilineTextInput) && !n.state.disabled && !n.state.read_only
}

fn score(label: &str, query: &str) -> Option<usize> {
    if query.is_empty() {
        return Some(0);
    }
    let lower = label.to_lowercase();
    let mut chars = lower.chars();
    let mut cost = 0;
    for c in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        cost += chars.position(|x| x == c)?;
    }
    Some(cost)
}

pub(crate) struct Palette {
    pub driver: Driver,
    pub tab: u64,
    pub original: [u8; 4],
    pub applied: [u8; 4],
    choices: Vec<(String, Action)>,
    matches: Vec<usize>,
    query: String,
    index: usize,
    first: usize,
    seq: u64,
}

impl Palette {
    pub(crate) fn new(tab: u64, original: [u8; 4], tree: AccessSnapshot, other: Option<u64>, recent: &[Action]) -> Self {
        let mut choices = Vec::new();
        if let Some(n) = tree.nodes.iter().find(|n| n.id == tree.focus && editable(n)) {
            for (name, key) in [("Undo typing", "z"), ("Redo typing", "y"), ("Select all", "a")] {
                choices.push((format!("Field    /    {name}"), Action::Edit(n.id, key)));
            }
        }
        for (name, width) in [("Desktop", 0), ("Phone   ·   390 px", 390), ("Tablet   ·   768 px", 768)] {
            choices.push((format!("Viewport    /    {name}"), Action::Width(width)));
        }
        if let Some(id) = other {
            choices.push(("Split view    /    Next tab".into(), Action::Split(id)));
        }
        for (i, (category, labels)) in [
            ("Accent", &["Default", "Indigo", "Forest", "Berry"][..]),
            ("Density", &["Default", "Compact", "Comfortable"]),
            ("Text size", &["Default", "90%", "115%", "130%"]),
            ("Corners", &["Default", "Square", "Round"]),
        ]
        .into_iter()
        .enumerate()
        {
            for (value, label) in labels.iter().enumerate() {
                choices.push((format!("{category}    /    {label}"), Action::Look(i, value as u8)));
            }
        }
        choices.push(("Reset appearance".into(), Action::Look(4, 0)));
        for node in tree.nodes.iter().filter(|n| clickable(n)).take(256) {
            choices.push((format!("App    /    {}", node.label), Action::Click(node.id, node.label.clone())));
        }
        choices.sort_by_key(|(_, a)| recent.iter().position(|v| v == a).unwrap_or(usize::MAX));
        let mut driver = Driver::unrecorded(1., 1., 1., 0);
        driver.set_desktop_theme(Some(ThemeMode::Dark), vec![(Role::AccentBase, 0x72e6c1ff), (Role::SurfaceSunken, 0x141920ff), (Role::SurfaceRaised, 0x25303cff), (Role::TextDefault, 0xe3eaf3ff)]);
        Self { driver, tab, original, applied: original, matches: (0..choices.len()).collect(), choices, query: String::new(), index: 0, first: 0, seq: 0 }
    }

    pub(crate) fn selected(&self) -> Option<&Action> {
        self.matches.get(self.index).and_then(|i| self.choices.get(*i)).map(|(_, a)| a)
    }

    pub(crate) fn key(&mut self, key: &str) {
        match key {
            "ArrowDown" => {
                self.index = (self.index + 1) % self.matches.len().max(1);
                return;
            }
            "ArrowUp" => {
                self.index = self.index.checked_sub(1).unwrap_or(self.matches.len().saturating_sub(1));
                return;
            }
            "Backspace" => {
                self.query.pop();
            }
            _ if key.chars().count() == 1 && self.query.len() < 100 && !key.chars().any(char::is_control) => self.query.push_str(key),
            _ => return,
        }
        let mut found: Vec<_> = self.choices.iter().enumerate().filter_map(|(i, (label, _))| score(label, &self.query).map(|s| (s, i))).collect();
        found.sort_unstable();
        self.matches = found.into_iter().map(|(_, i)| i).collect();
        self.index = 0;
    }

    pub(crate) fn pick(&mut self, x: f32, y: f32) -> bool {
        for i in self.first..self.matches.len() {
            let Some(ix) = self.driver.session().lookup(10 + i as u32) else {
                break;
            };
            if self.driver.layout().rect(ix).is_some_and(|r| r.contains(x, y)) {
                self.index = i;
                return true;
            }
        }
        false
    }

    pub(crate) fn paint(&mut self, w: u32, h: u32, scale: f32) -> std::sync::Arc<eui_render::DrawList> {
        self.driver.input(Input::Resized(w as f32 / scale, h as f32 / scale, scale));
        let mut b = Builder::new();
        let role = |r: Role| ColorRef::role(r.id());
        let root =
            b.style(StyleRecord { display: Display::Column, align_items: AlignItems::Center, justify: Justify::Center, width: Dim::Percent(10000), height: Dim::Percent(10000), ..Default::default() });
        let panel = b.style(StyleRecord {
            display: Display::Column,
            width: Dim::Px(480),
            max_width: Dim::Percent(10000),
            bg: role(Role::SurfaceSunken),
            padding: [4; 4],
            gap: 1,
            radius: 3,
            overflow: Overflow::Clip,
            ..Default::default()
        });
        let line = StyleRecord { height: Dim::Px(34), padding: [2, 3, 2, 3], shrink: 0, font_size: 1, line_clamp: 1, fg: role(Role::TextDefault), ..Default::default() };
        let normal = b.style(line);
        let strong = b.style(StyleRecord { font_weight: FontWeight::Bold, fg: role(Role::AccentBase), ..line });
        let active = b.style(StyleRecord { bg: role(Role::SurfaceRaised), radius: 2, ..line });
        let cap = ((h as f32 / scale - 120.) / 40.).clamp(1., 9.) as usize;
        self.first = self.index.saturating_sub(cap - 1);
        let rows = self.matches.iter().enumerate().skip(self.first).take(cap);
        let count = rows.len();
        b.open(NodeKind::Box, 1, root, 1);
        b.open(NodeKind::Box, 2, panel, 2 + count.max(1) as u32);
        b.text(3, strong, &format!("Commands    ›    {}▏", self.query));
        if count == 0 {
            b.text(4, normal, "No matching command");
        }
        for (i, j) in rows {
            b.text(10 + i as u32, if i == self.index { active } else { normal }, self.choices.get(*j).map_or("", |(label, _)| label));
        }
        b.text(5, normal, &format!("↑ ↓   Browse     Enter   Apply     Esc   Cancel     ·   {}", self.matches.len()));
        b.close();
        b.close();
        let ops = b.finish(self.seq != 0);
        self.seq += 1;
        self.driver.handle_frame(Frame::Batch(Batch { seq: self.seq, ops }));
        self.driver.paint(w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_and_preview_are_reversible() {
        let mut p = Palette::new(1, [0; 4], AccessSnapshot { nodes: vec![], focus: 0, scale: 1. }, Some(2), &[]);
        for c in "frst".chars() {
            p.key(&c.to_string());
        }
        assert_eq!(p.selected().map_or(p.original, |a| a.look(p.original)), [2, 0, 0, 0]);
        assert!(!p.paint(720, 600, 1.).quads.is_empty());
        p.key("Backspace");
        assert!(!p.paint(360, 440, 1.).quads.is_empty());
        assert_eq!(p.original, [0; 4]);
    }
}
