//! Config de yaat en ~/.config/yaat/env: leer, aplicar al entorno y
//! persistir. Lo usa la ventana de configuración (⌘,).

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Ruta del archivo env de yaat.
pub fn env_file() -> Option<PathBuf> {
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".config/yaat/env"))
}

/// Lee el archivo env (sin tocar el entorno del proceso).
pub fn read_env() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Some(path) = env_file() else { return map };
    let Ok(content) = std::fs::read_to_string(path) else { return map };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

/// Config ACTIVA ahora: lo del entorno manda sobre lo del archivo.
pub fn active_env() -> BTreeMap<String, String> {
    let mut map = read_env();
    for k in [
        "YAAT_PROVIDER",
        "YAAT_MODEL",
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "YAAT_OLLAMA_URL",
        "YAAT_PRICE_IN",
        "YAAT_PRICE_OUT",
    ] {
        if let Ok(v) = std::env::var(k) {
            if !v.is_empty() {
                map.insert(k.to_string(), v);
            }
        }
    }
    map
}

/// Aplica al entorno del proceso: los requests siguientes ya lo usan
/// (detect() lee el env en cada llamada) — sin reiniciar.
pub fn apply(map: &BTreeMap<String, String>) {
    for (k, v) in map {
        if !v.is_empty() {
            std::env::set_var(k, v);
        }
    }
}

/// Persiste el archivo env (solo claves con valor).
pub fn write_env(map: &BTreeMap<String, String>) -> std::io::Result<()> {
    let Some(path) = env_file() else { return Ok(()) };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut out =
        String::from("# Config de yaat — generado desde la ventana de configuración\n");
    for (k, v) in map {
        if v.is_empty() {
            continue;
        }
        out.push_str(&format!("{k}={v}\n"));
    }
    std::fs::write(path, out)
}

/// URL base de Ollama (editable en la ventana de config).
pub fn ollama_base() -> String {
    std::env::var("YAAT_OLLAMA_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".into())
}
