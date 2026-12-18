//! UI: pestañas, bloques estilo Warp, barra de estado en "pill" e IA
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

mod ai_ui;
mod icons;
mod input;
mod render;
mod selection;
mod settings;
mod tabs;

use eframe::egui::{self, Color32, FontId, Pos2};
use eframe::CreationContext;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use crate::agent::{self, AgentEvent, Notify};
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
const WINDOW_BG: Color32 = Color32::from_rgb(13, 15, 20);
/// Superficies flotantes (pills): tabs, barra de estado, headers de bloque.
const PILL_BG: Color32 = Color32::from_rgb(24, 27, 34);
const TAB_ACTIVE_BG: Color32 = Color32::from_rgb(44, 48, 60);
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

pub struct Session {
    pub pty: Pty,
    pub term: Terminal,
    pub parser: vte::Parser,
    /// Hubo salida nueva mientras la pestaña no estaba activa.
    pub has_new: bool,
    /// Flujo IA inline activo en esta sesión.
    pub ai: Option<AiPending>,
    /// Canal del request IA en vuelo DE ESTA sesión (antes había uno solo
    /// para toda la app y una segunda pestaña dejaba colgada a la primera).
    ai_rx: Option<Receiver<AiResult>>,
    /// Modo IA (⌘K): lo que se escriba va a la IA al presionar Enter.
    pub ai_mode: bool,
    /// Harness: agente corriendo en esta sesión (⌘⇧K).
    pub agent: Option<agent::AgentHandle>,
    /// Alturas medidas por bloque: (id, líneas) -> alto. Permite saltarse
    /// el layout de los bloques fuera de la vista.
    heights: HashMap<u64, (usize, f32)>,
    /// Exit del último comando que terminó mientras la pestaña no se veía
    /// (punto verde/rojo en la pestaña).
    bg_exit: Option<i32>,
}

impl Session {
    fn new(cols: u16, rows: u16, notify: Notify) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            pty: pty::spawn_zsh(cols, rows, Some(notify))?,
            term: Terminal::new(cols as usize, rows as usize),
            parser: vte::Parser::new(),
            has_new: false,
            ai: None,
            ai_rx: None,
            ai_mode: false,
            agent: None,
            heights: HashMap::new(),
            bg_exit: None,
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
    /// un comando.
    fn drain(&mut self, is_active: bool) -> Option<(i32, f64)> {
        while let Ok(bytes) = self.pty.rx.try_recv() {
            self.term.feed(&mut self.parser, &bytes);
            if !is_active {
                self.has_new = true;
            }
        }
        let fin = self.term.finished.take();
        if let (Some((exit, _)), false) = (fin, is_active) {
            self.bg_exit = Some(exit);
        }
        fin
    }

    /// ¿Hay algo en curso que muestre tiempo o estado (para redibujar)?
    fn busy(&self) -> bool {
        self.ai_rx.is_some()
            || self.agent.as_ref().is_some_and(|a| !a.done)
            || self.term.phase == crate::blocks::Phase::Output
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
    active: usize,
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
    /// Eventos de teclado del frame, copiados antes de que egui los vea.
    raw_events: Vec<egui::Event>,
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
}

impl YaatApp {
    pub fn new(cc: &CreationContext) -> Self {
        let ctx = cc.egui_ctx.clone();
        let first =
            Session::new(100, 30, Self::notifier(&ctx)).expect("no se pudo lanzar zsh en el PTY");
        Self {
            ctx,
            sessions: vec![first],
            active: 0,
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
            block_actions: RefCell::new(Vec::new()),
            focused_block: None,
            scroll_to_focused: false,
            confirm_close: None,
        }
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
            let is_active = i == self.active;
            let fin = self.sessions[i].drain(is_active);
            // comando largo terminado con la ventana en segundo plano:
            // rebote del icono (macOS) / urgencia (Linux)
            if let Some((_, d)) = fin {
                if d >= LONG_CMD_SECS && !focused {
                    self.ctx
                        .send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Informational,
                        ));
                }
            }
            self.pump_agent(i);
            self.pump_ai(i);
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
            Ok((cmd, exp)) => {
                // Sugerencia de solo lectura con el prompt libre: se ejecuta
                // sola. Todo lo demás pide confirmación inline.
                let in_prompt = self.sessions[idx].term.open_prompt();
                if in_prompt && crate::ai::is_read_only(&cmd) {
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

    /// Bomba del harness: eventos del hilo del agente.
    fn pump_agent(&mut self, idx: usize) {
        loop {
            let s = &mut self.sessions[idx];
            let Some(a) = s.agent.as_mut() else { return };
            let ev = match a.events.try_recv() {
                Ok(ev) => ev,
                Err(_) => return,
            };
            match ev {
                AgentEvent::Step(text) => {
                    a.steps.push(text);
                    if a.steps.len() > 60 {
                        let excess = a.steps.len() - 60;
                        a.steps.drain(0..excess);
                    }
                }
                AgentEvent::NeedApproval(cmd) => a.pending_approve = Some(cmd),
                AgentEvent::Running(cmd) => a.running = Some(cmd),
                AgentEvent::CmdFinished(rec) => {
                    a.running = None;
                    s.term.push_agent_block(&rec);
                    if idx != self.active {
                        s.has_new = true;
                    }
                }
                AgentEvent::Done(summary) => {
                    a.done = true;
                    a.running = None;
                    a.steps.push(format!("◆ {summary}"));
                }
                AgentEvent::Error(e) => {
                    a.done = true;
                    a.running = None;
                    a.steps.push(format!("◆ error: {e}"));
                }
            }
        }
    }

    /// Botones de los bloques (plegar, reejecutar, arreglar con IA).
    fn apply_block_actions(&mut self) {
        let actions: Vec<BlockAction> = self.block_actions.borrow_mut().drain(..).collect();
        for a in actions {
            match a {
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
                    let tail = crate::secrets::redact(&tail, &crate::config::get().secrets());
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
    /// Antes de que egui procese la entrada: guardamos todos los eventos
    /// para el terminal y le quitamos a egui Tab/Enter/Espacio, que usa
    /// para mover el foco y "presionar" botones (Tab para autocompletar
    /// saltaba de pestaña). Con la configuración abierta, egui los recibe.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.raw_events = raw_input.events.clone();
        if !self.settings.open {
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
        self.drain_all();

        self.handle_input(ctx);
        self.handle_resize(ctx);

        egui::TopBottomPanel::top("tabs")
            .frame(
                egui::Frame::default()
                    .fill(WINDOW_BG)
                    .inner_margin(egui::Margin::symmetric(6.0, 4.0)),
            )
            .show(ctx, |ui| self.render_tabs(ui));

        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::default()
                    .fill(WINDOW_BG)
                    .inner_margin(egui::Margin::symmetric(6.0, 5.0)),
            )
            .show(ctx, |ui| self.render_status(ui));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(WINDOW_BG)
                    .inner_margin(egui::Margin::same(6.0)),
            )
            .show(ctx, |ui| {
                if self.sessions[self.active].term.alt.is_some() {
                    self.render_alt_screen(ui);
                } else {
                    self.render_blocks(ui);
                }
            });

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
                    m.surrender_focus(id);
                }
            });
        }

        // Redibujado bajo demanda: el PTY, la IA y el agente avisan cuando
        // llega algo. Solo si hay un contador visible (duración de un
        // comando, "consultando…") refrescamos periódicamente.
        if self.sessions.iter().any(Session::busy) || self.toast.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}
