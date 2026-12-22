//! Programas interactivos para el agente: REPLs (python, node, irb),
//! depuradores (lldb, gdb, pdb) y apps de pantalla completa (top, htop,
//! less, vim).
//!
//! Cada uno corre en su propio PTY (no en tu pestaña) con un emulador
//! vt100: el agente manda teclas y lee la PANTALLA tal como la verías tú.
//! Todo se cierra al terminar la misión.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

pub const ROWS: u16 = 30;
pub const COLS: u16 = 100;
/// Sesiones abiertas a la vez por misión.
pub const MAX_SESSIONS: usize = 4;
/// Espera máxima que el modelo puede pedir tras mandar teclas.
pub const MAX_WAIT_MS: u64 = 15_000;

pub struct Session {
    pub command: String,
    parser: Arc<Mutex<vt100::Parser>>,
    /// Momento del último byte recibido (para esperar a que se calme).
    last_output: Arc<Mutex<Instant>>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
}

impl Session {
    /// Lanza `command` en un PTY de 100×30, en `cwd`, sin las keys de yaat.
    pub fn spawn(command: &str, cwd: &str, scrub: &[&str]) -> Result<Session, String> {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())?;
        let mut cmd = CommandBuilder::new(crate::pty::zsh_path());
        cmd.arg("-l");
        cmd.arg("-c");
        cmd.arg(command);
        cmd.cwd(if std::path::Path::new(cwd).is_dir() {
            cwd
        } else {
            "/"
        });
        cmd.env("TERM", "xterm-256color");
        cmd.env("LINES", ROWS.to_string());
        cmd.env("COLUMNS", COLS.to_string());
        // los paginadores sí valen aquí (hay pantalla), pero sin colores
        // que no aportan al modelo
        cmd.env("NO_COLOR", "1");
        cmd.env("PYTHONUNBUFFERED", "1");
        for k in scrub {
            cmd.env_remove(k);
        }
        let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let parser = Arc::new(Mutex::new(vt100::Parser::new(ROWS, COLS, 0)));
        let last_output = Arc::new(Mutex::new(Instant::now()));
        {
            let parser = parser.clone();
            let last = last_output.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut p) = parser.lock() {
                                p.process(&buf[..n]);
                            }
                            if let Ok(mut l) = last.lock() {
                                *l = Instant::now();
                            }
                        }
                    }
                }
            });
        }
        Ok(Session {
            command: command.to_string(),
            parser,
            last_output,
            writer,
            child,
            _master: pair.master,
        })
    }

    pub fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.writer.write_all(bytes).map_err(|e| e.to_string())?;
        self.writer.flush().map_err(|e| e.to_string())
    }

    /// Espera a que la salida se calme (`quiet` sin bytes nuevos) o a que
    /// pase `max`. `abort` se consulta cada 50 ms.
    pub fn settle(&self, quiet: Duration, max: Duration, abort: &dyn Fn() -> bool) {
        let start = Instant::now();
        // un respiro mínimo para que el programa reaccione a las teclas
        std::thread::sleep(Duration::from_millis(80));
        loop {
            if abort() || start.elapsed() >= max {
                return;
            }
            let idle = self
                .last_output
                .lock()
                .map(|l| l.elapsed())
                .unwrap_or(quiet);
            if idle >= quiet {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// exit code si el programa ya terminó.
    pub fn exited(&mut self) -> Option<i32> {
        self.child
            .try_wait()
            .ok()
            .flatten()
            .map(|s| s.exit_code() as i32)
    }

    /// La pantalla como texto: filas sin espacios finales y sin las vacías
    /// del final, más la posición del cursor.
    pub fn screen(&self) -> String {
        let Ok(p) = self.parser.lock() else {
            return String::new();
        };
        let s = p.screen();
        let rows: Vec<String> = s.rows(0, COLS).map(|r| r.trim_end().to_string()).collect();
        let last = rows
            .iter()
            .rposition(|r| !r.is_empty())
            .map(|i| i + 1)
            .unwrap_or(0);
        let (cr, cc) = s.cursor_position();
        let mut out = rows[..last].join("\n");
        out.push_str(&format!(
            "\n[pantalla {COLS}×{ROWS}{}; cursor en fila {}, columna {}]",
            if s.alternate_screen() {
                ", pantalla completa"
            } else {
                ""
            },
            cr + 1,
            cc + 1
        ));
        out
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.exited().is_none() {
            self.kill();
        }
    }
}

/// Traduce las teclas que pide el modelo a bytes: texto literal más
/// nombres entre `<…>`: `<Enter>` `<Tab>` `<Esc>` `<Up>` `<Down>` `<Left>`
/// `<Right>` `<Backspace>` `<Space>` `<PageUp>` `<PageDown>` `<Home>`
/// `<End>` `<Delete>` `<F1>`…`<F12>` y `<C-x>` (Ctrl+letra). Un salto de
/// línea literal cuenta como Enter. Lo que no se reconoce va tal cual.
pub fn encode_keys(keys: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = keys;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('<') {
            if let Some(end) = after.find('>') {
                if let Some(b) = named_key(&after[..end]) {
                    out.extend_from_slice(&b);
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        let c = rest.chars().next().unwrap();
        match c {
            '\n' => out.push(b'\r'),
            c => {
                let mut b = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            }
        }
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn named_key(name: &str) -> Option<Vec<u8>> {
    let n = name.to_ascii_lowercase();
    let s: &[u8] = match n.as_str() {
        "enter" | "return" | "cr" => b"\r",
        "tab" => b"\t",
        "esc" | "escape" => b"\x1b",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "right" => b"\x1b[C",
        "left" => b"\x1b[D",
        "backspace" | "bs" => b"\x7f",
        "space" => b" ",
        "pageup" | "pgup" => b"\x1b[5~",
        "pagedown" | "pgdn" => b"\x1b[6~",
        "home" => b"\x1b[H",
        "end" => b"\x1b[F",
        "delete" | "del" => b"\x1b[3~",
        "f1" => b"\x1bOP",
        "f2" => b"\x1bOQ",
        "f3" => b"\x1bOR",
        "f4" => b"\x1bOS",
        "f5" => b"\x1b[15~",
        "f6" => b"\x1b[17~",
        "f7" => b"\x1b[18~",
        "f8" => b"\x1b[19~",
        "f9" => b"\x1b[20~",
        "f10" => b"\x1b[21~",
        "f11" => b"\x1b[23~",
        "f12" => b"\x1b[24~",
        _ => {
            // <C-c>, <c-d>, <ctrl-r>
            let letter = n.strip_prefix("c-").or_else(|| n.strip_prefix("ctrl-"))?;
            let mut it = letter.chars();
            let (Some(c), None) = (it.next(), it.next()) else {
                return None;
            };
            return match c {
                'a'..='z' => Some(vec![c as u8 - b'a' + 1]),
                '[' => Some(vec![0x1b]),
                '\\' => Some(vec![0x1c]),
                ']' => Some(vec![0x1d]),
                _ => None,
            };
        }
    };
    Some(s.to_vec())
}

/// ¿Las teclas solo navegan/miran? (flechas, páginas, q, esc, letras de
/// control de visores…) Para un visor de solo lectura no hace falta
/// aprobación; en un REPL lo que se escribe y se confirma con Enter sí.
pub fn submits_input(keys: &str) -> bool {
    let b = encode_keys(keys);
    b.contains(&b'\r')
}

/// Programas que solo muestran cosas (para abrirlos sin aprobación). OJO:
/// no basta con esto para dejar de pedir aprobación al escribir teclas:
/// `less`/`man`/`more` tienen un escape `!comando` que ejecuta shell, así
/// que `send_keys` pide aprobación igual cuando las teclas lo usan (ver
/// `risky_in_viewer`). `watch` queda fuera: `watch <lo que sea>` ejecuta
/// ese "lo que sea" de verdad, no es un visor de solo lectura.
pub fn is_viewer(command: &str) -> bool {
    let first = command.split_whitespace().next().unwrap_or("");
    let prog = first.rsplit('/').next().unwrap_or(first);
    matches!(
        prog,
        "top" | "htop" | "btop" | "less" | "more" | "man" | "iftop" | "nvtop" | "glances"
    ) && !command.contains([';', '|', '&', '>', '<', '`', '$', '\n'])
}

/// ¿Estas teclas, mandadas a un visor, podrían ejecutar algo? Enter manda
/// (confirma) lo que se haya escrito, y `!` es el escape de shell de
/// `less`/`man`/`more` (`!rm -rf x` + Enter corre `rm -rf x`).
pub fn risky_in_viewer(keys: &str) -> bool {
    submits_input(keys) || keys.contains('!')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codifica_teclas() {
        assert_eq!(encode_keys("print(1)\n"), b"print(1)\r");
        assert_eq!(encode_keys("q"), b"q");
        assert_eq!(encode_keys("<Up><Enter>"), b"\x1b[A\r");
        assert_eq!(encode_keys("<C-c><c-d>"), vec![3, 4]);
        assert_eq!(encode_keys("a<nada>b"), b"a<nada>b");
        assert_eq!(encode_keys("<Esc>:wq<Enter>"), b"\x1b:wq\r");
        assert_eq!(encode_keys("ñ"), "ñ".as_bytes());
        assert!(submits_input("x = 2\n") && !submits_input("<PageDown>q"));
        assert!(is_viewer("top -o cpu") && is_viewer("less README.md"));
        assert!(!is_viewer("python3") && !is_viewer("vim x.txt"));
        // watch ejecuta lo que se le pase: no es un visor de solo lectura
        assert!(!is_viewer("watch rm -rf /tmp/x"));
        assert!(!is_viewer("watch date"));
        // el escape `!comando` de less/man siempre pide aprobación
        assert!(risky_in_viewer("!rm -rf x\n"));
        assert!(risky_in_viewer("x = 2\n"));
        assert!(!risky_in_viewer("<PageDown>q"));
    }

    #[test]
    fn repl_de_verdad() {
        if !std::path::Path::new("/bin/sh").exists() {
            return;
        }
        let mut s = Session::spawn("sh", "/tmp", &[]).unwrap();
        s.send(&encode_keys("echo $((6*7))\n")).unwrap();
        s.settle(Duration::from_millis(200), Duration::from_secs(5), &|| {
            false
        });
        let screen = s.screen();
        assert!(screen.contains("42"), "{screen}");
        assert!(screen.contains("[pantalla 100×30"));
        s.send(&encode_keys("exit\n")).unwrap();
        let t = Instant::now();
        while s.exited().is_none() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(s.exited(), Some(0));
    }
}
