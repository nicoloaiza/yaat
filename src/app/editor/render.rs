use eframe::egui;

use super::text::*;
use super::*;

impl YaatApp {
    /// Menú de completado bajo el editor.
    pub(in crate::app) fn render_menu(&self, ui: &mut egui::Ui, ed: &InputEditor) {
        let Some(m) = ed.menu.as_ref() else { return };
        let total = m.cands.len();
        let first = m
            .sel
            .saturating_sub(MENU_ROWS - 1)
            .min(total.saturating_sub(MENU_ROWS));
        let width = m
            .cands
            .iter()
            .map(|c| c.label.chars().count())
            .max()
            .unwrap_or(10)
            .clamp(16, 60) as f32
            * self.cell_w
            + 40.0;
        egui::Frame::default()
            .fill(crate::theme::current().pill_bg)
            .rounding(egui::Rounding::same(5.0))
            .inner_margin(egui::Margin::symmetric(4.0, 3.0))
            .show(ui, |ui| {
                for (i, c) in m.cands.iter().enumerate().skip(first).take(MENU_ROWS) {
                    let (rect, _) = ui
                        .allocate_exact_size(egui::vec2(width, self.line_h), egui::Sense::hover());
                    let p = ui.painter();
                    if i == m.sel {
                        p.rect_filled(
                            rect,
                            egui::Rounding::same(3.0),
                            crate::theme::current().tab_active_bg,
                        );
                    }
                    let (tag, color) = match c.kind {
                        crate::complete::Kind::Dir => ("dir", crate::app::DOT),
                        crate::complete::Kind::File => ("", crate::term::default_fg()),
                        crate::complete::Kind::Command => ("cmd", crate::app::EXIT_OK),
                        crate::complete::Kind::Sub => ("git", crate::app::EXIT_OK),
                    };
                    let g = ui
                        .ctx()
                        .fonts(|f| f.layout_no_wrap(c.label.clone(), self.font_id.clone(), color));
                    p.galley(
                        egui::pos2(rect.min.x + 6.0, rect.min.y),
                        g,
                        egui::Color32::WHITE,
                    );
                    if !tag.is_empty() {
                        let gt = ui.ctx().fonts(|f| {
                            f.layout_no_wrap(
                                tag.into(),
                                egui::FontId::proportional(10.0),
                                egui::Color32::from_gray(110),
                            )
                        });
                        let pos = egui::pos2(
                            rect.max.x - gt.size().x - 6.0,
                            rect.center().y - gt.size().y / 2.0,
                        );
                        p.galley(pos, gt, egui::Color32::WHITE);
                    }
                }
                if total > MENU_ROWS {
                    ui.label(
                        egui::RichText::new(format!(
                            "{}/{} · Tab siguiente · Enter elegir · esc cerrar",
                            m.sel + 1,
                            total
                        ))
                        .size(10.5)
                        .weak(),
                    );
                }
            });
    }

    /// Búsqueda ⌃R: campo + resultados con exit, carpeta y fecha.
    pub(in crate::app) fn render_search(&self, ui: &mut egui::Ui, ed: &mut InputEditor) {
        let Some(q) = ed.search.as_mut() else { return };
        let cwd = real_cwd(&self.sessions[self.active].term.cwd);
        let results = crate::history::search(
            &self.rich_history,
            &q.query,
            q.here.then_some(cwd.as_str()),
            200,
        );
        q.sel = q.sel.min(results.len().saturating_sub(1));
        let now = crate::history::now_secs();
        egui::Frame::default()
            .fill(crate::theme::current().pill_bg)
            .rounding(egui::Rounding::same(6.0))
            .inner_margin(egui::Margin::symmetric(8.0, 6.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("historial")
                            .size(11.0)
                            .color(crate::app::DOT),
                    );
                    let resp = egui::TextEdit::singleline(&mut q.query)
                        .id(search_id())
                        .font(self.font_id.clone())
                        .hint_text("buscar…")
                        .desired_width(ui.available_width() - 210.0)
                        .show(ui)
                        .response;
                    if !self.settings.open {
                        resp.request_focus();
                    }
                    if resp.changed() {
                        q.sel = 0;
                    }
                    let scope = if q.here {
                        "esta carpeta"
                    } else {
                        "todas las carpetas"
                    };
                    ui.label(
                        egui::RichText::new(format!("{scope} (Tab) · Enter usar · esc"))
                            .size(10.5)
                            .weak(),
                    );
                });
                ui.add_space(2.0);
                if results.is_empty() {
                    ui.label(egui::RichText::new("sin resultados").size(11.0).weak());
                    return;
                }
                let first = q.sel.saturating_sub(SEARCH_ROWS - 1);
                for (i, e) in results.iter().enumerate().skip(first).take(SEARCH_ROWS) {
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), self.line_h + 2.0),
                        egui::Sense::hover(),
                    );
                    let p = ui.painter();
                    if i == q.sel {
                        p.rect_filled(
                            rect,
                            egui::Rounding::same(3.0),
                            crate::theme::current().tab_active_bg,
                        );
                    }
                    let cy = rect.center().y;
                    match e.exit {
                        Some(0) => crate::app::icons::paint(
                            p,
                            crate::app::icons::Icon::Check,
                            egui::pos2(rect.min.x + 9.0, cy),
                            11.0,
                            crate::app::EXIT_OK,
                        ),
                        Some(_) => crate::app::icons::paint(
                            p,
                            crate::app::icons::Icon::Cross,
                            egui::pos2(rect.min.x + 9.0, cy),
                            11.0,
                            crate::app::EXIT_ERR,
                        ),
                        None => {
                            p.circle_filled(
                                egui::pos2(rect.min.x + 9.0, cy),
                                1.8,
                                egui::Color32::from_gray(90),
                            );
                        }
                    }
                    let cmd_line = e.cmd.lines().next().unwrap_or("").to_string();
                    let g = ui.ctx().fonts(|f| {
                        f.layout_no_wrap(cmd_line, self.font_id.clone(), crate::term::default_fg())
                    });
                    p.galley(
                        egui::pos2(rect.min.x + 22.0, cy - g.size().y / 2.0),
                        g,
                        egui::Color32::WHITE,
                    );
                    let mut meta = Vec::new();
                    if let Some(d) = &e.cwd {
                        meta.push(d.rsplit('/').next().unwrap_or(d).to_string());
                    }
                    if let Some(ts) = e.ts {
                        meta.push(crate::history::ago(ts, now));
                    }
                    if !meta.is_empty() {
                        let gm = ui.ctx().fonts(|f| {
                            f.layout_no_wrap(
                                meta.join(" · "),
                                egui::FontId::proportional(10.5),
                                egui::Color32::from_gray(120),
                            )
                        });
                        let pos =
                            egui::pos2(rect.max.x - gm.size().x - 6.0, cy - gm.size().y / 2.0);
                        p.galley(pos, gm, egui::Color32::WHITE);
                    }
                }
            });
    }

    /// Dibuja el editor en la línea del prompt (tras la marca B), con la
    /// sugerencia en gris al final si hay.
    pub(in crate::app) fn render_editor(
        &self,
        ui: &mut egui::Ui,
        text: &mut String,
        ghost: Option<&str>,
        focus: bool,
    ) -> egui::Response {
        let font = self.font_id.clone();
        let out = egui::TextEdit::multiline(text)
            .id(editor_id())
            .font(font)
            .frame(false)
            .margin(egui::Margin::ZERO)
            .desired_rows(1)
            .desired_width(f32::INFINITY)
            .lock_focus(true)
            .text_color(crate::term::default_fg())
            .show(ui);
        if focus
            && !self.settings.open
            && self.find.is_none()
            && self.palette.is_none()
            && !self.panel_focused(ui.ctx())
        {
            out.response.request_focus();
        }
        if let (Some(g), Some(row)) = (ghost, out.galley.rows.last()) {
            if !g.is_empty() {
                let pos = out.galley_pos + egui::vec2(row.rect.max.x, row.rect.min.y);
                let gg = ui.ctx().fonts(|f| {
                    f.layout_no_wrap(
                        g.to_string(),
                        self.font_id.clone(),
                        egui::Color32::from_gray(95),
                    )
                });
                ui.painter().galley(pos, gg, egui::Color32::WHITE);
            }
        }
        out.response
    }
}
