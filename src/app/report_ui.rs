//! Reporte del agente: se escribe un `.md` temporal y se muestra en un panel
//! lateral con el renderizador Markdown de yaat (en vez de volcar el texto en
//! el log del terminal).

use eframe::egui::{self, RichText};
use std::path::PathBuf;

use super::{YaatApp, DOT};

/// ¿Este final merece un reporte en panel? Los abortos, el límite de pasos y el
/// aviso de `/plan` son mensajes cortos que ya se ven en el log.
pub(super) fn reportable(summary: &str) -> bool {
    let s = summary.trim();
    !s.is_empty()
        && !s.starts_with("abortado por el usuario")
        && !s.starts_with("límite de pasos")
        && !s.starts_with("plan listo:")
}

fn clip(s: &str, n: usize) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() > n {
        format!("{}…", line.chars().take(n).collect::<String>())
    } else {
        line.to_string()
    }
}

/// Crea el Markdown del reporte y lo escribe en un archivo temporal
/// (`$TMPDIR/yaat-reportes/reporte-….md`). Devuelve la ruta.
pub(super) fn write_report(
    mission: &str,
    cwd: &str,
    ok: bool,
    summary: &str,
    steps: &[String],
    subagents: &[crate::agent::SubagentReport],
) -> Option<PathBuf> {
    let mut md = String::new();
    md.push_str("# Reporte del agente\n\n");
    md.push_str(&format!("**Misión:** {}\n\n", mission.trim()));
    md.push_str(&format!("**Carpeta:** `{}`\n\n", cwd.trim()));
    let summary = summary.trim();
    // El harness envuelve la evidencia del finish; en el reporte el estado ya va
    // aparte y el cuerpo se renderiza como Markdown desde el principio.
    let body = summary
        .strip_prefix("misión cumplida — evidencia: ")
        .or_else(|| summary.strip_prefix("no se pudo completar — "))
        .unwrap_or(summary);
    md.push_str(&format!(
        "**Estado:** {}\n\n---\n\n## Resultado\n\n{}\n\n",
        if ok { "terminado" } else { "con error" },
        body
    ));
    if !steps.is_empty() {
        md.push_str("## Pasos\n\n");
        for (i, step) in steps.iter().enumerate() {
            let line = step.trim();
            if line.is_empty() {
                continue;
            }
            // La primera entrada es el encabezado de la misión que añade el harness.
            if i == 0 && line.starts_with("misión:") {
                continue;
            }
            md.push_str(&format!("- {}\n", line.replace('\n', " ")));
        }
    }

    if !subagents.is_empty() {
        md.push_str("## Subagentes\n\n");
        for r in subagents {
            md.push_str(&format!(
                "### `{}`{}\n\n{}\n\n",
                r.target,
                if r.ok { "" } else { " — error" },
                r.analysis.trim()
            ));
        }
    }
    crate::reports::write_markdown("reporte", &md)
}

#[derive(Default)]
pub(super) struct ReportUi {
    pub open: bool,
    pub path: Option<PathBuf>,
    markdown: String,
}

/// Datos de un reporte de agente que se va a escribir/abrir.
pub(super) struct ReportDraft<'a> {
    pub mission: &'a str,
    pub cwd: &'a str,
    pub ok: bool,
    pub summary: &'a str,
    pub steps: &'a [String],
    pub subagents: &'a [crate::agent::SubagentReport],
}

impl YaatApp {
    /// Abre en el panel el `.md` temporal de un reporte.
    /// Muestra un diff en el visor (panel de reporte) en vez de volcarlo en
    /// el terminal.
    pub(super) fn open_diff_viewer(&mut self, diff: &str) {
        let path = std::env::temp_dir().join("yaat-cambios.md");
        let md = format!("# Cambios propuestos\n\n```diff\n{diff}\n```\n");
        match std::fs::write(&path, md) {
            Ok(()) => self.open_report(path),
            Err(e) => self.show_toast(format!("no se pudo abrir el visor: {e}")),
        }
    }

    pub(super) fn open_report(&mut self, path: PathBuf) {
        match std::fs::read_to_string(&path) {
            Ok(md) => {
                self.report.markdown = md;
                self.report.path = Some(path);
                self.report.open = true;
            }
            Err(e) => self.show_toast(format!("no se pudo abrir el reporte: {e}")),
        }
    }

    /// Guarda el reporte de una misión terminada y lo abre en el panel (si la
    /// pestaña está activa; si no, queda el botón «ver reporte»).
    pub(super) fn finish_agent_report(
        &mut self,
        draft: ReportDraft<'_>,
        open: bool,
    ) -> Option<PathBuf> {
        if !reportable(draft.summary) {
            return None;
        }
        let path = write_report(
            draft.mission,
            draft.cwd,
            draft.ok,
            draft.summary,
            draft.steps,
            draft.subagents,
        )?;
        if open {
            self.open_report(path.clone());
        }
        Some(path)
    }

    pub(super) fn render_report(&mut self, ctx: &egui::Context) {
        if !self.report.open {
            return;
        }
        let md = self.report.markdown.clone();
        let path = self.report.path.clone();
        let mut close = false;
        let mut copy = false;
        let mut open_editor = false;
        let max_w = (ctx.screen_rect().width() * 0.62).max(380.0);
        egui::SidePanel::right("yaat_report")
            .resizable(true)
            .default_width((ctx.screen_rect().width() * 0.46).clamp(360.0, 680.0))
            .min_width(340.0)
            .max_width(max_w)
            .frame(
                egui::Frame::default()
                    .fill(super::window_bg())
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Reporte del agente").strong().color(DOT));
                    if let Some(p) = &path {
                        ui.label(
                            RichText::new(crate::layout::tilde(&p.display().to_string()))
                                .size(10.0)
                                .monospace()
                                .weak(),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("cerrar").clicked() {
                            close = true;
                        }
                        if ui
                            .small_button("copiar MD")
                            .on_hover_text("copiar el Markdown al portapapeles")
                            .clicked()
                        {
                            copy = true;
                        }
                        if path.is_some()
                            && ui
                                .small_button("abrir .md")
                                .on_hover_text("abrir el archivo temporal en el editor")
                                .clicked()
                        {
                            open_editor = true;
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("yaat_report_md")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(4.0);
                        ui.set_max_width((ui.available_width() - 8.0).max(200.0));
                        super::markdown::view(ui, &md);
                        ui.add_space(12.0);
                    });
            });
        if close {
            self.report.open = false;
        }
        if copy {
            ctx.copy_text(md);
            self.show_toast("reporte copiado como Markdown".into());
        }
        if open_editor {
            if let Some(p) = path {
                self.open_file(&p);
            }
        }
    }
}

/// Título corto de la misión, para la línea de estado.
pub(super) fn short_mission(mission: &str) -> String {
    clip(mission, 70)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_los_finales_con_contenido_generan_reporte() {
        assert!(reportable("misión cumplida — evidencia: exit 0 de ls"));
        assert!(!reportable("abortado por el usuario"));
        assert!(!reportable("límite de pasos alcanzado"));
        assert!(!reportable("plan listo: 3 pasos"));
        assert!(!reportable("   "));
    }

    #[test]
    fn escribe_el_markdown_en_un_temporal() {
        let steps = vec![
            "misión: analiza".to_string(),
            "list_dir: .".to_string(),
            "run: ls".to_string(),
        ];
        let subagents = vec![crate::agent::SubagentReport {
            target: "src/main.rs".into(),
            analysis: "arranca la app".into(),
            ok: true,
            report_path: None,
        }];
        let path = write_report(
            "Analiza\nsegunda línea",
            "/tmp/proyecto",
            true,
            "misión cumplida — evidencia: ok",
            &steps,
            &subagents,
        )
        .expect("reporte escrito");
        assert!(path.starts_with(std::env::temp_dir().join("yaat-reportes")));
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("md"));
        let md = std::fs::read_to_string(&path).unwrap();
        assert!(md.starts_with("# Reporte del agente"));
        assert!(md.contains("**Misión:** Analiza"));
        assert!(md.contains("**Carpeta:** `/tmp/proyecto`"));
        assert!(md.contains("## Resultado\n\nok"));
        assert!(md.contains("- list_dir: ."));
        assert!(!md.contains("- misión: analiza"), "no repite el encabezado");
        assert!(md.contains("## Subagentes"));
        assert!(md.contains("### `src/main.rs`"));
        assert!(md.contains("arranca la app"));
        let _ = std::fs::remove_file(path);
    }
}
