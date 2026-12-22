//! El harness: hilo del agente con bucle de herramientas.
//!
//! El modelo llama run_command / read_file / list_dir; cada llamada pasa
//! por la política de riesgo de `ai::is_read_only`: lo seguro corre solo,
//! lo destructivo espera tu aprobación.
//!
//! Los comandos del agente NO se escriben en tu PTY: corren en un `zsh -l -c`
//! aparte, sin TTY, con su propio cwd (persistente entre pasos), timeout,
//! paginadores desactivados y sin las API keys en el entorno. La UI los
//! muestra como bloques "sintéticos" en la pestaña. Así no hay carreras con
//! tu prompt, ni comandos tecleados dentro de un programa en curso, ni
//! `git log` colgado en `less`, y el exit code es exacto.

mod prompt;
mod shell;
pub mod subagents;
mod tools;

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use crate::provider::{self, AgentMsg};
use crate::secrets;

use prompt::{agent_tools, system_prompt, PLAN_PROMPT};
use shell::expand_home;
pub use shell::strip_ansi;
use subagents::handle_delegate;
use tools::{
    ask, handle_call, handle_mcp, validate_finish, Approval, Interactives, McpState, RunState,
};

/// Máximo de vueltas del bucle antes de declarar "suficiente".
/// Misiones con auto-instalación de herramientas gastan más pasos.
pub const MAX_STEPS: usize = 50;

/// Bytes de salida de un comando que llegan al modelo (cabeza + cola).
const MODEL_OUTPUT_HEAD: usize = 4_000;
const MODEL_OUTPUT_TAIL: usize = 4_000;
/// Bytes de salida que se guardan para el bloque de la UI (cabeza + cola).
const UI_OUTPUT_HEAD: usize = 128 * 1024;
const UI_OUTPUT_TAIL: usize = 128 * 1024;

/// Aviso a la UI de que hay algo nuevo (p. ej. `ctx.request_repaint()`).
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Un comando del agente ya ejecutado (para pintarlo como bloque).
#[derive(Clone, Debug)]
pub struct CmdRecord {
    pub cmd: String,
    /// Salida (stdout+stderr) recortada para la UI.
    pub output: String,
    pub exit: i32,
    /// Directorio donde corrió.
    pub cwd: String,
    pub duration: f64,
    pub timed_out: bool,
}

/// Un plan propuesto por /plan.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub task: String,
    pub title: String,
    pub summary: String,
    pub steps: Vec<String>,
}

/// Estado de un paso del plan mientras se ejecuta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Doing,
    Done,
    Skipped,
}

impl Plan {
    /// El plan como Markdown (para guardarlo o compartirlo).
    pub fn to_markdown(&self, states: &[StepState]) -> String {
        let mut md = format!("# {}\n\n", self.title.trim());
        md.push_str(&format!("**Tarea:** {}\n\n", self.task.trim()));
        if !self.summary.trim().is_empty() {
            md.push_str(self.summary.trim());
            md.push_str("\n\n");
        }
        md.push_str("## Pasos\n\n");
        for (i, s) in self.steps.iter().enumerate() {
            let mark = match states.get(i) {
                Some(StepState::Done) => "x",
                Some(StepState::Skipped) => "-",
                _ => " ",
            };
            md.push_str(&format!("- [{mark}] {}\n", s.trim()));
        }
        md
    }

    /// La misión que recibe el agente para ejecutar el plan aprobado.
    pub fn as_mission(&self) -> String {
        let mut m = format!(
            "{}\n\nEjecuta este PLAN APROBADO por el usuario, en orden. Antes de cada paso \
             llama a update_plan(step, \"doing\") y al terminarlo update_plan(step, \"done\") \
             (o \"skipped\" con una nota si no aplica). Si un paso resulta imposible o \
             peligroso, para y explícalo en finish.\n\nPLAN: {}\n",
            self.task.trim(),
            self.title.trim()
        );
        for (i, s) in self.steps.iter().enumerate() {
            m.push_str(&format!("{}. {}\n", i + 1, s.trim()));
        }
        m
    }

    /// Lee el plan de la llamada a propose_plan.
    fn from_call(task: &str, input: &serde_json::Value) -> Option<Plan> {
        let steps: Vec<String> = input["steps"]
            .as_array()?
            .iter()
            .filter_map(|s| s.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .take(30)
            .collect();
        if steps.is_empty() {
            return None;
        }
        Some(Plan {
            task: task.to_string(),
            title: input["title"]
                .as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or("Plan")
                .to_string(),
            summary: input["summary"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string(),
            steps,
        })
    }
}

/// Carpeta donde se guardan los planes (`~/.config/yaat/plans`).
pub fn plans_dir() -> Option<PathBuf> {
    crate::config::yaat_dir().map(|d| d.join("plans"))
}

/// Guarda el plan como .md y devuelve la ruta.
pub fn save_plan(plan: &Plan, states: &[StepState]) -> Result<PathBuf, String> {
    let dir = plans_dir().ok_or("sin HOME")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let slug: String = plan
        .title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .take(8)
        .collect::<Vec<_>>()
        .join("-");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!(
        "{stamp}-{}.md",
        if slug.is_empty() { "plan" } else { &slug }
    ));
    std::fs::write(&path, plan.to_markdown(states)).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Qué hace el agente: una misión normal, planificar (solo lectura) o
/// ejecutar un plan aprobado.
#[derive(Clone, Debug)]
pub enum Mode {
    Mission,
    Plan,
    Execute(Plan),
}

/// Análisis individual devuelto por un subagente de solo lectura.
#[derive(Clone, Debug)]
pub struct SubagentReport {
    /// Archivo o carpeta analizada.
    pub target: String,
    /// Análisis en Markdown (ya redactado y acotado).
    pub analysis: String,
    pub ok: bool,
    /// `.md` temporal con este análisis individual, si se pudo escribir.
    pub report_path: Option<std::path::PathBuf>,
}

/// Eventos: hilo del agente -> UI.
pub enum AgentEvent {
    /// Paso visible del log.
    Step(String),
    /// Algo que necesita tu aprobación (⏎ / esc). `session` = son teclas
    /// para un programa interactivo (se puede aprobar toda la sesión).
    NeedApproval {
        what: String,
        session: bool,
        /// Cambio propuesto a un archivo (diff unificado), si es una edición.
        diff: Option<String>,
        /// Textos propios de los tres botones (aprobar, «todo», rechazar),
        /// para preguntas que no son aprobaciones (p. ej. «¿sigo esperando?»).
        labels: Option<[String; 3]>,
    },
    /// Pantalla actual de un programa interactivo del agente.
    Screen {
        id: usize,
        command: String,
        text: String,
        exited: Option<i32>,
    },
    /// Se cerró un programa interactivo.
    ScreenClosed(usize),
    /// Los subagentes de `delegate_analysis` terminaron: sus análisis individuales.
    Subagents(Vec<SubagentReport>),
    /// /plan terminó: el plan propuesto, para revisarlo.
    Plan(Plan),
    /// Avance de un paso del plan en ejecución (índice desde 0).
    PlanStep(usize, StepState),
    /// Empezó a correr un comando (para mostrar "corriendo…").
    Running(String),
    /// Avance del comando que corre: tiempo, bytes y últimas líneas.
    Progress(String),
    /// Terminó un comando: la UI lo pinta como bloque.
    CmdFinished(CmdRecord),
    Done(String),
    Error(String),
}

/// Control: UI -> hilo del agente.
pub enum AgentControl {
    Approve,
    /// Aprobar esto y todo lo que siga en el mismo programa interactivo.
    ApproveSession,
    Deny,
    Abort,
}

/// Estado del agente que vive en la sesión (lo maneja la UI).
pub struct AgentHandle {
    /// Log de pasos para render.
    pub steps: Vec<String>,
    /// Misión original y carpeta inicial, para el reporte.
    pub mission: String,
    pub cwd: String,
    /// Reporte en Markdown (archivo temporal) de esta misión, si se generó.
    pub report_path: Option<std::path::PathBuf>,
    /// Análisis individuales de los subagentes lanzados por la misión.
    pub subagent_reports: Vec<SubagentReport>,
    /// Resumen final de la misión (el texto de finish), para el panel/reporte.
    pub summary: Option<String>,
    pub control: Sender<AgentControl>,
    pub events: Receiver<AgentEvent>,
    /// Comando corriendo ahora mismo.
    pub running: Option<String>,
    /// Comando destructivo esperando tu ⏎.
    pub pending_approve: Option<String>,
    /// Lo pendiente son teclas para un programa interactivo.
    pub pending_session: bool,
    /// Diff de la edición pendiente de aprobación.
    pub pending_diff: Option<String>,
    /// Textos propios de los botones de la pregunta pendiente.
    pub pending_labels: Option<[String; 3]>,
    /// El comando que corre, sin el avance.
    running_base: String,
    /// Programas interactivos abiertos: (id, comando, pantalla, exit).
    pub screens: Vec<(usize, String, String, Option<i32>)>,
    /// Plan propuesto (en /plan) o en ejecución, con el estado de cada paso.
    pub plan: Option<(Plan, Vec<StepState>)>,
    /// Es una planificación (/plan), no una misión.
    pub planning: bool,
    /// El hilo terminó (el log sigue visible hasta que lo ocultes).
    pub done: bool,
}

/// Lo que la UI debe hacer tras aplicar un evento al handle.
pub enum Applied {
    Nothing,
    /// Pide aprobación (para avisar si nadie está mirando).
    Approval,
    /// Terminó un comando: pintarlo como bloque.
    Cmd(CmdRecord),
    /// Terminó la misión con este resumen.
    Done(String),
    /// Terminó con error.
    Failed(String),
}

impl AgentHandle {
    /// Aplica un evento del hilo al estado visible.
    pub fn apply(&mut self, ev: AgentEvent) -> Applied {
        match ev {
            AgentEvent::Step(text) => {
                self.steps.push(text);
                if self.steps.len() > 60 {
                    let excess = self.steps.len() - 60;
                    self.steps.drain(0..excess);
                }
            }
            AgentEvent::NeedApproval {
                what,
                session,
                diff,
                labels,
            } => {
                self.pending_approve = Some(what);
                self.pending_session = session;
                self.pending_diff = diff;
                self.pending_labels = labels;
                return Applied::Approval;
            }
            AgentEvent::Screen {
                id,
                command,
                text,
                exited,
            } => match self.screens.iter_mut().find(|s| s.0 == id) {
                Some(s) => {
                    s.2 = text;
                    s.3 = exited;
                }
                None => self.screens.push((id, command, text, exited)),
            },
            AgentEvent::ScreenClosed(id) => self.screens.retain(|s| s.0 != id),
            AgentEvent::Subagents(list) => {
                self.subagent_reports.extend(list);
            }
            AgentEvent::Plan(p) => {
                let n = p.steps.len();
                self.plan = Some((p, vec![StepState::Pending; n]));
            }
            AgentEvent::PlanStep(i, st) => {
                if let Some((_, states)) = self.plan.as_mut() {
                    if let Some(x) = states.get_mut(i) {
                        *x = st;
                    }
                }
            }
            AgentEvent::Running(cmd) => {
                self.running_base = cmd.clone();
                self.running = Some(cmd);
            }
            AgentEvent::Progress(p) => {
                if self.running.is_some() {
                    self.running = Some(format!("{} · {p}", self.running_base));
                }
            }
            AgentEvent::CmdFinished(rec) => {
                self.running = None;
                return Applied::Cmd(rec);
            }
            AgentEvent::Done(summary) => {
                self.done = true;
                self.running = None;
                self.screens.clear();
                // El texto completo va al panel de reporte (Markdown); aquí solo se guarda
                // para la línea de estado, sin volcar varias líneas en el log del terminal.
                self.summary = Some(summary.clone());
                return Applied::Done(summary);
            }
            AgentEvent::Error(e) => {
                self.done = true;
                self.running = None;
                self.summary = Some(format!("error: {e}"));
                self.steps.push(format!("◆ error: {e}"));
                return Applied::Failed(e);
            }
        }
        Applied::Nothing
    }

    /// Responde a la aprobación pendiente.
    pub fn answer(&mut self, c: AgentControl) {
        self.pending_approve = None;
        self.pending_diff = None;
        self.pending_labels = None;
        let _ = self.control.send(c);
    }

    /// Pide al hilo que pare (cerrar pestaña, esc). Si el hilo ya no
    /// existe, no pasa nada.
    pub fn abort(&mut self) {
        self.pending_approve = None;
        let _ = self.control.send(AgentControl::Abort);
    }
}

/// Lanza el hilo del agente para una misión.
pub fn spawn(task: &str, cwd: &str, notify: Notify) -> AgentHandle {
    spawn_mode(task, cwd, notify, Mode::Mission)
}

/// Lanza el agente en el modo pedido (misión, /plan o ejecutar un plan).
pub fn spawn_mode(task: &str, cwd: &str, notify: Notify, mode: Mode) -> AgentHandle {
    spawn_full(task, cwd, notify, mode, None)
}

/// Una misión que trabaja en otra máquina por SSH: sus comandos, lecturas
/// y ediciones pasan por `ssh host`. `cwd` es una carpeta de esa máquina.
pub fn spawn_remote(task: &str, cwd: &str, notify: Notify, host: &str) -> AgentHandle {
    spawn_full(task, cwd, notify, Mode::Mission, Some(host.to_string()))
}

fn spawn_full(
    task: &str,
    cwd: &str,
    notify: Notify,
    mode: Mode,
    remote: Option<String>,
) -> AgentHandle {
    let (ev_tx, ev_rx) = channel::<AgentEvent>();
    let (ctl_tx, ctl_rx) = channel::<AgentControl>();
    let task = task.to_string();
    let cwd = if remote.is_some() {
        if cwd.trim().is_empty() {
            "~".to_string()
        } else {
            cwd.trim().to_string()
        }
    } else {
        expand_home(cwd)
    };
    let planning = matches!(mode, Mode::Plan);
    let plan = match &mode {
        Mode::Execute(p) => Some((p.clone(), vec![StepState::Pending; p.steps.len()])),
        _ => None,
    };
    let mission = task.clone();
    let initial_cwd = cwd.clone();
    std::thread::spawn(move || {
        let ev = Events { tx: ev_tx, notify };
        run(task, cwd, &ev, ctl_rx, mode, remote)
    });
    AgentHandle {
        steps: Vec::new(),
        mission,
        cwd: initial_cwd,
        report_path: None,
        subagent_reports: Vec::new(),
        summary: None,
        control: ctl_tx,
        events: ev_rx,
        running: None,
        pending_approve: None,
        pending_session: false,
        pending_diff: None,
        pending_labels: None,
        running_base: String::new(),
        screens: Vec::new(),
        plan,
        planning,
        done: false,
    }
}

/// Emisor de eventos: avisa a la UI y detecta si la pestaña se cerró.
struct Events {
    tx: Sender<AgentEvent>,
    notify: Notify,
}

impl Events {
    /// false = la UI ya no escucha (pestaña cerrada): hay que parar.
    fn send(&self, ev: AgentEvent) -> bool {
        let ok = self.tx.send(ev).is_ok();
        (self.notify)();
        ok
    }
}

#[derive(Debug)]
enum Halt {
    /// Abortado por el usuario.
    Abort,
    /// La UI desapareció (pestaña cerrada): parar sin gastar más tokens.
    Gone,
}

fn run(
    task: String,
    mut cwd: String,
    ev: &Events,
    ctl: Receiver<AgentControl>,
    mode: Mode,
    remote: Option<String>,
) {
    // las misiones usan el modelo del agente si hay uno configurado; /plan,
    // el de planificación (si no hay, el del agente)
    let cfg = if matches!(mode, Mode::Plan) {
        crate::config::get().for_plan()
    } else {
        crate::config::get().for_agent()
    };
    let provider = provider::from_config(&cfg);
    let known_secrets = crate::secrets::all_secrets(&cfg, &crate::drive::load().envs);
    let timeout = Duration::from_secs(cfg.agent_timeout.max(5));
    let rules = crate::rules::collect(&cwd);
    let mut system = system_prompt(&cwd, timeout.as_secs());
    if matches!(mode, Mode::Plan) {
        system.push_str(PLAN_PROMPT);
    }
    system.push_str(&rules.prompt_section());
    let mut tools = agent_tools(&mode);
    let planning = matches!(mode, Mode::Plan);
    let mission = match &mode {
        Mode::Execute(p) => p.as_mission(),
        _ => task.clone(),
    };
    let mut inter = Interactives {
        remote: remote.clone(),
        auto_mode: cfg.agent_auto,
        edits_trusted: cfg.agent_auto,
        ..Default::default()
    };
    if let Some(h) = &remote {
        system.push_str(&format!(
            "\n\nMÁQUINA REMOTA: trabajas en {h} por SSH (no en la máquina del usuario). \
             Tu cwd allí es {cwd}. run_command, read_file, list_dir, edit_file, write_file y \
             start_interactive actúan en {h}."
        ));
    }
    let mut messages = vec![AgentMsg::User(mission)];
    let head = match &mode {
        Mode::Mission => {
            // una línea en el log: las misiones largas (revisión) traen el diff
            let first = task.lines().next().unwrap_or("").trim();
            let mut h: String = first.chars().take(140).collect();
            if h.len() < first.len() || task.lines().count() > 1 {
                h.push('…');
            }
            format!("misión: {h}")
        }
        Mode::Plan => format!("planificando: {task}"),
        Mode::Execute(p) => format!("ejecutando el plan «{}» ({} pasos)", p.title, p.steps.len()),
    };
    if !ev.send(AgentEvent::Step(head)) {
        return;
    }
    if let Some(s) = rules.summary() {
        if !ev.send(AgentEvent::Step(s)) {
            return;
        }
    }
    // servidores MCP activos: sus herramientas se suman a las del agente
    let mut mcp = McpState::default();
    // los MCP corren en esta máquina: una misión remota no los conecta
    let servers: Vec<crate::mcp::Server> = if remote.is_some() {
        Vec::new()
    } else {
        crate::mcp::load()
            .into_iter()
            .filter(|s| s.enabled)
            .collect()
    };
    // (los tokens MCP ya están en known_secrets vía secrets::all_secrets)
    for s in &servers {
        if !ev.send(AgentEvent::Step(format!("MCP {}: conectando…", s.name))) {
            return;
        }
        let r = crate::mcp::Client::connect(s, Duration::from_secs(60)).and_then(|mut c| {
            let list = c.list_tools()?;
            Ok((c, list))
        });
        match r {
            Ok((client, list)) => {
                let mut n = 0;
                for t in list {
                    // en /plan, solo lo que el servidor marca de solo lectura
                    if matches!(mode, Mode::Plan) && !t.read_only {
                        continue;
                    }
                    let mut desc = format!("[MCP {}] {}", t.server, t.description);
                    crate::text::truncate_chars(&mut desc, 1000);
                    if let Some(a) = tools.as_array_mut() {
                        a.push(serde_json::json!({
                            "type": "function",
                            "function": { "name": t.exposed(), "description": desc, "parameters": t.schema }
                        }));
                    }
                    mcp.tools.insert(t.exposed(), (t, s.trusted));
                    n += 1;
                }
                mcp.clients.insert(s.name.clone(), client);
                if !ev.send(AgentEvent::Step(format!(
                    "MCP {}: {n} herramientas",
                    s.name
                ))) {
                    return;
                }
            }
            Err(e) => {
                if !ev.send(AgentEvent::Step(format!(
                    "MCP {}: no conectó ({e})",
                    s.name
                ))) {
                    return;
                }
            }
        }
    }

    // Estado de la última acción (para auditar el finish, nivel 3)
    let mut state = RunState {
        last_cmd: None,
        last_exit: None,
    };

    loop {
        for _ in 0..MAX_STEPS {
            // abort pendiente (llega mientras esperábamos al modelo)
            match ctl.try_recv() {
                Ok(AgentControl::Abort) => {
                    ev.send(AgentEvent::Done("abortado por el usuario".into()));
                    return;
                }
                Err(TryRecvError::Disconnected) => return,
                _ => {}
            }
            let turn = match provider::chat_with(provider.as_ref(), &system, &messages, &tools) {
                Ok(t) => t,
                Err(e) => {
                    ev.send(AgentEvent::Error(e));
                    return;
                }
            };

            // PROTOCOLO (nivel 2): la única salida de la misión es finish.
            if turn.calls.is_empty() {
                // texto libre NO cierra la misión: devolvemos al modelo al protocolo
                if !turn.text.trim().is_empty() {
                    messages.push(AgentMsg::Assistant {
                        text: turn.text.clone(),
                        calls: Vec::new(),
                        reasoning: turn.reasoning.clone(),
                    });
                }
                messages.push(AgentMsg::User(if planning {
                    "No respondas con texto: entrega el plan llamando a \
                 propose_plan(title, summary, steps). Si te falta información, \
                 sigue investigando con las herramientas de solo lectura."
                        .into()
                } else {
                    "No cierres con texto: la única forma de terminar es llamar a \
                 finish(status, evidence). Si la misión está completa, verifica el \
                 resultado (run_command / read_file) y llama a finish describiendo \
                 QUÉ comprobaste y su resultado; si necesitas más pasos, sigue \
                 usando las herramientas."
                        .into()
                }));
                continue;
            }

            messages.push(AgentMsg::Assistant {
                text: turn.text.clone(),
                calls: turn.calls.clone(),
                reasoning: turn.reasoning.clone(),
            });
            for call in turn.calls {
                if planning && call.name == "propose_plan" {
                    match Plan::from_call(&task, &call.input) {
                        Some(plan) => {
                            let n = plan.steps.len();
                            ev.send(AgentEvent::Plan(plan));
                            ev.send(AgentEvent::Done(format!(
                            "plan listo: {n} pasos · revísalo y ejecútalo, ajústalo o descártalo"
                        )));
                            return;
                        }
                        None => {
                            messages.push(AgentMsg::ToolResult {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                content: "el plan necesita al menos un paso en steps".into(),
                            });
                            continue;
                        }
                    }
                }
                if call.name == "update_plan" {
                    let step = call.input["step"].as_u64().unwrap_or(0) as usize;
                    let st = match call.input["status"].as_str() {
                        Some("doing") => StepState::Doing,
                        Some("skipped") => StepState::Skipped,
                        _ => StepState::Done,
                    };
                    let ok =
                        matches!(&mode, Mode::Execute(p) if step >= 1 && step <= p.steps.len());
                    let content = if ok {
                        ev.send(AgentEvent::PlanStep(step - 1, st));
                        if let Some(note) =
                            call.input["note"].as_str().filter(|n| !n.trim().is_empty())
                        {
                            ev.send(AgentEvent::Step(format!("paso {step}: {note}")));
                        }
                        "ok".to_string()
                    } else {
                        format!("no hay paso {step} en el plan")
                    };
                    messages.push(AgentMsg::ToolResult {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        content,
                    });
                    continue;
                }
                if call.name == "finish" {
                    // NIVELES 2+3: el finish pasa por validación mecánica de la app
                    match validate_finish(&call, &state, &cwd) {
                        Ok(summary) => {
                            ev.send(AgentEvent::Done(summary));
                            return;
                        }
                        Err(reject) => {
                            if !ev.send(AgentEvent::Step(
                                "finish rechazado: la evidencia no pasó la validación".into(),
                            )) {
                                return;
                            }
                            messages.push(AgentMsg::ToolResult {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                content: reject,
                            });
                        }
                    }
                    continue;
                }
                if call.name == "delegate_analysis" {
                    if remote.is_some() {
                        messages.push(AgentMsg::ToolResult {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            content:
                                "delegate_analysis no está disponible en misiones remotas por SSH; \
                                  usa read_file, list_dir o run_command allí."
                                    .into(),
                        });
                        continue;
                    }
                    match handle_delegate(&call, &cwd, &cfg, timeout, &known_secrets, ev, &ctl) {
                        Ok(content) => messages.push(AgentMsg::ToolResult {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            content: secrets::redact(&content, &known_secrets),
                        }),
                        Err(Halt::Abort) => {
                            ev.send(AgentEvent::Done("abortado por el usuario".into()));
                            return;
                        }
                        Err(Halt::Gone) => return,
                    }
                    continue;
                }
                if mcp.tools.contains_key(&call.name) {
                    match handle_mcp(&call, timeout, ev, &ctl, &mut mcp) {
                        Ok(content) => messages.push(AgentMsg::ToolResult {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            content: secrets::redact(&content, &known_secrets),
                        }),
                        Err(Halt::Abort) => {
                            ev.send(AgentEvent::Done("abortado por el usuario".into()));
                            return;
                        }
                        Err(Halt::Gone) => return,
                    }
                    continue;
                }
                // en /plan nada que modifique: se rechaza sin preguntar
                if planning {
                    let cmd = call.input["command"].as_str().unwrap_or_default();
                    let blocked = match call.name.as_str() {
                        "run_command" => !crate::ai::is_read_only(cmd),
                        "read_file" | "read_files" | "list_dir" => false,
                        _ => true,
                    };
                    if blocked {
                        let _ = ev.send(AgentEvent::Step(format!("(plan) no se ejecuta: {cmd}")));
                        messages.push(AgentMsg::ToolResult {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            content: "MODO PLAN: eso modificaría algo o no está disponible, así \
                                  que no se ejecutó. Inclúyelo como paso del plan."
                                .into(),
                        });
                        continue;
                    }
                }
                match handle_call(&call, &mut cwd, timeout, ev, &ctl, &mut inter) {
                    Ok(outcome) => {
                        if let Some(exit) = outcome.exit {
                            state.last_exit = Some(exit);
                            state.last_cmd = call.input["command"]
                                .as_str()
                                .map(str::to_string)
                                .or_else(|| {
                                    (call.name == "delegate_coding_agent").then(|| {
                                        format!(
                                            "delegate_coding_agent({})",
                                            call.input["agent"].as_str().unwrap_or("?")
                                        )
                                    })
                                });
                        }
                        messages.push(AgentMsg::ToolResult {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            content: secrets::redact(&outcome.content, &known_secrets),
                        });
                    }
                    Err(Halt::Abort) => {
                        ev.send(AgentEvent::Done("abortado por el usuario".into()));
                        return;
                    }
                    Err(Halt::Gone) => return,
                }
            }
        }
        // fin del bloque de pasos: el usuario decide si sigue
        match ask(
            format!("Llevo {MAX_STEPS} pasos sin terminar. ¿Continúo otros {MAX_STEPS}?"),
            false,
            ev,
            &ctl,
        ) {
            Ok(Approval::Yes | Approval::Session) => {
                messages.push(AgentMsg::User(
                    "El usuario autorizó continuar: sigue con la misión.".into(),
                ));
            }
            Ok(_) => {
                ev.send(AgentEvent::Done(if planning {
                    "detenido en el límite de pasos sin plan: prueba con una tarea más concreta"
                        .into()
                } else {
                    "detenido en el límite de pasos por decisión del usuario".into()
                }));
                return;
            }
            Err(Halt::Abort) => {
                ev.send(AgentEvent::Done("abortado por el usuario".into()));
                return;
            }
            Err(Halt::Gone) => return,
        }
    }
}

#[cfg(test)]
mod tests;
