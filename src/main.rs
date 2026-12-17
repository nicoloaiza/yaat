#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use yaat::app::YaatApp;

/// Carga ~/.config/yaat/env (KEY=VALUE) al arranque: la API key y el
/// proveedor no dependen del shell que lanzó la app.
fn load_env_file() {
    let Ok(home) = std::env::var("HOME") else { return };
    let path = std::path::Path::new(&home).join(".config/yaat/env");
    let Ok(content) = std::fs::read_to_string(path) else { return };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let (k, v) = (k.trim(), v.trim());
            if std::env::var(k).is_err() {
                std::env::set_var(k, v);
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    load_env_file();

    // El icono de la app: eframe trae por defecto el logo "e" de egui y, en
    // macOS, winit lo aplica con setApplicationIconImage — pisando la Y del
    // bundle. Le pasamos el nuestro (la Y) como icono de ventana/app.
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .ok()
        .map(std::sync::Arc::new);
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1120.0, 740.0])
        .with_title("yaat");
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "yaat",
        options,
        Box::new(|cc| Ok(Box::new(YaatApp::new(cc)))),
    )
}
