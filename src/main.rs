#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use yaat::app::YaatApp;

fn main() -> eframe::Result<()> {
    // config tipada: archivo + Llavero + entorno (sin tocar el entorno)
    yaat::config::init();
    // --window / --cwd (ventanas extra abiertas con ⌘N)
    yaat::app::window::init_args();

    // El icono de la app: eframe trae por defecto el logo "e" de egui y, en
    // macOS, winit lo aplica con setApplicationIconImage — pisando la Y del
    // bundle. Le pasamos el nuestro (la Y) como icono de ventana/app.
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .ok()
        .map(std::sync::Arc::new);
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1120.0, 740.0])
        .with_title("yaat");
    // ventana transparente solo si se pidió opacidad < 100 % (se decide al crearla)
    if yaat::config::get().opacity < 0.999 {
        viewport = viewport.with_transparent(true);
    }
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
        Box::new(|cc| {
            YaatApp::new(cc)
                .map(|app| Box::new(app) as Box<dyn eframe::App>)
                .map_err(Box::<dyn std::error::Error + Send + Sync>::from)
        }),
    )
}
