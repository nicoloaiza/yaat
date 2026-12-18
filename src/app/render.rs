//! Render: bloques (con virtualización: los bloques fuera de la vista no
//! se maquetan), pantalla alternativa, barra de estado y redimensionado.

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Rounding, Sense, Shape};

use super::icons::{self, Icon};
use super::selection::{sel_normalized, HitLine};
use super::{
    block_text, paint_diamond, BlockAction, YaatApp, DOT, EXIT_ERR, EXIT_OK, H_CHROME, PILL_BG,
    STATUS_H, TABS_H,
};
use crate::blocks::Block;
use crate::term::{runs, Screen, DEFAULT_FG};

/// Cabecera de los bloques que corrió el agente.
const AGENT_BG: Color32 = Color32::from_rgb(34, 30, 22);

impl YaatApp {
    pub(super) fn handle_resize(&mut self, ctx: &egui::Context) {
        let (cell_w, line_h) = ctx.fonts(|f| {
            let g = f.layout_no_wrap("MM".to_owned(), self.font_id.clone(), Color32::WHITE);
            let w = g.size().x / 2.0;
            (w, f.row_height(&self.font_id))
        });
        self.cell_w = cell_w;
        self.line_h = line_h;

        let screen = ctx.screen_rect();
        // descontar márgenes y barra de scroll: antes se calculaban columnas
        // de más y las líneas largas se cortaban mal
        let cols = (((screen.width() - H_CHROME) / self.cell_w).floor() as usize).max(20);
        let rows =
            (((screen.height() - TABS_H - STATUS_H - 12.0) / self.line_h).floor() as usize).max(5);
        if cols != self.cols || rows != self.rows {
            self.cols = cols;
            self.rows = rows;
            self.sync_active_size();
        }
    }

    pub(super) fn render_status(&self, ui: &mut egui::Ui) {
        // Pill flotante: no toca los bordes de la ventana -> las curvas de
        // macOS nunca quedan "tapadas a medias" por un rectángulo.
        let pill = ui.max_rect();
        ui.painter().rect_filled(pill, Rounding::same(8.0), PILL_BG);

        // Reservar la altura del panel (no pintamos widgets, solo painter).
        let avail_w = ui.available_width();
        let _ = ui.allocate_exact_size(egui::vec2(avail_w, 20.0), Sense::hover());

        let session = &self.sessions[self.active];
        let cwd = std::path::Path::new(&session.term.cwd)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "yaat".into());

        let (exit_txt, exit_color) = session
            .term
            .blocks
            .iter()
            .rev()
            .find_map(|b| {
                b.exit.map(|e| {
                    let dur = b
                        .duration
                        .map(|d| format!(" · {:.1}s", d))
                        .unwrap_or_default();
                    if e == 0 {
                        (format!("exit 0{dur}"), EXIT_OK)
                    } else {
                        (format!("exit {e}{dur}"), EXIT_ERR)
                    }
                })
            })
            .unwrap_or_else(|| ("…".to_string(), Color32::from_gray(120)));

        // Textos medidos y posicionados a mano: no pueden solaparse.
        let fid_main = FontId::proportional(12.0);
        let fid_small = FontId::proportional(11.0);
        let fid_hint = FontId::proportional(10.0);

        let g_cwd = ui
            .ctx()
            .fonts(|f| f.layout_no_wrap(format!(" {cwd} "), fid_main, DEFAULT_FG));
        let g_exit = ui
            .ctx()
            .fonts(|f| f.layout_no_wrap(format!(" {exit_txt} "), fid_small.clone(), exit_color));
        let g_dims = ui.ctx().fonts(|f| {
            f.layout_no_wrap(
                format!(" {}×{} ", self.cols, self.rows),
                fid_small,
                Color32::from_gray(130),
            )
        });
        // consumo de la sesión (tokens y coste estimado, en vivo)
        let (tin, tout, reqs, usd) = crate::provider::usage_snapshot();
        let fmt_tok = |t: u64| {
            if t >= 1_000_000 {
                format!("{:.1}M", t as f64 / 1e6)
            } else if t >= 1_000 {
                format!("{:.1}k", t as f64 / 1e3)
            } else {
                format!("{t}")
            }
        };
        let fmt_usd = |usd: f64| {
            if usd >= 1.0 {
                format!("~${usd:.2}")
            } else if usd >= 0.01 {
                format!("~${usd:.3}")
            } else if usd > 0.0 {
                format!("~${usd:.4}")
            } else {
                "~$0".to_string()
            }
        };
        let g_usage = ui.ctx().fonts(|f| {
            f.layout_no_wrap(
                format!(
                    " {}+{} tok · {} req · {} ",
                    fmt_tok(tin),
                    fmt_tok(tout),
                    reqs,
                    fmt_usd(usd)
                ),
                FontId::proportional(11.0),
                Color32::from_gray(110),
            )
        });
        let g_hint = ui.ctx().fonts(|f| {
            f.layout_no_wrap(
                format!(
                    " {m}K IA · {m}T pestaña · {m}, config ",
                    m = crate::platform::MOD_LABEL
                ),
                fid_hint,
                Color32::from_gray(110),
            )
        });

        // aviso temporal (p. ej. no se pudo abrir una pestaña): 6 s
        let now = ui.input(|i| i.time);
        let toast = self
            .toast
            .as_ref()
            .filter(|(_, t)| now - t < 6.0)
            .map(|(m, _)| m.clone());
        let g_toast = toast.map(|m| {
            ui.ctx()
                .fonts(|f| f.layout_no_wrap(format!(" {m} "), FontId::proportional(11.0), EXIT_ERR))
        });

        // proveedor/modelo activo: clic abre la configuración
        let cfg = crate::config::get();
        let model = cfg.active_model();
        let model = if model.is_empty() { "auto" } else { model };
        let g_model = ui.ctx().fonts(|f| {
            f.layout_no_wrap(
                format!("{} · {}", cfg.provider.id(), model),
                FontId::proportional(11.0),
                Color32::from_gray(150),
            )
        });

        let painter = ui.painter();
        let pad = 10.0;
        let gap = 10.0;
        let cy = pill.center().y;
        let mut x = pill.min.x + pad;
        if session.ai_mode {
            paint_diamond(ui, Pos2::new(x + 4.0, cy), 4.0, DOT);
            x += 16.0;
        }
        for g in [&g_cwd, &g_exit, &g_dims, &g_usage] {
            painter.add(Shape::galley(
                Pos2::new(x, cy - g.size().y / 2.0),
                g.clone(),
                Color32::WHITE,
            ));
            x += g.size().x + gap;
        }
        {
            // rombo + texto, con margen interno para el fondo al pasar el puntero
            let lead = 18.0;
            let r = Rect::from_min_size(
                Pos2::new(x, cy - g_model.size().y / 2.0 - 2.0),
                g_model.size() + egui::vec2(lead + 6.0, 4.0),
            );
            let resp = ui
                .interact(r, ui.id().with("status_model"), Sense::click())
                .on_hover_text("Proveedor y modelo activos · clic para cambiarlos");
            if resp.hovered() {
                painter.rect_filled(r, Rounding::same(5.0), Color32::from_rgb(36, 40, 50));
            }
            icons::paint(painter, Icon::Diamond, Pos2::new(x + 9.0, cy), 9.0, DOT);
            painter.add(Shape::galley(
                Pos2::new(x + lead, cy - g_model.size().y / 2.0),
                g_model.clone(),
                Color32::WHITE,
            ));
            if resp.clicked() {
                self.block_actions
                    .borrow_mut()
                    .push(BlockAction::OpenSettings);
            }
            x += g_model.size().x + lead + 6.0 + gap;
        }
        // Aviso (si hay) en lugar del hint.
        if let Some(g) = g_toast {
            painter.add(Shape::galley(
                Pos2::new(x, cy - g.size().y / 2.0),
                g,
                Color32::WHITE,
            ));
            return;
        }
        // Hint a la derecha SOLO si hay espacio libre entre ambas zonas.
        let hint_x = pill.max.x - pad - g_hint.size().x;
        if hint_x > x + 8.0 {
            painter.add(Shape::galley(
                Pos2::new(hint_x, cy - g_hint.size().y / 2.0),
                g_hint.clone(),
                Color32::WHITE,
            ));
        }
    }

    pub(super) fn render_blocks(&mut self, ui: &mut egui::Ui) {
        let mut measured: Vec<(u64, usize, f32)> = Vec::new();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .drag_to_scroll(false)
            .stick_to_bottom(true)
            .show_viewport(ui, |ui, viewport| {
                self.hit_lines.borrow_mut().clear();
                *self.hit_counter.borrow_mut() = 0;
                *self.group_counter.borrow_mut() = 0;
                {
                    let session = &self.sessions[self.active];
                    let n = session.term.blocks.len();
                    let cursor_color = if session.ai_mode {
                        DOT
                    } else {
                        Color32::from_white_alpha(120)
                    };
                    let origin = ui.min_rect().top();
                    // margen: maquetar algo por encima/debajo de lo visible
                    let view = viewport.expand2(egui::vec2(0.0, 400.0));
                    for (i, block) in session.term.blocks.iter().enumerate() {
                        // el bloque "preamble" (antes del primer prompt)
                        // puede quedar vacío: nada de cabecera fantasma
                        if block.prompt.is_empty()
                            && block.output.is_empty()
                            && block.exit.is_none()
                        {
                            continue;
                        }
                        let is_open = i + 1 == n;
                        let is_target = self.focused_block == Some(block.id);
                        // clave de la cache: líneas + si está plegado
                        let lines = block.prompt.lines.len() + block.output.lines.len();
                        let lines = if block.collapsed {
                            usize::MAX - lines
                        } else {
                            lines
                        };
                        let top = ui.cursor().top() - origin;
                        // fuera de la vista y con alto conocido: solo espacio
                        if !is_open {
                            if let Some(&(l, h)) = session.heights.get(&block.id) {
                                let visible = top + h >= view.top() && top <= view.bottom();
                                if l == lines && !visible {
                                    let (_, rect) =
                                        ui.allocate_space(egui::vec2(ui.available_width(), h));
                                    if is_target && self.scroll_to_focused {
                                        ui.scroll_to_rect(rect, Some(egui::Align::Center));
                                    }
                                    self.skip_counters(block);
                                    continue;
                                }
                            }
                        }
                        let show_cursor =
                            is_open && session.term.open_prompt() && session.term.cursor_visible;
                        let before = ui.cursor().top();
                        let running = is_open
                            && block.exit.is_none()
                            && session.term.phase == crate::blocks::Phase::Output;
                        self.render_block(ui, block, show_cursor, cursor_color, running, is_target);
                        let h = ui.cursor().top() - before;
                        measured.push((block.id, lines, h));
                        if is_target && self.scroll_to_focused {
                            let rect = egui::Rect::from_min_size(
                                egui::pos2(ui.min_rect().left(), before),
                                egui::vec2(ui.available_width(), h),
                            );
                            ui.scroll_to_rect(rect, Some(egui::Align::Center));
                        }
                    }
                }
                // zonas interactivas (necesitan &mut self)
                self.render_ai_ui(ui);
                self.render_agent_ui(ui);
            });
        self.scroll_to_focused = false;
        let s = &mut self.sessions[self.active];
        for (id, lines, h) in measured {
            s.heights.insert(id, (lines, h));
        }
        // olvidar alturas de bloques que ya no existen
        if s.heights.len() > s.term.blocks.len() * 2 + 16 {
            let alive: std::collections::HashSet<u64> =
                s.term.blocks.iter().map(|b| b.id).collect();
            s.heights.retain(|id, _| alive.contains(id));
        }
    }

    /// Un bloque saltado consume los mismos índices de línea y de grupo que
    /// si se hubiera dibujado: la selección no "salta" al hacer scroll.
    fn skip_counters(&self, block: &Block) {
        *self.hit_counter.borrow_mut() += block.prompt.lines.len() as u64;
        *self.group_counter.borrow_mut() += 1;
        if !block.output.is_empty() && !block.collapsed {
            *self.hit_counter.borrow_mut() += block.output.lines.len() as u64;
            *self.group_counter.borrow_mut() += 1;
        }
    }

    /// Pantalla alternativa (vim, htop, less…): la grid a pantalla completa.
    pub(super) fn render_alt_screen(&mut self, ui: &mut egui::Ui) {
        self.hit_lines.borrow_mut().clear();
        *self.hit_counter.borrow_mut() = 0;
        *self.group_counter.borrow_mut() = 0;
        let session = &self.sessions[self.active];
        let Some(alt) = session.term.alt.as_ref() else {
            return;
        };
        let show_cursor = session.term.cursor_visible;
        let group = self.next_group_id();
        self.render_screen(
            ui,
            alt,
            show_cursor,
            Color32::from_white_alpha(140),
            group,
            None,
        );
    }

    fn render_block(
        &self,
        ui: &mut egui::Ui,
        block: &Block,
        show_cursor: bool,
        cursor_color: Color32,
        running: bool,
        focused: bool,
    ) {
        let header_bg = if block.agent { AGENT_BG } else { PILL_BG };
        let stroke = if focused {
            egui::Stroke::new(1.0_f32, DOT)
        } else {
            egui::Stroke::NONE
        };
        // ---- header: prompt + eco del comando ----
        egui::Frame::default()
            .fill(header_bg)
            .stroke(stroke)
            .inner_margin(egui::Margin::symmetric(6.0, 4.0))
            .rounding(Rounding::same(5.0))
            .show(ui, |ui| {
                let group = self.next_group_id();
                self.render_screen(
                    ui,
                    &block.prompt,
                    show_cursor,
                    cursor_color,
                    group,
                    Some(block.input_start),
                );
            });

        // ---- cuerpo: salida ----
        if !block.output.is_empty() && !block.collapsed {
            egui::Frame::default()
                .inner_margin(egui::Margin::symmetric(6.0, 2.0))
                .show(ui, |ui| {
                    let group = self.next_group_id();
                    self.render_screen(ui, &block.output, false, cursor_color, group, None);
                });
        }

        // ---- en curso: tiempo transcurrido ----
        if running {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                icons::icon(ui, Icon::Diamond, 11.0, DOT);
                ui.label(
                    egui::RichText::new(format!(
                        "corriendo · {:.1}s · {}C interrumpe",
                        block.started.elapsed().as_secs_f64(),
                        crate::platform::MOD_LABEL
                    ))
                    .monospace()
                    .size(11.0)
                    .color(DOT),
                );
            });
        }

        // ---- pie: exit + duración ----
        if let Some(exit) = block.exit {
            ui.horizontal(|ui| {
                // plegar / desplegar la salida
                if !block.output.is_empty() {
                    let arrow = if block.collapsed {
                        Icon::ChevronRight
                    } else {
                        Icon::ChevronDown
                    };
                    let r = icons::icon_button(ui, arrow, DEFAULT_FG).on_hover_text(
                        if block.collapsed {
                            "mostrar la salida"
                        } else {
                            "plegar la salida"
                        },
                    );
                    if r.clicked() {
                        self.block_actions
                            .borrow_mut()
                            .push(BlockAction::ToggleCollapse(block.id));
                    }
                }
                let (color, mark, label) = if exit == 0 {
                    (EXIT_OK, Icon::Check, format!("0 · {}", block.cwd))
                } else {
                    (EXIT_ERR, Icon::Cross, format!("{} · {}", exit, block.cwd))
                };
                if block.agent {
                    ui.label(
                        egui::RichText::new("agente ·")
                            .monospace()
                            .size(11.0)
                            .color(DOT),
                    );
                }
                ui.spacing_mut().item_spacing.x = 4.0;
                icons::icon(ui, mark, 12.0, color);
                ui.label(
                    egui::RichText::new(label)
                        .monospace()
                        .size(11.0)
                        .color(color)
                        .weak(),
                );
                if let Some(d) = block.duration {
                    ui.label(
                        egui::RichText::new(format!("{:.1}s", d))
                            .monospace()
                            .size(11.0)
                            .weak(),
                    );
                }
                ui.add_space(8.0);
                if ui.small_button("copiar cmd").clicked() {
                    ui.ctx()
                        .output_mut(|o| o.copied_text = block.command_text());
                }
                if !block.output.is_empty() && ui.small_button("copiar salida").clicked() {
                    ui.ctx()
                        .output_mut(|o| o.copied_text = block_text(&block.output));
                }
                let cmd = block.command_text();
                if !cmd.is_empty() && ui.small_button("reejecutar").clicked() {
                    self.block_actions
                        .borrow_mut()
                        .push(BlockAction::Rerun(cmd.clone()));
                }
                if exit != 0 && !cmd.is_empty() {
                    let fix = ui
                        .small_button(egui::RichText::new("     arreglar con IA").color(DOT))
                        .on_hover_text("La IA propone el comando corregido (tú confirmas)");
                    icons::paint_leading(ui, fix.rect, Icon::Diamond, 10.0, DOT);
                    if fix.clicked() {
                        let out = block_text(&block.output);
                        let mut tail: Vec<&str> = out.lines().rev().take(25).collect();
                        tail.reverse();
                        self.block_actions.borrow_mut().push(BlockAction::Fix(
                            cmd,
                            exit,
                            tail.join("\n"),
                        ));
                    }
                }
                if block.collapsed {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} líneas plegadas",
                            block.output.lines.len()
                        ))
                        .size(11.0)
                        .weak(),
                    );
                }
            });
        }
        ui.add_space(8.0);
    }

    fn next_group_id(&self) -> u64 {
        let mut c = self.group_counter.borrow_mut();
        let id = *c;
        *c += 1;
        id
    }

    fn render_screen(
        &self,
        ui: &mut egui::Ui,
        screen: &Screen,
        show_cursor: bool,
        cursor_color: Color32,
        group: u64,
        // Some(marca B) para la pantalla del prompt; None para salidas
        prompt: Option<Option<(usize, usize)>>,
    ) {
        let input_start = prompt.flatten();
        let prompt = prompt.is_some();
        let avail_w = ui.available_width();
        for (y, line) in screen.lines.iter().enumerate() {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(avail_w, self.line_h), Sense::hover());
            let painter = ui.painter();

            for run in runs(line) {
                let n_chars = run.text.chars().count() as f32;
                let x = rect.min.x + run.start as f32 * self.cell_w;
                if let Some(bg) = run.bg {
                    let bg_rect = Rect::from_min_size(
                        Pos2::new(x, rect.min.y),
                        egui::vec2(n_chars * self.cell_w, self.line_h),
                    );
                    painter.rect_filled(bg_rect, 0.0, bg);
                }
                let galley = ui
                    .ctx()
                    .fonts(|f| f.layout_no_wrap(run.text.clone(), self.font_id.clone(), run.fg));
                let w = galley.size().x;
                painter.add(Shape::galley(
                    Pos2::new(x, rect.min.y),
                    galley,
                    Color32::WHITE,
                ));
                if run.underline {
                    let y = rect.max.y - 2.0;
                    painter.line_segment(
                        [Pos2::new(x, y), Pos2::new(x + w, y)],
                        egui::Stroke::new(1.0_f32, run.fg),
                    );
                }
            }

            if show_cursor && y == screen.cy {
                let cx = (screen.cx as f32 * self.cell_w).min(avail_w - self.cell_w);
                let cur = Rect::from_min_size(
                    Pos2::new(rect.min.x + cx, rect.min.y + 2.0),
                    egui::vec2(self.cell_w, self.line_h - 4.0),
                );
                painter.rect_filled(cur, 1.5, cursor_color);
            }

            // hit-test + contenido plano para selección/copia
            let idx = {
                let mut c = self.hit_counter.borrow_mut();
                let idx = *c;
                *c += 1;
                idx
            };
            let text: String = line.iter().map(|cl| cl.ch).collect();
            let len = text.chars().count();
            let trimmed = text.trim_end().to_string();
            self.hit_lines.borrow_mut().push(HitLine {
                idx,
                rect,
                text: trimmed,
                len,
                group,
                prompt,
                input_col: input_start.filter(|(iy, _)| *iy == y).map(|(_, ix)| ix),
            });

            // tinta de selección: celda a celda (encima del texto)
            if let Some(sel) = self.sel {
                let (s, e) = sel_normalized(&sel);
                if idx >= s.line && idx <= e.line {
                    let line_len = line.len();
                    let (cs, ce) = if s.line == e.line {
                        (s.col, e.col)
                    } else if idx == s.line {
                        (s.col, line_len)
                    } else if idx == e.line {
                        (0, e.col)
                    } else {
                        (0, line_len)
                    };
                    let cs = cs.min(line_len);
                    let ce = ce.min(line_len).max(cs);
                    if ce > cs {
                        let x = rect.min.x + cs as f32 * self.cell_w;
                        let w = (ce - cs) as f32 * self.cell_w;
                        painter.rect_filled(
                            Rect::from_min_size(
                                Pos2::new(x, rect.min.y),
                                egui::vec2(w, self.line_h),
                            ),
                            1.0,
                            Color32::from_rgba_unmultiplied(96, 148, 255, 80),
                        );
                    }
                }
            }
        }
    }
}
