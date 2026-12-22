//! Modelo de bloques: segmenta el stream del PTY en unidades
//! "prompt + comando + salida" usando los marcadores OSC 133 que emite la
//! integración de shell (ver `pty.rs`):
//! A = empieza el prompt, B = empieza el input, C = empieza la salida,
//! D;n = terminó con exit n.
//!
//! Con `CSI ?1049h` (vim, htop, less…) la salida va a una pantalla
//! alternativa de filas fijas que la UI dibuja a pantalla completa.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use vte::{Params, Perform};

use crate::agent::CmdRecord;
use crate::term::{Screen, ScreenFeeder, Style};

static NEXT_BLOCK_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub struct Block {
    /// Identificador estable (cache de alturas en la UI).
    pub id: u64,
    /// Lo que el shell pintó desde que empezó el prompt (PS1 con colores,
    /// y el eco del comando mientras escribes).
    pub prompt: Screen,
    /// Salida del comando (tras OSC 133 C).
    pub output: Screen,
    pub exit: Option<i32>,
    pub started: Instant,
    pub duration: Option<f64>,
    pub cwd: String,
    /// Posición (línea, columna) en `prompt` donde empieza lo que escribes
    /// (OSC 133 B). None si el shell no la marcó.
    pub input_start: Option<(usize, usize)>,
    /// Bloque de un comando del agente (no pasó por tu shell).
    pub agent: bool,
    /// Servidor remoto donde corrió (sesión ssh), si no es esta máquina.
    pub host: Option<String>,
    /// Plegado en la UI (solo se ve la cabecera y el pie).
    pub collapsed: bool,
    /// Marcado (⌘B) para volver a él rápido.
    pub bookmarked: bool,
}

impl Block {
    fn new(cols: usize, cwd: &str) -> Self {
        Self {
            id: NEXT_BLOCK_ID.fetch_add(1, Ordering::Relaxed),
            prompt: Screen::new(cols),
            output: Screen::new(cols),
            exit: None,
            started: Instant::now(),
            duration: None,
            cwd: cwd.to_string(),
            input_start: None,
            agent: false,
            host: None,
            collapsed: false,
            bookmarked: false,
        }
    }

    /// El bloque como Markdown para compartirlo: comando, salida y resultado.
    pub fn to_markdown(&self) -> String {
        let cmd = self.command_text();
        let out = self.output.plain_text();
        let place = match &self.host {
            Some(h) => format!("{h}:{}", self.cwd),
            None => self.cwd.clone(),
        };
        let mut md = format!("```console\n$ {cmd}\n");
        if !out.is_empty() {
            md.push_str(&out);
            md.push('\n');
        }
        md.push_str("```\n");
        let mut meta = Vec::new();
        if let Some(e) = self.exit {
            meta.push(format!("exit {e}"));
        }
        meta.push(format!("`{place}`"));
        if let Some(d) = self.duration {
            meta.push(format!("{d:.1} s"));
        }
        md.push_str(&format!("_{}_\n", meta.join(" · ")));
        md
    }

    /// Lo que se escribió en el prompt (el comando), sin el prompt.
    pub fn command_text(&self) -> String {
        if let Some((y0, x0)) = self.input_start {
            let mut out = String::new();
            for y in y0..self.prompt.lines.len() {
                let x = if y == y0 { x0 } else { 0 };
                out.push_str(&strip_rprompt(&self.prompt.text_from(y, x)));
            }
            return out.trim().to_string();
        }
        // sin marca B: heurística del prompt "> " de yaat
        let all: Vec<String> = (0..self.prompt.lines.len())
            .map(|y| self.prompt.text_from(y, 0).trim_end().to_string())
            .collect();
        let s = all.join("\n");
        let s = s.trim();
        s.strip_prefix('>').map(str::trim).unwrap_or(s).to_string()
    }
}

/// Un comando que acaba de terminar (para el historial y los avisos).
#[derive(Clone, Debug, PartialEq)]
pub struct Finished {
    pub cmd: String,
    pub exit: i32,
    pub duration: f64,
    /// Carpeta donde se ejecutó (antes de un posible `cd`); en ssh,
    /// "servidor:/ruta".
    pub cwd: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Antes del primer prompt: salida va al bloque "preamble".
    Idle,
    /// Shell en prompt (bytes -> block.prompt).
    Prompt,
    /// Comando ejecutándose (bytes -> block.output).
    Output,
}

const MAX_BLOCKS: usize = 300;
/// Tope total de líneas entre todos los bloques de una pestaña.
const MAX_TOTAL_LINES: usize = 200_000;

pub struct Terminal {
    pub blocks: Vec<Block>,
    pub phase: Phase,
    pub cols: usize,
    pub rows: usize,
    pub cwd: String,
    /// Programa de pantalla completa (vim, htop…) con emulación completa.
    /// Mientras exista, manda la UI.
    pub full: Option<crate::fullscreen::FullScreen>,
    /// DECCKM: las flechas van como ESC O x (apps full-screen).
    pub app_cursor: bool,
    /// El programa pidió bracketed paste (?2004h).
    pub bracketed_paste: bool,
    /// Cursor visible (?25).
    pub cursor_visible: bool,
    /// Último comando terminado, sin consumir por la UI.
    pub finished: Option<Finished>,
    /// Respuestas para el programa (p. ej. posición del cursor) que hay que
    /// escribir en el PTY.
    pub replies: Vec<u8>,
    /// Texto que un programa pidió copiar (OSC 52).
    pub clipboard: Option<String>,
    /// Servidor de la sesión ssh actual (según OSC 7), si no es esta máquina.
    pub remote_host: Option<String>,
    local_host: String,
}

impl Terminal {
    pub fn new(cols: usize, rows: usize) -> Self {
        let preamble = Block::new(cols, "~");
        Self {
            blocks: vec![preamble],
            phase: Phase::Idle,
            cols,
            rows,
            cwd: "~".into(),
            full: None,
            app_cursor: false,
            bracketed_paste: false,
            cursor_visible: true,
            finished: None,
            replies: Vec::new(),
            clipboard: None,
            remote_host: None,
            local_host: crate::ssh::local_hostname(),
        }
    }

    /// Feed de bytes crudos del PTY. El parser vive fuera de `Terminal`
    /// para evitar el doble borrow (`parser.advance(self, ..)`).
    pub fn feed(&mut self, parser: &mut vte::Parser, bytes: &[u8]) {
        let mut i = 0;
        while i < bytes.len() {
            if let Some(full) = self.full.as_mut() {
                i += full.feed(&bytes[i..]);
                let (r, clip) = full.take_replies();
                self.replies.extend(r);
                if clip.is_some() {
                    self.clipboard = clip;
                }
                if !full.active() {
                    self.leave_full();
                }
                continue;
            }
            parser.advance(self, bytes[i]);
            i += 1;
        }
    }

    /// ¿Hay un programa de pantalla completa (vim, htop…)?
    pub fn in_full_screen(&self) -> bool {
        self.full.is_some()
    }

    /// Flechas en modo aplicación (del programa de pantalla completa si hay).
    pub fn app_cursor(&self) -> bool {
        match &self.full {
            Some(f) => f.app_cursor(),
            None => self.app_cursor,
        }
    }

    pub fn bracketed(&self) -> bool {
        match &self.full {
            Some(f) => f.bracketed_paste(),
            None => self.bracketed_paste,
        }
    }

    fn leave_full(&mut self) {
        self.full = None;
        self.app_cursor = false;
    }

    pub fn set_size(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.rows = rows;
        if let Some(last) = self.blocks.last_mut() {
            last.prompt.cols = cols;
            last.output.cols = cols;
        }
        if let Some(full) = self.full.as_mut() {
            full.resize(rows, cols);
        }
    }

    /// Recompone al ancho actual la salida de los bloques ya terminados
    /// (el último, abierto, no se toca). A lo sumo `max` bloques por llamada
    /// para no congelar la UI mientras se arrastra el borde; devuelve true si
    /// quedan pendientes.
    pub fn reflow_finished(&mut self, max: usize) -> bool {
        let cols = self.cols;
        let n = self.blocks.len();
        if n < 2 {
            return false;
        }
        let mut done = 0;
        for b in self.blocks[..n - 1].iter_mut().rev() {
            if b.output.cols == cols && b.prompt.cols == cols {
                continue;
            }
            if done >= max {
                return true;
            }
            b.output.reflow(cols);
            b.prompt.reflow(cols);
            done += 1;
        }
        false
    }

    /// ¿Hay un bloque abierto en prompt? (para dibujar el cursor ahí)
    pub fn open_prompt(&self) -> bool {
        self.phase == Phase::Prompt && self.full.is_none()
    }

    /// Lo que estás escribiendo en el prompt (de la marca B al cursor).
    pub fn current_input(&self) -> Option<String> {
        let block = self.blocks.last()?;
        let screen = &block.prompt;
        if let Some((y0, x0)) = block.input_start {
            let mut out = String::new();
            for y in y0..=screen.cy.min(screen.lines.len().saturating_sub(1)) {
                let line = screen.lines.get(y)?;
                let from = if y == y0 { x0 } else { 0 };
                // en la línea del cursor, cortar en el cursor: así las
                // sugerencias grises de zsh-autosuggestions no se cuelan
                let to = if y == screen.cy {
                    screen.cx.min(line.len())
                } else {
                    line.len()
                };
                if from < to {
                    out.extend(
                        line[from..to]
                            .iter()
                            .filter(|c| c.ch != crate::term::WIDE_TAIL)
                            .map(|c| c.ch),
                    );
                }
            }
            return Some(out.trim().to_string());
        }
        // sin marca B: prompt "> " de yaat
        let line = screen.lines.get(screen.cy)?;
        let pcol = line.iter().position(|c| c.ch == '>')?;
        let end = screen.cx.min(line.len());
        let cells = line.get(pcol + 1..end)?;
        let input: String = cells.iter().map(|c| c.ch).collect();
        Some(input.trim().to_string())
    }

    fn screen_mut(&mut self) -> Option<&mut Screen> {
        let b = self.blocks.last_mut()?;
        let screen = match self.phase {
            Phase::Prompt => &mut b.prompt,
            _ => &mut b.output,
        };
        Some(screen)
    }

    fn push_block(&mut self, block: Block) {
        self.blocks.push(block);
        self.trim_history();
    }

    /// Tope de bloques y de líneas totales: se descartan los más viejos.
    fn trim_history(&mut self) {
        if self.blocks.len() > MAX_BLOCKS {
            let excess = self.blocks.len() - MAX_BLOCKS;
            self.blocks.drain(0..excess);
        }
        let mut total: usize = self
            .blocks
            .iter()
            .map(|b| b.prompt.lines.len() + b.output.lines.len())
            .sum();
        let mut drop = 0;
        while total > MAX_TOTAL_LINES && drop + 1 < self.blocks.len() {
            total -= self.blocks[drop].prompt.lines.len() + self.blocks[drop].output.lines.len();
            drop += 1;
        }
        if drop > 0 {
            self.blocks.drain(0..drop);
        }
    }

    /// Agrega como bloque un comando que corrió el agente (fuera del PTY).
    /// Se inserta ANTES del prompt abierto, que sigue siendo el último.
    pub fn push_agent_block(&mut self, rec: &CmdRecord) {
        let mut b = Block::new(self.cols, &rec.cwd);
        b.agent = true;
        b.exit = Some(rec.exit);
        b.duration = Some(rec.duration);
        // cabecera: "» comando" (el » en ámbar; Hack trae este carácter)
        b.prompt.set_style(Style {
            fg: Some(eframe::egui::Color32::from_rgb(250, 190, 80)),
            ..Style::default()
        });
        for ch in "» ".chars() {
            b.prompt.print(ch);
        }
        b.prompt.set_style(Style::default());
        b.input_start = Some((0, 2));
        for ch in rec.cmd.chars() {
            if ch == '\n' {
                b.prompt.execute(b'\r');
                b.prompt.execute(b'\n');
            } else {
                b.prompt.print(ch);
            }
        }
        // salida: pasa por el parser (colores, \r, etc.)
        let mut parser = vte::Parser::new();
        let mut feeder = ScreenFeeder(&mut b.output);
        for &byte in rec.output.as_bytes() {
            if byte == b'\n' {
                parser.advance(&mut feeder, b'\r');
            }
            parser.advance(&mut feeder, byte);
        }
        if rec.timed_out {
            for ch in "\n(timeout: yaat lo detuvo)".chars() {
                if ch == '\n' {
                    b.output.execute(b'\r');
                    b.output.execute(b'\n');
                } else {
                    b.output.print(ch);
                }
            }
        }
        let open_last = self.phase == Phase::Prompt && !self.blocks.is_empty();
        if open_last {
            let at = self.blocks.len() - 1;
            self.blocks.insert(at, b);
            self.trim_history();
        } else {
            self.push_block(b);
        }
    }

    fn on_osc133(&mut self, code: u8, exit_raw: Option<&[u8]>) {
        match code {
            b'A' => {
                // Nuevo prompt -> nuevo bloque.
                let mut b = Block::new(self.cols, &self.cwd);
                b.host = self.remote_host.clone();
                self.push_block(b);
                self.phase = Phase::Prompt;
            }
            b'B' => {
                if self.phase == Phase::Prompt {
                    if let Some(b) = self.blocks.last_mut() {
                        b.input_start = Some((b.prompt.cy, b.prompt.cx));
                    }
                }
            }
            b'C' => {
                self.phase = Phase::Output;
                // la duración mide el comando, no el rato que pasaste escribiendo
                if let Some(b) = self.blocks.last_mut() {
                    b.started = Instant::now();
                }
            }
            b'D' => {
                let exit = exit_raw
                    .and_then(|p| std::str::from_utf8(p).ok())
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .unwrap_or(0);
                let cwd = self.cwd.clone();
                if let Some(b) = self.blocks.last_mut() {
                    let d = b.started.elapsed().as_secs_f64();
                    b.exit = Some(exit);
                    b.duration = Some(d);
                    let ran_in = match &b.host {
                        Some(h) => format!("{h}:{}", b.cwd),
                        None => b.cwd.clone(),
                    };
                    // el pie muestra dónde quedaste: tras un `cd`, la carpeta
                    // nueva (el OSC 7 del chpwd llega antes que este D)
                    b.cwd = cwd;
                    self.finished = Some(Finished {
                        cmd: b.command_text(),
                        exit,
                        duration: d,
                        cwd: ran_in,
                    });
                }
                self.phase = Phase::Idle;
            }
            _ => {}
        }
    }

    /// Modos privados DEC (CSI ? n h / l).
    fn private_mode(&mut self, ps: &[Vec<u16>], on: bool) {
        for p in ps.iter().filter_map(|v| v.first().copied()) {
            match p {
                1 => self.app_cursor = on,
                25 => self.cursor_visible = on,
                2004 => self.bracketed_paste = on,
                // de aquí en adelante, emulación completa (vt100)
                47 | 1047 | 1049 if on && self.full.is_none() => {
                    self.full = Some(crate::fullscreen::FullScreen::new(self.rows, self.cols, p));
                }
                _ => {}
            }
        }
    }
}

impl Perform for Terminal {
    fn print(&mut self, c: char) {
        if let Some(s) = self.screen_mut() {
            s.print(c);
        }
    }

    fn execute(&mut self, byte: u8) {
        if let Some(s) = self.screen_mut() {
            s.execute(byte);
        }
    }

    fn csi_dispatch(&mut self, params: &Params, inter: &[u8], _ignore: bool, action: char) {
        let ps: Vec<Vec<u16>> = params.iter().map(|p| p.to_vec()).collect();
        if inter == b"?" {
            match action {
                'h' => self.private_mode(&ps, true),
                'l' => self.private_mode(&ps, false),
                _ => {}
            }
            return;
        }
        if !inter.is_empty() {
            return; // CSI > c, CSI = …: no los emulamos
        }
        if let Some(s) = self.screen_mut() {
            s.csi(&ps, action);
        }
    }

    fn esc_dispatch(&mut self, inter: &[u8], _ignore: bool, byte: u8) {
        if !inter.is_empty() {
            return;
        }
        match byte {
            // DECKPAM/DECKPNM: no cambian nada visible
            b'=' | b'>' => {}
            _ => {
                if let Some(s) = self.screen_mut() {
                    s.esc(byte);
                }
            }
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell: bool) {
        match params.first().copied().unwrap_or(&[]) {
            b"133" => {
                let code = params
                    .get(1)
                    .and_then(|p| p.first())
                    .copied()
                    .unwrap_or(b'A');
                self.on_osc133(code, params.get(2).copied());
            }
            b"7" => {
                // OSC 7: cwd ("file://host/path" o "file:///path")
                if let Some(p) = params.get(1) {
                    let s = String::from_utf8_lossy(p);
                    let rest = s.trim_start_matches("file://");
                    let slash = rest.find('/').unwrap_or(rest.len());
                    let (host, path) = rest.split_at(slash);
                    self.cwd = percent_decode(path);
                    self.remote_host =
                        (!crate::ssh::is_local(host, &self.local_host)).then(|| host.to_string());
                    if let Some(b) = self.blocks.last_mut() {
                        if b.exit.is_none() && self.phase == Phase::Prompt {
                            b.host = self.remote_host.clone();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn hook(&mut self, _params: &Params, _inter: &[u8], _ignore: bool, _action: char) {}
    fn put(&mut self, _byte: u8) {}
    fn unhook(&mut self) {}
}

/// Quita el RPROMPT (p10k/starship lo dejan a la derecha de la línea): lo
/// que venga tras un hueco de 3+ espacios hasta el final.
fn strip_rprompt(line: &str) -> String {
    let t = line.trim_end();
    match t.find("   ") {
        Some(i) if !t[i..].trim().is_empty() => t[..i].to_string(),
        _ => t.to_string(),
    }
}

/// Decodifica %XX (OSC 7 puede venir codificado). Trabaja sobre bytes
/// (nunca con `s[..]`): si `%` va seguido de un carácter multibyte (p. ej.
/// `%€`), cortar la cadena por posición de byte partiría ese carácter a la
/// mitad y haría panic.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(t: &mut Terminal, s: &[u8]) {
        let mut p = vte::Parser::new();
        t.feed(&mut p, s);
    }

    #[test]
    fn marca_b_delimita_el_input_con_cualquier_prompt() {
        let mut t = Terminal::new(80, 24);
        feed(
            &mut t,
            b"\x1b]133;A\x07~/proyecto on main \xe2\x9d\xaf \x1b]133;B\x07git status",
        );
        assert_eq!(t.current_input().as_deref(), Some("git status"));
        feed(&mut t, b"\r\n\x1b]133;C\x07salida\r\n\x1b]133;D;0\x07");
        assert_eq!(t.blocks.last().unwrap().command_text(), "git status");
        assert_eq!(t.blocks.last().unwrap().exit, Some(0));
    }

    #[test]
    fn pantalla_alternativa_entra_y_sale() {
        let mut t = Terminal::new(20, 5);
        feed(
            &mut t,
            b"\x1b]133;A\x07> \x1b]133;C\x07\x1b[?1049h\x1b[2;3Hvim",
        );
        assert!(t.in_full_screen());
        assert_eq!(
            t.full.as_ref().unwrap().snapshot().text_from(1, 2).trim(),
            "vim"
        );
        // al salir, el D que viene detrás en el MISMO trozo cierra el bloque
        feed(&mut t, b"\x1b[?1049l\x1b]133;D;0\x07");
        assert!(!t.in_full_screen());
        assert_eq!(t.blocks.last().unwrap().exit, Some(0));
        // lo de vim no quedó en el bloque
        let out = &t.blocks.last().unwrap().output;
        let all: String = (0..out.lines.len()).map(|y| out.text_from(y, 0)).collect();
        assert!(!all.contains("vim"));
    }

    #[test]
    fn bloque_del_agente_va_antes_del_prompt_abierto() {
        let mut t = Terminal::new(80, 24);
        feed(&mut t, b"\x1b]133;A\x07> ");
        t.push_agent_block(&CmdRecord {
            cmd: "ls".into(),
            output: "a\nb\n".into(),
            exit: 0,
            cwd: "/tmp".into(),
            duration: 0.1,
            timed_out: false,
        });
        let n = t.blocks.len();
        assert!(t.blocks[n - 2].agent);
        assert!(!t.blocks[n - 1].agent);
        assert_eq!(t.blocks[n - 2].command_text(), "ls");
        assert!(t.open_prompt());
    }

    #[test]
    fn el_rprompt_no_entra_en_el_comando() {
        let mut t = Terminal::new(60, 24);
        feed(
            &mut t,
            b"\x1b]133;A\x07~ \x1b]133;B\x07ls -la                        \xe2\x9c\x94 10:32",
        );
        feed(&mut t, b"\r\n\x1b]133;C\x07\x1b]133;D;0\x07");
        assert_eq!(t.blocks.last().unwrap().command_text(), "ls -la");
    }

    #[test]
    fn tras_cd_el_bloque_muestra_la_carpeta_nueva() {
        let mut t = Terminal::new(80, 24);
        feed(
            &mut t,
            b"\x1b]7;file://mac/Users/nico/Local/Repos/Personal/yaat\x07",
        );
        feed(
            &mut t,
            b"\x1b]133;A\x07> \x1b]133;B\x07cd ~/Local/Personal\r\n\x1b]133;C\x07",
        );
        feed(
            &mut t,
            b"\x1b]7;file://mac/Users/nico/Local/Personal\x07\x1b]133;D;0\x07",
        );
        assert_eq!(t.blocks.last().unwrap().cwd, "/Users/nico/Local/Personal");
    }

    #[test]
    fn osc7_de_un_servidor_marca_el_bloque() {
        let mut t = Terminal::new(80, 24);
        t.local_host = "mac".into();
        feed(
            &mut t,
            b"\x1b]7;file://servidor/home/nico\x07\x1b]133;A\x07$ ",
        );
        assert_eq!(t.remote_host.as_deref(), Some("servidor"));
        assert_eq!(t.blocks.last().unwrap().host.as_deref(), Some("servidor"));
        assert_eq!(t.cwd, "/home/nico");
        feed(&mut t, b"\x1b]7;file://mac/Users/nico\x07");
        assert!(t.remote_host.is_none());
    }

    #[test]
    fn bloque_a_markdown() {
        let mut t = Terminal::new(80, 24);
        feed(&mut t, b"\x1b]7;file://x/tmp\x07\x1b]133;A\x07> \x1b]133;B\x07ls\r\n\x1b]133;C\x07a\r\nb\r\n\x1b]133;D;0\x07");
        let md = t.blocks.last().unwrap().to_markdown();
        assert!(md.starts_with("```console\n$ ls\na\nb\n```\n"), "{md}");
        assert!(md.contains("exit 0"));
    }

    #[test]
    fn osc7_decodifica() {
        assert_eq!(
            percent_decode("/Users/nico/Mis%20Docs"),
            "/Users/nico/Mis Docs"
        );
    }

    #[test]
    fn osc7_no_panica_con_percent_multibyte() {
        // "%" seguido de un carácter que ocupa varios bytes (€ = 3 bytes):
        // no debe partirlo ni hacer panic, y lo deja tal cual (no es hex).
        assert_eq!(percent_decode("/tmp/%€/x"), "/tmp/%€/x");
        assert_eq!(percent_decode("%"), "%");
        assert_eq!(percent_decode("%2"), "%2");
        assert_eq!(percent_decode("abc%"), "abc%");
    }
}
