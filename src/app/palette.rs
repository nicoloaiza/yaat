//! Paleta de comandos (⌘P): todas las acciones de yaat buscables por
//! nombre, con su atajo. Las opciones (tema, modo compacto…) se guardan.

use eframe::egui::{self, Key};

use super::input::{action_by_id, Action};
use super::YaatApp;
use crate::keymap::Keymap;

pub(super) fn palette_id() -> egui::Id {
    egui::Id::new("yaat_palette")
}

#[derive(Default)]
pub(super) struct Palette {
    pub query: String,
    sel: usize,
    /// Pidiendo el nombre para guardar la distribución.
    naming: bool,
    /// Distribuciones guardadas (leídas al abrir la paleta).
    layouts: Vec<String>,
    /// La biblioteca (leída al abrir la paleta).
    lib: crate::drive::Library,
    keymap: Option<Keymap>,
}

impl Palette {
    fn items(&self) -> Vec<(String, String, Cmd)> {
        if self.naming {
            return Vec::new();
        }
        let km = self
            .keymap
            .clone()
            .unwrap_or_else(|| Keymap::from_overrides(""));
        filtered(&km, &self.layouts, &self.lib, &self.query)
    }
}

/// Lo que hace una entrada.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Cmd {
    Act(Action),
    Theme(&'static str),
    ToggleCompact,
    ToggleInputBottom,
    ToggleCopyOnSelect,
    ToggleAutoclose,
    FontBigger,
    FontSmaller,
    ClearTab,
    SearchHistory,
    ShareLast,
    ToggleRestore,
    WorkflowFromLast,
    NotebookFromTab,
    ShareTab,
    StopShare,
    UseWorkflow(usize),
    OpenNotebook(usize),
    UsePrompt(usize),
    ApplyEnv(usize),
    AttachLastToChat,
    NewChat,
    EditRules,
    SaveLayout,
    OpenLayout(String),
    DeleteLayout(String),
}

/// Quita tildes y pasa a minúsculas (para buscar "configuracion").
fn norm(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'á' | 'Á' => 'a',
            'é' | 'É' => 'e',
            'í' | 'Í' => 'i',
            'ó' | 'Ó' => 'o',
            'ú' | 'Ú' | 'ü' => 'u',
            'ñ' | 'Ñ' => 'n',
            c => c.to_ascii_lowercase(),
        })
        .collect()
}

/// Puntaje de `query` contra `label`: menor es mejor; None = no coincide.
/// Palabras que empiezan con la búsqueda > substring > subsecuencia.
pub(super) fn score(label: &str, query: &str) -> Option<u32> {
    let l = norm(label);
    let q = norm(query.trim());
    if q.is_empty() {
        return Some(10);
    }
    if l.starts_with(&q) {
        return Some(0);
    }
    if l.split(|c: char| !c.is_alphanumeric())
        .any(|w| w.starts_with(&q))
    {
        return Some(1);
    }
    if l.contains(&q) {
        return Some(2);
    }
    // subsecuencia que arranca al inicio de una palabra: "nvpes" ~ "nueva pestaña"
    let first = q.chars().next()?;
    let starts = l.char_indices().filter(|&(i, c)| {
        c == first && (i == 0 || !l[..i].chars().last().is_some_and(|p| p.is_alphanumeric()))
    });
    for (i, _) in starts {
        let mut it = l[i..].chars();
        if q.chars().all(|qc| it.by_ref().any(|lc| lc == qc)) {
            return Some(5);
        }
    }
    None
}

/// Todas las entradas: (nombre, atajo, comando). Las acciones con atajo
/// salen de `keymap` (con el atajo que tengan configurado).
pub(super) fn commands(
    km: &Keymap,
    layouts: &[String],
    lib: &crate::drive::Library,
) -> Vec<(String, String, Cmd)> {
    let mut v: Vec<(String, String, Cmd)> = Vec::new();
    for (id, desc, _, _) in crate::keymap::BINDABLE {
        let cmd = if *id == "save_layout" {
            Cmd::SaveLayout
        } else {
            match action_by_id(id) {
                Some(a) => Cmd::Act(a),
                None => continue,
            }
        };
        let label = if *id == "save_layout" {
            "Guardar la distribución actual…".to_string()
        } else {
            desc.to_string()
        };
        v.push((label, km.label(id), cmd));
    }
    let extra: [(&str, &str, Cmd); 17] = [
        (
            "Guardar el último comando como workflow",
            "",
            Cmd::WorkflowFromLast,
        ),
        (
            "Guardar esta pestaña como notebook",
            "",
            Cmd::NotebookFromTab,
        ),
        (
            "Compartir esta pestaña en vivo (solo lectura)",
            "",
            Cmd::ShareTab,
        ),
        ("Dejar de compartir", "", Cmd::StopShare),
        (
            "Adjuntar el último bloque al chat",
            "",
            Cmd::AttachLastToChat,
        ),
        ("Chat: conversación nueva", "", Cmd::NewChat),
        ("Reglas del agente (editar)", "", Cmd::EditRules),
        ("Buscar en el historial", "Ctrl+R", Cmd::SearchHistory),
        ("Compartir el último bloque (Markdown)", "", Cmd::ShareLast),
        ("Limpiar la pestaña", "Ctrl+L", Cmd::ClearTab),
        ("Aumentar el tamaño de letra", "", Cmd::FontBigger),
        ("Reducir el tamaño de letra", "", Cmd::FontSmaller),
        (
            "Modo compacto: activar o desactivar",
            "",
            Cmd::ToggleCompact,
        ),
        (
            "Prompt fijo abajo: activar o desactivar",
            "",
            Cmd::ToggleInputBottom,
        ),
        (
            "Copiar al seleccionar: activar o desactivar",
            "",
            Cmd::ToggleCopyOnSelect,
        ),
        (
            "Cerrar comillas y paréntesis: activar o desactivar",
            "",
            Cmd::ToggleAutoclose,
        ),
        (
            "Restaurar pestañas al abrir: activar o desactivar",
            "",
            Cmd::ToggleRestore,
        ),
    ];
    for (l, k, c) in extra {
        v.push((l.to_string(), k.to_string(), c));
    }
    for t in crate::theme::THEMES {
        v.push((format!("Tema: {}", t.name), String::new(), Cmd::Theme(t.id)));
    }
    for n in layouts {
        v.push((
            format!("Abrir distribución: {n}"),
            String::new(),
            Cmd::OpenLayout(n.clone()),
        ));
    }
    for (i, w) in lib.workflows.iter().enumerate() {
        v.push((
            format!("Workflow: {}", w.name),
            String::new(),
            Cmd::UseWorkflow(i),
        ));
    }
    for (i, n) in lib.notebooks.iter().enumerate() {
        v.push((
            format!("Notebook: {}", n.name),
            String::new(),
            Cmd::OpenNotebook(i),
        ));
    }
    for (i, p) in lib.prompts.iter().enumerate() {
        v.push((
            format!("Prompt: {}", p.name),
            String::new(),
            Cmd::UsePrompt(i),
        ));
    }
    for (i, e) in lib.envs.iter().enumerate() {
        v.push((
            format!("Entorno: aplicar {}", e.name),
            String::new(),
            Cmd::ApplyEnv(i),
        ));
    }
    for n in layouts {
        v.push((
            format!("Borrar distribución: {n}"),
            String::new(),
            Cmd::DeleteLayout(n.clone()),
        ));
    }
    v
}

/// Entradas que coinciden, mejores primero.
pub(super) fn filtered(
    km: &Keymap,
    layouts: &[String],
    lib: &crate::drive::Library,
    query: &str,
) -> Vec<(String, String, Cmd)> {
    let mut v: Vec<(u32, usize, (String, String, Cmd))> = commands(km, layouts, lib)
        .into_iter()
        .enumerate()
        .filter_map(|(i, c)| score(&c.0, query).map(|s| (s, i, c)))
        .collect();
    v.sort_by_key(|(s, i, _)| (*s, *i));
    v.into_iter().map(|(_, _, c)| c).collect()
}

impl YaatApp {
    pub(super) fn open_palette(&mut self) {
        self.find = None;
        self.palette = Some(Palette {
            layouts: crate::layout::names(),
            lib: crate::drive::load(),
            keymap: Some(self.keymap().clone()),
            ..Default::default()
        });
        self.ctx.memory_mut(|m| m.request_focus(palette_id()));
    }

    /// La paleta en modo "nombre de la distribución".
    pub(super) fn open_palette_naming(&mut self) {
        self.open_palette();
        if let Some(p) = self.palette.as_mut() {
            p.naming = true;
        }
    }

    pub(super) fn palette_key(&mut self, key: Key, ctx: &egui::Context) {
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        if p.naming {
            match key {
                Key::Escape => self.palette = None,
                Key::Enter => {
                    let name = p.query.trim().to_string();
                    if !name.is_empty() {
                        self.palette = None;
                        self.save_current_layout(&name);
                    }
                }
                _ => {}
            }
            return;
        }
        let n = p.items().len();
        match key {
            Key::ArrowDown => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
            Key::ArrowUp => p.sel = p.sel.saturating_sub(1),
            Key::Escape => self.palette = None,
            Key::Enter => {
                let pick = p.items().get(p.sel).map(|c| c.2.clone());
                self.palette = None;
                if let Some(cmd) = pick {
                    self.run_cmd(cmd, ctx);
                }
            }
            _ => {}
        }
    }

    fn run_cmd(&mut self, cmd: Cmd, ctx: &egui::Context) {
        let save = |f: &dyn Fn(&mut crate::config::Config)| {
            let mut c = crate::config::get();
            f(&mut c);
            let _ = crate::config::save(c);
        };
        match cmd {
            Cmd::Act(a) => self.apply(a, ctx),
            Cmd::Theme(id) => save(&|c| c.theme = id.to_string()),
            Cmd::ToggleCompact => save(&|c| c.compact = !c.compact),
            Cmd::ToggleInputBottom => save(&|c| c.input_bottom = !c.input_bottom),
            Cmd::ToggleCopyOnSelect => save(&|c| c.copy_on_select = !c.copy_on_select),
            Cmd::ToggleAutoclose => save(&|c| c.autoclose = !c.autoclose),
            Cmd::FontBigger => save(&|c| c.font_size = (c.font_size + 1.0).min(32.0)),
            Cmd::FontSmaller => save(&|c| c.font_size = (c.font_size - 1.0).max(8.0)),
            Cmd::ClearTab => self.clear_session(self.active),
            Cmd::SearchHistory => self.open_history_search(),
            Cmd::ToggleRestore => save(&|c| c.restore_session = !c.restore_session),
            Cmd::AttachLastToChat => self.chat_attach_block(None),
            Cmd::WorkflowFromLast => self.workflow_from_last(),
            Cmd::NotebookFromTab => self.notebook_from_tab(),
            Cmd::ShareTab => self.share_active(),
            Cmd::StopShare => self.stop_share(),
            Cmd::UseWorkflow(i) => self.drive_open_item(super::drive_ui::Tab::Workflows, i),
            Cmd::OpenNotebook(i) => self.drive_open_item(super::drive_ui::Tab::Notebooks, i),
            Cmd::UsePrompt(i) => self.drive_open_item(super::drive_ui::Tab::Prompts, i),
            Cmd::ApplyEnv(i) => {
                self.drive.lib = crate::drive::load();
                self.apply_env(i);
            }
            Cmd::NewChat => {
                if !self.chat.open {
                    self.toggle_chat();
                }
                self.chat_new();
            }
            Cmd::EditRules => {
                if !self.settings.open {
                    self.open_settings();
                }
            }
            Cmd::SaveLayout => self.open_palette_naming(),
            Cmd::OpenLayout(n) => self.open_saved_layout(&n),
            Cmd::DeleteLayout(n) => self.delete_saved_layout(&n),
            Cmd::ShareLast => {
                let id = self.sessions[self.active]
                    .term
                    .blocks
                    .iter()
                    .rev()
                    .find(|b| b.exit.is_some())
                    .map(|b| b.id);
                if let Some(id) = id {
                    self.share_block(id);
                }
            }
        }
    }

    /// La paleta flotante, arriba al centro.
    pub(super) fn render_palette(&mut self, ctx: &egui::Context, anchor: egui::Rect) {
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        let mut clicked: Option<Cmd> = None;
        let width = 520.0_f32.min(anchor.width() - 20.0);
        egui::Area::new(egui::Id::new("yaat_palette_area"))
            .fixed_pos(egui::pos2(
                anchor.center().x - width / 2.0,
                anchor.min.y + 30.0,
            ))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(crate::theme::current().pill_bg)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        let hint = if p.naming {
                            "nombre de la distribución (Enter guarda)"
                        } else {
                            "escribe una acción…"
                        };
                        let r = egui::TextEdit::singleline(&mut p.query)
                            .id(palette_id())
                            .hint_text(hint)
                            .desired_width(f32::INFINITY)
                            .show(ui)
                            .response;
                        r.request_focus();
                        if r.changed() {
                            p.sel = 0;
                        }
                        ui.add_space(4.0);
                        if p.naming {
                            let taken = p.layouts.iter().any(|n| n == p.query.trim());
                            let msg = if p.query.trim().is_empty() {
                                "guarda las pestañas y paneles de ahora con un nombre".to_string()
                            } else if taken {
                                format!("Enter reemplaza «{}»", p.query.trim())
                            } else {
                                format!("Enter guarda «{}»", p.query.trim())
                            };
                            ui.label(egui::RichText::new(msg).size(11.0).weak());
                            return;
                        }
                        let items = p.items();
                        p.sel = p.sel.min(items.len().saturating_sub(1));
                        let first = p.sel.saturating_sub(11);
                        for (i, (label, keys, cmd)) in items.iter().enumerate().skip(first).take(12)
                        {
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 22.0),
                                egui::Sense::click(),
                            );
                            let painter = ui.painter();
                            if i == p.sel || resp.hovered() {
                                painter.rect_filled(
                                    rect,
                                    egui::Rounding::same(4.0),
                                    crate::theme::current().tab_active_bg,
                                );
                            }
                            let g = ui.ctx().fonts(|f| {
                                f.layout_no_wrap(
                                    label.clone(),
                                    egui::FontId::proportional(13.0),
                                    crate::term::default_fg(),
                                )
                            });
                            painter.galley(
                                egui::pos2(rect.min.x + 8.0, rect.center().y - g.size().y / 2.0),
                                g,
                                egui::Color32::WHITE,
                            );
                            if !keys.is_empty() {
                                let gk = ui.ctx().fonts(|f| {
                                    f.layout_no_wrap(
                                        keys.clone(),
                                        egui::FontId::proportional(11.0),
                                        egui::Color32::from_gray(130),
                                    )
                                });
                                painter.galley(
                                    egui::pos2(
                                        rect.max.x - gk.size().x - 8.0,
                                        rect.center().y - gk.size().y / 2.0,
                                    ),
                                    gk,
                                    egui::Color32::WHITE,
                                );
                            }
                            if resp.clicked() {
                                clicked = Some(cmd.clone());
                            }
                        }
                        if items.is_empty() {
                            ui.label(egui::RichText::new("nada coincide").size(11.0).weak());
                        }
                    });
            });
        if let Some(cmd) = clicked {
            self.palette = None;
            self.run_cmd(cmd, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busca_sin_tildes_y_por_palabra() {
        assert_eq!(score("Configuración", "configuracion"), Some(0));
        assert_eq!(score("Nueva pestaña", "pest"), Some(1));
        assert_eq!(score("Nueva pestaña", "nvpes"), Some(5));
        assert_eq!(score("Nueva pestaña", "xyz"), None);
        let km = Keymap::from_overrides("");
        let names = vec!["trabajo".to_string()];
        assert!(matches!(
            filtered(&km, &names, &crate::drive::Library::default(), "dividir")
                .first()
                .map(|c| &c.2),
            Some(Cmd::Act(Action::SplitRight))
        ));
        // los temas primero (otros pueden coincidir de forma difusa, más abajo)
        let t = filtered(&km, &names, &crate::drive::Library::default(), "tema");
        assert!(t
            .iter()
            .take(crate::theme::THEMES.len())
            .all(|c| c.0.starts_with("Tema")));
        assert!(matches!(
            filtered(&km, &names, &crate::drive::Library::default(), "abrir trab").first().map(|c| &c.2),
            Some(Cmd::OpenLayout(n)) if n == "trabajo"
        ));
        // el atajo mostrado es el configurado
        let km = Keymap::from_overrides("find=cmd+g");
        let f = filtered(
            &km,
            &names,
            &crate::drive::Library::default(),
            "buscar en la salida",
        );
        assert!(f[0].1.ends_with("+G"), "{:?}", f[0]);
    }
}
