use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::provider::ToolCall;
use crate::secrets;

use super::shell::{
    head_tail, list_dir, read_file, remote_cd, remote_path, remote_read, remote_read_raw,
    remote_write, resolve, run_shell, run_shell_watched, run_ssh, run_ssh_watched, sh_quote,
    spawn_and_wait, ssh_command, strip_ansi, Detached, Patience, Snapshot, Watcher, SCRUB_ENV,
};
use super::{
    AgentControl, AgentEvent, CmdRecord, Events, Halt, MODEL_OUTPUT_HEAD, MODEL_OUTPUT_TAIL,
};

/// Tope de archivos y de texto de una llamada a `read_files`.
const MAX_BATCH_FILES: usize = 16;
const MAX_BATCH_BYTES: usize = 60_000;

/// Lee varios archivos de texto en una sola llamada (local). Devuelve cada uno
/// con su ruta; omite duplicados y acota el total para no inflar el contexto.
pub(super) fn read_files_local(cwd: &str, paths: &[String]) -> String {
    if paths.is_empty() {
        return "read_files necesita paths: una lista de archivos, p. ej. {\"paths\":[\"src/main.rs\",\"README.md\"]}."
            .into();
    }
    let mut out = String::new();
    let mut seen = std::collections::HashSet::new();
    let mut count = 0usize;
    let mut omitted = false;
    for raw in paths {
        let p = raw.trim();
        if p.is_empty() || !seen.insert(p.to_string()) {
            continue;
        }
        if count >= MAX_BATCH_FILES {
            omitted = true;
            break;
        }
        count += 1;
        if out.len() >= MAX_BATCH_BYTES {
            break;
        }
        let content = read_file(&resolve(cwd, p));
        let header = format!("## {p}\n\n");
        if out.len() + header.len() + 2 >= MAX_BATCH_BYTES {
            break;
        }
        let remaining = MAX_BATCH_BYTES - out.len() - header.len() - 2;
        out.push_str(&header);
        if content.len() <= remaining {
            out.push_str(&content);
        } else {
            let mut clipped = content;
            // margen para el aviso de truncado
            let budget = remaining.saturating_sub(80).max(128);
            crate::text::truncate_chars(&mut clipped, budget);
            clipped.push_str("\n…(límite del lote alcanzado; pide el resto en otra llamada)");
            out.push_str(&clipped);
            out.push_str("\n\n");
            break;
        }
        out.push_str("\n\n");
    }
    if omitted {
        out.push_str("…(se omitieron archivos: máximo 16 por llamada)\n");
    }
    out.trim_end().to_string()
}

/// Construye el comando para un agente de código externo. `agent`:
/// `claude_code` (o `claude`) o `codex`. El prompt va entre comillas de shell.
pub(super) fn external_command(
    agent: &str,
    prompt: &str,
    cfg: &crate::config::Config,
) -> Result<(&'static str, String), String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("prompt vacío".into());
    }
    if prompt.chars().count() > 24_000 {
        return Err("prompt demasiado largo (máx. 24000 caracteres); divide la tarea".into());
    }
    let (label, prefix) = match agent.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude_code" | "claude-code" => ("Claude Code", cfg.claude_code_cmd.trim()),
        "codex" => ("Codex", cfg.codex_cmd.trim()),
        other => {
            return Err(format!(
                "agente desconocido «{other}»: usa claude_code o codex"
            ))
        }
    };
    if prefix.is_empty() {
        return Err(format!(
            "el comando de {label} está vacío (Configuración → Terminal y agente)"
        ));
    }
    Ok((label, format!("{prefix} {}", sh_quote(prompt))))
}

/// Orquesta un agente de código externo (Claude Code / Codex): pide
/// aprobación, lo ejecuta en un subproceso y devuelve su salida.
fn handle_external_agent(
    call: &ToolCall,
    cwd: &str,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
    inter: &mut Interactives,
) -> Result<Outcome, Halt> {
    let cfg = crate::config::get();
    let agent = call.input["agent"].as_str().unwrap_or_default();
    let prompt = call.input["prompt"].as_str().unwrap_or_default();
    let (label, cmd) = match external_command(agent, prompt, &cfg) {
        Ok(v) => v,
        Err(e) => return Ok(Outcome::text(format!("delegate_coding_agent: {e}"))),
    };
    let target_cwd = match call.input["cwd"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(c) => {
            let p = resolve(cwd, c);
            if !p.is_dir() {
                return Ok(Outcome::text(format!(
                    "cwd no existe o no es una carpeta: {}",
                    p.display()
                )));
            }
            p.display().to_string()
        }
        None => cwd.to_string(),
    };
    let secs = call.input["timeout_secs"]
        .as_u64()
        .unwrap_or(300)
        .clamp(10, 3600);
    let timeout = Duration::from_secs(secs);
    let preview: String = prompt
        .split_whitespace()
        .take(8)
        .collect::<Vec<_>>()
        .join(" ");
    if !ev.send(AgentEvent::Step(format!(
        "agente externo ({label}): {preview}…"
    ))) {
        return Err(Halt::Gone);
    }
    match ask(cmd.clone(), false, ev, ctl)? {
        Approval::Yes | Approval::Session => {}
        Approval::No => {
            return Ok(Outcome::text(format!(
                "el usuario DENEGÓ ejecutar {label}; no se ejecutó. Pregúntale o ajusta la tarea."
            )))
        }
        Approval::Timeout => {
            return Ok(Outcome::text(format!(
                "sin respuesta del usuario: {label} NO se ejecutó"
            )))
        }
    }
    if !ev.send(AgentEvent::Running(cmd.clone())) {
        return Err(Halt::Gone);
    }
    let rec = match &inter.remote {
        Some(h) => run_ssh(h, &cmd, &target_cwd, timeout, ctl)?,
        None => run_shell(&cmd, &target_cwd, timeout, ctl)?,
    };
    let exit = rec.exit;
    let mut content = format!("{label} terminó con exit {exit}");
    if rec.timed_out {
        content.push_str(&format!(
            " (TIMEOUT: lo maté a los {secs} s; puedes reintentar con más timeout_secs)"
        ));
    }
    content.push('\n');
    content.push_str(&head_tail(
        &strip_ansi(&rec.output),
        MODEL_OUTPUT_HEAD,
        MODEL_OUTPUT_TAIL,
    ));
    if !ev.send(AgentEvent::CmdFinished(rec)) {
        return Err(Halt::Gone);
    }
    Ok(Outcome {
        content,
        exit: Some(exit),
    })
}

/// Respuesta a una petición de aprobación.
pub(super) enum Approval {
    Yes,
    /// Sí, y no preguntar más en este programa interactivo.
    Session,
    No,
    /// Sin respuesta en 30 min.
    Timeout,
}

/// Pide aprobación a la UI y espera.
pub(super) fn ask(
    what: String,
    session: bool,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
) -> Result<Approval, Halt> {
    ask_diff(what, session, None, ev, ctl)
}

/// Como `ask`, con el diff de la edición propuesta.
pub(super) fn ask_diff(
    what: String,
    session: bool,
    diff: Option<String>,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
) -> Result<Approval, Halt> {
    ask_full(what, session, diff, None, ev, ctl)
}

/// Pregunta con textos propios en los tres botones (aprobar, «todo»,
/// rechazar): para decisiones que no son aprobaciones.
pub(super) fn ask_labeled(
    what: String,
    labels: [&str; 3],
    ev: &Events,
    ctl: &Receiver<AgentControl>,
) -> Result<Approval, Halt> {
    ask_full(what, true, None, Some(labels.map(String::from)), ev, ctl)
}

fn ask_full(
    what: String,
    session: bool,
    diff: Option<String>,
    labels: Option<[String; 3]>,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
) -> Result<Approval, Halt> {
    if !ev.send(AgentEvent::NeedApproval {
        what,
        session,
        diff,
        labels,
    }) {
        return Err(Halt::Gone);
    }
    match ctl.recv_timeout(Duration::from_secs(1800)) {
        Ok(AgentControl::Approve) => Ok(Approval::Yes),
        Ok(AgentControl::ApproveSession) => Ok(if session {
            Approval::Session
        } else {
            Approval::Yes
        }),
        Ok(AgentControl::Deny) => Ok(Approval::No),
        Ok(AgentControl::Abort) => Err(Halt::Abort),
        Err(RecvTimeoutError::Timeout) => Ok(Approval::Timeout),
        Err(RecvTimeoutError::Disconnected) => Err(Halt::Gone),
    }
}

/// Programas interactivos abiertos en la misión (id = posición + 1).
#[derive(Default)]
pub(super) struct Interactives {
    /// Máquina remota (ssh) donde trabaja la misión; None = esta.
    pub(super) remote: Option<String>,
    /// (sesión, trusted, es un visor de solo lectura como top/less/man).
    pub(super) list: Vec<Option<(crate::interactive::Session, bool, bool)>>,
    /// "Aprobar todas las ediciones" de esta misión.
    pub(super) edits_trusted: bool,
    /// Modo automático activo: solo se pide permiso para borrar.
    pub(super) auto_mode: bool,
    /// Comandos en segundo plano de la misión (id = posición + 1).
    pub(super) jobs: Vec<BgJob>,
    /// Comandos seguidos que agotaron su tiempo.
    pub(super) timeouts: u32,
}

/// Un comando que sigue corriendo en segundo plano. Se mata (y su registro
/// se borra) al terminar la misión.
pub(super) struct BgJob {
    cmd: String,
    pid: u32,
    log: PathBuf,
    start: Instant,
    exit: Arc<Mutex<Option<i32>>>,
    stopped: bool,
}

impl BgJob {
    fn from_detached(cmd: &str, d: Detached, ran: f64) -> Self {
        let start = Instant::now()
            .checked_sub(Duration::from_secs_f64(ran.max(0.0)))
            .unwrap_or_else(Instant::now);
        Self {
            cmd: cmd.to_string(),
            pid: d.pid,
            log: d.log,
            start,
            exit: d.exit,
            stopped: false,
        }
    }

    /// None mientras corre; el exit al terminar.
    fn exit_code(&self) -> Option<i32> {
        self.exit.lock().ok().and_then(|e| *e)
    }

    fn stop(&mut self) {
        if self.exit_code().is_none() {
            super::shell::kill_group(self.pid);
        }
        self.stopped = true;
    }

    /// Las últimas `n` líneas del registro y los bytes que pesa.
    fn tail(&self, n: usize) -> (String, u64) {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = std::fs::File::open(&self.log) else {
            return (String::new(), 0);
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let from = len.saturating_sub(64 * 1024);
        let mut buf = Vec::new();
        if f.seek(SeekFrom::Start(from)).is_ok() {
            let _ = f.take(64 * 1024).read_to_end(&mut buf);
        }
        let text = strip_ansi(&String::from_utf8_lossy(&buf));
        let lines: Vec<&str> = text.lines().collect();
        let skip = lines.len().saturating_sub(n);
        (lines[skip..].join("\n"), len)
    }
}

impl Drop for BgJob {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_file(&self.log);
    }
}

/// Tope de comandos en segundo plano a la vez.
const MAX_JOBS: usize = 6;

fn clip(s: &str, n: usize) -> String {
    let mut t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        t.push('…');
    }
    t
}

fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{s} s")
    }
}

fn fmt_bytes(b: u64) -> String {
    if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / f64::from(1u32 << 20))
    } else if b >= 1 << 10 {
        format!("{:.0} KB", b as f64 / 1024.0)
    } else {
        format!("{b} B")
    }
}

/// Vigila un comando del agente: muestra su avance y, al agotarse el
/// tiempo, pregunta al usuario en vez de matarlo a ciegas.
struct AgentWatch<'a> {
    ev: &'a Events,
    ctl: &'a Receiver<AgentControl>,
    cmd: String,
    allow_bg: bool,
}

impl Watcher for AgentWatch<'_> {
    fn progress(&mut self, s: &Snapshot) -> Result<(), Halt> {
        let last = s.tail.lines().last().unwrap_or("");
        let mut txt = format!("{} · {}", fmt_dur(s.elapsed), fmt_bytes(s.bytes as u64));
        if !last.trim().is_empty() {
            txt.push_str(&format!(" · {}", clip(last.trim(), 60)));
        }
        if self.ev.send(AgentEvent::Progress(txt)) {
            Ok(())
        } else {
            Err(Halt::Gone)
        }
    }

    fn timeout(&mut self, s: &Snapshot) -> Result<Patience, Halt> {
        let last = s.tail.lines().last().unwrap_or("").trim();
        let mut q = format!(
            "«{}» lleva {} sin terminar y ya produjo {}",
            clip(&self.cmd, 60),
            fmt_dur(s.elapsed),
            fmt_bytes(s.bytes as u64)
        );
        if !last.is_empty() {
            q.push_str(&format!(" (última línea: {})", clip(last, 80)));
        }
        q.push_str(". ¿Qué hago?");
        let labels = if self.allow_bg {
            ["Esperar 5 min más", "Segundo plano", "Matarlo"]
        } else {
            ["Esperar 5 min más", "Esperar 15 min más", "Matarlo"]
        };
        Ok(match ask_labeled(q, labels, self.ev, self.ctl)? {
            Approval::Yes => Patience::Wait(Duration::from_secs(300)),
            Approval::Session if self.allow_bg => Patience::Background,
            Approval::Session => Patience::Wait(Duration::from_secs(900)),
            Approval::No | Approval::Timeout => Patience::Kill,
        })
    }
}

/// Lo manda a segundo plano de inmediato (run_background).
struct BgNow;
impl Watcher for BgNow {
    fn timeout(&mut self, _s: &Snapshot) -> Result<Patience, Halt> {
        Ok(Patience::Background)
    }
}

/// Aprobación de un comando según el modo; Some(resultado) = no se ejecuta.
fn gate_command(
    cmd: &str,
    inter: &Interactives,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
) -> Result<Option<Outcome>, Halt> {
    let auto_ok = inter.auto_mode && !crate::ai::is_destructive(cmd);
    if crate::ai::is_read_only(cmd) || auto_ok {
        return Ok(None);
    }
    Ok(match ask(cmd.to_string(), false, ev, ctl)? {
        Approval::Yes | Approval::Session => None,
        Approval::No => Some(Outcome::text(
            "el usuario DENEGÓ este comando. No lo ejecutaste; \
             ajusta el plan o termina.",
        )),
        Approval::Timeout => Some(Outcome::text(
            "sin respuesta del usuario en 30 min: el comando NO se ejecutó",
        )),
    })
}

/// Aviso cuando dos comandos seguidos agotan su tiempo.
const STOP_RETRYING: &str = "\nDETENTE: dos comandos seguidos agotaron el tiempo. \
    No repitas lo mismo ni otra variante igual de pesada. Acota (excluye carpetas \
    generadas, filtra por tamaño, mide antes), usa run_background + check_background, \
    o llama finish(status='failed') explicando al usuario qué probaste, por qué \
    tarda y qué propones.";

impl Interactives {
    pub(super) fn open(&self) -> usize {
        self.list.iter().filter(|s| s.is_some()).count()
    }
}

/// Estado de la última acción del agente (para auditar el finish).
pub(super) struct RunState {
    pub(super) last_cmd: Option<String>,
    pub(super) last_exit: Option<i32>,
}

/// NIVEL 2 + 3: un finish solo cierra la misión si trae evidencia real
/// (nivel 2) y la evidencia se sostiene contra los hechos (nivel 3):
/// el último comando debe haber tenido éxito y los archivos citados
/// deben existir de verdad en disco.
pub(super) fn validate_finish(
    call: &ToolCall,
    state: &RunState,
    cwd: &str,
) -> Result<String, String> {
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

/// Separa texto libre en tokens candidatos a ruta: lo que esté entre
/// comillas simples o dobles cuenta como UN solo token (puede tener
/// espacios, p. ej. "notas con espacios.md"); el resto se separa por
/// espacios como de costumbre.
fn path_like_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
            let after = &rest[1..];
            if let Some(end) = after.find(q) {
                out.push(after[..end].to_string());
                rest = &after[end + 1..];
                continue;
            }
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        out.push(rest[..end].to_string());
        rest = &rest[end..];
    }
    out
}

/// `t` resuelto a una ruta real: expande `~/` (si no, un `~/notas.md`
/// siempre "falta", porque se buscaría literalmente `cwd/~/notas.md`).
fn resolve_evidence_path(t: &str, cwd: &str) -> std::path::PathBuf {
    if let Some(rest) = t.strip_prefix("~/") {
        return std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest);
    }
    let path = std::path::Path::new(t);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(cwd).join(path)
    }
}

/// Paths citados en la evidencia que no existen en disco.
pub(super) fn missing_paths(evidence: &str, cwd: &str) -> Vec<String> {
    let mut missing = Vec::new();
    for raw in path_like_tokens(evidence) {
        if missing.len() >= 5 {
            break;
        }
        let t = raw.trim_matches(|c: char| {
            !c.is_alphanumeric() && c != '/' && c != '.' && c != '-' && c != '_' && c != '~'
        });
        // URLs: con o sin esquema (http/https/ssh/ftp…) o un "www." suelto
        if t.chars().count() < 3 || t.starts_with("www.") || t.contains("://") {
            continue;
        }
        let looks_path = t.contains('/') || t.starts_with('~');
        let base = t.split('.').next().unwrap_or(t);
        let ext = t.rsplit('.').next().unwrap_or(t);
        let looks_file = t.contains('.')
            && base.chars().count() >= 2
            && (2..=4).contains(&ext.chars().count())
            && ext.chars().all(|c| c.is_ascii_alphabetic())
            // "Node.js", "Vue.js", "D3.js"…: nombre propio/de producto, no
            // un archivo del repo, cuando no trae ninguna pista de ruta
            // real (sin `/` ni `~`) y empieza con mayúscula.
            && !(!looks_path && base.chars().next().is_some_and(char::is_uppercase));
        if !(looks_path || looks_file) {
            continue;
        }
        if !resolve_evidence_path(t, cwd).exists() {
            missing.push(t.to_string());
        }
    }
    missing
}

/// Resultado de una herramienta: texto para el modelo + exit si fue un comando.
pub(super) struct Outcome {
    pub(super) content: String,
    pub(super) exit: Option<i32>,
}

impl Outcome {
    fn text(s: impl Into<String>) -> Self {
        Self {
            content: s.into(),
            exit: None,
        }
    }
}

pub(super) fn handle_call(
    call: &ToolCall,
    cwd: &mut String,
    timeout: Duration,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
    inter: &mut Interactives,
) -> Result<Outcome, Halt> {
    match call.name.as_str() {
        "start_interactive" | "send_keys" | "close_interactive" => {
            handle_interactive(call, cwd, ev, ctl, inter)
        }
        "edit_file" | "write_file" => handle_edit(call, cwd, ev, ctl, inter),
        "read_file" => {
            let path = call.input["path"].as_str().unwrap_or(".");
            if !ev.send(AgentEvent::Step(format!("read_file: {path}"))) {
                return Err(Halt::Gone);
            }
            Ok(Outcome::text(match &inter.remote {
                Some(h) => remote_read(h, &remote_path(cwd, path), timeout, ctl)?,
                None => read_file(&resolve(cwd, path)),
            }))
        }
        "read_files" => {
            let paths: Vec<String> = call.input["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            if paths.is_empty() {
                return Ok(Outcome::text(
                    "read_files necesita paths: una lista de archivos (hasta 16).",
                ));
            }
            let preview: Vec<&str> = paths.iter().take(3).map(String::as_str).collect();
            let more = if paths.len() > 3 { ", …" } else { "" };
            if !ev.send(AgentEvent::Step(format!(
                "read_files: {} archivo(s) ({}{more})",
                paths.len(),
                preview.join(", ")
            ))) {
                return Err(Halt::Gone);
            }
            Ok(Outcome::text(match &inter.remote {
                Some(h) => {
                    let mut out = String::new();
                    let mut seen = std::collections::HashSet::new();
                    for p in paths.iter().take(MAX_BATCH_FILES) {
                        let p = p.trim();
                        if p.is_empty() || !seen.insert(p.to_string()) {
                            continue;
                        }
                        if out.len() >= MAX_BATCH_BYTES {
                            out.push_str(
                                "…(límite del lote alcanzado; pide el resto en otra llamada)\n",
                            );
                            break;
                        }
                        let res = remote_read(h, &remote_path(cwd, p), timeout, ctl)?;
                        out.push_str(&format!("## {p}\n\n{res}\n\n"));
                    }
                    out.trim_end().to_string()
                }
                None => read_files_local(cwd, &paths),
            }))
        }
        "list_dir" => {
            let path = call.input["path"].as_str().unwrap_or(".");
            if !ev.send(AgentEvent::Step(format!("list_dir: {path}"))) {
                return Err(Halt::Gone);
            }
            Ok(Outcome::text(match &inter.remote {
                Some(h) => {
                    let p = remote_path(cwd, path);
                    let w = spawn_and_wait(
                        ssh_command(h, &format!("ls -la -- {}", sh_quote(&p))),
                        timeout,
                        ctl,
                    )?;
                    if w.exit == 0 {
                        w.output
                    } else {
                        format!("error listando {p} en {h}: {}", w.output.trim())
                    }
                }
                None => list_dir(&resolve(cwd, path)),
            }))
        }
        "delegate_coding_agent" => handle_external_agent(call, cwd, ev, ctl, inter),
        "run_command" => {
            let cmd = call.input["command"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            if cmd.is_empty() {
                return Ok(Outcome::text("comando vacío"));
            }
            if !ev.send(AgentEvent::Step(format!("run: {cmd}"))) {
                return Err(Halt::Gone);
            }
            if let Some(o) = gate_command(&cmd, inter, ev, ctl)? {
                return Ok(o);
            }
            if !ev.send(AgentEvent::Running(cmd.clone())) {
                return Err(Halt::Gone);
            }
            let mut detached = None;
            let rec = match &inter.remote {
                Some(h) => {
                    let mut w = AgentWatch {
                        ev,
                        ctl,
                        cmd: cmd.clone(),
                        allow_bg: false,
                    };
                    run_ssh_watched(h, &cmd, cwd, timeout, ctl, &mut w)?
                }
                None => {
                    let mut w = AgentWatch {
                        ev,
                        ctl,
                        cmd: cmd.clone(),
                        allow_bg: inter.jobs.len() < MAX_JOBS,
                    };
                    let (rec, d) = run_shell_watched(&cmd, cwd, timeout, ctl, &mut w)?;
                    detached = d;
                    rec
                }
            };
            let exit = rec.exit;
            let mut content = format!("exit {exit}");
            if let Some(d) = detached {
                inter.timeouts = 0;
                inter.jobs.push(BgJob::from_detached(&cmd, d, rec.duration));
                content = format!(
                    "SEGUNDO PLANO: el usuario dejó «{cmd}» corriendo en segundo plano \
                     (id {}). NO terminó: consulta con check_background(id={0}) y \
                     reporta el avance al usuario; stop_background(id={0}) lo detiene.",
                    inter.jobs.len()
                );
            } else if rec.timed_out {
                inter.timeouts += 1;
                content.push_str(&format!(
                    " (TIMEOUT: lo maté tras {} s; evita comandos que no terminan)",
                    rec.duration as u64
                ));
                if inter.timeouts >= 2 {
                    content.push_str(STOP_RETRYING);
                }
            } else {
                inter.timeouts = 0;
            }
            if rec.cwd != *cwd {
                content.push_str(&format!("\ncwd ahora: {}", rec.cwd));
                *cwd = rec.cwd.clone();
            }
            content.push('\n');
            content.push_str(&head_tail(
                &strip_ansi(&rec.output),
                MODEL_OUTPUT_HEAD,
                MODEL_OUTPUT_TAIL,
            ));
            if !ev.send(AgentEvent::CmdFinished(rec)) {
                return Err(Halt::Gone);
            }
            Ok(Outcome {
                content,
                exit: Some(exit),
            })
        }
        "run_background" => {
            let cmd = call.input["command"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            if cmd.is_empty() {
                return Ok(Outcome::text("comando vacío"));
            }
            if inter.remote.is_some() {
                return Ok(Outcome::text(
                    "run_background no está disponible por SSH: usa run_command \
                     (con nohup … & si necesitas dejarlo corriendo).",
                ));
            }
            if inter
                .jobs
                .iter()
                .filter(|j| j.exit_code().is_none())
                .count()
                >= MAX_JOBS
            {
                return Ok(Outcome::text(format!(
                    "ya hay {MAX_JOBS} comandos en segundo plano; espera o detén alguno"
                )));
            }
            if !ev.send(AgentEvent::Step(format!("background: {cmd}"))) {
                return Err(Halt::Gone);
            }
            if let Some(o) = gate_command(&cmd, inter, ev, ctl)? {
                return Ok(o);
            }
            let (rec, d) = run_shell_watched(&cmd, cwd, Duration::ZERO, ctl, &mut BgNow)?;
            Ok(Outcome::text(match d {
                Some(d) => {
                    inter.jobs.push(BgJob::from_detached(&cmd, d, rec.duration));
                    let id = inter.jobs.len();
                    format!(
                        "en segundo plano con id {id}. Consulta con check_background(id={id}); \
                         avisa al usuario qué corre y cada tanto cómo va."
                    )
                }
                None => format!(
                    "terminó al instante (exit {}):\n{}",
                    rec.exit,
                    head_tail(
                        &strip_ansi(&rec.output),
                        MODEL_OUTPUT_HEAD,
                        MODEL_OUTPUT_TAIL
                    )
                ),
            }))
        }
        "check_background" | "stop_background" => {
            let id = call.input["id"].as_u64().unwrap_or(0) as usize;
            let Some(job) = id.checked_sub(1).and_then(|i| inter.jobs.get_mut(i)) else {
                return Ok(Outcome::text(format!(
                    "no existe el comando en segundo plano {id}"
                )));
            };
            if call.name == "stop_background" {
                let was_running = job.exit_code().is_none();
                job.stop();
                return Ok(Outcome::text(if was_running {
                    format!("detenido: {}", job.cmd)
                } else {
                    format!("ya había terminado: {}", job.cmd)
                }));
            }
            let lines = call.input["lines"].as_u64().unwrap_or(30).clamp(1, 200) as usize;
            let (tail, bytes) = job.tail(lines);
            let state = match (job.exit_code(), job.stopped) {
                (Some(c), _) => format!("terminó (exit {c})"),
                (None, true) => "detenido".to_string(),
                (None, false) => "corriendo".to_string(),
            };
            Ok(Outcome::text(format!(
                "[{id}] {} — {state} · {} · {} de salida\n{}",
                clip(&job.cmd, 80),
                fmt_dur(job.start.elapsed()),
                fmt_bytes(bytes),
                head_tail(&tail, MODEL_OUTPUT_HEAD, MODEL_OUTPUT_TAIL)
            )))
        }
        _ => Ok(Outcome::text(format!(
            "herramienta desconocida: {}",
            call.name
        ))),
    }
}

/// Nuevo contenido de un archivo para edit_file / write_file (sin tocar
/// el disco). Err = mensaje para el modelo.
fn proposed_edit(call: &ToolCall, path: &Path) -> Result<(String, String), String> {
    if secrets::is_sensitive_path(path) {
        return Err(format!(
            "BLOQUEADO: {} tiene credenciales; no se edita",
            path.display()
        ));
    }
    let old = match std::fs::read(path) {
        Ok(b) if b.iter().take(8000).any(|&c| c == 0) => {
            return Err(format!("{} parece binario; no se edita", path.display()))
        }
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("no se pudo leer {}: {e}", path.display())),
    };
    let new = apply_edit(call, &old, &path.display().to_string())?;
    Ok((old, new))
}

/// El contenido nuevo según edit_file (reemplazo único) o write_file.
fn apply_edit(call: &ToolCall, old: &str, shown: &str) -> Result<String, String> {
    Ok(if call.name == "write_file" {
        call.input["content"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    } else {
        let from = call.input["old_text"].as_str().unwrap_or_default();
        let to = call.input["new_text"].as_str().unwrap_or_default();
        if from.is_empty() {
            return Err("old_text vacío: para crear un archivo usa write_file".into());
        }
        match old.matches(from).count() {
            0 => {
                return Err(format!(
                    "old_text no aparece en {shown}: léelo con read_file y copia el texto exacto"
                ))
            }
            1 => old.replacen(from, to, 1),
            n => {
                return Err(format!(
                    "old_text aparece {n} veces en {shown}: añade líneas de contexto para que sea único"
                ))
            }
        }
    })
}

/// edit_file / write_file: diff → aprobación → escribir.
fn handle_edit(
    call: &ToolCall,
    cwd: &str,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
    inter: &mut Interactives,
) -> Result<Outcome, Halt> {
    let rel = call.input["path"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();
    if rel.is_empty() {
        return Ok(Outcome::text("falta path"));
    }
    let remote = inter.remote.clone();
    let path = match &remote {
        Some(_) => PathBuf::from(remote_path(cwd, &rel)),
        None => resolve(cwd, &rel),
    };
    let proposed = match &remote {
        Some(_) if secrets::is_sensitive_path(&path) => Err(format!(
            "BLOQUEADO: {} tiene credenciales; no se edita",
            path.display()
        )),
        Some(h) => remote_read_raw(h, &path.display().to_string()).and_then(|old| {
            apply_edit(call, &old, &path.display().to_string()).map(|new| (old, new))
        }),
        None => proposed_edit(call, &path),
    };
    let (old, new) = match proposed {
        Ok(x) => x,
        Err(e) => return Ok(Outcome::text(e)),
    };
    let shown = match &remote {
        Some(h) => format!("{h}:{}", path.display()),
        None => crate::layout::tilde(&path.display().to_string()),
    };
    // ojo: `unified` compara por LÍNEAS (`str::lines()`), que ignora \r\n
    // y si el archivo termina o no en salto de línea. Si el contenido
    // cambió solo en eso, `unified` da "" aunque `old != new`: hay que
    // escribir igual, o edit_file/write_file nunca podrían arreglar eso.
    if old == new {
        return Ok(Outcome::text("sin cambios: el contenido ya era ese"));
    }
    let diff = crate::diff::unified(&old, &new, &rel, 3);
    let diff = if diff.is_empty() {
        "(sin cambios visibles línea por línea: solo cambia el estilo de salto de línea \
         CRLF/LF o si el archivo termina en salto de línea)"
            .to_string()
    } else {
        diff
    };
    if !ev.send(AgentEvent::Step(format!("editar {shown}"))) {
        return Err(Halt::Gone);
    }
    if !inter.edits_trusted {
        let what = if old.is_empty() {
            format!("crear {shown}")
        } else {
            format!("editar {shown}")
        };
        match ask_diff(what, true, Some(diff.clone()), ev, ctl)? {
            Approval::Yes => {}
            Approval::Session => inter.edits_trusted = true,
            Approval::No => {
                return Ok(Outcome::text(
                    "el usuario RECHAZÓ esta edición; el archivo no cambió. Ajusta el enfoque.",
                ))
            }
            Approval::Timeout => return Ok(Outcome::text("sin respuesta en 30 min: no se editó")),
        }
    }
    if let Some(h) = &remote {
        if let Err(e) = remote_write(h, &path.display().to_string(), &new) {
            return Ok(Outcome::text(format!("no se pudo escribir {shown}: {e}")));
        }
    } else if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if remote.is_some() {
    } else if let Err(e) = std::fs::write(&path, &new) {
        return Ok(Outcome::text(format!(
            "no se pudo escribir {}: {e}",
            path.display()
        )));
    }
    let (add, del) = crate::diff::parse_git(
        &format!("diff --git a/{rel} b/{rel}\n{diff}"),
        crate::diff::Area::Unstaged,
    )
    .first()
    .map(|f| f.counts())
    .unwrap_or((0, 0));
    let rec = CmdRecord {
        cmd: format!(
            "{} {shown} (+{add} −{del})",
            if old.is_empty() { "creó" } else { "editó" }
        ),
        // el contenido no se vuelca en el terminal: solo el resumen
        output: String::new(),
        exit: 0,
        cwd: cwd.to_string(),
        duration: 0.0,
        timed_out: false,
    };
    if !ev.send(AgentEvent::CmdFinished(rec)) {
        return Err(Halt::Gone);
    }
    Ok(Outcome {
        content: format!("ok: {} actualizado (+{add} −{del} líneas)", path.display()),
        exit: Some(0),
    })
}

/// start_interactive / send_keys / close_interactive.
fn handle_interactive(
    call: &ToolCall,
    cwd: &str,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
    inter: &mut Interactives,
) -> Result<Outcome, Halt> {
    use crate::interactive::{self as ia, Session};
    let aborted = || matches!(ctl.try_recv(), Ok(AgentControl::Abort));
    let screen_event = |id: usize, s: &mut Session| AgentEvent::Screen {
        id,
        command: s.command.clone(),
        text: s.screen(),
        exited: s.exited(),
    };
    match call.name.as_str() {
        "start_interactive" => {
            let cmd = call.input["command"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            if cmd.is_empty() {
                return Ok(Outcome::text("falta command"));
            }
            if inter.open() >= ia::MAX_SESSIONS {
                return Ok(Outcome::text(format!(
                    "ya hay {} programas interactivos abiertos: cierra alguno con close_interactive",
                    ia::MAX_SESSIONS
                )));
            }
            if !ev.send(AgentEvent::Step(format!("interactivo: {cmd}"))) {
                return Err(Halt::Gone);
            }
            let viewer = ia::is_viewer(&cmd);
            // abrir un REPL, un depurador o un visor es como correr un
            // comando: si no es de solo lectura, se aprueba. Abrir un visor
            // de verdad (top/less/...) no pide aprobación, pero eso NO deja
            // "trusted" las teclas que se le manden después (ver send_keys):
            // trusted solo se gana con una aprobación explícita de sesión.
            let mut trusted = false;
            let auto_ok = inter.auto_mode && !crate::ai::is_destructive(&cmd);
            if !viewer && !crate::ai::is_read_only(&cmd) && !auto_ok {
                match ask(format!("abrir interactivo: {cmd}"), true, ev, ctl)? {
                    Approval::Yes => {}
                    Approval::Session => trusted = true,
                    Approval::No | Approval::Timeout => {
                        return Ok(Outcome::text(
                            "el usuario NO aprobó abrir este programa; no se lanzó",
                        ))
                    }
                }
            }
            // en una misión remota el programa corre allá, con terminal (-tt)
            let (launch, local_cwd) = match &inter.remote {
                Some(h) => (
                    format!(
                        "ssh -tt -o BatchMode=yes -o ConnectTimeout=10 {} -- {}",
                        sh_quote(h),
                        sh_quote(&format!(
                            "{}&& exec sh -lc {}",
                            remote_cd(cwd),
                            sh_quote(&cmd)
                        ))
                    ),
                    "/".to_string(),
                ),
                None => (cmd.clone(), cwd.to_string()),
            };
            let mut s = match Session::spawn(&launch, &local_cwd, SCRUB_ENV) {
                Ok(s) => s,
                Err(e) => return Ok(Outcome::text(format!("no se pudo lanzar: {e}"))),
            };
            s.settle(Duration::from_millis(400), Duration::from_secs(4), &aborted);
            let id = inter.list.len() + 1;
            if !ev.send(screen_event(id, &mut s)) {
                return Err(Halt::Gone);
            }
            let text = format!("id {id}\n{}", s.screen());
            inter.list.push(Some((s, trusted, viewer)));
            Ok(Outcome::text(text))
        }
        "send_keys" => {
            let id = call.input["id"].as_u64().unwrap_or(0) as usize;
            let keys = call.input["keys"].as_str().unwrap_or_default().to_string();
            let wait = call.input["wait_ms"]
                .as_u64()
                .unwrap_or(1500)
                .clamp(100, ia::MAX_WAIT_MS);
            let Some(Some((s, trusted, viewer))) =
                id.checked_sub(1).and_then(|i| inter.list.get_mut(i))
            else {
                return Ok(Outcome::text(format!(
                    "no hay programa interactivo con id {id}"
                )));
            };
            if !keys.is_empty() {
                if !ev.send(AgentEvent::Step(format!(
                    "teclas para {}: {}",
                    s.command,
                    keys.trim_end().replace('\n', " [Enter] ")
                ))) {
                    return Err(Halt::Gone);
                }
                // en un REPL, lo que se confirma con Enter se ejecuta: se
                // aprueba; en un visor, también el escape `!comando`
                let risky = if *viewer {
                    ia::risky_in_viewer(&keys)
                } else {
                    ia::submits_input(&keys)
                };
                if !*trusted && risky {
                    let shown = format!(
                        "en {}: {}",
                        s.command,
                        keys.trim_end().replace('\n', " [Enter] ")
                    );
                    match ask(shown, true, ev, ctl)? {
                        Approval::Yes => {}
                        Approval::Session => *trusted = true,
                        Approval::No | Approval::Timeout => {
                            return Ok(Outcome::text(
                                "el usuario NO aprobó esas teclas; no se escribieron",
                            ))
                        }
                    }
                }
                if let Err(e) = s.send(&ia::encode_keys(&keys)) {
                    return Ok(Outcome::text(format!("no se pudo escribir: {e}")));
                }
            }
            s.settle(
                Duration::from_millis(350),
                Duration::from_millis(wait),
                &aborted,
            );
            let exited = s.exited();
            if !ev.send(screen_event(id, s)) {
                return Err(Halt::Gone);
            }
            let mut text = s.screen();
            if let Some(code) = exited {
                text.push_str(&format!("\n[el programa terminó con exit {code}]"));
            }
            Ok(Outcome::text(text))
        }
        _ => {
            let id = call.input["id"].as_u64().unwrap_or(0) as usize;
            let Some(slot) = id.checked_sub(1).and_then(|i| inter.list.get_mut(i)) else {
                return Ok(Outcome::text(format!(
                    "no hay programa interactivo con id {id}"
                )));
            };
            let Some((mut s, _, _)) = slot.take() else {
                return Ok(Outcome::text("ya estaba cerrado"));
            };
            let exited = s.exited();
            s.kill();
            if !ev.send(AgentEvent::ScreenClosed(id)) {
                return Err(Halt::Gone);
            }
            Ok(Outcome::text(match exited {
                Some(c) => format!("cerrado (ya había terminado con exit {c})"),
                None => "cerrado".into(),
            }))
        }
    }
}

/// Conexiones MCP de la misión.
#[derive(Default)]
pub(super) struct McpState {
    pub(super) clients: std::collections::HashMap<String, crate::mcp::Client>,
    /// nombre expuesto → (herramienta, servidor de confianza)
    pub(super) tools: std::collections::HashMap<String, (crate::mcp::Tool, bool)>,
    /// Servidores aprobados para toda la misión ("Aprobar todo").
    approved: std::collections::HashSet<String>,
}

/// Una herramienta MCP: aprobación (salvo solo lectura o confianza) y llamada.
pub(super) fn handle_mcp(
    call: &ToolCall,
    timeout: Duration,
    ev: &Events,
    ctl: &Receiver<AgentControl>,
    mcp: &mut McpState,
) -> Result<String, Halt> {
    let Some((tool, trusted)) = mcp.tools.get(&call.name).cloned() else {
        return Ok("herramienta MCP desconocida".into());
    };
    let mut args = call.input.to_string();
    if args.len() > 300 {
        crate::text::truncate_chars(&mut args, 300);
        args.push('…');
    }
    if !ev.send(AgentEvent::Step(format!(
        "MCP {} · {}",
        tool.server, tool.name
    ))) {
        return Err(Halt::Gone);
    }
    if !tool.read_only && !trusted && !mcp.approved.contains(&tool.server) {
        match ask(
            format!("MCP {} · {} {args}", tool.server, tool.name),
            true,
            ev,
            ctl,
        )? {
            Approval::Yes => {}
            Approval::Session => {
                mcp.approved.insert(tool.server.clone());
            }
            Approval::No => {
                return Ok("el usuario DENEGÓ esta llamada; no se hizo. Ajusta el plan.".into())
            }
            Approval::Timeout => return Ok("sin respuesta en 30 min: la llamada NO se hizo".into()),
        }
    }
    let Some(client) = mcp.clients.get_mut(&tool.server) else {
        return Ok("el servidor MCP no está conectado".into());
    };
    let input = if call.input.is_object() {
        call.input.clone()
    } else {
        serde_json::json!({})
    };
    Ok(match client.call(&tool.name, input, timeout) {
        Ok(text) => text,
        Err(e) => format!("ERROR del servidor MCP {}: {e}", tool.server),
    })
}
