//! Dictado (⌘⇧M) y lectura en voz alta, del lado de la UI.

use std::sync::mpsc::{channel, Receiver};

use super::YaatApp;
use crate::voice::{self, Recorder};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Target {
    /// El texto va al prompt de la pestaña activa (sin ejecutarlo).
    #[default]
    Editor,
    /// El texto va a la caja del chat.
    Chat,
}

#[derive(Default)]
pub(super) struct VoiceUi {
    rec: Option<Recorder>,
    target: Target,
    rx: Option<Receiver<Result<String, String>>>,
    speaking: Option<std::process::Child>,
}

impl YaatApp {
    pub(super) fn voice_busy(&self) -> bool {
        self.voice.rec.is_some() || self.voice.rx.is_some()
    }

    /// Texto de estado para la barra (grabando / transcribiendo).
    pub(super) fn voice_status(&self) -> Option<String> {
        if let Some(r) = &self.voice.rec {
            let s = r.elapsed().as_secs();
            let bars = (r.level() * 40.0).round().clamp(0.0, 8.0) as usize;
            return Some(format!(
                "grabando {}:{:02} {}{} · {} termina · esc cancela",
                s / 60,
                s % 60,
                "|".repeat(bars),
                ".".repeat(8 - bars),
                self.keymap.1.label("voice")
            ));
        }
        self.voice
            .rx
            .as_ref()
            .map(|_| "transcribiendo…".to_string())
    }

    /// ⌘⇧M: empieza o termina el dictado.
    pub(super) fn toggle_voice(&mut self) {
        if let Some(rec) = self.voice.rec.take() {
            let wav = rec.finish();
            let (tx, rx) = channel();
            self.voice.rx = Some(rx);
            let notify = Self::notifier(&self.ctx);
            std::thread::spawn(move || {
                let _ = tx.send(voice::transcribe(&wav));
                notify();
            });
            return;
        }
        if self.voice.rx.is_some() {
            return; // aún transcribiendo lo anterior
        }
        self.stop_speaking();
        // si el chat está abierto y lo estabas usando, el dictado va ahí
        self.voice.target =
            if self.chat.open && (self.chat_focused(&self.ctx) || self.chat_dictating()) {
                Target::Chat
            } else {
                Target::Editor
            };
        match Recorder::start() {
            Ok(r) => self.voice.rec = Some(r),
            Err(e) => self.show_toast(format!(
                "{e}{}",
                if cfg!(target_os = "macos") {
                    " · revisa Ajustes del Sistema, Privacidad y seguridad, Micrófono"
                } else {
                    ""
                }
            )),
        }
    }

    /// Dictar desde el botón del chat.
    pub(super) fn chat_dictate(&mut self) {
        if self.voice.rec.is_some() {
            self.toggle_voice();
            return;
        }
        self.toggle_voice();
        if self.voice.rec.is_some() {
            self.voice.target = Target::Chat;
        }
    }

    pub(super) fn chat_dictating(&self) -> bool {
        self.voice.rec.is_some() && self.voice.target == Target::Chat
    }

    /// esc: cancela la grabación (y calla la lectura). true si hizo algo.
    pub(super) fn voice_cancel(&mut self) -> bool {
        let mut did = self.stop_speaking();
        if self.voice.rec.take().is_some() {
            self.show_toast("dictado cancelado".into());
            did = true;
        }
        did
    }

    /// Llegó el texto dictado.
    pub(super) fn pump_voice(&mut self) {
        let Some(rx) = &self.voice.rx else { return };
        let Ok(r) = rx.try_recv() else { return };
        self.voice.rx = None;
        let text = match r {
            Ok(t) => t,
            Err(e) => {
                self.show_toast(e);
                return;
            }
        };
        match self.voice.target {
            Target::Chat => {
                let inp = &mut self.chat.input;
                if !inp.is_empty() && !inp.ends_with([' ', '\n']) {
                    inp.push(' ');
                }
                inp.push_str(&text);
                self.ctx
                    .memory_mut(|m| m.request_focus(super::chat::input_id()));
            }
            Target::Editor => {
                let idx = self.active;
                let s = &mut self.sessions[idx];
                if super::editor::editor_active(s) {
                    if !s.editor.text.is_empty() && !s.editor.text.ends_with(' ') {
                        s.editor.text.push(' ');
                    }
                    s.editor.text.push_str(&text);
                    s.editor.edited();
                    let n = s.editor.text.chars().count();
                    let mut st =
                        eframe::egui::TextEdit::load_state(&self.ctx, super::editor::editor_id())
                            .unwrap_or_default();
                    st.cursor
                        .set_char_range(Some(eframe::egui::text::CCursorRange::one(
                            eframe::egui::text::CCursor::new(n),
                        )));
                    st.store(&self.ctx, super::editor::editor_id());
                } else {
                    // un programa a pantalla completa o sin editor: se
                    // teclea (nunca se manda el Enter final: el usuario
                    // debe revisar antes). Un \n metido en la transcripción
                    // no debe disparar un Enter a medio dictado: si la
                    // terminal tiene bracketed paste activo lo envolvemos
                    // para que llegue como texto literal; si no, cambiamos
                    // el salto por un espacio.
                    if text.contains('\n') {
                        if s.term.bracketed() {
                            let mut bytes = Vec::with_capacity(text.len() + 12);
                            bytes.extend_from_slice(b"\x1b[200~");
                            bytes.extend_from_slice(text.as_bytes());
                            bytes.extend_from_slice(b"\x1b[201~");
                            s.pty.write(&bytes);
                        } else {
                            s.pty.write(text.replace('\n', " ").as_bytes());
                        }
                    } else {
                        s.pty.write(text.as_bytes());
                    }
                }
                self.show_toast("dictado listo: revísalo y presiona Enter".into());
            }
        }
    }

    /// Lee en voz alta (si está activado en la configuración).
    pub(super) fn speak_if_enabled(&mut self, text: &str) {
        if !crate::config::get().voice_speak {
            return;
        }
        self.stop_speaking();
        self.voice.speaking = voice::speak(text);
        if self.voice.speaking.is_none() {
            self.show_toast(if cfg!(target_os = "macos") {
                "no se pudo leer en voz alta (comando say)".into()
            } else {
                "para leer en voz alta instala spd-say o espeak-ng".into()
            });
        }
    }

    pub(super) fn stop_speaking(&mut self) -> bool {
        match self.voice.speaking.take() {
            Some(mut c) => {
                let running = c.try_wait().ok().flatten().is_none();
                let _ = c.kill();
                let _ = c.wait();
                running
            }
            None => false,
        }
    }
}
