//! Iconos dibujados con el painter (nítidos a cualquier DPI). Las fuentes
//! por defecto de egui no traen ✓ ✗ ◆ ▸ ▾ y salían como cuadritos.

use eframe::egui::{self, Color32, Painter, Pos2, Rect, Response, Rounding, Sense, Shape, Stroke};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Icon {
    Check,
    Cross,
    Diamond,
    ChevronRight,
    ChevronDown,
}

/// Dibuja `icon` centrado en `c`, dentro de un cuadrado de lado `size`.
pub(super) fn paint(p: &Painter, icon: Icon, c: Pos2, size: f32, color: Color32) {
    let s = size;
    let stroke = Stroke::new((s * 0.14).max(1.3), color);
    let pt = |x: f32, y: f32| Pos2::new(c.x + x * s, c.y + y * s);
    match icon {
        Icon::Check => {
            p.add(Shape::line(
                vec![pt(-0.32, 0.0), pt(-0.1, 0.24), pt(0.34, -0.26)],
                stroke,
            ));
        }
        Icon::Cross => {
            p.line_segment([pt(-0.26, -0.26), pt(0.26, 0.26)], stroke);
            p.line_segment([pt(-0.26, 0.26), pt(0.26, -0.26)], stroke);
        }
        Icon::Diamond => {
            let r = s * 0.36;
            p.add(Shape::convex_polygon(
                vec![
                    Pos2::new(c.x, c.y - r),
                    Pos2::new(c.x + r, c.y),
                    Pos2::new(c.x, c.y + r),
                    Pos2::new(c.x - r, c.y),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Icon::ChevronRight => {
            p.add(Shape::line(
                vec![pt(-0.12, -0.26), pt(0.14, 0.0), pt(-0.12, 0.26)],
                stroke,
            ));
        }
        Icon::ChevronDown => {
            p.add(Shape::line(
                vec![pt(-0.26, -0.12), pt(0.0, 0.14), pt(0.26, -0.12)],
                stroke,
            ));
        }
    }
}

/// Icono suelto en el layout (como si fuera un carácter).
pub(super) fn icon(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    paint(ui.painter(), icon, rect.center(), size, color);
    resp
}

/// Botón pequeño con solo un icono (fondo al pasar el puntero).
pub(super) fn icon_button(ui: &mut egui::Ui, icon: Icon, color: Color32) -> Response {
    let h = ui.spacing().interact_size.y.min(18.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(h, h), Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, Rounding::same(4.0), Color32::from_rgb(44, 48, 60));
    }
    paint(ui.painter(), icon, rect.center(), h * 0.8, color);
    resp
}

/// Icono pintado a la izquierda, dentro de un widget ya dibujado cuyo
/// texto empieza con espacios reservados para él.
pub(super) fn paint_leading(ui: &egui::Ui, rect: Rect, icon: Icon, size: f32, color: Color32) {
    let c = Pos2::new(rect.min.x + 4.0 + size / 2.0, rect.center().y);
    paint(ui.painter(), icon, c, size, color);
}
