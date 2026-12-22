//! Ventana de configuración (⌘,): proveedor activo, keys y modelos.
//! Edita un borrador de `Config` que se ve en vivo (tema, fuente, opciones…);
//! "Guardar" lo persiste (keys al Llavero en macOS) y "Cancelar" (o esc)
//! vuelve a lo que había al abrir.

use eframe::egui::{self, RichText};
use std::sync::mpsc::{channel, Receiver};

use super::{YaatApp, EXIT_ERR, EXIT_OK};
use crate::config::{self, Config, ProviderKind};

pub(super) struct SettingsUi {
    pub open: bool,
    draft: Config,
    /// La configuración al abrir (o tras el último guardado): a esto vuelve
    /// Cancelar.
    original: Config,
    /// Lo último puesto en vista previa (para no reaplicar cada frame).
    previewed: Config,
    /// Acción a la que se le está grabando un atajo nuevo.
    pub capturing: Option<&'static str>,
    /// Aviso del último atajo grabado (p. ej. a quién se le quitó).
    key_note: Option<String>,
    /// Distribuciones guardadas (para elegir la de inicio).
    layouts: Vec<String>,
    /// Reglas globales del agente (borrador y lo que hay en disco).
    rules: String,
    rules_orig: String,
    /// Servidores MCP (se guardan al instante, no con Guardar).
    mcp: super::mcp_ui::McpUi,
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
            original: Config::default(),
            previewed: Config::default(),
            capturing: None,
            key_note: None,
            layouts: Vec::new(),
            rules: String::new(),
            rules_orig: String::new(),
            mcp: Default::default(),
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
            original: draft.clone(),
            previewed: draft.clone(),
            capturing: None,
            key_note: None,
            layouts: crate::layout::names(),
            rules: crate::rules::read_global(),
            rules_orig: crate::rules::read_global(),
            mcp: Default::default(),
            draft,
            reveal: false,
            ollama_models: Vec::new(),
            ollama_rx: Some(rx),
            ollama_err: None,
            status: None,
        };
    }

    /// Graba la tecla pulsada como atajo de la acción en espera. Devuelve
    /// true si la consumió.
    pub(super) fn capture_key(&mut self, key: egui::Key, m: &egui::Modifiers) -> bool {
        let Some(id) = self.settings.capturing else {
            return false;
        };
        if key == egui::Key::Escape {
            self.settings.capturing = None;
            self.settings.key_note = None;
            return true;
        }
        if !(m.command || m.ctrl) {
            self.settings.key_note = Some(format!(
                "el atajo necesita {} (las teclas sueltas son del shell)",
                crate::platform::MOD_LABEL.trim_end_matches('+')
            ));
            return true;
        }
        let chord = crate::keymap::Chord {
            shift: m.shift,
            alt: m.alt,
            key,
        };
        let mut km = crate::keymap::Keymap::from_overrides(&self.settings.draft.keys);
        let lost = km.assign(id, Some(chord));
        self.settings.draft.keys = km.to_overrides();
        self.settings.capturing = None;
        self.settings.key_note = lost.map(|o| {
            format!(
                "{} ya no tiene atajo: {} pasó a «{}»",
                crate::keymap::describe(o),
                chord.label(),
                crate::keymap::describe(id)
            )
        });
        true
    }

    /// Cierra la configuración descartando lo no guardado.
    pub(super) fn cancel_settings(&mut self) {
        if !self.settings.open {
            return;
        }
        self.settings.open = false;
        if self.settings.previewed != self.settings.original {
            config::preview(self.settings.original.clone());
        }
        self.ctx.request_repaint();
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
            .pivot(egui::Align2::CENTER_TOP)
            .default_pos(egui::pos2(ctx.screen_rect().center().x, ctx.screen_rect().top() + 40.0))
            .max_width(560.0)
            .show(ctx, |ui| {
                small(
                    ui,
                    &format!(
                        "Los cambios se ven al instante; Guardar los conserva y Cancelar los deshace. {keys_where}."
                    ),
                );
                ui.add_space(6.0);
                let scroll_h = (ctx.screen_rect().height() - 300.0).max(160.0);
                egui::ScrollArea::vertical()
                    .max_height(scroll_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {

                ui.label(RichText::new("Proveedor activo").strong());
                ui.horizontal_wrapped(|ui| {
                    for p in ProviderKind::ALL {
                        // ● = listo para usar, ○ = le falta algo (key, modelo, URL)
                        let mark = if st.draft.provider_issue(p).is_none() {
                            "●"
                        } else {
                            "○"
                        };
                        let text = format!("{mark} {}", p.label());
                        if ui.selectable_label(st.draft.provider == p, text).clicked() {
                            st.draft.provider = p;
                        }
                    }
                });
                if let Some(why) = st.draft.provider_issue(st.draft.provider) {
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 170, 60),
                        format!("⚠ {}: {why}", st.draft.provider.label()),
                    );
                }
                ui.checkbox(&mut st.reveal, "mostrar keys");
                ui.add_space(6.0);

                egui::CollapsingHeader::new("OrcaRouter (modelos gratuitos, por defecto)")
                    .default_open(st.draft.provider == ProviderKind::OrcaRouter)
                    .show(ui, |ui| {
                        small(
                            ui,
                            "API key — orcarouter.ai (gratis; empieza por sk-orca-). \
                             Tu cuenta gratuita permite 10 peticiones/min y 50/día.",
                        );
                        key_field(ui, &mut st.draft.orcarouter_key, "sk-orca-…", st.reveal);
                        small(
                            ui,
                            "Modelo — gratis si el id acaba en -free (p. ej. deepseek/deepseek-v4.1-flash-1214-free)",
                        );
                        text_field(
                            ui,
                            &mut st.draft.model_orcarouter,
                            config::DEFAULT_ORCAROUTER_MODEL,
                        );
                        small(ui, "Modelo del agente y /plan (vacío = el mismo)");
                        text_field(ui, &mut st.draft.agent_model_orcarouter, "el mismo");
                        small(ui, "Modelo de planificación (/plan; vacío = el del agente)");
                        text_field(ui, &mut st.draft.plan_model_orcarouter, "el del agente");
                        small(
                            ui,
                            "DeepSeek V4.1 Flash 1214 gratis: \
                             deepseek/deepseek-v4.1-flash-1214-free (el de por defecto). \
                             El «free» de OpenCode solo funciona dentro de OpenCode.",
                        );
                    });

                egui::CollapsingHeader::new("Anthropic (Claude)")
                    .default_open(st.draft.provider == ProviderKind::Claude)
                    .show(ui, |ui| {
                        small(ui, "API key — la obtienes en console.anthropic.com");
                        key_field(ui, &mut st.draft.anthropic_key, "sk-ant-…", st.reveal);
                        small(ui, "Modelo");
                        text_field(ui, &mut st.draft.model_claude, config::DEFAULT_CLAUDE_MODEL);
                        small(ui, "Modelo del agente y /plan (vacío = el mismo de arriba)");
                        text_field(ui, &mut st.draft.agent_model_claude, "el mismo");
                        small(ui, "Modelo de planificación (/plan; vacío = el del agente)");
                        text_field(ui, &mut st.draft.plan_model_claude, "el del agente");
                        small(
                            ui,
                            "Haiku es rápido y barato para IA inline y chat; Sonnet razona mejor \
                             en misiones de muchos pasos.",
                        );
                    });

                egui::CollapsingHeader::new("OpenAI")
                    .default_open(st.draft.provider == ProviderKind::OpenAI)
                    .show(ui, |ui| {
                        small(ui, "API key — platform.openai.com");
                        key_field(ui, &mut st.draft.openai_key, "sk-…", st.reveal);
                        small(ui, "Modelo (p. ej. gpt-…)");
                        text_field(ui, &mut st.draft.model_openai, "");
                        small(ui, "Modelo del agente y /plan (vacío = el mismo)");
                        text_field(ui, &mut st.draft.agent_model_openai, "el mismo");
                        small(ui, "Modelo de planificación (/plan; vacío = el del agente)");
                        text_field(ui, &mut st.draft.plan_model_openai, "el del agente");
                    });

                egui::CollapsingHeader::new("OpenRouter")
                    .default_open(st.draft.provider == ProviderKind::OpenRouter)
                    .show(ui, |ui| {
                        small(
                            ui,
                            "API key — openrouter.ai · cientos de modelos (DeepSeek, Gemini, Llama…). \
                             Los que acaban en :free son gratis (p. ej. z-ai/glm-5.3:free).",
                        );
                        key_field(ui, &mut st.draft.openrouter_key, "sk-or-…", st.reveal);
                        small(
                            ui,
                            "Modelo (formato proveedor/modelo, p. ej. deepseek/deepseek-v4.1-flash-1214)",
                        );
                        text_field(ui, &mut st.draft.model_openrouter, "");
                        small(ui, "Modelo del agente y /plan (vacío = el mismo)");
                        text_field(ui, &mut st.draft.agent_model_openrouter, "el mismo");
                        small(ui, "Modelo de planificación (/plan; vacío = el del agente)");
                        text_field(ui, &mut st.draft.plan_model_openrouter, "el del agente");
                    });

                egui::CollapsingHeader::new("Compatible OpenAI (URL propia)")
                    .default_open(st.draft.provider == ProviderKind::Custom)
                    .show(ui, |ui| {
                        small(
                            ui,
                            "Sirve para Groq, DeepSeek, Mistral, Together, LM Studio, vLLM… \
                             cualquier servicio con API estilo OpenAI.",
                        );
                        small(ui, "URL base (p. ej. https://api.groq.com/openai/v1)");
                        text_field(ui, &mut st.draft.custom_url, "https://…/v1");
                        small(ui, "API key (vacía si tu servidor no la pide)");
                        key_field(ui, &mut st.draft.custom_key, "sk-…", st.reveal);
                        small(ui, "Modelo");
                        text_field(ui, &mut st.draft.model_custom, "");
                        small(ui, "Modelo del agente y /plan (vacío = el mismo)");
                        text_field(ui, &mut st.draft.agent_model_custom, "el mismo");
                        small(ui, "Modelo de planificación (/plan; vacío = el del agente)");
                        text_field(ui, &mut st.draft.plan_model_custom, "el del agente");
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
                        small(ui, "Modelo del agente y /plan (vacío = el mismo)");
                        text_field(ui, &mut st.draft.agent_model_ollama, "el mismo");
                        small(ui, "Modelo de planificación (/plan; vacío = el del agente)");
                        text_field(ui, &mut st.draft.plan_model_ollama, "el del agente");
                        small(ui, "URL base");
                        text_field(ui, &mut st.draft.ollama_url, config::DEFAULT_OLLAMA_URL);
                    });

                egui::CollapsingHeader::new("Apariencia")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("tema").size(11.0));
                            let current = crate::theme::THEMES
                                .iter()
                                .find(|t| t.id == st.draft.theme)
                                .map(|t| t.name)
                                .unwrap_or("Yaat (oscuro)");
                            egui::ComboBox::from_id_salt("tema")
                                .selected_text(current)
                                .show_ui(ui, |ui| {
                                    for t in crate::theme::THEMES {
                                        ui.selectable_value(
                                            &mut st.draft.theme,
                                            t.id.to_string(),
                                            t.name,
                                        );
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("fuente").size(11.0));
                            let label = super::appearance::FONTS
                                .iter()
                                .find(|(id, _, _)| *id == st.draft.font)
                                .map(|(_, n, _)| n.to_string())
                                .unwrap_or_else(|| st.draft.font.clone());
                            egui::ComboBox::from_id_salt("fuente")
                                .selected_text(label)
                                .show_ui(ui, |ui| {
                                    for (id, name, _) in super::appearance::FONTS {
                                        let ok = *id == "hack"
                                            || super::appearance::font_bytes(id).is_some();
                                        let text = if ok {
                                            name.to_string()
                                        } else {
                                            format!("{name} (no instalada)")
                                        };
                                        ui.add_enabled_ui(ok, |ui| {
                                            ui.selectable_value(
                                                &mut st.draft.font,
                                                id.to_string(),
                                                text,
                                            );
                                        });
                                    }
                                });
                            ui.add(
                                egui::DragValue::new(&mut st.draft.font_size)
                                    .range(8.0..=32.0)
                                    .speed(0.25)
                                    .suffix(" pt"),
                            );
                        });
                        small(ui, "o la ruta a una fuente monoespaciada (.ttf, .otf, .ttc):");
                        let mut path = if st.draft.font.starts_with('/') || st.draft.font.starts_with('~') {
                            st.draft.font.clone()
                        } else {
                            String::new()
                        };
                        if egui::TextEdit::singleline(&mut path)
                            .desired_width(f32::INFINITY)
                            .hint_text("~/Library/Fonts/JetBrainsMono-Regular.ttf")
                            .show(ui)
                            .response
                            .changed()
                        {
                            st.draft.font = if path.trim().is_empty() {
                                "hack".into()
                            } else {
                                path.trim().to_string()
                            };
                        }
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("opacidad").size(11.0));
                            let mut pct = (st.draft.opacity * 100.0).round();
                            if ui
                                .add(egui::Slider::new(&mut pct, 50.0..=100.0).suffix(" %"))
                                .changed()
                            {
                                st.draft.opacity = pct / 100.0;
                            }
                        });
                        small(ui, "la transparencia se activa al reiniciar yaat");
                        ui.checkbox(&mut st.draft.compact, "modo compacto (menos espacio entre bloques)");
                        ui.checkbox(
                            &mut st.draft.input_bottom,
                            "prompt fijo abajo (la salida crece hacia arriba)",
                        );
                    });

                egui::CollapsingHeader::new("Edición")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.checkbox(&mut st.draft.copy_on_select, "copiar al seleccionar");
                        ui.checkbox(
                            &mut st.draft.autoclose,
                            "cerrar comillas, paréntesis y corchetes al escribirlos",
                        );
                    });

                egui::CollapsingHeader::new("Atajos")
                    .default_open(false)
                    .show(ui, |ui| {
                        small(
                            ui,
                            "«cambiar» y pulsa la combinación nueva (esc para no cambiarla). Si ya la usaba otra acción, se la quita.",
                        );
                        let mut km = crate::keymap::Keymap::from_overrides(&st.draft.keys);
                        let mut changed = false;
                        egui::Grid::new("atajos").num_columns(3).spacing([10.0, 3.0]).show(ui, |ui| {
                            for (id, desc, _, _) in crate::keymap::BINDABLE {
                                ui.label(RichText::new(*desc).size(12.0));
                                let txt = if st.capturing == Some(*id) {
                                    RichText::new("pulsa el atajo…").size(12.0).color(super::DOT)
                                } else {
                                    let l = km
                                        .get(id)
                                        .iter()
                                        .map(|c| c.label())
                                        .collect::<Vec<_>>()
                                        .join("  ·  ");
                                    if l.is_empty() {
                                        RichText::new("sin atajo").size(12.0).weak()
                                    } else {
                                        RichText::new(l).size(12.0).monospace()
                                    }
                                };
                                ui.label(txt);
                                ui.horizontal(|ui| {
                                    if ui.small_button("cambiar").clicked() {
                                        st.capturing = Some(*id);
                                        st.key_note = None;
                                    }
                                    if !km.get(id).is_empty() && ui.small_button("quitar").clicked() {
                                        km.assign(id, None);
                                        changed = true;
                                    }
                                    if km.get(id) != crate::keymap::defaults(id).as_slice()
                                        && ui.small_button("de fábrica").clicked()
                                    {
                                        for c in crate::keymap::defaults(id) {
                                            km.assign(id, Some(c));
                                        }
                                        if let Some((_, cs)) = km.binds.iter_mut().find(|(i, _)| i == id) {
                                            *cs = crate::keymap::defaults(id);
                                        }
                                        changed = true;
                                    }
                                });
                                ui.end_row();
                            }
                        });
                        if changed {
                            st.draft.keys = km.to_overrides();
                        }
                        if let Some(n) = &st.key_note {
                            ui.label(RichText::new(n).size(11.0).color(super::DOT));
                        }
                        if !st.draft.keys.is_empty() && ui.small_button("todos de fábrica").clicked() {
                            st.draft.keys.clear();
                            st.key_note = None;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Atajo global").size(12.0));
                            ui.add(
                                egui::TextEdit::singleline(&mut st.draft.global_hotkey)
                                    .hint_text("p. ej. ctrl+alt+space")
                                    .desired_width(180.0),
                            );
                        });
                        small(
                            ui,
                            "Funciona aunque yaat no esté al frente: lo trae, o lo esconde si ya lo está. \
                             Teclas: cmd, ctrl, alt (option), shift + una letra, número, space o `. Vacío = ninguno.",
                        );
                    });

                egui::CollapsingHeader::new("Pestañas al abrir")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.checkbox(
                            &mut st.draft.restore_session,
                            "volver a las pestañas y paneles de la última vez (por defecto)",
                        );
                        ui.add_enabled_ui(!st.draft.restore_session, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("o abrir la distribución").size(12.0));
                                let shown = if st.draft.startup_layout.is_empty() {
                                    "ninguna".to_string()
                                } else {
                                    st.draft.startup_layout.clone()
                                };
                                egui::ComboBox::from_id_salt("layout_inicio")
                                    .selected_text(shown)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut st.draft.startup_layout,
                                            String::new(),
                                            "ninguna",
                                        );
                                        for n in &st.layouts {
                                            ui.selectable_value(
                                                &mut st.draft.startup_layout,
                                                n.clone(),
                                                n,
                                            );
                                        }
                                    });
                            });
                        });
                        small(
                            ui,
                            "Las distribuciones se guardan desde la paleta (\"Guardar la distribución actual…\") en ~/.config/yaat/layouts.json; ahí puedes añadir un \"cmd\" por panel.",
                        );
                    });

                egui::CollapsingHeader::new("Reglas del agente")
                    .default_open(false)
                    .show(ui, |ui| {
                        small(
                            ui,
                            "Instrucciones que el agente, /plan y el chat siguen siempre (por ejemplo: «usa pnpm, no npm», «responde en español», «no hagas commits»). Además lee AGENTS.md o .yaat/rules.md del proyecto, desde la carpeta actual hasta la raíz del repo.",
                        );
                        ui.add(
                            egui::TextEdit::multiline(&mut st.rules)
                                .hint_text("una regla por línea…")
                                .desired_rows(5)
                                .desired_width(f32::INFINITY),
                        );
                        if let Some(p) = crate::rules::global_path() {
                            small(ui, &format!("se guarda en {}", crate::layout::tilde(&p.display().to_string())));
                        }
                    });

                egui::CollapsingHeader::new("Voz")
                    .default_open(false)
                    .show(ui, |ui| {
                        small(
                            ui,
                            "Dicta con el atajo de «Dictar» (por defecto ⌘⇧M / Ctrl+Mayús+M) o el botón del chat: el texto queda en tu prompt o en el chat para revisarlo antes de enviarlo.",
                        );
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("motor").size(12.0));
                            egui::ComboBox::from_id_salt("voz_motor")
                                .selected_text(if st.draft.voice_engine == "whisper-cpp" {
                                    "whisper.cpp (local)"
                                } else {
                                    "OpenAI (nube)"
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut st.draft.voice_engine, "openai".to_string(), "OpenAI (nube)");
                                    ui.selectable_value(
                                        &mut st.draft.voice_engine,
                                        "whisper-cpp".to_string(),
                                        "whisper.cpp (local)",
                                    );
                                });
                            ui.label(RichText::new("idioma").size(12.0));
                            ui.add(
                                egui::TextEdit::singleline(&mut st.draft.voice_lang)
                                    .hint_text("auto")
                                    .desired_width(40.0),
                            );
                        });
                        if st.draft.voice_engine == "whisper-cpp" {
                            text_field(ui, &mut st.draft.whisper_model, "~/modelos/ggml-base.bin");
                            small(
                                ui,
                                "Sin red: necesita whisper-cli (en macOS: brew install whisper-cpp) y un modelo ggml descargado.",
                            );
                        } else {
                            text_field(ui, &mut st.draft.voice_model, "gpt-transcribe");
                            small(ui, "Usa tu OPENAI_API_KEY (sección OpenAI). El audio se manda a OpenAI para transcribirlo.");
                        }
                        ui.checkbox(
                            &mut st.draft.voice_speak,
                            "leer en voz alta las respuestas del chat y el resultado del agente",
                        );
                        if cfg!(target_os = "macos") {
                            small(
                                ui,
                                "La primera vez macOS pide permiso para el micrófono (Ajustes del Sistema, Privacidad y seguridad, Micrófono).",
                            );
                        }
                    });

                egui::CollapsingHeader::new("MCP (servidores para el agente)")
                    .default_open(false)
                    .show(ui, |ui| st.mcp.show(ui));

                egui::CollapsingHeader::new("Terminal y agente")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.checkbox(
                            &mut st.draft.yaat_prompt,
                            "usar el prompt de yaat (> verde/rojo) en pestañas nuevas",
                        );
                        ui.checkbox(
                            &mut st.draft.ssh_integration,
                            "bloques también en sesiones ssh (pestañas nuevas)",
                        );
                        ui.checkbox(
                            &mut st.draft.agent_auto,
                            "agente en modo automático (por defecto): crea, edita y explora sin pedir; solo pregunta antes de borrar",
                        );
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("timeout por comando del agente").size(11.0));
                            ui.add(
                                egui::DragValue::new(&mut st.draft.agent_timeout)
                                    .range(5..=3600)
                                    .suffix(" s"),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("subagentes de análisis en paralelo").size(11.0),
                            );
                            ui.add(
                                egui::DragValue::new(&mut st.draft.subagent_concurrency)
                                    .range(1..=8),
                            )
                            .on_hover_text(
                                "cuántos subagentes de solo lectura puede lanzar delegate_analysis a la vez (con Ollama local, 1–2)",
                            );
                        });
                        ui.checkbox(
                            &mut st.draft.proactive,
                            "sugerencias proactivas de IA tras cada comando",
                        )
                        .on_hover_text(
                            "pide al modelo un próximo comando útil tras terminar cada comando (gasta una petición; se acepta con → o ⌃E)",
                        );
                        ui.label(RichText::new("agentes externos (se les añade el prompt)").size(11.0));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Claude Code").size(11.0));
                            ui.add(
                                egui::TextEdit::singleline(&mut st.draft.claude_code_cmd)
                                    .hint_text("claude -p")
                                    .desired_width(180.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Codex").size(11.0));
                            ui.add(
                                egui::TextEdit::singleline(&mut st.draft.codex_cmd)
                                    .hint_text("codex exec")
                                    .desired_width(180.0),
                            );
                        });
                    });

                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let dirty = st.draft != st.original || st.rules != st.rules_orig;
                    if ui
                        .add_enabled(dirty, egui::Button::new("Guardar"))
                        .clicked()
                    {
                        save = true;
                    }
                    if ui
                        .button(if dirty { "Cancelar (esc)" } else { "Cerrar (esc)" })
                        .clicked()
                    {
                        close = true;
                    }
                    if dirty {
                        ui.label(RichText::new("sin guardar").size(11.0).color(super::DOT));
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

        // vista previa en vivo de lo que cambió en el borrador
        if !save && !close && self.settings.draft != self.settings.previewed {
            self.settings.previewed = self.settings.draft.clone();
            config::preview(self.settings.draft.clone());
            self.settings.status = None;
            ctx.request_repaint();
        }
        if save {
            let mut draft = self.settings.draft.clone();
            draft.ollama_url = draft.ollama_url.trim().trim_end_matches('/').to_string();
            if draft.ollama_url.is_empty() {
                draft.ollama_url = config::DEFAULT_OLLAMA_URL.into();
            }
            self.settings.draft = draft.clone();
            let mut res = config::save(draft.clone());
            if res.is_ok() && self.settings.rules != self.settings.rules_orig {
                match crate::rules::write_global(&self.settings.rules) {
                    Ok(()) => self.settings.rules_orig = self.settings.rules.clone(),
                    Err(e) => res = Err(format!("no se pudieron guardar las reglas: {e}")),
                }
            }
            if res.is_ok() {
                self.settings.original = draft.clone();
                self.settings.previewed = draft;
            }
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
            self.cancel_settings();
        }
    }
}
