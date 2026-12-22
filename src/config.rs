//! Config de yaat: un `Config` tipado en memoria (sin `std::env::set_var`,
//! que es `unsafe` en Rust 2024 por las carreras con los hilos que leen el
//! entorno) y persistencia en `~/.config/yaat/env` (permisos 0600).
//!
//! Las API keys en macOS viven en el Llavero (servicio "yaat"), no en el
//! archivo. En Linux van al archivo con permisos 0600.
//!
//! Prioridad al cargar: variables de entorno > archivo/Llavero > defaults.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    OrcaRouter,
    Ollama,
    Claude,
    OpenAI,
    OpenRouter,
    /// Cualquier servidor compatible con la API de OpenAI (Groq, DeepSeek,
    /// Mistral, Together, LM Studio, vLLM…): URL, key y modelo a elección.
    Custom,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 6] = [
        ProviderKind::OrcaRouter,
        ProviderKind::Ollama,
        ProviderKind::Claude,
        ProviderKind::OpenAI,
        ProviderKind::OpenRouter,
        ProviderKind::Custom,
    ];

    pub fn id(self) -> &'static str {
        match self {
            ProviderKind::OrcaRouter => "orcarouter",
            ProviderKind::Ollama => "ollama",
            ProviderKind::Claude => "claude",
            ProviderKind::OpenAI => "openai",
            ProviderKind::OpenRouter => "openrouter",
            ProviderKind::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::OrcaRouter => "OrcaRouter (gratis)",
            ProviderKind::Ollama => "Ollama (local)",
            ProviderKind::Claude => "Claude",
            ProviderKind::OpenAI => "OpenAI",
            ProviderKind::OpenRouter => "OpenRouter",
            ProviderKind::Custom => "Compatible OpenAI (URL propia)",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "orcarouter" | "orca" => Some(ProviderKind::OrcaRouter),
            "ollama" => Some(ProviderKind::Ollama),
            "claude" | "anthropic" => Some(ProviderKind::Claude),
            "openai" => Some(ProviderKind::OpenAI),
            "openrouter" => Some(ProviderKind::OpenRouter),
            "custom" | "compat" | "openai-compat" => Some(ProviderKind::Custom),
            _ => None,
        }
    }
}

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
/// DeepSeek V4.1 Flash 1214 en el nivel gratuito de OrcaRouter ($0, con
/// límites de peticiones). Es el modelo por defecto de yaat.
pub const DEFAULT_ORCAROUTER_MODEL: &str = "deepseek/deepseek-v4.1-flash-1214-free";
pub const DEFAULT_CLAUDE_MODEL: &str = "claude-haiku-5-5";
/// Modelo de las misiones del agente y de /plan con Claude: más pasos y más
/// razonamiento que el one-shot, así que por defecto un modelo mayor.
pub const DEFAULT_CLAUDE_AGENT_MODEL: &str = "claude-sonnet-5-5";
/// El default anterior: una config guardada con él (y sin modelo del
/// agente, que aún no existía) pasa a Haiku + Sonnet para el agente.
const OLD_DEFAULT_CLAUDE_MODEL: &str = "claude-sonnet-5-5";
pub const DEFAULT_AGENT_TIMEOUT: u64 = 120;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub provider: ProviderKind,
    pub model_claude: String,
    /// Modelo de las misiones del agente y /plan por proveedor ("" = el mismo
    /// que el resto).
    pub agent_model_claude: String,
    pub agent_model_openai: String,
    pub agent_model_openrouter: String,
    pub agent_model_custom: String,
    pub agent_model_orcarouter: String,
    pub agent_model_ollama: String,
    pub plan_model_claude: String,
    pub plan_model_openai: String,
    pub plan_model_openrouter: String,
    pub plan_model_custom: String,
    pub plan_model_orcarouter: String,
    pub plan_model_ollama: String,
    pub model_openai: String,
    pub model_openrouter: String,
    pub model_custom: String,
    /// Base de la API del proveedor personalizado (p. ej. https://api.groq.com/openai/v1).
    pub custom_url: String,
    pub model_orcarouter: String,
    /// Vacío = autodetectar el primer modelo instalado.
    pub model_ollama: String,
    pub ollama_url: String,
    pub anthropic_key: String,
    pub openai_key: String,
    pub openrouter_key: String,
    pub custom_key: String,
    pub orcarouter_key: String,
    /// USD por millón de tokens. None = default del proveedor.
    pub price_in: Option<f64>,
    pub price_out: Option<f64>,
    /// Usar el prompt propio de yaat ("> " verde/rojo) en vez del tuyo.
    pub yaat_prompt: bool,
    /// Segundos máximos por comando del agente.
    pub agent_timeout: u64,
    /// Modo automático del agente: crea, edita y explora sin pedir
    /// aprobación; solo pregunta antes de borrar archivos.
    pub agent_auto: bool,
    /// Subagentes de solo lectura que pueden analizar archivos a la vez.
    pub subagent_concurrency: usize,
    /// Sugerencias proactivas de IA tras cada comando (gasta una petición).
    pub proactive: bool,
    /// Prefijo de comando para orquestar Claude Code (se le añade el prompt).
    pub claude_code_cmd: String,
    /// Prefijo de comando para orquestar Codex (se le añade el prompt).
    pub codex_cmd: String,
    /// `ssh host` instala la integración de yaat en el servidor.
    pub ssh_integration: bool,
    // ---- apariencia
    /// Tema (id de `theme::THEMES`).
    pub theme: String,
    /// Fuente: "hack" (integrada), "menlo", "sfmono", "monaco" o una ruta.
    pub font: String,
    pub font_size: f32,
    /// Opacidad del fondo (0.5–1.0). Menos de 1 requiere reiniciar la app.
    pub opacity: f32,
    /// Menos espacio entre bloques.
    pub compact: bool,
    /// El prompt se queda abajo aunque haya poca salida.
    pub input_bottom: bool,
    // ---- edición
    /// Copiar al soltar una selección.
    pub copy_on_select: bool,
    /// Cerrar comillas, paréntesis y corchetes al escribirlos.
    pub autoclose: bool,
    // ---- atajos y distribuciones
    /// Atajos cambiados por el usuario ("find=cmd+g; palette=none"); ver
    /// `keymap`.
    pub keys: String,
    /// Al abrir, volver a las pestañas y paneles de la última vez.
    pub restore_session: bool,
    /// Distribución guardada que se abre al arrancar ("" = ninguna).
    pub startup_layout: String,
    // ---- voz
    /// "openai" o "whisper-cpp".
    pub voice_engine: String,
    /// Modelo de OpenAI ("" = gpt-transcribe).
    pub voice_model: String,
    /// Ruta al modelo de whisper.cpp (ggml-*.bin).
    pub whisper_model: String,
    /// Idioma del dictado (ISO-639-1, "" = automático).
    pub voice_lang: String,
    /// Leer en voz alta las respuestas del chat y el final del agente.
    pub voice_speak: bool,
    // ---- biblioteca
    /// Carpeta compartida con el equipo (repo git, Dropbox, iCloud…).
    pub team_dir: String,
    // ---- ventanas
    /// Atajo global del sistema que trae u oculta yaat ("" = ninguno),
    /// p. ej. "ctrl+alt+space".
    pub global_hotkey: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: ProviderKind::OrcaRouter,
            model_claude: DEFAULT_CLAUDE_MODEL.into(),
            agent_model_claude: DEFAULT_CLAUDE_AGENT_MODEL.into(),
            agent_model_openai: String::new(),
            agent_model_openrouter: String::new(),
            agent_model_custom: String::new(),
            agent_model_orcarouter: String::new(),
            agent_model_ollama: String::new(),
            plan_model_claude: String::new(),
            plan_model_openai: String::new(),
            plan_model_openrouter: String::new(),
            plan_model_custom: String::new(),
            plan_model_orcarouter: String::new(),
            plan_model_ollama: String::new(),
            model_openai: String::new(),
            model_openrouter: String::new(),
            model_custom: String::new(),
            custom_url: String::new(),
            model_orcarouter: DEFAULT_ORCAROUTER_MODEL.into(),
            model_ollama: String::new(),
            ollama_url: DEFAULT_OLLAMA_URL.into(),
            anthropic_key: String::new(),
            openai_key: String::new(),
            openrouter_key: String::new(),
            custom_key: String::new(),
            orcarouter_key: String::new(),
            price_in: None,
            price_out: None,
            yaat_prompt: true,
            agent_timeout: DEFAULT_AGENT_TIMEOUT,
            subagent_concurrency: 2,
            proactive: false,
            claude_code_cmd: "claude -p".into(),
            codex_cmd: "codex exec".into(),
            ssh_integration: true,
            agent_auto: true,
            theme: "yaat".into(),
            font: "hack".into(),
            font_size: 14.0,
            opacity: 1.0,
            compact: false,
            input_bottom: false,
            copy_on_select: true,
            autoclose: true,
            keys: String::new(),
            restore_session: true,
            startup_layout: String::new(),
            voice_engine: "openai".into(),
            voice_model: String::new(),
            whisper_model: String::new(),
            voice_lang: "es".into(),
            voice_speak: false,
            team_dir: String::new(),
            global_hotkey: String::new(),
        }
    }
}

impl Config {
    /// Modelo del proveedor activo (puede estar vacío).
    pub fn active_model(&self) -> &str {
        match self.provider {
            ProviderKind::OrcaRouter => &self.model_orcarouter,
            ProviderKind::Ollama => &self.model_ollama,
            ProviderKind::Claude => &self.model_claude,
            ProviderKind::OpenAI => &self.model_openai,
            ProviderKind::OpenRouter => &self.model_openrouter,
            ProviderKind::Custom => &self.model_custom,
        }
    }

    /// ¿Qué falta para que el proveedor `p` funcione? None = listo.
    pub fn provider_issue(&self, p: ProviderKind) -> Option<&'static str> {
        let (key, model) = match p {
            ProviderKind::OrcaRouter => (&self.orcarouter_key, &self.model_orcarouter),
            ProviderKind::Ollama => return None,
            ProviderKind::Claude => (&self.anthropic_key, &self.model_claude),
            ProviderKind::OpenAI => (&self.openai_key, &self.model_openai),
            ProviderKind::OpenRouter => (&self.openrouter_key, &self.model_openrouter),
            ProviderKind::Custom => {
                if self.custom_url.trim().is_empty() {
                    return Some("falta la URL base de la API");
                }
                if !self.custom_url.trim().starts_with("http") {
                    return Some("la URL debe empezar por http:// o https://");
                }
                if self.model_custom.trim().is_empty() {
                    return Some("falta el modelo");
                }
                return None;
            }
        };
        if key.trim().is_empty() {
            Some("falta la API key")
        } else if model.trim().is_empty() {
            Some("falta el modelo")
        } else {
            None
        }
    }

    /// Modelo del agente del proveedor activo ("" = el mismo de siempre).
    pub fn active_agent_model(&self) -> &str {
        match self.provider {
            ProviderKind::OrcaRouter => &self.agent_model_orcarouter,
            ProviderKind::Ollama => &self.agent_model_ollama,
            ProviderKind::Claude => &self.agent_model_claude,
            ProviderKind::OpenAI => &self.agent_model_openai,
            ProviderKind::OpenRouter => &self.agent_model_openrouter,
            ProviderKind::Custom => &self.agent_model_custom,
        }
    }

    /// Modelo de planificación del proveedor activo ("" = el del agente).
    pub fn active_plan_model(&self) -> &str {
        match self.provider {
            ProviderKind::OrcaRouter => &self.plan_model_orcarouter,
            ProviderKind::Ollama => &self.plan_model_ollama,
            ProviderKind::Claude => &self.plan_model_claude,
            ProviderKind::OpenAI => &self.plan_model_openai,
            ProviderKind::OpenRouter => &self.plan_model_openrouter,
            ProviderKind::Custom => &self.plan_model_custom,
        }
    }

    /// La config de /plan: la del agente, con el modelo de planificación en
    /// lugar del del agente si hay uno (p. ej. un modelo de razonamiento
    /// para planear y otro de código para ejecutar).
    pub fn for_plan(&self) -> Config {
        let mut c = self.for_agent();
        let pick = |plan: &str, model: &mut String| {
            if !plan.trim().is_empty() {
                *model = plan.trim().to_string();
            }
        };
        pick(&self.plan_model_claude, &mut c.model_claude);
        pick(&self.plan_model_openai, &mut c.model_openai);
        pick(&self.plan_model_openrouter, &mut c.model_openrouter);
        pick(&self.plan_model_custom, &mut c.model_custom);
        pick(&self.plan_model_orcarouter, &mut c.model_orcarouter);
        pick(&self.plan_model_ollama, &mut c.model_ollama);
        c
    }

    /// La config que usan las misiones del agente y /plan: igual, con el
    /// modelo del agente en lugar del normal si hay uno.
    pub fn for_agent(&self) -> Config {
        let mut c = self.clone();
        let pick = |agent: &str, normal: &mut String| {
            if !agent.trim().is_empty() {
                *normal = agent.trim().to_string();
            }
        };
        pick(&self.agent_model_claude, &mut c.model_claude);
        pick(&self.agent_model_openai, &mut c.model_openai);
        pick(&self.agent_model_openrouter, &mut c.model_openrouter);
        pick(&self.agent_model_custom, &mut c.model_custom);
        pick(&self.agent_model_orcarouter, &mut c.model_orcarouter);
        pick(&self.agent_model_ollama, &mut c.model_ollama);
        c
    }

    /// Las API keys configuradas (para redactarlas de todo lo que va al LLM).
    pub fn secrets(&self) -> Vec<String> {
        [
            &self.anthropic_key,
            &self.openai_key,
            &self.openrouter_key,
            &self.orcarouter_key,
            &self.custom_key,
        ]
        .into_iter()
        .filter(|k| !k.is_empty())
        .cloned()
        .collect()
    }

    /// Aplica un mapa KEY=VALUE (archivo o entorno) sobre la config.
    fn apply_map(&mut self, m: &BTreeMap<String, String>) {
        let get = |k: &str| m.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
        if let Some(p) = get("YAAT_PROVIDER").and_then(ProviderKind::parse) {
            self.provider = p;
        }
        // Compatibilidad: YAAT_MODEL (versión anterior) = modelo del activo.
        if let Some(v) = get("YAAT_MODEL") {
            match self.provider {
                ProviderKind::OrcaRouter => self.model_orcarouter = v.into(),
                ProviderKind::Ollama => self.model_ollama = v.into(),
                ProviderKind::Claude => self.model_claude = v.into(),
                ProviderKind::OpenAI => self.model_openai = v.into(),
                ProviderKind::OpenRouter => self.model_openrouter = v.into(),
                ProviderKind::Custom => self.model_custom = v.into(),
            }
        }
        if let Some(v) = get("YAAT_MODEL_CLAUDE") {
            self.model_claude = v.into();
        }
        // modelos del agente: la clave presente aunque vacía cuenta (vacío =
        // el mismo modelo), así se puede quitar el Sonnet de fábrica
        let raw = |k: &str| m.get(k).map(|v| v.trim().to_string());
        match raw("YAAT_AGENT_MODEL_CLAUDE") {
            Some(v) => self.agent_model_claude = v,
            // config de antes del modelo del agente con el viejo default:
            // Haiku para lo rápido y Sonnet para las misiones
            None if self.model_claude == OLD_DEFAULT_CLAUDE_MODEL
                && m.contains_key("YAAT_MODEL_CLAUDE") =>
            {
                self.model_claude = DEFAULT_CLAUDE_MODEL.into();
                self.agent_model_claude = DEFAULT_CLAUDE_AGENT_MODEL.into();
            }
            None => {}
        }
        if let Some(v) = raw("YAAT_AGENT_MODEL_OPENAI") {
            self.agent_model_openai = v;
        }
        if let Some(v) = raw("YAAT_AGENT_MODEL_CUSTOM") {
            self.agent_model_custom = v;
        }
        if let Some(v) = raw("YAAT_AGENT_MODEL_OPENROUTER") {
            self.agent_model_openrouter = v;
        }
        if let Some(v) = raw("YAAT_AGENT_MODEL_ORCAROUTER") {
            self.agent_model_orcarouter = v;
        }
        if let Some(v) = raw("YAAT_AGENT_MODEL_OLLAMA") {
            self.agent_model_ollama = v;
        }
        if let Some(v) = raw("YAAT_PLAN_MODEL_CLAUDE") {
            self.plan_model_claude = v;
        }
        if let Some(v) = raw("YAAT_PLAN_MODEL_OPENAI") {
            self.plan_model_openai = v;
        }
        if let Some(v) = raw("YAAT_PLAN_MODEL_OPENROUTER") {
            self.plan_model_openrouter = v;
        }
        if let Some(v) = raw("YAAT_PLAN_MODEL_CUSTOM") {
            self.plan_model_custom = v;
        }
        if let Some(v) = raw("YAAT_PLAN_MODEL_ORCAROUTER") {
            self.plan_model_orcarouter = v;
        }
        if let Some(v) = raw("YAAT_PLAN_MODEL_OLLAMA") {
            self.plan_model_ollama = v;
        }
        if let Some(v) = get("YAAT_MODEL_OPENAI") {
            self.model_openai = v.into();
        }
        if let Some(v) = get("YAAT_MODEL_CUSTOM") {
            self.model_custom = v.into();
        }
        if let Some(v) = get("YAAT_CUSTOM_URL") {
            self.custom_url = v.into();
        }
        if let Some(v) = get("YAAT_MODEL_OPENROUTER") {
            self.model_openrouter = v.into();
        }
        if let Some(v) = get("YAAT_MODEL_ORCAROUTER") {
            self.model_orcarouter = v.into();
        }
        if let Some(v) = get("YAAT_MODEL_OLLAMA") {
            self.model_ollama = v.into();
        }
        if let Some(v) = get("YAAT_OLLAMA_URL") {
            self.ollama_url = v.into();
        }
        if let Some(v) = get("ANTHROPIC_API_KEY") {
            self.anthropic_key = v.into();
        }
        if let Some(v) = get("OPENAI_API_KEY") {
            self.openai_key = v.into();
        }
        if let Some(v) = get("CUSTOM_API_KEY") {
            self.custom_key = v.into();
        }
        if let Some(v) = get("OPENROUTER_API_KEY") {
            self.openrouter_key = v.into();
        }
        if let Some(v) = get("ORCAROUTER_API_KEY") {
            self.orcarouter_key = v.into();
        }
        if let Some(v) = get("YAAT_PRICE_IN").and_then(|v| v.parse().ok()) {
            self.price_in = Some(v);
        }
        if let Some(v) = get("YAAT_PRICE_OUT").and_then(|v| v.parse().ok()) {
            self.price_out = Some(v);
        }
        if let Some(v) = get("YAAT_PROMPT") {
            self.yaat_prompt = !matches!(v, "0" | "false" | "no" | "off");
        }
        if let Some(v) = get("YAAT_AGENT_TIMEOUT").and_then(|v| v.parse().ok()) {
            self.agent_timeout = v;
        }
        if let Some(v) = get("YAAT_SUBAGENT_CONCURRENCY").and_then(|v| v.parse::<usize>().ok()) {
            self.subagent_concurrency = v.clamp(1, 8);
        }
        if let Some(v) = get("YAAT_PROACTIVE") {
            self.proactive = !matches!(v, "0" | "false" | "no" | "off");
        }
        if let Some(v) = get("YAAT_CLAUDE_CODE_CMD") {
            if !v.trim().is_empty() {
                self.claude_code_cmd = v.into();
            }
        }
        if let Some(v) = get("YAAT_CODEX_CMD") {
            if !v.trim().is_empty() {
                self.codex_cmd = v.into();
            }
        }
        let flag = |v: &str| !matches!(v, "0" | "false" | "no" | "off");
        if let Some(v) = get("YAAT_AGENT_AUTO") {
            self.agent_auto = !matches!(v, "0" | "false" | "no" | "off" | "");
        }
        if let Some(v) = get("YAAT_SSH") {
            self.ssh_integration = flag(v);
        }
        if let Some(v) = get("YAAT_THEME") {
            self.theme = v.into();
        }
        if let Some(v) = get("YAAT_FONT") {
            self.font = v.into();
        }
        if let Some(v) = get("YAAT_FONT_SIZE").and_then(|v| v.parse::<f32>().ok()) {
            self.font_size = v.clamp(8.0, 32.0);
        }
        if let Some(v) = get("YAAT_OPACITY").and_then(|v| v.parse::<f32>().ok()) {
            self.opacity = v.clamp(0.5, 1.0);
        }
        if let Some(v) = get("YAAT_COMPACT") {
            self.compact = flag(v);
        }
        if let Some(v) = get("YAAT_INPUT_BOTTOM") {
            self.input_bottom = flag(v);
        }
        if let Some(v) = get("YAAT_COPY_ON_SELECT") {
            self.copy_on_select = flag(v);
        }
        if let Some(v) = get("YAAT_AUTOCLOSE") {
            self.autoclose = flag(v);
        }
        if let Some(v) = get("YAAT_KEYS") {
            self.keys = v.into();
        }
        if let Some(v) = get("YAAT_RESTORE") {
            self.restore_session = flag(v);
        }
        if let Some(v) = get("YAAT_LAYOUT") {
            self.startup_layout = v.into();
        }
        if let Some(v) = get("YAAT_VOICE_ENGINE") {
            self.voice_engine = v.into();
        }
        if let Some(v) = get("YAAT_VOICE_MODEL") {
            self.voice_model = v.into();
        }
        if let Some(v) = get("YAAT_WHISPER_MODEL") {
            self.whisper_model = v.into();
        }
        if let Some(v) = get("YAAT_VOICE_LANG") {
            self.voice_lang = if v == "auto" { String::new() } else { v.into() };
        }
        if let Some(v) = get("YAAT_VOICE_SPEAK") {
            self.voice_speak = flag(v);
        }
        if let Some(v) = get("YAAT_TEAM_DIR") {
            self.team_dir = v.into();
        }
        if let Some(v) = get("YAAT_GLOBAL_HOTKEY") {
            self.global_hotkey = v.into();
        }
    }

    /// Mapa a persistir. Las keys solo se incluyen si `with_keys`.
    fn to_map(&self, with_keys: bool) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        let mut put = |k: &str, v: &str| {
            if !v.is_empty() {
                m.insert(k.to_string(), v.to_string());
            }
        };
        put("YAAT_PROVIDER", self.provider.id());
        put("YAAT_MODEL_CLAUDE", &self.model_claude);
        put("YAAT_MODEL_OPENAI", &self.model_openai);
        put("YAAT_MODEL_OPENROUTER", &self.model_openrouter);
        put("YAAT_MODEL_CUSTOM", &self.model_custom);
        put("YAAT_CUSTOM_URL", &self.custom_url);
        put("YAAT_MODEL_ORCAROUTER", &self.model_orcarouter);
        put("YAAT_MODEL_OLLAMA", &self.model_ollama);
        if self.ollama_url != DEFAULT_OLLAMA_URL {
            put("YAAT_OLLAMA_URL", &self.ollama_url);
        }
        if let Some(p) = self.price_in {
            put("YAAT_PRICE_IN", &p.to_string());
        }
        if let Some(p) = self.price_out {
            put("YAAT_PRICE_OUT", &p.to_string());
        }
        if !self.yaat_prompt {
            put("YAAT_PROMPT", "0");
        }
        if !self.agent_auto {
            put("YAAT_AGENT_AUTO", "0");
        }
        if !self.ssh_integration {
            put("YAAT_SSH", "0");
        }
        if self.theme != "yaat" {
            put("YAAT_THEME", &self.theme);
        }
        if self.font != "hack" {
            put("YAAT_FONT", &self.font);
        }
        if (self.font_size - 14.0).abs() > 0.01 {
            put("YAAT_FONT_SIZE", &self.font_size.to_string());
        }
        if self.opacity < 0.999 {
            put("YAAT_OPACITY", &format!("{:.2}", self.opacity));
        }
        let b = |v: bool| if v { "1" } else { "0" };
        if self.compact {
            put("YAAT_COMPACT", "1");
        }
        if self.input_bottom {
            put("YAAT_INPUT_BOTTOM", "1");
        }
        if !self.copy_on_select {
            put("YAAT_COPY_ON_SELECT", "0");
        }
        if !self.autoclose {
            put("YAAT_AUTOCLOSE", b(false));
        }
        if !self.keys.trim().is_empty() {
            put("YAAT_KEYS", self.keys.trim());
        }
        if !self.restore_session {
            put("YAAT_RESTORE", "0");
        }
        if !self.startup_layout.trim().is_empty() {
            put("YAAT_LAYOUT", self.startup_layout.trim());
        }
        if self.voice_engine != "openai" {
            put("YAAT_VOICE_ENGINE", &self.voice_engine);
        }
        if !self.voice_model.trim().is_empty() {
            put("YAAT_VOICE_MODEL", self.voice_model.trim());
        }
        if !self.whisper_model.trim().is_empty() {
            put("YAAT_WHISPER_MODEL", self.whisper_model.trim());
        }
        if self.voice_lang != "es" {
            put(
                "YAAT_VOICE_LANG",
                if self.voice_lang.is_empty() {
                    "auto"
                } else {
                    &self.voice_lang
                },
            );
        }
        if self.voice_speak {
            put("YAAT_VOICE_SPEAK", "1");
        }
        if !self.team_dir.trim().is_empty() {
            put("YAAT_TEAM_DIR", self.team_dir.trim());
        }
        if !self.global_hotkey.trim().is_empty() {
            put("YAAT_GLOBAL_HOTKEY", self.global_hotkey.trim());
        }
        if self.agent_timeout != DEFAULT_AGENT_TIMEOUT {
            put("YAAT_AGENT_TIMEOUT", &self.agent_timeout.to_string());
        }
        if self.subagent_concurrency != 2 {
            put(
                "YAAT_SUBAGENT_CONCURRENCY",
                &self.subagent_concurrency.clamp(1, 8).to_string(),
            );
        }
        if self.proactive {
            put("YAAT_PROACTIVE", "1");
        }
        if self.claude_code_cmd.trim() != "claude -p" && !self.claude_code_cmd.trim().is_empty() {
            put("YAAT_CLAUDE_CODE_CMD", self.claude_code_cmd.trim());
        }
        if self.codex_cmd.trim() != "codex exec" && !self.codex_cmd.trim().is_empty() {
            put("YAAT_CODEX_CMD", self.codex_cmd.trim());
        }
        if with_keys {
            put("ANTHROPIC_API_KEY", &self.anthropic_key);
            put("OPENAI_API_KEY", &self.openai_key);
            put("OPENROUTER_API_KEY", &self.openrouter_key);
            put("CUSTOM_API_KEY", &self.custom_key);
            put("ORCAROUTER_API_KEY", &self.orcarouter_key);
        }
        // siempre, aunque esté vacío (vacío = el mismo modelo)
        m.insert(
            "YAAT_AGENT_MODEL_CLAUDE".into(),
            self.agent_model_claude.trim().into(),
        );
        for (k, v) in [
            ("YAAT_AGENT_MODEL_OPENAI", &self.agent_model_openai),
            ("YAAT_AGENT_MODEL_OPENROUTER", &self.agent_model_openrouter),
            ("YAAT_AGENT_MODEL_CUSTOM", &self.agent_model_custom),
            ("YAAT_AGENT_MODEL_ORCAROUTER", &self.agent_model_orcarouter),
            ("YAAT_AGENT_MODEL_OLLAMA", &self.agent_model_ollama),
        ] {
            if !v.trim().is_empty() {
                m.insert(k.into(), v.trim().into());
            }
        }
        for (k, v) in [
            ("YAAT_PLAN_MODEL_CLAUDE", &self.plan_model_claude),
            ("YAAT_PLAN_MODEL_OPENAI", &self.plan_model_openai),
            ("YAAT_PLAN_MODEL_OPENROUTER", &self.plan_model_openrouter),
            ("YAAT_PLAN_MODEL_CUSTOM", &self.plan_model_custom),
            ("YAAT_PLAN_MODEL_ORCAROUTER", &self.plan_model_orcarouter),
            ("YAAT_PLAN_MODEL_OLLAMA", &self.plan_model_ollama),
        ] {
            if !v.trim().is_empty() {
                m.insert(k.into(), v.trim().into());
            }
        }
        m
    }
}

/// Nombres de las keys (cuenta en el Llavero = nombre de la variable).
pub const KEY_NAMES: [&str; 5] = [
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "ORCAROUTER_API_KEY",
    "CUSTOM_API_KEY",
];

static CONFIG: OnceLock<RwLock<Config>> = OnceLock::new();

fn cell() -> &'static RwLock<Config> {
    CONFIG.get_or_init(|| RwLock::new(load()))
}

/// Carga la config (archivo + Llavero + entorno). Idempotente.
pub fn init() {
    let _ = cell();
}

/// Copia de la config actual (barata: unos pocos strings).
pub fn get() -> Config {
    cell().read().map(|c| c.clone()).unwrap_or_default()
}

/// Ruta de la carpeta de yaat.
pub fn yaat_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/yaat"))
}

/// Ruta del archivo env de yaat.
pub fn env_file() -> Option<PathBuf> {
    yaat_dir().map(|d| d.join("env"))
}

/// URL base de Ollama.
pub fn ollama_base() -> String {
    get().ollama_url
}

fn parse_env_text(content: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim();
            // quitar comillas envolventes: KEY="valor" o KEY='valor'
            let v = v
                .strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
                .unwrap_or(v);
            map.insert(k.trim().to_string(), v.to_string());
        }
    }
    map
}

fn read_file_map() -> BTreeMap<String, String> {
    env_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|c| parse_env_text(&c))
        .unwrap_or_default()
}

fn load() -> Config {
    let mut cfg = Config::default();
    // 1) archivo
    let file = read_file_map();
    cfg.apply_map(&file);
    // 2) Llavero (macOS): manda sobre keys viejas que quedaran en el archivo
    for name in KEY_NAMES {
        if let Some(v) = keychain::get(name) {
            let mut m = BTreeMap::new();
            m.insert(name.to_string(), v);
            cfg.apply_map(&m);
        }
    }
    // 3) entorno (lanzado desde una terminal con las variables exportadas)
    let mut env = BTreeMap::new();
    for k in [
        "YAAT_PROVIDER",
        "YAAT_MODEL",
        "YAAT_MODEL_CLAUDE",
        "YAAT_MODEL_OPENAI",
        "YAAT_MODEL_OPENROUTER",
        "YAAT_MODEL_CUSTOM",
        "YAAT_CUSTOM_URL",
        "YAAT_MODEL_ORCAROUTER",
        "YAAT_MODEL_OLLAMA",
        "YAAT_OLLAMA_URL",
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "ORCAROUTER_API_KEY",
        "CUSTOM_API_KEY",
        "YAAT_PRICE_IN",
        "YAAT_PRICE_OUT",
        "YAAT_PROMPT",
        "YAAT_AGENT_TIMEOUT",
        "YAAT_SUBAGENT_CONCURRENCY",
        "YAAT_PROACTIVE",
        "YAAT_CLAUDE_CODE_CMD",
        "YAAT_CODEX_CMD",
        "YAAT_SSH",
        "YAAT_THEME",
        "YAAT_FONT",
        "YAAT_FONT_SIZE",
        "YAAT_OPACITY",
        "YAAT_COMPACT",
        "YAAT_INPUT_BOTTOM",
        "YAAT_COPY_ON_SELECT",
        "YAAT_AUTOCLOSE",
        "YAAT_KEYS",
        "YAAT_RESTORE",
        "YAAT_LAYOUT",
        "YAAT_VOICE_ENGINE",
        "YAAT_VOICE_MODEL",
        "YAAT_WHISPER_MODEL",
        "YAAT_VOICE_LANG",
        "YAAT_VOICE_SPEAK",
        "YAAT_TEAM_DIR",
        "YAAT_GLOBAL_HOTKEY",
        "YAAT_AGENT_MODEL_CLAUDE",
        "YAAT_AGENT_MODEL_OPENAI",
        "YAAT_AGENT_MODEL_OPENROUTER",
        "YAAT_AGENT_MODEL_CUSTOM",
        "YAAT_AGENT_MODEL_ORCAROUTER",
        "YAAT_AGENT_MODEL_OLLAMA",
        "YAAT_PLAN_MODEL_CLAUDE",
        "YAAT_PLAN_MODEL_OPENAI",
        "YAAT_PLAN_MODEL_OPENROUTER",
        "YAAT_PLAN_MODEL_CUSTOM",
        "YAAT_PLAN_MODEL_ORCAROUTER",
        "YAAT_PLAN_MODEL_OLLAMA",
    ] {
        if let Ok(v) = std::env::var(k) {
            env.insert(k.to_string(), v);
        }
    }
    cfg.apply_map(&env);
    cfg
}

/// Guarda y aplica al instante. En macOS las keys van al Llavero (y se
/// borran de él si las vacías); el archivo queda solo con lo no secreto.
/// Devuelve un mensaje de estado para la UI.
/// Activa `new` en memoria sin escribir nada (vista previa de la
/// configuración: Cancelar vuelve a la original con otra llamada).
pub fn preview(new: Config) {
    if let Ok(mut c) = cell().write() {
        *c = new;
    }
}

pub fn save(new: Config) -> Result<String, String> {
    let keys = [
        ("ANTHROPIC_API_KEY", &new.anthropic_key),
        ("OPENAI_API_KEY", &new.openai_key),
        ("OPENROUTER_API_KEY", &new.openrouter_key),
        ("ORCAROUTER_API_KEY", &new.orcarouter_key),
        ("CUSTOM_API_KEY", &new.custom_key),
    ];
    let mut keys_in_file = !keychain::AVAILABLE;
    if keychain::AVAILABLE {
        for (name, value) in keys {
            let res = if value.is_empty() {
                keychain::delete(name)
            } else {
                keychain::set(name, value)
            };
            if res.is_err() {
                // sin Llavero utilizable: no perdemos la key, va al archivo 0600
                keys_in_file = true;
            }
        }
    }
    write_file(&new.to_map(keys_in_file))
        .map_err(|e| format!("no se pudo escribir el archivo: {e}"))?;
    if let Ok(mut c) = cell().write() {
        *c = new;
    }
    Ok(if keys_in_file {
        "guardado ✓ (keys en ~/.config/yaat/env, permisos 600)".into()
    } else {
        "guardado ✓ (keys en el Llavero)".into()
    })
}

/// Crea la carpeta de yaat (0700) si no existe.
pub fn ensure_dir() -> std::io::Result<PathBuf> {
    let dir = yaat_dir().ok_or_else(|| std::io::Error::other("HOME no está definida"))?;
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// Texto del archivo `env` para `map`. El formato es una línea `KEY=value`
/// sin comillas: un valor con un `\n` (p. ej. de un pegado accidental en un
/// campo del formulario) metería una línea nueva que `parse_env_text`
/// leería como otra entrada, inyectando una key arbitraria en el env.
fn render_env(map: &BTreeMap<String, String>) -> String {
    let mut out =
        String::from("# Config de yaat — generado desde la ventana de configuración (⌘,)\n");
    for (k, v) in map {
        let v = v.replace(['\n', '\r'], "");
        out.push_str(&format!("{k}={v}\n"));
    }
    out
}

fn write_file(map: &BTreeMap<String, String>) -> std::io::Result<()> {
    let dir = ensure_dir()?;
    let path = dir.join("env");
    let out = render_env(map);
    // escribir a un temporal 0600 y renombrar: nunca queda un archivo
    // con keys legible por otros, ni a medio escribir
    let tmp = dir.join("env.tmp");
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(out.as_bytes())?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, path)
}

/// Llavero de macOS vía la herramienta `security` del sistema (sin
/// dependencias nativas). En otros sistemas, no disponible.
pub(crate) mod keychain {
    #[cfg(target_os = "macos")]
    pub const AVAILABLE: bool = true;
    #[cfg(not(target_os = "macos"))]
    pub const AVAILABLE: bool = false;

    #[cfg(target_os = "macos")]
    const SERVICE: &str = "yaat";

    #[cfg(target_os = "macos")]
    pub fn get(name: &str) -> Option<String> {
        let out = std::process::Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", SERVICE, "-a", name, "-w"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!v.is_empty()).then_some(v)
    }

    /// Nota: `security add-generic-password -w` recibe la key por argv; queda
    /// visible para `ps` durante los milisegundos que dura el proceso. Es el
    /// mismo compromiso que hacen otras herramientas CLI; la alternativa
    /// (Security.framework vía FFI) agrega dependencias nativas.
    #[cfg(target_os = "macos")]
    pub fn set(name: &str, value: &str) -> Result<(), String> {
        let st = std::process::Command::new("/usr/bin/security")
            .args([
                "add-generic-password",
                "-U",
                "-s",
                SERVICE,
                "-a",
                name,
                "-l",
                &format!("yaat: {name}"),
                "-w",
                value,
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if st.success() {
            Ok(())
        } else {
            Err(format!("security terminó con {st}"))
        }
    }

    #[cfg(target_os = "macos")]
    pub fn delete(name: &str) -> Result<(), String> {
        // si no existe, `security` falla: da igual, el resultado es el mismo
        let _ = std::process::Command::new("/usr/bin/security")
            .args(["delete-generic-password", "-s", SERVICE, "-a", name])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    pub fn get(_name: &str) -> Option<String> {
        None
    }
    #[cfg(not(target_os = "macos"))]
    pub fn set(_name: &str, _value: &str) -> Result<(), String> {
        Err("sin Llavero en este sistema".into())
    }
    #[cfg(not(target_os = "macos"))]
    pub fn delete(_name: &str) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    fn cfg_from(pairs: &[(&str, &str)]) -> Config {
        let m: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let mut c = Config::default();
        c.apply_map(&m);
        c
    }

    #[test]
    fn haiku_por_defecto_y_sonnet_para_el_agente() {
        let c = Config::default();
        assert_eq!(c.model_claude, "claude-haiku-5-5");
        assert_eq!(c.agent_model_claude, "claude-sonnet-5-5");
        assert_eq!(c.for_agent().model_claude, "claude-sonnet-5-5");
        // config vieja con el default anterior: migra
        let old = cfg_from(&[("YAAT_MODEL_CLAUDE", "claude-sonnet-5-5")]);
        assert_eq!(
            (old.model_claude.as_str(), old.agent_model_claude.as_str()),
            ("claude-haiku-5-5", "claude-sonnet-5-5")
        );
        // un modelo elegido a mano no se toca
        let mine = cfg_from(&[("YAAT_MODEL_CLAUDE", "claude-opus-5-5")]);
        assert_eq!(mine.model_claude, "claude-opus-5-5");
        // agente vacío a propósito = el mismo modelo, y sobrevive guardar/cargar
        let same = cfg_from(&[
            ("YAAT_MODEL_CLAUDE", "claude-sonnet-5-5"),
            ("YAAT_AGENT_MODEL_CLAUDE", ""),
        ]);
        assert_eq!(same.model_claude, "claude-sonnet-5-5");
        assert_eq!(same.for_agent().model_claude, "claude-sonnet-5-5");
        let back = {
            let mut c = Config::default();
            c.apply_map(&same.to_map(false));
            c
        };
        assert_eq!(back.agent_model_claude, "");
        assert_eq!(back.model_claude, "claude-sonnet-5-5");
    }

    use super::*;

    #[test]
    fn parsea_archivo_con_comillas_y_export() {
        let m =
            parse_env_text("# c\nexport YAAT_PROVIDER=\"claude\"\nANTHROPIC_API_KEY='abc'\n\nX=1");
        assert_eq!(m["YAAT_PROVIDER"], "claude");
        assert_eq!(m["ANTHROPIC_API_KEY"], "abc");
        assert_eq!(m["X"], "1");
    }

    #[test]
    fn yaat_model_viejo_aplica_al_proveedor_activo() {
        let mut c = Config::default();
        let m = parse_env_text("YAAT_PROVIDER=openrouter\nYAAT_MODEL=deepseek/x");
        c.apply_map(&m);
        assert_eq!(c.provider, ProviderKind::OpenRouter);
        assert_eq!(c.active_model(), "deepseek/x");
    }

    #[test]
    fn deepseek_gratis_es_el_proveedor_y_modelo_por_defecto() {
        let c = Config::default();
        assert_eq!(c.provider, ProviderKind::OrcaRouter);
        assert_eq!(c.active_model(), "deepseek/deepseek-v4.1-flash-1214-free");
        assert_eq!(
            ProviderKind::parse("orcarouter"),
            Some(ProviderKind::OrcaRouter)
        );
        assert_eq!(ProviderKind::parse("orca"), Some(ProviderKind::OrcaRouter));

        // variables de entorno de OrcaRouter, key y persistencia
        let from_env = cfg_from(&[
            ("YAAT_MODEL_ORCAROUTER", "deepseek/otro-free"),
            ("YAAT_AGENT_MODEL_ORCAROUTER", "deepseek/agente-free"),
            ("ORCAROUTER_API_KEY", "sk-orca-prueba"),
        ]);
        assert_eq!(from_env.model_orcarouter, "deepseek/otro-free");
        assert_eq!(from_env.agent_model_orcarouter, "deepseek/agente-free");
        assert_eq!(
            from_env.for_agent().model_orcarouter,
            "deepseek/agente-free"
        );
        assert_eq!(from_env.secrets(), vec!["sk-orca-prueba".to_string()]);

        let saved = from_env.to_map(true);
        assert_eq!(saved["ORCAROUTER_API_KEY"], "sk-orca-prueba");
        assert_eq!(saved["YAAT_MODEL_ORCAROUTER"], "deepseek/otro-free");
        let mut back = Config::default();
        back.apply_map(&saved);
        assert_eq!(back.provider, ProviderKind::OrcaRouter);
        assert_eq!(back.model_orcarouter, "deepseek/otro-free");
        assert_eq!(back.agent_model_orcarouter, "deepseek/agente-free");
        assert!(!from_env.to_map(false).contains_key("ORCAROUTER_API_KEY"));

        // YAAT_MODEL (antiguo) también aplica al proveedor activo
        let legacy = cfg_from(&[("YAAT_MODEL", "deepseek/legacy")]);
        assert_eq!(legacy.model_orcarouter, "deepseek/legacy");

        // un proveedor elegido a mano sigue mandando
        let explicit = cfg_from(&[("YAAT_PROVIDER", "ollama")]);
        assert_eq!(explicit.provider, ProviderKind::Ollama);
    }

    #[test]
    fn subagentes_concurrencia_env_y_persistencia() {
        assert_eq!(Config::default().subagent_concurrency, 2);
        let c = cfg_from(&[("YAAT_SUBAGENT_CONCURRENCY", "4")]);
        assert_eq!(c.subagent_concurrency, 4);
        assert_eq!(c.to_map(true)["YAAT_SUBAGENT_CONCURRENCY"], "4");
        let clamp = cfg_from(&[("YAAT_SUBAGENT_CONCURRENCY", "99")]);
        assert_eq!(clamp.subagent_concurrency, 8);
        assert!(!Config::default()
            .to_map(true)
            .contains_key("YAAT_SUBAGENT_CONCURRENCY"));
    }

    #[test]
    fn proactivo_y_agentes_externos_env_y_persistencia() {
        assert!(!Config::default().proactive);
        assert_eq!(Config::default().claude_code_cmd, "claude -p");
        assert_eq!(Config::default().codex_cmd, "codex exec");
        let c = cfg_from(&[
            ("YAAT_PROACTIVE", "1"),
            ("YAAT_CLAUDE_CODE_CMD", "mi-claude -p"),
            ("YAAT_CODEX_CMD", "mi-codex exec"),
        ]);
        assert!(c.proactive);
        assert_eq!(c.claude_code_cmd, "mi-claude -p");
        assert_eq!(c.codex_cmd, "mi-codex exec");
        let m = c.to_map(true);
        assert_eq!(m["YAAT_PROACTIVE"], "1");
        assert_eq!(m["YAAT_CLAUDE_CODE_CMD"], "mi-claude -p");
        assert_eq!(m["YAAT_CODEX_CMD"], "mi-codex exec");
        let back = cfg_from(&[]);
        assert!(!back.proactive);
        assert!(!back.to_map(true).contains_key("YAAT_PROACTIVE"));
    }

    #[test]
    fn el_archivo_sin_keys_no_las_incluye() {
        let c = Config {
            anthropic_key: "secreto".into(),
            ..Config::default()
        };
        assert!(!c.to_map(false).contains_key("ANTHROPIC_API_KEY"));
        assert!(c.to_map(true).contains_key("ANTHROPIC_API_KEY"));
    }

    #[test]
    fn provider_issue_avisa_que_falta() {
        let mut c = Config {
            model_claude: "m".into(),
            ..Config::default()
        };
        assert_eq!(
            c.provider_issue(ProviderKind::Claude),
            Some("falta la API key")
        );
        c.anthropic_key = "k".into();
        assert_eq!(c.provider_issue(ProviderKind::Claude), None);
        assert_eq!(c.provider_issue(ProviderKind::Ollama), None);
        assert_eq!(
            c.provider_issue(ProviderKind::Custom),
            Some("falta la URL base de la API")
        );
        c.custom_url = "api.groq.com".into();
        assert!(c
            .provider_issue(ProviderKind::Custom)
            .unwrap()
            .contains("http"));
        c.custom_url = "https://api.groq.com/openai/v1".into();
        assert_eq!(
            c.provider_issue(ProviderKind::Custom),
            Some("falta el modelo")
        );
        c.model_custom = "llama".into();
        assert_eq!(c.provider_issue(ProviderKind::Custom), None);
    }

    #[test]
    fn render_env_no_deja_inyectar_una_key_con_salto_de_linea() {
        let mut m = BTreeMap::new();
        m.insert(
            "YAAT_MODEL".to_string(),
            "x\nANTHROPIC_API_KEY=robada".to_string(),
        );
        let out = render_env(&m);
        assert_eq!(out.lines().filter(|l| !l.starts_with('#')).count(), 1);
        let back = parse_env_text(&out);
        assert_eq!(back["YAAT_MODEL"], "xANTHROPIC_API_KEY=robada");
        assert!(!back.contains_key("ANTHROPIC_API_KEY"));
    }
}

#[cfg(test)]
mod plan_model_tests {
    use super::*;

    #[test]
    fn plan_usa_su_modelo_y_el_agente_el_suyo() {
        let mut c = Config {
            provider: ProviderKind::Ollama,
            model_ollama: "chat".into(),
            agent_model_ollama: "coder".into(),
            ..Config::default()
        };
        // sin modelo de planificación, /plan usa el del agente
        assert_eq!(c.for_plan().model_ollama, "coder");
        c.plan_model_ollama = " razonador ".into();
        assert_eq!(c.for_plan().model_ollama, "razonador");
        assert_eq!(c.for_agent().model_ollama, "coder");
        assert_eq!(c.active_plan_model(), " razonador ");
        // el chat sigue con el suyo
        assert_eq!(c.model_ollama, "chat");
    }

    #[test]
    fn plan_model_se_guarda_y_se_lee() {
        let c = Config {
            plan_model_ollama: "razonador".into(),
            ..Config::default()
        };
        let saved = c.to_map(false);
        assert_eq!(saved["YAAT_PLAN_MODEL_OLLAMA"], "razonador");
        let mut back = Config::default();
        back.apply_map(&saved);
        assert_eq!(back.plan_model_ollama, "razonador");
        // vacío no se guarda
        assert!(!Config::default()
            .to_map(false)
            .contains_key("YAAT_PLAN_MODEL_OLLAMA"));
    }
}
