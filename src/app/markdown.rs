//! Vista de Markdown (para la vista previa del editor y los notebooks):
//! títulos, párrafos con **negrita**, `código` y [enlaces](url), listas,
//! citas, bloques de código y tablas (en monoespaciado).

use eframe::egui::{self, Color32, RichText};

/// Partes de una línea: (texto, negrita, código, enlace).
pub(super) fn inline(line: &str) -> Vec<(String, bool, bool, Option<String>)> {
    let mut out = Vec::new();
    let mut rest = line;
    let mut bold = false;
    while !rest.is_empty() {
        // [texto](url)
        if let Some(r) = rest.strip_prefix('[') {
            if let Some(close) = r.find("](") {
                if let Some(end) = r[close + 2..].find(')') {
                    let text = &r[..close];
                    let url = &r[close + 2..close + 2 + end];
                    out.push((text.to_string(), bold, false, Some(url.to_string())));
                    rest = &r[close + 3 + end..];
                    continue;
                }
            }
        }
        if let Some(r) = rest.strip_prefix("**") {
            bold = !bold;
            rest = r;
            continue;
        }
        if let Some(r) = rest.strip_prefix('`') {
            if let Some(end) = r.find('`') {
                out.push((r[..end].to_string(), bold, true, None));
                rest = &r[end + 1..];
                continue;
            }
        }
        // hasta el siguiente marcador (saltando el primer carácter, que
        // puede ocupar varios bytes: `rest[1..]` partiría uno no-ASCII)
        let first_len = rest.chars().next().map(char::len_utf8).unwrap_or(1);
        let next = rest[first_len..]
            .find(['[', '*', '`'])
            .map(|n| n + first_len)
            .unwrap_or(rest.len());
        let chunk = &rest[..next];
        match out.last_mut() {
            Some(l) if l.1 == bold && !l.2 && l.3.is_none() => l.0.push_str(chunk),
            _ => out.push((chunk.to_string(), bold, false, None)),
        }
        rest = &rest[next..];
    }
    out
}

fn paragraph(ui: &mut egui::Ui, line: &str, size: f32, color: Color32) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (t, bold, code, link) in inline(line) {
            let mut rt = RichText::new(&t).size(size).color(color);
            if bold {
                rt = rt.strong();
            }
            if code {
                rt = rt.monospace().background_color(super::pill_bg());
            }
            match link {
                Some(url) => {
                    ui.hyperlink_to(rt, url);
                }
                None => {
                    ui.label(rt);
                }
            }
        }
    });
}

/// Pinta `md` en el ui.
pub(super) fn view(ui: &mut egui::Ui, md: &str) {
    let fg = crate::term::default_fg();
    let mut code: Option<Vec<&str>> = None;
    for line in md.lines() {
        let t = line.trim_end();
        if t.trim_start().starts_with("```") {
            match code.take() {
                Some(lines) => code_block(ui, &lines.join("\n")),
                None => code = Some(Vec::new()),
            }
            continue;
        }
        if let Some(c) = code.as_mut() {
            c.push(line);
            continue;
        }
        let s = t.trim_start();
        if s.is_empty() {
            ui.add_space(6.0);
        } else if let Some(h) = s.strip_prefix("# ") {
            ui.add_space(4.0);
            paragraph(ui, h, 19.0, fg);
        } else if let Some(h) = s.strip_prefix("## ") {
            ui.add_space(3.0);
            paragraph(ui, h, 16.0, fg);
        } else if let Some(h) = s.strip_prefix("### ").or_else(|| s.strip_prefix("#### ")) {
            paragraph(ui, h, 14.0, fg);
        } else if let Some(q) = s.strip_prefix("> ") {
            ui.horizontal(|ui| {
                ui.label(RichText::new("|").color(super::DOT));
                paragraph(ui, q, 13.0, fg.gamma_multiply(0.8));
            });
        } else if let Some(item) = s.strip_prefix("- ").or_else(|| s.strip_prefix("* ")) {
            let indent = (t.len() - s.len()) as f32 * 6.0;
            ui.horizontal(|ui| {
                ui.add_space(indent);
                let item = item
                    .strip_prefix("[ ] ")
                    .map(|r| format!("[ ] {r}"))
                    .or_else(|| item.strip_prefix("[x] ").map(|r| format!("[x] {r}")))
                    .unwrap_or_else(|| item.to_string());
                ui.label(RichText::new("•").color(super::DOT));
                paragraph(ui, &item, 13.0, fg);
            });
        } else if s.starts_with('|') {
            if !s.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
                ui.label(RichText::new(s).monospace().size(12.0).color(fg));
            }
        } else if s.starts_with('<') || s == "---" || s == "***" {
            if s == "---" || s == "***" {
                ui.separator();
            }
        } else if s
            .split_once(". ")
            .is_some_and(|(n, _)| n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty())
        {
            ui.horizontal(|ui| {
                let (n, rest) = s.split_once(". ").unwrap();
                ui.label(RichText::new(format!("{n}.")).color(super::DOT));
                paragraph(ui, rest, 13.0, fg);
            });
        } else {
            paragraph(ui, s, 13.0, fg);
        }
    }
    if let Some(lines) = code {
        code_block(ui, &lines.join("\n"));
    }
}

fn code_block(ui: &mut egui::Ui, code: &str) {
    egui::Frame::none()
        .fill(super::pill_bg())
        .rounding(4.0)
        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(
                    RichText::new(code)
                        .monospace()
                        .size(12.0)
                        .color(crate::term::default_fg()),
                )
                .wrap(),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partes_de_linea() {
        let p = inline("usa **cargo** y `ls -la` en [la guía](https://x.y) hoy");
        assert_eq!(p[0], ("usa ".into(), false, false, None));
        assert_eq!(p[1], ("cargo".into(), true, false, None));
        assert_eq!(p[3], ("ls -la".into(), false, true, None));
        assert_eq!(
            p[5],
            ("la guía".into(), false, false, Some("https://x.y".into()))
        );
        assert_eq!(p.last().unwrap().0, " hoy");
        // un asterisco suelto o un corchete sin enlace son texto
        let q = inline("2 * 3 [nota]");
        assert_eq!(
            q.iter().map(|x| x.0.as_str()).collect::<String>(),
            "2 * 3 [nota]"
        );
    }

    #[test]
    fn no_panica_con_no_ascii() {
        // el primer carácter de la línea (o del resto tras un marcador)
        // ocupa más de un byte: no debe partir un carácter por la mitad
        for l in ["¡Hola!", "¿Qué tal?", "**é** y más", "`código` áéíóú"] {
            let p = inline(l);
            assert_eq!(
                p.iter().map(|x| x.0.as_str()).collect::<String>(),
                l.replace("**", "").replace('`', "")
            );
        }
    }
}
