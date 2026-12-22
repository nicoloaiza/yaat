//! Ajustes según el sistema operativo de compilación.
//! El motor (eframe + portable-pty + vte) es multiplataforma; aquí solo
//! variamos etiquetas para prompts del modelo y hints de la UI.

/// Nombre del SO para los prompts del modelo (los comandos difieren).
pub const OS_LABEL: &str = if cfg!(target_os = "macos") {
    "macOS"
} else {
    "Linux"
};

/// Atajo legible con las fuentes de egui (no traen ⇧ ni flechas):
/// `keys("⇧↑")` → "⌘+Mayús+Arriba" en macOS, "Ctrl+Mayús+Arriba" en Linux.
pub fn keys(rest: &str) -> String {
    let mut out = if cfg!(target_os = "macos") {
        "⌘+".to_string()
    } else {
        "Ctrl+".to_string()
    };
    out.push_str(&pretty_keys(rest));
    out
}

/// Cambia ⇧ ⌃ ↑ ↓ por palabras.
pub fn pretty_keys(s: &str) -> String {
    s.replace('⇧', "Mayús+")
        .replace('⌃', "Ctrl+")
        .replace('↑', "Arriba")
        .replace('↓', "Abajo")
}

/// Etiqueta del modificador principal para los hints de UI.
pub const MOD_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};
