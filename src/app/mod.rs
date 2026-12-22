//! UI: pestañas, bloques, barra de estado en "pill" e IA
//! INLINE (sin modal): al presionar Enter la app decide si lo que
//! escribiste es un comando zsh o una instrucción en lenguaje natural;
//! en el segundo caso consulta al modelo y muestra la sugerencia dentro
//! del terminal, con ⏎ ejecutar / e editar / esc cancelar.
//!
//! Organización:
//! - `mod.rs`: estado (sesiones, app), bomba de eventos y el `update`.
//! - `input.rs`: teclado → `Action`s (se aplican al final del frame).
//! - `ai_ui.rs`: IA inline y harness (lógica + render).
//! - `tabs.rs`: pestañas.
//! - `settings.rs`: ventana de configuración (⌘,).
//! - `render.rs`: bloques, pantalla alternativa, barra de estado.
//! - `selection.rs`: selección y copiado.

mod agents_ui;
mod ai_ui;
mod appearance;
mod bookmarks;
mod chat;
mod drive_ui;
mod editor;
mod files_ui;
mod find;
mod icons;
mod input;
mod layouts;
mod markdown;
mod mcp_ui;
mod palette;
mod render;
mod report_ui;
mod review;
mod selection;
mod settings;
mod tabs;
mod voice_ui;
pub mod window;

use eframe::egui::{self, Color32, FontId, Pos2};
use eframe::CreationContext;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

use crate::agent::{self, Notify};
use crate::blocks::{Block, Terminal};
use crate::pty::{self, Pty};
use crate::term::Screen;

use selection::{SelGranularity, SelPt, SelRange};
use settings::SettingsUi;

const FONT_SIZE: f32 = 14.0;
/// Un comando que dura más que esto avisa al terminar si la ventana no
/// tiene el foco (rebote del icono en el Dock).
const LONG_CMD_SECS: f64 = 10.0;
const TABS_H: f32 = 32.0;
const STATUS_H: f32 = 32.0;
/// Márgenes horizontales que se comen columnas: panel central (6+6),
/// marco del bloque (6+6) y la barra de scroll.
const H_CHROME: f32 = 6.0 * 2.0 + 6.0 * 2.0 + 12.0;

/// Fondo uniforme de TODA la ventana: lo pintan los paneles contenedores.
/// Con un solo color hasta el borde, el recorte de esquinas del SO nunca
/// genera escalones de color.
fn window_bg() -> Color32 {
    crate::theme::window_bg()
}
/// Superficies flotantes (pills): tabs, barra de estado, headers de bloque.
fn pill_bg() -> Color32 {
    crate::theme::current().pill_bg
}
fn tab_active_bg() -> Color32 {
    crate::theme::current().tab_active_bg
}
const EXIT_OK: Color32 = Color32::from_rgb(35, 209, 139);
const EXIT_ERR: Color32 = Color32::from_rgb(241, 76, 76);
const DOT: Color32 = Color32::from_rgb(250, 190, 80);

// ---------------------------------------------------------------- sesiones

#[derive(Clone, Debug)]
pub enum AiFlow {
    Waiting,
    /// Sugerencia lista: (comando, explicación)
    Ready(String, String),
    Error(String),
}

pub struct AiPending {
    pub query: String,
    pub flow: AiFlow,
}

/// Respuesta del one-shot: (comando, explicación) o error.
type AiResult = Result<(String, String), String>;

/// Hacia dónde se divide una pestaña.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SplitDir {
    /// Paneles lado a lado.
    Right,
    /// Paneles uno encima del otro.
    Down,
}

/// Una pestaña: uno o varios paneles (sesiones), todos en una dirección.
pub(super) struct Tab {
    /// Índices en `YaatApp::sessions`.
    pub panes: Vec<usize>,
    pub dir: SplitDir,
    /// Panel enfocado (índice en `panes`).
    pub focus: usize,
    /// Color elegido (clic derecho en la pestaña); id de `TAB_COLORS`.
    pub color: Option<String>,
}

static NEXT_SESSION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Resultado del hilo que pide la sugerencia proactiva al modelo.
type ProactiveResult = Result<Option<(String, String)>, String>;

/// Sugerencia proactiva de IA para el próximo comando (se muestra como
/// texto fantasma en el prompt; se acepta con → o ⌃E).
#[derive(Clone, Debug)]
pub struct Proactive {
    pub cmd: String,
    pub why: String,
    pub block_id: u64,
}

pub struct Session {
    /// Id estable (para el scroll de cada panel).
    uid: u64,
    /// Alto del contenido de bloques del frame anterior (prompt abajo).
    content_h: f32,
    pub pty: Pty,
    pub term: Terminal,
    pub parser: vte::Parser,
    /// Hubo salida nueva mientras la pestaña no estaba activa.
    pub has_new: bool,
    /// Quedan bytes del PTY por procesar tras el presupuesto de este frame.
    pty_backlog: bool,
    /// Flujo IA inline activo en esta sesión.
    pub ai: Option<AiPending>,
    /// Canal del request IA en vuelo DE ESTA sesión (antes había uno solo
    /// para toda la app y una segunda pestaña dejaba colgada a la primera).
    ai_rx: Option<Receiver<AiResult>>,
    /// Modo IA (⌘K): lo que se escriba va a la IA al presionar Enter.
    pub ai_mode: bool,
    /// Sugerencia proactiva pendiente para el prompt (config `proactive`).
    pub proactive: Option<Proactive>,
    /// Petición de sugerencia proactiva en vuelo.
    proactive_rx: Option<Receiver<ProactiveResult>>,
    /// Bloque tras el que se pidió la sugerencia (para descartar si cambia).
    proactive_for_block: Option<u64>,
    /// Harness: agente corriendo en esta sesión (⌘⇧K).
    pub agent: Option<agent::AgentHandle>,
    /// Alturas medidas por bloque: (id, líneas) -> alto. Permite saltarse
    /// el layout de los bloques fuera de la vista.
    heights: HashMap<u64, (usize, f32)>,
    /// Editor de input propio (activo mientras el shell está en el prompt).
    editor: editor::InputEditor,
    /// Exit del último comando que terminó mientras la pestaña no se veía
    /// (punto verde/rojo en la pestaña).
    bg_exit: Option<i32>,
}

impl Session {
    fn new(
        cols: u16,
        rows: u16,
        notify: Notify,
        cwd: Option<std::path::PathBuf>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            uid: NEXT_SESSION_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            content_h: 0.0,
            pty: pty::spawn_zsh_in(cols, rows, Some(notify), cwd)?,
            term: Terminal::new(cols as usize, rows as usize),
            parser: vte::Parser::new(),
            has_new: false,
            pty_backlog: false,
            ai: None,
            ai_rx: None,
            ai_mode: false,
            proactive: None,
            proactive_rx: None,
            proactive_for_block: None,
            agent: None,
            heights: HashMap::new(),
            bg_exit: None,
            editor: editor::InputEditor::default(),
        })
    }

    fn title(&self) -> String {
        let cwd = &self.term.cwd;
        if cwd == "~" {
            return "zsh".into();
        }
        std::path::Path::new(cwd)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "zsh".into())
    }

    /// Procesa la salida pendiente. Devuelve (exit, duración) si terminó
    /// un comando. Con salidas gigantes trabaja por presupuesto (bytes/tiempo)
    /// por frame y deja el resto para el siguiente, para no congelar la UI.
    fn drain(&mut self, is_active: bool) -> (Option<crate::blocks::Finished>, bool) {
        const MAX_BYTES: usize = 256 * 1024;
        const MAX_MS: u64 = 6;
        let start = std::time::Instant::now();
        let mut budget = MAX_BYTES;
        let mut backlog = false;
        let mut got = false;
        while let Ok(bytes) = self.pty.rx.try_recv() {
            got = true;
            let n = bytes.len();
            self.term.feed(&mut self.parser, &bytes);
            if !is_active {
                self.has_new = true;
            }
            budget = budget.saturating_sub(n);
            if budget == 0 || start.elapsed() >= Duration::from_millis(MAX_MS) {
                backlog = true;
                break;
            }
        }
        self.pty_backlog = backlog;
        // respuestas a consultas del programa (posición del cursor…)
        if !self.term.replies.is_empty() {
            let r = std::mem::take(&mut self.term.replies);
            self.pty.write(&r);
        }
        let fin = self.term.finished.take();
        if let (Some(f), false) = (&fin, is_active) {
            self.bg_exit = Some(f.exit);
        }
        (fin, got)
    }

    /// ¿Hay algo en curso que muestre tiempo o estado (para redibujar)?
    fn busy(&self) -> bool {
        self.ai_rx.is_some()
            || self.agent.as_ref().is_some_and(|a| !a.done)
            || self.term.phase == crate::blocks::Phase::Output
            || self.pty_backlog
    }

    /// Cierre ordenado: parar el agente (deja de gastar tokens) y el shell.
    fn shutdown(&mut self) {
        if let Some(a) = self.agent.as_mut() {
            a.abort();
        }
        self.agent = None;
        self.pty.kill();
    }
}

// ---------------------------------------------------------------- app

pub struct YaatApp {
    ctx: egui::Context,
    sessions: Vec<Session>,
    /// Sesión enfocada (la que recibe el teclado).
    active: usize,
    /// Pestañas (cada una con sus paneles) y la visible.
    tabs: Vec<Tab>,
    active_tab: usize,
    cell_w: f32,
    line_h: f32,
    cols: usize,
    rows: usize,
    font_id: FontId,
    /// Líneas visibles del frame (selección de texto / copiar).
    hit_lines: RefCell<Vec<selection::HitLine>>,
    hit_counter: RefCell<u64>,
    group_counter: RefCell<u64>,
    /// Selección activa (celda a celda) y estado del drag.
    sel: Option<SelRange>,
    sel_drag_anchor: Option<SelPt>,
    sel_drag_active: bool,
    /// Ventana de configuración (⌘,).
    settings: SettingsUi,
    /// Multi-clic: contador, momento/pos del último clic y granularidad.
    click_count: u8,
    last_click: Option<(f64, Pos2)>,
    sel_granularity: SelGranularity,
    /// Alto útil del panel central (para calcular las filas del PTY).
    central_h: f32,
    /// Apariencia aplicada (tema, fuente…) para detectar cambios.
    appearance: Option<appearance::Applied>,

    /// Buscar en la salida (⌘F) y su resaltado por línea.
    find: Option<find::Find>,
    find_hl: RefCell<find::Highlights>,
    /// Bloque/pantalla que se está dibujando (para resaltar coincidencias).
    render_target: std::cell::Cell<Option<(u64, u8)>>,
    /// Paleta de comandos (⌘P).
    palette: Option<palette::Palette>,
    /// Panel de chat (⌘J).
    chat: chat::ChatUi,
    /// Panel de revisión de cambios (⌘⇧G).
    review: review::ReviewUi,
    /// Dictado y lectura en voz alta.
    voice: voice_ui::VoiceUi,
    /// Biblioteca (workflows, notebooks, prompts, entornos, equipo).
    drive: drive_ui::DriveUi,
    /// Árbol de archivos y editor de código (⌘⇧O).
    files: files_ui::FilesUi,
    agents: agents_ui::AgentsUi,
    /// Panel con el reporte Markdown del agente.
    report: report_ui::ReportUi,
    global_key: window::GlobalKey,
    /// Campos de texto de los paneles laterales (este frame y el anterior):
    /// pueden tener el foco del teclado.
    panel_fields: RefCell<Vec<egui::Id>>,
    panel_fields_prev: Vec<egui::Id>,
    /// Atajos efectivos (texto de la config del que salen, mapa).
    keymap: (String, crate::keymap::Keymap),
    /// Eventos de teclado del frame, copiados antes de que egui los vea.
    raw_events: Vec<egui::Event>,
    /// Última vez (reloj de egui) que se guardó la sesión en disco.
    last_session_saved: f64,
    /// Teclas del editor de input en este frame (egui no las ve).
    editor_keys: Vec<editor::EditorKey>,
    /// Comandos únicos del historial (↑/↓ y sugerencias), del más viejo al
    /// más reciente.
    history: Vec<String>,
    /// Historial enriquecido (exit, carpeta, fecha) para la búsqueda ⌃R.
    rich_history: Vec<crate::history::HistEntry>,
    /// Aviso temporal en la barra de estado (mensaje, momento).
    toast: Option<(String, f64)>,
    /// Acciones pedidas desde botones de bloques (se aplican tras el render).
    block_actions: RefCell<Vec<BlockAction>>,
    /// Bloque enfocado con ⌘↑/⌘↓ (resaltado) y si hay que llevar el scroll.
    focused_block: Option<u64>,
    scroll_to_focused: bool,
    /// Confirmación de cierre de una pestaña ocupada: (índice, momento).
    confirm_close: Option<(usize, f64)>,
}

/// Botones del pie de un bloque.
#[derive(Clone, Debug)]
pub(super) enum BlockAction {
    ToggleCollapse(u64),
    Rerun(String),
    /// Pedir a la IA el comando corregido: (comando, exit, cola de salida).
    Fix(String, i32, String),
    OpenSettings,
    /// Interruptor del modo automático del agente (barra de estado).
    ToggleAutoMode,
    ToggleBookmark(u64),
    Share(u64),
    AttachToChat(u64),
}

impl YaatApp {
    /// `Err` (en vez de panic) si no se pudo lanzar zsh en el PTY (p. ej.
    /// no hay zsh instalado): antes un `.expect()` aquí tumbaba la app sin
    /// ningún mensaje para quien la abre.
    pub fn new(cc: &CreationContext) -> Result<Self, String> {
        let ctx = cc.egui_ctx.clone();
        let first = Session::new(100, 30, Self::notifier(&ctx), window::args().cwd.clone())
            .map_err(|e| format!("no se pudo lanzar zsh en el PTY: {e}"))?;
        let rich_history = crate::history::load();
        let history = crate::history::unique_commands(&rich_history);
        crate::complete::warm_up();
        let mut app = Self {
            ctx,
            sessions: vec![first],
            active: 0,
            tabs: vec![Tab {
                panes: vec![0],
                dir: SplitDir::Right,
                focus: 0,
                color: None,
            }],
            active_tab: 0,
            cell_w: 8.4,
            line_h: 18.7,
            cols: 100,
            rows: 30,
            font_id: FontId::monospace(FONT_SIZE),
            hit_lines: RefCell::new(Vec::new()),
            hit_counter: RefCell::new(0),
            group_counter: RefCell::new(0),
            sel: None,
            sel_drag_anchor: None,
            sel_drag_active: false,
            settings: SettingsUi::closed(),
            click_count: 0,
            last_click: None,
            sel_granularity: SelGranularity::Chars,
            toast: None,
            raw_events: Vec::new(),
            last_session_saved: 0.0,
            find: None,
            find_hl: RefCell::new(HashMap::new()),
            render_target: std::cell::Cell::new(None),
            palette: None,
            central_h: 0.0,
            appearance: None,
            editor_keys: Vec::new(),
            history,
            rich_history,
            block_actions: RefCell::new(Vec::new()),
            focused_block: None,
            scroll_to_focused: false,
            confirm_close: None,
            keymap: (String::new(), crate::keymap::Keymap::from_overrides("")),
            chat: chat::ChatUi::default(),
            review: review::ReviewUi::default(),
            voice: voice_ui::VoiceUi::default(),
            drive: drive_ui::DriveUi::default(),
            files: files_ui::FilesUi::default(),
            agents: agents_ui::AgentsUi::default(),
            report: report_ui::ReportUi::default(),
            global_key: window::GlobalKey::default(),
            panel_fields: RefCell::new(Vec::new()),
            panel_fields_prev: Vec::new(),
        };
        app.apply_startup_layout();
        Ok(app)
    }

    /// Un campo de texto de un panel lateral (chat, revisión) se dibujó.
    fn register_field(&self, id: egui::Id) {
        self.panel_fields.borrow_mut().push(id);
    }

    /// ¿El foco está en un campo de un panel lateral?
    fn panel_focused(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.focused()).is_some_and(|id| {
            self.panel_fields_prev.contains(&id) || self.panel_fields.borrow().contains(&id)
        })
    }

    /// El mapa de atajos de la config (se rehace solo si cambió).
    fn keymap(&mut self) -> &crate::keymap::Keymap {
        let keys = crate::config::get().keys;
        if self.keymap.0 != keys {
            self.keymap = (keys.clone(), crate::keymap::Keymap::from_overrides(&keys));
        }
        &self.keymap.1
    }

    /// Registra un comando terminado en el historial (memoria + archivo).
    fn record_history(&mut self, f: &crate::blocks::Finished) {
        self.review.stale = true;
        let cmd = f.cmd.trim();
        if cmd.is_empty() {
            return;
        }
        let e = crate::history::HistEntry {
            cmd: cmd.to_string(),
            exit: Some(f.exit),
            cwd: Some(f.cwd.clone()),
            ts: Some(crate::history::now_secs()),
            dur: Some(f.duration),
        };
        crate::history::append(&e);
        self.rich_history.push(e);
        if self.rich_history.len() > crate::history::MAX_ENTRIES {
            self.rich_history.remove(0);
        }
        self.push_history(cmd.to_string());
    }

    /// Callback para hilos (PTY, IA, agente): pide un repintado.
    fn notifier(ctx: &egui::Context) -> Notify {
        let ctx = ctx.clone();
        Arc::new(move || ctx.request_repaint())
    }

    // ------------------------------------------------------ bomba de eventos

    fn drain_all(&mut self) {
        let focused = self.ctx.input(|i| i.viewport().focused).unwrap_or(true);
        for i in 0..self.sessions.len() {
            // visible = está en la pestaña que se ve
            let is_active = self.tabs[self.active_tab].panes.contains(&i);
            let (fin, got) = self.sessions[i].drain(is_active);
            self.editor_sync_tab(i, got);
            // comando largo terminado con la ventana en segundo plano:
            // rebote del icono (macOS) / urgencia (Linux)
            if let Some(f) = fin {
                // historial enriquecido: comando + exit + carpeta + duración
                self.record_history(&f);
                if i == self.active && crate::config::get().proactive {
                    self.proactive_request(i);
                }
                if f.duration >= LONG_CMD_SECS && !focused {
                    self.ctx
                        .send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Informational,
                        ));
                }
            }
            // OSC 52: el programa (vim, tmux…) pidió copiar algo
            if let Some(text) = self.sessions[i].term.clipboard.take() {
                self.ctx.copy_text(text);
            }
            self.pump_agent(i);
            self.pump_ai(i);
            self.pump_proactive(i);
        }
        if self.sessions.iter().any(|s| s.pty_backlog) {
            // sigue habiendo salida pendiente: siguiente frame inmediato
            self.ctx.request_repaint();
        }
    }

    /// Respuesta del one-shot de la sesión `idx`.
    fn pump_ai(&mut self, idx: usize) {
        let result = match self.sessions[idx].ai_rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(r)) => r,
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                Err("la consulta terminó sin respuesta".into())
            }
            _ => return,
        };
        self.sessions[idx].ai_rx = None;
        match result {
            Ok((cmd, exp)) if cmd.is_empty() && exp.starts_with(crate::provider::DELEGATE_MARK) => {
                // tarea pesada o de varios pasos: la toma el agente (mide,
                // informa el avance y presenta el resultado)
                if idx == self.active {
                    self.show_toast("tarea de varios pasos: la toma el agente".into());
                    self.launch_agent();
                } else if let Some(ai) = &mut self.sessions[idx].ai {
                    ai.flow = AiFlow::Error("tarea de varios pasos: usa ⌘⇧K para el agente".into());
                }
            }
            Ok((cmd, exp)) => {
                // Sugerencia de solo lectura (o cualquiera no destructiva en
                // modo automático) con el prompt libre: se ejecuta sola. Todo
                // lo demás pide confirmación inline.
                let in_prompt = self.sessions[idx].term.open_prompt();
                // En modo automático también se ejecuta lo que no es destructivo
                // (solo se pregunta antes de borrar).
                let auto = crate::config::get().agent_auto && !crate::ai::is_destructive(&cmd);
                if in_prompt && (crate::ai::is_read_only(&cmd) || auto) {
                    self.run_ai_suggestion(idx, &cmd, true);
                } else if let Some(ai) = &mut self.sessions[idx].ai {
                    ai.flow = AiFlow::Ready(cmd, exp);
                }
            }
            Err(e) => {
                if let Some(ai) = &mut self.sessions[idx].ai {
                    ai.flow = AiFlow::Error(e);
                }
            }
        }
    }

    /// Contexto compacto de los últimos bloques terminados para que el
    /// modelo proponga un próximo comando.
    fn proactive_request(&mut self, idx: usize) {
        let Some((block_id, context)) = proactive_context(&self.sessions[idx].term) else {
            return;
        };
        let (tx, rx) = channel();
        let s = &mut self.sessions[idx];
        s.proactive = None;
        s.proactive_rx = Some(rx);
        s.proactive_for_block = Some(block_id);
        let notify = Self::notifier(&self.ctx);
        std::thread::spawn(move || {
            let r = crate::provider::proactive_suggestion(&context);
            let _ = tx.send(r);
            notify();
        });
    }

    /// Recoge la sugerencia proactiva si llegó y sigue siendo válida.
    fn pump_proactive(&mut self, idx: usize) {
        let Some(rx) = self.sessions[idx].proactive_rx.as_ref() else {
            return;
        };
        let got = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.sessions[idx].proactive_rx = None;
                return;
            }
        };
        self.sessions[idx].proactive_rx = None;
        let Ok(Some((cmd, why))) = got else {
            return;
        };
        let s = &mut self.sessions[idx];
        let last = s
            .term
            .blocks
            .iter()
            .rev()
            .find(|b| b.exit.is_some())
            .map(|b| b.id);
        let ready = s.term.open_prompt()
            && s.ai.is_none()
            && !s.ai_mode
            && s.agent.as_ref().map_or(true, |a| a.done)
            && s.editor.text.trim().is_empty()
            && last == s.proactive_for_block
            && !cmd.trim().is_empty();
        if !ready {
            return;
        }
        s.proactive = Some(Proactive {
            cmd: cmd.clone(),
            why,
            block_id: last.unwrap_or(0),
        });
        if idx == self.active {
            self.show_toast(format!("sugerencia: {cmd} · → o ⌃E para aceptar"));
        }
    }

    /// Bomba del harness: eventos del hilo del agente.
    fn pump_agent(&mut self, idx: usize) {
        struct AgentFinal {
            mission: String,
            cwd: String,
            summary: String,
            steps: Vec<String>,
            subagents: Vec<agent::SubagentReport>,
        }
        let mut speak: Option<String> = None;
        let mut report: Option<AgentFinal> = None;
        loop {
            let s = &mut self.sessions[idx];
            let Some(a) = s.agent.as_mut() else { return };
            let ev = match a.events.try_recv() {
                Ok(ev) => ev,
                Err(_) => break,
            };
            match a.apply(ev) {
                agent::Applied::Cmd(rec) => {
                    self.review.stale = true;
                    s.term.push_agent_block(&rec);
                    if idx != self.active {
                        s.has_new = true;
                    }
                }
                agent::Applied::Done(summary) => {
                    speak = Some(summary.clone());
                    if report_ui::reportable(&summary) {
                        report = Some(AgentFinal {
                            mission: a.mission.clone(),
                            cwd: a.cwd.clone(),
                            summary,
                            steps: a.steps.clone(),
                            subagents: a.subagent_reports.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(r) = report {
            let open = idx == self.active;
            let draft = report_ui::ReportDraft {
                mission: &r.mission,
                cwd: &r.cwd,
                ok: true,
                summary: &r.summary,
                steps: &r.steps,
                subagents: &r.subagents,
            };
            if let Some(path) = self.finish_agent_report(draft, open) {
                if let Some(a) = self.sessions[idx].agent.as_mut() {
                    a.report_path = Some(path);
                }
            }
        }
        if let Some(s) = speak {
            self.speak_if_enabled(&s);
        }
    }

    /// Botones de los bloques (plegar, reejecutar, arreglar con IA).
    fn apply_block_actions(&mut self) {
        let actions: Vec<BlockAction> = self.block_actions.borrow_mut().drain(..).collect();
        for a in actions {
            match a {
                BlockAction::ToggleBookmark(id) => self.toggle_bookmark(Some(id)),
                BlockAction::Share(id) => self.share_block(id),
                BlockAction::AttachToChat(id) => self.chat_attach_block(Some(id)),
                BlockAction::ToggleAutoMode => {
                    // con la configuración abierta el borrador manda
                    if !self.settings.open {
                        let mut c = crate::config::get();
                        c.agent_auto = !c.agent_auto;
                        let on = c.agent_auto;
                        match crate::config::save(c) {
                            Ok(_) => self.show_toast(if on {
                                "modo automático activado (aplica a la próxima misión)".into()
                            } else {
                                "modo automático desactivado: el agente pedirá aprobación".into()
                            }),
                            Err(e) => self.show_toast(e),
                        }
                    }
                }
                BlockAction::OpenSettings => {
                    if !self.settings.open {
                        self.open_settings();
                    }
                }
                BlockAction::ToggleCollapse(id) => {
                    let s = &mut self.sessions[self.active];
                    if let Some(b) = s.term.blocks.iter_mut().find(|b| b.id == id) {
                        b.collapsed = !b.collapsed;
                    }
                }
                BlockAction::Rerun(cmd) => {
                    let s = &self.sessions[self.active];
                    if s.term.open_prompt() && s.ai.is_none() {
                        self.run_ai_suggestion(self.active, &cmd, true);
                    } else {
                        self.show_toast("espera a que el prompt esté libre para reejecutar".into());
                    }
                }
                BlockAction::Fix(cmd, exit, tail) => {
                    if self.sessions[self.active].ai.is_some() {
                        continue;
                    }
                    let secrets =
                        crate::secrets::all_secrets(&crate::config::get(), &self.drive.lib.envs);
                    let tail = crate::secrets::redact(&tail, &secrets);
                    let query = format!(
                        "Este comando falló con exit {exit}: {cmd}\n\
                         Últimas líneas de su salida:\n{tail}\n\
                         Propón el comando corregido que logre lo que se intentaba."
                    );
                    self.begin_ai(query);
                    if let Some(ai) = self.sessions[self.active].ai.as_mut() {
                        ai.query = format!("arreglar: {cmd}");
                    }
                }
            }
        }
    }

    fn show_toast(&mut self, msg: String) {
        let now = self.ctx.input(|i| i.time);
        self.toast = Some((msg, now));
    }
}

/// Contexto para la sugerencia proactiva: cwd y los últimos bloques
/// terminados con su comando, exit y cola de la salida.
fn proactive_context(term: &crate::blocks::Terminal) -> Option<(u64, String)> {
    let done: Vec<&crate::blocks::Block> =
        term.blocks.iter().filter(|b| b.exit.is_some()).collect();
    let last = *done.last()?;
    let cwd = if last.cwd.trim().is_empty() {
        term.cwd.clone()
    } else {
        last.cwd.clone()
    };
    let start = done.len().saturating_sub(4);
    let mut ctx = format!("Directorio actual: {cwd}\n\nÚltimos comandos:\n");
    for b in &done[start..] {
        let cmd = b.command_text();
        if cmd.trim().is_empty() {
            continue;
        }
        ctx.push_str(&format!("$ {cmd}\n(exit {})\n", b.exit.unwrap_or(-1)));
        let tail = screen_tail_text(&b.output, 800);
        if !tail.trim().is_empty() {
            ctx.push_str(tail.trim_end());
            ctx.push('\n');
        }
        ctx.push('\n');
    }
    if ctx.len() > 6000 {
        crate::text::truncate_chars(&mut ctx, 6000);
        ctx.push_str("\n…(recortado)");
    }
    Some((last.id, ctx))
}

/// Últimas `max_chars` letras de una pantalla sin construir su texto entero
/// (para el contexto de sugerencias proactivas en salidas gigantes).
fn screen_tail_text(screen: &Screen, max_chars: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut total = 0usize;
    for line in screen.lines.iter().rev() {
        let s: String = line
            .iter()
            .filter(|c| c.ch != crate::term::WIDE_TAIL)
            .map(|c| c.ch)
            .collect();
        let s = s.trim_end().to_string();
        if s.is_empty() && lines.is_empty() {
            continue;
        }
        total += s.chars().count() + 1;
        lines.push(s);
        if total > max_chars {
            break;
        }
    }
    lines.reverse();
    let mut out = lines.join("\n");
    let n = out.chars().count();
    if n > max_chars {
        out = out.chars().skip(n - max_chars).collect();
    }
    out
}

/// Texto plano de una pantalla (para copiar).
fn block_text(screen: &Screen) -> String {
    screen.plain_text()
}

/// Texto de la salida de un bloque (usado por el smoke test).
pub fn block_text_of_output(block: &Block) -> String {
    block_text(&block.output)
}

fn paint_diamond(ui: &egui::Ui, c: Pos2, r: f32, color: Color32) {
    let pts = vec![
        Pos2::new(c.x, c.y - r),
        Pos2::new(c.x + r, c.y),
        Pos2::new(c.x, c.y + r),
        Pos2::new(c.x - r, c.y),
    ];
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

impl eframe::App for YaatApp {
    /// Guarda las pestañas para la próxima vez (si está activado).
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_last_session();
    }

    /// Con opacidad < 1, el fondo de la ventana deja ver lo de atrás.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if crate::theme::opacity() < 0.999 {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            let c = crate::theme::current().window_bg;
            [
                c.r() as f32 / 255.0,
                c.g() as f32 / 255.0,
                c.b() as f32 / 255.0,
                1.0,
            ]
        }
    }

    /// Antes de que egui procese la entrada: guardamos todos los eventos
    /// para el terminal y le quitamos a egui Tab/Enter/Espacio, que usa
    /// para mover el foco y "presionar" botones (Tab para autocompletar
    /// saltaba de pestaña). Con la configuración abierta, egui los recibe.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.raw_events = raw_input.events.clone();
        // ⏎, Tab, ↑/↓ de historial, ⌃C… del editor: egui no las procesa
        self.editor_take_keys(ctx, &mut raw_input.events);
        self.code_rewrite_keys(ctx, &mut raw_input.events);
        // un campo de texto de un panel (editor de código, comentarios…)
        // necesita ⏎ y Tab; el chat los maneja aparte (⏎ envía)
        let panel_field = self.panel_focused(ctx) && !self.chat_focused(ctx);
        if !self.settings.open && !panel_field {
            raw_input.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Tab | egui::Key::Enter | egui::Key::Space,
                        ..
                    }
                )
            });
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_appearance(ctx);
        self.drain_all();

        self.panel_fields_prev = std::mem::take(&mut *self.panel_fields.borrow_mut());
        self.pump_chat();
        self.pump_voice();
        let now = ctx.input(|i| i.time);
        // la sesión también se guarda cada 20 s: si la app se cierra a la
        // fuerza (kill, apagón) las pestañas igual se recuperan
        if now - self.last_session_saved > 20.0 {
            self.last_session_saved = now;
            self.save_last_session();
        }
        self.drive_tick(now);
        self.files_tick(now);
        self.agents_tick();
        self.global_key_tick(ctx);
        self.chat_dropped_files(ctx);
        if self.review.open && self.review.stale {
            self.review.stale = false;
            self.review_refresh();
        }
        self.handle_input(ctx);
        self.editor_apply_keys(ctx);
        self.handle_resize(ctx);

        egui::TopBottomPanel::top("tabs")
            .frame(
                egui::Frame::default()
                    .fill(window_bg())
                    .inner_margin(egui::Margin::symmetric(6.0, 4.0)),
            )
            .show(ctx, |ui| self.render_tabs(ui));

        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::default()
                    .fill(window_bg())
                    .inner_margin(egui::Margin::symmetric(6.0, 5.0)),
            )
            .show(ctx, |ui| self.render_status(ui));

        // archivos (izquierda), editor, biblioteca, chat y revisión (derecha):
        // todos antes del panel central
        self.render_agents(ctx);
        self.render_files(ctx);
        self.render_drive(ctx);
        self.render_review(ctx);
        self.render_chat(ctx);
        self.render_report(ctx);

        let mut central_rect = egui::Rect::NOTHING;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(window_bg())
                    .inner_margin(egui::Margin::same(6.0)),
            )
            .show(ctx, |ui| {
                self.central_h = ui.available_height();
                central_rect = ui.max_rect();
                self.update_find();
                self.hit_lines.borrow_mut().clear();
                *self.hit_counter.borrow_mut() = 0;
                *self.group_counter.borrow_mut() = 0;
                self.render_panes(ui);
            });

        self.render_find(ctx, central_rect);
        self.render_palette(ctx, central_rect);
        self.handle_selection(ctx);
        self.apply_block_actions();
        self.render_settings(ctx);

        // Ningún widget se queda con el foco del teclado: si no, egui usa Tab
        // (autocompletar del shell) para pasar el foco a una pestaña y el
        // siguiente Enter la "presionaba", saltando de pestaña. Solo la
        // ventana de configuración necesita foco (sus campos de texto).
        if !self.settings.open {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    if id != editor::editor_id()
                        && id != editor::search_id()
                        && id != find::find_id()
                        && id != palette::palette_id()
                        && !self.panel_fields_prev.contains(&id)
                        && !self.panel_fields.borrow().contains(&id)
                    {
                        m.surrender_focus(id);
                    }
                }
            });
        }

        // Redibujado bajo demanda: el PTY, la IA y el agente avisan cuando
        // llega algo. Solo si hay un contador visible (duración de un
        // comando, "consultando…") refrescamos periódicamente.
        if self.drive.share.is_some() || self.drive_running() {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        if self.voice_busy() {
            // el indicador de nivel del micrófono se mueve
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
        if self.sessions.iter().any(Session::busy) || self.toast.is_some() || self.chat_waiting() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

#[cfg(test)]
mod output_perf_tests {
    use super::*;

    #[test]
    fn tail_de_pantalla_grande_solo_lee_el_final() {
        let mut screen = Screen::new(20);
        for i in 0..500 {
            for c in format!("linea {i}").chars() {
                screen.print(c);
            }
            screen.execute(b'\r');
            screen.execute(b'\n');
        }
        let tail = screen_tail_text(&screen, 30);
        assert!(tail.ends_with("linea 499"), "{tail:?}");
        assert!(tail.chars().count() <= 30);
        assert!(!tail.contains("linea 0"));
    }
}
