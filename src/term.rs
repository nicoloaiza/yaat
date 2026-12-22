//! Emulador VT: grid de celdas + parser de secuencias ANSI (vte).
//!
//! Dos modos de pantalla:
//! - **bloque** (por defecto): "scrollback infinito" con cursor absoluto
//!   dentro del bloque, con tope de líneas. Cubre lo que emite un shell
//!   interactivo (prompt, colores, ls, git, builds, edición de ZLE).
//! - **grid** (pantalla alternativa, `CSI ?1049h`): filas fijas, región de
//!   scroll, inserción/borrado de líneas. Es lo que usan vim, htop, less.

use eframe::egui::Color32;
use unicode_width::UnicodeWidthChar;
use vte::{Params, Perform};

/// Texto por defecto del tema activo.
pub fn default_fg() -> Color32 {
    crate::theme::current().fg
}

/// Fondo por defecto del tema activo.
pub fn default_bg() -> Color32 {
    crate::theme::current().bg
}

/// Celda "cola" de un carácter ancho (CJK, emoji): ocupa la 2.ª columna.
pub const WIDE_TAIL: char = '\0';

/// Tope de líneas por pantalla de bloque (un `cat` gigante o un `yes` ya
/// no se comen la memoria).
pub const MAX_LINES: usize = 20_000;
/// Margen antes de recortar en bloque las líneas antiguas: `drain(0..n)` en
/// cada línea nueva movería 20 000 líneas por cada línea (O(n²) en salidas
/// gigantes). Se recorta de golpe cada `TRIM_SLACK` líneas.
const TRIM_SLACK: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Style {
    pub fg: Option<Color32>,
    pub bg: Option<Color32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub dim: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub ch: char,
    pub style: Style,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            style: Style::default(),
        }
    }
}

pub type Line = Vec<Cell>;

/// Pantalla de celdas. Cada bloque tiene dos (prompt / salida); la
/// pantalla alternativa es una en modo grid.
#[derive(Debug, Clone)]
pub struct Screen {
    pub cols: usize,
    pub lines: Vec<Line>,
    pub cx: usize,
    pub cy: usize,
    cur_style: Style,
    saved: Option<(usize, usize, Style)>,
    /// Modo grid: Some(filas). None = modo bloque.
    rows: Option<usize>,
    scroll_top: usize,
    scroll_bot: usize,
    /// Líneas descartadas por el tope (para mantener índices estables).
    pub dropped: usize,
    /// Líneas (índice absoluto = `dropped` + posición) que terminaron por
    /// auto-wrap y continúan en la siguiente: permite recomponerlas al
    /// cambiar el ancho de la ventana.
    wrapped: std::collections::HashSet<usize>,
}

impl Screen {
    pub fn new(cols: usize) -> Self {
        Self {
            cols,
            lines: vec![Line::new()],
            cx: 0,
            cy: 0,
            cur_style: Style::default(),
            saved: None,
            rows: None,
            scroll_top: 0,
            scroll_bot: 0,
            dropped: 0,
            wrapped: std::collections::HashSet::new(),
        }
    }

    /// Pantalla de filas fijas (pantalla alternativa).
    pub fn grid(cols: usize, rows: usize) -> Self {
        let rows = rows.max(1);
        Self {
            cols,
            lines: vec![Line::new(); rows],
            cx: 0,
            cy: 0,
            cur_style: Style::default(),
            saved: None,
            rows: Some(rows),
            scroll_top: 0,
            scroll_bot: rows - 1,
            dropped: 0,
            wrapped: std::collections::HashSet::new(),
        }
    }

    pub fn is_grid(&self) -> bool {
        self.rows.is_some()
    }

    /// ¿La pantalla no tiene contenido visible?
    pub fn is_empty(&self) -> bool {
        self.lines
            .iter()
            .all(|l| l.iter().all(|c| c.ch == ' ' || c.ch == WIDE_TAIL))
    }

    /// Cambia el tamaño (en grid ajusta filas; en bloque solo columnas).
    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        if let Some(old) = self.rows {
            let rows = rows.max(1);
            if rows < old {
                // quitar por arriba si el cursor quedaría fuera
                let excess = (self.cy + 1).saturating_sub(rows);
                self.lines.drain(0..excess.min(self.lines.len()));
                self.cy -= excess.min(self.cy);
            }
            self.lines.resize(rows, Line::new());
            self.rows = Some(rows);
            self.scroll_top = 0;
            self.scroll_bot = rows - 1;
            self.cy = self.cy.min(rows - 1);
        }
        self.cx = self.cx.min(cols.saturating_sub(1));
    }

    fn line_mut(&mut self, y: usize) -> &mut Line {
        while self.lines.len() <= y {
            self.lines.push(Line::new());
        }
        &mut self.lines[y]
    }

    fn max_row(&self) -> usize {
        self.rows.map(|r| r - 1).unwrap_or(usize::MAX)
    }

    fn scroll_up(&mut self, n: usize) {
        let (top, bot) = (self.scroll_top, self.scroll_bot.min(self.lines.len() - 1));
        for _ in 0..n {
            if top <= bot {
                self.lines.remove(top);
                self.lines.insert(bot, Line::new());
            }
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let (top, bot) = (self.scroll_top, self.scroll_bot.min(self.lines.len() - 1));
        for _ in 0..n {
            if top <= bot {
                self.lines.remove(bot);
                self.lines.insert(top, Line::new());
            }
        }
    }

    fn newline(&mut self) {
        if self.rows.is_some() {
            if self.cy == self.scroll_bot {
                self.scroll_up(1);
            } else if self.cy < self.max_row() {
                self.cy += 1;
            }
            return;
        }
        if self.cy + 1 >= self.lines.len() {
            self.lines.push(Line::new());
        }
        self.cy += 1;
        // tope de líneas: descartar por arriba en bloques (no en cada línea)
        if self.lines.len() > MAX_LINES + TRIM_SLACK {
            let excess = self.lines.len() - MAX_LINES;
            self.lines.drain(0..excess);
            self.cy = self.cy.saturating_sub(excess);
            self.dropped += excess;
        }
    }

    fn reverse_index(&mut self) {
        if self.rows.is_some() && self.cy == self.scroll_top {
            self.scroll_down(1);
        } else {
            self.cy = self.cy.saturating_sub(1);
        }
    }

    /// Recompone una pantalla de bloque (no la alternativa) a otro ancho:
    /// une las líneas partidas por auto-wrap y las vuelve a partir. Solo
    /// para bloques terminados: no conserva el cursor.
    pub fn reflow(&mut self, new_cols: usize) {
        if self.rows.is_some() || new_cols == 0 || new_cols == self.cols {
            self.cols = new_cols.max(1);
            return;
        }
        let n = self.lines.len();
        let mut logical: Vec<Line> = Vec::new();
        let mut cur: Line = Vec::new();
        for (i, l) in std::mem::take(&mut self.lines).into_iter().enumerate() {
            cur.extend(l);
            if self.wrapped.contains(&(self.dropped + i)) && i + 1 < n {
                continue;
            }
            logical.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            logical.push(cur);
        }
        let mut lines: Vec<Line> = Vec::new();
        let mut wrapped = std::collections::HashSet::new();
        for l in logical {
            if l.len() <= new_cols {
                lines.push(l);
                continue;
            }
            let mut i = 0;
            while i < l.len() {
                let mut end = (i + new_cols).min(l.len());
                // no separar un carácter ancho de su cola
                if end < l.len() && l[end].ch == WIDE_TAIL && end > i + 1 {
                    end -= 1;
                }
                lines.push(l[i..end].to_vec());
                if end < l.len() {
                    wrapped.insert(self.dropped + lines.len() - 1);
                }
                i = end;
            }
        }
        if lines.is_empty() {
            lines.push(Line::new());
        }
        self.cy = lines.len() - 1;
        self.cx = lines[self.cy].len();
        self.lines = lines;
        self.wrapped = wrapped;
        self.cols = new_cols;
    }

    pub fn print(&mut self, c: char) {
        let w = c.width().unwrap_or(0);
        if w == 0 {
            return; // combinantes / de ancho cero: sin celda propia
        }
        if self.cols > 0 && self.cx + w > self.cols {
            // auto-wrap
            if self.rows.is_none() {
                self.wrapped.insert(self.dropped + self.cy);
            }
            self.cx = 0;
            self.newline();
        }
        let (cx, cy, st) = (self.cx, self.cy, self.cur_style);
        let line = self.line_mut(cy);
        while line.len() < cx + w {
            line.push(Cell::default());
        }
        line[cx] = Cell { ch: c, style: st };
        if w == 2 {
            line[cx + 1] = Cell {
                ch: WIDE_TAIL,
                style: st,
            };
        }
        self.cx += w;
    }

    pub fn execute(&mut self, b: u8) {
        match b {
            0x0a..=0x0c => self.newline(),
            0x0d => self.cx = 0,
            0x08 => self.cx = self.cx.saturating_sub(1),
            0x09 => {
                if self.cols == 0 {
                    return;
                }
                let next = ((self.cx / 8) + 1) * 8;
                self.cx = next.min(self.cols - 1);
            }
            _ => {}
        }
    }

    pub fn esc(&mut self, byte: u8) {
        match byte {
            b'7' => self.saved = Some((self.cx, self.cy, self.cur_style)),
            b'8' => {
                if let Some((x, y, st)) = self.saved {
                    self.cx = x;
                    self.cy = y.min(self.max_row());
                    self.cur_style = st;
                }
            }
            b'M' => self.reverse_index(),
            b'D' => self.newline(),
            b'E' => {
                self.cx = 0;
                self.newline();
            }
            b'c' => {
                *self = match self.rows {
                    Some(r) => Screen::grid(self.cols, r),
                    None => Screen::new(self.cols),
                }
            }
            _ => {}
        }
    }

    /// Borra celdas [from, to) de la línea `y` (con el fondo actual).
    fn erase(&mut self, y: usize, from: usize, to: Option<usize>) {
        let bg = Cell {
            ch: ' ',
            style: Style {
                bg: self.cur_style.bg,
                ..Style::default()
            },
        };
        let line = self.line_mut(y);
        match to {
            None => line.truncate(from),
            Some(to) => {
                let to = to.min(line.len());
                for c in line.iter_mut().take(to).skip(from) {
                    *c = bg;
                }
            }
        }
    }

    /// CSI dispatch (subconjunto práctico).
    pub fn csi(&mut self, ps: &[Vec<u16>], action: char) {
        let p = |i: usize, d: u16| -> u16 {
            ps.get(i)
                .and_then(|v| v.first().copied())
                .filter(|&v| v != 0)
                .unwrap_or(d)
        };
        let p0 = |i: usize| -> u16 { ps.get(i).and_then(|v| v.first().copied()).unwrap_or(0) };
        let n = p(0, 1) as usize;
        let last_col = self.cols.saturating_sub(1);
        match action {
            'A' => {
                let min = if self.rows.is_some() && self.cy >= self.scroll_top {
                    self.scroll_top
                } else {
                    0
                };
                self.cy = self.cy.saturating_sub(n).max(min);
            }
            'B' => {
                let cy = (self.cy + n).min(self.max_row());
                if self.rows.is_none() {
                    self.line_mut(cy);
                }
                self.cy = cy;
            }
            'C' => self.cx = (self.cx + n).min(last_col),
            'D' => self.cx = self.cx.saturating_sub(n),
            'E' => {
                self.cx = 0;
                self.csi(&[vec![n as u16]], 'B');
            }
            'F' => {
                self.cx = 0;
                self.cy = self.cy.saturating_sub(n);
            }
            'G' | '`' => self.cx = (n - 1).min(last_col),
            'd' => {
                let row = (n - 1).min(self.max_row());
                if self.rows.is_none() {
                    self.line_mut(row);
                }
                self.cy = row;
            }
            'H' | 'f' => {
                let row = (p(0, 1) as usize - 1).min(self.max_row());
                let col = (p(1, 1) as usize - 1).min(last_col);
                if self.rows.is_none() {
                    self.line_mut(row);
                }
                self.cy = row;
                self.cx = col;
            }
            'J' => match p0(0) {
                0 => {
                    let (cx, cy) = (self.cx, self.cy);
                    self.erase(cy, cx, None);
                    if self.rows.is_some() {
                        for y in cy + 1..self.lines.len() {
                            self.lines[y].clear();
                        }
                    } else {
                        self.lines.truncate(cy + 1);
                    }
                }
                1 => {
                    let (cx, cy) = (self.cx, self.cy);
                    for line in self.lines.iter_mut().take(cy) {
                        line.clear();
                    }
                    self.erase(cy, 0, Some(cx + 1));
                }
                _ => {
                    if let Some(r) = self.rows {
                        self.lines = vec![Line::new(); r];
                    } else {
                        self.lines = vec![Line::new()];
                        self.cx = 0;
                        self.cy = 0;
                    }
                }
            },
            'K' => {
                let (cx, cy) = (self.cx, self.cy);
                match p0(0) {
                    0 => self.erase(cy, cx, None),
                    1 => self.erase(cy, 0, Some(cx + 1)),
                    _ => self.line_mut(cy).clear(),
                }
            }
            // borrar n caracteres en el cursor (ZLE lo usa al editar)
            'P' => {
                let (cx, cy) = (self.cx, self.cy);
                let line = self.line_mut(cy);
                if cx < line.len() {
                    let end = (cx + n).min(line.len());
                    line.drain(cx..end);
                }
            }
            // insertar n blancos en el cursor
            '@' => {
                let (cx, cy, cols) = (self.cx, self.cy, self.cols);
                let line = self.line_mut(cy);
                if cx <= line.len() {
                    for _ in 0..n {
                        line.insert(cx, Cell::default());
                    }
                    if cols > 0 && line.len() > cols {
                        line.truncate(cols);
                    }
                }
            }
            // borrar n caracteres sin desplazar
            'X' => {
                let (cx, cy) = (self.cx, self.cy);
                self.erase(cy, cx, Some(cx + n));
            }
            // insertar / borrar líneas (en grid, dentro de la región)
            'L' => {
                if self.rows.is_some() {
                    if self.cy >= self.scroll_top && self.cy <= self.scroll_bot {
                        let saved = self.scroll_top;
                        self.scroll_top = self.cy;
                        self.scroll_down(n);
                        self.scroll_top = saved;
                    }
                } else {
                    let cy = self.cy.min(self.lines.len());
                    for _ in 0..n {
                        self.lines.insert(cy, Line::new());
                    }
                }
                self.cx = 0;
            }
            'M' => {
                if self.rows.is_some() {
                    if self.cy >= self.scroll_top && self.cy <= self.scroll_bot {
                        let saved = self.scroll_top;
                        self.scroll_top = self.cy;
                        self.scroll_up(n);
                        self.scroll_top = saved;
                    }
                } else if self.cy < self.lines.len() {
                    let end = (self.cy + n).min(self.lines.len());
                    self.lines.drain(self.cy..end);
                    if self.lines.is_empty() {
                        self.lines.push(Line::new());
                    }
                    self.cy = self.cy.min(self.lines.len() - 1);
                }
                self.cx = 0;
            }
            'S' if self.rows.is_some() => self.scroll_up(n),
            'T' if self.rows.is_some() => self.scroll_down(n),
            // región de scroll (DECSTBM)
            'r' => {
                if let Some(rows) = self.rows {
                    let top = (p(0, 1) as usize).saturating_sub(1);
                    let bot = (p(1, rows as u16) as usize).saturating_sub(1).min(rows - 1);
                    if top < bot {
                        self.scroll_top = top;
                        self.scroll_bot = bot;
                    }
                    self.cx = 0;
                    self.cy = 0;
                }
            }
            's' => self.saved = Some((self.cx, self.cy, self.cur_style)),
            'u' => self.esc(b'8'),
            'm' => self.sgr(ps),
            _ => {}
        }
    }

    /// SGR: colores, negrita, itálica, subrayado, inverso, tenue.
    fn sgr(&mut self, ps: &[Vec<u16>]) {
        if ps.is_empty() {
            self.cur_style = Style::default();
            return;
        }
        let col = |i: usize| -> Option<u16> { ps.get(i).and_then(|v| v.first().copied()) };
        let rgb_at = |v: &[u16]| -> Option<Color32> {
            // 38:2:r:g:b o 38:2:<colorspace>:r:g:b
            let v = if v.len() >= 4 { &v[v.len() - 3..] } else { v };
            let r = *v.first()? as u8;
            let g = *v.get(1)? as u8;
            let b = *v.get(2)? as u8;
            Some(Color32::from_rgb(r, g, b))
        };
        let mut i = 0;
        while i < ps.len() {
            let v = col(i).unwrap_or(0);
            match v {
                0 => self.cur_style = Style::default(),
                1 => self.cur_style.bold = true,
                2 => self.cur_style.dim = true,
                3 => self.cur_style.italic = true,
                4 => self.cur_style.underline = true,
                7 => self.cur_style.inverse = true,
                22 => {
                    self.cur_style.bold = false;
                    self.cur_style.dim = false;
                }
                23 => self.cur_style.italic = false,
                24 => self.cur_style.underline = false,
                27 => self.cur_style.inverse = false,
                30..=37 => self.cur_style.fg = Some(color256(v - 30)),
                38 | 48 => {
                    let color = if ps[i].len() > 1 {
                        // subparams: 38:5:N o 38:2:r:g:b
                        match ps[i][1] {
                            5 => ps[i].get(2).copied().map(color256),
                            2 => rgb_at(&ps[i][2..]),
                            _ => None,
                        }
                    } else {
                        // params sueltos: 38;5;N o 38;2;r;g;b
                        match col(i + 1) {
                            Some(5) => {
                                let c = col(i + 2).map(color256);
                                i += 2;
                                c
                            }
                            Some(2) => {
                                let c = match (col(i + 2), col(i + 3), col(i + 4)) {
                                    (Some(r), Some(g), Some(b)) => {
                                        Some(Color32::from_rgb(r as u8, g as u8, b as u8))
                                    }
                                    _ => None,
                                };
                                i += 4;
                                c
                            }
                            _ => None,
                        }
                    };
                    if v == 38 {
                        self.cur_style.fg = color;
                    } else {
                        self.cur_style.bg = color;
                    }
                }
                39 => self.cur_style.fg = None,
                40..=47 => self.cur_style.bg = Some(color256(v - 40)),
                49 => self.cur_style.bg = None,
                90..=97 => self.cur_style.fg = Some(color256(v - 90 + 8)),
                100..=107 => self.cur_style.bg = Some(color256(v - 100 + 8)),
                _ => {}
            }
            i += 1;
        }
    }

    /// Fija el estilo con el que se imprime a continuación.
    pub fn set_style(&mut self, st: Style) {
        self.cur_style = st;
    }

    /// Texto plano de toda la pantalla (para copiar / para el agente).
    pub fn plain_text(&self) -> String {
        (0..self.lines.len())
            .map(|y| self.text_from(y, 0).trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string()
    }

    /// Texto de la línea `y` desde la columna `x` (sin celdas cola).
    pub fn text_from(&self, y: usize, x: usize) -> String {
        self.lines
            .get(y)
            .map(|l| {
                l.iter()
                    .skip(x)
                    .filter(|c| c.ch != WIDE_TAIL)
                    .map(|c| c.ch)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Alimenta una pantalla suelta con bytes crudos (salida de comandos del
/// agente, que no pasan por el PTY).
pub struct ScreenFeeder<'a>(pub &'a mut Screen);

impl Perform for ScreenFeeder<'_> {
    fn print(&mut self, c: char) {
        self.0.print(c);
    }
    fn execute(&mut self, byte: u8) {
        self.0.execute(byte);
    }
    fn csi_dispatch(&mut self, params: &Params, inter: &[u8], _ignore: bool, action: char) {
        if inter.is_empty() {
            let ps: Vec<Vec<u16>> = params.iter().map(|p| p.to_vec()).collect();
            self.0.csi(&ps, action);
        }
    }
    fn esc_dispatch(&mut self, inter: &[u8], _ignore: bool, byte: u8) {
        if inter.is_empty() {
            self.0.esc(byte);
        }
    }
}

/// Paleta xterm 256 colores.
pub fn color256(i: u16) -> Color32 {
    let base16 = crate::theme::current().ansi;
    match i {
        0..=15 => {
            let (r, g, b) = base16[i as usize];
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let idx = (i - 16) as usize;
            const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let r = LEVELS[idx / 36];
            let g = LEVELS[(idx % 36) / 6];
            let b = LEVELS[idx % 6];
            Color32::from_rgb(r, g, b)
        }
        232..=255 => {
            let v = 8 + 10 * (i - 232) as u8;
            Color32::from_gray(v)
        }
        _ => Color32::WHITE,
    }
}

/// Un run: texto contiguo con el mismo estilo visual (para render).
pub struct Run {
    pub start: usize,
    pub text: String,
    pub fg: Color32,
    pub bg: Option<Color32>,
    pub underline: bool,
}

/// Agrupa una línea en runs de estilo uniforme, resolviendo `inverse` y
/// `dim`. Las celdas cola de caracteres anchos no aportan texto.
pub fn runs(line: &[Cell]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut cur: Option<Run> = None;
    for (i, cell) in line.iter().enumerate() {
        if cell.ch == WIDE_TAIL {
            continue;
        }
        let st = cell.style;
        let mut fg = if st.inverse {
            st.bg.unwrap_or_else(default_bg)
        } else {
            st.fg.unwrap_or_else(default_fg)
        };
        if st.dim {
            fg = fg.gamma_multiply(0.6);
        }
        let bg = if st.inverse {
            Some(st.fg.unwrap_or_else(default_fg))
        } else {
            st.bg
        };
        // un carácter ancho rompe el run: el siguiente empieza en su columna
        let wide = line.get(i + 1).is_some_and(|c| c.ch == WIDE_TAIL);
        let same = matches!(cur.as_ref(), Some(r) if r.fg == fg && r.bg == bg && r.underline == st.underline);
        if same && !wide {
            if let Some(r) = cur.as_mut() {
                r.text.push(cell.ch);
            }
            continue;
        }
        if let Some(done) = cur.take() {
            out.push(done);
        }
        let run = Run {
            start: i,
            text: cell.ch.to_string(),
            fg,
            bg,
            underline: st.underline,
        };
        if wide {
            out.push(run);
        } else {
            cur = Some(run);
        }
    }
    if let Some(done) = cur.take() {
        out.push(done);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(s: &mut Screen, bytes: &[u8]) {
        let mut p = vte::Parser::new();
        let mut f = ScreenFeeder(s);
        for &b in bytes {
            p.advance(&mut f, b);
        }
    }

    fn text(s: &Screen) -> Vec<String> {
        (0..s.lines.len())
            .map(|y| s.text_from(y, 0).trim_end().to_string())
            .collect()
    }

    #[test]
    fn delete_chars_zle() {
        let mut s = Screen::new(80);
        feed(&mut s, b"> hola mundo\x1b[6D\x1b[2P");
        assert_eq!(text(&s)[0], "> holaundo");
    }

    #[test]
    fn insert_chars() {
        let mut s = Screen::new(80);
        feed(&mut s, b"abc\x1b[2D\x1b[2@XY");
        assert_eq!(text(&s)[0], "aXYbc");
    }

    #[test]
    fn caracteres_anchos_ocupan_dos_celdas() {
        let mut s = Screen::new(80);
        feed(&mut s, "日本x".as_bytes());
        assert_eq!(s.cx, 5);
        assert_eq!(text(&s)[0], "日本x");
    }

    #[test]
    fn grid_hace_scroll_y_respeta_region() {
        let mut s = Screen::grid(10, 3);
        feed(&mut s, b"a\r\nb\r\nc\r\nd");
        assert_eq!(text(&s), vec!["b", "c", "d"]);
        // región 2..3: el scroll no toca la fila 1
        feed(&mut s, b"\x1b[2;3r\x1b[3;1H\r\ne");
        assert_eq!(text(&s), vec!["b", "d", "e"]);
    }

    #[test]
    fn tope_de_lineas() {
        let mut s = Screen::new(10);
        for _ in 0..(MAX_LINES + TRIM_SLACK + 50) {
            feed(&mut s, b"x\r\n");
        }
        assert!(s.lines.len() <= MAX_LINES + TRIM_SLACK);
        assert!(s.lines.len() >= MAX_LINES);
        assert!(s.dropped >= 50);
    }

    #[test]
    fn cursor_derecha_no_sale_de_la_pantalla() {
        let mut s = Screen::new(10);
        feed(&mut s, b"\x1b[500C");
        assert_eq!(s.cx, 9);
    }
}

#[cfg(test)]
mod reflow_tests {
    use super::*;

    fn text(s: &Screen) -> Vec<String> {
        s.lines
            .iter()
            .map(|l| l.iter().map(|c| c.ch).collect::<String>())
            .collect()
    }

    #[test]
    fn reflow_une_y_parte_lineas_con_wrap() {
        let mut s = Screen::new(5);
        for c in "abcdefghijkl".chars() {
            s.print(c);
        }
        s.execute(0x0d);
        s.execute(0x0a);
        for c in "xy".chars() {
            s.print(c);
        }
        assert_eq!(text(&s), ["abcde", "fghij", "kl", "xy"]);
        s.reflow(8);
        assert_eq!(text(&s), ["abcdefgh", "ijkl", "xy"]);
        s.reflow(4);
        assert_eq!(text(&s), ["abcd", "efgh", "ijkl", "xy"]);
        s.reflow(20);
        assert_eq!(text(&s), ["abcdefghijkl", "xy"]);
    }
}
