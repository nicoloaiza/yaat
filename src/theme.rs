//! Temas de color: fondo de la ventana, superficies, texto y la paleta de
//! 16 colores ANSI que usan los programas. Se cambian al instante.

use eframe::egui::Color32;
use std::sync::RwLock;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    /// Fondo de la ventana (y del terminal).
    pub window_bg: Color32,
    /// Superficies flotantes: pestañas, barra de estado, cabeceras de bloque.
    pub pill_bg: Color32,
    pub tab_active_bg: Color32,
    /// Color de acento: pestaña activa, selección, detalles.
    pub accent: Color32,
    /// Texto por defecto.
    pub fg: Color32,
    /// Fondo por defecto de las celdas (para `inverse`).
    pub bg: Color32,
    /// Paleta ANSI: 0-7 normales, 8-15 brillantes.
    pub ansi: [(u8, u8, u8); 16],
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const THEMES: &[Theme] = &[
    Theme {
        id: "yaat",
        name: "Yaat (oscuro)",
        dark: true,
        window_bg: rgb(14, 16, 22),
        pill_bg: rgb(26, 29, 38),
        tab_active_bg: rgb(47, 54, 72),
        accent: rgb(104, 152, 255),
        fg: rgb(200, 202, 208),
        bg: rgb(13, 15, 20),
        ansi: [
            (0, 0, 0),
            (205, 49, 49),
            (13, 188, 121),
            (190, 183, 99),
            (36, 94, 219),
            (188, 63, 188),
            (41, 184, 181),
            (204, 204, 204),
            (117, 117, 117),
            (241, 76, 76),
            (35, 209, 139),
            (245, 224, 80),
            (59, 142, 234),
            (214, 112, 214),
            (41, 184, 181),
            (229, 229, 229),
        ],
    },
    Theme {
        id: "claro",
        name: "Claro",
        dark: false,
        window_bg: rgb(248, 248, 246),
        pill_bg: rgb(235, 236, 240),
        tab_active_bg: rgb(255, 255, 255),
        accent: rgb(37, 99, 235),
        fg: rgb(40, 42, 48),
        bg: rgb(250, 250, 248),
        ansi: [
            (40, 42, 48),
            (196, 40, 40),
            (22, 130, 60),
            (150, 110, 0),
            (30, 80, 200),
            (150, 50, 160),
            (20, 130, 140),
            (120, 120, 120),
            (90, 90, 90),
            (220, 60, 60),
            (30, 150, 80),
            (170, 130, 0),
            (50, 100, 220),
            (170, 70, 180),
            (30, 150, 160),
            (60, 60, 60),
        ],
    },
    Theme {
        id: "dracula",
        name: "Dracula",
        dark: true,
        window_bg: rgb(40, 42, 54),
        pill_bg: rgb(52, 55, 70),
        tab_active_bg: rgb(68, 71, 90),
        accent: rgb(189, 147, 249),
        fg: rgb(248, 248, 242),
        bg: rgb(40, 42, 54),
        ansi: [
            (33, 34, 44),
            (255, 85, 85),
            (80, 250, 123),
            (241, 250, 140),
            (189, 147, 249),
            (255, 121, 198),
            (139, 233, 253),
            (248, 248, 242),
            (98, 114, 164),
            (255, 110, 110),
            (105, 255, 148),
            (255, 255, 165),
            (214, 172, 255),
            (255, 146, 223),
            (164, 255, 255),
            (255, 255, 255),
        ],
    },
    Theme {
        id: "nord",
        name: "Nord",
        dark: true,
        window_bg: rgb(46, 52, 64),
        pill_bg: rgb(59, 66, 82),
        tab_active_bg: rgb(67, 76, 94),
        accent: rgb(136, 192, 208),
        fg: rgb(216, 222, 233),
        bg: rgb(46, 52, 64),
        ansi: [
            (59, 66, 82),
            (191, 97, 106),
            (163, 190, 140),
            (235, 203, 139),
            (129, 161, 193),
            (180, 142, 173),
            (136, 192, 208),
            (229, 233, 240),
            (76, 86, 106),
            (191, 97, 106),
            (163, 190, 140),
            (235, 203, 139),
            (129, 161, 193),
            (180, 142, 173),
            (143, 188, 187),
            (236, 239, 244),
        ],
    },
    Theme {
        id: "solarized",
        name: "Solarized oscuro",
        dark: true,
        window_bg: rgb(0, 43, 54),
        pill_bg: rgb(7, 54, 66),
        tab_active_bg: rgb(20, 70, 84),
        accent: rgb(38, 139, 210),
        fg: rgb(147, 161, 161),
        bg: rgb(0, 43, 54),
        ansi: [
            (7, 54, 66),
            (220, 50, 47),
            (133, 153, 0),
            (181, 137, 0),
            (38, 139, 210),
            (211, 54, 130),
            (42, 161, 152),
            (238, 232, 213),
            (0, 43, 54),
            (203, 75, 22),
            (88, 110, 117),
            (101, 123, 131),
            (131, 148, 150),
            (108, 113, 196),
            (147, 161, 161),
            (253, 246, 227),
        ],
    },
    Theme {
        id: "cristal",
        name: "Cristal (translúcido)",
        dark: true,
        window_bg: rgb(12, 18, 32),
        // superficies de vidrio: blanco con poca opacidad sobre el fondo
        pill_bg: Color32::from_rgba_premultiplied(22, 22, 24, 30),
        tab_active_bg: Color32::from_rgba_premultiplied(48, 48, 52, 64),
        accent: rgb(120, 200, 255),
        fg: rgb(226, 232, 244),
        bg: rgb(12, 18, 32),
        ansi: [
            (22, 28, 44),
            (255, 105, 115),
            (80, 220, 160),
            (245, 210, 120),
            (110, 160, 255),
            (200, 140, 255),
            (100, 215, 230),
            (226, 232, 244),
            (96, 108, 135),
            (255, 135, 145),
            (110, 240, 185),
            (255, 228, 150),
            (145, 190, 255),
            (220, 170, 255),
            (140, 235, 245),
            (248, 250, 255),
        ],
    },
];

static CURRENT: RwLock<usize> = RwLock::new(0);
static OPACITY: RwLock<f32> = RwLock::new(1.0);

/// Tema activo.
pub fn current() -> Theme {
    let i = CURRENT.read().map(|i| *i).unwrap_or(0);
    THEMES[i.min(THEMES.len() - 1)]
}

/// Activa el tema `id` (si no existe, el de yaat).
pub fn set(id: &str) {
    let i = THEMES.iter().position(|t| t.id == id).unwrap_or(0);
    if let Ok(mut c) = CURRENT.write() {
        *c = i;
    }
}

/// Opacidad del fondo de la ventana (0.5–1.0).
pub fn set_opacity(o: f32) {
    if let Ok(mut c) = OPACITY.write() {
        *c = o.clamp(0.5, 1.0);
    }
}

pub fn opacity() -> f32 {
    OPACITY.read().map(|o| *o).unwrap_or(1.0)
}

/// Fondo de la ventana con la opacidad configurada.
pub fn window_bg() -> Color32 {
    let c = current().window_bg;
    let a = opacity();
    if a >= 0.999 {
        c
    } else {
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a * 255.0) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cambia_de_tema_y_vuelve() {
        set("nord");
        assert_eq!(current().id, "nord");
        set("no-existe");
        assert_eq!(current().id, "yaat");
    }
}
