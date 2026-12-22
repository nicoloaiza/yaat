//! Pestañas: abrir, cerrar, activar y su render.

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Rounding, Shape};

use super::{tab_active_bg, Session, SplitDir, Tab, YaatApp, DOT, EXIT_ERR, EXIT_OK};
use crate::term::default_fg;

/// Máximo de paneles por pestaña.
const MAX_PANES: usize = 4;

impl YaatApp {
    /// Nueva sesión que arranca en `cwd` (None = la carpeta de inicio).
    pub(super) fn new_session_in(&mut self, cwd: Option<std::path::PathBuf>) -> Option<usize> {
        match Session::new(
            self.cols as u16,
            self.rows as u16,
            Self::notifier(&self.ctx),
            cwd,
        ) {
            Ok(s) => {
                self.sessions.push(s);
                Some(self.sessions.len() - 1)
            }
            Err(e) => {
                self.show_toast(format!("no se pudo abrir el shell: {e}"));
                None
            }
        }
    }

    /// Pestaña que contiene la sesión `idx`.
    pub(super) fn tab_of(&self, idx: usize) -> Option<usize> {
        self.tabs.iter().position(|t| t.panes.contains(&idx))
    }

    /// Enfoca la sesión `idx` (su pestaña pasa a ser la activa).
    pub(super) fn focus_session(&mut self, idx: usize) {
        let Some(t) = self.tab_of(idx) else { return };
        if self.active != idx {
            self.sel = None;
            self.focused_block = None;
        }
        self.active = idx;
        self.active_tab = t;
        if let Some(f) = self.tabs[t].panes.iter().position(|&p| p == idx) {
            self.tabs[t].focus = f;
        }
        self.sessions[idx].has_new = false;
        self.sessions[idx].bg_exit = None;
    }

    /// Carpeta del panel enfocado, para que lo nuevo arranque ahí.
    fn here(&self) -> Option<std::path::PathBuf> {
        let d = self.pane_dir(self.active);
        (d != "~").then(|| crate::layout::resolve_dir(&d))
    }

    pub(super) fn open_new_tab(&mut self) {
        let here = self.here();
        if let Some(idx) = self.new_session_in(here) {
            self.tabs.push(Tab {
                panes: vec![idx],
                dir: SplitDir::Right,
                focus: 0,
                color: None,
            });
            self.focus_session(idx);
        }
    }

    /// Divide el panel enfocado (⌘D a la derecha, ⌘⇧D hacia abajo).
    pub(super) fn split(&mut self, dir: SplitDir) {
        let t = self.active_tab;
        if self.tabs[t].panes.len() >= MAX_PANES {
            self.show_toast(format!("como máximo {MAX_PANES} paneles por pestaña"));
            return;
        }
        let here = self.here();
        let Some(idx) = self.new_session_in(here) else {
            return;
        };
        let tab = &mut self.tabs[t];
        if tab.panes.len() == 1 {
            tab.dir = dir;
        }
        let at = (tab.focus + 1).min(tab.panes.len());
        tab.panes.insert(at, idx);
        self.focus_session(idx);
    }

    /// ⌘] / ⌘[: siguiente / anterior panel de la pestaña.
    pub(super) fn cycle_pane(&mut self, delta: i32) {
        let tab = &self.tabs[self.active_tab];
        let n = tab.panes.len() as i32;
        if n < 2 {
            return;
        }
        let f = (tab.focus as i32 + delta).rem_euclid(n) as usize;
        let idx = tab.panes[f];
        self.focus_session(idx);
    }

    /// ⌘W: cierra el panel enfocado; si es el único, la pestaña.
    pub(super) fn close_active_tab(&mut self) {
        if self.tabs[self.active_tab].panes.len() > 1 {
            self.close_pane(self.active);
        } else {
            self.close_tab_at(self.active_tab);
        }
    }

    /// ¿Hay algo corriendo en la sesión? (para pedir confirmación)
    fn busy_session(&self, idx: usize) -> bool {
        let s = &self.sessions[idx];
        s.term.phase == crate::blocks::Phase::Output || s.agent.as_ref().is_some_and(|a| !a.done)
    }

    /// Confirmación de cierre: true si se puede cerrar ya.
    fn confirm(&mut self, key: usize, busy: bool, what: &str) -> bool {
        let now = self.ctx.input(|inp| inp.time);
        let confirmed = self
            .confirm_close
            .is_some_and(|(ci, t)| ci == key && now - t < 4.0);
        if busy && !confirmed {
            self.confirm_close = Some((key, now));
            self.show_toast(format!(
                "{what} tiene algo corriendo: ciérralo otra vez ({}W o la X) para confirmar",
                crate::platform::MOD_LABEL
            ));
            return false;
        }
        self.confirm_close = None;
        true
    }

    /// Quita la sesión `idx` y reajusta los índices de los paneles.
    pub(super) fn remove_session(&mut self, idx: usize) {
        let mut closed = self.sessions.remove(idx);
        closed.shutdown();
        for t in &mut self.tabs {
            t.panes.retain(|&p| p != idx);
            for p in &mut t.panes {
                if *p > idx {
                    *p -= 1;
                }
            }
            t.focus = t.focus.min(t.panes.len().saturating_sub(1));
        }
        self.tabs.retain(|t| !t.panes.is_empty());
    }

    /// Cierra un panel de una pestaña con varios.
    pub(super) fn close_pane(&mut self, idx: usize) {
        let Some(t) = self.tab_of(idx) else { return };
        if self.tabs[t].panes.len() <= 1 {
            return self.close_tab_at(t);
        }
        if !self.confirm(idx, self.busy_session(idx), "Ese panel") {
            return;
        }
        let pos = self.tabs[t]
            .panes
            .iter()
            .position(|&p| p == idx)
            .unwrap_or(0);
        self.remove_session(idx);
        let tab = &self.tabs[t];
        let next = tab.panes[pos.min(tab.panes.len() - 1)];
        self.active = usize::MAX;
        self.focus_session(next);
    }

    /// Cierra la pestaña `t` con todos sus paneles.
    /// `remove` (no `swap_remove`): conserva el orden y la pestaña activa.
    pub(super) fn close_tab_at(&mut self, t: usize) {
        if self.tabs.len() <= 1 || t >= self.tabs.len() {
            return; // siempre dejamos al menos una pestaña
        }
        let busy = self.tabs[t].panes.iter().any(|&p| self.busy_session(p));
        if !self.confirm(1_000_000 + t, busy, "Esa pestaña") {
            return;
        }
        let mut panes = self.tabs[t].panes.clone();
        panes.sort_unstable_by(|a, b| b.cmp(a)); // de mayor a menor
        for p in panes {
            self.remove_session(p);
        }
        let at = if self.active_tab > t || self.active_tab >= self.tabs.len() {
            self.active_tab.saturating_sub(1)
        } else {
            self.active_tab
        };
        let tab = &self.tabs[at.min(self.tabs.len() - 1)];
        let next = tab.panes[tab.focus];
        self.active = usize::MAX;
        self.focus_session(next);
    }

    pub(super) fn activate_tab(&mut self, t: usize) {
        if t >= self.tabs.len() || t == self.active_tab {
            return;
        }
        let tab = &self.tabs[t];
        let idx = tab.panes[tab.focus];
        for &p in &tab.panes.clone() {
            self.sessions[p].has_new = false;
            self.sessions[p].bg_exit = None;
        }
        self.focus_session(idx);
    }

    pub(super) fn render_tabs(&mut self, ui: &mut egui::Ui) {
        const GAP: f32 = 4.0;
        const PLUS_W: f32 = 24.0;
        const MIN_TAB_W: f32 = 84.0;
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            // el clic se aplica DESPUÉS del bucle: cerrar una pestaña a mitad
            // del dibujo dejaba índices inválidos y la app se caía
            let mut clicked: Option<(usize, bool)> = None;
            let n = self.tabs.len().max(1) as f32;
            // las pestañas se reparten todo el ancho (menos el "+"); si no
            // caben a MIN_TAB_W, la tira se desplaza en horizontal
            let strip_w = (ui.available_width() - PLUS_W - 12.0).max(MIN_TAB_W);
            let tab_w = ((strip_w - GAP * (n - 1.0)) / n).max(MIN_TAB_W);
            egui::ScrollArea::horizontal()
                .id_salt("tab_strip")
                .max_width(strip_w)
                .auto_shrink([false, true])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = GAP;
                        for i in 0..self.tabs.len() {
                            if let Some(on_x) = self.render_tab(ui, i, tab_w) {
                                clicked = Some((i, on_x));
                            }
                        }
                    });
                });
            ui.add_space(6.0);
            let plus = self.render_plus_button(ui).clicked();
            match clicked {
                Some((i, true)) => self.close_tab_at(i),
                Some((i, false)) => self.activate_tab(i),
                None => {}
            }
            if plus {
                self.open_new_tab();
            }
        });
    }

    /// Una pestaña dibujada a mano: título + zona ✕ integrada.
    /// Devuelve Some(clic_en_✕) si la pestaña recibió un clic.
    fn render_tab(&mut self, ui: &mut egui::Ui, i: usize, w: f32) -> Option<bool> {
        let (title, has_new, cwd, bg_exit) = {
            let tab = &self.tabs[i];
            let s = &self.sessions[tab.panes[tab.focus]];
            let n = tab.panes.len();
            let title = if n > 1 {
                format!("{} ·{n}", s.title())
            } else {
                s.title()
            };
            let has_new = tab.panes.iter().any(|&p| self.sessions[p].has_new);
            let bg_exit = tab.panes.iter().find_map(|&p| self.sessions[p].bg_exit);
            (title, has_new, s.term.cwd.clone(), bg_exit)
        };
        let is_active = i == self.active_tab;

        let title_color = if has_new {
            DOT
        } else if is_active {
            default_fg()
        } else {
            Color32::from_gray(140)
        };
        let fid = FontId::proportional(14.5);
        let h = 30.0;
        let pad = 8.0;
        let icon_zone = 16.0;
        // el texto va centrado en toda la pestaña: se reserva la misma zona
        // a cada lado (la ✕ a la derecha, vacía a la izquierda)
        let max_text_w = (w - 2.0 * (pad + icon_zone)).max(20.0);
        let ctx = ui.ctx().clone();
        let layout =
            |s: &str| ctx.fonts(|f| f.layout_no_wrap(s.to_string(), fid.clone(), title_color));
        let mut galley = layout(&title);
        if galley.size().x > max_text_w {
            let mut chars: Vec<char> = title.chars().collect();
            while chars.len() > 1 {
                chars.pop();
                let cut: String = chars.iter().collect::<String>() + "…";
                galley = layout(&cut);
                if galley.size().x <= max_text_w {
                    break;
                }
            }
        }
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
        let p = ui.painter();

        let bg = if is_active {
            tab_active_bg()
        } else if resp.hovered() {
            crate::theme::current().pill_bg
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            p.rect_filled(rect, Rounding::same(8.0), bg);
        }
        if is_active {
            // borde fino de "cristal"
            p.rect_stroke(
                rect,
                Rounding::same(8.0),
                egui::Stroke::new(1.0_f32, Color32::from_white_alpha(22)),
            );
        }
        // color propio: tinte de fondo y una raya abajo
        if let Some((r, g, b)) = self.tabs[i]
            .color
            .as_deref()
            .and_then(crate::layout::tab_color)
        {
            let tint = if is_active { 70 } else { 38 };
            p.rect_filled(
                rect,
                Rounding::same(7.0),
                Color32::from_rgba_unmultiplied(r, g, b, tint),
            );
            let line = Rect::from_min_max(
                Pos2::new(rect.min.x + 6.0, rect.max.y - 2.5),
                Pos2::new(rect.max.x - 6.0, rect.max.y - 0.5),
            );
            p.rect_filled(line, Rounding::same(1.0), Color32::from_rgb(r, g, b));
        }

        let text_pos = Pos2::new(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        );
        // punto verde/rojo: terminó un comando mientras no la mirabas
        if let Some(e) = bg_exit {
            let c = if e == 0 { EXIT_OK } else { EXIT_ERR };
            p.circle_filled(Pos2::new(rect.min.x + 5.0, rect.center().y), 2.5, c);
        }
        p.add(Shape::galley(text_pos, galley, Color32::WHITE));

        let x_zone = Rect::from_min_max(
            Pos2::new(rect.max.x - pad - icon_zone, rect.min.y + 3.0),
            Pos2::new(rect.max.x - pad, rect.max.y - 3.0),
        );
        let hover_x = resp.hovered()
            && ui
                .input(|inp| inp.pointer.hover_pos())
                .is_some_and(|pt| x_zone.contains(pt));
        if is_active || resp.hovered() {
            let color = if hover_x {
                EXIT_ERR
            } else if is_active {
                Color32::from_gray(170)
            } else {
                Color32::from_gray(140)
            };
            Self::paint_close(ui, x_zone, color);
        }

        let clicked = resp.clicked();
        let on_x = resp
            .interact_pointer_pos()
            .is_some_and(|pt| x_zone.contains(pt));

        // clic derecho: color de la pestaña
        let current = self.tabs[i].color.clone();
        let mut pick: Option<Option<String>> = None;
        resp.context_menu(|ui| {
            ui.label(egui::RichText::new("Color de la pestaña").size(12.0).weak());
            for (id, name, (r, g, b)) in crate::layout::TAB_COLORS {
                ui.horizontal(|ui| {
                    let (sw, _) =
                        ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(sw.center(), 5.5, Color32::from_rgb(*r, *g, *b));
                    let on = current.as_deref() == Some(*id);
                    if ui.selectable_label(on, *name).clicked() {
                        pick = Some(Some(id.to_string()));
                        ui.close_menu();
                    }
                });
            }
            ui.separator();
            if ui
                .add_enabled(current.is_some(), egui::Button::new("Sin color"))
                .clicked()
            {
                pick = Some(None);
                ui.close_menu();
            }
        });
        if let Some(c) = pick {
            self.tabs[i].color = c;
        }

        if has_new {
            resp.on_hover_text("Hay salida nueva · clic para verla");
        } else {
            resp.on_hover_text(cwd);
        }

        clicked.then_some(on_x)
    }

    /// Botón "+" dibujado con el painter (nítido a cualquier DPI).
    fn render_plus_button(&self, ui: &mut egui::Ui) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 20.0), egui::Sense::click());
        let p = ui.painter();
        let c = rect.center();
        let s = 4.6;
        let th: f32 = 1.7;
        let color = if resp.hovered() {
            Color32::WHITE
        } else {
            Color32::from_gray(150)
        };
        p.rect_filled(
            egui::Rect::from_center_size(c, egui::vec2(s * 2.0 + th, th)),
            th / 2.0,
            color,
        );
        p.rect_filled(
            egui::Rect::from_center_size(c, egui::vec2(th, s * 2.0 + th)),
            th / 2.0,
            color,
        );
        resp.on_hover_text(format!(
            "Nueva pestaña ({})",
            self.keymap.1.label("new_tab")
        ))
    }

    /// Icono ✕ dibujado con dos segmentos (no depende de glifos de fuente).
    fn paint_close(ui: &egui::Ui, zone: Rect, color: Color32) {
        let c = zone.center();
        let s = 3.2;
        let th: f32 = 1.5;
        let p = ui.painter();
        p.line_segment(
            [Pos2::new(c.x - s, c.y - s), Pos2::new(c.x + s, c.y + s)],
            egui::Stroke::new(th, color),
        );
        p.line_segment(
            [Pos2::new(c.x - s, c.y + s), Pos2::new(c.x + s, c.y - s)],
            egui::Stroke::new(th, color),
        );
    }

    // ------------------------------------------------------ bloques
}
