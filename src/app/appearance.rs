//! Apariencia en vivo: tema, opacidad, fuente y tamaño. Se aplica cuando la
//! config cambia (sin reiniciar), salvo la transparencia de la ventana, que
//! macOS/Linux solo conceden al crearla.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId};

use super::YaatApp;

/// Fuentes conocidas: (id, nombre, rutas posibles).
pub(super) const FONTS: &[(&str, &str, &[&str])] = &[
    ("hack", "Hack (integrada)", &[]),
    (
        "sfmono",
        "SF Mono",
        &[
            "/System/Applications/Utilities/Terminal.app/Contents/Resources/Fonts/SFMono-Regular.otf",
            "/Library/Fonts/SF-Mono-Regular.otf",
        ],
    ),
    ("menlo", "Menlo", &["/System/Library/Fonts/Menlo.ttc"]),
    ("monaco", "Monaco", &["/System/Library/Fonts/Monaco.ttf"]),
    (
        "dejavu",
        "DejaVu Sans Mono",
        &["/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"],
    ),
];

/// Bytes de la fuente `font` (id conocido o ruta a un .ttf/.otf/.ttc).
pub(super) fn font_bytes(font: &str) -> Option<Vec<u8>> {
    if font.starts_with('/') || font.starts_with('~') {
        let path = if let Some(rest) = font.strip_prefix('~') {
            format!("{}{rest}", std::env::var("HOME").unwrap_or_default())
        } else {
            font.to_string()
        };
        return std::fs::read(path).ok();
    }
    FONTS
        .iter()
        .find(|(id, _, _)| *id == font)
        .and_then(|(_, _, paths)| paths.iter().find_map(|p| std::fs::read(p).ok()))
}

#[derive(Clone, PartialEq)]
pub(super) struct Applied {
    theme: String,
    font: String,
    size_milli: u32,
    opacity_milli: u32,
}

impl YaatApp {
    /// Aplica la apariencia si la config cambió desde el último frame.
    pub(super) fn apply_appearance(&mut self, ctx: &egui::Context) {
        let cfg = crate::config::get();
        let want = Applied {
            theme: cfg.theme.clone(),
            font: cfg.font.clone(),
            size_milli: (cfg.font_size * 1000.0) as u32,
            opacity_milli: (cfg.opacity * 1000.0) as u32,
        };
        if self.appearance.as_ref() == Some(&want) {
            return;
        }
        let font_changed = self.appearance.as_ref().map(|a| &a.font) != Some(&want.font);
        crate::theme::set(&cfg.theme);
        crate::theme::set_opacity(cfg.opacity);
        let dark = crate::theme::current().dark;
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = crate::theme::window_bg();
        ctx.set_visuals(visuals);
        if font_changed {
            let mut defs = FontDefinitions::default();
            if cfg.font != "hack" {
                if let Some(bytes) = font_bytes(&cfg.font) {
                    defs.font_data
                        .insert("yaat_mono".into(), FontData::from_owned(bytes));
                    if let Some(mono) = defs.families.get_mut(&FontFamily::Monospace) {
                        mono.insert(0, "yaat_mono".into());
                    }
                }
            }
            ctx.set_fonts(defs);
        }
        self.font_id = FontId::monospace(cfg.font_size.clamp(8.0, 32.0));
        self.appearance = Some(want);
        // las alturas cacheadas de los bloques ya no valen con otra fuente
        for s in &mut self.sessions {
            s.heights.clear();
        }
    }
}
