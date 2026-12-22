//! Buscar en la salida (⌘F): resalta las coincidencias en todos los bloques
//! del panel enfocado y salta entre ellas. La barra flota sobre los bloques
//! (no cambia el tamaño del terminal).

use eframe::egui::{self, Key, Modifiers};
use std::collections::HashMap;

use super::icons::{self, Icon};
use super::YaatApp;
use crate::blocks::Block;
use crate::term::{Screen, WIDE_TAIL};

/// Tope de coincidencias (para no recorrer salidas gigantes sin fin).
const MAX_MATCHES: usize = 5_000;

pub(super) fn find_id() -> egui::Id {
    egui::Id::new("yaat_find")
}

/// Una coincidencia: bloque, pantalla (0 prompt, 1 salida), línea y
/// columnas [start, end).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Match {
    pub block: u64,
    pub kind: u8,
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Default)]
pub(super) struct Find {
    pub query: String,
    pub current: usize,
    pub matches: Vec<Match>,
    /// (consulta, sesión, líneas totales) con que se calcularon.
    key: (String, usize, usize),
}

/// Coincidencias (sin mayúsculas) de `query` en una pantalla.
fn screen_matches(screen: &Screen, block: u64, kind: u8, q: &[char], out: &mut Vec<Match>) {
    for (y, line) in screen.lines.iter().enumerate() {
        let chars: Vec<char> = line
            .iter()
            .map(|c| {
                if c.ch == WIDE_TAIL {
                    '\0'
                } else {
                    c.ch.to_lowercase().next().unwrap_or(c.ch)
                }
            })
            .collect();
        if chars.len() < q.len() {
            continue;
        }
        let mut x = 0;
        while x + q.len() <= chars.len() {
            if chars[x..x + q.len()] == *q {
                out.push(Match {
                    block,
                    kind,
                    line: y,
                    start: x,
                    end: x + q.len(),
                });
                if out.len() >= MAX_MATCHES {
                    return;
                }
                x += q.len();
            } else {
                x += 1;
            }
        }
    }
}

/// Coincidencias en todos los bloques, de arriba a abajo.
pub(super) fn find_in_blocks(blocks: &[Block], query: &str) -> Vec<Match> {
    let q: Vec<char> = query.to_lowercase().chars().collect();
    let mut out = Vec::new();
    if q.is_empty() {
        return out;
    }
    for b in blocks {
        screen_matches(&b.prompt, b.id, 0, &q, &mut out);
        screen_matches(&b.output, b.id, 1, &q, &mut out);
        if out.len() >= MAX_MATCHES {
            break;
        }
    }
    out
}

impl YaatApp {
    pub(super) fn open_find(&mut self) {
        self.palette = None;
        if self.find.is_none() {
            self.find = Some(Find::default());
        }
        self.ctx.memory_mut(|m| m.request_focus(find_id()));
    }

    /// Recalcula si cambió la consulta o el contenido, y arma el mapa de
    /// resaltado del frame.
    pub(super) fn update_find(&mut self) {
        self.find_hl.borrow_mut().clear();
        let idx = self.active;
        let Some(f) = self.find.as_mut() else { return };
        let total: usize = self.sessions[idx]
            .term
            .blocks
            .iter()
            .map(|b| b.prompt.lines.len() + b.output.lines.len())
            .sum();
        let key = (f.query.clone(), idx, total);
        if f.key != key {
            let fresh = f.key.0 != f.query || f.key.1 != idx;
            f.matches = find_in_blocks(&self.sessions[idx].term.blocks, &f.query);
            if fresh {
                // la más reciente (abajo) primero
                f.current = f.matches.len().saturating_sub(1);
                if let Some(m) = f.matches.get(f.current).copied() {
                    self.focused_block = Some(m.block);
                    self.scroll_to_focused = true;
                }
            }
            f.current = f.current.min(f.matches.len().saturating_sub(1));
            f.key = key;
        }
        let mut hl = self.find_hl.borrow_mut();
        for (i, m) in f.matches.iter().enumerate() {
            hl.entry((m.block, m.kind, m.line))
                .or_default()
                .push((m.start, m.end, i == f.current));
        }
    }

    /// Siguiente (+1) o anterior (-1) coincidencia.
    fn find_step(&mut self, delta: i32) {
        let Some(f) = self.find.as_mut() else { return };
        let n = f.matches.len() as i32;
        if n == 0 {
            return;
        }
        f.current = (f.current as i32 + delta).rem_euclid(n) as usize;
        let m = f.matches[f.current];
        // si está plegado, se despliega para verla
        if let Some(b) = self.sessions[self.active]
            .term
            .blocks
            .iter_mut()
            .find(|b| b.id == m.block)
        {
            b.collapsed = false;
        }
        self.focused_block = Some(m.block);
        self.scroll_to_focused = true;
    }

    /// Teclas con la barra de búsqueda o la paleta abiertas.
    pub(super) fn overlay_key(&mut self, key: Key, m: Modifiers, ctx: &egui::Context) {
        if self.palette.is_some() {
            self.palette_key(key, ctx);
            return;
        }
        match key {
            Key::Enter if m.shift => self.find_step(-1),
            Key::Enter => self.find_step(1),
            Key::ArrowDown => self.find_step(1),
            Key::ArrowUp => self.find_step(-1),
            Key::Escape => {
                self.find = None;
                self.focused_block = None;
            }
            _ => {}
        }
    }

    /// La barra flotante (arriba a la derecha del panel).
    pub(super) fn render_find(&mut self, ctx: &egui::Context, anchor: egui::Rect) {
        let Some(f) = self.find.as_mut() else { return };
        let mut step = 0;
        let mut close = false;
        egui::Area::new(egui::Id::new("yaat_find_area"))
            .fixed_pos(egui::pos2(anchor.max.x - 430.0, anchor.min.y + 4.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(crate::theme::current().pill_bg)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let r = egui::TextEdit::singleline(&mut f.query)
                                .id(find_id())
                                .hint_text("buscar en la salida…")
                                .desired_width(220.0)
                                .show(ui)
                                .response;
                            r.request_focus();
                            let count = if f.query.is_empty() {
                                String::new()
                            } else if f.matches.is_empty() {
                                "sin resultados".into()
                            } else {
                                format!("{}/{}", f.current + 1, f.matches.len())
                            };
                            ui.label(egui::RichText::new(count).size(11.0).weak());
                            let fg = crate::term::default_fg();
                            if icons::icon_button(ui, Icon::ChevronUp, fg)
                                .on_hover_text("anterior (Mayús+Enter)")
                                .clicked()
                            {
                                step = -1;
                            }
                            if icons::icon_button(ui, Icon::ChevronDown, fg)
                                .on_hover_text("siguiente (Enter)")
                                .clicked()
                            {
                                step = 1;
                            }
                            if icons::icon_button(ui, Icon::Cross, fg)
                                .on_hover_text("cerrar (esc)")
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });
            });
        if step != 0 {
            self.find_step(step);
        }
        if close {
            self.find = None;
            self.focused_block = None;
        }
    }

    /// Rectángulos de resaltado de una línea (si hay búsqueda activa).
    pub(super) fn find_ranges(&self, line: usize) -> Vec<(usize, usize, bool)> {
        let Some((block, kind)) = self.render_target.get() else {
            return Vec::new();
        };
        self.find_hl
            .borrow()
            .get(&(block, kind, line))
            .cloned()
            .unwrap_or_default()
    }
}

/// Mapa de resaltado: (bloque, pantalla, línea) → [(inicio, fin, actual)].
pub(super) type Highlights = HashMap<(u64, u8, usize), Vec<(usize, usize, bool)>>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::Terminal;

    #[test]
    fn encuentra_sin_mayusculas_en_prompt_y_salida() {
        let mut t = Terminal::new(80, 24);
        let mut p = vte::Parser::new();
        t.feed(
            &mut p,
            b"\x1b]133;A\x07> \x1b]133;B\x07grep Error log\r\n\x1b]133;C\x07error: uno\r\nok\r\nERROR dos\r\n\x1b]133;D;1\x07",
        );
        let m = find_in_blocks(&t.blocks, "error");
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].kind, 0); // en el comando
        assert_eq!((m[1].kind, m[1].line, m[1].start), (1, 0, 0));
        assert_eq!((m[2].line, m[2].start, m[2].end), (2, 0, 5));
    }
}
