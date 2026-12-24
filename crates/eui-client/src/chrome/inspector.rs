//! Window-owned DevTools. A private driver paints this layer at window
//! scale. The inspected page keeps its viewport, zoom, focus and styles.
use super::{Builder, Driver, Input};
use crate::worker::inspection::{Inspection, Item, PAGE};
use crate::worker::Backend;
use eui_proto::{Batch, ColorRef, Dim, Display, FontWeight, Frame, Justify, NodeKind, Overflow, StyleRecord, ThemeMode};
use eui_render::{DrawList, Quad, Run};
use eui_theme::Role;

const PANEL: u32 = 2;
const FIRST_ROW: u32 = 10;
const WIDTH: u16 = 320;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Select(u64),
    More(u32),
    Pick,
    Side,
    Style(usize),
}

pub(crate) struct Inspector {
    pub driver: Driver,
    pub traffic: (u64, u64),
    timings: std::collections::VecDeque<f64>,
    chart: Option<u32>,
    size: (u32, u32, f32),
    seq: u64,
    tab: u64,
    selected: u64,
    style: (u64, [u8; 4]),
    pub(crate) change: Option<(u64, [u8; 4])>,
    offset: u32,
    left: bool,
    pub picking: bool,
    freeze: Option<(f32, f32)>,
    actions: Vec<(u32, Action)>,
    scroll: usize,
    max_scroll: usize,
}

impl Inspector {
    pub(crate) fn new() -> Self {
        let mut driver = Driver::unrecorded(1.0, 1.0, 1.0, 0);
        driver.set_desktop_theme(Some(ThemeMode::Dark), vec![(Role::AccentBase, 0x72e6c1ff), (Role::SurfaceSunken, 0x141920ff), (Role::SurfaceRaised, 0x25303cff), (Role::TextDefault, 0xe3eaf3ff)]);
        Self {
            driver,
            traffic: (0, 0),
            timings: Default::default(),
            chart: None,
            size: (0, 0, 1.0),
            seq: 0,
            tab: 0,
            selected: 0,
            style: Default::default(),
            change: None,
            offset: 0,
            left: false,
            picking: false,
            freeze: None,
            actions: Vec::new(),
            scroll: 0,
            max_scroll: 0,
        }
    }

    pub(crate) fn toggle_pick(&mut self) {
        self.picking = !self.picking;
        self.offset = 0;
        self.scroll = 0;
        self.freeze = None;
    }

    pub(crate) fn contains(&self, x: f32, y: f32) -> bool {
        self.driver.session().lookup(PANEL).and_then(|ix| self.driver.layout().rect(ix)).is_some_and(|r| r.contains(x, y))
    }

    pub(crate) fn scroll(&mut self, down: bool) {
        self.scroll = if down { self.scroll.saturating_add(2).min(self.max_scroll) } else { self.scroll.saturating_sub(2) };
    }

    pub(crate) fn click(&mut self, x: f32, y: f32, zoom: f32) {
        if self.picking {
            // Resolve at paint, after any pending resize. While picking, the
            // panel moves out of the way, so the whole page can be inspected.
            self.freeze = Some((x / zoom, y / zoom));
            self.picking = false;
            return;
        }
        let action = self.actions.iter().find_map(|&(id, a)| self.driver.session().lookup(id).and_then(|ix| self.driver.layout().rect(ix)).filter(|r| r.contains(x, y)).map(|_| a));
        match action {
            Some(Action::Select(id)) => {
                self.selected = id;
                self.offset = 0;
                self.scroll = 0;
            }
            Some(Action::More(offset)) => self.offset = offset,
            Some(Action::Pick) => self.toggle_pick(),
            Some(Action::Style(index)) => {
                if self.style.0 != self.selected || index == 2 {
                    self.style = (self.selected, [0; 4]);
                }
                if let Some(v) = self.style.1.get_mut(index).filter(|_| index < 2) {
                    *v = (*v + 1) % if index == 0 { 10 } else { 6 };
                }
                self.change = Some(self.style);
            }
            Some(Action::Side) => self.left = !self.left,
            None => {}
        }
    }

    pub(crate) fn paint(&mut self, backend: &Backend, tab: u64, size: (u32, u32, f32), zoom: f32, pointer: Option<(f32, f32)>, paint_ms: f64) -> DrawList {
        let (w, h, scale) = size;
        if self.size != size {
            self.driver.input(Input::Resized(w as f32 / scale, h as f32 / scale, scale));
            self.size = size;
        }
        if self.tab != tab {
            self.tab = tab;
            self.style = Default::default();
            self.timings.clear();
            self.selected = 0;
            self.offset = 0;
            self.scroll = 0;
        }
        let point = if self.picking { pointer } else { self.freeze.take() };
        if let Some((x, _)) = point {
            self.left = x * zoom * scale > w as f32 / 2.;
        }
        let info = backend.inspect(self.selected, point, self.offset);
        if !self.picking {
            if let Some(i) = &info {
                self.selected = i.selected.id;
            }
        }
        if self.timings.len() == 60 {
            self.timings.pop_front();
        }
        self.timings.push_back(paint_ms);
        self.rebuild(info.as_deref(), paint_ms);
        let mut list = (*self.driver.paint(w, h)).clone();
        if let Some(i) = info {
            highlight(&mut list, &i, scale * zoom, (w, h));
            if let Some(rect) = self.chart.and_then(|id| self.driver.session().lookup(id)).and_then(|ix| self.driver.layout().rect(ix)) {
                let first = list.quads.len() as u32;
                let step = rect.w * scale / 60.;
                for (idx, ms) in self.timings.iter().rev().enumerate() {
                    let height = ((*ms as f32 / 33.33).clamp(0.05, 1.) * rect.h) * scale;
                    let x = (rect.x + rect.w) * scale - (idx + 1) as f32 * step;
                    let fill = if *ms > 16.67 { [1., 0.46, 0.12, 1.] } else { [0.17, 0.79, 0.53, 1.] };
                    list.quads.push(Quad { rect: [x, (rect.y + rect.h) * scale - height, (step - scale).max(1.), height], params: [0., 0., 0., 1.], fill, ..Default::default() });
                }
                list.runs.push(Run { first, clip: list.clips.len() as u32, count: self.timings.len() as u32, ..Default::default() });
                list.clips.push([0, 0, w, h]);
                list.serial = 0;
            }
        }
        list
    }

    fn rebuild(&mut self, info: Option<&Inspection>, paint_ms: f64) {
        let mut b = Builder::new();
        // Keep the style catalogue identical on every mount.
        let root = |justify| StyleRecord { display: Display::Row, justify, width: Dim::Percent(10000), height: Dim::Percent(10000), ..Default::default() };
        let start = b.style(root(Justify::Start));
        let end = b.style(root(Justify::End));
        let role = |r: Role| ColorRef::role(r.id());
        let panel = b.style(StyleRecord {
            display: Display::Column,
            width: Dim::Px(WIDTH),
            max_width: Dim::Percent(10000),
            height: Dim::Percent(10000),
            bg: role(Role::SurfaceSunken),
            padding: [5; 4],
            gap: 2,
            overflow: Overflow::Clip,
            ..Default::default()
        });
        let line = StyleRecord { height: Dim::Px(28), padding: [2, 0, 2, 0], shrink: 0, font_size: 1, line_clamp: 1, fg: role(Role::TextDefault), ..Default::default() };
        let text = b.style(line);
        let strong = b.style(StyleRecord { font_weight: FontWeight::Bold, fg: role(Role::AccentBase), ..line });
        let button = b.style(StyleRecord { bg: role(Role::SurfaceRaised), padding: [2, 3, 2, 3], radius: 2, ..line });
        let heading = b.style(StyleRecord { font_size: 2, font_weight: FontWeight::Bold, fg: role(Role::AccentBase), ..line });
        let mut rows = Vec::new();
        let label = |n: Item| format!("{:?}  #{}:{}", n.kind, n.id >> 32, n.id as u32);
        rows.push((heading, "EUI DevTools     /     F12".to_owned(), None));
        rows.push((button, if self.picking { "Click to pin   /   Esc to cancel" } else { "Pick element    Ctrl + Shift + C" }.into(), Some(Action::Pick)));
        rows.push((button, if self.left { "Move panel right" } else { "Move panel left" }.into(), Some(Action::Side)));
        self.chart = None;
        let chart_style = b.style(StyleRecord { bg: role(Role::SurfaceRaised), ..line });
        if let Some(i) = info {
            if let Some(parent) = i.parent {
                rows.push((button, format!("↑   Parent     {}", label(parent)), Some(Action::Select(parent.id))));
            }
            rows.push((strong, format!("{}{}", label(i.selected), if i.focused { "   • Focus" } else { "" }), None));
            rows.push((text, i.rect.map_or_else(|| "Outside layout".to_owned(), |[x, y, w, h]| format!("{w:.0} × {h:.0} px     at {x:.0}, {y:.0}")), None));
            let edges = |[t, r, b, l]: [f32; 4]| format!("{t:.0}   {r:.0}   {b:.0}   {l:.0}");
            rows.push((text, format!("Padding    {}", edges(i.padding)), None));
            rows.push((text, format!("Margin      {}", edges(i.margin)), None));
            rows.push((text, format!("Style {}    Props {}    Handlers {}", i.style, i.props, i.handlers), None));
            let options = if self.style.0 == self.selected { self.style.1 } else { [0; 4] };
            for (index, name) in ["Padding", "Radius"].iter().enumerate() {
                let value = options.get(index).and_then(|v| v.checked_sub(1)).map_or_else(|| "original".to_owned(), |v| v.to_string());
                rows.push((button, format!("{name} scale   {value}    +"), Some(Action::Style(index))));
            }
            rows.push((button, "Reset shared style".into(), Some(Action::Style(2))));
            rows.push((strong, "Performance    /    last 60 paints".into(), None));
            rows.push((chart_style, " ".to_owned(), None));
            let peak = self.timings.iter().copied().fold(0., f64::max);
            rows.push((text, format!("{paint_ms:.2} ms     Peak {peak:.2} ms     Layouts {}", i.layouts), None));
            let (rx, tx) = self.traffic;
            rows.push((text, format!("Session    ↓ {} B     ↑ {} B", rx, tx), None));
            rows.push((strong, format!("Children   {}", i.total), None));
            if self.offset > 0 {
                rows.push((button, "↑  Previous children".into(), Some(Action::More(self.offset.saturating_sub(PAGE as u32)))));
            }
            for child in &i.children {
                rows.push((button, format!("›  {}", label(*child)), Some(Action::Select(child.id))));
            }
            let next = self.offset.saturating_add(PAGE as u32);
            if next < i.total {
                rows.push((button, "↓  More children".into(), Some(Action::More(next))));
            }
        } else {
            rows.push((text, "No component here".to_owned(), None));
        }
        rows.push((button, "Select focus or root".to_owned(), Some(Action::Select(0))));
        let capacity = ((self.size.1 as f32 / self.size.2 - 32.) / 32.).floor().max(1.) as usize;
        self.max_scroll = rows.len().saturating_sub(capacity);
        self.scroll = self.scroll.min(self.max_scroll);
        b.open(NodeKind::Box, 1, if self.left { start } else { end }, 1);
        b.open(NodeKind::Box, PANEL, panel, (rows.len() - self.scroll) as u32);
        self.actions.clear();
        for (index, (style, value, action)) in rows.into_iter().skip(self.scroll).enumerate() {
            let id = FIRST_ROW + index as u32;
            if style == chart_style {
                self.chart = Some(id);
            }
            b.text(id, style, &value);
            if let Some(a) = action {
                self.actions.push((id, a));
            }
        }
        b.close();
        b.close();
        let ops = b.finish(self.seq != 0);
        self.seq += 1;
        self.driver.handle_frame(Frame::Batch(Batch { seq: self.seq, ops }));
    }
}

fn highlight(list: &mut DrawList, i: &Inspection, scale: f32, size: (u32, u32)) {
    let Some([x, y, w, h]) = i.rect else { return };
    if w <= 0. || h <= 0. {
        return;
    }
    let first = list.quads.len() as u32;
    let clip = list.clips.len() as u32;
    list.clips.push([0, 0, size.0, size.1]);
    let mut add = |rect: [f32; 4], stroke: [f32; 4], alpha: f32| {
        let [r, g, b, _] = stroke;
        list.quads.push(Quad { rect: rect.map(|v| v * scale), params: [0., scale, 0., 1.], fill: [r, g, b, alpha], stroke, ..Default::default() });
    };
    let [t, r, b, l] = i.margin;
    if i.margin != [0.; 4] {
        add([x - l, y - t, (w + l + r).max(0.), (h + t + b).max(0.)], [1., 0.46, 0.12, 1.], 0.06);
    }
    add([x, y, w, h], [0.12, 0.52, 1., 1.], 0.11);
    let [t, r, b, l] = i.padding;
    if i.padding != [0.; 4] && w > l + r && h > t + b {
        add([x + l, y + t, w - l - r, h - t - b], [0.1, 0.88, 0.53, 1.], 0.08);
    }
    list.runs.insert(0, Run { clip, first, count: list.quads.len() as u32 - first, ..Default::default() });
    list.serial = 0;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn counter() -> Backend {
        let mut d = Driver::unrecorded(900., 720., 1., 0);
        d.handle_frame(Frame::Batch(counter_server::Counter::default().first()));
        d.paint(900, 720);
        Backend::local(d)
    }

    #[test]
    fn inspector_picks_in_app_units_and_navigates_without_app_input() {
        let backend = counter();
        let size = (900, 720, 1.);
        let mut panel = Inspector::new();
        let list = panel.paint(&backend, 1, size, 1., None, 2.);
        assert!(panel.driver.closed().is_none(), "{:?}", panel.driver.closed());
        assert!(panel.contains(880., 100.) && !panel.contains(10., 100.));
        assert!(list.quads.len() > 50);
        let plus = backend.inspect(4, None, 0).unwrap();
        let [x, y, w, h] = plus.rect.unwrap();
        let point = (x + w / 2., y + h / 2.);
        let hit = backend.inspect(0, Some(point), 0).unwrap();
        panel.toggle_pick();
        let zoom = 1.5;
        let list = panel.paint(&backend, 1, size, zoom, Some(point), 3.);
        let first = list.runs.first().unwrap().first as usize;
        assert!(list.quads.iter().skip(first).any(|q| Some(q.rect) == hit.rect.map(|r| r.map(|v| v * zoom))));
        panel.click(point.0 * zoom, point.1 * zoom, zoom);
        panel.paint(&backend, 1, size, zoom, None, 3.);
        assert!(!panel.picking);
        assert_eq!(panel.selected, hit.selected.id);
        let parent = hit.parent.unwrap();
        let (row, _) = panel.actions.iter().find(|(_, a)| *a == Action::Select(parent.id)).unwrap();
        let r = panel.driver.layout().rect(panel.driver.session().lookup(*row).unwrap()).unwrap();
        panel.click(r.x + 1., r.y + 1., zoom);
        assert_eq!(panel.selected, parent.id);
        assert_eq!(backend.inspect(4, None, 0).as_ref(), Some(&plus));
        panel.paint(&backend, 2, size, 1., None, 2.);
        assert_eq!(panel.selected, backend.inspect(0, None, 0).unwrap().selected.id);
    }

    #[test]
    fn previews_change_resolved_style_and_reset_without_changing_the_server_table() {
        let mut backend = counter();
        let before = backend.inspect(4, None, 0).unwrap();
        let pad = if before.padding == [0.; 4] { 5 } else { 1 };
        backend.preview(4, [pad, 3, 0, 0]);
        backend.paint(900, 720);
        let preview = backend.inspect(4, None, 0).unwrap();
        assert_ne!(before.padding, preview.padding);
        assert_eq!(before.style, preview.style);
        backend.preview(4, [0; 4]);
        backend.paint(900, 720);
        assert_eq!(before.padding, backend.inspect(4, None, 0).unwrap().padding);
    }

    #[test]
    fn inspector_history_is_bounded_and_resets_on_tab_change() {
        let mut panel = Inspector::new();
        let backend = counter();
        for sample in 0..65 {
            panel.paint(&backend, 1, (900, 360, 1.), 1., None, f64::from(sample));
        }
        assert_eq!(panel.timings.len(), 60);
        assert_eq!(panel.timings.front(), Some(&5.));
        panel.scroll(true);
        assert!(panel.scroll > 0);
        panel.paint(&backend, 2, (900, 360, 1.), 1., None, 1.);
        assert_eq!(panel.timings.len(), 1);
        assert_eq!(panel.scroll, 0);
        assert!(panel.driver.closed().is_none());
    }
}
