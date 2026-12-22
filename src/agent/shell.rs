//! Ejecución de comandos del agente: local (`zsh -l -c`), remota (ssh),
//! captura acotada de salida y utilidades de rutas/lectura.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::secrets;

use super::{AgentControl, CmdRecord, Halt, UI_OUTPUT_HEAD, UI_OUTPUT_TAIL};

/// Variables que el agente nunca hereda (las keys de yaat).
pub(super) const SCRUB_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "ORCAROUTER_API_KEY",
    "CUSTOM_API_KEY",
    "ZDOTDIR",
];

/// Comillas simples de shell.
pub(super) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Para texto que se interpola crudo dentro de un `"…"` de un script
/// remoto (no como argumento de comando): quita los caracteres que
/// cerrarían la comilla o dispararían sustitución (`"`, `` ` ``, `$`, `\`).
pub(super) fn sanitize_for_dquotes(s: &str) -> String {
    s.replace(['"', '\\', '$', '`'], "")
}

/// Ruta en la máquina remota: relativa al cwd remoto.
pub(super) fn remote_path(cwd: &str, path: &str) -> String {
    let path = path.trim();
    if path.starts_with('/') || path.starts_with('~') {
        path.to_string()
    } else if path.is_empty() || path == "." {
        cwd.to_string()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    }
}

/// Ruta remota lista para el shell de allá (`~` → "$HOME").
pub(super) fn remote_arg(path: &str) -> String {
    match path.strip_prefix('~') {
        Some("") => "\"$HOME\"".into(),
        Some(rest) => format!("\"$HOME\"/{}", sh_quote(rest.trim_start_matches('/'))),
        None => sh_quote(path),
    }
}

/// `cd` a una carpeta remota.
pub(super) fn remote_cd(cwd: &str) -> String {
    format!("cd {} ", remote_arg(cwd))
}

/// `ssh host -- sh -lc 'script'`, sin pedir contraseñas y reusando la
/// conexión entre pasos.
pub(super) fn ssh_command(host: &str, script: &str) -> Command {
    // por sh: así los errores del propio ssh llegan junto con la salida
    let mut c = Command::new("sh");
    let ctl_path = std::env::temp_dir().join("yaat-ssh-%C");
    c.arg("-c")
        .arg("exec \"$0\" \"$@\" 2>&1")
        .arg("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
        ])
        .arg("-o")
        .arg(format!("ControlPath={}", ctl_path.display()))
        .args(["-o", "ControlMaster=auto", "-o", "ControlPersist=120"])
        .arg(host)
        .arg("--")
        .arg(format!("sh -lc {}", sh_quote(script)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for k in SCRUB_ENV {
        c.env_remove(k);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    c
}

/// Marca con la que el script remoto devuelve su cwd final.
const CWD_MARK: &str = "\n__YAAT_CWD__";

/// run_command en la máquina remota.
pub(super) fn run_ssh(
    host: &str,
    cmd: &str,
    cwd: &str,
    timeout: Duration,
    ctl: &Receiver<AgentControl>,
) -> Result<CmdRecord, Halt> {
    run_ssh_watched(host, cmd, cwd, timeout, ctl, &mut NoWatch)
}

/// `run_ssh` con vigilante (avance y decisión al agotarse el tiempo).
pub(super) fn run_ssh_watched(
    host: &str,
    cmd: &str,
    cwd: &str,
    timeout: Duration,
    ctl: &Receiver<AgentControl>,
    watch: &mut dyn Watcher,
) -> Result<CmdRecord, Halt> {
    let start = Instant::now();
    // `host` solo va dentro de un mensaje entre comillas dobles del script
    // remoto: si no se limpia igual que `cwd`, un host con `"`, `` ` ``, `$`
    // o `\` podría cerrar esa comilla y ejecutar comandos arbitrarios en la
    // máquina remota (el host ya se pasa aparte, sin interpolar, al propio
    // `ssh`, así que esto solo afecta al texto del mensaje de error).
    let safe_host = sanitize_for_dquotes(host);
    let script = format!(
        "{}2>/dev/null || {{ echo \"no existe la carpeta {} en {safe_host}\"; exit 1; }}; export PAGER=cat GIT_PAGER=cat MANPAGER=cat TERM=dumb NO_COLOR=1 GIT_TERMINAL_PROMPT=0; \
         eval {} 2>&1 </dev/null; __yaat_rc=$?; printf '{}%s\\n' \"$(pwd)\"; exit $__yaat_rc",
        remote_cd(cwd),
        sanitize_for_dquotes(cwd),
        sh_quote(cmd),
        CWD_MARK.replace('\n', "\\n")
    );
    let w = spawn_watched(ssh_command(host, &script), timeout, ctl, watch)?;
    let (mut output, mut new_cwd) = (w.output.clone(), cwd.to_string());
    if let Some(i) = w.output.rfind(&CWD_MARK[1..]) {
        new_cwd = w.output[i + CWD_MARK.len() - 1..].trim().to_string();
        output = w.output[..i].trim_end_matches('\n').to_string();
    }
    if w.exit == 255 && !w.output.contains(&CWD_MARK[1..]) {
        output = format!(
            "no se pudo conectar con {host} por ssh (¿llave cargada en ssh-agent? yaat no pide contraseñas): {}",
            output.trim()
        );
    }
    Ok(CmdRecord {
        cmd: cmd.to_string(),
        output,
        exit: w.exit,
        cwd: if new_cwd.is_empty() {
            cwd.to_string()
        } else {
            new_cwd
        },
        duration: start.elapsed().as_secs_f64(),
        timed_out: w.timed_out,
    })
}

/// read_file en la máquina remota.
pub(super) fn remote_read(
    host: &str,
    path: &str,
    timeout: Duration,
    ctl: &Receiver<AgentControl>,
) -> Result<String, Halt> {
    if secrets::is_sensitive_path(Path::new(path)) {
        return Ok(format!(
            "BLOQUEADO: {path} es una ruta con credenciales; yaat no la lee por el agente."
        ));
    }
    let p = remote_arg(path);
    let w = spawn_and_wait(
        ssh_command(host, &format!("head -c 200000 -- {p}")),
        timeout,
        ctl,
    )?;
    Ok(if w.exit == 0 {
        w.output
    } else {
        format!("error leyendo {path} en {host}: {}", w.output.trim())
    })
}

/// Escribe un archivo en la máquina remota (el contenido va por stdin).
pub(super) fn remote_write(host: &str, path: &str, content: &str) -> Result<(), String> {
    use std::io::Write;
    let p = remote_arg(path);
    let mut c = ssh_command(host, &format!("mkdir -p \"$(dirname {p})\" && cat > {p}"));
    c.stdin(Stdio::piped());
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .ok_or("sin stdin")?
        .write_all(content.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

/// Lee un archivo remoto para editarlo: Ok("") si no existe.
pub(super) fn remote_read_raw(host: &str, path: &str) -> Result<String, String> {
    let p = remote_arg(path);
    let out = ssh_command(
        host,
        &format!("if [ -e {p} ]; then cat -- {p}; else printf '__YAAT_NOFILE__'; fi"),
    )
    .output()
    .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        return Err(format!("no se pudo leer {path} en {host}: {}", text.trim()));
    }
    Ok(if text == "__YAAT_NOFILE__" {
        String::new()
    } else {
        text
    })
}

/// Resultado de esperar un proceso del agente.
pub(super) struct Waited {
    pub(super) output: String,
    pub(super) exit: i32,
    pub(super) timed_out: bool,
    /// false = ni siquiera arrancó.
    pub(super) spawned: bool,
    /// El usuario lo mandó a segundo plano: el proceso sigue vivo.
    pub(super) detached: Option<Detached>,
}

/// Un proceso que sigue corriendo después de devolver el control.
pub(super) struct Detached {
    pub(super) pid: u32,
    /// Registro con toda su salida (0600) que sigue creciendo.
    pub(super) log: PathBuf,
    /// None mientras corre; el exit al terminar.
    pub(super) exit: Arc<Mutex<Option<i32>>>,
}

/// Lo que se sabe de un comando mientras corre.
pub(super) struct Snapshot {
    pub(super) elapsed: Duration,
    /// Bytes de salida producidos hasta ahora.
    pub(super) bytes: usize,
    /// Últimas líneas de la salida.
    pub(super) tail: String,
}

/// Qué hacer cuando un comando agota su tiempo.
pub(super) enum Patience {
    /// Seguir esperando este rato más.
    Wait(Duration),
    /// Dejarlo corriendo en segundo plano.
    Background,
    /// Matarlo.
    Kill,
}

/// Quien vigila un comando en marcha: informa el avance y decide qué hacer
/// al agotarse el tiempo.
pub(super) trait Watcher {
    /// Cada ~2 s mientras corre.
    fn progress(&mut self, _s: &Snapshot) -> Result<(), Halt> {
        Ok(())
    }
    /// Se agotó el tiempo: el comando sigue corriendo mientras se decide.
    fn timeout(&mut self, _s: &Snapshot) -> Result<Patience, Halt> {
        Ok(Patience::Kill)
    }
}

/// Sin vigilancia: al agotarse el tiempo se mata, como siempre.
pub(super) struct NoWatch;
impl Watcher for NoWatch {}

/// Tope del registro en disco de la salida de un comando.
const LOG_CAP: usize = 64 * 1024 * 1024;

fn log_path() -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("yaat-cmd-{}-{n}.log", std::process::id()))
}

fn create_log(path: &Path) -> Option<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path).ok()
}

/// Lanza `command` (stdout = salida) y espera respetando el timeout y el
/// Abort: mata todo el grupo de procesos si hace falta.
pub(super) fn spawn_and_wait(
    command: Command,
    timeout: Duration,
    ctl: &Receiver<AgentControl>,
) -> Result<Waited, Halt> {
    spawn_watched(command, timeout, ctl, &mut NoWatch)
}

/// Como `spawn_and_wait`, con un vigilante que ve el avance y decide qué
/// hacer cuando se agota el tiempo (esperar más, segundo plano o matar).
pub(super) fn spawn_watched(
    mut command: Command,
    timeout: Duration,
    ctl: &Receiver<AgentControl>,
    watch: &mut dyn Watcher,
) -> Result<Waited, Halt> {
    let start = Instant::now();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Ok(Waited {
                output: format!("no se pudo lanzar el comando: {e}"),
                exit: 127,
                timed_out: false,
                spawned: false,
                detached: None,
            })
        }
    };
    let pid = child.id();

    // lector en otro hilo: cabeza + cola con tope de memoria, y copia
    // completa (acotada) a un registro por si pasa a segundo plano
    let cap = Arc::new(Mutex::new(Capture::new(UI_OUTPUT_HEAD, UI_OUTPUT_TAIL)));
    let log = log_path();
    let mut stdout = child.stdout.take();
    let reader = {
        let cap = Arc::clone(&cap);
        let log = log.clone();
        std::thread::spawn(move || {
            let mut file = create_log(&log);
            let mut written = 0usize;
            if let Some(out) = stdout.as_mut() {
                let mut buf = [0u8; 8192];
                while let Ok(n) = out.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut c) = cap.lock() {
                        c.push(&buf[..n]);
                    }
                    if written < LOG_CAP {
                        if let Some(f) = file.as_mut() {
                            if f.write_all(&buf[..n]).is_err() {
                                file = None;
                            }
                        }
                        written += n;
                    }
                }
            }
        })
    };
    let snapshot = |start: &Instant| -> Snapshot {
        let (bytes, tail) = cap
            .lock()
            .map(|c| (c.bytes_seen(), c.tail_lines(3, 160)))
            .unwrap_or_default();
        Snapshot {
            elapsed: start.elapsed(),
            bytes,
            tail,
        }
    };

    enum End {
        Done(Option<std::process::ExitStatus>),
        Background,
    }
    let mut timed_out = false;
    let mut halt: Option<Halt> = None;
    let mut deadline = timeout;
    let mut last_progress = Instant::now();
    let end = loop {
        match child.try_wait() {
            Ok(Some(st)) => break End::Done(Some(st)),
            Ok(None) => {}
            Err(_) => break End::Done(None),
        }
        match ctl.try_recv() {
            Ok(AgentControl::Abort) => halt = Some(Halt::Abort),
            Err(TryRecvError::Disconnected) => halt = Some(Halt::Gone),
            _ => {}
        }
        if halt.is_none() && last_progress.elapsed() >= Duration::from_secs(2) {
            last_progress = Instant::now();
            if let Err(h) = watch.progress(&snapshot(&start)) {
                halt = Some(h);
            }
        }
        if halt.is_none() && start.elapsed() > deadline {
            // el comando sigue corriendo mientras se decide qué hacer
            let decision = watch.timeout(&snapshot(&start));
            last_progress = Instant::now();
            // pudo terminar mientras se esperaba la respuesta
            if let Ok(Some(st)) = child.try_wait() {
                break End::Done(Some(st));
            }
            match decision {
                Ok(Patience::Wait(d)) => deadline = start.elapsed() + d,
                Ok(Patience::Background) => break End::Background,
                Ok(Patience::Kill) => timed_out = true,
                Err(h) => halt = Some(h),
            }
        }
        if timed_out || halt.is_some() {
            kill_group(pid);
            let _ = child.kill();
            break End::Done(child.wait().ok());
        }
        std::thread::sleep(Duration::from_millis(30));
    };

    if let End::Background = end {
        let exit = Arc::new(Mutex::new(None));
        let exit2 = Arc::clone(&exit);
        std::thread::spawn(move || {
            let code = child.wait().map(exit_code).unwrap_or(-1);
            if let Ok(mut e) = exit2.lock() {
                *e = Some(code);
            }
        });
        let output = cap.lock().map(|c| c.snapshot()).unwrap_or_default();
        return Ok(Waited {
            output,
            exit: 0,
            timed_out: false,
            spawned: true,
            detached: Some(Detached { pid, log, exit }),
        });
    }
    let End::Done(status) = end else {
        unreachable!()
    };
    // si quedaron nietos con el pipe abierto, matarlos libera al lector
    kill_group(pid);
    let _ = reader.join();
    let _ = std::fs::remove_file(&log);
    let output = cap.lock().map(|c| c.snapshot()).unwrap_or_default();
    if let Some(h) = halt {
        return Err(h);
    }

    let exit = status.map(exit_code).unwrap_or(-1);
    Ok(Waited {
        output,
        exit,
        timed_out,
        spawned: true,
        detached: None,
    })
}

/// Ejecuta `cmd` en `zsh -l -c` sin TTY. Devuelve el registro con el cwd
/// final (si el comando hizo `cd`). Respeta Abort y el timeout matando
/// todo el grupo de procesos.
pub(super) fn run_shell(
    cmd: &str,
    cwd: &str,
    timeout: Duration,
    ctl: &Receiver<AgentControl>,
) -> Result<CmdRecord, Halt> {
    run_shell_watched(cmd, cwd, timeout, ctl, &mut NoWatch).map(|(rec, _)| rec)
}

/// Como `run_shell`, con vigilante; devuelve además el proceso si pasó a
/// segundo plano.
pub(super) fn run_shell_watched(
    cmd: &str,
    cwd: &str,
    timeout: Duration,
    ctl: &Receiver<AgentControl>,
    watch: &mut dyn Watcher,
) -> Result<(CmdRecord, Option<Detached>), Halt> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cwd_file = std::env::temp_dir().join(format!("yaat-cwd-{}-{n}", std::process::id()));
    // $1 = comando, $2 = archivo donde dejar el cwd final
    // (trap EXIT: el cwd se guarda aunque el comando haga `exit`)
    let script = r#"trap 'builtin pwd >| "$2" 2>/dev/null' EXIT; exec 2>&1; eval "$1""#;

    let start = Instant::now();
    let mut command = Command::new(crate::pty::zsh_path());
    command
        .arg("-l")
        .arg("-c")
        .arg(script)
        .arg("yaat")
        .arg(cmd)
        .arg(&cwd_file)
        .current_dir(if Path::new(cwd).is_dir() { cwd } else { "/" })
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("MANPAGER", "cat")
        .env("BAT_PAGER", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("TERM", "dumb")
        .env("NO_COLOR", "1")
        .env("CLICOLOR", "0");
    for k in SCRUB_ENV {
        command.env_remove(k);
    }
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("YAAT_") {
            command.env_remove(k);
        }
    }
    let w = match spawn_watched(command, timeout, ctl, watch) {
        Ok(w) => w,
        Err(h) => {
            let _ = std::fs::remove_file(&cwd_file);
            return Err(h);
        }
    };
    if !w.spawned {
        return Ok((
            CmdRecord {
                cmd: cmd.into(),
                output: w.output,
                exit: w.exit,
                cwd: cwd.into(),
                duration: 0.0,
                timed_out: false,
            },
            None,
        ));
    }
    let detached = w.detached;
    let (output, timed_out, exit) = (w.output, w.timed_out, w.exit);
    let new_cwd = std::fs::read_to_string(&cwd_file)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| Path::new(s).is_dir())
        .unwrap_or_else(|| cwd.to_string());
    let _ = std::fs::remove_file(&cwd_file);

    Ok((
        CmdRecord {
            cmd: cmd.into(),
            output,
            exit: if timed_out { 124 } else { exit },
            cwd: new_cwd,
            duration: start.elapsed().as_secs_f64(),
            timed_out,
        },
        detached,
    ))
}

#[cfg(unix)]
fn exit_code(st: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    st.code().unwrap_or_else(|| 128 + st.signal().unwrap_or(0))
}

#[cfg(not(unix))]
fn exit_code(st: std::process::ExitStatus) -> i32 {
    st.code().unwrap_or(-1)
}

#[cfg(unix)]
pub(super) fn kill_group(pid: u32) {
    // process_group(0): el pgid es el pid del hijo
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[cfg(not(unix))]
pub(super) fn kill_group(_pid: u32) {}

/// Captura de salida con memoria acotada: guarda los primeros `head` bytes
/// y los últimos `tail`, y cuenta lo que se omitió.
pub(super) struct Capture {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    head_max: usize,
    tail_max: usize,
    dropped: usize,
}

impl Capture {
    pub(super) fn new(head_max: usize, tail_max: usize) -> Self {
        Self {
            head: Vec::new(),
            tail: std::collections::VecDeque::new(),
            head_max,
            tail_max,
            dropped: 0,
        }
    }

    pub(super) fn push(&mut self, mut bytes: &[u8]) {
        if self.head.len() < self.head_max {
            let n = (self.head_max - self.head.len()).min(bytes.len());
            self.head.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
        }
        for &b in bytes {
            if self.tail.len() == self.tail_max {
                self.tail.pop_front();
                self.dropped += 1;
            }
            self.tail.push_back(b);
        }
    }

    /// Bytes recibidos hasta ahora (incluye los descartados).
    pub(super) fn bytes_seen(&self) -> usize {
        self.head.len() + self.tail.len() + self.dropped
    }

    /// Últimas `n` líneas (cada una recortada a `max` caracteres).
    pub(super) fn tail_lines(&self, n: usize, max: usize) -> String {
        let bytes: Vec<u8> = self.tail.iter().copied().collect();
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let from = lines.len().saturating_sub(n);
        lines[from..]
            .iter()
            .map(|l| l.chars().take(max).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// La salida acumulada sin consumir el captador.
    pub(super) fn snapshot(&self) -> String {
        let mut out = String::from_utf8_lossy(&self.head).into_owned();
        if self.dropped > 0 {
            out.push_str(&format!("\n…({} bytes omitidos)…\n", self.dropped));
        }
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        out.push_str(&String::from_utf8_lossy(&tail));
        out
    }

    #[cfg(test)]
    pub(super) fn finish(self) -> String {
        self.snapshot()
    }
}

/// Recorta un texto a cabeza + cola (en caracteres, sin partir UTF-8).
pub(super) fn head_tail(s: &str, head: usize, tail: usize) -> String {
    let n = s.chars().count();
    if n <= head + tail {
        return s.to_string();
    }
    let h: String = s.chars().take(head).collect();
    let t: String = s.chars().skip(n - tail).collect();
    format!("{h}\n…({} caracteres omitidos)…\n{t}", n - head - tail)
}

/// Quita secuencias de escape ANSI (CSI/OSC) para el modelo.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            if c == '\r' {
                continue;
            }
            out.push(c);
            continue;
        }
        match it.peek() {
            Some('[') => {
                it.next();
                // parámetros hasta el byte final (0x40..=0x7e)
                for d in it.by_ref() {
                    if ('\x40'..='\x7e').contains(&d) {
                        break;
                    }
                }
            }
            Some(']') => {
                it.next();
                // OSC hasta BEL o ESC \
                while let Some(d) = it.next() {
                    if d == '\x07' {
                        break;
                    }
                    if d == '\x1b' {
                        it.next();
                        break;
                    }
                }
            }
            _ => {
                it.next();
            }
        }
    }
    out
}

/// "~" y "~/x" a la ruta del home.
pub(super) fn expand_home(p: &str) -> String {
    if p == "~" || p.starts_with("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return format!("{}{}", home.to_string_lossy(), &p[1..]);
        }
    }
    p.to_string()
}

/// Ruta de una herramienta: relativa al cwd del agente (no al del proceso
/// de la app, que desde Finder es "/").
pub(super) fn resolve(cwd: &str, path: &str) -> PathBuf {
    let p = PathBuf::from(expand_home(path));
    if p.is_absolute() {
        p
    } else {
        Path::new(cwd).join(p)
    }
}

pub(super) fn read_file(path: &Path) -> String {
    if secrets::is_sensitive_path(path) {
        return format!(
            "BLOQUEADO: {} es una ruta con credenciales; yaat no la lee por el agente. \
             Si el usuario la necesita, que la abra él.",
            path.display()
        );
    }
    // Tope antes de leer: no se carga un archivo enorme entero solo para
    // quedarse con sus primeras 500 líneas / 20 KB.
    const MAX_READ: usize = 256 * 1024;
    match crate::fsutil::read_capped(path, MAX_READ) {
        Ok((bytes, truncated)) => {
            let s = if truncated {
                String::from_utf8_lossy(&bytes).into_owned()
            } else {
                match String::from_utf8(bytes) {
                    Ok(s) => s,
                    Err(_) => return format!("error leyendo {}: no es UTF-8", path.display()),
                }
            };
            let total = s.lines().count();
            let mut out: String = s.lines().take(500).collect::<Vec<_>>().join("\n");
            if truncated {
                out.push_str("\n…(truncado: el archivo es más grande)");
            } else if total > 500 {
                out.push_str("\n…(truncado: el archivo tiene más líneas)");
            }
            if out.len() > 20_000 {
                crate::text::truncate_chars(&mut out, 20_000);
                out.push_str("\n…(truncado)");
            }
            out
        }
        Err(e) => format!("error leyendo {}: {e}", path.display()),
    }
}

pub(super) fn list_dir(path: &Path) -> String {
    match std::fs::read_dir(path) {
        Ok(entries) => {
            let mut names: Vec<String> = entries
                .filter_map(|e| e.ok())
                .take(300)
                .map(|e| {
                    let mut n = e.file_name().to_string_lossy().into_owned();
                    if e.file_type().is_ok_and(|t| t.is_dir()) {
                        n.push('/');
                    }
                    n
                })
                .collect();
            names.sort();
            names.join("\n")
        }
        Err(e) => format!("error listando {}: {e}", path.display()),
    }
}
