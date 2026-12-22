//! Render: bloques (con virtualización: los bloques fuera de la vista no
//! se maquetan), pantalla alternativa, barra de estado y redimensionado.

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Rounding, Sense, Shape};

use super::icons::{self, Icon};
use super::selection::{sel_normalized, HitLine};
use super::{
    block_text, paint_diamond, pill_bg, BlockAction, SplitDir, YaatApp, DOT, EXIT_ERR, EXIT_OK,
    H_CHROME, STATUS_H, TABS_H,
};
use crate::blocks::Block;
use crate::term::{default_fg, runs, Screen};

/// Cómo dibujar un bloque en este frame.
#[derive(Clone, Copy)]
struct BlockView {
    show_cursor: bool,
    cursor_color: Color32,
    running: bool,
    focused: bool,
}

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
        // alto real del panel central (medido el frame anterior); si aún no
        // se midió, una estimación
        let avail_h = if self.central_h > 0.0 {
            self.central_h
        } else {
            screen.height() - TABS_H - STATUS_H - 12.0
        };
        let rows = ((avail_h / self.line_h).floor() as usize).max(5);
        // tamaño de referencia para sesiones nuevas; cada panel se ajusta
        // al suyo al dibujarse (size_session)
        self.cols = cols;
        self.rows = rows;
    }

    pub(super) fn render_status(&self, ui: &mut egui::Ui) {
        // Pill flotante: no toca los bordes de la ventana -> las curvas de
        // macOS nunca quedan "tapadas a medias" por un rectángulo.
        let pill = ui.max_rect();
        ui.painter()
            .rect_filled(pill, Rounding::same(8.0), pill_bg());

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
            .fonts(|f| f.layout_no_wrap(format!(" {cwd} "), fid_main, default_fg()));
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
        // peticiones a un modelo sin precio conocido: el coste no las cuenta
        let unpriced = crate::provider::UNPRICED.load(std::sync::atomic::Ordering::Relaxed) > 0;
        let fmt_usd = |usd: f64| {
            if unpriced
                && reqs > 0
                && crate::config::get().provider != crate::config::ProviderKind::Ollama
            {
                format!("{} + sin precio", fmt_usd(usd))
            } else {
                fmt_usd(usd)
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
        let hint = {
            let km = &self.keymap.1;
            let parts: Vec<String> = [
                ("palette", "comandos"),
                ("ai_mode", "IA"),
                ("settings", "config"),
            ]
            .iter()
            .filter_map(|(id, what)| {
                let l = km.label(id);
                (!l.is_empty()).then(|| format!("{l} {what}"))
            })
            .collect();
            format!(" {} ", parts.join(" · "))
        };
        let g_hint = ui
            .ctx()
            .fonts(|f| f.layout_no_wrap(hint, fid_hint, Color32::from_gray(110)));

        // aviso temporal (p. ej. no se pudo abrir una pestaña): 6 s
        let now = ui.input(|i| i.time);
        let toast = self
            .toast
            .as_ref()
            .filter(|(_, t)| now - t < 6.0)
            .map(|(m, _)| m.clone());
        let g_toast = match self.voice_status() {
            Some(v) => Some(
                ui.ctx()
                    .fonts(|f| f.layout_no_wrap(format!(" {v} "), FontId::proportional(11.0), DOT)),
            ),
            None => match toast {
                Some(m) => Some(ui.ctx().fonts(|f| {
                    f.layout_no_wrap(format!(" {m} "), FontId::proportional(11.0), EXIT_ERR)
                })),
                // compartiendo: aviso permanente (los toasts van primero)
                None => self
                    .agents_status()
                    .or_else(|| self.share_status())
                    .map(|s| {
                        ui.ctx().fonts(|f| {
                            f.layout_no_wrap(format!(" {s} "), FontId::proportional(11.0), DOT)
                        })
                    }),
            },
        };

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
                painter.rect_filled(
                    r,
                    Rounding::same(5.0),
                    crate::theme::current().tab_active_bg,
                );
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
        {
            // modo automático del agente: clic lo activa/desactiva
            let on = cfg.agent_auto;
            let g_auto = ui.ctx().fonts(|f| {
                f.layout_no_wrap(
                    "auto".to_string(),
                    FontId::proportional(11.0),
                    if on { DOT } else { Color32::from_gray(130) },
                )
            });
            // texto + interruptor dibujado (los ○ ● no salen en la fuente)
            let sw = egui::vec2(20.0, 11.0);
            let r = Rect::from_min_size(
                Pos2::new(x, cy - g_auto.size().y / 2.0 - 2.0),
                egui::vec2(g_auto.size().x + sw.x + 18.0, g_auto.size().y + 4.0),
            );
            let resp = ui
                .interact(r, ui.id().with("status_auto"), Sense::click())
                .on_hover_text(if on {
                    "Modo automático: el agente solo pregunta antes de borrar · clic para desactivar"
                } else {
                    "Modo manual: el agente pide aprobación para editar y ejecutar · clic para activar"
                });
            if resp.hovered() {
                painter.rect_filled(
                    r,
                    Rounding::same(5.0),
                    crate::theme::current().tab_active_bg,
                );
            }
            painter.add(Shape::galley(
                Pos2::new(x + 6.0, cy - g_auto.size().y / 2.0),
                g_auto.clone(),
                Color32::WHITE,
            ));
            let track = Rect::from_min_size(
                Pos2::new(x + 6.0 + g_auto.size().x + 6.0, cy - sw.y / 2.0),
                sw,
            );
            let rad = sw.y / 2.0;
            let off = Color32::from_gray(110);
            if on {
                painter.rect_filled(track, Rounding::same(rad), DOT);
            } else {
                painter.rect_stroke(track, Rounding::same(rad), egui::Stroke::new(1.0_f32, off));
            }
            let kx = if on {
                track.max.x - rad
            } else {
                track.min.x + rad
            };
            painter.circle_filled(
                Pos2::new(kx, cy),
                rad - 2.0,
                if on { Color32::WHITE } else { off },
            );
            if resp.clicked() {
                self.block_actions
                    .borrow_mut()
                    .push(BlockAction::ToggleAutoMode);
            }
            x += r.width() + gap;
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

    /// Los paneles de la pestaña visible: uno, o varios lado a lado / uno
    /// encima del otro. Cada uno se dimensiona y dibuja por separado.
    pub(super) fn render_panes(&mut self, ui: &mut egui::Ui) {
        let (panes, dir) = {
            let t = &self.tabs[self.active_tab];
            (t.panes.clone(), t.dir)
        };
        let full = ui.available_rect_before_wrap();
        let n = panes.len();
        let gap = 6.0;
        let mut clicked: Option<usize> = None;
        for (k, &idx) in panes.iter().enumerate() {
            let rect = if n == 1 {
                full
            } else if dir == SplitDir::Right {
                let w = (full.width() - gap * (n - 1) as f32) / n as f32;
                egui::Rect::from_min_size(
                    egui::pos2(full.min.x + k as f32 * (w + gap), full.min.y),
                    egui::vec2(w, full.height()),
                )
            } else {
                let h = (full.height() - gap * (n - 1) as f32) / n as f32;
                egui::Rect::from_min_size(
                    egui::pos2(full.min.x, full.min.y + k as f32 * (h + gap)),
                    egui::vec2(full.width(), h),
                )
            };
            self.size_session(idx, rect);
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.set_clip_rect(rect);
                if self.sessions[idx].term.in_full_screen() {
                    self.render_alt_screen(ui, idx);
                } else {
                    self.render_blocks(ui, idx);
                }
            });
            if n > 1 {
                // borde del panel enfocado
                let focused = idx == self.active;
                let stroke = if focused {
                    egui::Stroke::new(1.0_f32, DOT.gamma_multiply(0.7))
                } else {
                    egui::Stroke::new(1.0_f32, crate::theme::current().pill_bg)
                };
                ui.painter()
                    .rect_stroke(rect.expand(2.0), Rounding::same(6.0), stroke);
            }
            let pressed = ui.input(|i| {
                i.pointer.primary_pressed()
                    && i.pointer.interact_pos().is_some_and(|p| rect.contains(p))
            });
            if pressed && idx != self.active {
                clicked = Some(idx);
            }
        }
        ui.allocate_rect(full, Sense::hover());
        if let Some(idx) = clicked {
            self.focus_session(idx);
        }
    }

    /// Columnas y filas del PTY de una sesión según el rectángulo de su panel.
    fn size_session(&mut self, idx: usize, rect: egui::Rect) {
        // marco del bloque (6+6) y barra de scroll
        let cols = (((rect.width() - 24.0) / self.cell_w).floor() as usize).max(20);
        let rows = ((rect.height() / self.line_h).floor() as usize).max(5);
        let s = &mut self.sessions[idx];
        if s.term.cols != cols || s.term.rows != rows {
            s.term.set_size(cols, rows);
            s.pty.resize(cols as u16, rows as u16);
        }
    }

    pub(super) fn render_blocks(&mut self, ui: &mut egui::Ui, idx: usize) {
        let is_focus = idx == self.active;
        let mut measured: Vec<(u64, usize, f32)> = Vec::new();
        let input_bottom = crate::config::get().input_bottom;
        let prev_content_h = self.sessions[idx].content_h;
        let mut content_h = 0.0;
        // el texto del editor sale de la sesión mientras se dibuja (el resto
        // de la sesión se presta inmutable) y vuelve al final
        let editor_on = is_focus && super::editor::editor_active(&self.sessions[idx]);
        let mut editor_state = if editor_on {
            Some(std::mem::take(&mut self.sessions[idx].editor))
        } else {
            None
        };
        let editor_before = editor_state.as_ref().map(|e| e.text.clone());
        let uid = self.sessions[idx].uid;
        // al cambiar el ancho, la salida ya terminada se recompone poco a poco
        if self.sessions[idx].term.reflow_finished(24) {
            ui.ctx().request_repaint();
        }
        egui::ScrollArea::vertical()
            .id_salt(("bloques", uid))
            .auto_shrink([false, false])
            .drag_to_scroll(false)
            .stick_to_bottom(true)
            .show_viewport(ui, |ui, viewport| {
                let content_top: f32;
                {
                    let session = &self.sessions[idx];
                    let n = session.term.blocks.len();
                    let cursor_color = if session.ai_mode {
                        DOT
                    } else {
                        default_fg().gamma_multiply(0.55)
                    };
                    let origin = ui.min_rect().top();
                    // "input abajo": con poca salida, los bloques se apilan
                    // desde abajo y el prompt queda pegado al borde inferior
                    if input_bottom && prev_content_h > 0.0 && prev_content_h < viewport.height() {
                        ui.add_space(viewport.height() - prev_content_h - 4.0);
                    }
                    content_top = ui.cursor().top();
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
                        let is_target = is_focus && self.focused_block == Some(block.id);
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
                        let editor = if is_open { editor_state.as_mut() } else { None };
                        let show_cursor = show_cursor && editor.is_none();
                        self.render_block(
                            ui,
                            block,
                            BlockView {
                                show_cursor,
                                cursor_color,
                                running,
                                focused: is_target,
                            },
                            editor,
                        );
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
                // zonas interactivas (necesitan &mut self) del panel enfocado
                if is_focus {
                    self.render_ai_ui(ui);
                    self.render_agent_ui(ui);
                }
                content_h = ui.cursor().top() - content_top;
            });
        if is_focus {
            self.scroll_to_focused = false;
        }
        let s = &mut self.sessions[idx];
        s.content_h = content_h;
        let mut refresh_menu = false;
        if let Some(mut ed) = editor_state {
            // editar a mano una entrada del historial deja de "navegar"
            if editor_before.as_ref() != Some(&ed.text) {
                ed.edited();
                refresh_menu = true;
            }
            s.editor = ed;
        }
        for (id, lines, h) in measured {
            s.heights.insert(id, (lines, h));
        }
        // olvidar alturas de bloques que ya no existen
        if s.heights.len() > s.term.blocks.len() * 2 + 16 {
            let alive: std::collections::HashSet<u64> =
                s.term.blocks.iter().map(|b| b.id).collect();
            s.heights.retain(|id, _| alive.contains(id));
        }
        if refresh_menu {
            self.editor_refresh_menu();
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

    /// Pantalla completa (vim, htop, less…): lo que dibuja el emulador
    /// completo, con rueda y clics del ratón para el programa.
    pub(super) fn render_alt_screen(&mut self, ui: &mut egui::Ui, idx: usize) {
        let (snap, show_cursor, mouse, app_cursor) = {
            let term = &self.sessions[idx].term;
            let Some(full) = term.full.as_ref() else {
                return;
            };
            (
                full.snapshot(),
                full.cursor_visible(),
                full.mouse(),
                full.app_cursor(),
            )
        };
        let top_left = ui.cursor().min;
        let group = self.next_group_id();
        // sin espacio entre filas: el programa cuenta con exactamente
        // `rows` filas de `line_h` (si no, se cortan las últimas)
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            self.render_screen(
                ui,
                &snap,
                show_cursor,
                default_fg().gamma_multiply(0.6),
                group,
                None,
            );
        });

        // ratón -> programa
        let area = egui::Rect::from_min_size(
            top_left,
            egui::vec2(
                snap.cols as f32 * self.cell_w,
                snap.lines.len() as f32 * self.line_h,
            ),
        );
        let (pos, scroll, pressed, released) = ui.input(|i| {
            (
                i.pointer.hover_pos(),
                i.raw_scroll_delta.y,
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
            )
        });
        let Some(pos) = pos.filter(|p| area.contains(*p)) else {
            return;
        };
        let col = ((pos.x - area.min.x) / self.cell_w) as usize;
        let row = ((pos.y - area.min.y) / self.line_h) as usize;
        let mut out = Vec::new();
        // un "paso" de rueda cada ~ 2 líneas de desplazamiento
        if scroll.abs() >= self.line_h * 0.5 {
            let steps = ((scroll.abs() / (self.line_h * 2.0)).ceil() as usize).clamp(1, 5);
            for _ in 0..steps {
                out.extend(crate::fullscreen::wheel_bytes(
                    scroll > 0.0,
                    col,
                    row,
                    mouse,
                    app_cursor,
                ));
            }
        }
        if let Some(sgr) = mouse {
            if pressed {
                out.extend(crate::fullscreen::click_bytes(true, col, row, sgr));
            }
            if released {
                out.extend(crate::fullscreen::click_bytes(false, col, row, sgr));
            }
        }
        if !out.is_empty() {
            self.sessions[idx].pty.write(&out);
        }
    }

    fn render_block(
        &self,
        ui: &mut egui::Ui,
        block: &Block,
        v: BlockView,
        editor: Option<&mut super::editor::InputEditor>,
    ) {
        let BlockView {
            show_cursor,
            cursor_color,
            running,
            focused,
        } = v;
        let compact = crate::config::get().compact;
        let header_bg = if block.agent { AGENT_BG } else { pill_bg() };
        let stroke = if focused {
            egui::Stroke::new(1.0_f32, DOT)
        } else {
            egui::Stroke::NONE
        };
        // ---- header: prompt + eco del comando ----
        egui::Frame::default()
            .fill(header_bg)
            .stroke(stroke)
            .inner_margin(egui::Margin::symmetric(
                6.0,
                if compact { 1.0 } else { 4.0 },
            ))
            .rounding(Rounding::same(5.0))
            .show(ui, |ui| {
                let group = self.next_group_id();
                match (editor, block.input_start) {
                    (Some(ed), Some(start)) => {
                        self.render_prompt_with_editor(ui, block, start, ed, group);
                    }
                    _ => {
                        self.render_target.set(Some((block.id, 0)));
                        self.render_screen(
                            ui,
                            &block.prompt,
                            show_cursor,
                            cursor_color,
                            group,
                            Some(block.input_start),
                        );
                        self.render_target.set(None);
                    }
                }
            });

        // ---- cuerpo: salida ----
        if !block.output.is_empty() && !block.collapsed {
            egui::Frame::default()
                .inner_margin(egui::Margin::symmetric(
                    6.0,
                    if compact { 0.0 } else { 2.0 },
                ))
                .show(ui, |ui| {
                    let group = self.next_group_id();
                    self.render_target.set(Some((block.id, 1)));
                    self.render_screen(ui, &block.output, false, cursor_color, group, None);
                    self.render_target.set(None);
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
                    let r = icons::icon_button(ui, arrow, default_fg()).on_hover_text(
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
                // en una sesión ssh, "servidor:/ruta"
                let place = match &block.host {
                    Some(h) => format!("{h}:{}", block.cwd),
                    None => block.cwd.clone(),
                };
                let (color, mark, label) = if exit == 0 {
                    (EXIT_OK, Icon::Check, format!("0 · {place}"))
                } else {
                    (EXIT_ERR, Icon::Cross, format!("{exit} · {place}"))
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
                // tras copiar, el icono es un ✓ verde un momento
                let copied_id = egui::Id::new(("yaat_copied", block.id));
                let now = ui.input(|i| i.time);
                let copied: Option<(u8, f64)> = ui.ctx().data(|d| d.get_temp(copied_id));
                let just = |k: u8| copied.is_some_and(|(c, t)| c == k && now - t < 1.2);
                if copied.is_some_and(|(_, t)| now - t < 1.2) {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(200));
                }
                let fg = default_fg();
                let (ic, col) = if just(0) {
                    (Icon::Check, EXIT_OK)
                } else {
                    (Icon::CopyCommand, fg)
                };
                if icons::icon_button(ui, ic, col)
                    .on_hover_text("copiar comando")
                    .clicked()
                {
                    ui.ctx()
                        .output_mut(|o| o.copied_text = block.command_text());
                    ui.ctx().data_mut(|d| d.insert_temp(copied_id, (0u8, now)));
                }
                if !block.output.is_empty() {
                    let (ic, col) = if just(1) {
                        (Icon::Check, EXIT_OK)
                    } else {
                        (Icon::CopyOutput, fg)
                    };
                    if icons::icon_button(ui, ic, col)
                        .on_hover_text("copiar salida")
                        .clicked()
                    {
                        ui.ctx()
                            .output_mut(|o| o.copied_text = block_text(&block.output));
                        ui.ctx().data_mut(|d| d.insert_temp(copied_id, (1u8, now)));
                    }
                }
                let mark = if block.bookmarked {
                    Icon::BookmarkFilled
                } else {
                    Icon::Bookmark
                };
                let mark_color = if block.bookmarked { DOT } else { fg };
                if icons::icon_button(ui, mark, mark_color)
                    .on_hover_text(if block.bookmarked {
                        "quitar marcador"
                    } else {
                        "marcar este bloque"
                    })
                    .clicked()
                {
                    self.block_actions
                        .borrow_mut()
                        .push(BlockAction::ToggleBookmark(block.id));
                }
                if icons::icon_button(ui, Icon::Chat, fg)
                    .on_hover_text("adjuntar este bloque al chat")
                    .clicked()
                {
                    self.block_actions
                        .borrow_mut()
                        .push(BlockAction::AttachToChat(block.id));
                }
                let (ic, col) = if just(2) {
                    (Icon::Check, EXIT_OK)
                } else {
                    (Icon::Share, fg)
                };
                if icons::icon_button(ui, ic, col)
                    .on_hover_text("compartir: copia comando y salida como Markdown")
                    .clicked()
                {
                    ui.ctx().data_mut(|d| d.insert_temp(copied_id, (2u8, now)));
                    self.block_actions
                        .borrow_mut()
                        .push(BlockAction::Share(block.id));
                }
                let cmd = block.command_text();
                if !cmd.is_empty()
                    && icons::icon_button(ui, Icon::Rerun, fg)
                        .on_hover_text("volver a ejecutar")
                        .clicked()
                {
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
        ui.add_space(if compact { 2.0 } else { 8.0 });
    }

    /// Prompt con el editor propio: las líneas del prompt hasta la marca B,
    /// el editor en esa misma línea, y debajo lo que zsh haya listado (el
    /// menú de completado tras un Tab).
    fn render_prompt_with_editor(
        &self,
        ui: &mut egui::Ui,
        block: &Block,
        (y0, x0): (usize, usize),
        ed: &mut super::editor::InputEditor,
        group: u64,
    ) {
        let prompt = &block.prompt;
        if y0 > 0 {
            let mut above = prompt.clone();
            above.lines.truncate(y0);
            self.render_screen(ui, &above, false, Color32::WHITE, group, Some(None));
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let prefix: Vec<crate::term::Cell> = prompt
                .lines
                .get(y0)
                .map(|l| l.iter().take(x0).copied().collect())
                .unwrap_or_default();
            self.paint_cells(ui, &prefix, x0);
            let ghost = self.ghost_for(ed).map(str::to_string);
            let focus = ed.search.is_none();
            self.render_editor(ui, &mut ed.text, ghost.as_deref(), focus);
        });
        // menú de completado propio / búsqueda en el historial
        if ed.search.is_some() {
            ui.add_space(4.0);
            self.render_search(ui, ed);
            return;
        }
        if ed.menu_open() {
            ui.add_space(2.0);
            self.render_menu(ui, ed);
            return;
        }
        // listado de zsh bajo la línea del cursor (menú de completado)
        if prompt.lines.len() > prompt.cy + 1 && prompt.cy >= y0 {
            let mut below = prompt.clone();
            below.lines.drain(..=prompt.cy);
            if !below.is_empty() {
                self.render_screen(ui, &below, false, Color32::WHITE, group, Some(None));
            }
        }
    }

    /// Una fila de celdas de `width` columnas, en línea (sin ocupar el ancho).
    fn paint_cells(&self, ui: &mut egui::Ui, cells: &[crate::term::Cell], width: usize) {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(width as f32 * self.cell_w, self.line_h),
            Sense::hover(),
        );
        let painter = ui.painter();
        for run in runs(cells) {
            let x = rect.min.x + run.start as f32 * self.cell_w;
            if let Some(bg) = run.bg {
                let n = run.text.chars().count() as f32;
                painter.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(x, rect.min.y),
                        egui::vec2(n * self.cell_w, self.line_h),
                    ),
                    0.0,
                    bg,
                );
            }
            let galley = ui
                .ctx()
                .fonts(|f| f.layout_no_wrap(run.text.clone(), self.font_id.clone(), run.fg));
            painter.add(Shape::galley(
                Pos2::new(x, rect.min.y),
                galley,
                Color32::WHITE,
            ));
        }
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
        // Virtualización dentro del bloque: las líneas fuera del viewport solo
        // reservan su altura (sin galleys, sin texto, sin hit-test).
        let clip = ui.clip_rect().expand2(egui::vec2(0.0, self.line_h * 2.0));
        let mut hit_lines = self.hit_lines.borrow_mut();
        let mut hit_counter = self.hit_counter.borrow_mut();
        for (y, line) in screen.lines.iter().enumerate() {
            let top = ui.cursor().top();
            if top + self.line_h < clip.top() || top > clip.bottom() {
                let _ = ui.allocate_space(egui::vec2(avail_w, self.line_h));
                *hit_counter += 1;
                continue;
            }
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(avail_w, self.line_h), Sense::hover());
            let painter = ui.painter();

            // coincidencias de ⌘F detrás del texto
            for (a, b, current) in self.find_ranges(y) {
                let hl = Rect::from_min_size(
                    Pos2::new(rect.min.x + a as f32 * self.cell_w, rect.min.y),
                    egui::vec2((b - a) as f32 * self.cell_w, self.line_h),
                );
                let c = if current {
                    DOT.gamma_multiply(0.85)
                } else {
                    DOT.gamma_multiply(0.35)
                };
                painter.rect_filled(hl, 2.0, c);
            }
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
            let idx = *hit_counter;
            *hit_counter += 1;
            let text: String = line.iter().map(|cl| cl.ch).collect();
            let len = text.chars().count();
            let trimmed = text.trim_end().to_string();
            hit_lines.push(HitLine {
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
