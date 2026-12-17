//! El harness: hilo del agente con bucle de herramientas.
//!
//! El modelo llama run_command / read_file / list_dir; cada llamada pasa
//! por la política de riesgo de `ai::is_read_only`: lo seguro corre solo,
//! lo destructivo se presenta al usuario para aprobar. Los comandos se
//! ejecutan en el PTY real de la sesión (se ven como bloques normales)
//! y su salida vuelve al modelo.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

use crate::provider::{self, AgentMsg, ToolCall};

/// Máximo de vueltas del bucle antes de declarar "suficiente".
/// Misiones con auto-instalación de herramientas gastan más pasos.
pub const MAX_STEPS: usize = 24;

/// Eventos: hilo del agente -> UI.
pub enum AgentEvent {
    /// Paso visible del log.
    Step(String),
    /// Pedir ejecutar `cmd` en el PTY de la sesión.
    RunCmd { cmd: String, safe: bool },
    Done(String),
    Error(String),
}

/// Control: UI -> hilo del agente.
pub enum AgentControl {
    Approve,
    Deny,
    Abort,
    CmdResult { exit: i32, output: String },
}

/// Estado del agente que vive en la sesión (lo maneja la UI).
pub struct AgentHandle {
    /// Log de pasos para render.
    pub steps: Vec<String>,
    pub control: Sender<AgentControl>,
    pub events: Receiver<AgentEvent>,
    /// Comando en curso esperando que el bloque termine.
    pub pending_run: Option<String>,
    /// Índice del bloque que corre el comando (inmune al push del prompt
    /// nuevo que llega justo después del exit: D y A viajan juntos).
    pub pending_run_idx: Option<usize>,
    /// Comando destructivo esperando tu ⏎.
    pub pending_approve: Option<String>,
    /// El hilo terminó (el log sigue visible hasta que lo ocultes).
    pub done: bool,
}

/// Lanza el hilo del agente para una misión.
pub fn spawn(task: &str, cwd: &str) -> AgentHandle {
    let (ev_tx, ev_rx) = channel::<AgentEvent>();
    let (ctl_tx, ctl_rx) = channel::<AgentControl>();
    let task = task.to_string();
    let cwd = cwd.to_string();
    std::thread::spawn(move || run(task, cwd, ev_tx, ctl_rx));
    AgentHandle {
        steps: Vec::new(),
        control: ctl_tx,
        events: ev_rx,
        pending_run: None,
        pending_run_idx: None,
        pending_approve: None,
        done: false,
    }
}

fn run(task: String, cwd: String, ev: Sender<AgentEvent>, ctl: Receiver<AgentControl>) {
    let os = crate::platform::OS_LABEL;
    let system = format!(
        "Eres un agente de terminal trabajando en {cwd} ({os}, zsh), a través de un \
         terminal de bloques. Ese directorio es tu cwd y punto de partida. \
         Herramientas: run_command (ejecuta en el shell real del usuario; los comandos \
         de solo lectura se auto-apruban, los que crean, borran, sobrescriben o \
         instalan requieren aprobación humana), read_file (lee un archivo), list_dir \
         (lista un directorio). Reglas: nunca uses comandos interactivos (top, vim, \
         less, tail -f) ni sudo; si la misión menciona un archivo o proyecto que no \
         está en el cwd, BÚSCALO con run_command (find o ls en $HOME y rutas \
         razonables) antes de declarar que no existe, y si lo encuentras en otra \
         ruta, trabaja ahí; si necesitas una herramienta que no está instalada \
         (p. ej. transcribir audio requiere whisper), NO te rindas: verifica con \
         'command -v' o 'which', instálala tú mismo (en macOS prefiere brew, en \
         Linux apt/dnf; según \
         el caso pip/pipx, cargo install o npm) y sigue — la instalación te pedirá \
         aprobación al usuario; si tras instalar el binario no se encuentra, \
         reintenta con la ruta completa o añadiendo el PATH al mismo comando; \
         verifica cada resultado antes del siguiente paso; sé breve. Cuando \
         completes la misión (o no puedas seguir), responde con un resumen corto \
         sin llamar más herramientas, excepto vía finish(status, evidence): la \
         misión SOLO se cierra llamando a esa herramienta — status 'done' si la \
         cumpliste, con evidence = qué comprobaste y con qué resultado (el exit \
         code que lo confirma o el archivo creado con su contenido), o 'failed' \
         si no puedes. Un finish sin evidencia concreta será rechazado."
    );
    let tools = provider::tools_schema();
    let mut messages = vec![AgentMsg::User(task.clone())];
    let _ = ev.send(AgentEvent::Step(format!("misión: {task}")));
    // Estado de la última acción (para auditar el finish, nivel 3)
    let mut state = RunState {
        last_cmd: None,
        last_exit: None,
    };

    for _ in 0..MAX_STEPS {
        // abort pendiente (llega mientras esperábamos al modelo)
        if matches!(ctl.try_recv(), Ok(AgentControl::Abort)) {
            let _ = ev.send(AgentEvent::Done("abortado por el usuario".into()));
            return;
        }
        let turn = match provider::chat(&system, &messages, &tools) {
            Ok(t) => t,
            Err(e) => {
                let _ = ev.send(AgentEvent::Error(e));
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
                });
            }
            messages.push(AgentMsg::User(
                "No cierres con texto: la única forma de terminar es llamar a \
                 finish(status, evidence). Si la misión está completa, verifica el \
                 resultado (run_command / read_file) y llama a finish describiendo \
                 QUÉ comprobaste y su resultado; si necesitas más pasos, sigue \
                 usando las herramientas."
                    .into(),
            ));
            continue;
        }

        messages.push(AgentMsg::Assistant {
            text: turn.text.clone(),
            calls: turn.calls.clone(),
        });
        for call in turn.calls {
            if call.name == "finish" {
                // NIVELES 2+3: el finish pasa por validación mecánica de la app
                match validate_finish(&call, &state, &cwd) {
                    Ok(summary) => {
                        let _ = ev.send(AgentEvent::Done(summary));
                        return;
                    }
                    Err(reject) => {
                        let _ = ev.send(AgentEvent::Step(
                            "finish rechazado: la evidencia no pasó la validación".into(),
                        ));
                        messages.push(AgentMsg::ToolResult {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            content: reject,
                        });
                    }
                }
                continue;
            }
            match handle_call(&call, &ev, &ctl) {
                Ok(content) => {
                    // trackear la última acción (verificación del finish, nivel 3)
                    if call.name == "run_command" {
                        if let Some(rest) = content.strip_prefix("exit ") {
                            if let Some(nstr) = rest.split('\n').next() {
                                state.last_exit = nstr.trim().parse::<i32>().ok();
                            }
                            state.last_cmd =
                                call.input["command"].as_str().map(str::to_string);
                        }
                    }
                    messages.push(AgentMsg::ToolResult {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        content,
                    });
                }
                Err(Halt::Abort) => {
                    let _ = ev.send(AgentEvent::Done("abortado por el usuario".into()));
                    return;
                }
            }
        }
    }
    let _ = ev.send(AgentEvent::Done("límite de pasos alcanzado".into()));
}

/// Estado de la última acción del agente (para auditar el finish).
struct RunState {
    last_cmd: Option<String>,
    last_exit: Option<i32>,
}

/// NIVEL 2 + 3: un finish solo cierra la misión si trae evidencia real
/// (nivel 2) y la evidencia se sostiene contra los hechos (nivel 3):
/// el último comando debe haber tenido éxito y los archivos citados
/// deben existir de verdad en disco.
fn validate_finish(call: &ToolCall, state: &RunState, cwd: &str) -> Result<String, String> {
    let status = call.input["status"].as_str().unwrap_or("done").to_string();
    let evidence = call.input["evidence"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();

    // NIVEL 2: evidencia presente y con sustancia
    if evidence.chars().count() < 12 {
        return Err(format!(
            "RECHAZADO: finish sin evidencia real (“{evidence}”). Ejecuta una \
             verificación (run_command / read_file) y vuelve a llamar finish \
             describiendo QUÉ comprobaste y su resultado."
        ));
    }

    if status == "done" {
        // NIVEL 3, regla 1: no puedes declarar 'done' si tu última acción falló
        if let (Some(cmd), Some(exit)) = (&state.last_cmd, state.last_exit) {
            if exit != 0 {
                return Err(format!(
                    "RECHAZADO: tu último comando fue “{cmd}” y terminó con exit \
                     {exit}. Un finish('done') requiere que tu última acción haya \
                     tenido éxito: arréglalo y verifica, o declara status='failed'."
                ));
            }
        }
        // NIVEL 3, regla 2: los archivos que cites deben existir de verdad
        let missing = missing_paths(&evidence, cwd);
        if !missing.is_empty() {
            return Err(format!(
                "RECHAZADO: citas archivos que NO existen: {}. Comprueba las \
                 rutas reales (run_command / read_file) y corrige tu evidencia.",
                missing.join(", ")
            ));
        }
    }

    let summary = if status == "failed" {
        format!("no se pudo completar — {evidence}")
    } else {
        format!("misión cumplida — evidencia: {evidence}")
    };
    Ok(summary)
}

/// Paths citados en la evidencia que no existen en disco.
fn missing_paths(evidence: &str, cwd: &str) -> Vec<String> {
    let mut missing = Vec::new();
    for tok in evidence.split_whitespace() {
        let t = tok
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '.' && c != '-' && c != '_');
        if t.chars().count() < 3 || t.starts_with("http") {
            continue;
        }
        let base = t.split('.').next().unwrap_or(t);
        let ext = t.rsplit('.').next().unwrap_or(t);
        let looks_file = t.contains('.')
            && base.chars().count() >= 2
            && (2..=4).contains(&ext.chars().count())
            && ext.chars().all(|c| c.is_ascii_alphabetic());
        let looks_path = t.contains('/');
        if !(looks_path || looks_file) {
            continue;
        }
        let path = std::path::Path::new(t);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::path::Path::new(cwd).join(path)
        };
        if !full.exists() {
            missing.push(t.to_string());
        }
        if missing.len() >= 5 {
            break;
        }
    }
    missing
}

enum Halt {
    Abort,
}

fn handle_call(
    call: &ToolCall,
    ev: &Sender<AgentEvent>,
    ctl: &Receiver<AgentControl>,
) -> Result<String, Halt> {
    match call.name.as_str() {
        "read_file" => {
            let path = call.input["path"].as_str().unwrap_or(".");
            let _ = ev.send(AgentEvent::Step(format!("read_file: {path}")));
            Ok(read_file(path))
        }
        "list_dir" => {
            let path = call.input["path"].as_str().unwrap_or(".");
            let _ = ev.send(AgentEvent::Step(format!("list_dir: {path}")));
            Ok(list_dir(path))
        }
        "run_command" => {
            let cmd = call
                .input["command"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            if cmd.is_empty() {
                return Ok("comando vacío".into());
            }
            let safe = crate::ai::is_read_only(&cmd);
            let _ = ev.send(AgentEvent::Step(format!("run: {cmd}")));
            let _ = ev.send(AgentEvent::RunCmd { cmd, safe });
            // la UI ejecuta (o pide confirmación) y responde aquí:
            loop {
                match ctl.recv_timeout(Duration::from_secs(1800)) {
                    Ok(AgentControl::CmdResult { exit, output }) => {
                        return Ok(format!("exit {exit}\n{output}"));
                    }
                    Ok(AgentControl::Deny) => {
                        return Ok("el usuario DENEGÓ este comando. No lo ejecutaste; \
                                   ajusta el plan o termina."
                            .into());
                    }
                    Ok(AgentControl::Abort) => return Err(Halt::Abort),
                    Ok(AgentControl::Approve) => {} // ya ejecutó; espera CmdResult
                    Err(_) => return Ok("sin respuesta de la UI (timeout)".into()),
                }
            }
        }
        _ => Ok(format!("herramienta desconocida: {}", call.name)),
    }
}

fn read_file(path: &str) -> String {
    match std::fs::read_to_string(path) {
        Ok(s) => {
            let total = s.lines().count();
            let mut out: String = s.lines().take(500).collect::<Vec<_>>().join("\n");
            if total > 500 {
                out.push_str("\n…(truncado: el archivo tiene más líneas)");
            }
            if out.len() > 20_000 {
                out.truncate(20_000);
                out.push_str("\n…(truncado)");
            }
            out
        }
        Err(e) => format!("error leyendo {path}: {e}"),
    }
}

fn list_dir(path: &str) -> String {
    match std::fs::read_dir(path) {
        Ok(entries) => {
            let mut names: Vec<String> = entries
                .filter_map(|e| e.ok())
                .take(300)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names.join("\n")
        }
        Err(e) => format!("error listando {path}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn finish_call(status: &str, evidence: &str) -> ToolCall {
        ToolCall {
            id: "f".into(),
            name: "finish".into(),
            input: json!({ "status": status, "evidence": evidence }),
        }
    }

    fn state_ok() -> RunState {
        RunState {
            last_cmd: Some("ls".into()),
            last_exit: Some(0),
        }
    }

    #[test]
    fn nivel2_rechaza_evidencia_vacia() {
        let r = validate_finish(&finish_call("done", "hecho"), &state_ok(), ".");
        assert!(r.is_err());
    }

    #[test]
    fn nivel2_acepta_evidencia_real() {
        let r = validate_finish(
            &finish_call("done", "exit 0 de ls: hay 12 archivos"),
            &state_ok(),
            ".",
        );
        assert!(r.is_ok());
    }

    #[test]
    fn nivel3_rechaza_done_con_ultimo_comando_fallido() {
        let state = RunState {
            last_cmd: Some("grep nada archivo".into()),
            last_exit: Some(1),
        };
        let r = validate_finish(
            &finish_call("done", "todo quedó verificado correctamente"),
            &state,
            ".",
        );
        assert!(r.is_err());
    }

    #[test]
    fn nivel3_rechaza_archivo_inexistente() {
        let r = validate_finish(
            &finish_call("done", "creé resultado_final.xyz con el contenido"),
            &state_ok(),
            ".",
        );
        assert!(r.is_err());
    }

    #[test]
    fn nivel3_acepta_archivo_real() {
        let r = validate_finish(
            &finish_call("done", "verifiqué Cargo.toml con el contenido correcto"),
            &state_ok(),
            ".",
        );
        assert!(r.is_ok());
    }
}
