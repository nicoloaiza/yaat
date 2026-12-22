//! PTY: lanza zsh con integración de shell inyectada que emite los
//! marcadores OSC 133 (A prompt, B inicio del input, C comando, D exit) y
//! OSC 7 (cwd).
//!
//! La inyección usa el truco estándar (kitty/Ghostty): ZDOTDIR apunta a
//! una carpeta de yaat con un único `.zshenv` que RESTAURA tu ZDOTDIR,
//! carga tu `.zshenv` y registra los hooks. Después zsh sigue leyendo tus
//! `.zprofile`, `.zshrc` y `.zlogin` normalmente (es shell de login, así
//! que el PATH de Homebrew de tu `.zprofile` también está cuando abres
//! la app desde Finder). Ninguna subshell hereda el ZDOTDIR de yaat.

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::agent::Notify;

pub struct Pty {
    pub master: Box<dyn MasterPty + Send>,
    pub writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pub rx: Receiver<Vec<u8>>,
    child: Mutex<Option<Box<dyn portable_pty::Child + Send>>>,
}

impl Pty {
    /// Mata al shell Y a todo su grupo de procesos (al cerrar una pestaña).
    ///
    /// `c.kill()` (portable_pty) solo manda la señal al hijo directo (el
    /// zsh). Un job en segundo plano (`comando &`) que zsh lanzó con
    /// control de trabajos vive en SU PROPIO grupo de procesos, así que
    /// sobrevive al cierre de la pestaña como huérfano. zsh arranca la
    /// sesión del PTY como líder de sesión/grupo (setsid), así que basta
    /// mandar la señal al grupo completo: `kill(-pid, SIGKILL)`.
    pub fn kill(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(c) = guard.as_mut() {
                #[cfg(unix)]
                if let Some(pid) = c.process_id() {
                    // SAFETY: syscall simple sin punteros; un pid negativo
                    // apunta al GRUPO de procesos, no al proceso -pid.
                    unsafe {
                        libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
                    }
                }
                let _ = c.kill();
            }
            *guard = None;
        }
    }

    pub fn write(&self, bytes: &[u8]) {
        if let Ok(mut w) = self.writer.lock() {
            let _ = w.write_all(bytes);
            let _ = w.flush();
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }
}

/// Ruta de zsh: $SHELL si es zsh; si no, las rutas habituales.
pub fn zsh_path() -> String {
    if let Ok(sh) = std::env::var("SHELL") {
        if sh.ends_with("/zsh") && Path::new(&sh).exists() {
            return sh;
        }
    }
    for p in [
        "/bin/zsh",
        "/usr/bin/zsh",
        "/opt/homebrew/bin/zsh",
        "/usr/local/bin/zsh",
    ] {
        if Path::new(p).exists() {
            return p.to_string();
        }
    }
    "zsh".into()
}

/// Directorio inicial: el de la app, salvo "/" (lanzada desde Finder),
/// que se cambia por el home.
fn start_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match std::env::current_dir() {
        Ok(d) if d != Path::new("/") => d,
        _ => home.unwrap_or_else(|| PathBuf::from("/")),
    }
}

/// Lanza zsh en un PTY. `notify` se llama cada vez que llegan bytes (la UI
/// redibuja solo entonces, en vez de a 60 fps permanentes).
pub fn spawn_zsh(
    cols: u16,
    rows: u16,
    notify: Option<Notify>,
) -> Result<Pty, Box<dyn std::error::Error>> {
    spawn_zsh_in(cols, rows, notify, None)
}

/// Como `spawn_zsh`, pero arrancando en `cwd` (distribuciones guardadas).
pub fn spawn_zsh_in(
    cols: u16,
    rows: u16,
    notify: Option<Notify>,
    cwd: Option<PathBuf>,
) -> Result<Pty, Box<dyn std::error::Error>> {
    let zdot = install_integration()?;

    let pty_system = native_pty_system();
    let pair = pty_system.openpty(PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    })?;

    let mut cmd = CommandBuilder::new(zsh_path());
    cmd.arg("-l");
    cmd.arg("-i");
    cmd.cwd(cwd.unwrap_or_else(start_dir));
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "yaat");
    cmd.env("COLORFGBG", "15;0");
    // el ZDOTDIR original (si lo tenías) para restaurarlo en el .zshenv puente
    match std::env::var_os("ZDOTDIR") {
        Some(z) => cmd.env("YAAT_ORIG_ZDOTDIR", z),
        None => cmd.env_remove("YAAT_ORIG_ZDOTDIR"),
    };
    cmd.env("ZDOTDIR", zdot.as_os_str());
    let cfg = crate::config::get();
    if cfg.yaat_prompt {
        cmd.env("YAAT_OWN_PROMPT", "1");
    }
    if !cfg.ssh_integration {
        cmd.env("YAAT_NO_SSH_INTEGRATION", "1");
    }
    // las keys de yaat nunca llegan al shell
    for k in crate::config::KEY_NAMES {
        cmd.env_remove(k);
    }

    let child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let reader = pair.master.try_clone_reader()?;
    let writer = pair.master.take_writer()?;

    // Canal acotado: si la UI va por detrás (salida gigante), el lector se
    // bloquea y el PTY hace backpressure en vez de acumular MB en memoria.
    let (tx, rx) = sync_channel(64);
    thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; 16384];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                    if let Some(n) = &notify {
                        n();
                    }
                }
            }
        }
    });

    Ok(Pty {
        master: pair.master,
        writer: Arc::new(Mutex::new(writer)),
        rx,
        child: Mutex::new(Some(child)),
    })
}

pub const INTEGRATION: &str = r#"# yaat shell integration — bloques vía OSC 133, cwd vía OSC 7
[[ -o interactive ]] || return 0
typeset -gi _yaat_had_cmd=0

_yaat_precmd() {
  local e=$?
  if (( _yaat_had_cmd )); then
    printf '\e]133;D;%d\a' $e
    _yaat_had_cmd=0
  fi
  printf '\e]133;A\a'
  if [[ -n $YAAT_OWN_PROMPT ]]; then
    # prompt propio de yaat: > verde (último exit 0) o rojo
    PROMPT='%(?.%F{green}.%F{red})>%f '
    unset RPROMPT
  fi
  # que este hook corra el ÚLTIMO en la próxima vuelta
  precmd_functions=(${precmd_functions:#_yaat_precmd} _yaat_precmd)
}

_yaat_preexec() {
  _yaat_had_cmd=1
  printf '\e]133;C\a'
}

_yaat_cwd() {
  printf '\e]7;file://%s%s\a' "$HOST" "$PWD"
}

# B = empieza el input: se emite cuando ZLE arranca, justo después de
# dibujar el prompt (funciona con cualquier prompt: p10k, starship…)
_yaat_line_init() {
  printf '\e]133;B\a'
}

typeset -g _yaat_zdir=${${(%):-%x}:A:h}
autoload -Uz add-zsh-hook add-zle-hook-widget
add-zsh-hook precmd _yaat_precmd
add-zsh-hook preexec _yaat_preexec
add-zsh-hook chpwd _yaat_cwd
# add-zle-hook-widget exige que la función ya sea un widget
zle -N _yaat_line_init
add-zle-hook-widget line-init _yaat_line_init
_yaat_cwd
"#;

/// .zshenv puente: restaura tu ZDOTDIR y carga tu .zshenv; luego los hooks.
pub const BRIDGE_ZSHENV: &str = r#"# Generado por yaat — no editar a mano (se sobreescribe).
if [[ -n ${YAAT_ORIG_ZDOTDIR-} ]]; then
  ZDOTDIR=$YAAT_ORIG_ZDOTDIR
else
  unset ZDOTDIR
fi
unset YAAT_ORIG_ZDOTDIR
_yaat_integration=${${(%):-%x}:A:h}/shell-integration.zsh
[[ -f ${ZDOTDIR:-$HOME}/.zshenv ]] && source ${ZDOTDIR:-$HOME}/.zshenv
[[ -o interactive && -f $_yaat_integration ]] && source $_yaat_integration
unset _yaat_integration
"#;

/// Crea ~/.config/yaat/zsh con el .zshenv puente + la integración.
fn install_integration() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = crate::config::ensure_dir()?.join("zsh");
    fs::create_dir_all(&dir)?;
    let local = format!("{INTEGRATION}{}", crate::ssh::ZSH_SSH_WRAPPER);
    write_if_changed(&dir.join("shell-integration.zsh"), &local)?;
    // lo que `ssh host` ejecuta en el servidor (integración zsh/bash)
    write_if_changed(
        &dir.join("ssh-bootstrap"),
        &crate::ssh::remote_bootstrap(INTEGRATION, BRIDGE_ZSHENV),
    )?;
    write_if_changed(&dir.join(".zshenv"), BRIDGE_ZSHENV)?;
    Ok(dir)
}

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    if fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    fs::write(path, content)
}
