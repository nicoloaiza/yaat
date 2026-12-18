//! IA inline (one-shot) y harness: lógica de las decisiones y su render.

use eframe::egui::{self, Color32, FontId, Pos2, Sense, Shape};
use std::sync::mpsc::channel;

use super::icons::{self, Icon};
use super::{paint_diamond, AiFlow, AiPending, YaatApp, DOT, EXIT_ERR, EXIT_OK};
use crate::agent;

impl YaatApp {
    pub(super) fn begin_ai(&mut self, query: String) {
        let idx = self.active;
        self.sessions[idx].ai = Some(AiPending {
            query: query.clone(),
            flow: AiFlow::Waiting,
        });
        self.request_ai(idx, &query);
    }

    fn request_ai(&mut self, idx: usize, query: &str) {
        let cwd = self.sessions[idx].term.cwd.clone();
        let (tx, rx) = channel();
        self.sessions[idx].ai_rx = Some(rx);
        let q = query.to_string();
        let notify = Self::notifier(&self.ctx);
        std::thread::spawn(move || {
            let _ = tx.send(crate::provider::nl_to_command(&q, &cwd));
            notify();
        });
    }

    /// Escribe (y opcionalmente ejecuta) la sugerencia en la sesión `idx`.
    /// Limpia antes la frase natural de la línea (^U): nunca queda basura
    /// en el buffer del shell. Los saltos de línea se aplanan: en el PTY un
    /// \n EJECUTA lo que va antes.
    pub(super) fn run_ai_suggestion(&mut self, idx: usize, cmd: &str, run: bool) {
        let Some(s) = self.sessions.get_mut(idx) else {
            return;
        };
        let flat: String = cmd
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let mut bytes: Vec<u8> = vec![0x15]; // ^U: limpiar la frase
        bytes.extend_from_slice(flat.trim().as_bytes());
        if run {
            bytes.push(b'\r');
        }
        s.pty.write(&bytes);
        s.ai = None;
        s.ai_mode = false;
    }

    /// Ejecutar (run=true) o volcar para editar (run=false) la sugerencia
    /// de la sesión activa (teclas ⏎ / e del flujo de confirmación).
    pub(super) fn execute_suggestion(&mut self, run: bool) {
        let cmd = match &self.sessions[self.active].ai {
            Some(ai) => match &ai.flow {
                AiFlow::Ready(c, _) => Some(c.clone()),
                _ => None,
            },
            None => None,
        };
        if let Some(cmd) = cmd {
            self.run_ai_suggestion(self.active, &cmd, run);
        }
        // Waiting: Enter no hace nada hasta que llegue la respuesta.
    }

    /// Descartar la sugerencia pendiente (botón Rechazar o esc).
    /// Al rechazar abortamos la línea como un terminal (Ctrl+C): la frase
    /// queda como línea muerta en el bloque y baja un prompt limpio.
    pub(super) fn discard_suggestion(&mut self) {
        let s = &mut self.sessions[self.active];
        s.ai = None;
        s.ai_rx = None; // si seguía en vuelo, la respuesta se ignora
        s.ai_mode = false;
        // solo si el shell está en prompt: no interrumpimos comandos reales
        if s.term.open_prompt() {
            s.pty.write(&[0x03]); // ^C: abortar la línea -> prompt nuevo
        }
    }

    /// ⌘⇧K: lanzar el harness con la línea actual como misión.
    pub(super) fn launch_agent(&mut self) {
        let s = &mut self.sessions[self.active];
        let busy = s.agent.as_ref().is_some_and(|a| !a.done);
        let input = s.term.current_input().unwrap_or_default();
        if input.is_empty() || busy {
            return;
        }
        s.pty.write(&[0x15]); // la misión no se ejecuta: se delega
        s.ai_mode = false;
        s.ai = None;
        s.ai_rx = None;
        let cwd = s.term.cwd.clone();
        s.agent = Some(agent::spawn(&input, &cwd, Self::notifier(&self.ctx)));
    }

    /// Aprobación por botón (o ⏎) de un comando destructivo del harness.
    pub(super) fn approve_agent_cmd(&mut self, _cmd: String) {
        if let Some(a) = self.sessions[self.active].agent.as_mut() {
            if a.pending_approve.take().is_some() {
                let _ = a.control.send(agent::AgentControl::Approve);
            }
        }
    }

    /// Denegación por botón (o esc) de un comando del harness.
    pub(super) fn deny_agent_cmd(&mut self) {
        if let Some(a) = self.sessions[self.active].agent.as_mut() {
            if a.pending_approve.take().is_some() {
                let _ = a.control.send(agent::AgentControl::Deny);
            }
        }
    }

    /// Esc con el agente ocupado: deniega el comando pendiente o, si no hay,
    /// aborta la misión (y mata el comando en curso).
    pub(super) fn cancel_agent(&mut self) {
        let Some(a) = self.sessions[self.active].agent.as_mut() else {
            return;
        };
        if a.pending_approve.is_some() {
            self.deny_agent_cmd();
        } else if !a.done {
            a.abort();
            a.steps.push("abortando…".into());
        }
    }

    /// Estado IA de la sesión activa: pending (con botones) o banner de modo.
    pub(super) fn render_ai_ui(&mut self, ui: &mut egui::Ui) {
        let (mode_on, has_pending) = {
            let s = &self.sessions[self.active];
            (s.ai_mode, s.ai.is_some())
        };
        if has_pending {
            self.render_ai_pending_ui(ui);
        } else if mode_on {
            render_ai_mode_banner(ui);
        }
    }

    /// Sugerencia IA inline con BOTONES clicables (además de las teclas):
    /// confirmar/cancelar nunca depende de que una tecla llegue.
    fn render_ai_pending_ui(&mut self, ui: &mut egui::Ui) {
        enum P {
            Waiting(String),
            Ready(String, String),
            Error(String),
        }
        let data = {
            let Some(s) = self.sessions.get(self.active) else {
                return;
            };
            match s.ai.as_ref() {
                Some(ai) => match &ai.flow {
                    AiFlow::Waiting => P::Waiting(ai.query.clone()),
                    AiFlow::Ready(c, e) => P::Ready(c.clone(), e.clone()),
                    AiFlow::Error(e) => P::Error(e.clone()),
                },
                None => return,
            }
        };

        let avail_w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, 22.0), Sense::hover());
        let painter = ui.painter();
        let cy = rect.center().y;
        let mut x = rect.min.x;
        paint_diamond(ui, Pos2::new(x + 5.0, cy), 4.0, DOT);
        x += 14.0;

        match &data {
            P::Waiting(q) => {
                let g = ui.ctx().fonts(|f| {
                    f.layout_no_wrap(
                        format!("consultando el modelo…  “{q}”"),
                        FontId::proportional(12.0),
                        DOT,
                    )
                });
                painter.add(Shape::galley(
                    Pos2::new(x, cy - g.size().y / 2.0),
                    g,
                    Color32::WHITE,
                ));
            }
            P::Ready(cmd, explanation) => {
                let mono = FontId::monospace(13.0);
                let g_cmd = ui
                    .ctx()
                    .fonts(|f| f.layout_no_wrap(format!("confirmar: {cmd}"), mono, DOT));
                painter.add(Shape::galley(
                    Pos2::new(x, cy - g_cmd.size().y / 2.0),
                    g_cmd,
                    Color32::WHITE,
                ));
                // explicación del modelo (argumento de la tool)
                if !explanation.is_empty() {
                    let (rect2, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 16.0),
                        Sense::hover(),
                    );
                    let ge = ui.ctx().fonts(|f| {
                        f.layout_no_wrap(
                            format!("   {explanation}"),
                            FontId::proportional(11.0),
                            Color32::from_gray(140),
                        )
                    });
                    icons::paint(
                        ui.painter(),
                        Icon::ChevronRight,
                        Pos2::new(rect2.min.x + 18.0, rect2.center().y),
                        9.0,
                        Color32::from_gray(140),
                    );
                    ui.painter().add(Shape::galley(
                        Pos2::new(rect2.min.x + 14.0, rect2.center().y - ge.size().y / 2.0),
                        ge,
                        Color32::WHITE,
                    ));
                }
            }
            P::Error(e) => {
                let g = ui.ctx().fonts(|f| {
                    f.layout_no_wrap(e.to_string(), FontId::proportional(12.0), EXIT_ERR)
                });
                painter.add(Shape::galley(
                    Pos2::new(x, cy - g.size().y / 2.0),
                    g,
                    Color32::WHITE,
                ));
            }
        }

        // BOTONES: confirmar y cancelar con clic (⏎/e/esc siguen activos)
        match data {
            P::Ready(..) => {
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    if ui.button("Ejecutar").clicked() {
                        self.execute_suggestion(true);
                    }
                    if ui.button("Rechazar").clicked() {
                        self.discard_suggestion();
                    }
                    if ui.small_button("Editar (e)").clicked() {
                        self.execute_suggestion(false);
                    }
                });
            }
            P::Error(_) => {
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    if ui.small_button("ocultar").clicked() {
                        self.discard_suggestion();
                    }
                });
            }
            P::Waiting(_) => {}
        }
    }

    /// Log del harness: pasos, confirmaciones y reporte (con botones).
    pub(super) fn render_agent_ui(&mut self, ui: &mut egui::Ui) {
        let (steps, done, pending_cmd, running) = {
            let Some(a) = self
                .sessions
                .get(self.active)
                .and_then(|s| s.agent.as_ref())
            else {
                return;
            };
            (
                a.steps.clone(),
                a.done,
                a.pending_approve.clone(),
                a.running.clone(),
            )
        };
        let mono = FontId::monospace(12.0);
        let small = FontId::proportional(11.0);
        for step in steps.iter().rev().take(10).collect::<Vec<_>>().iter().rev() {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 15.0), Sense::hover());
            // "◆ …" = resultado final: rombo dibujado (la fuente no lo trae)
            let (text, final_step) = match step.strip_prefix("◆ ") {
                Some(rest) => (format!("     {rest}"), true),
                None => (format!("  · {step}"), false),
            };
            let g = ui
                .ctx()
                .fonts(|f| f.layout_no_wrap(text, small.clone(), Color32::from_gray(130)));
            ui.painter().add(Shape::galley(
                Pos2::new(rect.min.x, rect.center().y - g.size().y / 2.0),
                g,
                Color32::WHITE,
            ));
            if final_step {
                icons::paint(
                    ui.painter(),
                    Icon::Diamond,
                    Pos2::new(rect.min.x + 10.0, rect.center().y),
                    8.0,
                    DOT,
                );
            }
        }
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), Sense::hover());
        let cy = rect.center().y;
        paint_diamond(ui, Pos2::new(rect.min.x + 5.0, cy), 4.0, DOT);
        let g = if let Some(cmd) = &pending_cmd {
            ui.ctx()
                .fonts(|f| f.layout_no_wrap(format!("confirmar: {cmd}"), mono, DOT))
        } else if done {
            let summary = steps
                .iter()
                .rev()
                .find_map(|s| s.strip_prefix("◆ "))
                .unwrap_or("terminado")
                .to_string();
            ui.ctx().fonts(|f| f.layout_no_wrap(summary, mono, EXIT_OK))
        } else if let Some(cmd) = &running {
            ui.ctx()
                .fonts(|f| f.layout_no_wrap(format!("corriendo: {cmd} · esc aborta"), small, DOT))
        } else {
            ui.ctx().fonts(|f| {
                f.layout_no_wrap(
                    format!("agente trabajando ({} pasos)… · esc aborta", steps.len()),
                    small,
                    DOT,
                )
            })
        };
        ui.painter().add(Shape::galley(
            Pos2::new(rect.min.x + 14.0, cy - g.size().y / 2.0),
            g,
            Color32::WHITE,
        ));
        // BOTONES según estado
        if let Some(cmd) = pending_cmd {
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                if ui.button("Aprobar").clicked() {
                    self.approve_agent_cmd(cmd.clone());
                }
                if ui.button("Rechazar").clicked() {
                    self.deny_agent_cmd();
                }
            });
        } else if done {
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                if ui.small_button("ocultar reporte").clicked() {
                    self.sessions[self.active].agent = None;
                }
            });
        }
    }
}

/// Banner de estado cuando el modo IA está activo y no hay consulta en vuelo.
fn render_ai_mode_banner(ui: &mut egui::Ui) {
    let avail_w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, 22.0), Sense::hover());
    let painter = ui.painter();
    let cy = rect.center().y;
    paint_diamond(ui, Pos2::new(rect.min.x + 5.0, cy), 4.0, DOT);
    let g = ui.ctx().fonts(|f| {
        f.layout_no_wrap(
            "modo IA · escribe tu instrucción y presiona Enter · esc para salir".to_string(),
            FontId::proportional(12.0),
            DOT,
        )
    });
    painter.add(Shape::galley(
        Pos2::new(rect.min.x + 14.0, cy - g.size().y / 2.0),
        g,
        Color32::WHITE,
    ));
}
