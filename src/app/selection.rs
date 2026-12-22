//! Selección de texto (celda a celda, palabra, línea, grupo) y copiado.

use eframe::egui::{self, Rect};

use super::YaatApp;
use crate::term::WIDE_TAIL;

/// Punto de selección: línea (índice global) + columna.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SelPt {
    pub line: u64,
    pub col: usize,
}

/// Selección activa: dónde empezó el drag y dónde está ahora.
#[derive(Clone, Copy, Debug)]
pub(super) struct SelRange {
    pub anchor: SelPt,
    pub active: SelPt,
}

/// Granularidad del drag (según simple/doble/triple clic).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SelGranularity {
    Chars,
    Words,
    Lines,
    /// Doble clic: todo el grupo lógico (comando o respuesta completos).
    Group,
}

/// Línea visible del frame: rect para hit-testing + texto plano para copiar.
/// `group` identifica la unidad lógica (comando o respuesta de un bloque).
pub(super) struct HitLine {
    pub idx: u64,
    pub rect: Rect,
    pub text: String,
    pub len: usize,
    pub group: u64,
    pub prompt: bool,
    /// Columna donde empieza el input (prompt con marca OSC 133 B).
    pub input_col: Option<usize>,
}

impl YaatApp {
    fn group_span(&self, line_idx: u64) -> Option<(SelPt, SelPt, SelGranularity)> {
        let lines = self.hit_lines.borrow();
        let h0 = lines.iter().find(|h| h.idx == line_idx)?;
        let group = h0.group;
        let is_prompt = h0.prompt;
        let first = lines
            .iter()
            .find(|h| h.group == group && h.input_col.is_some())
            .or_else(|| lines.iter().find(|h| h.group == group))?;
        let last = lines.iter().rev().find(|h| h.group == group)?;
        let start_col = if is_prompt {
            // saltar el prompt (marca B; si no, el "> " de yaat)
            first.input_col.unwrap_or_else(|| {
                let chars: Vec<char> = first.text.chars().collect();
                line_span_for_copy(&chars).0
            })
        } else {
            0
        };
        Some((
            SelPt {
                line: first.idx,
                col: start_col,
            },
            SelPt {
                line: last.idx,
                col: last.len,
            },
            SelGranularity::Group,
        ))
    }

    /// Selección de texto con drag: celda a celda, como un terminal real.
    /// Doble clic = todo el comando o toda la respuesta (multilínea);
    /// ⇧ doble clic = palabra; triple clic = línea completa.
    pub(super) fn handle_selection(&mut self, ctx: &egui::Context) {
        // un programa de pantalla completa con ratón recibe los clics él
        if self.sessions[self.active]
            .term
            .full
            .as_ref()
            .is_some_and(|f| f.mouse().is_some())
        {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let primary_down = ctx.input(|i| i.pointer.primary_down());
        let now = ctx.input(|i| i.time);

        // hit: línea bajo el cursor + columna según la celda
        let hit = self
            .hit_lines
            .borrow()
            .iter()
            .find(|h| h.rect.contains(pos))
            .map(|h| {
                let col =
                    (((pos.x - h.rect.min.x) / self.cell_w).floor().max(0.0) as usize).min(h.len);
                (SelPt { line: h.idx, col }, h.text.clone())
            });

        if primary_down {
            if !self.sel_drag_active {
                // inicio del press: devolver el foco de teclado al terminal
                // (los botones de egui lo retienen tras un click)
                ctx.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        if id != super::editor::editor_id() && id != super::editor::search_id() {
                            m.surrender_focus(id);
                        }
                    }
                });
                self.sel_drag_active = true;
                let Some((pt, text)) = hit else {
                    // clic en un hueco: al soltar, limpiar selección
                    self.sel_drag_anchor = None;
                    self.click_count = 0;
                    return;
                };
                // ¿multi-clic sobre el mismo sitio?
                let repeated = self
                    .last_click
                    .is_some_and(|(t, p)| (now - t) < 0.5 && p.distance(pos) < 6.0);
                self.click_count = if repeated {
                    self.click_count.saturating_add(1).min(4)
                } else {
                    1
                };
                self.last_click = Some((now, pos));

                let chars: Vec<char> = text.chars().collect();
                let (anchor, active, granularity) = if self.click_count >= 3 {
                    // triple clic: línea completa (sin el prompt "> ")
                    let (s, e) = line_span_for_copy(&chars);
                    (
                        SelPt {
                            line: pt.line,
                            col: s,
                        },
                        SelPt {
                            line: pt.line,
                            col: e,
                        },
                        SelGranularity::Lines,
                    )
                } else if self.click_count == 2 {
                    if ctx.input(|i| i.modifiers.shift) {
                        // ⇧ doble clic: la palabra bajo el cursor
                        let (s, e) = word_span(&chars, pt.col);
                        (
                            SelPt {
                                line: pt.line,
                                col: s,
                            },
                            SelPt {
                                line: pt.line,
                                col: e,
                            },
                            SelGranularity::Words,
                        )
                    } else {
                        // doble clic: TODO el grupo lógico — el comando
                        // completo o la respuesta completa (multilínea)
                        self.group_span(pt.line)
                            .unwrap_or((pt, pt, SelGranularity::Chars))
                    }
                } else {
                    (pt, pt, SelGranularity::Chars)
                };
                self.sel_granularity = granularity;
                self.sel_drag_anchor = Some(anchor);
                self.sel = Some(SelRange { anchor, active });
            } else if let (Some(anchor), Some((pt, text))) = (self.sel_drag_anchor, hit) {
                if self.sel_granularity == SelGranularity::Group {
                    // doble clic de grupo: la selección queda fija durante
                    // el drag (clic+drag si quieres selección fina)
                    return;
                }
                // drag en curso: extender según la granularidad del clic
                let chars: Vec<char> = text.chars().collect();
                let backwards =
                    pt.line < anchor.line || (pt.line == anchor.line && pt.col < anchor.col);
                let active = match self.sel_granularity {
                    SelGranularity::Chars => pt,
                    SelGranularity::Words => {
                        let (s, e) = word_span(&chars, pt.col);
                        SelPt {
                            line: pt.line,
                            col: if backwards { s } else { e },
                        }
                    }
                    SelGranularity::Lines => SelPt {
                        line: pt.line,
                        col: if backwards { 0 } else { chars.len() },
                    },
                    // inalcanzable: el Group retorna antes
                    SelGranularity::Group => pt,
                };
                self.sel = Some(SelRange { anchor, active });
            }
        } else if self.sel_drag_active {
            // soltó el mouse
            self.sel_drag_active = false;
            let anchor_gone = self.sel_drag_anchor.is_none();
            let single = self.sel.map(|s| s.anchor == s.active).unwrap_or(true);
            if anchor_gone || single {
                // clic simple (sobre texto o hueco): deseleccionar
                self.sel = None;
            } else if crate::config::get().copy_on_select {
                // copy-on-select (estilo iTerm): al soltar una selección
                // válida, ya está en el portapapeles; ⌘C queda como camino
                // explícito adicional. Se desactiva en Configuración → Edición.
                self.copy_selection(ctx);
            }
        }
    }

    /// Copia la selección actual al portapapeles (por caracteres).
    pub(super) fn copy_selection(&mut self, ctx: &egui::Context) {
        let Some(sel) = self.sel else { return };
        let (s, e) = sel_normalized(&sel);
        let lines = self.hit_lines.borrow();
        let mut out: Vec<String> = Vec::new();
        for h in lines.iter().filter(|h| h.idx >= s.line && h.idx <= e.line) {
            let chars: Vec<char> = h.text.chars().collect();
            let (cs, ce) = if s.line == e.line {
                (s.col, e.col)
            } else if h.idx == s.line {
                (s.col, chars.len())
            } else if h.idx == e.line {
                (0, e.col)
            } else {
                (0, chars.len())
            };
            let cs = cs.min(chars.len());
            let ce = ce.min(chars.len()).max(cs);
            out.push(
                chars[cs..ce]
                    .iter()
                    .filter(|&&c| c != WIDE_TAIL)
                    .collect::<String>()
                    .trim_end()
                    .to_string(),
            );
        }
        let text = out.join("\n").trim().to_string();
        if !text.is_empty() {
            ctx.output_mut(|o| o.copied_text = text);
        }
    }
}

/// Palabra (run de no-espacios) que contiene `col`. Para doble clic.
fn word_span(chars: &[char], col: usize) -> (usize, usize) {
    let n = chars.len();
    if n == 0 {
        return (0, 0);
    }
    let s = col.min(n - 1);
    let is_word = |c: char| !c.is_whitespace();
    if is_word(chars[s]) {
        let mut start = s;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = start;
        while end < n && is_word(chars[end]) {
            end += 1;
        }
        (start, end)
    } else {
        // cayeron sobre espacios: selecciona ese único carácter
        (s, (s + 1).min(n))
    }
}

/// Línea completa para copiar: si empieza con el prompt "> " se salta.
fn line_span_for_copy(chars: &[char]) -> (usize, usize) {
    let start = if chars.first() == Some(&'>') { 2 } else { 0 };
    (start, chars.len())
}

/// Ordena los extremos de una selección (inicio, fin).
pub(super) fn sel_normalized(sel: &SelRange) -> (SelPt, SelPt) {
    let a = sel.anchor;
    let b = sel.active;
    if a.line < b.line || (a.line == b.line && a.col <= b.col) {
        (a, b)
    } else {
        (b, a)
    }
}
