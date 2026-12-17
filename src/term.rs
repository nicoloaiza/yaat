//! Emulador VT: grid de celdas + parser de secuencias ANSI (vte).
//!
//! MVP deliberado: modelo de "scrollback infinito" con cursor absoluto.
//! Cubre el 95% de lo que emite un shell interactivo (prompt, colores,
//! ls, git, builds). Apps full-screen (vim) quedarán para la fase de
//! "modo raw" (paso futuro del roadmap).

use eframe::egui::Color32;

pub const DEFAULT_FG: Color32 = Color32::from_rgb(200, 202, 208);
pub const DEFAULT_BG: Color32 = Color32::from_rgb(13, 15, 20);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Style {
    pub fg: Option<Color32>,
    pub bg: Option<Color32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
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

/// Pantalla de celdas. Cada bloque tiene varias (prompt / salida).
#[derive(Debug)]
pub struct Screen {
    pub cols: usize,
    pub lines: Vec<Line>,
    pub cx: usize,
    pub cy: usize,
    cur_style: Style,
}

impl Screen {
    pub fn new(cols: usize) -> Self {
        Self {
            cols,
            lines: vec![Line::new()],
            cx: 0,
            cy: 0,
            cur_style: Style::default(),
        }
    }

    /// ¿La pantalla no tiene contenido visible?
    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    fn line_mut(&mut self, y: usize) -> &mut Line {
        while self.lines.len() <= y {
            self.lines.push(Line::new());
        }
        &mut self.lines[y]
    }

    fn newline(&mut self) {
        if self.cy + 1 >= self.lines.len() {
            self.lines.push(Line::new());
        }
        self.cy += 1;
    }

    pub fn print(&mut self, c: char) {
        if self.cols > 0 && self.cx >= self.cols {
            // auto-wrap
            self.cx = 0;
            self.newline();
        }
        let cx = self.cx;
        let cy = self.cy;
        let st = self.cur_style;
        let line = self.line_mut(cy);
        while line.len() <= cx {
            line.push(Cell::default());
        }
        line[cx] = Cell {
            ch: c,
            style: st,
        };
        self.cx += 1;
    }

    pub fn execute(&mut self, b: u8) {
        match b {
            0x0a | 0x0b | 0x0c => self.newline(),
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

    /// CSI dispatch (un subconjunto práctico).
    pub fn csi(&mut self, ps: &[Vec<u16>], action: char) {
        let p = |i: usize, d: u16| -> u16 {
            ps.get(i)
                .and_then(|v| v.first().copied())
                .unwrap_or(d)
        };
        match action {
            'A' => {
                let n = (p(0, 1) as usize).max(1);
                self.cy = self.cy.saturating_sub(n);
            }
            'B' => {
                let n = (p(0, 1) as usize).max(1);
                let cy = self.cy + n;
                self.line_mut(cy);
                self.cy = cy;
            }
            'C' => {
                let n = (p(0, 1) as usize).max(1);
                self.cx += n;
            }
            'D' => {
                let n = (p(0, 1) as usize).max(1);
                self.cx = self.cx.saturating_sub(n);
            }
            'G' => {
                let col = (p(0, 1) as usize).max(1).saturating_sub(1);
                self.cx = col;
            }
            'H' | 'f' => {
                let row = (p(0, 1) as usize).max(1).saturating_sub(1);
                let col = (p(1, 1) as usize).max(1).saturating_sub(1);
                self.line_mut(row);
                self.cy = row;
                self.cx = col;
            }
            'J' => match p(0, 0) {
                0 => {
                    let (cx, cy) = (self.cx, self.cy);
                    let line = self.line_mut(cy);
                    line.truncate(cx);
                    self.lines.truncate(cy + 1);
                }
                1 => {
                    let (cx, cy) = (self.cx, self.cy);
                    let line = self.line_mut(cy);
                    let n = (cx + 1).min(line.len());
                    for c in line.iter_mut().take(n) {
                        *c = Cell::default();
                    }
                }
                _ => {
                    self.lines = vec![Line::new()];
                    self.cx = 0;
                    self.cy = 0;
                }
            },
            'K' => match p(0, 0) {
                0 => {
                    let (cx, cy) = (self.cx, self.cy);
                    let line = self.line_mut(cy);
                    line.truncate(cx);
                }
                1 => {
                    let (cx, cy) = (self.cx, self.cy);
                    let line = self.line_mut(cy);
                    let n = (cx + 1).min(line.len());
                    for c in line.iter_mut().take(n) {
                        *c = Cell::default();
                    }
                }
                _ => {
                    let cy = self.cy;
                    let line = self.line_mut(cy);
                    line.clear();
                }
            },
            'm' => self.sgr(ps),
            _ => {}
        }
    }

    /// SGR: colores, negrita, itálica, subrayado, inverso.
    fn sgr(&mut self, ps: &[Vec<u16>]) {
        let col = |i: usize| -> Option<u16> { ps.get(i).and_then(|v| v.first().copied()) };
        let rgb_at = |v: &[u16]| -> Option<Color32> {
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
                3 => self.cur_style.italic = true,
                4 => self.cur_style.underline = true,
                7 => self.cur_style.inverse = true,
                22 => self.cur_style.bold = false,
                23 => self.cur_style.italic = false,
                24 => self.cur_style.underline = false,
                27 => self.cur_style.inverse = false,
                30..=37 => self.cur_style.fg = Some(color256(v - 30)),
                38 => {
                    if ps[i].len() > 1 {
                        // subparams: 38:5:N o 38:2:r:g:b
                        match ps[i][1] {
                            5 => self.cur_style.fg = ps[i].get(2).copied().map(color256),
                            2 => self.cur_style.fg = rgb_at(&ps[i][2..]),
                            _ => {}
                        }
                    } else {
                        // params sueltos: 38;5;N o 38;2;r;g;b
                        match col(i + 1) {
                            Some(5) => {
                                self.cur_style.fg = col(i + 2).map(color256);
                                i += 2;
                            }
                            Some(2) => {
                                let r = col(i + 2);
                                let g = col(i + 3);
                                let b = col(i + 4);
                                if let (Some(r), Some(g), Some(b)) = (r, g, b) {
                                    self.cur_style.fg =
                                        Some(Color32::from_rgb(r as u8, g as u8, b as u8));
                                }
                                i += 4;
                            }
                            _ => {}
                        }
                    }
                }
                39 => self.cur_style.fg = None,
                40..=47 => self.cur_style.bg = Some(color256(v - 40)),
                48 => {
                    if ps[i].len() > 1 {
                        match ps[i][1] {
                            5 => self.cur_style.bg = ps[i].get(2).copied().map(color256),
                            2 => self.cur_style.bg = rgb_at(&ps[i][2..]),
                            _ => {}
                        }
                    } else {
                        match col(i + 1) {
                            Some(5) => {
                                self.cur_style.bg = col(i + 2).map(color256);
                                i += 2;
                            }
                            Some(2) => {
                                let r = col(i + 2);
                                let g = col(i + 3);
                                let b = col(i + 4);
                                if let (Some(r), Some(g), Some(b)) = (r, g, b) {
                                    self.cur_style.bg =
                                        Some(Color32::from_rgb(r as u8, g as u8, b as u8));
                                }
                                i += 4;
                            }
                            _ => {}
                        }
                    }
                }
                49 => self.cur_style.bg = None,
                90..=97 => self.cur_style.fg = Some(color256(v - 90 + 8)),
                100..=107 => self.cur_style.bg = Some(color256(v - 100 + 8)),
                _ => {}
            }
            i += 1;
        }
    }
}

/// Paleta xterm 256 colores.
pub fn color256(i: u16) -> Color32 {
    const BASE16: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (190, 183, 99),
        (36, 94, 219),
        (188, 63, 188),
        (41, 184, 181),
        (204, 204, 204),
        (117, 117, 117),
        (241, 76, 76),
        (35, 209, 139),
        (245, 224, 80),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 181),
        (229, 229, 229),
    ];
    match i {
        0..=15 => {
            let (r, g, b) = BASE16[i as usize];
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
}

/// Agrupa una línea en runs de estilo uniforme, resolviendo `inverse`.
pub fn runs(line: &[Cell]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut cur: Option<Run> = None;
    for (i, cell) in line.iter().enumerate() {
        let st = cell.style;
        let fg = if st.inverse {
            st.bg.unwrap_or(DEFAULT_BG)
        } else {
            st.fg.unwrap_or(DEFAULT_FG)
        };
        let bg = if st.inverse {
            Some(st.fg.unwrap_or(DEFAULT_FG))
        } else {
            st.bg
        };
        let same = matches!(cur.as_ref(), Some(r) if r.fg == fg && r.bg == bg);
        if same {
            if let Some(r) = cur.as_mut() {
                r.text.push(cell.ch);
            }
            continue;
        }
        if let Some(done) = cur.take() {
            out.push(done);
        }
        cur = Some(Run {
            start: i,
            text: cell.ch.to_string(),
            fg,
            bg,
        });
    }
    if let Some(done) = cur.take() {
        out.push(done);
    }
    // run final de puros espacios sin fondo: lo pintamos igual (evita saltos),
    // pero si la línea es solo espacios sin bg, nada visible.
    out
}
