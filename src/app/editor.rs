//! Editor de input propio.
//!
//! Mientras el shell está en el prompt (y marcó dónde empieza el input con
//! OSC 133 B), lo que escribes vive en un editor de Yaat, no en ZLE: clic
//! para ubicar el cursor, selección con el mouse, ⌥/⌘ con flechas,
//! deshacer, varias líneas con ⇧⏎. Al presionar ⏎ el texto se manda al
//! shell de una vez.
//!
//! - ↑/↓ en la primera/última línea recorren el historial (tu
//!   `~/.zsh_history` + lo que ejecutes aquí), filtrado por lo que ya
//!   escribiste.
//! - Tab usa el completado de zsh: se le pasa el texto a ZLE, zsh completa,
//!   y lo que quede en su línea vuelve al editor.
//! - Con un comando corriendo, o en vim/htop, las teclas van crudas al PTY
//!   como siempre: el editor solo existe en el prompt.

mod keys;
mod render;
mod text;

use eframe::egui::{self, Event, Key, Modifiers};
use std::time::{Duration, Instant};

use super::{Session, YaatApp};

use text::*;

/// Tope de comandos únicos en memoria.
const HISTORY_MAX: usize = crate::history::MAX_ENTRIES;
/// Silencio del PTY tras el que damos por terminado el completado de Tab.
const TAB_SETTLE: Duration = Duration::from_millis(90);
/// Tiempo máximo esperando la respuesta de zsh a un Tab.
const TAB_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Id fijo del TextEdit (solo se dibuja el de la pestaña activa).
pub(super) fn editor_id() -> egui::Id {
    egui::Id::new("yaat_input_editor")
}

/// Id del campo de búsqueda del historial (⌃R).
pub(super) fn search_id() -> egui::Id {
    egui::Id::new("yaat_history_search")
}

/// Filas visibles del menú de completado y de la búsqueda.
const MENU_ROWS: usize = 8;
const SEARCH_ROWS: usize = 10;

/// Menú de completado abierto (Tab con varias opciones).
pub(super) struct Menu {
    comp_start: usize,
    cands: Vec<crate::complete::Cand>,
    sel: usize,
}

/// Búsqueda en el historial (⌃R).
#[derive(Default)]
pub(super) struct Search {
    pub query: String,
    sel: usize,
    /// Solo lo que corrió en la carpeta actual.
    here: bool,
}

/// Estado del editor de una sesión.
#[derive(Default)]
pub(super) struct InputEditor {
    pub text: String,
    /// Posición en el historial mientras navegas con ↑/↓.
    hist_idx: Option<usize>,
    /// Lo que tenías escrito antes de empezar a navegar (y filtro de prefijo).
    draft: String,
    /// Tab en curso: esperando a que zsh complete.
    tab: Option<TabSync>,
    /// Lo que ZLE tiene en su línea tras el último completado (para que un
    /// segundo Tab siga el menú de zsh en vez de empezar de nuevo).
    zle_text: Option<String>,
    /// Menú de completado propio.
    menu: Option<Menu>,
    /// Búsqueda en el historial.
    pub search: Option<Search>,
}

impl InputEditor {
    /// El usuario cambió el texto a mano: termina la navegación del
    /// historial y el texto ya no coincide con la línea de ZLE.
    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub fn edited(&mut self) {
        self.hist_idx = None;
        self.draft.clear();
        self.zle_text = None;
    }
}

struct TabSync {
    sent: Instant,
    last_rx: Option<Instant>,
}

/// Teclas que maneja el editor (se le quitan a egui en `raw_input_hook`).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum EditorKey {
    Submit,
    NewLine,
    Complete,
    HistPrev,
    HistNext,
    Escape,
    /// ⌃C: borra lo escrito.
    Clear,
    /// ⌃D con el editor vacío: fin de entrada para el shell.
    Eof,
    /// ⌃L: limpiar la pestaña.
    ClearScreen,
    /// Atajos de emacs en macOS (⌃A ⌃E ⌃U ⌃K ⌃W).
    Emacs(char),
    /// Cerrar automáticamente: insertar el par (abre, cierra).
    Pair(char, char),
    /// Escribir el cierre que ya está a la derecha: solo avanzar.
    SkipOver,
    /// ⌫ entre un par vacío: borrar los dos.
    DeletePair,
    /// → (o ⌃E) al final: aceptar la sugerencia en gris.
    AcceptGhost,
    MenuNext,
    MenuPrev,
    MenuAccept,
    MenuClose,
    /// ⌃R: abrir la búsqueda (o pasar al siguiente resultado).
    SearchOpen,
    SearchNext,
    SearchPrev,
    SearchAccept,
    SearchClose,
    /// Tab en la búsqueda: solo esta carpeta / todas.
    SearchToggleHere,
}

/// Lo que `classify` necesita saber del editor.
#[derive(Clone, Copy, Default)]
pub(super) struct KeyCtx {
    pub first_line: bool,
    pub last_line: bool,
    pub at_end: bool,
    pub has_ghost: bool,
    pub menu_open: bool,
    pub search_open: bool,
}

/// ¿Está activo el editor en esta sesión?
pub(super) fn editor_active(s: &Session) -> bool {
    s.term.open_prompt()
        && s.ai.is_none()
        && !s
            .agent
            .as_ref()
            .is_some_and(|a| !a.done || a.pending_approve.is_some())
        && s.term
            .blocks
            .last()
            .is_some_and(|b| b.input_start.is_some())
}

/// Clasifica un evento según el estado del editor.
pub(super) fn classify(ev: &Event, c: KeyCtx) -> Option<EditorKey> {
    let Event::Key {
        key,
        pressed: true,
        modifiers,
        ..
    } = ev
    else {
        return None;
    };
    let m: &Modifiers = modifiers;
    // ⌃ sin ⌘ (en macOS; en Linux egui trata Ctrl como ⌘ y no llega aquí)
    let ctrl_only = m.ctrl && !m.command;
    let plain = !m.command && !m.alt && !m.ctrl;
    // ⌃R funciona también en Linux (Ctrl ahí cuenta como ⌘ para egui)
    let ctrl_r = *key == Key::R && m.ctrl && !m.alt;

    if c.search_open {
        return match key {
            Key::ArrowUp if plain => Some(EditorKey::SearchPrev),
            Key::ArrowDown if plain => Some(EditorKey::SearchNext),
            Key::Enter => Some(EditorKey::SearchAccept),
            Key::Escape => Some(EditorKey::SearchClose),
            Key::Tab => Some(EditorKey::SearchToggleHere),
            Key::C if ctrl_only => Some(EditorKey::SearchClose),
            _ if ctrl_r => Some(EditorKey::SearchNext),
            _ => None,
        };
    }
    if c.menu_open {
        match key {
            Key::ArrowUp if plain && !m.shift => return Some(EditorKey::MenuPrev),
            Key::ArrowDown if plain && !m.shift => return Some(EditorKey::MenuNext),
            Key::Tab if m.shift => return Some(EditorKey::MenuPrev),
            Key::Tab => return Some(EditorKey::MenuNext),
            Key::Enter if !m.shift => return Some(EditorKey::MenuAccept),
            Key::ArrowRight if plain && !m.shift => return Some(EditorKey::MenuAccept),
            Key::Escape => return Some(EditorKey::MenuClose),
            _ => {} // escribir sigue filtrando el menú
        }
    }
    if ctrl_r {
        return Some(EditorKey::SearchOpen);
    }
    match key {
        Key::ArrowRight if plain && !m.shift && c.at_end && c.has_ghost => {
            Some(EditorKey::AcceptGhost)
        }
        Key::E if ctrl_only && c.at_end && c.has_ghost => Some(EditorKey::AcceptGhost),
        Key::Enter if m.shift => Some(EditorKey::NewLine),
        Key::Enter if !m.command && !m.alt => Some(EditorKey::Submit),
        Key::Tab if !m.shift && !m.command => Some(EditorKey::Complete),
        Key::ArrowUp if !m.command && !m.shift && !m.alt && c.first_line => {
            Some(EditorKey::HistPrev)
        }
        Key::ArrowDown if !m.command && !m.shift && !m.alt && c.last_line => {
            Some(EditorKey::HistNext)
        }
        Key::Escape => Some(EditorKey::Escape),
        Key::C if ctrl_only => Some(EditorKey::Clear),
        Key::D if ctrl_only => Some(EditorKey::Eof),
        Key::L if ctrl_only => Some(EditorKey::ClearScreen),
        Key::A if ctrl_only => Some(EditorKey::Emacs('a')),
        Key::E if ctrl_only => Some(EditorKey::Emacs('e')),
        Key::U if ctrl_only => Some(EditorKey::Emacs('u')),
        Key::K if ctrl_only => Some(EditorKey::Emacs('k')),
        Key::W if ctrl_only => Some(EditorKey::Emacs('w')),
        _ => None,
    }
}

/// Pares que se cierran solos.
const PAIRS: &[(char, char)] = &[
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('"', '"'),
    ('\'', '\''),
    ('`', '`'),
];

/// ¿Este evento lo maneja el cierre automático? (texto + cursor actuales)
pub(super) fn autoclose_key(ev: &Event, text: &str, cursor: usize) -> Option<EditorKey> {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    let prev = cursor.checked_sub(1).map(|i| chars[i]);
    let next = chars.get(cursor).copied();
    match ev {
        Event::Text(t) => {
            let mut it = t.chars();
            let (Some(c), None) = (it.next(), it.next()) else {
                return None;
            };
            // escribir el cierre que ya está justo a la derecha: avanzar
            if next == Some(c) && PAIRS.iter().any(|(_, close)| *close == c) {
                return Some(EditorKey::SkipOver);
            }
            let (open, close) = PAIRS.iter().find(|(o, _)| *o == c).copied()?;
            // solo si a la derecha hay espacio, fin o un cierre
            let free_right = next.map_or(true, |n| {
                n.is_whitespace() || PAIRS.iter().any(|(_, cl)| *cl == n)
            });
            // comillas: no dentro de una palabra (don't, it's)
            let quote = open == close;
            let free_left = !quote || prev.map_or(true, |p| !p.is_alphanumeric());
            (free_right && free_left).then_some(EditorKey::Pair(open, close))
        }
        Event::Key {
            key: Key::Backspace,
            pressed: true,
            modifiers,
            ..
        } if modifiers.is_none() => match (prev, next) {
            (Some(p), Some(n)) if PAIRS.iter().any(|&(o, cl)| o == p && cl == n) => {
                Some(EditorKey::DeletePair)
            }
            _ => None,
        },
        _ => None,
    }
}

/// ¿El cursor está en la primera / última línea, o al final del texto?
pub(super) fn cursor_lines(ctx: &egui::Context, text: &str) -> (bool, bool, bool) {
    let n = text.chars().count();
    let idx = cursor_of(ctx).unwrap_or(n).min(n);
    let before: String = text.chars().take(idx).collect();
    let after: String = text.chars().skip(idx).collect();
    (!before.contains('\n'), !after.contains('\n'), idx == n)
}

/// Bytes para que ZLE ejecute `text`: ^U (línea limpia) + texto + ⏎. Con
/// varias líneas y bracketed paste, va como pegado para que zsh lo tome
/// como un solo buffer.
/// `/plan algo` → ("plan", "algo"). Solo los comandos de yaat: una ruta
/// como `/usr/bin/env` no lo es.
pub(super) fn slash_command(text: &str) -> Option<(&'static str, String)> {
    let t = text.trim_start();
    let rest = t.strip_prefix('/')?;
    let (word, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let cmd = match word {
        "plan" => "plan",
        "agente" | "agent" => "agente",
        "claude" | "codex" => {
            if word == "claude" {
                "claude"
            } else {
                "codex"
            }
        }
        "chat" => "chat",
        "abrir" | "open" | "editar" => "abrir",
        "fondo" | "bg" => "fondo",
        _ => return None,
    };
    Some((cmd, arg.trim().to_string()))
}

pub(super) fn submit_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let mut out = vec![0x15];
    if text.contains('\n') && bracketed {
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
    } else {
        out.extend_from_slice(text.as_bytes());
    }
    out.push(b'\r');
    out
}

// ---------------------------------------------------------------- app

impl YaatApp {
    /// Cada frame: si hay un Tab en curso y zsh ya respondió (o se pasó el
    /// tiempo), lo que quedó en la línea de ZLE vuelve al editor.
    pub(super) fn editor_sync_tab(&mut self, idx: usize, got_bytes: bool) {
        let s = &mut self.sessions[idx];
        let Some(tab) = s.editor.tab.as_mut() else {
            return;
        };
        let now = Instant::now();
        if got_bytes {
            tab.last_rx = Some(now);
        }
        let settled = tab.last_rx.is_some_and(|t| now - t >= TAB_SETTLE);
        if !settled && now - tab.sent < TAB_TIMEOUT {
            self.ctx.request_repaint_after(TAB_SETTLE);
            return;
        }
        s.editor.tab = None;
        if let Some(line) = s.term.current_input() {
            s.editor.text = line.clone();
            s.editor.zle_text = Some(line);
            let n = s.editor.text.chars().count();
            if idx == self.active {
                set_cursor(&self.ctx, n);
            }
        }
    }

    /// Abre la búsqueda en el historial (⌃R o desde la paleta).
    pub(super) fn open_history_search(&mut self) {
        let s = &mut self.sessions[self.active];
        if !editor_active(s) {
            self.show_toast("la búsqueda en el historial se abre desde el prompt".into());
            return;
        }
        s.editor.menu = None;
        s.editor.search = Some(Search {
            query: s.editor.text.trim().to_string(),
            sel: 0,
            here: false,
        });
    }

    /// Resultados de la búsqueda ⌃R de la pestaña activa.
    pub(super) fn search_results(&self) -> Vec<&crate::history::HistEntry> {
        let s = &self.sessions[self.active];
        let Some(q) = s.editor.search.as_ref() else {
            return Vec::new();
        };
        let cwd = real_cwd(&s.term.cwd);
        crate::history::search(
            &self.rich_history,
            &q.query,
            q.here.then_some(cwd.as_str()),
            200,
        )
    }

    /// Tras escribir con el menú abierto: se vuelve a filtrar (o se cierra).
    pub(super) fn editor_refresh_menu(&mut self) {
        let ctx = self.ctx.clone();
        let s = &mut self.sessions[self.active];
        if s.editor.menu.is_none() || s.term.remote_host.is_some() {
            return;
        }
        let n = s.editor.text.chars().count();
        let cursor = cursor_of(&ctx).unwrap_or(n).min(n);
        let cwd = real_cwd(&s.term.cwd);
        let commands = crate::complete::commands();
        s.editor.menu = crate::complete::complete(&s.editor.text, cursor, &cwd, &commands)
            .filter(|c| c.cands.len() > 1)
            .map(|c| Menu {
                comp_start: c.start,
                cands: c.cands,
                sel: 0,
            });
    }

    /// Sugerencia en gris para el texto actual (solo con el cursor al final).
    pub(super) fn ghost_for<'a>(&'a self, ed: &InputEditor) -> Option<&'a str> {
        if ed.menu.is_some() || ed.search.is_some() {
            return None;
        }
        let (_, _, at_end) = cursor_lines(&self.ctx, &ed.text);
        if !at_end {
            return None;
        }
        if ed.text.is_empty() {
            if let Some(p) = &self.sessions[self.active].proactive {
                return Some(p.cmd.as_str());
            }
        }
        crate::history::suggest(&self.history, &ed.text).map(|g| &g[ed.text.len()..])
    }
}

#[cfg(test)]
mod tests;
