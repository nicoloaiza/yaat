//! IA inline (one-shot) y harness: lógica de las decisiones y su render.

use eframe::egui::{self, Color32, FontId, Pos2, RichText, Sense, Shape};
use std::sync::mpsc::channel;

use super::icons::{self, Icon};
use super::{paint_diamond, AiFlow, AiPending, YaatApp, DOT, EXIT_ERR, EXIT_OK};
use crate::agent;

/// ¿La sesión puede usar el editor propio? (en el prompt, con marca B)
fn editor_capable(s: &super::Session) -> bool {
    s.term.open_prompt()
        && s.term
            .blocks
            .last()
            .is_some_and(|b| b.input_start.is_some())
}

impl YaatApp {
    pub(super) fn begin_ai(&mut self, query: String) {
        let idx = self.active;
        self.sessions[idx].proactive = None;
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
        if idx >= self.sessions.len() {
            return;
        }
        // con editor propio, "editar" deja la sugerencia en el editor
        if !run && editor_capable(&self.sessions[idx]) {
            let s = &mut self.sessions[idx];
            s.editor.text = cmd.trim().to_string();
            s.editor.edited();
            s.ai = None;
            s.ai_mode = false;
            let n = s.editor.text.chars().count();
            let mut st = egui::TextEdit::load_state(&self.ctx, super::editor::editor_id())
                .unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(n),
            )));
            st.store(&self.ctx, super::editor::editor_id());
            return;
        }
        // si hay un programa corriendo (vim, htop, un comando sin terminar…)
        // esto no es "limpiar la línea y escribir un comando": son teclas
        // sueltas para ESE programa, que puede interpretarlas como lo que
        // sea (en vim, letras normales son órdenes).
        if !self.sessions[idx].term.open_prompt() {
            self.show_toast("la pestaña está ocupada: espera a que termine".into());
            self.sessions[idx].ai = None;
            self.sessions[idx].ai_mode = false;
            return;
        }
        if run {
            self.push_history(cmd.trim().to_string());
        }
        let s = &mut self.sessions[idx];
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
        // con editor propio: la frase vuelve al editor para corregirla
        if editor_capable(s) {
            if let Some(ai) = s.ai.take() {
                if !ai.query.starts_with("arreglar: ") {
                    s.editor.text = ai.query;
                }
            }
            s.ai_rx = None;
            s.ai_mode = false;
            return;
        }
        s.ai = None;
        s.ai_rx = None; // si seguía en vuelo, la respuesta se ignora
        s.ai_mode = false;
        // solo si el shell está en prompt: no interrumpimos comandos reales
        if s.term.open_prompt() {
            s.pty.write(&[0x03]); // ^C: abortar la línea -> prompt nuevo
        }
    }

    /// Carpeta donde corre el agente para la sesión activa (en ssh, tu
    /// carpeta personal: el agente corre en esta máquina). Avisa si es ssh.
    fn agent_cwd(&mut self) -> String {
        let s = &self.sessions[self.active];
        match s.term.remote_host.clone() {
            Some(h) => {
                self.show_toast(format!(
                    "Ojo: el agente corre en esta máquina, no en {h} (empieza en tu carpeta personal)"
                ));
                std::env::var("HOME").unwrap_or_else(|_| "/".into())
            }
            None => s.term.cwd.clone(),
        }
    }

    /// Limpia la línea y el estado IA antes de delegar al agente.
    fn clear_for_agent(&mut self) -> bool {
        let s = &mut self.sessions[self.active];
        if s.agent.as_ref().is_some_and(|a| !a.done) {
            self.show_toast("el agente de esta pestaña sigue trabajando (esc lo aborta)".into());
            return false;
        }
        s.pty.write(&[0x15]);
        s.editor.text.clear();
        s.editor.edited();
        s.ai_mode = false;
        s.ai = None;
        s.ai_rx = None;
        true
    }

    /// Lanza una misión con este texto (desde la revisión de cambios).
    pub(super) fn launch_agent_with(&mut self, mission: String) {
        if !self.clear_for_agent() {
            return;
        }
        let cwd = self.agent_cwd();
        let n = Self::notifier(&self.ctx);
        self.sessions[self.active].agent = Some(agent::spawn(&mission, &cwd, n));
        self.show_toast("revisión enviada al agente".into());
    }

    /// /plan: el agente investiga (solo lectura) y propone un plan.
    pub(super) fn start_plan(&mut self, task: String) {
        let task = task.trim().to_string();
        if task.is_empty() {
            self.show_toast("escribe la tarea: /plan agrega tests al parser".into());
            return;
        }
        if !self.clear_for_agent() {
            return;
        }
        let cwd = self.agent_cwd();
        let n = Self::notifier(&self.ctx);
        self.sessions[self.active].agent =
            Some(agent::spawn_mode(&task, &cwd, n, agent::Mode::Plan));
    }

    /// Ejecuta el plan aprobado de la sesión activa.
    pub(super) fn execute_plan(&mut self) {
        let Some(plan) = self.sessions[self.active]
            .agent
            .as_ref()
            .and_then(|a| a.plan.as_ref().map(|p| p.0.clone()))
        else {
            return;
        };
        if !self.clear_for_agent() {
            return;
        }
        let cwd = self.agent_cwd();
        let n = Self::notifier(&self.ctx);
        let task = plan.task.clone();
        self.sessions[self.active].agent = Some(agent::spawn_mode(
            &task,
            &cwd,
            n,
            agent::Mode::Execute(plan),
        ));
    }

    /// Guarda el plan de la sesión activa como Markdown.
    pub(super) fn save_plan(&mut self) {
        let Some((plan, states)) = self.sessions[self.active]
            .agent
            .as_ref()
            .and_then(|a| a.plan.clone())
        else {
            return;
        };
        match agent::save_plan(&plan, &states) {
            Ok(p) => {
                self.ctx.copy_text(p.display().to_string());
                self.show_toast(format!(
                    "plan guardado en {} (ruta copiada)",
                    crate::layout::tilde(&p.display().to_string())
                ));
            }
            Err(e) => self.show_toast(format!("no se pudo guardar el plan: {e}")),
        }
    }

    /// Ajustar el plan: la tarea vuelve al editor con el plan como contexto.
    fn adjust_plan(&mut self) {
        let s = &mut self.sessions[self.active];
        let Some((plan, _)) = s.agent.as_ref().and_then(|a| a.plan.clone()) else {
            return;
        };
        let mut prev = String::new();
        for (i, st) in plan.steps.iter().enumerate() {
            prev.push_str(&format!(" {}. {st}", i + 1));
        }
        s.agent = None;
        s.editor.text = format!("/plan {} (plan anterior:{prev}) · cambios: ", plan.task);
        s.editor.edited();
        let n = s.editor.text.chars().count();
        let mut st =
            egui::TextEdit::load_state(&self.ctx, super::editor::editor_id()).unwrap_or_default();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(n),
        )));
        st.store(&self.ctx, super::editor::editor_id());
    }

    /// El plan con el estado de cada paso.
    fn render_plan(&mut self, ui: &mut egui::Ui, planning: bool, done: bool) {
        let Some((plan, states)) = self.sessions[self.active]
            .agent
            .as_ref()
            .and_then(|a| a.plan.clone())
        else {
            return;
        };
        egui::Frame::none()
            .fill(super::pill_bg())
            .rounding(6.0)
            .inner_margin(egui::Margin::symmetric(10.0, 8.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new(&plan.title)
                        .strong()
                        .size(13.0)
                        .color(DOT),
                );
                if !plan.summary.is_empty() {
                    ui.label(
                        egui::RichText::new(&plan.summary)
                            .size(12.0)
                            .color(crate::term::default_fg()),
                    );
                }
                ui.add_space(4.0);
                for (i, step) in plan.steps.iter().enumerate() {
                    let st = states.get(i).copied().unwrap_or(agent::StepState::Pending);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), Sense::hover());
                        let (icon, color) = match st {
                            agent::StepState::Done => (Some(Icon::Check), EXIT_OK),
                            agent::StepState::Doing => (Some(Icon::ChevronRight), DOT),
                            agent::StepState::Skipped => {
                                (Some(Icon::Cross), Color32::from_gray(120))
                            }
                            agent::StepState::Pending => (None, Color32::from_gray(120)),
                        };
                        match icon {
                            Some(ic) => icons::paint(ui.painter(), ic, r.center(), 11.0, color),
                            None => {
                                ui.painter().circle_stroke(
                                    r.center(),
                                    4.0,
                                    egui::Stroke::new(1.2_f32, color),
                                );
                            }
                        }
                        let text = egui::RichText::new(format!("{}. {step}", i + 1)).size(12.0);
                        let text = match st {
                            agent::StepState::Skipped => text.strikethrough().weak(),
                            agent::StepState::Done => text.color(Color32::from_gray(150)),
                            _ => text.color(crate::term::default_fg()),
                        };
                        ui.add(egui::Label::new(text).wrap());
                    });
                }
            });
        if planning && done {
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                if ui.button("Ejecutar plan").clicked() {
                    self.execute_plan();
                }
                if ui
                    .button("Ajustar")
                    .on_hover_text("vuelve a planificar con tus cambios")
                    .clicked()
                {
                    self.adjust_plan();
                }
                if ui.small_button("guardar .md").clicked() {
                    self.save_plan();
                }
                if ui.small_button("descartar").clicked() {
                    self.sessions[self.active].agent = None;
                }
            });
        } else if done
            && ui
                .small_button("guardar el plan con su avance (.md)")
                .clicked()
        {
            self.save_plan();
        }
    }

    /// ⌘⇧K: lanzar el harness con la línea actual como misión.
    pub(super) fn launch_agent(&mut self) {
        let busy = self.sessions[self.active]
            .agent
            .as_ref()
            .is_some_and(|a| !a.done);
        if busy {
            self.show_toast("el agente de esta pestaña sigue trabajando (esc lo aborta)".into());
            return;
        }
        let (typed, pending) = {
            let s = &self.sessions[self.active];
            let typed = if super::editor::editor_active(s) {
                s.editor.text.trim().to_string()
            } else {
                s.term.current_input().unwrap_or_default()
            };
            // Una frase enviada con Enter puede haber abierto ya la IA inline; ⌘⇧K
            // la promociona a misión del agente en vez de ignorar la tecla.
            let pending =
                s.ai.as_ref()
                    .map(|a| a.query.trim().to_string())
                    .filter(|q| !q.is_empty());
            (typed, pending)
        };
        let input = if !typed.is_empty() {
            typed
        } else {
            pending.unwrap_or_default()
        };
        if input.is_empty() {
            self.show_toast("escribe la misión y pulsa ⌘⇧K (o escribe /agente …)".into());
            return;
        }
        let s = &mut self.sessions[self.active];
        s.pty.write(&[0x15]); // la misión no se ejecuta: se delega
        s.proactive = None;
        s.editor.text.clear();
        s.editor.edited();
        s.ai_mode = false;
        s.ai = None;
        s.ai_rx = None;
        let remote = s.term.remote_host.clone();
        let cwd = if remote.is_some() {
            // el agente corre en esta máquina: la carpeta remota no existe aquí
            std::env::var("HOME").unwrap_or_else(|_| "/".into())
        } else {
            s.term.cwd.clone()
        };
        s.agent = Some(agent::spawn(&input, &cwd, Self::notifier(&self.ctx)));
        self.report.open = false;
        if let Some(h) = remote {
            self.show_toast(format!(
                "Ojo: el agente corre en esta máquina, no en {h} (empieza en tu carpeta personal)"
            ));
        }
    }

    /// Aprobación por botón (o ⏎) de un comando destructivo del harness.
    pub(super) fn approve_agent_cmd(&mut self, _cmd: String) {
        if let Some(a) = self.sessions[self.active].agent.as_mut() {
            if a.pending_approve.take().is_some() {
                let _ = a.control.send(agent::AgentControl::Approve);
            }
        }
    }

    /// Aprobar esto y todo lo demás en el mismo programa interactivo.
    pub(super) fn approve_agent_session(&mut self) {
        if let Some(a) = self.sessions[self.active].agent.as_mut() {
            if a.pending_approve.take().is_some() {
                let _ = a.control.send(agent::AgentControl::ApproveSession);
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
                // texto seleccionable (para copiar el comando con el ratón)
                let mono = FontId::monospace(13.0);
                let area = egui::Rect::from_min_size(
                    Pos2::new(x, rect.min.y),
                    egui::vec2((rect.max.x - x).max(10.0), rect.height()),
                );
                ui.put(
                    area,
                    egui::Label::new(
                        egui::RichText::new(format!("confirmar: {cmd}"))
                            .font(mono)
                            .color(DOT),
                    )
                    .selectable(true)
                    .wrap_mode(egui::TextWrapMode::Extend),
                );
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
        let (
            steps,
            done,
            pending_cmd,
            running,
            pending_session,
            screens,
            planning,
            pending_diff,
            summary,
            report_path,
            subagent_reports,
            pending_labels,
        ) = {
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
                a.pending_session,
                a.screens.clone(),
                a.planning,
                a.pending_diff
                    .clone()
                    .filter(|_| a.pending_approve.is_some()),
                a.summary.clone(),
                a.report_path.clone(),
                a.subagent_reports.clone(),
                a.pending_labels
                    .clone()
                    .filter(|_| a.pending_approve.is_some()),
            )
        };
        self.render_plan(ui, planning, done);
        // pantallas de los programas interactivos del agente (la última
        // arriba, como las ve el modelo)
        for (id, command, text, exited) in screens.iter().rev() {
            let title = match exited {
                Some(c) => format!("  [{id}] {command} · terminó (exit {c})"),
                None => format!("  [{id}] {command} · el agente lo maneja"),
            };
            ui.label(egui::RichText::new(title).size(11.0).color(DOT));
            let body: Vec<&str> = text
                .lines()
                .filter(|l| !l.starts_with("[pantalla "))
                .collect();
            egui::Frame::none()
                .fill(super::pill_bg())
                .rounding(4.0)
                .inner_margin(egui::Margin::symmetric(8.0, 4.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let shown = body.len().min(18);
                    let start = body.len() - shown;
                    ui.label(
                        egui::RichText::new(body[start..].join("\n"))
                            .monospace()
                            .size(11.0)
                            .color(crate::term::default_fg()),
                    );
                });
        }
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
            // una sola línea: los saltos de línea del comando (bucles, heredocs)
            // se aplanan y lo que no cabe se corta con «…» en vez de solaparse
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let text = if text.starts_with("· ") || !final_step {
                format!("  {text}")
            } else {
                format!("     {text}")
            };
            let mut job = egui::text::LayoutJob::simple(
                text,
                small.clone(),
                Color32::from_gray(130),
                rect.width().max(40.0),
            );
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let g = ui.ctx().fonts(|f| f.layout_job(job));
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
        if !subagent_reports.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("subagentes:").size(11.0).weak());
                for (i, r) in subagent_reports.iter().enumerate() {
                    let label = format!(
                        "{} {}. {}",
                        if r.ok { "▸" } else { "⚠" },
                        i + 1,
                        super::report_ui::short_mission(&r.target)
                    );
                    let btn = ui.small_button(label).on_hover_text(if r.ok {
                        "abrir el análisis individual de este subagente"
                    } else {
                        "el subagente falló; ver el detalle"
                    });
                    if btn.clicked() {
                        if let Some(path) = &r.report_path {
                            self.open_report(path.clone());
                        }
                    }
                }
            });
        }
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), Sense::hover());
        let cy = rect.center().y;
        paint_diamond(ui, Pos2::new(rect.min.x + 5.0, cy), 4.0, DOT);
        let g = if let Some(cmd) = &pending_cmd {
            ui.ctx()
                .fonts(|f| f.layout_no_wrap(format!("confirmar: {cmd}"), mono, DOT))
        } else if done {
            let text = if report_path.is_some() {
                "reporte del agente listo · esc cierra el panel".to_string()
            } else {
                summary
                    .as_deref()
                    .map(super::report_ui::short_mission)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "terminado".into())
            };
            ui.ctx().fonts(|f| f.layout_no_wrap(text, mono, EXIT_OK))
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
        if let Some(d) = &pending_diff {
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                let n = d.lines().count();
                if ui
                    .small_button(format!("Ver cambios ({n} líneas)"))
                    .on_hover_text("abre el diff en el visor, no en el terminal")
                    .clicked()
                {
                    self.open_diff_viewer(d);
                }
            });
        }
        // BOTONES según estado
        if let Some(cmd) = pending_cmd {
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                let [l_ok, l_all, l_no] = pending_labels.clone().unwrap_or_else(|| {
                    ["Aprobar".to_string(), String::new(), "Rechazar".to_string()]
                });
                if ui.button(l_ok).clicked() {
                    self.approve_agent_cmd(cmd.clone());
                }
                let (all, hover) = if pending_labels.is_some() {
                    (l_all.as_str(), "")
                } else if pending_diff.is_some() {
                    (
                        "Aprobar todas las ediciones",
                        "no volver a preguntar por ediciones de archivos en esta misión",
                    )
                } else if cmd.starts_with("MCP ") {
                    (
                        "Aprobar todo de este servidor",
                        "no volver a preguntar por este servidor MCP en esta misión",
                    )
                } else {
                    (
                        "Aprobar todo en este programa",
                        "no volver a preguntar por las teclas de este programa interactivo",
                    )
                };
                if pending_session && ui.button(all).on_hover_text(hover).clicked() {
                    self.approve_agent_session();
                }
                if ui.button(l_no).clicked() {
                    self.deny_agent_cmd();
                }
            });
        } else if done && !planning {
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                if let Some(path) = &report_path {
                    if ui.small_button("ver reporte").clicked() {
                        self.open_report(path.clone());
                    }
                }
                if ui.small_button("ocultar reporte").clicked() {
                    self.report.open = false;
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
