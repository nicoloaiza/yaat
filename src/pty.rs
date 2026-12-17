//! PTY: lanza zsh con integración de shell inyectada (ZDOTDIR override)
//! que emite los marcadores OSC 133 (bloques) y OSC 7 (cwd).

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

pub struct Pty {
    pub master: Box<dyn MasterPty + Send>,
    pub writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pub rx: Receiver<Vec<u8>>,
    child: Mutex<Option<Box<dyn portable_pty::Child + Send>>>,
}

impl Pty {
    /// Mata el proceso hijo (al cerrar una pestaña).
    pub fn kill(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(c) = guard.as_mut() {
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

pub fn spawn_zsh(cols: u16, rows: u16) -> Result<Pty, Box<dyn std::error::Error>> {
    let zdot = install_integration()?;

    let pty_system = native_pty_system();
    let pair = pty_system.openpty(PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    })?;

    let mut cmd = CommandBuilder::new("zsh");
    cmd.arg("-i");
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORFGBG", "15;0");
    cmd.env("ZDOTDIR", zdot.as_os_str());

    let child = pair.slave.spawn_command(cmd)?;
    let reader = pair.master.try_clone_reader()?;
    let writer = pair.master.take_writer()?;

    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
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

/// Crea ~/.config/yaat con .zshrc puente + hooks de integración.
fn install_integration() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let home = std::env::var_os("HOME").ok_or("HOME no está definida")?;
    let dir = PathBuf::from(home)
        .join(".config")
        .join("yaat");
    fs::create_dir_all(&dir)?;

    let integration = r#"# yaat shell integration — bloques via OSC 133
typeset -gi _yaat_had_cmd=0

_yaat_precmd() {
  if (( _yaat_had_cmd )); then
    printf '\e]133;D;%d\a' $?
    _yaat_had_cmd=0
  fi
  printf '\e]133;A\a'
  # Prompt propio de yaat: la app reconoce el prefijo "> " para leer
  # el input y decidir en el Enter: comando directo o instrucción para la IA.
  PROMPT='%(?.%F{green}.%F{red})>%f '
  unset RPROMPT
}

_yaat_preexec() {
  _yaat_had_cmd=1
  printf '\e]133;C\a'
}

_yaat_cwd() {
  printf '\e]7;file://%s%s\a' "$HOST" "$PWD"
}

autoload -Uz add-zsh-hook
add-zsh-hook precmd _yaat_precmd
add-zsh-hook preexec _yaat_preexec
add-zsh-hook chpwd _yaat_cwd
_yaat_cwd
"#;
    fs::write(dir.join("shell-integration.zsh"), integration)?;

    // .zshrc puente: respeta el .zshrc del usuario y añade nuestros hooks.
    let zshrc = format!(
        r#"# Generado por yaat — no editar a mano (se sobreescribe).
[[ -f "$HOME/.zshrc" ]] && source "$HOME/.zshrc"
source "{integration_dir}/shell-integration.zsh"
"#,
        integration_dir = dir.display()
    );
    fs::write(dir.join(".zshrc"), zshrc)?;

    Ok(dir)
}
