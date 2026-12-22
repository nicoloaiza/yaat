//! Marcadores de bloques (⌘B, ⌘⇧↑/↓) y compartir un bloque como Markdown.

use super::YaatApp;

impl YaatApp {
    /// Marca/desmarca `id`, o el bloque enfocado, o el último terminado.
    pub(super) fn toggle_bookmark(&mut self, id: Option<u64>) {
        let s = &mut self.sessions[self.active];
        let target = id.or(self.focused_block).or_else(|| {
            s.term
                .blocks
                .iter()
                .rev()
                .find(|b| b.exit.is_some())
                .map(|b| b.id)
        });
        let Some(target) = target else { return };
        if let Some(b) = s.term.blocks.iter_mut().find(|b| b.id == target) {
            b.bookmarked = !b.bookmarked;
            let msg = if b.bookmarked {
                format!(
                    "bloque marcado ({} / {} salta entre marcadores)",
                    crate::platform::keys("⇧↑"),
                    crate::platform::keys("⇧↓")
                )
            } else {
                "marcador quitado".into()
            };
            self.show_toast(msg);
        }
    }

    /// Salta al marcador anterior (-1) o siguiente (+1).
    pub(super) fn jump_bookmark(&mut self, delta: i32) {
        let ids: Vec<u64> = self.sessions[self.active]
            .term
            .blocks
            .iter()
            .filter(|b| b.bookmarked)
            .map(|b| b.id)
            .collect();
        if ids.is_empty() {
            self.show_toast(format!(
                "no hay bloques marcados ({} marca uno)",
                crate::platform::keys(if cfg!(target_os = "macos") {
                    "B"
                } else {
                    "⇧B"
                })
            ));
            return;
        }
        let pos = self
            .focused_block
            .and_then(|f| ids.iter().position(|&i| i == f));
        let next = match (pos, delta < 0) {
            (None, true) => ids.len() - 1,
            (None, false) => 0,
            (Some(p), true) => p.saturating_sub(1),
            (Some(p), false) => (p + 1).min(ids.len() - 1),
        };
        self.focused_block = Some(ids[next]);
        self.scroll_to_focused = true;
    }

    /// Copia el bloque como Markdown (comando + salida + exit) al portapapeles.
    pub(super) fn share_block(&mut self, id: u64) {
        let md = self.sessions[self.active]
            .term
            .blocks
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.to_markdown());
        if let Some(md) = md {
            self.ctx.copy_text(md);
            self.show_toast("bloque copiado como Markdown: pégalo donde quieras".into());
        }
    }

    /// Limpia la pestaña (deja solo el prompt abierto).
    pub(super) fn clear_session(&mut self, idx: usize) {
        let s = &mut self.sessions[idx];
        let n = s.term.blocks.len();
        if n > 1 {
            s.term.blocks.drain(0..n - 1);
        }
        self.sel = None;
        self.focused_block = None;
    }
}
