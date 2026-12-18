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
    Ollama,
    Claude,
    OpenAI,
    OpenRouter,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 4] = [
        ProviderKind::Ollama,
        ProviderKind::Claude,
        ProviderKind::OpenAI,
        ProviderKind::OpenRouter,
    ];

    pub fn id(self) -> &'static str {
        match self {
            ProviderKind::Ollama => "ollama",
            ProviderKind::Claude => "claude",
            ProviderKind::OpenAI => "openai",
            ProviderKind::OpenRouter => "openrouter",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::Ollama => "Ollama (local)",
            ProviderKind::Claude => "Claude",
            ProviderKind::OpenAI => "OpenAI",
            ProviderKind::OpenRouter => "OpenRouter",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ollama" => Some(ProviderKind::Ollama),
            "claude" | "anthropic" => Some(ProviderKind::Claude),
            "openai" => Some(ProviderKind::OpenAI),
            "openrouter" => Some(ProviderKind::OpenRouter),
            _ => None,
        }
    }
}

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_CLAUDE_MODEL: &str = "claude-sonnet-5-5";
pub const DEFAULT_AGENT_TIMEOUT: u64 = 120;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub provider: ProviderKind,
    pub model_claude: String,
    pub model_openai: String,
    pub model_openrouter: String,
    /// Vacío = autodetectar el primer modelo instalado.
    pub model_ollama: String,
    pub ollama_url: String,
    pub anthropic_key: String,
    pub openai_key: String,
    pub openrouter_key: String,
    /// USD por millón de tokens. None = default del proveedor.
    pub price_in: Option<f64>,
    pub price_out: Option<f64>,
    /// Usar el prompt propio de yaat ("> " verde/rojo) en vez del tuyo.
    pub yaat_prompt: bool,
    /// Segundos máximos por comando del agente.
    pub agent_timeout: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: ProviderKind::Ollama,
            model_claude: DEFAULT_CLAUDE_MODEL.into(),
            model_openai: String::new(),
            model_openrouter: String::new(),
            model_ollama: String::new(),
            ollama_url: DEFAULT_OLLAMA_URL.into(),
            anthropic_key: String::new(),
            openai_key: String::new(),
            openrouter_key: String::new(),
            price_in: None,
            price_out: None,
            yaat_prompt: true,
            agent_timeout: DEFAULT_AGENT_TIMEOUT,
        }
    }
}

impl Config {
    /// Modelo del proveedor activo (puede estar vacío).
    pub fn active_model(&self) -> &str {
        match self.provider {
            ProviderKind::Ollama => &self.model_ollama,
            ProviderKind::Claude => &self.model_claude,
            ProviderKind::OpenAI => &self.model_openai,
            ProviderKind::OpenRouter => &self.model_openrouter,
        }
    }

    /// Las API keys configuradas (para redactarlas de todo lo que va al LLM).
    pub fn secrets(&self) -> Vec<String> {
        [&self.anthropic_key, &self.openai_key, &self.openrouter_key]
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
                ProviderKind::Ollama => self.model_ollama = v.into(),
                ProviderKind::Claude => self.model_claude = v.into(),
                ProviderKind::OpenAI => self.model_openai = v.into(),
                ProviderKind::OpenRouter => self.model_openrouter = v.into(),
            }
        }
        if let Some(v) = get("YAAT_MODEL_CLAUDE") {
            self.model_claude = v.into();
        }
        if let Some(v) = get("YAAT_MODEL_OPENAI") {
            self.model_openai = v.into();
        }
        if let Some(v) = get("YAAT_MODEL_OPENROUTER") {
            self.model_openrouter = v.into();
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
        if let Some(v) = get("OPENROUTER_API_KEY") {
            self.openrouter_key = v.into();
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
        if self.agent_timeout != DEFAULT_AGENT_TIMEOUT {
            put("YAAT_AGENT_TIMEOUT", &self.agent_timeout.to_string());
        }
        if with_keys {
            put("ANTHROPIC_API_KEY", &self.anthropic_key);
            put("OPENAI_API_KEY", &self.openai_key);
            put("OPENROUTER_API_KEY", &self.openrouter_key);
        }
        m
    }
}

/// Nombres de las keys (cuenta en el Llavero = nombre de la variable).
pub const KEY_NAMES: [&str; 3] = ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "OPENROUTER_API_KEY"];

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
        "YAAT_MODEL_OLLAMA",
        "YAAT_OLLAMA_URL",
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "YAAT_PRICE_IN",
        "YAAT_PRICE_OUT",
        "YAAT_PROMPT",
        "YAAT_AGENT_TIMEOUT",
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
pub fn save(new: Config) -> Result<String, String> {
    let keys = [
        ("ANTHROPIC_API_KEY", &new.anthropic_key),
        ("OPENAI_API_KEY", &new.openai_key),
        ("OPENROUTER_API_KEY", &new.openrouter_key),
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

fn write_file(map: &BTreeMap<String, String>) -> std::io::Result<()> {
    let dir = ensure_dir()?;
    let path = dir.join("env");
    let mut out =
        String::from("# Config de yaat — generado desde la ventana de configuración (⌘,)\n");
    for (k, v) in map {
        out.push_str(&format!("{k}={v}\n"));
    }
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
mod keychain {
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
    fn el_archivo_sin_keys_no_las_incluye() {
        let c = Config {
            anthropic_key: "secreto".into(),
            ..Config::default()
        };
        assert!(!c.to_map(false).contains_key("ANTHROPIC_API_KEY"));
        assert!(c.to_map(true).contains_key("ANTHROPIC_API_KEY"));
    }
}
