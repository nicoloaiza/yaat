//! Panel de chat (⌘J): conversaciones con título, adjuntos (bloques y
//! archivos) y bloques de código que se insertan o ejecutan en el prompt.

use eframe::egui::{self, Color32, RichText};
use std::sync::mpsc::{channel, Receiver};

use super::{YaatApp, DOT, EXIT_ERR};
use crate::chat::{self, Attachment, Conversation, Role};

pub(super) fn input_id() -> egui::Id {
    egui::Id::new("yaat_chat_input")
}
pub(super) fn file_id() -> egui::Id {
    egui::Id::new("yaat_chat_file")
}
pub(super) fn title_id() -> egui::Id {
    egui::Id::new("yaat_chat_title")
}

struct ChatReply {
    text: Result<String, String>,
    /// Resumen y hasta qué mensaje se compactó antes de responder.
    compacted: Option<(String, usize)>,
}

struct CompactReply {
    conv: String,
    summary: String,
    until: usize,
}

#[derive(Default)]
pub(super) struct ChatUi {
    pub open: bool,
    conv: Conversation,
    /// Conversaciones guardadas (leídas al abrir el panel).
    saved: Vec<Conversation>,
    pub input: String,
    attach: Vec<Attachment>,
    /// Campo de ruta para adjuntar un archivo (Some = visible).
    file_field: Option<String>,
    /// Renombrando la conversación (texto del campo).
    renaming: Option<String>,
    confirm_delete: bool,
    rx: Option<Receiver<ChatReply>>,
    /// Compactación manual en curso (resumen de mensajes antiguos).
    compact_rx: Option<Receiver<Result<CompactReply, String>>>,
    /// Adjuntos que se leen/redactan en segundo plano (la UI no se bloquea).
    attach_jobs: Vec<Receiver<Result<Attachment, String>>>,
    error: Option<String>,
    focus_input: bool,
}

/// Lo que se pidió con un clic dentro del panel (se aplica al final).
enum Click {
    Insert(String, bool),
    Copy(String),
}

impl YaatApp {
    /// ¿Esperando la respuesta del modelo? (para redibujar el spinner)
    pub(super) fn chat_waiting(&self) -> bool {
        self.chat.rx.is_some()
    }

    /// ¿El foco del teclado está en un campo del chat?
    pub(super) fn chat_focused(&self, ctx: &egui::Context) -> bool {
        self.chat.open
            && ctx
                .memory(|m| m.focused())
                .is_some_and(|id| id == input_id() || id == file_id() || id == title_id())
    }

    pub(super) fn toggle_chat(&mut self) {
        if self.chat.open {
            self.chat.open = false;
            self.ctx.memory_mut(|m| m.surrender_focus(input_id()));
        } else {
            self.open_chat();
        }
    }

    fn open_chat(&mut self) {
        self.chat.open = true;
        self.chat.saved = chat::list();
        self.chat.focus_input = true;
    }

    /// `/chat pregunta`: abre el chat y manda la pregunta.
    pub(super) fn chat_send_text(&mut self, text: String) {
        if !self.chat.open {
            self.open_chat();
        }
        if !text.trim().is_empty() {
            self.chat.input = text;
            self.chat_send();
        }
    }

    pub(super) fn chat_new(&mut self) {
        self.chat.conv = Conversation::new();
        self.chat.rx = None;
        self.chat.compact_rx = None;
        self.chat.attach_jobs.clear();
        self.chat.error = None;
        self.chat.renaming = None;
        self.chat.confirm_delete = false;
        self.chat.focus_input = true;
    }

    fn chat_select(&mut self, id: &str) {
        if let Some(c) = self.chat.saved.iter().find(|c| c.id == id) {
            self.chat.conv = c.clone();
            self.chat.rx = None;
            self.chat.compact_rx = None;
            self.chat.error = None;
            self.chat.renaming = None;
            self.chat.confirm_delete = false;
        }
    }

    fn chat_persist(&mut self) {
        if let Err(e) = chat::save(&self.chat.conv) {
            self.chat.error = Some(format!("no se pudo guardar la conversación: {e}"));
        }
        let id = self.chat.conv.id.clone();
        self.chat.saved.retain(|c| c.id != id);
        if !self.chat.conv.messages.is_empty() {
            self.chat.saved.insert(0, self.chat.conv.clone());
        }
    }

    pub(super) fn chat_send(&mut self) {
        if self.chat.rx.is_some() {
            return; // una respuesta a la vez por conversación
        }
        let text = self.chat.input.trim().to_string();
        if text.is_empty() && self.chat.attach.is_empty() {
            return;
        }
        let text = if text.is_empty() {
            "¿Qué ves en lo que adjunté?".to_string()
        } else {
            text
        };
        let attach = std::mem::take(&mut self.chat.attach);
        self.chat.conv.push_user(&text, attach);
        self.chat.input.clear();
        self.chat.error = None;
        self.chat_persist();
        let cwd = {
            let t = &self.sessions[self.active].term;
            if t.remote_host.is_some() {
                format!("{} (por ssh)", t.cwd)
            } else {
                t.cwd.clone()
            }
        };
        let rules_cwd = self.pane_dir(self.active);
        let conversation = self.chat.conv.clone();
        let (tx, rx) = channel();
        self.chat.rx = Some(rx);
        let notify = Self::notifier(&self.ctx);
        std::thread::spawn(move || {
            // Si la conversación es larga, compacta los mensajes antiguos en un
            // resumen antes de mandarla (el hilo no bloquea la UI).
            let mut conversation = conversation;
            let mut compacted = None;
            if let Some(until) = conversation.compaction_until(false) {
                let transcript = conversation.transcript(conversation.summarized, until);
                if let Ok(summary) =
                    crate::provider::summarize_chat(&conversation.summary, &transcript)
                {
                    conversation.apply_compaction(summary.clone(), until);
                    compacted = Some((summary, until));
                }
            }
            let msgs = conversation.to_provider();
            let rules = crate::rules::collect(
                &crate::layout::resolve_dir(&rules_cwd).display().to_string(),
            );
            let system = chat::system_prompt(&cwd, &rules);
            let r = crate::provider::chat(&system, &msgs, &serde_json::json!([])).and_then(|t| {
                if t.text.trim().is_empty() {
                    Err("el modelo no respondió con texto".into())
                } else {
                    Ok(t.text)
                }
            });
            let _ = tx.send(ChatReply { text: r, compacted });
            notify();
        });
    }

    /// Botón «compactar»: resume los mensajes antiguos (deja los últimos
    /// `chat::KEEP_RECENT` literales) en un hilo aparte.
    fn chat_compact_now(&mut self) {
        if self.chat.rx.is_some() || self.chat.compact_rx.is_some() {
            return;
        }
        let conv = self.chat.conv.clone();
        let Some(until) = conv.compaction_until(true) else {
            self.chat.error = Some(
                "no hay suficientes mensajes para compactar (se conservan los 12 últimos)".into(),
            );
            return;
        };
        let (tx, rx) = channel();
        self.chat.compact_rx = Some(rx);
        let notify = Self::notifier(&self.ctx);
        std::thread::spawn(move || {
            let transcript = conv.transcript(conv.summarized, until);
            let r = crate::provider::summarize_chat(&conv.summary, &transcript).map(|summary| {
                CompactReply {
                    conv: conv.id.clone(),
                    summary,
                    until,
                }
            });
            let _ = tx.send(r);
            notify();
        });
    }

    /// Respuesta del modelo (si llegó) y adjuntos terminados en segundo plano.
    pub(super) fn pump_chat(&mut self) {
        if !self.chat.attach_jobs.is_empty() {
            let mut ready = Vec::new();
            let mut i = 0;
            while i < self.chat.attach_jobs.len() {
                match self.chat.attach_jobs[i].try_recv() {
                    Ok(r) => {
                        ready.push(r);
                        self.chat.attach_jobs.remove(i);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => i += 1,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.chat.attach_jobs.remove(i);
                        ready.push(Err("el adjunto terminó sin resultado".into()));
                    }
                }
            }
            for r in ready {
                match r {
                    Ok(a) => {
                        if !self.chat.open {
                            self.open_chat();
                        }
                        self.show_toast(format!("adjunto al chat: {}", a.label));
                        if matches!(a.kind, chat::AttachKind::File) {
                            self.chat.file_field = None;
                        }
                        self.chat.attach.push(a);
                        self.chat.focus_input = true;
                    }
                    Err(e) => self.chat.error = Some(e),
                }
            }
        }
        if self.chat.compact_rx.is_some() {
            let got = match self.chat.compact_rx.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(r)) => Some(r),
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) => None,
                _ => Some(Err("la compactación terminó sin respuesta".into())),
            };
            if let Some(r) = got {
                self.chat.compact_rx = None;
                match r {
                    Ok(c) if c.conv == self.chat.conv.id => {
                        self.chat.conv.apply_compaction(c.summary, c.until);
                        self.chat_persist();
                        self.show_toast("conversación compactada".into());
                    }
                    Ok(_) => {}
                    Err(e) => self.chat.error = Some(e),
                }
            }
        }
        let Some(rx) = &self.chat.rx else { return };
        let Ok(reply) = rx.try_recv() else { return };
        self.chat.rx = None;
        if let Some((summary, until)) = reply.compacted {
            self.chat.conv.apply_compaction(summary, until);
            self.chat_persist();
            self.show_toast("conversación compactada automáticamente".into());
        }
        match reply.text {
            Ok(text) => {
                self.chat.conv.push_assistant(&text);
                self.chat_persist();
                self.speak_if_enabled(&text);
            }
            Err(e) => self.chat.error = Some(e),
        }
    }

    /// Prepara un adjunto (leer, redactar secretos) en un hilo: el resultado
    /// llega a `pump_chat`.
    fn spawn_attach<F>(&mut self, job: F)
    where
        F: FnOnce() -> Result<Attachment, String> + Send + 'static,
    {
        let (tx, rx) = channel();
        self.chat.attach_jobs.push(rx);
        let notify = Self::notifier(&self.ctx);
        std::thread::spawn(move || {
            let _ = tx.send(job());
            notify();
        });
    }

    /// Adjunta un bloque de la pestaña activa (None = el último terminado).
    pub(super) fn chat_attach_block(&mut self, id: Option<u64>) {
        let s = &self.sessions[self.active];
        let block = match id {
            Some(id) => s.term.blocks.iter().find(|b| b.id == id),
            None => s.term.blocks.iter().rev().find(|b| b.exit.is_some()),
        };
        let Some(b) = block else {
            self.show_toast("no hay ningún bloque terminado para adjuntar".into());
            return;
        };
        let cmd = b.command_text();
        let output = b.output.plain_text();
        let exit = b.exit;
        let cwd = b.cwd.clone();
        let envs = self.drive.lib.envs.clone();
        self.spawn_attach(move || {
            let secrets = crate::secrets::all_secrets(&crate::config::get(), &envs);
            Ok(Attachment::block(&cmd, &output, exit, &cwd, &secrets))
        });
    }

    /// Adjunta un texto (p. ej. un diff de la revisión).
    pub(super) fn chat_attach_text(&mut self, label: &str, text: &str) {
        let label = label.to_string();
        let text = text.to_string();
        let envs = self.drive.lib.envs.clone();
        self.spawn_attach(move || {
            let secrets = crate::secrets::all_secrets(&crate::config::get(), &envs);
            Ok(Attachment {
                kind: chat::AttachKind::File,
                label: label.clone(),
                content: crate::secrets::redact(&text, &secrets),
            })
        });
    }

    /// Adjunta un archivo (ruta absoluta, con ~ o relativa al panel activo).
    pub(super) fn chat_attach_file(&mut self, path: &str) {
        let path = path.trim().trim_matches(['"', '\'']);
        if path.is_empty() {
            return;
        }
        let p = if let Some(rest) = path.strip_prefix("~/") {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest)
        } else if path.starts_with('/') {
            std::path::PathBuf::from(path)
        } else {
            crate::layout::resolve_dir(&self.pane_dir(self.active)).join(path)
        };
        let envs = self.drive.lib.envs.clone();
        self.spawn_attach(move || {
            let secrets = crate::secrets::all_secrets(&crate::config::get(), &envs);
            Attachment::file(&p, &secrets)
        });
    }

    /// Enter / Mayús+Enter / esc con el foco en el chat.
    pub(super) fn chat_key(&mut self, key: egui::Key, m: egui::Modifiers, ctx: &egui::Context) {
        let focused = ctx.memory(|mem| mem.focused());
        match key {
            egui::Key::Escape => {
                if let Some(id) = focused {
                    ctx.memory_mut(|mem| mem.surrender_focus(id));
                }
                self.chat.renaming = None;
                self.chat.file_field = None;
            }
            egui::Key::Enter if focused == Some(file_id()) => {
                if let Some(p) = self.chat.file_field.clone() {
                    self.chat_attach_file(&p);
                }
            }
            egui::Key::Enter if focused == Some(title_id()) => self.chat_rename_apply(),
            egui::Key::Enter if m.shift => {
                // salto de línea donde está el cursor
                let mut st = egui::TextEdit::load_state(ctx, input_id()).unwrap_or_default();
                let n = self.chat.input.chars().count();
                let at = st
                    .cursor
                    .char_range()
                    .map(|r| r.primary.index)
                    .unwrap_or(n)
                    .min(n);
                let b = self
                    .chat
                    .input
                    .char_indices()
                    .nth(at)
                    .map(|(i, _)| i)
                    .unwrap_or(self.chat.input.len());
                self.chat.input.insert(b, '\n');
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(at + 1),
                )));
                st.store(ctx, input_id());
            }
            egui::Key::Enter => self.chat_send(),
            _ => {}
        }
    }

    fn chat_rename_apply(&mut self) {
        if let Some(t) = self.chat.renaming.take() {
            if !t.trim().is_empty() {
                self.chat.conv.title = t.trim().to_string();
                self.chat_persist();
            }
        }
    }

    /// Archivos soltados sobre la ventana: van al chat.
    pub(super) fn chat_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for p in dropped {
            self.chat_attach_file(&p.display().to_string());
        }
    }

    /// El panel lateral. Va antes del panel central en el frame.
    pub(super) fn render_chat(&mut self, ctx: &egui::Context) {
        if !self.chat.open {
            return;
        }
        let mut clicks: Vec<Click> = Vec::new();
        let mut select: Option<String> = None;
        let mut new_conv = false;
        let mut send = false;
        let mut compact_now = false;
        let mut delete = false;
        let mut attach_last = false;
        let mut attach_file: Option<String> = None;
        let mut close = false;
        let mut rename_apply = false;
        let mut dictate = false;
        let dictating = self.chat_dictating();
        let waiting = self.chat.rx.is_some();
        let fg = crate::term::default_fg();
        let mut fields: Vec<egui::Id> = Vec::new();
        let max_w = (ctx.screen_rect().width() * 0.5).clamp(300.0, 760.0);
        egui::SidePanel::right("yaat_chat")
            .resizable(true)
            .default_width(400.0_f32.min(max_w))
            .min_width(300.0)
            .max_width(max_w)
            .frame(
                egui::Frame::default()
                    .fill(super::window_bg())
                    .inner_margin(egui::Margin::symmetric(10.0, 8.0)),
            )
            .show(ctx, |ui| {
                let st = &mut self.chat;
                // cabecera: conversación, nueva, renombrar, copiar, borrar
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Chat").strong().color(DOT));
                    let title = st.conv.shown_title().to_string();
                    egui::ComboBox::from_id_salt("chat_convs")
                        .selected_text(RichText::new(title).size(12.0))
                        .width(ui.available_width() - 120.0)
                        .show_ui(ui, |ui| {
                            for c in &st.saved {
                                if ui
                                    .selectable_label(c.id == st.conv.id, c.shown_title())
                                    .clicked()
                                {
                                    select = Some(c.id.clone());
                                }
                            }
                            if st.saved.is_empty() {
                                ui.label(RichText::new("todavía no hay conversaciones").weak());
                            }
                        });
                    if ui.small_button("nueva").clicked() {
                        new_conv = true;
                    }
                    if ui.small_button("cerrar").clicked() {
                        close = true;
                    }
                });
                ui.horizontal(|ui| {
                    if let Some(t) = st.renaming.as_mut() {
                        let r = ui.add(
                            egui::TextEdit::singleline(t)
                                .id(title_id())
                                .desired_width(ui.available_width() - 90.0),
                        );
                        fields.push(r.id);
                        r.request_focus();
                        if ui.small_button("ok").clicked() {
                            rename_apply = true;
                        }
                    } else if !st.conv.messages.is_empty() {
                        if ui.small_button("renombrar").clicked() {
                            st.renaming = Some(st.conv.title.clone());
                        }
                        if ui.small_button("copiar (Markdown)").clicked() {
                            clicks.push(Click::Copy(st.conv.to_markdown()));
                        }
                        let compressing = st.compact_rx.is_some();
                        let can_compact = !waiting
                            && !compressing
                            && st.conv.compaction_until(true).is_some();
                        let compact_btn = ui.add_enabled(
                            can_compact,
                            egui::Button::new(RichText::new(if compressing {
                                "compactando…"
                            } else {
                                "compactar"
                            })
                            .size(11.0)),
                        );
                        if compact_btn
                            .on_hover_text(
                                "resume los mensajes antiguos para acortar el contexto (conserva los 12 últimos)",
                            )
                            .clicked()
                        {
                            compact_now = true;
                        }
                        if st.conv.compacted_count() > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "{} resumidos",
                                    st.conv.compacted_count()
                                ))
                                .size(10.5)
                                .weak(),
                            );
                        }
                        if st.confirm_delete {
                            ui.label(RichText::new("¿borrarla?").size(11.0).color(EXIT_ERR));
                            if ui.small_button("sí").clicked() {
                                delete = true;
                            }
                            if ui.small_button("no").clicked() {
                                st.confirm_delete = false;
                            }
                        } else if ui.small_button("borrar").clicked() {
                            st.confirm_delete = true;
                        }
                    }
                });
                ui.separator();

                // mensajes
                let bottom_h = 150.0 + 22.0 * st.attach.len().min(4) as f32;
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - bottom_h).max(80.0))
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if st.conv.messages.is_empty() {
                            ui.label(
                                RichText::new(
                                    "Pregunta lo que quieras sobre tu terminal. Adjunta bloques \
                                     (botón «al chat» en cada bloque) o archivos (+ archivo, o \
                                     suéltalos en la ventana) para darle contexto.",
                                )
                                .size(12.0)
                                .weak(),
                            );
                        }
                        for (mi, m) in st.conv.messages.iter().enumerate() {
                            let who = match m.role {
                                Role::User => RichText::new("Tú").strong().size(12.0),
                                Role::Assistant => RichText::new("yaat").strong().size(12.0).color(DOT),
                            };
                            ui.label(who);
                            for a in &m.attachments {
                                ui.label(
                                    RichText::new(format!("adjunto · {}", a.label))
                                        .size(11.0)
                                        .monospace()
                                        .color(Color32::from_gray(140)),
                                );
                            }
                            if m.role == Role::User {
                                ui.add(egui::Label::new(RichText::new(&m.text).size(13.0).color(fg)).wrap());
                            } else {
                                for (si, (code, text)) in chat::segments(&m.text).into_iter().enumerate() {
                                    if !code {
                                        ui.add(
                                            egui::Label::new(RichText::new(text).size(13.0).color(fg))
                                                .wrap()
                                                .selectable(true),
                                        );
                                        continue;
                                    }
                                    let lang = chat::code_blocks(&m.text)
                                        .into_iter()
                                        .find(|(_, c)| *c == text)
                                        .map(|(l, _)| l)
                                        .unwrap_or_default();
                                    egui::Frame::none()
                                        .fill(super::pill_bg())
                                        .rounding(4.0)
                                        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&text).monospace().size(12.0).color(fg),
                                                )
                                                .wrap()
                                                .selectable(true),
                                            );
                                            ui.push_id((mi, si), |ui| {
                                                ui.horizontal(|ui| {
                                                    let one_line = !text.trim().contains('\n');
                                                    if chat::is_shell(&lang) {
                                                        if ui
                                                            .small_button("insertar")
                                                            .on_hover_text("ponerlo en tu prompt para revisarlo")
                                                            .clicked()
                                                        {
                                                            clicks.push(Click::Insert(text.clone(), false));
                                                        }
                                                        if one_line
                                                            && ui
                                                                .small_button("ejecutar")
                                                                .on_hover_text("ejecutarlo en la pestaña activa")
                                                                .clicked()
                                                        {
                                                            clicks.push(Click::Insert(text.clone(), true));
                                                        }
                                                    }
                                                    if ui.small_button("copiar").clicked() {
                                                        clicks.push(Click::Copy(text.clone()));
                                                    }
                                                });
                                            });
                                        });
                                }
                            }
                            ui.add_space(8.0);
                        }
                        if waiting {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("pensando…").size(12.0).color(DOT));
                            });
                        }
                        if let Some(e) = &st.error {
                            ui.label(RichText::new(e).size(12.0).color(EXIT_ERR));
                        }
                    });
                ui.separator();

                // adjuntos pendientes
                let mut remove: Option<usize> = None;
                for (i, a) in st.attach.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("adjunto · {}", a.label))
                                .size(11.0)
                                .monospace()
                                .color(DOT),
                        );
                        if ui.small_button("quitar").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    st.attach.remove(i);
                }
                ui.horizontal(|ui| {
                    if ui.small_button("+ último bloque").clicked() {
                        attach_last = true;
                    }
                    if ui.small_button("+ archivo").clicked() {
                        st.file_field = if st.file_field.is_some() {
                            None
                        } else {
                            Some(String::new())
                        };
                    }
                });
                if let Some(path) = st.file_field.as_mut() {
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(path)
                                .id(file_id())
                                .hint_text("ruta del archivo (Enter adjunta)")
                                .desired_width(ui.available_width() - 70.0),
                        );
                        fields.push(r.id);
                        if r.gained_focus() || path.is_empty() {
                            r.request_focus();
                        }
                        if ui.small_button("adjuntar").clicked() {
                            attach_file = Some(path.clone());
                        }
                    });
                }
                let r = ui.add(
                    egui::TextEdit::multiline(&mut st.input)
                        .id(input_id())
                        .hint_text("pregunta… (Enter envía · Mayús+Enter salto de línea)")
                        .desired_rows(3)
                        .desired_width(ui.available_width()),
                );
                fields.push(r.id);
                if st.focus_input {
                    r.request_focus();
                    st.focus_input = false;
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!waiting, egui::Button::new("Enviar"))
                        .clicked()
                    {
                        send = true;
                    }
                    let mic = if dictating { "parar dictado" } else { "dictar" };
                    if ui.small_button(mic).on_hover_text("hablar en vez de escribir").clicked() {
                        dictate = true;
                    }
                    ui.label(
                        RichText::new(format!(
                            "{} · {}",
                            crate::config::get().provider.label(),
                            self.keymap.1.label("chat")
                        ))
                        .size(11.0)
                        .weak(),
                    );
                });
            });

        for id in fields {
            self.register_field(id);
        }
        if let Some(id) = select {
            self.chat_select(&id);
        }
        if new_conv {
            self.chat_new();
        }
        if rename_apply {
            self.chat_rename_apply();
        }
        if delete {
            let id = self.chat.conv.id.clone();
            let _ = chat::delete(&id);
            self.chat.saved.retain(|c| c.id != id);
            self.chat_new();
        }
        if attach_last {
            self.chat_attach_block(None);
        }
        if let Some(p) = attach_file {
            self.chat_attach_file(&p);
        }
        if compact_now {
            self.chat_compact_now();
        }
        if send {
            self.chat_send();
        }
        if close {
            self.toggle_chat();
        }
        if dictate {
            self.chat_dictate();
        }
        for c in clicks {
            match c {
                Click::Copy(t) => {
                    ctx.copy_text(t);
                    self.show_toast("copiado".into());
                }
                Click::Insert(cmd, run) => {
                    let idx = self.active;
                    self.run_ai_suggestion(idx, cmd.trim(), run);
                    if !run {
                        self.ctx
                            .memory_mut(|m| m.request_focus(super::editor::editor_id()));
                    }
                }
            }
        }
    }
}
