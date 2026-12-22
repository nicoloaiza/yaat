//! Utilidades puras del editor: cursor, atajos de emacs e historial.

use eframe::egui::{self, text::CCursor, text::CCursorRange};

use super::editor_id;

/// Cursor del editor (índice en caracteres) guardado por egui.
pub(super) fn cursor_of(ctx: &egui::Context) -> Option<usize> {
    egui::TextEdit::load_state(ctx, editor_id())
        .and_then(|st| st.cursor.char_range())
        .map(|r| r.primary.index)
}

/// Mueve el cursor del editor a `idx` (en caracteres).
pub(super) fn set_cursor(ctx: &egui::Context, idx: usize) {
    let mut st = egui::TextEdit::load_state(ctx, editor_id()).unwrap_or_default();
    st.cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(idx))));
    st.store(ctx, editor_id());
}

/// "~" del cwd de OSC 7 a ruta real.
pub(super) fn real_cwd(cwd: &str) -> String {
    if cwd == "~" || cwd.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return format!("{home}{}", &cwd[1..]);
        }
    }
    cwd.to_string()
}

/// Byte offset de un índice en caracteres.
pub(super) fn byte_at(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

/// Atajos de emacs sobre (texto, cursor) → (texto nuevo, cursor nuevo).
pub(super) fn emacs(text: &str, cursor: usize, op: char) -> (String, usize) {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    let line_start = chars[..cursor]
        .iter()
        .rposition(|&c| c == '\n')
        .map(|p| p + 1)
        .unwrap_or(0);
    let line_end = chars[cursor..]
        .iter()
        .position(|&c| c == '\n')
        .map(|p| cursor + p)
        .unwrap_or(chars.len());
    let join = |a: &[char], b: &[char]| -> String { a.iter().chain(b.iter()).collect() };
    match op {
        'a' => (text.to_string(), line_start),
        'e' => (text.to_string(), line_end),
        'u' => (join(&chars[..line_start], &chars[cursor..]), line_start),
        'k' => (join(&chars[..cursor], &chars[line_end..]), cursor),
        'w' => {
            // borrar la palabra anterior (y los espacios que la siguen)
            let mut i = cursor;
            while i > line_start && chars[i - 1].is_whitespace() {
                i -= 1;
            }
            while i > line_start && !chars[i - 1].is_whitespace() {
                i -= 1;
            }
            (join(&chars[..i], &chars[cursor..]), i)
        }
        _ => (text.to_string(), cursor),
    }
}

// ---------------------------------------------------------------- historial

/// Siguiente índice del historial hacia atrás (`dir` = -1) o adelante (+1)
/// que empiece con `prefix`.
pub(super) fn hist_step(
    history: &[String],
    from: Option<usize>,
    dir: i32,
    prefix: &str,
) -> Option<usize> {
    let ok = |i: usize| prefix.is_empty() || history[i].starts_with(prefix);
    match (from, dir) {
        (None, -1) => (0..history.len()).rev().find(|&i| ok(i)),
        (Some(i), -1) => (0..i).rev().find(|&j| ok(j)).or(Some(i)),
        (Some(i), _) => (i + 1..history.len()).find(|&j| ok(j)),
        (None, _) => None,
    }
}
