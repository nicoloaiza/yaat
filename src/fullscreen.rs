//! Emulación completa para apps de pantalla completa (vim, htop, less, tmux,
//! man…). Cuando un programa entra en la pantalla alternativa (`CSI ?1049h`),
//! los bytes pasan a un emulador xterm completo (crate `vt100`): regiones de
//! scroll, inserción, juegos de caracteres, ratón, respuestas a consultas
//! (posición del cursor, atributos del dispositivo), portapapeles OSC 52…
//! Al salir (`CSI ?1049l`) se vuelve al modelo de bloques.

use crate::term::{color256, Cell, Screen, Style, WIDE_TAIL};
use eframe::egui::Color32;

/// Callbacks: lo que el programa le pide al terminal además de dibujar.
#[derive(Default)]
pub struct Replies {
    /// Bytes que hay que devolver al programa por el PTY (respuestas a
    /// consultas como `CSI 6n` o `CSI c`).
    pub to_pty: Vec<u8>,
    /// Texto que el programa quiere en el portapapeles (OSC 52).
    pub clipboard: Option<String>,
}

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let p0 = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c) {
            // DSR: estado (5) y posición del cursor (6)
            (None, 'n') if p0 == 5 => self.to_pty.extend_from_slice(b"\x1b[0n"),
            (None, 'n') if p0 == 6 => {
                let (r, col) = screen.cursor_position();
                self.to_pty
                    .extend_from_slice(format!("\x1b[{};{}R", r + 1, col + 1).as_bytes());
            }
            // DA primario: "VT220 con colores"
            (None, 'c') if p0 == 0 => self.to_pty.extend_from_slice(b"\x1b[?62;22c"),
            // DA secundario
            (Some(b'>'), 'c') => self.to_pty.extend_from_slice(b"\x1b[>1;10;0c"),
            _ => {}
        }
    }

    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        if let Some(bytes) = base64_decode(data) {
            self.clipboard = Some(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
}

/// Un programa de pantalla completa en curso.
pub struct FullScreen {
    parser: vt100::Parser<Replies>,
}

impl FullScreen {
    /// `mode` = el parámetro con que el programa entró (1049, 1047 o 47).
    pub fn new(rows: usize, cols: usize, mode: u16) -> Self {
        let mut parser = vt100::Parser::new_with_callbacks(
            rows.max(1) as u16,
            cols.max(1) as u16,
            0,
            Replies::default(),
        );
        parser.process(format!("\x1b[?{mode}h").as_bytes());
        Self { parser }
    }

    /// Procesa bytes hasta que el programa sale de la pantalla alternativa.
    /// Devuelve cuántos consumió (el resto vuelve al modelo de bloques).
    pub fn feed(&mut self, bytes: &[u8]) -> usize {
        let mut i = 0;
        while i < bytes.len() {
            // texto hasta el próximo ESC: no puede cambiar de pantalla
            let next_esc = bytes[i..]
                .iter()
                .position(|&b| b == 0x1b)
                .map(|p| i + p)
                .unwrap_or(bytes.len());
            if next_esc > i {
                self.parser.process(&bytes[i..next_esc]);
                i = next_esc;
                continue;
            }
            // secuencia de escape: byte a byte, mirando si salió
            let end = bytes[i + 1..]
                .iter()
                .position(|&b| b == 0x1b)
                .map(|p| i + 1 + p)
                .unwrap_or(bytes.len())
                .min(i + 64);
            for j in i..end {
                self.parser.process(&bytes[j..=j]);
                if !self.active() {
                    return j + 1;
                }
            }
            i = end;
        }
        bytes.len()
    }

    /// ¿Sigue en la pantalla alternativa?
    pub fn active(&self) -> bool {
        self.parser.screen().alternate_screen()
    }

    pub fn resize(&mut self, rows: usize, cols: usize) {
        self.parser
            .screen_mut()
            .set_size(rows.max(1) as u16, cols.max(1) as u16);
    }

    pub fn app_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    pub fn cursor_visible(&self) -> bool {
        !self.parser.screen().hide_cursor()
    }

    /// ¿El programa pidió eventos de ratón? (y si en formato SGR)
    pub fn mouse(&self) -> Option<bool> {
        let s = self.parser.screen();
        match s.mouse_protocol_mode() {
            vt100::MouseProtocolMode::None => None,
            _ => Some(s.mouse_protocol_encoding() == vt100::MouseProtocolEncoding::Sgr),
        }
    }

    /// Respuestas pendientes para el PTY y portapapeles pedido.
    pub fn take_replies(&mut self) -> (Vec<u8>, Option<String>) {
        let cb = self.parser.callbacks_mut();
        (std::mem::take(&mut cb.to_pty), cb.clipboard.take())
    }

    /// La pantalla como `Screen` de yaat (para dibujar y seleccionar).
    pub fn snapshot(&self) -> Screen {
        let s = self.parser.screen();
        let (rows, cols) = s.size();
        let mut out = Screen::grid(cols as usize, rows as usize);
        for r in 0..rows {
            let mut line = Vec::with_capacity(cols as usize);
            for c in 0..cols {
                let Some(cell) = s.cell(r, c) else {
                    line.push(Cell::default());
                    continue;
                };
                let ch = if cell.is_wide_continuation() {
                    WIDE_TAIL
                } else {
                    cell.contents().chars().next().unwrap_or(' ')
                };
                line.push(Cell {
                    ch,
                    style: Style {
                        fg: color(cell.fgcolor()),
                        bg: color(cell.bgcolor()),
                        bold: cell.bold(),
                        italic: cell.italic(),
                        underline: cell.underline(),
                        inverse: cell.inverse(),
                        dim: cell.dim(),
                    },
                });
            }
            out.lines[r as usize] = line;
        }
        let (cy, cx) = s.cursor_position();
        out.cy = cy as usize;
        out.cx = cx as usize;
        out
    }
}

fn color(c: vt100::Color) -> Option<Color32> {
    match c {
        vt100::Color::Default => None,
        vt100::Color::Idx(i) => Some(color256(i as u16)),
        vt100::Color::Rgb(r, g, b) => Some(Color32::from_rgb(r, g, b)),
    }
}

/// Bytes de una rueda del ratón para el programa: SGR o X10 clásico. Si el
/// programa no pidió ratón, flechas (como el "alternate scroll" de xterm).
pub fn wheel_bytes(
    up: bool,
    col: usize,
    row: usize,
    mouse: Option<bool>,
    app_cursor: bool,
) -> Vec<u8> {
    match mouse {
        Some(true) => format!(
            "\x1b[<{};{};{}M",
            if up { 64 } else { 65 },
            col + 1,
            row + 1
        )
        .into_bytes(),
        Some(false) => vec![
            0x1b,
            b'[',
            b'M',
            32 + if up { 64 } else { 65 },
            (33 + col.min(222)) as u8,
            (33 + row.min(222)) as u8,
        ],
        None => {
            let k = if up { b'A' } else { b'B' };
            let one = if app_cursor {
                [0x1b, b'O', k]
            } else {
                [0x1b, b'[', k]
            };
            one.repeat(3)
        }
    }
}

/// Clic (botón izquierdo) para el programa, en SGR o X10.
pub fn click_bytes(press: bool, col: usize, row: usize, sgr: bool) -> Vec<u8> {
    if sgr {
        format!(
            "\x1b[<0;{};{}{}",
            col + 1,
            row + 1,
            if press { 'M' } else { 'm' }
        )
        .into_bytes()
    } else {
        // X10/VT200: la liberación es el botón 3
        let b = if press { 0 } else { 3 };
        vec![
            0x1b,
            b'[',
            b'M',
            32 + b,
            (33 + col.min(222)) as u8,
            (33 + row.min(222)) as u8,
        ]
    }
}

/// Base64 estándar (para OSC 52).
fn base64_decode(data: &[u8]) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    };
    let clean: Vec<u8> = data
        .iter()
        .copied()
        .filter(|&c| c != b'=' && !c.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        let mut acc = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            acc |= val(c)? << (18 - 6 * i);
        }
        let n = chunk.len();
        out.push((acc >> 16) as u8);
        if n > 2 {
            out.push((acc >> 8) as u8);
        }
        if n > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dibuja_y_sale_devolviendo_el_resto() {
        let mut f = FullScreen::new(5, 20, 1049);
        let bytes = b"\x1b[2;3Hvim\x1b[?1049l\x1b]133;D;0\x07";
        let used = f.feed(bytes);
        assert!(!f.active());
        // lo que sigue a la salida queda para el modelo de bloques
        assert_eq!(&bytes[used..], b"\x1b]133;D;0\x07");
    }

    #[test]
    fn regiones_de_scroll_y_borrado_como_xterm() {
        let mut f = FullScreen::new(4, 10, 1049);
        f.feed(b"1\r\n2\r\n3\r\n4\x1b[2;3r\x1b[3;1H\r\n5");
        let s = f.snapshot();
        let txt: Vec<String> = (0..4)
            .map(|y| s.text_from(y, 0).trim().to_string())
            .collect();
        assert_eq!(txt, vec!["1", "3", "5", "4"]);
    }

    #[test]
    fn responde_posicion_del_cursor_y_atributos() {
        let mut f = FullScreen::new(10, 40, 1049);
        f.feed(b"\x1b[3;7H\x1b[6n\x1b[c");
        let (r, _) = f.take_replies();
        assert_eq!(r, b"\x1b[3;7R\x1b[?62;22c".to_vec());
    }

    #[test]
    fn portapapeles_osc52() {
        let mut f = FullScreen::new(5, 20, 1049);
        f.feed(b"\x1b]52;c;aG9sYQ==\x07");
        assert_eq!(f.take_replies().1.as_deref(), Some("hola"));
    }

    #[test]
    fn caracteres_anchos_y_colores() {
        let mut f = FullScreen::new(3, 10, 1049);
        f.feed("\x1b[31m日x".as_bytes());
        let s = f.snapshot();
        assert_eq!(s.lines[0][0].ch, '日');
        assert_eq!(s.lines[0][1].ch, WIDE_TAIL);
        assert_eq!(s.lines[0][0].style.fg, Some(color256(1)));
    }

    #[test]
    fn rueda_del_raton() {
        assert_eq!(
            wheel_bytes(true, 4, 2, Some(true), false),
            b"\x1b[<64;5;3M".to_vec()
        );
        assert_eq!(
            wheel_bytes(false, 0, 0, None, false),
            b"\x1b[B\x1b[B\x1b[B".to_vec()
        );
    }
}
