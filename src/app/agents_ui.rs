//! Agentes en segundo plano: misiones que siguen trabajando sin ocupar una
//! pestaña, en esta máquina o en otra por SSH. Se lanzan, se vigilan y se
//! aprueban desde un panel (⌘⇧A); avisan con una notificación del sistema
//! cuando necesitan algo o terminan y la ventana no está al frente.

use eframe::egui::{self, RichText};
use std::time::Instant;

use super::{YaatApp, DOT, EXIT_ERR, EXIT_OK};
use crate::agent::{self, AgentControl, AgentHandle, Applied, CmdRecord};

/// Cuántas misiones pueden correr a la vez (cada una gasta tokens).
pub(super) const MAX_RUNNING: usize = 6;

pub(super) struct BgAgent {
    pub id: usize,
    pub mission: String,
    /// None = esta máquina.
    pub host: Option<String>,
    pub cwd: String,
    pub handle: AgentHandle,
    /// Comandos que ya terminó (los más recientes al final).
    pub records: Vec<CmdRecord>,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub summary: Option<(bool, String)>,
    /// `.md` temporal con el reporte, para abrirlo en el panel Markdown.
    pub report_path: Option<std::path::PathBuf>,
    pub expanded: bool,
    /// Ya se avisó de la aprobación pendiente actual.
    pub alerted: bool,
}

impl BgAgent {
    fn state(&self) -> (&'static str, egui::Color32) {
        match (&self.summary, &self.handle.pending_approve) {
            (Some((true, _)), _) => ("terminó", EXIT_OK),
            (Some((false, _)), _) => ("falló", EXIT_ERR),
            (None, Some(_)) => ("espera tu aprobación", DOT),
            (None, None) => ("trabajando", egui::Color32::from_gray(170)),
        }
    }
}

#[derive(Default)]
pub(super) struct AgentsUi {
    pub open: bool,
    pub list: Vec<BgAgent>,
    next_id: usize,
    mission: String,
    cwd: String,
    /// "" = esta máquina; si no, un host de ~/.ssh/config o escrito.
    host: String,
    hosts: Vec<String>,
    msg: Option<(bool, String)>,
}

/// Hosts con nombre propio en ~/.ssh/config (sin comodines).
pub(super) fn ssh_hosts() -> Vec<String> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let text = std::fs::read_to_string(std::path::Path::new(&home).join(".ssh/config"))
        .unwrap_or_default();
    parse_hosts(&text)
}

fn parse_hosts(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let mut it = line.splitn(2, |c: char| c.is_whitespace() || c == '=');
        if !it.next().unwrap_or_default().eq_ignore_ascii_case("host") {
            continue;
        }
        for h in it.next().unwrap_or_default().split_whitespace() {
            if !h.contains(['*', '?', '!']) && !out.iter().any(|x| x == h) {
                out.push(h.to_string());
            }
        }
    }
    out
}

/// Notificación del sistema (sin bloquear).
pub(super) fn system_notify(title: &str, body: &str) {
    let (title, body) = (
        title.to_string(),
        body.chars().take(180).collect::<String>(),
    );
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
            let _ = std::process::Command::new("osascript")
                .arg("-e")
                .arg(format!(
                    "display notification \"{}\" with title \"{}\"",
                    q(&body),
                    q(&title)
                ))
                .output();
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = std::process::Command::new("notify-send")
                .arg(&title)
                .arg(&body)
                .output();
        }
    });
}

fn short(s: &str, n: usize) -> String {
    let one = s.lines().next().unwrap_or_default();
    if one.chars().count() > n {
        format!("{}…", one.chars().take(n).collect::<String>())
    } else {
        one.to_string()
    }
}

fn elapsed(d: std::time::Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

enum Act {
    Launch,
    Answer(usize, AgentControl),
    Abort(usize),
    Remove(usize),
    ClearDone,
    ToTab(usize),
    OpenReport(std::path::PathBuf),
    UseHere,
    HostChanged,
}

impl YaatApp {
    pub(super) fn toggle_agents(&mut self) {
        let a = &mut self.agents;
        a.open = !a.open;
        if a.open {
            a.hosts = ssh_hosts();
            if a.cwd.is_empty() {
                a.cwd = crate::layout::tilde(&self.sessions[self.active].term.cwd);
            }
        }
    }

    /// `/fondo <misión>`: lanza una misión en segundo plano en la carpeta
    /// del panel activo.
    pub(super) fn bg_from_slash(&mut self, mission: &str) {
        if mission.trim().is_empty() {
            self.toggle_agents();
            return;
        }
        let cwd = self.sessions[self.active].term.cwd.clone();
        match self.launch_bg(mission.trim(), &cwd, None) {
            Ok(()) => self.show_toast("misión en segundo plano: la ves en Agentes".into()),
            Err(e) => self.show_toast(e),
        }
    }

    fn launch_bg(&mut self, mission: &str, cwd: &str, host: Option<String>) -> Result<(), String> {
        let running = self
            .agents
            .list
            .iter()
            .filter(|a| a.summary.is_none())
            .count();
        if running >= MAX_RUNNING {
            return Err(format!(
                "ya hay {MAX_RUNNING} agentes trabajando: espera o detén alguno"
            ));
        }
        let n = Self::notifier(&self.ctx);
        let handle = match &host {
            Some(h) => agent::spawn_remote(mission, cwd, n, h),
            None => agent::spawn(mission, cwd, n),
        };
        let a = &mut self.agents;
        a.next_id += 1;
        a.list.push(BgAgent {
            id: a.next_id,
            mission: mission.to_string(),
            host,
            cwd: cwd.to_string(),
            handle,
            records: Vec::new(),
            started: Instant::now(),
            ended: None,
            summary: None,
            report_path: None,
            expanded: true,
            alerted: false,
        });
        Ok(())
    }

    /// Bombea los eventos de todos los agentes en segundo plano.
    pub(super) fn agents_tick(&mut self) {
        let focused = self.ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let mut notes: Vec<(String, String)> = Vec::new();
        let mut toasts: Vec<String> = Vec::new();
        let mut stale = false;
        for a in &mut self.agents.list {
            while let Ok(ev) = a.handle.events.try_recv() {
                let label = format!("agente {} · {}", a.id, short(&a.mission, 40));
                match a.handle.apply(ev) {
                    Applied::Cmd(rec) => {
                        stale |= a.host.is_none();
                        a.records.push(rec);
                        if a.records.len() > 40 {
                            a.records.remove(0);
                        }
                    }
                    Applied::Approval => {
                        a.alerted = false;
                        a.expanded = true;
                    }
                    Applied::Done(s) => {
                        a.ended = Some(Instant::now());
                        a.summary = Some((true, s.clone()));
                        if super::report_ui::reportable(&s) {
                            a.report_path = super::report_ui::write_report(
                                &a.mission,
                                &a.cwd,
                                true,
                                &s,
                                &a.handle.steps,
                                &a.handle.subagent_reports,
                            );
                        }
                        toasts.push(format!("{label}: terminó"));
                        if !focused {
                            notes.push((format!("yaat · {label}"), format!("terminó: {s}")));
                        }
                    }
                    Applied::Failed(e) => {
                        a.ended = Some(Instant::now());
                        a.summary = Some((false, e.clone()));
                        toasts.push(format!("{label}: falló"));
                        if !focused {
                            notes.push((format!("yaat · {label}"), format!("falló: {e}")));
                        }
                    }
                    Applied::Nothing => {}
                }
            }
            if let Some(what) = &a.handle.pending_approve {
                if !a.alerted {
                    a.alerted = true;
                    let label = format!("agente {} espera tu aprobación", a.id);
                    toasts.push(label.clone());
                    if !focused {
                        notes.push((format!("yaat · {label}"), what.clone()));
                    }
                }
            }
        }
        if stale {
            self.review.stale = true;
        }
        if let Some(t) = toasts.pop() {
            self.show_toast(t);
        }
        for (t, b) in notes {
            system_notify(&t, &b);
        }
    }

    /// Para la barra de estado: «agentes: 1 espera · 2 trabajando».
    pub(super) fn agents_status(&self) -> Option<String> {
        let waiting = self
            .agents
            .list
            .iter()
            .filter(|a| a.summary.is_none() && a.handle.pending_approve.is_some())
            .count();
        let working = self
            .agents
            .list
            .iter()
            .filter(|a| a.summary.is_none())
            .count()
            - waiting;
        match (waiting, working) {
            (0, 0) => None,
            (0, w) => Some(format!("agentes: {w} trabajando")),
            (n, 0) => Some(format!("agentes: {n} esperan tu aprobación")),
            (n, w) => Some(format!("agentes: {n} esperan · {w} trabajando")),
        }
    }

    pub(super) fn render_agents(&mut self, ctx: &egui::Context) {
        if !self.agents.open {
            return;
        }
        let mut acts: Vec<Act> = Vec::new();
        let mut fields: Vec<egui::Id> = Vec::new();
        let max_w = (ctx.screen_rect().width() * 0.5).max(340.0);
        let mut open = true;
        egui::SidePanel::right("yaat_agents")
            .resizable(true)
            .default_width(440.0_f32.min(max_w))
            .min_width(320.0)
            .max_width(max_w)
            .frame(
                egui::Frame::default()
                    .fill(super::window_bg())
                    .inner_margin(egui::Margin::symmetric(10.0, 8.0)),
            )
            .show(ctx, |ui| {
                let a = &mut self.agents;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Agentes en segundo plano").size(14.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("cerrar").clicked() {
                            open = false;
                        }
                    });
                });
                ui.label(
                    RichText::new(
                        "Siguen trabajando sin ocupar una pestaña. Por SSH usan tu llave \
                         (ssh-agent); yaat no pide contraseñas.",
                    )
                    .size(11.0)
                    .weak(),
                );
                ui.add_space(4.0);

                // nueva misión
                let m = ui.add(
                    egui::TextEdit::multiline(&mut a.mission)
                        .hint_text("misión: p. ej. «corre los tests y arregla lo que falle»")
                        .desired_rows(2)
                        .desired_width(ui.available_width()),
                );
                fields.push(m.id);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("carpeta").size(12.0));
                    let c = ui.add(
                        egui::TextEdit::singleline(&mut a.cwd)
                            .hint_text("~/proyecto")
                            .desired_width((ui.available_width() - 70.0).max(80.0)),
                    );
                    fields.push(c.id);
                    if ui.small_button("la actual").clicked() {
                        acts.push(Act::UseHere);
                    }
                });
                let host_before = a.host.clone();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("dónde").size(12.0));
                    let shown = if a.host.is_empty() { "esta máquina".to_string() } else { a.host.clone() };
                    egui::ComboBox::from_id_salt("yaat_bg_host")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut a.host, String::new(), "esta máquina");
                            for h in &a.hosts {
                                ui.selectable_value(&mut a.host, h.clone(), format!("ssh {h}"));
                            }
                        });
                    let h = ui.add(
                        egui::TextEdit::singleline(&mut a.host)
                            .hint_text("o usuario@host")
                            .desired_width(130.0),
                    );
                    fields.push(h.id);
                });
                // las carpetas de aquí no existen allá: al cambiar de máquina
                if a.host.trim().is_empty() != host_before.trim().is_empty() {
                    acts.push(Act::HostChanged);
                }
                ui.horizontal(|ui| {
                    let can = !a.mission.trim().is_empty();
                    if ui.add_enabled(can, egui::Button::new("Lanzar")).clicked() {
                        acts.push(Act::Launch);
                    }
                    if a.list.iter().any(|x| x.summary.is_some()) && ui.small_button("quitar terminados").clicked() {
                        acts.push(Act::ClearDone);
                    }
                    if let Some((ok, t)) = &a.msg {
                        ui.label(RichText::new(t).size(11.0).color(if *ok { EXIT_OK } else { EXIT_ERR }));
                    }
                });
                ui.separator();

                if a.list.is_empty() {
                    ui.label(RichText::new("Ninguno todavía.").weak());
                    return;
                }
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for (i, x) in a.list.iter_mut().enumerate().rev() {
                        let (state, color) = x.state();
                        let time = elapsed(x.ended.unwrap_or_else(Instant::now) - x.started);
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let arrow = if x.expanded { "-" } else { "+" };
                                if ui.small_button(arrow).clicked() {
                                    x.expanded = !x.expanded;
                                }
                                ui.label(RichText::new(format!("#{}", x.id)).monospace().weak());
                                ui.label(RichText::new(short(&x.mission, 60)).strong());
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(state).size(11.0).color(color));
                                let place = match &x.host {
                                    Some(h) => format!("{h}:{}", x.cwd),
                                    None => crate::layout::tilde(&x.cwd),
                                };
                                ui.label(RichText::new(format!("{place} · {time} · {} comandos", x.records.len())).size(11.0).weak());
                            });
                            if let Some(cmd) = &x.handle.running {
                                ui.label(RichText::new(format!("corriendo: {}", short(cmd, 70))).size(11.0).monospace());
                            }
                            if let Some(what) = x.handle.pending_approve.clone() {
                                ui.label(RichText::new(what).monospace().size(12.0).color(DOT));
                                if let Some(d) = &x.handle.pending_diff {
                                    let d: String = d.lines().take(30).collect::<Vec<_>>().join("\n");
                                    ui.label(RichText::new(d).monospace().size(11.0));
                                }
                                ui.horizontal(|ui| {
                                    let labels = x.handle.pending_labels.clone();
                                    let l_ok = labels.as_ref().map_or("Aprobar", |l| l[0].as_str());
                                    if ui.button(l_ok).clicked() {
                                        acts.push(Act::Answer(i, AgentControl::Approve));
                                    }
                                    let all = if let Some(l) = labels.as_ref() {
                                        l[1].as_str()
                                    } else if x.handle.pending_session || x.handle.pending_diff.is_some() {
                                        "Aprobar todo"
                                    } else {
                                        "Aprobar sesión"
                                    };
                                    if ui
                                        .button(all)
                                        .on_hover_text("aprobar esto y lo mismo el resto de la misión")
                                        .clicked()
                                    {
                                        acts.push(Act::Answer(i, AgentControl::ApproveSession));
                                    }
                                    let l_no = labels.as_ref().map_or("Rechazar", |l| l[2].as_str());
                                    if ui.button(l_no).clicked() {
                                        acts.push(Act::Answer(i, AgentControl::Deny));
                                    }
                                });
                            }
                            if x.expanded {
                                for s in x.handle.steps.iter().rev().take(8).collect::<Vec<_>>().into_iter().rev() {
                                    let s = s.trim_start_matches('◆').trim_start();
                                    ui.label(RichText::new(short(s, 90)).size(11.0).weak());
                                }
                                if let Some(r) = x.records.last() {
                                    let tail: Vec<&str> = r.output.lines().rev().take(6).collect();
                                    let tail: Vec<&str> = tail.into_iter().rev().collect();
                                    ui.label(
                                        RichText::new(format!("$ {}  (exit {})", short(&r.cmd, 70), r.exit))
                                            .monospace()
                                            .size(11.0)
                                            .color(if r.exit == 0 { EXIT_OK } else { EXIT_ERR }),
                                    );
                                    if !tail.is_empty() {
                                        ui.label(RichText::new(tail.join("\n")).monospace().size(11.0));
                                    }
                                }
                                if let Some((_, s)) = &x.summary {
                                    ui.label(RichText::new(short(s, 120)).size(12.0));
                                }
                                if let Some(path) = &x.report_path {
                                    if ui.small_button("ver reporte").clicked() {
                                        acts.push(Act::OpenReport(path.clone()));
                                    }
                                }
                                for (i, r) in x.handle.subagent_reports.iter().enumerate() {
                                    if let Some(path) = &r.report_path {
                                        let label = format!(
                                            "{} subagente {}: {}",
                                            if r.ok { "▸" } else { "⚠" },
                                            i + 1,
                                            short(&r.target, 40)
                                        );
                                        if ui.small_button(label).clicked() {
                                            acts.push(Act::OpenReport(path.clone()));
                                        }
                                    }
                                }
                            }
                            ui.horizontal(|ui| {
                                if x.summary.is_none() {
                                    if ui.small_button("detener").clicked() {
                                        acts.push(Act::Abort(i));
                                    }
                                } else if ui.small_button("quitar").clicked() {
                                    acts.push(Act::Remove(i));
                                }
                                if !x.records.is_empty()
                                    && ui
                                        .small_button("a una pestaña")
                                        .on_hover_text("abrir sus comandos como bloques en una pestaña nueva")
                                        .clicked()
                                {
                                    acts.push(Act::ToTab(i));
                                }
                            });
                        });
                        ui.add_space(4.0);
                    }
                });
            });
        if !open {
            self.agents.open = false;
        }
        for id in fields {
            self.register_field(id);
        }
        for act in acts {
            match act {
                Act::HostChanged => {
                    self.agents.cwd = if self.agents.host.trim().is_empty() {
                        crate::layout::tilde(&self.sessions[self.active].term.cwd)
                    } else {
                        "~".into()
                    };
                }
                Act::UseHere => {
                    self.agents.cwd = crate::layout::tilde(&self.sessions[self.active].term.cwd);
                }
                Act::Launch => {
                    let a = &self.agents;
                    let mission = a.mission.trim().to_string();
                    let host = a.host.trim().to_string();
                    let host = (!host.is_empty()).then_some(host);
                    let cwd = if a.cwd.trim().is_empty() {
                        if host.is_some() {
                            "~".into()
                        } else {
                            self.sessions[self.active].term.cwd.clone()
                        }
                    } else {
                        a.cwd.trim().to_string()
                    };
                    let r = self.launch_bg(&mission, &cwd, host);
                    let a = &mut self.agents;
                    match r {
                        Ok(()) => {
                            a.mission.clear();
                            a.msg = Some((true, "lanzado".into()));
                        }
                        Err(e) => a.msg = Some((false, e)),
                    }
                }
                Act::Answer(i, c) => {
                    if let Some(x) = self.agents.list.get_mut(i) {
                        x.handle.answer(c);
                    }
                }
                Act::Abort(i) => {
                    if let Some(x) = self.agents.list.get_mut(i) {
                        x.handle.abort();
                    }
                }
                Act::Remove(i) => {
                    if i < self.agents.list.len() {
                        self.agents.list.remove(i);
                    }
                }
                Act::ClearDone => self.agents.list.retain(|x| x.summary.is_none()),
                Act::ToTab(i) => self.bg_to_tab(i),
                Act::OpenReport(path) => self.open_report(path),
            }
        }
    }

    /// Abre en una pestaña nueva lo que hizo un agente, como bloques.
    fn bg_to_tab(&mut self, i: usize) {
        let Some(x) = self.agents.list.get(i) else {
            return;
        };
        let records = x.records.clone();
        let local = x.host.is_none().then(|| crate::layout::resolve_dir(&x.cwd));
        let Some(idx) = self.new_session_in(local) else {
            return;
        };
        self.tabs.push(super::Tab {
            panes: vec![idx],
            dir: super::SplitDir::Right,
            focus: 0,
            color: None,
        });
        self.focus_session(idx);
        let s = &mut self.sessions[idx];
        for r in &records {
            s.term.push_agent_block(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_de_ssh_config() {
        let cfg = "Host *\n  User x\nHost srvb srvz\n  HostName 1.2.3.4\nhost=pi\nMatch all\nHost *.lan gpu\n";
        assert_eq!(parse_hosts(cfg), vec!["srvb", "srvz", "pi", "gpu"]);
    }

    #[test]
    fn duraciones() {
        assert_eq!(elapsed(std::time::Duration::from_secs(42)), "42s");
        assert_eq!(elapsed(std::time::Duration::from_secs(125)), "2m05s");
        assert_eq!(elapsed(std::time::Duration::from_secs(3725)), "1h02m");
    }
}
