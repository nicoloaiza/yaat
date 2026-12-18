//! Ventana de configuración (⌘,): proveedor activo, keys y modelos.
//! Edita un borrador de `Config`; "Guardar y aplicar" lo persiste (keys al
//! Llavero en macOS) y lo activa al instante.

use eframe::egui::{self, RichText};
use std::sync::mpsc::{channel, Receiver};

use super::{YaatApp, EXIT_ERR, EXIT_OK};
use crate::config::{self, Config, ProviderKind};

pub(super) struct SettingsUi {
    pub open: bool,
    draft: Config,
    /// Mostrar las keys en claro (por defecto ocultas).
    reveal: bool,
    /// Modelos de Ollama: se piden en segundo plano (antes se pedían en el
    /// hilo de la UI y la ventana se congelaba si Ollama no respondía).
    ollama_models: Vec<String>,
    ollama_rx: Option<Receiver<Result<Vec<String>, String>>>,
    ollama_err: Option<String>,
    /// (ok, mensaje) del último guardado
    status: Option<(bool, String)>,
}

impl SettingsUi {
    pub fn closed() -> Self {
        Self {
            open: false,
            draft: Config::default(),
            reveal: false,
            ollama_models: Vec::new(),
            ollama_rx: None,
            ollama_err: None,
            status: None,
        }
    }
}

/// Campo de API key: oculto salvo que se pida verlo.
fn key_field(ui: &mut egui::Ui, value: &mut String, hint: &str, reveal: bool) {
    egui::TextEdit::singleline(value)
        .password(!reveal)
        .desired_width(f32::INFINITY)
        .hint_text(hint)
        .show(ui);
}

fn text_field(ui: &mut egui::Ui, value: &mut String, hint: &str) {
    egui::TextEdit::singleline(value)
        .desired_width(f32::INFINITY)
        .hint_text(hint)
        .show(ui);
}

fn small(ui: &mut egui::Ui, s: &str) {
    ui.label(RichText::new(s).size(10.5).weak());
}

impl YaatApp {
    /// Abre la ventana cargando la config ACTIVA ahora.
    pub(super) fn open_settings(&mut self) {
        let draft = config::get();
        let (tx, rx) = channel();
        let base = draft.ollama_url.clone();
        let notify = Self::notifier(&self.ctx);
        std::thread::spawn(move || {
            let _ = tx.send(crate::provider::ollama_models(&base));
            notify();
        });
        self.settings = SettingsUi {
            open: true,
            draft,
            reveal: false,
            ollama_models: Vec::new(),
            ollama_rx: Some(rx),
            ollama_err: None,
            status: None,
        };
    }

    pub(super) fn render_settings(&mut self, ctx: &egui::Context) {
        if !self.settings.open {
            return;
        }
        // respuesta de Ollama (no bloquea)
        if let Some(rx) = &self.settings.ollama_rx {
            if let Ok(r) = rx.try_recv() {
                match r {
                    Ok(models) => self.settings.ollama_models = models,
                    Err(e) => self.settings.ollama_err = Some(e),
                }
                self.settings.ollama_rx = None;
            }
        }

        let mut close = false;
        let mut save = false;
        let st = &mut self.settings;
        let keys_where = if cfg!(target_os = "macos") {
            "Las API keys se guardan en el Llavero de macOS"
        } else {
            "Las API keys se guardan en ~/.config/yaat/env (permisos 600)"
        };
        egui::Window::new("Configuración de yaat")
            .collapsible(false)
            .resizable(false)
            .min_width(480.0)
            .default_pos(ctx.screen_rect().center() - egui::vec2(260.0, 240.0))
            .show(ctx, |ui| {
                small(ui, &format!("Los cambios aplican al instante. {keys_where}."));
                ui.add_space(6.0);

                ui.label(RichText::new("Proveedor activo").strong());
                ui.horizontal(|ui| {
                    for p in ProviderKind::ALL {
                        if ui.selectable_label(st.draft.provider == p, p.label()).clicked() {
                            st.draft.provider = p;
                        }
                    }
                });
                ui.checkbox(&mut st.reveal, "mostrar keys");
                ui.add_space(6.0);

                egui::CollapsingHeader::new("Anthropic (Claude)")
                    .default_open(st.draft.provider == ProviderKind::Claude)
                    .show(ui, |ui| {
                        small(ui, "API key — la obtienes en console.anthropic.com");
                        key_field(ui, &mut st.draft.anthropic_key, "sk-ant-…", st.reveal);
                        small(ui, "Modelo");
                        text_field(ui, &mut st.draft.model_claude, config::DEFAULT_CLAUDE_MODEL);
                    });

                egui::CollapsingHeader::new("OpenAI")
                    .default_open(st.draft.provider == ProviderKind::OpenAI)
                    .show(ui, |ui| {
                        small(ui, "API key — platform.openai.com");
                        key_field(ui, &mut st.draft.openai_key, "sk-…", st.reveal);
                        small(ui, "Modelo (p. ej. gpt-…)");
                        text_field(ui, &mut st.draft.model_openai, "");
                    });

                egui::CollapsingHeader::new("OpenRouter")
                    .default_open(st.draft.provider == ProviderKind::OpenRouter)
                    .show(ui, |ui| {
                        small(
                            ui,
                            "API key — openrouter.ai · da acceso a cientos de modelos (DeepSeek, Gemini, Llama…)",
                        );
                        key_field(ui, &mut st.draft.openrouter_key, "sk-or-…", st.reveal);
                        small(ui, "Modelo (formato proveedor/modelo, p. ej. deepseek/deepseek-chat)");
                        text_field(ui, &mut st.draft.model_openrouter, "");
                    });

                egui::CollapsingHeader::new("Ollama (local)")
                    .default_open(st.draft.provider == ProviderKind::Ollama)
                    .show(ui, |ui| {
                        small(ui, "Sin key: corre en tu máquina. Modelo (vacío = automático):");
                        ui.horizontal(|ui| {
                            egui::TextEdit::singleline(&mut st.draft.model_ollama)
                                .desired_width(260.0)
                                .hint_text("automático")
                                .show(ui);
                            if !st.ollama_models.is_empty() {
                                egui::ComboBox::from_id_salt("ollama_models")
                                    .selected_text("instalados")
                                    .show_ui(ui, |ui| {
                                        for m in &st.ollama_models {
                                            ui.selectable_value(
                                                &mut st.draft.model_ollama,
                                                m.clone(),
                                                m,
                                            );
                                        }
                                    });
                            } else if st.ollama_rx.is_some() {
                                ui.spinner();
                            }
                        });
                        if let Some(e) = &st.ollama_err {
                            ui.label(RichText::new(e).size(10.5).color(EXIT_ERR));
                        }
                        small(ui, "URL base");
                        text_field(ui, &mut st.draft.ollama_url, config::DEFAULT_OLLAMA_URL);
                    });

                egui::CollapsingHeader::new("Terminal y agente")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.checkbox(
                            &mut st.draft.yaat_prompt,
                            "usar el prompt de yaat (> verde/rojo) en pestañas nuevas",
                        );
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("timeout por comando del agente").size(11.0));
                            ui.add(
                                egui::DragValue::new(&mut st.draft.agent_timeout)
                                    .range(5..=3600)
                                    .suffix(" s"),
                            );
                        });
                    });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Guardar y aplicar").clicked() {
                        save = true;
                    }
                    if ui.button("Cerrar (esc)").clicked() {
                        close = true;
                    }
                    if let Some((ok, msg)) = &st.status {
                        ui.label(
                            RichText::new(msg)
                                .size(11.0)
                                .color(if *ok { EXIT_OK } else { EXIT_ERR }),
                        );
                    }
                });
            });

        if save {
            let mut draft = self.settings.draft.clone();
            draft.ollama_url = draft.ollama_url.trim().trim_end_matches('/').to_string();
            if draft.ollama_url.is_empty() {
                draft.ollama_url = config::DEFAULT_OLLAMA_URL.into();
            }
            let res = config::save(draft);
            self.settings.status = Some(match res {
                Ok(msg) => (
                    true,
                    format!(
                        "{msg} — proveedor activo: {}",
                        config::get().provider.label()
                    ),
                ),
                Err(e) => (false, e),
            });
        }
        if close {
            self.settings.open = false;
        }
    }
}
