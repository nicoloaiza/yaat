//! Teclado: cada evento de egui se traduce a una `Action` o a bytes para
//! el PTY. Las acciones se aplican TODAS al final del frame (antes un
//! `return` a mitad del bucle descartaba los eventos siguientes, p. ej.
//! un ⌘T mientras el agente trabajaba).

use eframe::egui::{self, Event, Key, Modifiers};

use super::{AiFlow, YaatApp};

/// Lo que el usuario pidió en este frame.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Action {
    NewTab,
    CloseTab,
    ToggleSettings,
    ToggleAiMode,
    LaunchAgent,
    Copy,
    /// Enter en el prompt: la app decide (comando o IA).
    Submit,
    /// Decisiones del flujo IA / agente.
    Accept,
    Edit,
    Cancel,
    /// Esc "normal" (sale del modo IA, oculta el reporte o llega al shell).
    Escape,
    /// ⌘1…⌘8: ir a la pestaña n; ⌘9: la última.
    SelectTab(usize),
    NextTab,
    PrevTab,
    /// ⌘⇧. plegar / desplegar todas las salidas.
    ToggleCollapseAll,
    /// ⌘↑ / ⌘↓: saltar entre bloques.
    PrevBlock,
    NextBlock,
}

/// Modo de entrada según el estado de la sesión activa.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Escribiendo en la ventana de configuración.
    Settings,
    /// Hay una sugerencia IA en pantalla: solo teclas de decisión.
    AiDecision,
    /// El agente trabaja o espera aprobación: solo decisiones.
    AgentBusy,
    /// Normal: las teclas van al shell.
    Shell,
}

fn cmd_mod(m: &Modifiers) -> bool {
    m.command || m.ctrl
}

impl YaatApp {
    fn input_mode(&self, ctx: &egui::Context) -> Mode {
        let s = &self.sessions[self.active];
        if self.settings.open && ctx.wants_keyboard_input() {
            Mode::Settings
        } else if s.ai.is_some() {
            Mode::AiDecision
        } else if s
            .agent
            .as_ref()
            .is_some_and(|a| !a.done || a.pending_approve.is_some())
        {
            Mode::AgentBusy
        } else {
            Mode::Shell
        }
    }

    pub(super) fn handle_input(&mut self, ctx: &egui::Context) {
        // los eventos originales (raw_input_hook se los quitó a egui)
        let events = std::mem::take(&mut self.raw_events);
        let mode = self.input_mode(ctx);
        let app_cursor = self.sessions[self.active].term.app_cursor;
        let bracketed = self.sessions[self.active].term.bracketed_paste;
        let in_alt = self.sessions[self.active].term.alt.is_some();

        let mut out: Vec<u8> = Vec::new();
        let mut actions: Vec<Action> = Vec::new();

        for ev in events {
            // 1) atajos globales de la app (funcionan en cualquier modo)
            if let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = &ev
            {
                if cmd_mod(modifiers) {
                    let global = match key {
                        Key::T => Some(Action::NewTab),
                        Key::W => Some(Action::CloseTab),
                        Key::Comma => Some(Action::ToggleSettings),
                        Key::K if modifiers.shift => Some(Action::LaunchAgent),
                        Key::K => Some(Action::ToggleAiMode),
                        Key::OpenBracket if modifiers.shift => Some(Action::PrevTab),
                        Key::CloseBracket if modifiers.shift => Some(Action::NextTab),
                        Key::Period if modifiers.shift => Some(Action::ToggleCollapseAll),
                        Key::ArrowUp if !in_alt => Some(Action::PrevBlock),
                        Key::ArrowDown if !in_alt => Some(Action::NextBlock),
                        k => tab_number(k).map(Action::SelectTab),
                    };
                    if let Some(a) = global {
                        actions.push(a);
                        continue;
                    }
                }
            }

            match mode {
                Mode::Settings => {}
                Mode::AiDecision => match ev {
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        ..
                    } => actions.push(Action::Accept),
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    } => actions.push(Action::Cancel),
                    Event::Key {
                        key: Key::Tab,
                        pressed: true,
                        ..
                    } => actions.push(Action::Edit),
                    Event::Text(s) if s == "e" => actions.push(Action::Edit),
                    Event::Key {
                        key: Key::C,
                        pressed: true,
                        modifiers,
                        ..
                    } if cmd_mod(&modifiers) => actions.push(Action::Cancel),
                    _ => {}
                },
                Mode::AgentBusy => match ev {
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    } => actions.push(Action::Cancel),
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        ..
                    } => actions.push(Action::Accept),
                    Event::Copy => actions.push(Action::Copy),
                    Event::Key {
                        key: Key::C,
                        pressed: true,
                        modifiers,
                        ..
                    } if cmd_mod(&modifiers) && self.sel.is_some() => actions.push(Action::Copy),
                    _ => {} // mientras el agente trabaja, nada va al PTY
                },
                Mode::Shell => self.shell_event(ev, app_cursor, bracketed, &mut out, &mut actions),
            }
        }

        if !out.is_empty() {
            self.sessions[self.active].pty.write(&out);
        }
        for a in actions {
            self.apply(a, ctx);
        }
    }

    /// Un evento en modo shell: bytes al PTY o una acción.
    fn shell_event(
        &mut self,
        ev: Event,
        app_cursor: bool,
        bracketed: bool,
        out: &mut Vec<u8>,
        actions: &mut Vec<Action>,
    ) {
        match ev {
            Event::Text(s) => out.extend_from_slice(s.as_bytes()),
            // ⌘C en macOS llega como Event::Copy (lo intercepta el menú)
            Event::Copy => {
                if self.sel.is_some() {
                    actions.push(Action::Copy);
                }
            }
            Event::Paste(s) => {
                // bracketed paste solo si el programa lo pidió (?2004h)
                if bracketed {
                    out.extend_from_slice(b"\x1b[200~");
                }
                out.extend_from_slice(s.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
                if bracketed {
                    out.extend_from_slice(b"\x1b[201~");
                }
            }
            Event::Key {
                key: Key::Enter,
                pressed: true,
                ..
            } => {
                // Enter: la app decide (solo si el shell está en prompt).
                if self.sessions[self.active].term.open_prompt() {
                    actions.push(Action::Submit);
                } else {
                    out.push(b'\r'); // stdin de un comando en curso
                }
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                // macOS: ⌘← / ⌘→ inicio/fin de línea, ⌘⌫ borra la línea
                if modifiers.mac_cmd {
                    match key {
                        Key::ArrowLeft => return out.push(0x01),
                        Key::ArrowRight => return out.push(0x05),
                        Key::Backspace => return out.push(0x15),
                        _ => {}
                    }
                }
                // Option como Meta: palabra a palabra en ZLE
                if modifiers.alt && !cmd_mod(&modifiers) {
                    match key {
                        Key::ArrowLeft => return out.extend_from_slice(b"\x1bb"),
                        Key::ArrowRight => return out.extend_from_slice(b"\x1bf"),
                        Key::Backspace => return out.extend_from_slice(b"\x1b\x7f"),
                        _ => {}
                    }
                }
                if cmd_mod(&modifiers) {
                    if key == Key::C && self.sel.is_some() {
                        // con selección copia; sin selección = SIGINT
                        actions.push(Action::Copy);
                    } else if let Some(b) = ctrl_byte(&key) {
                        out.push(b);
                    }
                    return;
                }
                let arrow = |c: u8| -> Vec<u8> {
                    if app_cursor {
                        vec![0x1b, b'O', c]
                    } else {
                        vec![0x1b, b'[', c]
                    }
                };
                match key {
                    Key::Backspace => out.push(0x7f),
                    Key::Tab => {
                        if modifiers.shift {
                            out.extend_from_slice(b"\x1b[Z");
                        } else {
                            out.push(b'\t');
                        }
                    }
                    Key::Escape => actions.push(Action::Escape),
                    Key::ArrowUp => out.extend(arrow(b'A')),
                    Key::ArrowDown => out.extend(arrow(b'B')),
                    Key::ArrowRight => out.extend(arrow(b'C')),
                    Key::ArrowLeft => out.extend(arrow(b'D')),
                    Key::Home => out.extend(arrow(b'H')),
                    Key::End => out.extend(arrow(b'F')),
                    Key::Delete => out.extend_from_slice(b"\x1b[3~"),
                    Key::PageUp => out.extend_from_slice(b"\x1b[5~"),
                    Key::PageDown => out.extend_from_slice(b"\x1b[6~"),
                    Key::F1 => out.extend_from_slice(b"\x1bOP"),
                    Key::F2 => out.extend_from_slice(b"\x1bOQ"),
                    Key::F3 => out.extend_from_slice(b"\x1bOR"),
                    Key::F4 => out.extend_from_slice(b"\x1bOS"),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Aplica una acción (al final del frame, en orden).
    fn apply(&mut self, a: Action, ctx: &egui::Context) {
        match a {
            Action::NewTab => self.open_new_tab(),
            Action::CloseTab => self.close_active_tab(),
            Action::ToggleSettings => {
                if self.settings.open {
                    self.settings.open = false;
                } else {
                    self.open_settings();
                }
            }
            Action::ToggleAiMode => {
                let s = &mut self.sessions[self.active];
                if s.ai.is_none() && !s.agent.as_ref().is_some_and(|a| !a.done) {
                    s.ai_mode = !s.ai_mode;
                }
            }
            Action::LaunchAgent => self.launch_agent(),
            Action::SelectTab(i) => {
                let i = if i == usize::MAX {
                    self.sessions.len() - 1
                } else {
                    i
                };
                self.activate_tab(i);
            }
            Action::NextTab => {
                let n = self.sessions.len();
                self.activate_tab((self.active + 1) % n);
            }
            Action::PrevTab => {
                let n = self.sessions.len();
                self.activate_tab((self.active + n - 1) % n);
            }
            Action::ToggleCollapseAll => {
                let s = &mut self.sessions[self.active];
                let done = |b: &&mut crate::blocks::Block| b.exit.is_some() && !b.output.is_empty();
                let any_open = s.term.blocks.iter_mut().filter(done).any(|b| !b.collapsed);
                for b in s.term.blocks.iter_mut().filter(done) {
                    b.collapsed = any_open;
                }
            }
            Action::PrevBlock | Action::NextBlock => {
                let ids: Vec<u64> = self.sessions[self.active]
                    .term
                    .blocks
                    .iter()
                    .filter(|b| b.exit.is_some())
                    .map(|b| b.id)
                    .collect();
                if ids.is_empty() {
                    return;
                }
                let pos = self
                    .focused_block
                    .and_then(|f| ids.iter().position(|&id| id == f));
                let next = match (a, pos) {
                    (Action::PrevBlock, None) => Some(ids.len() - 1),
                    (Action::PrevBlock, Some(p)) => Some(p.saturating_sub(1)),
                    (_, Some(p)) if p + 1 < ids.len() => Some(p + 1),
                    // ⌘↓ desde el último: volver al prompt (sin foco)
                    _ => None,
                };
                self.focused_block = next.map(|i| ids[i]);
                self.scroll_to_focused = self.focused_block.is_some();
            }
            Action::Copy => self.copy_selection(ctx),
            Action::Submit => {
                self.focused_block = None;
                let s = &self.sessions[self.active];
                let input = s.term.current_input().unwrap_or_default();
                if input.is_empty() {
                    self.sessions[self.active].pty.write(b"\r");
                } else if s.ai_mode || !looks_like_command(&input) {
                    self.begin_ai(input);
                } else {
                    self.sessions[self.active].pty.write(b"\r");
                }
            }
            Action::Accept => {
                if self.sessions[self.active].ai.is_some() {
                    self.execute_suggestion(true);
                } else if let Some(cmd) = self.sessions[self.active]
                    .agent
                    .as_ref()
                    .and_then(|a| a.pending_approve.clone())
                {
                    self.approve_agent_cmd(cmd);
                }
            }
            Action::Edit => self.execute_suggestion(false),
            Action::Cancel => {
                if self.sessions[self.active].ai.is_some() {
                    self.discard_suggestion();
                } else {
                    self.cancel_agent();
                }
            }
            Action::Escape => {
                if self.focused_block.take().is_some() {
                    return;
                }
                if self.settings.open {
                    self.settings.open = false;
                    return;
                }
                let s = &mut self.sessions[self.active];
                if s.agent.as_ref().is_some_and(|a| a.done) {
                    // esc oculta el reporte del agente
                    s.agent = None;
                } else if s.ai_mode {
                    // esc sale del modo IA (no llega al shell)
                    s.ai_mode = false;
                } else if matches!(s.ai.as_ref().map(|a| &a.flow), Some(AiFlow::Error(_))) {
                    s.ai = None;
                } else {
                    s.pty.write(&[0x1b]);
                }
            }
        }
    }
}

/// ⌘1…⌘9 → índice de pestaña (⌘9 = la última, como en los navegadores).
fn tab_number(k: &Key) -> Option<usize> {
    Some(match k {
        Key::Num1 => 0,
        Key::Num2 => 1,
        Key::Num3 => 2,
        Key::Num4 => 3,
        Key::Num5 => 4,
        Key::Num6 => 5,
        Key::Num7 => 6,
        Key::Num8 => 7,
        Key::Num9 => usize::MAX,
        _ => return None,
    })
}

/// Heurística local (sin LLM): ¿es un comando zsh o lenguaje natural?
/// Reglas conservadoras: ante la duda, comando (no rompemos el terminal).
pub(super) fn looks_like_command(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() {
        return true;
    }
    // Caracteres estructurales de shell => comando.
    if s.contains(['/', '-', '|', '>', '<', '$', '~', '=', '*', '"', '\'', ':']) {
        return true;
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let first = words[0];
    // Comandos comunes => comando.
    const COMMON: &[&str] = &[
        "ls",
        "cd",
        "cat",
        "grep",
        "find",
        "git",
        "docker",
        "curl",
        "echo",
        "mkdir",
        "rm",
        "cp",
        "mv",
        "touch",
        "open",
        "brew",
        "cargo",
        "npm",
        "pnpm",
        "yarn",
        "python",
        "python3",
        "pip",
        "node",
        "go",
        "make",
        "tar",
        "zip",
        "unzip",
        "ssh",
        "scp",
        "top",
        "ps",
        "kill",
        "which",
        "whereis",
        "man",
        "less",
        "head",
        "tail",
        "sed",
        "awk",
        "chmod",
        "chown",
        "ln",
        "df",
        "du",
        "env",
        "export",
        "source",
        "alias",
        "history",
        "clear",
        "pwd",
        "whoami",
        "date",
        "sleep",
        "wc",
        "sort",
        "uniq",
        "cut",
        "tr",
        "xargs",
        "sudo",
        "ffmpeg",
        "ollama",
        "rg",
        "fd",
        "bat",
        "eza",
        "vim",
        "nvim",
        "code",
        "zed",
        "lua",
        "rustup",
        "kubectl",
        "terraform",
        "ansible",
    ];
    if COMMON.contains(&first) {
        return true;
    }
    // 1-2 palabras => probablemente comando.
    if words.len() <= 2 {
        return true;
    }
    // 3+ palabras sin estructura, la primera solo letras (con tildes: "créame
    // un archivo…") => lenguaje natural.
    if first.chars().all(|c| c.is_alphabetic()) {
        return false;
    }
    true
}

pub(super) fn ctrl_byte(key: &Key) -> Option<u8> {
    Some(match key {
        Key::A => 0x01,
        Key::B => 0x02,
        Key::C => 0x03,
        Key::D => 0x04,
        Key::E => 0x05,
        Key::F => 0x06,
        Key::G => 0x07,
        Key::H => 0x08,
        Key::K => 0x0b,
        Key::L => 0x0c,
        Key::N => 0x0e,
        Key::P => 0x10,
        Key::R => 0x12,
        Key::T => 0x14,
        Key::U => 0x15,
        Key::W => 0x17,
        Key::Y => 0x19,
        Key::Z => 0x1a,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lenguaje_natural_vs_comando() {
        assert!(looks_like_command("ls -la"));
        assert!(looks_like_command("git status"));
        assert!(looks_like_command("cargo build --release"));
        assert!(!looks_like_command("muestra los archivos grandes"));
        assert!(!looks_like_command("créame un archivo con la fecha"));
    }
}
