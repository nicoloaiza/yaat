//! Teclado del editor: captura de eventos, atajos, envío y completado de Tab.

use eframe::egui::{self, Event};
use std::time::Instant;

use super::text::*;
use super::*;

impl YaatApp {
    /// En `raw_input_hook`: qué teclas son del editor este frame (se le
    /// quitan a egui) — así el TextEdit no las procesa dos veces.
    pub(in crate::app) fn editor_take_keys(
        &mut self,
        ctx: &egui::Context,
        events: &mut Vec<Event>,
    ) {
        self.editor_keys.clear();
        let s = &self.sessions[self.active];
        if self.settings.open
            || self.find.is_some()
            || self.palette.is_some()
            || self.panel_focused(ctx)
            || !editor_active(s)
        {
            return;
        }
        let (first_line, last_line, at_end) = cursor_lines(ctx, &s.editor.text);
        let proactive_ghost = s.editor.text.is_empty() && s.proactive.is_some();
        let kc = KeyCtx {
            first_line,
            last_line,
            at_end,
            has_ghost: s.editor.menu.is_none()
                && (proactive_ghost
                    || crate::history::suggest(&self.history, &s.editor.text).is_some()),
            menu_open: s.editor.menu.is_some(),
            search_open: s.editor.search.is_some(),
        };
        let autoclose = crate::config::get().autoclose && !kc.search_open;
        let text = s.editor.text.clone();
        let mut cursor = egui::TextEdit::load_state(ctx, editor_id())
            .and_then(|st| st.cursor.char_range())
            .filter(|r| r.primary.index == r.secondary.index) // sin selección
            .map(|r| r.primary.index);
        let mut keep = Vec::with_capacity(events.len());
        for ev in events.drain(..) {
            if autoclose {
                if let Some(c) = cursor {
                    if let Some(k) = autoclose_key(&ev, &text, c) {
                        self.editor_keys.push(k);
                        // tras un cambio el cursor cambia: un evento por frame
                        cursor = None;
                        continue;
                    }
                }
            }
            match classify(&ev, kc) {
                Some(k) => self.editor_keys.push(k),
                None => keep.push(ev),
            }
        }
        *events = keep;
    }

    /// Aplica las teclas del editor de la sesión activa.
    pub(in crate::app) fn editor_apply_keys(&mut self, ctx: &egui::Context) {
        let keys = std::mem::take(&mut self.editor_keys);
        for k in keys {
            self.editor_key(ctx, k);
        }
    }

    fn editor_key(&mut self, ctx: &egui::Context, k: EditorKey) {
        let idx = self.active;
        match k {
            EditorKey::Submit => self.editor_submit(),
            EditorKey::NewLine => {
                let s = &mut self.sessions[idx];
                let n = s.editor.text.chars().count();
                let c = cursor_of(ctx).unwrap_or(n).min(n);
                let b = byte_at(&s.editor.text, c);
                s.editor.text.insert(b, '\n');
                set_cursor(ctx, c + 1);
            }
            EditorKey::Complete => self.editor_complete(),
            EditorKey::HistPrev | EditorKey::HistNext => {
                let dir = if k == EditorKey::HistPrev { -1 } else { 1 };
                let s = &mut self.sessions[idx];
                if s.editor.hist_idx.is_none() {
                    if dir > 0 {
                        return;
                    }
                    s.editor.draft = s.editor.text.clone();
                }
                let prefix = s.editor.draft.clone();
                match hist_step(&self.history, s.editor.hist_idx, dir, &prefix) {
                    Some(i) => {
                        s.editor.hist_idx = Some(i);
                        s.editor.text = self.history[i].clone();
                    }
                    None => {
                        // pasado el final: de vuelta a lo que tenías escrito
                        s.editor.hist_idx = None;
                        s.editor.text = std::mem::take(&mut s.editor.draft);
                    }
                }
                let n = s.editor.text.chars().count();
                set_cursor(ctx, n);
            }
            EditorKey::Escape => {
                let s = &mut self.sessions[idx];
                if s.editor.hist_idx.is_some() {
                    s.editor.hist_idx = None;
                    s.editor.text = std::mem::take(&mut s.editor.draft);
                    let n = s.editor.text.chars().count();
                    set_cursor(ctx, n);
                } else {
                    self.escape(false);
                }
            }
            EditorKey::Clear => {
                let s = &mut self.sessions[idx];
                s.editor.text.clear();
                s.editor.hist_idx = None;
            }
            EditorKey::Eof => {
                let s = &mut self.sessions[idx];
                if s.editor.text.is_empty() {
                    s.pty.write(&[0x15, 0x04]);
                } else {
                    // con texto, ⌃D borra el carácter bajo el cursor (como zsh)
                    let n = s.editor.text.chars().count();
                    let c = cursor_of(ctx).unwrap_or(n).min(n);
                    if c < n {
                        let b = byte_at(&s.editor.text, c);
                        s.editor.text.remove(b);
                        set_cursor(ctx, c);
                    }
                }
            }
            EditorKey::ClearScreen => self.clear_session(idx),
            EditorKey::AcceptGhost => {
                let s = &mut self.sessions[idx];
                if s.editor.text.is_empty() {
                    if let Some(p) = s.proactive.take() {
                        s.editor.text = p.cmd;
                        s.editor.edited();
                        let n = s.editor.text.chars().count();
                        set_cursor(ctx, n);
                        return;
                    }
                }
                if let Some(g) = crate::history::suggest(&self.history, &s.editor.text) {
                    s.editor.text = g.to_string();
                    s.editor.edited();
                    let n = s.editor.text.chars().count();
                    set_cursor(ctx, n);
                }
            }
            EditorKey::MenuNext | EditorKey::MenuPrev => {
                if let Some(m) = self.sessions[idx].editor.menu.as_mut() {
                    let n = m.cands.len();
                    m.sel = if k == EditorKey::MenuNext {
                        (m.sel + 1) % n
                    } else {
                        (m.sel + n - 1) % n
                    };
                }
            }
            EditorKey::MenuAccept => {
                let s = &mut self.sessions[idx];
                if let Some(m) = s.editor.menu.take() {
                    let n = s.editor.text.chars().count();
                    let c = cursor_of(ctx).unwrap_or(n).min(n);
                    let (t, nc) =
                        crate::complete::apply(&s.editor.text, c, m.comp_start, &m.cands[m.sel]);
                    s.editor.text = t;
                    s.editor.zle_text = None;
                    set_cursor(ctx, nc);
                }
            }
            EditorKey::MenuClose => self.sessions[idx].editor.menu = None,
            // lo ya escrito arranca como búsqueda
            EditorKey::SearchOpen => self.open_history_search(),
            EditorKey::SearchNext | EditorKey::SearchPrev => {
                let n = self.search_results().len();
                if let Some(q) = self.sessions[idx].editor.search.as_mut() {
                    if k == EditorKey::SearchNext {
                        q.sel = (q.sel + 1).min(n.saturating_sub(1));
                    } else {
                        q.sel = q.sel.saturating_sub(1);
                    }
                }
            }
            EditorKey::SearchToggleHere => {
                if let Some(q) = self.sessions[idx].editor.search.as_mut() {
                    q.here = !q.here;
                    q.sel = 0;
                }
            }
            EditorKey::SearchAccept => {
                let pick = {
                    let sel = self.sessions[idx]
                        .editor
                        .search
                        .as_ref()
                        .map(|q| q.sel)
                        .unwrap_or(0);
                    self.search_results().get(sel).map(|e| e.cmd.clone())
                };
                let s = &mut self.sessions[idx];
                s.editor.search = None;
                if let Some(cmd) = pick {
                    // El comando queda en el editor para revisarlo
                    s.editor.text = cmd;
                    s.editor.edited();
                    let n = s.editor.text.chars().count();
                    set_cursor(ctx, n);
                }
            }
            EditorKey::SearchClose => self.sessions[idx].editor.search = None,
            EditorKey::Pair(open, close) => {
                let s = &mut self.sessions[idx];
                let n = s.editor.text.chars().count();
                let c = cursor_of(ctx).unwrap_or(n).min(n);
                let b = byte_at(&s.editor.text, c);
                s.editor.text.insert_str(b, &format!("{open}{close}"));
                s.editor.edited();
                set_cursor(ctx, c + 1);
            }
            EditorKey::SkipOver => {
                let n = self.sessions[idx].editor.text.chars().count();
                let c = cursor_of(ctx).unwrap_or(n).min(n);
                set_cursor(ctx, (c + 1).min(n));
            }
            EditorKey::DeletePair => {
                let s = &mut self.sessions[idx];
                let n = s.editor.text.chars().count();
                let c = cursor_of(ctx).unwrap_or(n).min(n);
                if c > 0 && c < n {
                    let chars: Vec<char> = s.editor.text.chars().collect();
                    s.editor.text = chars[..c - 1].iter().chain(chars[c + 1..].iter()).collect();
                    s.editor.edited();
                    set_cursor(ctx, c - 1);
                }
            }
            EditorKey::Emacs(op) => {
                let s = &mut self.sessions[idx];
                let n = s.editor.text.chars().count();
                let c = cursor_of(ctx).unwrap_or(n).min(n);
                let (t, nc) = emacs(&s.editor.text, c, op);
                s.editor.text = t;
                set_cursor(ctx, nc);
            }
        }
    }

    /// ⏎: comando al shell, o lenguaje natural a la IA.
    fn editor_submit(&mut self) {
        let idx = self.active;
        let text = self.sessions[idx].editor.text.trim_end().to_string();
        let s = &mut self.sessions[idx];
        s.proactive = None;
        s.editor.hist_idx = None;
        s.editor.draft.clear();
        s.editor.zle_text = None;
        if text.trim().is_empty() {
            s.editor.text.clear();
            s.pty.write(&[0x15, b'\r']);
            return;
        }
        self.focused_block = None;
        // comandos de yaat: /plan, /agente, /chat
        if let Some((cmd, rest)) = slash_command(&text) {
            s.editor.text.clear();
            match cmd {
                "plan" => self.start_plan(rest),
                "agente" | "agent" => {
                    self.sessions[idx].editor.text = rest;
                    self.launch_agent();
                }
                "claude" | "codex" => {
                    if rest.trim().is_empty() {
                        self.show_toast(format!("escribe la tarea: /{cmd} arregla …"));
                        return;
                    }
                    let ext = if cmd == "claude" {
                        "claude_code"
                    } else {
                        "codex"
                    };
                    self.sessions[idx].editor.text = format!(
                        "Usa delegate_coding_agent (agent=\"{ext}\") para resolver esta tarea. \
                         Cuando termine, revisa su salida, verifica los cambios y resume el \
                         resultado. Tarea: {rest}"
                    );
                    self.launch_agent();
                }
                "abrir" => self.open_file_arg(&rest),
                "fondo" => self.bg_from_slash(&rest),
                _ => self.chat_send_text(rest),
            }
            return;
        }
        let natural = s.ai_mode || !crate::app::input::looks_like_command(&text);
        s.editor.text.clear();
        if natural {
            self.begin_ai(text);
            return;
        }
        let bytes = submit_bytes(&text, s.term.bracketed());
        s.pty.write(&bytes);
        self.push_history(text);
    }

    pub(in crate::app) fn push_history(&mut self, cmd: String) {
        if self.history.last() != Some(&cmd) {
            self.history.retain(|h| h != &cmd);
            self.history.push(cmd);
            if self.history.len() > HISTORY_MAX {
                let excess = self.history.len() - HISTORY_MAX;
                self.history.drain(0..excess);
            }
        }
    }

    /// Tab: primero el completado propio (menú); si no encuentra nada, zsh.
    /// En una sesión ssh las rutas y comandos son los del servidor: completa
    /// el shell remoto.
    fn editor_complete(&mut self) {
        let ctx = self.ctx.clone();
        if self.sessions[self.active].term.remote_host.is_some() {
            self.zsh_complete();
            return;
        }
        let s = &mut self.sessions[self.active];
        let n = s.editor.text.chars().count();
        let cursor = cursor_of(&ctx).unwrap_or(n).min(n);
        let cwd = real_cwd(&s.term.cwd);
        let commands = crate::complete::commands();
        if let Some(comp) = crate::complete::complete(&s.editor.text, cursor, &cwd, &commands) {
            if comp.cands.len() == 1 {
                let (t, nc) =
                    crate::complete::apply(&s.editor.text, cursor, comp.start, &comp.cands[0]);
                s.editor.text = t;
                s.editor.zle_text = None;
                set_cursor(&ctx, nc);
                return;
            }
            // varias: completar hasta el prefijo común y abrir el menú
            let prefix = crate::complete::common_prefix(&comp.cands);
            let token_len = cursor - comp.start;
            if prefix.chars().count() > token_len {
                let chars: Vec<char> = s.editor.text.chars().collect();
                let mut t: String = chars[..comp.start].iter().collect();
                t.push_str(&prefix);
                let nc = t.chars().count();
                t.extend(chars[cursor..].iter());
                s.editor.text = t;
                set_cursor(&ctx, nc);
            }
            s.editor.zle_text = None;
            s.editor.menu = Some(Menu {
                comp_start: comp.start,
                cands: comp.cands,
                sel: 0,
            });
            return;
        }
        self.zsh_complete();
    }

    /// Tab con zsh: ZLE completa sobre el texto del editor.
    fn zsh_complete(&mut self) {
        let s = &mut self.sessions[self.active];
        let mut bytes = Vec::new();
        if s.editor.zle_text.as_deref() == Some(s.editor.text.as_str()) {
            // ZLE ya tiene este texto: otro Tab sigue el menú de zsh
            bytes.push(b'\t');
        } else {
            bytes.push(0x15);
            // igual que submit_bytes: si hay un salto de línea (Mayús+Enter)
            // hay que mandarlo como "paste" (bracketed paste), o ZLE lo
            // interpreta como Enter y EJECUTA el comando a mitad de escribir,
            // en vez de tratarlo como parte del texto a completar.
            if s.editor.text.contains('\n') {
                bytes.extend_from_slice(b"\x1b[200~");
                bytes.extend_from_slice(s.editor.text.as_bytes());
                bytes.extend_from_slice(b"\x1b[201~");
            } else {
                bytes.extend_from_slice(s.editor.text.as_bytes());
            }
            bytes.push(b'\t');
        }
        s.pty.write(&bytes);
        s.editor.tab = Some(TabSync {
            sent: Instant::now(),
            last_rx: None,
        });
    }
}
