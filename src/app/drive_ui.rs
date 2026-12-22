//! Biblioteca (⌘⇧L): workflows, notebooks, prompts, entornos y equipo
//! (carpeta compartida y compartir la pestaña en vivo).

mod actions;
mod render;

use eframe::egui::{self, RichText};
use std::collections::{HashMap, VecDeque};

use super::{YaatApp, DOT, EXIT_ERR, EXIT_OK};
use crate::drive::{self, Cell, EnvSet, EnvVar, Library, Notebook, Place, Prompt, Workflow};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Tab {
    #[default]
    Workflows,
    Notebooks,
    Prompts,
    Envs,
    Team,
}

/// Qué se está rellenando: un workflow o un prompt con parámetros.
#[derive(Clone, PartialEq)]
enum FillKind {
    Workflow(usize),
    Prompt(usize, bool),
}

struct Fill {
    kind: FillKind,
    values: Vec<(String, String)>,
    quote: bool,
}

/// Ejecutar un notebook, celda por celda, en una sesión. Cada celda se
/// manda COMPLETA (como paste, con sus saltos de línea tal cual), no
/// línea por línea: partir por línea y descartar comentarios/vacías (como
/// se hacía antes) rompe `for`/`if`/heredocs, que dependen de esas líneas.
struct NbRun {
    session_uid: u64,
    /// (celda, su código completo) pendientes de correr.
    queue: VecDeque<(usize, String)>,
    /// Celda enviada, esperando a que termine (bloques antes de enviarla).
    waiting: Option<(usize, usize)>,
    /// El código de la última celda enviada (para decir dónde se detuvo).
    last_cell: String,
}

#[derive(Default)]
pub(super) struct DriveUi {
    pub open: bool,
    tab: Tab,
    pub lib: Library,
    search: String,
    msg: Option<(bool, String)>,
    fill: Option<Fill>,
    edit_wf: Option<(Option<(String, Place)>, Workflow)>,
    edit_prompt: Option<(Option<(String, Place)>, Prompt)>,
    edit_env: Option<(Option<(String, Place)>, EnvSet)>,
    /// Notebook abierto (índice) y, si se edita, su texto.
    nb: Option<usize>,
    nb_edit: Option<String>,
    nb_new: Option<(String, Place)>,
    /// Exit de cada celda ejecutada del notebook abierto.
    nb_status: HashMap<usize, i32>,
    nb_run: Option<NbRun>,
    team_input: Option<String>,
    confirm: Option<String>,
    /// Compartiendo: (servidor, uid de la sesión, último envío).
    pub share: Option<(crate::share::Share, u64, f64)>,
    share_lan: bool,
}

/// Lo que se pidió con un clic (se aplica después del dibujo).
enum Act {
    Reload,
    RunWorkflow(usize),
    FillDone(bool),
    EditWorkflow(Option<usize>),
    SaveWorkflow,
    Delete(&'static str, String, Place),
    OpenNotebook(usize),
    NewNotebook,
    SaveNotebook,
    RunCell(usize),
    RunAll,
    StopRun,
    InsertCell(usize),
    EditPrompt(Option<usize>),
    SavePrompt,
    UsePrompt(usize, bool),
    EditEnv(Option<usize>),
    SaveEnv,
    ApplyEnv(usize),
    SaveTeamDir,
    SyncTeam,
    StartShare,
    StopShare,
    /// Cerrar el formulario o editor abierto.
    Cancel,
    Close,
}

fn small(ui: &mut egui::Ui, s: &str) {
    ui.label(RichText::new(s).size(11.0).weak());
}

fn place_picker(ui: &mut egui::Ui, place: &mut Place, team_ok: bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("guardar en").size(11.0));
        ui.selectable_value(place, Place::Personal, "personal");
        ui.add_enabled_ui(team_ok, |ui| {
            ui.selectable_value(place, Place::Team, "equipo")
                .on_disabled_hover_text("configura la carpeta del equipo en la pestaña Equipo");
        });
    });
}

impl YaatApp {
    pub(super) fn toggle_drive(&mut self) {
        self.drive.open = !self.drive.open;
        if self.drive.open {
            self.drive.lib = drive::load();
        }
    }

    pub(super) fn open_drive_tab(&mut self, tab: Tab) {
        self.drive.open = true;
        self.drive.lib = drive::load();
        self.drive.tab = tab;
    }

    /// Abrir un elemento desde la paleta (workflow: su formulario; notebook:
    /// abrirlo; prompt: al chat).
    pub(super) fn drive_open_item(&mut self, tab: Tab, i: usize) {
        self.open_drive_tab(tab);
        match tab {
            Tab::Workflows => self.drive_apply(Act::RunWorkflow(i)),
            Tab::Notebooks => self.drive_apply(Act::OpenNotebook(i)),
            Tab::Prompts => self.drive_apply(Act::UsePrompt(i, false)),
            _ => {}
        }
    }

    /// Guardar el último comando terminado como workflow (desde la paleta).
    pub(super) fn workflow_from_last(&mut self) {
        let cmd = self.sessions[self.active]
            .term
            .blocks
            .iter()
            .rev()
            .find(|b| b.exit.is_some() && !b.command_text().trim().is_empty())
            .map(|b| b.command_text());
        let Some(cmd) = cmd else {
            self.show_toast("no hay ningún comando terminado para guardar".into());
            return;
        };
        let name: String = cmd.split_whitespace().take(3).collect::<Vec<_>>().join(" ");
        self.open_drive_tab(Tab::Workflows);
        self.drive.edit_wf = Some((None, Workflow::new(&name, &cmd, Place::Personal)));
    }

    /// Guardar la pestaña activa como notebook (comandos + salidas).
    pub(super) fn notebook_from_tab(&mut self) {
        let s = &self.sessions[self.active];
        let blocks: Vec<(String, String, Option<i32>)> = s
            .term
            .blocks
            .iter()
            .filter(|b| b.exit.is_some())
            .map(|b| (b.command_text(), b.output.plain_text(), b.exit))
            .collect();
        if blocks.is_empty() {
            self.show_toast("la pestaña no tiene comandos terminados".into());
            return;
        }
        let title = format!("Sesión en {}", crate::layout::tilde(&s.term.cwd));
        let text =
            drive::notebook_from_session(&title, &crate::layout::tilde(&s.term.cwd), &blocks);
        self.open_drive_tab(Tab::Notebooks);
        self.drive.nb = None;
        self.drive.nb_new = Some((title, Place::Personal));
        self.drive.nb_edit = Some(text);
    }

    /// Ejecuta (o inserta) un comando en la pestaña activa.
    fn drive_run(&mut self, cmd: &str, run: bool) {
        let idx = self.active;
        self.run_ai_suggestion(idx, cmd, run);
        if !run {
            self.ctx
                .memory_mut(|m| m.request_focus(super::editor::editor_id()));
        }
    }

    /// Notebook en ejecución y compartir: se llama cada frame.
    pub(super) fn drive_tick(&mut self, now: f64) {
        // compartir: mandar el estado de la pestaña cada medio segundo
        if let Some((share, uid, last)) = self.drive.share.as_mut() {
            if now - *last > 0.5 {
                *last = now;
                match self.sessions.iter().find(|s| s.uid == *uid) {
                    Some(s) => {
                        let secrets = crate::secrets::all_secrets(
                            &crate::config::get(),
                            &self.drive.lib.envs,
                        );
                        let blocks: Vec<crate::share::SharedBlock> = s
                            .term
                            .blocks
                            .iter()
                            .filter(|b| !b.command_text().trim().is_empty())
                            .map(|b| crate::share::SharedBlock {
                                cmd: b.command_text(),
                                output: b.output.plain_text(),
                                exit: b.exit,
                                cwd: b.cwd.clone(),
                            })
                            .collect();
                        share.update(crate::share::snapshot_json(&s.title(), &blocks, &secrets));
                    }
                    None => {
                        self.drive.share = None;
                        self.show_toast("se cerró la pestaña: dejé de compartir".into());
                    }
                }
            }
        }
        // notebook: siguiente línea cuando la anterior terminó
        let Some(run) = self.drive.nb_run.as_mut() else {
            return;
        };
        let Some(idx) = self.sessions.iter().position(|s| s.uid == run.session_uid) else {
            self.drive.nb_run = None;
            return;
        };
        let term = &self.sessions[idx].term;
        let at_prompt = term.open_prompt() && term.phase != crate::blocks::Phase::Output;
        if let Some((cell, before)) = run.waiting {
            if term.blocks.len() <= before || !at_prompt {
                return; // aún corre
            }
            let exit = term
                .blocks
                .iter()
                .rev()
                .find(|b| b.exit.is_some())
                .and_then(|b| b.exit)
                .unwrap_or(0);
            let prev = self.drive.nb_status.get(&cell).copied().unwrap_or(0);
            self.drive
                .nb_status
                .insert(cell, if prev != 0 { prev } else { exit });
            run.waiting = None;
            if exit != 0 {
                let cell = run.last_cell.lines().next().unwrap_or("").to_string();
                self.drive.nb_run = None;
                self.drive.msg = Some((false, format!("se detuvo en «{cell}…» (exit {exit})")));
                return;
            }
        }
        if !at_prompt {
            return;
        }
        match run.queue.pop_front() {
            Some((cell, code)) => {
                run.waiting = Some((cell, term.blocks.len()));
                run.last_cell = code.clone();
                let bracketed = term.bracketed();
                let s = &mut self.sessions[idx];
                s.pty.write(&super::editor::submit_bytes(&code, bracketed));
                s.editor.text.clear();
                s.editor.edited();
            }
            None => {
                self.drive.nb_run = None;
                self.drive.msg = Some((true, "notebook terminado".into()));
            }
        }
    }

    pub(super) fn drive_running(&self) -> bool {
        self.drive.nb_run.is_some()
    }

    pub(super) fn share_status(&self) -> Option<String> {
        self.drive.share.as_ref().map(|(s, _, _)| {
            if s.watched() {
                "compartiendo esta pestaña · alguien está mirando".into()
            } else {
                "compartiendo esta pestaña (solo lectura)".into()
            }
        })
    }

    fn start_share(&mut self) {
        match crate::share::Share::start(self.drive.share_lan) {
            Ok(s) => {
                let url = s.url();
                self.ctx.copy_text(url.clone());
                let uid = self.sessions[self.active].uid;
                self.drive.share = Some((s, uid, 0.0));
                self.drive.msg = Some((true, format!("enlace copiado: {url}")));
            }
            Err(e) => self.drive.msg = Some((false, e)),
        }
    }

    pub(super) fn stop_share(&mut self) {
        if self.drive.share.take().is_some() {
            self.show_toast("dejaste de compartir".into());
        }
    }

    /// Compartir la pestaña activa (desde la paleta).
    pub(super) fn share_active(&mut self) {
        self.open_drive_tab(Tab::Team);
        if self.drive.share.is_none() {
            self.drive.share_lan = true;
            self.start_share();
        }
    }
}
