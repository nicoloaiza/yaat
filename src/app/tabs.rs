//! Pestañas: abrir, cerrar, activar y su render.

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Rounding, Shape};

use super::{Session, YaatApp, DOT, EXIT_ERR, EXIT_OK, TAB_ACTIVE_BG};
use crate::term::DEFAULT_FG;

impl YaatApp {
    pub(super) fn open_new_tab(&mut self) {
        match Session::new(
            self.cols as u16,
            self.rows as u16,
            Self::notifier(&self.ctx),
        ) {
            Ok(s) => {
                self.sessions.push(s);
                self.active = self.sessions.len() - 1;
                self.sel = None;
            }
            Err(e) => self.show_toast(format!("no se pudo abrir la pestaña: {e}")),
        }
    }

    pub(super) fn close_active_tab(&mut self) {
        self.close_tab_at(self.active);
    }

    /// Cierra la pestaña `i` (clic en su ✕ o ⌘W sobre la activa).
    /// `remove` (no `swap_remove`): conserva el orden y la pestaña activa.
    pub(super) fn close_tab_at(&mut self, i: usize) {
        if self.sessions.len() <= 1 || i >= self.sessions.len() {
            return; // siempre dejamos al menos una sesión
        }
        // pestaña ocupada (comando o agente en curso): pedir confirmación
        let busy = self.sessions[i].term.phase == crate::blocks::Phase::Output
            || self.sessions[i].agent.as_ref().is_some_and(|a| !a.done);
        let now = self.ctx.input(|inp| inp.time);
        let confirmed = self
            .confirm_close
            .is_some_and(|(ci, t)| ci == i && now - t < 4.0);
        if busy && !confirmed {
            self.confirm_close = Some((i, now));
            self.show_toast(format!(
                "Esa pestaña tiene algo corriendo: ciérrala otra vez ({}W o la X de la pestaña) para confirmar",
                crate::platform::MOD_LABEL
            ));
            return;
        }
        self.confirm_close = None;
        let mut closed = self.sessions.remove(i);
        closed.shutdown();
        if self.active > i || self.active >= self.sessions.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.sel = None;
        self.sync_active_size();
    }

    pub(super) fn activate_tab(&mut self, i: usize) {
        if i == self.active || i >= self.sessions.len() {
            return;
        }
        self.active = i;
        self.sel = None;
        self.focused_block = None;
        self.sessions[i].has_new = false;
        self.sessions[i].bg_exit = None;
        self.sync_active_size();
    }

    /// La pestaña activa toma el tamaño actual de la ventana.
    pub(super) fn sync_active_size(&mut self) {
        let (cols, rows) = (self.cols, self.rows);
        let s = &mut self.sessions[self.active];
        s.term.set_size(cols, rows);
        s.pty.resize(cols as u16, rows as u16);
    }

    pub(super) fn render_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            // el clic se aplica DESPUÉS del bucle: cerrar una pestaña a mitad
            // del dibujo dejaba índices inválidos y la app se caía
            let mut clicked: Option<(usize, bool)> = None;
            for i in 0..self.sessions.len() {
                if let Some(on_x) = self.render_tab(ui, i) {
                    clicked = Some((i, on_x));
                }
                ui.add_space(4.0);
            }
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
    fn render_tab(&mut self, ui: &mut egui::Ui, i: usize) -> Option<bool> {
        let (title, has_new, cwd, bg_exit) = {
            let s = &self.sessions[i];
            (s.title(), s.has_new, s.term.cwd.clone(), s.bg_exit)
        };
        let is_active = i == self.active;

        let title_color = if has_new {
            DOT
        } else if is_active {
            DEFAULT_FG
        } else {
            Color32::from_gray(140)
        };
        let fid = FontId::proportional(12.0);
        let galley = ui
            .ctx()
            .fonts(|f| f.layout_no_wrap(format!(" {title} "), fid, title_color));

        let h = 22.0;
        let pad = 7.0;
        let icon_zone = 16.0;
        let w = pad + galley.size().x + 4.0 + icon_zone + pad;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
        let p = ui.painter();

        let bg = if is_active {
            TAB_ACTIVE_BG
        } else if resp.hovered() {
            Color32::from_rgb(30, 33, 40)
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            p.rect_filled(rect, Rounding::same(7.0), bg);
        }

        let text_pos = Pos2::new(rect.min.x + pad, rect.center().y - galley.size().y / 2.0);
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
            "Nueva pestaña ({m}T)",
            m = crate::platform::MOD_LABEL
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
