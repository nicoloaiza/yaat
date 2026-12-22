use super::*;
use eframe::egui::{self, Color32, RichText};

impl YaatApp {
    /// El panel. Va antes del panel central en el frame.
    pub(in crate::app) fn render_drive(&mut self, ctx: &egui::Context) {
        if !self.drive.open {
            return;
        }
        let mut acts: Vec<Act> = Vec::new();
        let mut fields: Vec<egui::Id> = Vec::new();
        let team_ok = drive::team_dir().is_some();
        let running_nb = self.drive.nb_run.is_some();
        let max_w = (ctx.screen_rect().width() * 0.5).clamp(320.0, 720.0);
        egui::SidePanel::right("yaat_drive")
            .resizable(true)
            .default_width(460.0_f32.min(max_w))
            .min_width(320.0)
            .max_width(max_w)
            .frame(
                egui::Frame::default()
                    .fill(crate::app::window_bg())
                    .inner_margin(egui::Margin::symmetric(10.0, 8.0)),
            )
            .show(ctx, |ui| {
                let d = &mut self.drive;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Biblioteca").strong().color(DOT));
                    for (t, label) in [
                        (Tab::Workflows, "Workflows"),
                        (Tab::Notebooks, "Notebooks"),
                        (Tab::Prompts, "Prompts"),
                        (Tab::Envs, "Entornos"),
                        (Tab::Team, "Equipo"),
                    ] {
                        ui.selectable_value(&mut d.tab, t, RichText::new(label).size(12.0));
                    }
                    if ui
                        .small_button("recargar")
                        .on_hover_text("volver a leer los archivos (p. ej. si el equipo cambió algo)")
                        .clicked()
                    {
                        acts.push(Act::Reload);
                    }
                    if ui.small_button("cerrar").clicked() {
                        acts.push(Act::Close);
                    }
                });
                if matches!(d.tab, Tab::Workflows | Tab::Prompts) {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut d.search)
                            .hint_text("buscar…")
                            .desired_width(ui.available_width()),
                    );
                    fields.push(r.id);
                }
                if let Some((ok, m)) = &d.msg {
                    ui.label(RichText::new(m).size(11.0).color(if *ok { EXIT_OK } else { EXIT_ERR }));
                }
                ui.separator();
                let q = d.search.trim().to_lowercase();
                let hit = |s: &[&str]| q.is_empty() || s.iter().any(|x| x.to_lowercase().contains(&q));
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    match d.tab {
                        Tab::Workflows => {
                            // formulario de parámetros
                            if let Some(f) = d.fill.as_mut().filter(|f| matches!(f.kind, FillKind::Workflow(_))) {
                                if let FillKind::Workflow(i) = f.kind {
                                    if let Some(w) = d.lib.workflows.get(i) {
                                        egui::Frame::none().fill(crate::app::pill_bg()).rounding(4.0).inner_margin(8.0).show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(RichText::new(&w.name).strong());
                                            for (k, v) in f.values.iter_mut() {
                                                let desc = w.args.iter().find(|a| &a.name == k).map(|a| a.description.clone()).unwrap_or_default();
                                                ui.horizontal(|ui| {
                                                    ui.label(RichText::new(k.as_str()).monospace().size(12.0).color(DOT));
                                                    let r = ui.add(egui::TextEdit::singleline(v).hint_text(desc).desired_width(ui.available_width()));
                                                    fields.push(r.id);
                                                });
                                            }
                                            ui.checkbox(&mut f.quote, "poner comillas a los valores");
                                            ui.label(RichText::new(w.render(&f.values, f.quote)).monospace().size(12.0).color(crate::term::default_fg()));
                                            ui.horizontal(|ui| {
                                                if ui.button("Ejecutar").clicked() {
                                                    acts.push(Act::FillDone(true));
                                                }
                                                if ui.button("Insertar").on_hover_text("ponerlo en tu prompt para revisarlo").clicked() {
                                                    acts.push(Act::FillDone(false));
                                                }
                                                if ui.small_button("cancelar").clicked() {
                                                    acts.push(Act::Cancel);
                                                }
                                            });
                                        });
                                        ui.add_space(6.0);
                                    }
                                }
                            }
                            // editor
                            if let Some((_, w)) = d.edit_wf.as_mut() {
                                egui::Frame::none().fill(crate::app::pill_bg()).rounding(4.0).inner_margin(8.0).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let r = ui.add(egui::TextEdit::singleline(&mut w.name).hint_text("nombre").desired_width(ui.available_width()));
                                    fields.push(r.id);
                                    let r = ui.add(
                                        egui::TextEdit::multiline(&mut w.command)
                                            .hint_text("comando, con {{parámetros}}: kubectl logs {{pod}} -n {{ns}}")
                                            .code_editor()
                                            .desired_rows(2)
                                            .desired_width(ui.available_width()),
                                    );
                                    fields.push(r.id);
                                    let r = ui.add(egui::TextEdit::singleline(&mut w.description).hint_text("descripción (opcional)").desired_width(ui.available_width()));
                                    fields.push(r.id);
                                    w.sync_args();
                                    for a in w.args.iter_mut() {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(&a.name).monospace().size(12.0).color(DOT));
                                            let r = ui.add(egui::TextEdit::singleline(&mut a.default).hint_text("por defecto").desired_width(110.0));
                                            fields.push(r.id);
                                            let r = ui.add(egui::TextEdit::singleline(&mut a.description).hint_text("qué es").desired_width(ui.available_width()));
                                            fields.push(r.id);
                                        });
                                    }
                                    place_picker(ui, &mut w.place, team_ok);
                                    ui.horizontal(|ui| {
                                        if ui.button("Guardar").clicked() {
                                            acts.push(Act::SaveWorkflow);
                                        }
                                        if ui.small_button("cancelar").clicked() {
                                            acts.push(Act::Cancel);
                                        }
                                    });
                                });
                                ui.add_space(6.0);
                            } else if ui.small_button("+ workflow").clicked() {
                                acts.push(Act::EditWorkflow(None));
                            }
                            if d.lib.workflows.is_empty() {
                                small(ui, "Comandos guardados con {{parámetros}}. Crea uno aquí o desde la paleta: «Guardar el último comando como workflow».");
                            }
                            for (i, w) in d.lib.workflows.iter().enumerate() {
                                if !hit(&[&w.name, &w.command, &w.description]) {
                                    continue;
                                }
                                ui.push_id(("wf", i), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&w.name).strong().size(12.5));
                                        ui.label(RichText::new(w.place.label()).size(10.5).weak());
                                        if ui.small_button("usar").clicked() {
                                            acts.push(Act::RunWorkflow(i));
                                        }
                                        if ui.small_button("editar").clicked() {
                                            acts.push(Act::EditWorkflow(Some(i)));
                                        }
                                        if ui.small_button("borrar").clicked() {
                                            acts.push(Act::Delete("workflows", w.name.clone(), w.place));
                                        }
                                    });
                                    ui.label(RichText::new(&w.command).monospace().size(11.5).color(Color32::from_gray(170)));
                                    if !w.description.is_empty() {
                                        small(ui, &w.description);
                                    }
                                });
                                ui.add_space(4.0);
                            }
                        }
                        Tab::Notebooks => {
                            if let Some(text) = d.nb_edit.as_mut() {
                                small(ui, "Markdown: los bloques ```sh se pueden ejecutar. El título es la primera línea «# …».");
                                if let Some((_, place)) = d.nb_new.as_mut() {
                                    place_picker(ui, place, team_ok);
                                }
                                let r = ui.add(
                                    egui::TextEdit::multiline(text)
                                        .code_editor()
                                        .desired_rows(18)
                                        .desired_width(ui.available_width()),
                                );
                                fields.push(r.id);
                                ui.horizontal(|ui| {
                                    if ui.button("Guardar").clicked() {
                                        acts.push(Act::SaveNotebook);
                                    }
                                    if ui.small_button("cancelar").clicked() {
                                        d.nb_edit = None;
                                        d.nb_new = None;
                                    }
                                });
                            } else if let Some(nb) = d.nb.and_then(|i| d.lib.notebooks.get(i)) {
                                ui.horizontal(|ui| {
                                    if ui.small_button("todos").clicked() {
                                        d.nb = None;
                                    }
                                    ui.label(RichText::new(&nb.name).strong());
                                    if running_nb {
                                        if ui.small_button("detener").clicked() {
                                            acts.push(Act::StopRun);
                                        }
                                    } else if ui.button("Ejecutar todo").on_hover_text("celda por celda en la pestaña activa; para si algo falla").clicked() {
                                        acts.push(Act::RunAll);
                                    }
                                    if ui.small_button("editar").clicked() {
                                        d.nb_edit = Some(nb.text.clone());
                                    }
                                    if ui.small_button("borrar").clicked() {
                                        acts.push(Act::Delete("notebooks", nb.name.clone(), nb.place));
                                    }
                                });
                                ui.separator();
                                let fg = crate::term::default_fg();
                                for (ci, cell) in drive::cells(&nb.text).into_iter().enumerate() {
                                    match cell {
                                        Cell::Text(t) => crate::app::markdown::view(ui, &t),
                                        Cell::Code { lang, code } => {
                                            ui.push_id(("celda", ci), |ui| {
                                                egui::Frame::none().fill(crate::app::pill_bg()).rounding(4.0).inner_margin(egui::Margin::symmetric(8.0, 6.0)).show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.add(egui::Label::new(RichText::new(&code).monospace().size(12.0).color(fg)).wrap());
                                                    if drive::runnable(&lang) {
                                                        ui.horizontal(|ui| {
                                                            if !running_nb && ui.small_button("ejecutar").clicked() {
                                                                acts.push(Act::RunCell(ci));
                                                            }
                                                            if ui.small_button("insertar").clicked() {
                                                                acts.push(Act::InsertCell(ci));
                                                            }
                                                            match d.nb_status.get(&ci) {
                                                                Some(0) => {
                                                                    ui.label(RichText::new("exit 0").size(11.0).color(EXIT_OK));
                                                                }
                                                                Some(e) => {
                                                                    ui.label(RichText::new(format!("exit {e}")).size(11.0).color(EXIT_ERR));
                                                                }
                                                                None => {}
                                                            }
                                                            if d.nb_run.as_ref().is_some_and(|r| r.waiting.is_some_and(|(c, _)| c == ci)) {
                                                                ui.spinner();
                                                            }
                                                        });
                                                    } else {
                                                        small(ui, &format!("{lang} (no se ejecuta)"));
                                                    }
                                                });
                                            });
                                        }
                                    }
                                }
                            } else {
                                ui.horizontal(|ui| {
                                    if ui.small_button("+ notebook").clicked() {
                                        acts.push(Act::NewNotebook);
                                    }
                                });
                                if d.lib.notebooks.is_empty() {
                                    small(ui, "Documentos ejecutables: Markdown con bloques de comandos. También puedes guardar una pestaña como notebook desde la paleta.");
                                }
                                for (i, nb) in d.lib.notebooks.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        if ui.link(RichText::new(&nb.name).size(12.5)).clicked() {
                                            acts.push(Act::OpenNotebook(i));
                                        }
                                        ui.label(RichText::new(nb.place.label()).size(10.5).weak());
                                        let n = drive::cells(&nb.text).iter().filter(|c| matches!(c, Cell::Code { .. })).count();
                                        ui.label(RichText::new(format!("{n} bloques")).size(10.5).weak());
                                    });
                                }
                            }
                        }
                        Tab::Prompts => {
                            if let Some((_, p)) = d.edit_prompt.as_mut() {
                                egui::Frame::none().fill(crate::app::pill_bg()).rounding(4.0).inner_margin(8.0).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let r = ui.add(egui::TextEdit::singleline(&mut p.name).hint_text("nombre").desired_width(ui.available_width()));
                                    fields.push(r.id);
                                    let r = ui.add(
                                        egui::TextEdit::multiline(&mut p.text)
                                            .hint_text("el prompt; usa {{parámetros}} para lo que cambia")
                                            .desired_rows(5)
                                            .desired_width(ui.available_width()),
                                    );
                                    fields.push(r.id);
                                    place_picker(ui, &mut p.place, team_ok);
                                    ui.horizontal(|ui| {
                                        if ui.button("Guardar").clicked() {
                                            acts.push(Act::SavePrompt);
                                        }
                                        if ui.small_button("cancelar").clicked() {
                                            acts.push(Act::Cancel);
                                        }
                                    });
                                });
                            } else if ui.small_button("+ prompt").clicked() {
                                acts.push(Act::EditPrompt(None));
                            }
                            if let Some(f) = d.fill.as_mut().filter(|f| matches!(f.kind, FillKind::Prompt(..))) {
                                egui::Frame::none().fill(crate::app::pill_bg()).rounding(4.0).inner_margin(8.0).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for (k, v) in f.values.iter_mut() {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(k.as_str()).monospace().size(12.0).color(DOT));
                                            let r = ui.add(egui::TextEdit::singleline(v).desired_width(ui.available_width()));
                                            fields.push(r.id);
                                        });
                                    }
                                    ui.horizontal(|ui| {
                                        if ui.button("Usar").clicked() {
                                            acts.push(Act::FillDone(false));
                                        }
                                        if ui.small_button("cancelar").clicked() {
                                            acts.push(Act::Cancel);
                                        }
                                    });
                                });
                            }
                            if d.lib.prompts.is_empty() {
                                small(ui, "Instrucciones que repites (revisar un PR, explicar un error…): úsalas en el chat o como misión del agente.");
                            }
                            for (i, p) in d.lib.prompts.iter().enumerate() {
                                if !hit(&[&p.name, &p.text]) {
                                    continue;
                                }
                                ui.push_id(("pr", i), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&p.name).strong().size(12.5));
                                        ui.label(RichText::new(p.place.label()).size(10.5).weak());
                                        if ui.small_button("al chat").clicked() {
                                            acts.push(Act::UsePrompt(i, false));
                                        }
                                        if ui.small_button("al agente").clicked() {
                                            acts.push(Act::UsePrompt(i, true));
                                        }
                                        if ui.small_button("editar").clicked() {
                                            acts.push(Act::EditPrompt(Some(i)));
                                        }
                                        if ui.small_button("borrar").clicked() {
                                            acts.push(Act::Delete("prompts", p.name.clone(), p.place));
                                        }
                                    });
                                    let preview: String = p.text.chars().take(160).collect();
                                    small(ui, &preview);
                                });
                                ui.add_space(4.0);
                            }
                        }
                        Tab::Envs => {
                            if let Some((_, e)) = d.edit_env.as_mut() {
                                egui::Frame::none().fill(crate::app::pill_bg()).rounding(4.0).inner_margin(8.0).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let r = ui.add(egui::TextEdit::singleline(&mut e.name).hint_text("nombre (staging, prod…)").desired_width(ui.available_width()));
                                    fields.push(r.id);
                                    let mut remove = None;
                                    for (vi, v) in e.vars.iter_mut().enumerate() {
                                        ui.push_id(("var", vi), |ui| {
                                            ui.horizontal(|ui| {
                                                let r = ui.add(egui::TextEdit::singleline(&mut v.key).hint_text("VARIABLE").desired_width(130.0).font(egui::TextStyle::Monospace));
                                                fields.push(r.id);
                                                let r = ui.add(
                                                    egui::TextEdit::singleline(&mut v.value)
                                                        .password(v.secret)
                                                        .hint_text(if v.secret { "secreto (queda en tu Llavero)" } else { "valor" })
                                                        .desired_width(ui.available_width() - 120.0),
                                                );
                                                fields.push(r.id);
                                                ui.checkbox(&mut v.secret, "secreto");
                                                if ui.small_button("quitar").clicked() {
                                                    remove = Some(vi);
                                                }
                                            });
                                        });
                                    }
                                    if let Some(vi) = remove {
                                        e.vars.remove(vi);
                                    }
                                    if ui.small_button("+ variable").clicked() {
                                        e.vars.push(EnvVar { key: String::new(), value: String::new(), secret: false });
                                    }
                                    place_picker(ui, &mut e.place, team_ok);
                                    small(ui, "Los secretos nunca van al archivo (tampoco al del equipo): cada quien pone el suyo y queda en su Llavero.");
                                    ui.horizontal(|ui| {
                                        if ui.button("Guardar").clicked() {
                                            acts.push(Act::SaveEnv);
                                        }
                                        if ui.small_button("cancelar").clicked() {
                                            acts.push(Act::Cancel);
                                        }
                                    });
                                });
                            } else if ui.small_button("+ entorno").clicked() {
                                acts.push(Act::EditEnv(None));
                            }
                            if d.lib.envs.is_empty() {
                                small(ui, "Conjuntos de variables de entorno (por ejemplo, staging y prod) que aplicas a una pestaña con un clic.");
                            }
                            for (i, e) in d.lib.envs.iter().enumerate() {
                                ui.push_id(("env", i), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&e.name).strong().size(12.5));
                                        ui.label(RichText::new(e.place.label()).size(10.5).weak());
                                        if ui.small_button("aplicar a esta pestaña").clicked() {
                                            acts.push(Act::ApplyEnv(i));
                                        }
                                        if ui.small_button("editar").clicked() {
                                            acts.push(Act::EditEnv(Some(i)));
                                        }
                                        if ui.small_button("borrar").clicked() {
                                            acts.push(Act::Delete("envs", e.name.clone(), e.place));
                                        }
                                    });
                                    let keys: Vec<String> = e
                                        .vars
                                        .iter()
                                        .map(|v| if v.secret { format!("{} (secreto)", v.key) } else { v.key.clone() })
                                        .collect();
                                    ui.label(RichText::new(keys.join("  ")).monospace().size(11.0).color(Color32::from_gray(160)));
                                });
                                ui.add_space(4.0);
                            }
                        }
                        Tab::Team => {
                            ui.label(RichText::new("Carpeta del equipo").strong().size(12.5));
                            small(ui, "Una carpeta que compartes con tu equipo: un repo git, Dropbox o iCloud Drive. Los workflows, notebooks, prompts y entornos que guardes «en equipo» van ahí.");
                            let current = crate::config::get().team_dir;
                            let t = d.team_input.get_or_insert(current.clone());
                            ui.horizontal(|ui| {
                                let r = ui.add(egui::TextEdit::singleline(t).hint_text("~/Equipo/yaat").desired_width(ui.available_width() - 70.0));
                                fields.push(r.id);
                                if *t != current && ui.small_button("guardar").clicked() {
                                    acts.push(Act::SaveTeamDir);
                                }
                            });
                            if let Some(dir) = drive::team_dir() {
                                let is_git = dir.join(".git").exists();
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(if is_git { "repo git" } else { "carpeta" }).size(11.0).color(EXIT_OK));
                                    if is_git && ui.button("Sincronizar").on_hover_text("git pull --rebase y push de lo tuyo").clicked() {
                                        acts.push(Act::SyncTeam);
                                    }
                                });
                            } else if !current.is_empty() {
                                ui.label(RichText::new("esa carpeta no existe").size(11.0).color(EXIT_ERR));
                            }
                            ui.add_space(8.0);
                            ui.separator();
                            ui.label(RichText::new("Compartir esta pestaña en vivo").strong().size(12.5));
                            small(ui, "Quien abra el enlace ve tus comandos y su salida mientras trabajas, en solo lectura: no puede escribir en tu terminal. La salida va redactada. El enlace lleva un token; deja de funcionar al dejar de compartir.");
                            match &d.share {
                                Some((s, _, _)) => {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(s.url()).monospace().size(11.5).color(DOT));
                                        if ui.small_button("copiar").clicked() {
                                            ui.ctx().copy_text(s.url());
                                        }
                                    });
                                    ui.label(
                                        RichText::new(if s.watched() { "alguien está mirando" } else { "nadie mirando ahora" })
                                            .size(11.0)
                                            .color(if s.watched() { EXIT_OK } else { Color32::from_gray(140) }),
                                    );
                                    if ui.button("Dejar de compartir").clicked() {
                                        acts.push(Act::StopShare);
                                    }
                                }
                                None => {
                                    ui.checkbox(&mut d.share_lan, "visible en mi red local (si no, solo en esta máquina)");
                                    if ui.button("Compartir la pestaña activa").clicked() {
                                        acts.push(Act::StartShare);
                                    }
                                }
                            }
                        }
                    }
                });
            });
        for id in fields {
            self.register_field(id);
        }
        for a in acts {
            self.drive_apply(a);
        }
    }
}
