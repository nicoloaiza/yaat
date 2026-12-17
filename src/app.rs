//! UI: pestañas, bloques estilo Warp, barra de estado en "pill" e IA
//! INLINE (sin modal): al presionar Enter la app decide si lo que
//! escribiste es un comando zsh o una instrucción en lenguaje natural;
//! en el segundo caso consulta a Ollama y muestra la sugerencia dentro
//! del terminal, con ⏎ ejecutar / e editar / esc cancelar.

use eframe::egui::{
    self, Color32, Event, FontId, Key, Pos2, Rect, Rounding, Sense, Shape,
};
use eframe::CreationContext;
use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver};

use crate::agent::{self, AgentControl, AgentEvent};
use crate::blocks::{Block, Terminal};
use crate::pty::{self, Pty};
use crate::term::{runs, Screen, DEFAULT_FG};

const FONT_SIZE: f32 = 14.0;
const TABS_H: f32 = 32.0;
const STATUS_H: f32 = 32.0;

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

pub struct Session {
    pub pty: Pty,
    pub term: Terminal,
    pub parser: vte::Parser,
    /// Hubo salida nueva mientras la pestaña no estaba activa.
    pub has_new: bool,
    /// Flujo IA inline activo en esta sesión.
    pub ai: Option<AiPending>,
    /// Modo IA (⌘K): lo que se escriba va a la IA al presionar Enter.
    pub ai_mode: bool,
    /// Harness: agente corriendo en esta sesión (⌘⇧K).
    pub agent: Option<agent::AgentHandle>,
}

impl Session {
    fn new(cols: u16, rows: u16) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            pty: pty::spawn_zsh(cols, rows)?,
            term: Terminal::new(cols as usize),
            parser: vte::Parser::new(),
            has_new: false,
            ai: None,
            ai_mode: false,
            agent: None,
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

    fn drain(&mut self, is_active: bool) {
        while let Ok(bytes) = self.pty.rx.try_recv() {
            self.term.feed(&mut self.parser, &bytes);
            if !is_active {
                self.has_new = true;
            }
        }
    }
}

// ---------------------------------------------------------------- settings

/// Estado de la ventana de configuración (⌘,).
struct SettingsUi {
    open: bool,
    /// "ollama" | "claude" | "openai" | "openrouter"
    provider: String,
    anthropic_key: String,
    openai_key: String,
    openrouter_key: String,
    model_claude: String,
    model_openai: String,
    model_openrouter: String,
    model_ollama: String,
    ollama_url: String,
    /// (ok, mensaje) del último guardado
    status: Option<(bool, String)>,
}

impl SettingsUi {
    fn closed() -> Self {
        Self {
            open: false,
            provider: "ollama".into(),
            anthropic_key: String::new(),
            openai_key: String::new(),
            openrouter_key: String::new(),
            model_claude: "claude-sonnet-5-5".into(),
            model_openai: String::new(),
            model_openrouter: String::new(),
            model_ollama: String::new(),
            ollama_url: "http://127.0.0.1:11434".into(),
            status: None,
        }
    }

    /// Mapa a persistir: solo claves con valor.
    fn build_env(&self) -> std::collections::BTreeMap<String, String> {
        let mut m = std::collections::BTreeMap::new();
        m.insert("YAAT_PROVIDER".into(), self.provider.clone());
        let model = match self.provider.as_str() {
            "claude" => self.model_claude.clone(),
            "openai" => self.model_openai.clone(),
            "openrouter" => self.model_openrouter.clone(),
            _ => self.model_ollama.clone(),
        };
        if !model.is_empty() {
            m.insert("YAAT_MODEL".into(), model);
        }
        if !self.anthropic_key.is_empty() {
            m.insert("ANTHROPIC_API_KEY".into(), self.anthropic_key.clone());
        }
        if !self.openai_key.is_empty() {
            m.insert("OPENAI_API_KEY".into(), self.openai_key.clone());
        }
        if !self.openrouter_key.is_empty() {
            m.insert("OPENROUTER_API_KEY".into(), self.openrouter_key.clone());
        }
        if self.provider == "ollama" && !self.ollama_url.is_empty() {
            m.insert("YAAT_OLLAMA_URL".into(), self.ollama_url.clone());
        }
        m
    }
}

// ---------------------------------------------------------------- app

/// Punto de selección: línea (índice global) + columna.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelPt {
    pub line: u64,
    pub col: usize,
}

/// Selección activa: dónde empezó el drag y dónde está ahora.
#[derive(Clone, Copy, Debug)]
pub struct SelRange {
    pub anchor: SelPt,
    pub active: SelPt,
}

/// Granularidad del drag (según simple/doble/triple clic).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelGranularity {
    Chars,
    Words,
    Lines,
    /// Doble clic: todo el grupo lógico (comando o respuesta completos).
    Group,
}

/// Línea visible del frame: rect para hit-testing + texto plano para copiar.
/// `group` identifica la unidad lógica (comando o respuesta de un bloque).
pub struct HitLine {
    pub idx: u64,
    pub rect: Rect,
    pub text: String,
    pub len: usize,
    pub group: u64,
    pub prompt: bool,
}

pub struct YaatApp {
    sessions: Vec<Session>,
    active: usize,
    cell_w: f32,
    line_h: f32,
    cols: usize,
    rows: usize,
    font_id: FontId,
    /// Canal del request IA en vuelo: (índice de sesión, respuesta).
    ai_rx: Option<(usize, Receiver<Result<(String, String), String>>)>,
    /// Líneas visibles del frame (selección de texto / copiar).
    hit_lines: RefCell<Vec<HitLine>>,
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
}

impl YaatApp {
    pub fn new(_cc: &CreationContext) -> Self {
        let first = Session::new(100, 30).expect("no se pudo lanzar zsh en el PTY");
        Self {
            sessions: vec![first],
            active: 0,
            cell_w: 8.4,
            line_h: 18.7,
            cols: 100,
            rows: 30,
            font_id: FontId::monospace(FONT_SIZE),
            ai_rx: None,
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
        }
    }

    // ------------------------------------------------------ bomba de eventos

    fn drain_all(&mut self) {
        for i in 0..self.sessions.len() {
            let is_active = i == self.active;
            self.sessions[i].drain(is_active);
            self.pump_agent(i);
        }
        let received = match &self.ai_rx {
            Some((idx, rx)) => match rx.try_recv() {
                Ok(result) => Some((*idx, result)),
                Err(_) => None,
            },
            None => None,
        };
        if let Some((idx, result)) = received {
            self.ai_rx = None;
            match result {
                Ok((cmd, exp)) => {
                    // Sugerencia de solo lectura con el prompt libre:
                    // se ejecuta sola, sin confirmación. Todo lo que cree,
                    // borre, sobrescriba o use sudo/instaladores pide
                    // confirmación inline.
                    let in_prompt = self
                        .sessions
                        .get(idx)
                        .map(|s| s.term.open_prompt())
                        .unwrap_or(false);
                    if in_prompt && crate::ai::is_read_only(&cmd) {
                        self.run_ai_suggestion(idx, &cmd, true);
                    } else if let Some(s) = self.sessions.get_mut(idx) {
                        if let Some(ai) = &mut s.ai {
                            ai.flow = AiFlow::Ready(cmd, exp);
                        }
                    }
                }
                Err(e) => {
                    if let Some(s) = self.sessions.get_mut(idx) {
                        if let Some(ai) = &mut s.ai {
                            ai.flow = AiFlow::Error(e);
                        }
                    }
                }
            }
        }
    }

    /// Bomba del harness: fin del comando en curso + eventos del hilo.
    fn pump_agent(&mut self, idx: usize) {
        // 1) ¿terminó el comando que el agente lanzó al PTY?
        // (por índice: el push del prompt nuevo no puede escondernos el exit)
        let finished: Option<(i32, String)> = {
            let s = &self.sessions[idx];
            match s.agent.as_ref().and_then(|a| a.pending_run_idx) {
                Some(bi) => s.term.blocks.get(bi).and_then(|b| {
                    b.exit.map(|e| (e, block_text(&b.output)))
                }),
                None => None,
            }
        };
        if let Some((exit, output)) = finished {
            if let Some(a) = self.sessions[idx].agent.as_mut() {
                a.pending_run = None;
                a.pending_run_idx = None;
                let _ = a.control.send(AgentControl::CmdResult { exit, output });
            }
        }

        // 2) eventos del hilo del agente
        loop {
            let ev = match self
                .sessions
                .get(idx)
                .and_then(|s| s.agent.as_ref())
            {
                Some(a) => match a.events.try_recv() {
                    Ok(ev) => ev,
                    Err(_) => return,
                },
                None => return,
            };
            let s = &mut self.sessions[idx];
            let Some(a) = s.agent.as_mut() else { return };
            match ev {
                AgentEvent::Step(text) => {
                    a.steps.push(text);
                    if a.steps.len() > 60 {
                        let excess = a.steps.len() - 60;
                        a.steps.drain(0..excess);
                    }
                }
                AgentEvent::RunCmd { cmd, safe } => {
                    if safe {
                        let mut bytes: Vec<u8> = vec![0x15];
                        bytes.extend_from_slice(cmd.as_bytes());
                        bytes.push(b'\r');
                        let bi = s.term.blocks.len().saturating_sub(1);
                        s.pty.write(&bytes);
                        a.pending_run = Some(cmd);
                        a.pending_run_idx = Some(bi);
                    } else {
                        // destructivo: requiere tu aprobación antes de tocar el PTY
                        a.pending_approve = Some(cmd);
                    }
                }
                AgentEvent::Done(summary) => {
                    a.done = true;
                    a.steps.push(format!("◆ {summary}"));
                }
                AgentEvent::Error(e) => {
                    a.done = true;
                    a.steps.push(format!("◆ error: {e}"));
                }
            }
        }
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        let has_ai = self.sessions[self.active].ai.is_some();
        let has_agent_busy = self
            .sessions[self.active]
            .agent
            .as_ref()
            .is_some_and(|a| !a.done || a.pending_approve.is_some());
        // mientras se edita un campo de la ventana de config, el teclado
        // es de ese campo
        let settings_kb = self.settings.open && ctx.wants_keyboard_input();

        let mut out: Vec<u8> = Vec::new();
        let mut new_tab = false;
        let mut close_tab = false;
        let mut hit_enter = false;
        let mut hit_esc = false;
        let mut hit_edit = false;
        let mut toggle_ai_mode = false;
        let mut launch_agent = false;
        let mut toggle_settings = false;

        for ev in events {
            match ev {
                // Atajos globales de la app (funcionan siempre)
                Event::Key {
                    key: Key::T,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.command || modifiers.ctrl => {
                    new_tab = true;
                }
                Event::Key {
                    key: Key::W,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.command || modifiers.ctrl => {
                    close_tab = true;
                }
                Event::Key {
                    key: Key::Comma,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.command || modifiers.ctrl => {
                    // ⌘, ventana de configuración
                    toggle_settings = true;
                }
                Event::Key {
                    key: Key::K,
                    pressed: true,
                    modifiers,
                    ..
                } if (modifiers.command || modifiers.ctrl) && modifiers.shift => {
                    // ⌘⇧K: lanzar el HARNESS con la línea actual como misión.
                    launch_agent = true;
                }
                Event::Key {
                    key: Key::K,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.command || modifiers.ctrl => {
                    // ⌘K: toggle del modo IA (cambia el estado del terminal,
                    // no abre nada). Con una consulta en vuelo se ignora.
                    toggle_ai_mode = true;
                }
                _ if settings_kb => {}
                _ if has_ai => {
                    // Flujo IA activo: solo escuchamos las teclas de decisión.
                    match ev {
                        Event::Key {
                            key: Key::Enter,
                            pressed: true,
                            ..
                        } => hit_enter = true,
                        Event::Key {
                            key: Key::Escape,
                            pressed: true,
                            ..
                        } => hit_esc = true,
                        Event::Key {
                            key: Key::Tab,
                            pressed: true,
                            ..
                        } => hit_edit = true,
                        Event::Text(s) if s == "e" => hit_edit = true,
                        Event::Key {
                            key: Key::C,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.ctrl || modifiers.command => hit_esc = true,
                        _ => {}
                    }
                }
                _ if has_agent_busy => {
                    // Harness trabajando (o esperando tu ⏎): solo decisiones.
                    match ev {
                        Event::Key {
                            key: Key::Escape,
                            pressed: true,
                            ..
                        } => {
                            let pending = self.sessions[self.active]
                                .agent
                                .as_ref()
                                .and_then(|a| a.pending_approve.clone());
                            if pending.is_some() {
                                // denegar SOLO ese comando; el agente sigue
                                let s = &mut self.sessions[self.active];
                                if let Some(a) = s.agent.as_mut() {
                                    a.pending_approve = None;
                                    let _ = a.control.send(AgentControl::Deny);
                                }
                            } else {
                                let s = &mut self.sessions[self.active];
                                if let Some(a) = s.agent.as_mut() {
                                    a.pending_approve = None;
                                    let _ = a.control.send(AgentControl::Abort);
                                    a.steps.push("abortando…".into());
                                }
                                s.pty.write(&[0x03]); // cortar comando en curso
                            }
                        }
                        Event::Key {
                            key: Key::C,
                            pressed: true,
                            modifiers,
                            ..
                        } if (modifiers.ctrl || modifiers.command) && self.sel.is_some() => {
                            // copiar es inofensivo aunque el agente trabaje
                            self.copy_selection(ctx);
                        }
                        Event::Key {
                            key: Key::Enter,
                            pressed: true,
                            ..
                        } => {
                            let cmd = self.sessions[self.active]
                                .agent
                                .as_ref()
                                .and_then(|a| a.pending_approve.clone());
                            if let Some(cmd) = cmd {
                                let s = &mut self.sessions[self.active];
                                let bi = s.term.blocks.len().saturating_sub(1);
                                if let Some(a) = s.agent.as_mut() {
                                    let mut bytes: Vec<u8> = vec![0x15];
                                    bytes.extend_from_slice(cmd.as_bytes());
                                    bytes.push(b'\r');
                                    s.pty.write(&bytes);
                                    a.pending_approve = None;
                                    a.pending_run = Some(cmd);
                                    a.pending_run_idx = Some(bi);
                                    let _ = a.control.send(AgentControl::Approve);
                                }
                            }
                        }
                        _ => {}
                    }
                    return; // mientras el agente trabaja, nada va directo al PTY
                }
                Event::Text(s) => {
                    out.extend_from_slice(s.as_bytes());
                }
                Event::Copy => {
                    // ⌘C en macOS NO llega como tecla C con modifiers: el menú
                    // nativo del SO lo intercepta y egui lo emite como
                    // Event::Copy. Sin este arm, copiar con ⌘C era imposible.
                    if self.sel.is_some() {
                        self.copy_selection(ctx);
                    }
                }
                Event::Paste(s) => {
                    out.extend_from_slice(b"\x1b[200~");
                    out.extend_from_slice(s.as_bytes());
                    out.extend_from_slice(b"\x1b[201~");
                }
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    ..
                } => {
                    // Enter: la app decide (solo si el shell está en prompt).
                    let in_prompt = self.sessions[self.active].term.open_prompt();
                    if in_prompt {
                        hit_enter = true;
                    } else {
                        out.push(b'\r'); // stdin de un comando en curso
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if modifiers.ctrl || modifiers.command {
                        if let Some(b) = ctrl_byte(&key) {
                            if key == Key::C && self.sel.is_some() {
                                // ⌘C con selección copia; sin selección = SIGINT.
                                self.copy_selection(ctx);
                            } else {
                                out.push(b);
                            }
                        }
                    } else {
                        match key {
                            Key::Backspace => out.push(0x7f),
                            Key::Tab => {
                                if modifiers.shift {
                                    out.extend_from_slice(b"\x1b[Z");
                                } else {
                                    out.push(b'\t');
                                }
                            }
                            Key::Escape => {
                                if self.settings.open {
                                    self.settings.open = false;
                                } else {
                                    let report_visible = self.sessions[self.active]
                                        .agent
                                        .as_ref()
                                        .is_some_and(|a| a.done);
                                    if report_visible {
                                        // esc oculta el reporte del agente
                                        self.sessions[self.active].agent = None;
                                    } else if self.sessions[self.active].ai_mode {
                                        // esc sale del modo IA (no llega al shell)
                                        self.sessions[self.active].ai_mode = false;
                                    } else {
                                        out.push(0x1b);
                                    }
                                }
                            }
                            Key::ArrowUp => out.extend_from_slice(b"\x1b[A"),
                            Key::ArrowDown => out.extend_from_slice(b"\x1b[B"),
                            Key::ArrowRight => out.extend_from_slice(b"\x1b[C"),
                            Key::ArrowLeft => out.extend_from_slice(b"\x1b[D"),
                            Key::Home => out.extend_from_slice(b"\x1b[H"),
                            Key::End => out.extend_from_slice(b"\x1b[F"),
                            Key::Delete => out.extend_from_slice(b"\x1b[3~"),
                            Key::PageUp => out.extend_from_slice(b"\x1b[5~"),
                            Key::PageDown => out.extend_from_slice(b"\x1b[6~"),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }

        if toggle_settings {
            if self.settings.open {
                self.settings.open = false;
            } else {
                self.open_settings();
            }
        }
        if new_tab {
            self.open_new_tab();
        }
        if close_tab {
            self.close_active_tab();
        }
        if toggle_ai_mode {
            let s = &mut self.sessions[self.active];
            if s.ai.is_none() && s.agent.is_none() {
                s.ai_mode = !s.ai_mode;
            }
        }
        if launch_agent {
            let input = self.current_input().unwrap_or_default();
            if !input.is_empty() && self.sessions[self.active].agent.is_none() {
                let s = &mut self.sessions[self.active];
                s.pty.write(&[0x15]); // la misión no se ejecuta: se delega
                s.ai_mode = false;
                s.ai = None;
                let cwd = s.term.cwd.clone();
                s.agent = Some(agent::spawn(&input, &cwd));
            }
        }

        if has_ai {
            if hit_esc {
                // Rechazar: aborta la línea (frase muerta) y prompt nuevo.
                self.discard_suggestion();
            } else if hit_enter {
                self.execute_suggestion(true);
            } else if hit_edit {
                self.execute_suggestion(false);
            }
            return; // nada al PTY mientras hay una sugerencia en pantalla
        }

        let ai_mode = self.sessions[self.active].ai_mode;
        if hit_enter {
            let input = self.current_input().unwrap_or_default();
            if input.is_empty() {
                out.push(b'\r');
            } else if ai_mode || !looks_like_command(&input) {
                self.begin_ai(input);
            } else {
                out.push(b'\r');
            }
        }

        if !out.is_empty() {
            self.sessions[self.active].pty.write(&out);
        }
    }

    /// Extrae lo que el usuario escribió en la línea del prompt.
    /// Reconoce el prompt propio de yaat ("> ") y corta en el cursor,
    /// así las sugerencias grises de zsh-autosuggestions no se cuelan.
    fn current_input(&self) -> Option<String> {
        let session = &self.sessions[self.active];
        let block = session.term.blocks.last()?;
        let screen = &block.prompt;
        let line = screen.lines.get(screen.cy)?;
        let pcol = line.iter().position(|c| c.ch == '>')?;
        let end = screen.cx.min(line.len());
        let cells = line.get(pcol + 1..end)?;
        let input: String = cells.iter().map(|c| c.ch).collect();
        Some(input.trim().to_string())
    }

    // ------------------------------------------------------ IA inline

    fn begin_ai(&mut self, query: String) {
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
        self.ai_rx = Some((idx, rx));
        let q = query.to_string();
        std::thread::spawn(move || {
            let _ = tx.send(crate::provider::nl_to_command(&q, &cwd));
        });
    }

    /// Escribe (y opcionalmente ejecuta) la sugerencia en la sesión `idx`.
    /// Limpia antes la frase natural de la línea (^U): nunca queda basura
    /// en el buffer del shell.
    fn run_ai_suggestion(&mut self, idx: usize, cmd: &str, run: bool) {
        let Some(s) = self.sessions.get_mut(idx) else { return };
        let mut bytes: Vec<u8> = vec![0x15]; // ^U: limpiar la frase
        bytes.extend_from_slice(cmd.as_bytes());
        if run {
            bytes.push(b'\r');
        }
        s.pty.write(&bytes);
        s.ai = None;
        s.ai_mode = false;
    }

    /// Ejecutar (run=true) o volcar para editar (run=false) la sugerencia
    /// de la sesión activa (teclas ⏎ / e del flujo de confirmación).
    fn execute_suggestion(&mut self, run: bool) {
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

    // ------------------------------------------------------ pestañas

    fn open_new_tab(&mut self) {
        match Session::new(self.cols as u16, self.rows as u16) {
            Ok(s) => {
                self.active = self.sessions.len();
                self.sessions.push(s);
            }
            Err(e) => {
                self.sessions[self.active].ai = Some(AiPending {
                    query: "abrir pestaña".into(),
                    flow: AiFlow::Error(format!("no se pudo abrir la pestaña: {e}")),
                });
            }
        }
    }

    fn close_active_tab(&mut self) {
        self.close_tab_at(self.active);
    }

    /// Cierra la pestaña `i` (clic en su ✕ o ⌘W sobre la activa).
    fn close_tab_at(&mut self, i: usize) {
        if self.sessions.len() <= 1 {
            return; // siempre dejamos al menos una sesión
        }
        let closed = self.sessions.swap_remove(i);
        closed.pty.kill();
        if self.active >= self.sessions.len() {
            self.active = self.sessions.len() - 1;
        } else if self.active > i {
            self.active -= 1;
        }
    }

    fn activate_tab(&mut self, i: usize) {
        if i == self.active {
            return;
        }
        self.active = i;
        let (cols, rows) = (self.cols, self.rows);
        let s = &mut self.sessions[i];
        s.has_new = false;
        s.term.set_cols(cols);
        s.pty.resize(cols as u16, rows as u16);
    }

    fn render_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            for i in 0..self.sessions.len() {
                self.render_tab(ui, i);
                ui.add_space(4.0);
            }
            ui.add_space(6.0);
            if self.render_plus_button(ui).clicked() {
                self.open_new_tab();
            }
        });
    }

    /// Una pestaña dibujada a mano: título + zona ✕ integrada.
    fn render_tab(&mut self, ui: &mut egui::Ui, i: usize) {
        let (title, has_new, cwd) = {
            let s = &self.sessions[i];
            (s.title(), s.has_new, s.term.cwd.clone())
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
        let galley = ui.ctx().fonts(|f| {
            f.layout_no_wrap(format!(" {title} "), fid, title_color)
        });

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

        if clicked {
            if on_x {
                self.close_tab_at(i);
            } else {
                self.activate_tab(i);
            }
        }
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

    /// Abre la ventana de configuración cargando lo ACTIVO ahora.
    fn open_settings(&mut self) {
        let env = crate::config::active_env();
        let g = |k: &str| env.get(k).cloned().unwrap_or_default();
        let provider = std::env::var("YAAT_PROVIDER").unwrap_or_else(|_| "ollama".into());
        let active_model = std::env::var("YAAT_MODEL").unwrap_or_default();
        self.settings = SettingsUi {
            open: true,
            model_claude: if provider == "claude" && !active_model.is_empty() {
                active_model.clone()
            } else {
                "claude-sonnet-5-5".into()
            },
            model_openai: if provider == "openai" {
                active_model.clone()
            } else {
                String::new()
            },
            model_openrouter: if provider == "openrouter" {
                active_model.clone()
            } else {
                String::new()
            },
            model_ollama: if provider == "ollama" && !active_model.is_empty() {
                active_model
            } else {
                crate::ai::pick_model().unwrap_or_default()
            },
            provider,
            anthropic_key: g("ANTHROPIC_API_KEY"),
            openai_key: g("OPENAI_API_KEY"),
            openrouter_key: g("OPENROUTER_API_KEY"),
            ollama_url: g("YAAT_OLLAMA_URL"),
            status: None,
        };
    }

    /// Ventana de configuración (⌘,): proveedor activo, keys y modelos.
    fn render_settings(&mut self, ctx: &egui::Context) {
        if !self.settings.open {
            return;
        }
        let mut close = false;
        let mut save = false;
        egui::Window::new("Configuración de yaat")
            .collapsible(false)
            .resizable(false)
            .min_width(480.0)
            .default_pos(ctx.screen_rect().center() - egui::vec2(260.0, 240.0))
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(
                        "Los cambios aplican al instante (sin reiniciar) y se guardan en ~/.config/yaat/env",
                    )
                    .size(10.5)
                    .weak(),
                );
                ui.add_space(6.0);

                ui.label(egui::RichText::new("Proveedor activo").strong());
                ui.horizontal(|ui| {
                    for (id, name) in [
                        ("ollama", "Ollama (local)"),
                        ("claude", "Claude"),
                        ("openai", "OpenAI"),
                        ("openrouter", "OpenRouter"),
                    ] {
                        let sel = self.settings.provider == id;
                        if ui.selectable_label(sel, name).clicked() {
                            self.settings.provider = id.into();
                        }
                    }
                });
                ui.add_space(6.0);

                egui::CollapsingHeader::new("Anthropic (Claude)")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("API key — la obtienes en console.anthropic.com").size(10.5).weak());
                        egui::TextEdit::singleline(&mut self.settings.anthropic_key)
                            .desired_width(f32::INFINITY)
                            .hint_text("sk-ant-…")
                            .show(ui);
                        ui.label(egui::RichText::new("Modelo").size(10.5).weak());
                        egui::TextEdit::singleline(&mut self.settings.model_claude)
                            .desired_width(f32::INFINITY)
                            .show(ui);
                    });

                egui::CollapsingHeader::new("OpenAI")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("API key — platform.openai.com").size(10.5).weak());
                        egui::TextEdit::singleline(&mut self.settings.openai_key)
                            .desired_width(f32::INFINITY)
                            .hint_text("sk-…")
                            .show(ui);
                        ui.label(egui::RichText::new("Modelo (p. ej. gpt-…)").size(10.5).weak());
                        egui::TextEdit::singleline(&mut self.settings.model_openai)
                            .desired_width(f32::INFINITY)
                            .show(ui);
                    });

                egui::CollapsingHeader::new("OpenRouter")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(
                                "API key — openrouter.ai · da acceso a cientos de modelos (DeepSeek, Gemini, Llama…)",
                            )
                            .size(10.5)
                            .weak(),
                        );
                        egui::TextEdit::singleline(&mut self.settings.openrouter_key)
                            .desired_width(f32::INFINITY)
                            .hint_text("sk-or-…")
                            .show(ui);
                        ui.label(
                            egui::RichText::new("Modelo (formato proveedor/modelo, p. ej. deepseek/deepseek-chat)")
                                .size(10.5)
                                .weak(),
                        );
                        egui::TextEdit::singleline(&mut self.settings.model_openrouter)
                            .desired_width(f32::INFINITY)
                            .show(ui);
                    });

                egui::CollapsingHeader::new("Ollama (local)")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("Sin key: corre en tu máquina. Modelo:").size(10.5).weak());
                        egui::TextEdit::singleline(&mut self.settings.model_ollama)
                            .desired_width(f32::INFINITY)
                            .show(ui);
                        ui.label(egui::RichText::new("URL base").size(10.5).weak());
                        egui::TextEdit::singleline(&mut self.settings.ollama_url)
                            .desired_width(f32::INFINITY)
                            .show(ui);
                    });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Guardar y aplicar").clicked() {
                        save = true;
                    }
                    if ui.button("Cerrar (esc)").clicked() {
                        close = true;
                    }
                    if let Some((ok, msg)) = &self.settings.status {
                        ui.label(
                            egui::RichText::new(msg)
                                .size(11.0)
                                .color(if *ok { EXIT_OK } else { EXIT_ERR }),
                        );
                    }
                });
            });

        if save {
            let map = self.settings.build_env();
            crate::config::apply(&map);
            let res = crate::config::write_env(&map);
            self.settings.status = Some(match res {
                Ok(()) => (
                    true,
                    format!("guardado ✓ — proveedor activo: {}", self.settings.provider),
                ),
                Err(e) => (false, format!("no se pudo escribir el archivo: {e}")),
            });
        }
        if close {
            self.settings.open = false;
        }
    }

    fn handle_resize(&mut self, ctx: &egui::Context) {
        let (cell_w, line_h) = ctx.fonts(|f| {
            let g = f.layout_no_wrap("MM".to_owned(), self.font_id.clone(), Color32::WHITE);
            let w = g.size().x / 2.0;
            (w, f.row_height(&self.font_id))
        });
        self.cell_w = cell_w;
        self.line_h = line_h;

        let screen = ctx.screen_rect();
        let sw = screen.width();
        let sh = screen.height();
        let cols = ((sw / self.cell_w).floor() as usize).max(20);
        let rows = (((sh - TABS_H - STATUS_H) / self.line_h).floor() as usize).max(5);
        if cols != self.cols || rows != self.rows {
            self.cols = cols;
            self.rows = rows;
            self.sessions[self.active].term.set_cols(cols);
            self.sessions[self.active].pty.resize(cols as u16, rows as u16);
        }
    }

    /// Rango completo del grupo lógico de una línea: el comando entero
    /// (prompt del bloque) o la respuesta entera (output del bloque).
    fn group_span(&self, line_idx: u64) -> Option<(SelPt, SelPt, SelGranularity)> {
        let lines = self.hit_lines.borrow();
        let h0 = lines.iter().find(|h| h.idx == line_idx)?;
        let group = h0.group;
        let is_prompt = h0.prompt;
        let first = lines.iter().find(|h| h.group == group)?;
        let last = lines.iter().rev().find(|h| h.group == group)?;
        let start_col = if is_prompt {
            // saltar el prompt "> " de la primera línea
            let chars: Vec<char> = first.text.chars().collect();
            line_span_for_copy(&chars).0
        } else {
            0
        };
        Some((
            SelPt {
                line: first.idx,
                col: start_col,
            },
            SelPt {
                line: last.idx,
                col: last.len,
            },
            SelGranularity::Group,
        ))
    }

    /// Selección de texto con drag: celda a celda, como un terminal real.
    /// Doble clic = todo el comando o toda la respuesta (multilínea);
    /// ⇧ doble clic = palabra; triple clic = línea completa.
    fn handle_selection(&mut self, ctx: &egui::Context) {
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let primary_down = ctx.input(|i| i.pointer.primary_down());
        let now = ctx.input(|i| i.time);

        // hit: línea bajo el cursor + columna según la celda
        let hit = self
            .hit_lines
            .borrow()
            .iter()
            .find(|h| h.rect.contains(pos))
            .map(|h| {
                let col =
                    (((pos.x - h.rect.min.x) / self.cell_w).floor().max(0.0) as usize).min(h.len);
                (SelPt { line: h.idx, col }, h.text.clone())
            });

        if primary_down {
            if !self.sel_drag_active {
                // inicio del press: devolver el foco de teclado al terminal
                // (los botones de egui lo retienen tras un click)
                ctx.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id);
                    }
                });
                self.sel_drag_active = true;
                let Some((pt, text)) = hit else {
                    // clic en un hueco: al soltar, limpiar selección
                    self.sel_drag_anchor = None;
                    self.click_count = 0;
                    return;
                };
                // ¿multi-clic sobre el mismo sitio?
                let repeated = self
                    .last_click
                    .is_some_and(|(t, p)| (now - t) < 0.5 && p.distance(pos) < 6.0);
                self.click_count = if repeated {
                    self.click_count.saturating_add(1).min(4)
                } else {
                    1
                };
                self.last_click = Some((now, pos));

                let chars: Vec<char> = text.chars().collect();
                let (anchor, active, granularity) = if self.click_count >= 3 {
                    // triple clic: línea completa (sin el prompt "> ")
                    let (s, e) = line_span_for_copy(&chars);
                    (
                        SelPt { line: pt.line, col: s },
                        SelPt { line: pt.line, col: e },
                        SelGranularity::Lines,
                    )
                } else if self.click_count == 2 {
                    if ctx.input(|i| i.modifiers.shift) {
                        // ⇧ doble clic: la palabra bajo el cursor
                        let (s, e) = word_span(&chars, pt.col);
                        (
                            SelPt { line: pt.line, col: s },
                            SelPt { line: pt.line, col: e },
                            SelGranularity::Words,
                        )
                    } else {
                        // doble clic: TODO el grupo lógico — el comando
                        // completo o la respuesta completa (multilínea)
                        self.group_span(pt.line)
                            .unwrap_or((pt, pt, SelGranularity::Chars))
                    }
                } else {
                    (pt, pt, SelGranularity::Chars)
                };
                self.sel_granularity = granularity;
                self.sel_drag_anchor = Some(anchor);
                self.sel = Some(SelRange { anchor, active });
            } else if let (Some(anchor), Some((pt, text))) = (self.sel_drag_anchor, hit) {
                if self.sel_granularity == SelGranularity::Group {
                    // doble clic de grupo: la selección queda fija durante
                    // el drag (clic+drag si quieres selección fina)
                    return;
                }
                // drag en curso: extender según la granularidad del clic
                let chars: Vec<char> = text.chars().collect();
                let backwards =
                    pt.line < anchor.line || (pt.line == anchor.line && pt.col < anchor.col);
                let active = match self.sel_granularity {
                    SelGranularity::Chars => pt,
                    SelGranularity::Words => {
                        let (s, e) = word_span(&chars, pt.col);
                        SelPt {
                            line: pt.line,
                            col: if backwards { s } else { e },
                        }
                    }
                    SelGranularity::Lines => SelPt {
                        line: pt.line,
                        col: if backwards { 0 } else { chars.len() },
                    },
                    // inalcanzable: el Group retorna antes
                    SelGranularity::Group => pt,
                };
                self.sel = Some(SelRange { anchor, active });
            }
        } else if self.sel_drag_active {
            // soltó el mouse
            self.sel_drag_active = false;
            let anchor_gone = self.sel_drag_anchor.is_none();
            let single = self.sel.map(|s| s.anchor == s.active).unwrap_or(true);
            if anchor_gone || single {
                // clic simple (sobre texto o hueco): deseleccionar
                self.sel = None;
            } else {
                // copy-on-select (estilo iTerm): al soltar una selección
                // válida, ya está en el portapapeles; ⌘C queda como camino
                // explícito adicional.
                self.copy_selection(ctx);
            }
        }
    }

    /// Copia la selección actual al portapapeles (por caracteres).
    fn copy_selection(&mut self, ctx: &egui::Context) {
        let Some(sel) = self.sel else { return };
        let (s, e) = sel_normalized(&sel);
        let lines = self.hit_lines.borrow();
        let mut out: Vec<String> = Vec::new();
        for h in lines.iter().filter(|h| h.idx >= s.line && h.idx <= e.line) {
            let chars: Vec<char> = h.text.chars().collect();
            let (cs, ce) = if s.line == e.line {
                (s.col, e.col)
            } else if h.idx == s.line {
                (s.col, chars.len())
            } else if h.idx == e.line {
                (0, e.col)
            } else {
                (0, chars.len())
            };
            let cs = cs.min(chars.len());
            let ce = ce.min(chars.len()).max(cs);
            out.push(chars[cs..ce].iter().collect::<String>().trim_end().to_string());
        }
        let text = out.join("\n").trim().to_string();
        if !text.is_empty() {
            ctx.output_mut(|o| o.copied_text = text);
        }
    }

    fn render_status(&self, ui: &mut egui::Ui) {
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
                    let dur = b.duration.map(|d| format!(" · {:.1}s", d)).unwrap_or_default();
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
        let g_exit =
            ui.ctx()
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

    fn render_blocks(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .drag_to_scroll(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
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
                        let show_cursor = is_open && session.term.open_prompt();
                        self.render_block(ui, block, show_cursor, cursor_color);
                    }
                }
                // zonas interactivas (necesitan &mut self)
                self.render_ai_ui(ui);
                self.render_agent_ui(ui);
            });
    }

    /// Estado IA de la sesión activa: pending (con botones) o banner de modo.
    fn render_ai_ui(&mut self, ui: &mut egui::Ui) {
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
            let Some(s) = self.sessions.get(self.active) else { return };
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
                let g_cmd = ui.ctx().fonts(|f| {
                    f.layout_no_wrap(format!("confirmar: {cmd}"), mono, DOT)
                });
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
                            format!("→ {explanation}"),
                            FontId::proportional(11.0),
                            Color32::from_gray(140),
                        )
                    });
                    ui.painter().add(Shape::galley(
                        Pos2::new(rect2.min.x + 14.0, rect2.center().y - ge.size().y / 2.0),
                        ge,
                        Color32::WHITE,
                    ));
                }
            }
            P::Error(e) => {
                let g = ui.ctx().fonts(|f| {
                    f.layout_no_wrap(
                        format!("{e}"),
                        FontId::proportional(12.0),
                        EXIT_ERR,
                    )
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
    fn render_agent_ui(&mut self, ui: &mut egui::Ui) {
        let (steps, done, pending_cmd) = {
            let Some(a) = self
                .sessions
                .get(self.active)
                .and_then(|s| s.agent.as_ref())
            else {
                return;
            };
            (a.steps.clone(), a.done, a.pending_approve.clone())
        };
        let mono = FontId::monospace(12.0);
        let small = FontId::proportional(11.0);
        for step in steps.iter().rev().take(10).collect::<Vec<_>>().iter().rev() {
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 15.0),
                Sense::hover(),
            );
            let g = ui.ctx().fonts(|f| {
                f.layout_no_wrap(
                    format!("  · {step}"),
                    small.clone(),
                    Color32::from_gray(130),
                )
            });
            ui.painter().add(Shape::galley(
                Pos2::new(rect.min.x, rect.center().y - g.size().y / 2.0),
                g,
                Color32::WHITE,
            ));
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
            ui.ctx()
                .fonts(|f| f.layout_no_wrap(format!("{summary}"), mono, EXIT_OK))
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

    /// Aprobación por botón (o ⏎) de un comando destructivo del harness.
    fn approve_agent_cmd(&mut self, cmd: String) {
        let s = &mut self.sessions[self.active];
        let bi = s.term.blocks.len().saturating_sub(1);
        if let Some(a) = s.agent.as_mut() {
            let mut bytes: Vec<u8> = vec![0x15];
            bytes.extend_from_slice(cmd.as_bytes());
            bytes.push(b'\r');
            s.pty.write(&bytes);
            a.pending_approve = None;
            a.pending_run = Some(cmd);
            a.pending_run_idx = Some(bi);
            let _ = a.control.send(AgentControl::Approve);
        }
    }

    /// Denegación por botón (o esc) de un comando del harness.
    fn deny_agent_cmd(&mut self) {
        let s = &mut self.sessions[self.active];
        if let Some(a) = s.agent.as_mut() {
            a.pending_approve = None;
            let _ = a.control.send(AgentControl::Deny);
        }
    }

    /// Descartar la sugerencia pendiente (botón Rechazar o esc).
    /// Al rechazar abortamos la línea como un terminal (Ctrl+C): la frase
    /// queda como línea muerta en el bloque y baja un prompt limpio.
    fn discard_suggestion(&mut self) {
        let s = &mut self.sessions[self.active];
        s.ai = None;
        s.ai_mode = false;
        // solo si el shell está en prompt: no interrumpimos comandos reales
        if s.term.open_prompt() {
            s.pty.write(&[0x03]); // ^C: abortar la línea -> prompt nuevo
        }
    }

    fn render_block(
        &self,
        ui: &mut egui::Ui,
        block: &Block,
        show_cursor: bool,
        cursor_color: Color32,
    ) {
        // ---- header: prompt + eco del comando ----
        egui::Frame::default()
            .fill(PILL_BG)
            .inner_margin(egui::Margin::symmetric(6.0, 4.0))
            .rounding(Rounding::same(5.0))
            .show(ui, |ui| {
                let group = self.next_group_id();
                self.render_screen(ui, &block.prompt, show_cursor, cursor_color, group, true);
            });

        // ---- cuerpo: salida ----
        if !block.output.is_empty() {
            egui::Frame::default()
                .inner_margin(egui::Margin::symmetric(6.0, 2.0))
                .show(ui, |ui| {
                    let group = self.next_group_id();
                    self.render_screen(ui, &block.output, false, cursor_color, group, false);
                });
        }

        // ---- pie: exit + duración ----
        if let Some(exit) = block.exit {
            ui.horizontal(|ui| {
                let (color, label) = if exit == 0 {
                    (EXIT_OK, format!("✓ 0 · {}", block.cwd))
                } else {
                    (EXIT_ERR, format!("✗ {} · {}", exit, block.cwd))
                };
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
                        .output_mut(|o| o.copied_text = block_command_text(block));
                }
                if !block.output.is_empty() && ui.small_button("copiar salida").clicked() {
                    ui.ctx()
                        .output_mut(|o| o.copied_text = block_text(&block.output));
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
        prompt: bool,
    ) {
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
                let galley = ui.ctx().fonts(|f| {
                    f.layout_no_wrap(run.text.clone(), self.font_id.clone(), run.fg)
                });
                painter.add(Shape::galley(
                    Pos2::new(x, rect.min.y),
                    galley,
                    Color32::WHITE,
                ));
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

// ---------------------------------------------------------------- IA inline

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

/// Heurística local (sin LLM): ¿es un comando zsh o lenguaje natural?
/// Reglas conservadoras: ante la duda, comando (no rompemos el terminal).
fn looks_like_command(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() {
        return true;
    }
    // Caracteres estructurales de shell => comando.
    if s.contains('/')
        || s.contains('-')
        || s.contains('|')
        || s.contains('>')
        || s.contains('<')
        || s.contains('$')
        || s.contains('~')
        || s.contains('=')
        || s.contains('*')
        || s.contains('"')
        || s.contains('\'')
        || s.contains(':')
    {
        return true;
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let first = words[0];
    // Comandos comunes => comando.
    const COMMON: &[&str] = &[
        "ls", "cd", "cat", "grep", "find", "git", "docker", "curl", "echo", "mkdir", "rm",
        "cp", "mv", "touch", "open", "brew", "cargo", "npm", "pnpm", "yarn", "python",
        "python3", "pip", "node", "go", "make", "tar", "zip", "unzip", "ssh", "scp", "top",
        "ps", "kill", "which", "whereis", "man", "less", "head", "tail", "sed", "awk",
        "chmod", "chown", "ln", "df", "du", "env", "export", "source", "alias", "history",
        "clear", "pwd", "whoami", "date", "sleep", "wc", "sort", "uniq", "cut", "tr",
        "xargs", "sudo", "ffmpeg", "ollama", "rg", "fd", "bat", "eza", "vim", "nvim",
        "code", "zed", "lua", "rustup", "kubectl", "terraform", "ansible",
    ];
    if COMMON.contains(&first) {
        return true;
    }
    // 1-2 palabras => probablemente comando.
    if words.len() <= 2 {
        return true;
    }
    // 3+ palabras alfabéticas sin estructura => lenguaje natural.
    if words.len() >= 3 && first.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    true
}

/// Palabra (run de no-espacios) que contiene `col`. Para doble clic.
fn word_span(chars: &[char], col: usize) -> (usize, usize) {
    let n = chars.len();
    if n == 0 {
        return (0, 0);
    }
    let s = col.min(n - 1);
    let is_word = |c: char| !c.is_whitespace();
    if is_word(chars[s]) {
        let mut start = s;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = start;
        while end < n && is_word(chars[end]) {
            end += 1;
        }
        (start, end)
    } else {
        // cayeron sobre espacios: selecciona ese único carácter
        (s, (s + 1).min(n))
    }
}

/// Línea completa para copiar: si empieza con el prompt "> " se salta.
fn line_span_for_copy(chars: &[char]) -> (usize, usize) {
    let start = if chars.first() == Some(&'>') { 2 } else { 0 };
    (start, chars.len())
}

/// Ordena los extremos de una selección (inicio, fin).
fn sel_normalized(sel: &SelRange) -> (SelPt, SelPt) {
    let a = sel.anchor;
    let b = sel.active;
    if a.line < b.line || (a.line == b.line && a.col <= b.col) {
        (a, b)
    } else {
        (b, a)
    }
}

/// Texto plano de una pantalla (para copiar).
fn block_text(screen: &Screen) -> String {
    screen
        .lines
        .iter()
        .map(|l| {
            let s: String = l.iter().map(|c| c.ch).collect();
            s.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Texto de la salida de un bloque (usado por el smoke test).
pub fn block_text_of_output(block: &Block) -> String {
    block_text(&block.output)
}

/// El comando de un bloque: línea del prompt sin el "> " de yaat.
fn block_command_text(block: &Block) -> String {
    let mut s = block_text(&block.prompt);
    if let Some(rest) = s.strip_prefix('>') {
        s = rest.trim().to_string();
    }
    s
}

fn ctrl_byte(key: &Key) -> Option<u8> {
    Some(match key {
        Key::A => 0x01,
        Key::B => 0x02,
        Key::C => 0x03,
        Key::D => 0x04,
        Key::E => 0x05,
        Key::F => 0x06,
        Key::G => 0x07,
        Key::H => 0x08,
        Key::K => 0x0b,
        Key::L => 0x0c,
        Key::N => 0x0e,
        Key::P => 0x10,
        Key::R => 0x12,
        Key::T => 0x14,
        Key::U => 0x15,
        Key::W => 0x17,
        Key::Y => 0x19,
        Key::Z => 0x1a,
        _ => return None,
    })
}

impl eframe::App for YaatApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_all();
        ctx.request_repaint();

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
            .frame(egui::Frame::default().fill(WINDOW_BG).inner_margin(egui::Margin::same(6.0)))
            .show(ctx, |ui| self.render_blocks(ui));

        self.handle_selection(ctx);
        self.render_settings(ctx);
    }
}
