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
    ChevronUp,
    /// Marcador (cinta). Relleno = marcado.
    Bookmark,
    BookmarkFilled,
    /// Copiar el comando: dos hojas con un prompt `>_`.
    CopyCommand,
    /// Copiar la salida: dos hojas con líneas de texto.
    CopyOutput,
    /// Globo de diálogo (adjuntar al chat).
    Chat,
    /// Caja con flecha hacia arriba (compartir, estilo macOS).
    Share,
    /// Flecha circular (volver a ejecutar).
    Rerun,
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
        Icon::ChevronUp => {
            p.add(Shape::line(
                vec![pt(-0.26, 0.12), pt(0.0, -0.14), pt(0.26, 0.12)],
                stroke,
            ));
        }
        Icon::Bookmark | Icon::BookmarkFilled => {
            let pts = vec![
                pt(-0.22, -0.32),
                pt(0.22, -0.32),
                pt(0.22, 0.32),
                pt(0.0, 0.14),
                pt(-0.22, 0.32),
            ];
            if icon == Icon::BookmarkFilled {
                // relleno en dos triángulos convexos + contorno
                p.add(Shape::convex_polygon(
                    vec![pts[0], pts[1], pts[2], pts[3]],
                    color,
                    Stroke::NONE,
                ));
                p.add(Shape::convex_polygon(
                    vec![pts[0], pts[3], pts[4]],
                    color,
                    Stroke::NONE,
                ));
            }
            p.add(Shape::closed_line(pts, stroke));
        }
        Icon::CopyCommand | Icon::CopyOutput => {
            let thin = Stroke::new((s * 0.09).max(1.1), color);
            // hoja de atrás: solo lo que asoma
            p.add(Shape::line(
                vec![pt(-0.36, 0.14), pt(-0.36, -0.38), pt(0.14, -0.38)],
                thin,
            ));
            // hoja de delante
            p.rect_stroke(
                Rect::from_min_max(pt(-0.2, -0.22), pt(0.36, 0.38)),
                Rounding::same(s * 0.06),
                thin,
            );
            if icon == Icon::CopyCommand {
                p.add(Shape::line(
                    vec![pt(-0.06, -0.08), pt(0.16, 0.08), pt(-0.06, 0.24)],
                    thin,
                ));
            } else {
                for y in [-0.06, 0.07, 0.2] {
                    p.line_segment([pt(-0.08, y), pt(0.24, y)], thin);
                }
            }
        }
        Icon::Chat => {
            let thin = Stroke::new((s * 0.1).max(1.2), color);
            p.add(Shape::line(
                vec![
                    pt(-0.12, 0.16),
                    pt(-0.26, 0.36),
                    pt(-0.24, 0.16),
                    pt(-0.3, 0.16),
                    pt(-0.38, 0.08),
                    pt(-0.38, -0.24),
                    pt(-0.3, -0.32),
                    pt(0.3, -0.32),
                    pt(0.38, -0.24),
                    pt(0.38, 0.08),
                    pt(0.3, 0.16),
                    pt(-0.12, 0.16),
                ],
                thin,
            ));
        }
        Icon::Share => {
            let thin = Stroke::new((s * 0.1).max(1.2), color);
            p.add(Shape::line(
                vec![
                    pt(-0.12, -0.04),
                    pt(-0.32, -0.04),
                    pt(-0.32, 0.38),
                    pt(0.32, 0.38),
                    pt(0.32, -0.04),
                    pt(0.12, -0.04),
                ],
                thin,
            ));
            p.line_segment([pt(0.0, 0.16), pt(0.0, -0.4)], thin);
            p.add(Shape::line(
                vec![pt(-0.15, -0.25), pt(0.0, -0.4), pt(0.15, -0.25)],
                thin,
            ));
        }
        Icon::Rerun => {
            let thin = Stroke::new((s * 0.1).max(1.2), color);
            let r = 0.3;
            // arco de 270° en sentido horario con una punta llena al final
            let (a0, sweep) = (-0.25_f32, 4.6_f32);
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = a0 + (i as f32 / 24.0) * sweep;
                    pt(r * a.cos(), r * a.sin())
                })
                .collect();
            p.add(Shape::line(pts, thin));
            let a = a0 + sweep;
            let end = pt(r * a.cos(), r * a.sin());
            let (tx, ty) = (-a.sin(), a.cos()); // tangente (sentido del giro)
            let (nx, ny) = (a.cos(), a.sin()); // radial
            let k = s * 0.17;
            p.add(Shape::convex_polygon(
                vec![
                    Pos2::new(end.x + tx * k * 1.1, end.y + ty * k * 1.1),
                    Pos2::new(end.x + nx * k, end.y + ny * k),
                    Pos2::new(end.x - nx * k, end.y - ny * k),
                ],
                color,
                Stroke::NONE,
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
        ui.painter().rect_filled(
            rect,
            Rounding::same(4.0),
            crate::theme::current().tab_active_bg,
        );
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
