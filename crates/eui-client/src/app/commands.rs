use super::*;
use crate::chrome::palette::{Action, Palette};

impl Shell {
    pub(super) fn commands_open(&mut self, renderer: &eui_render::Renderer) {
        let other = (self.chrome.is_some() && self.tabs.len() > 1).then(|| self.tabs.get((self.active + 1) % self.tabs.len())).flatten().map(|t| t.id);
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let menu = Palette::new(t.id, t.appearance, t.backend.access_tree(), other, &t.recent);
        self.palette = Some((Box::new(menu), renderer.session()));
        self.window.request_redraw();
    }

    pub(super) fn commands_change(&mut self, key: &str) {
        let Some((p, _)) = &mut self.palette else { return };
        p.key(key);
        let look = p.selected().map_or(p.original, |a| a.look(p.original));
        if look != p.applied {
            if let Some(t) = self.tabs.get_mut(self.active).filter(|t| t.id == p.tab) {
                let out = t.backend.preview(0, look);
                t.send(out);
                p.applied = look;
            }
        }
        self.window.request_redraw();
    }

    pub(super) fn commands_close(&mut self, commit: bool) {
        let Some((p, _)) = self.palette.take() else { return };
        self.window.request_redraw();
        let Some(i) = self.tabs.iter().position(|t| t.id == p.tab) else { return };
        let Some(t) = self.tabs.get_mut(i) else { return };
        let action = p.selected().filter(|_| commit && i == self.active).cloned();
        let look = action.as_ref().map_or(p.original, |a| a.look(p.original));
        if look != p.applied {
            let out = t.backend.preview(0, look);
            t.send(out);
        }
        t.appearance = look;
        let Some(action) = action else { return };
        if matches!(action, Action::Click(..) | Action::Edit(..)) && !action.valid(&t.backend.access_tree()) {
            return;
        }
        t.recent.retain(|a| *a != action);
        t.recent.insert(0, action.clone());
        t.recent.truncate(6);
        match action {
            Action::Look(..) => {}
            Action::Click(id, _) => {
                let out = t.backend.access_action(id, 1);
                t.send(out);
            }
            Action::Edit(_, key) => {
                for down in [true, false] {
                    self.send_to_tab(Input::Key { key: key.into(), modifiers: SHELL_MOD, down });
                }
            }
            Action::Width(_) | Action::Split(_) => {
                self.preview_width = if let Action::Width(w) = action { w } else { 0 };
                self.split = if let Action::Split(id) = action { Some(id) } else { None };
                self.resize_content();
            }
        }
    }

    pub(super) fn side_index(&self) -> Option<usize> {
        let id = self.split?;
        self.tabs.iter().position(|t| t.id == id).filter(|i| *i != self.active && !self.showing_blank())
    }

    pub(super) fn pane_width(&self) -> u32 {
        let w = self.config.width;
        if self.side_index().is_some() {
            (w / 2).max(1)
        } else if self.preview_width != 0 {
            w.min((self.preview_width as f32 * self.app_scale()).round() as u32).max(1)
        } else {
            w
        }
    }

    pub(super) fn resize_content(&mut self) {
        let (w, h) = self.content_size();
        self.send_to_tab(Input::Resized(w, h, self.app_scale()));
        if let Some(i) = self.side_index() {
            let scale = self.scale();
            let w = self.config.width.saturating_sub(self.pane_width()).max(1);
            let h = self.config.height.saturating_sub(self.content_origin()).max(1);
            let Some(t) = self.tabs.get_mut(i) else { return };
            let scale = scale * t.zoom;
            let out = t.backend.input(Input::Resized(w as f32 / scale, h as f32 / scale, scale));
            t.send(out);
        }
        self.window.request_redraw();
    }
}

/// A first-frame placeholder, owned by the window. Never covers a populated
/// tree, a consent prompt or a connection failure.
pub(super) fn skeleton(list: &mut eui_render::DrawList, w: u32, h: u32, scale: f32) {
    let clip = list.clips.len() as u32;
    list.clips.push([0, 0, w, h]);
    let x = 24. * scale;
    for (i, f) in [0.35, 0.84, 0.65, 0.72].into_iter().enumerate() {
        list.quads.push(eui_render::Quad {
            rect: [x, (32. + i as f32 * 32.) * scale, ((w as f32 - 2. * x) * f).max(1.), 16. * scale],
            params: [5. * scale, 0., 0., 1.],
            fill: [0.46, 0.51, 0.6, 0.24],
            ..Default::default()
        });
    }
    list.runs.push(eui_render::Run { clip, first: 0, count: 4, ..Default::default() });
    list.serial = 0;
}
