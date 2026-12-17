//! Ajustes según el sistema operativo de compilación.
//! El motor (eframe + portable-pty + vte) es multiplataforma; aquí solo
//! variamos etiquetas para prompts del modelo y hints de la UI.

/// Nombre del SO para los prompts del modelo (los comandos difieren).
pub const OS_LABEL: &str = if cfg!(target_os = "macos") {
    "macOS"
} else {
    "Linux"
};

/// Etiqueta del modificador principal para los hints de UI.
pub const MOD_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};
