use super::*;

impl YaatApp {
    /// Prompt o workflow con parámetros: abrir el formulario, o aplicar si no tiene.
    pub(super) fn begin_fill(&mut self, kind: FillKind) {
        let text = match &kind {
            FillKind::Workflow(i) => self.drive.lib.workflows.get(*i).map(|w| w.command.clone()),
            FillKind::Prompt(i, _) => self.drive.lib.prompts.get(*i).map(|p| p.text.clone()),
        };
        let Some(text) = text else { return };
        let names = drive::params(&text);
        let defaults: Vec<(String, String)> = names
            .iter()
            .map(|n| {
                let d = match &kind {
                    FillKind::Workflow(i) => self.drive.lib.workflows[*i]
                        .args
                        .iter()
                        .find(|a| &a.name == n)
                        .map(|a| a.default.clone())
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                (n.clone(), d)
            })
            .collect();
        self.drive.fill = Some(Fill {
            kind,
            values: defaults,
            quote: true,
        });
        if names.is_empty() {
            // nada que preguntar: se usa ya (insertar para revisar)
            self.drive_apply(Act::FillDone(false));
        }
    }

    pub(super) fn drive_apply(&mut self, act: Act) {
        let team_ok = drive::team_dir().is_some();
        match act {
            Act::Reload => self.drive.lib = drive::load(),
            Act::Close => self.drive.open = false,
            Act::Cancel => {
                let d = &mut self.drive;
                d.fill = None;
                d.edit_wf = None;
                d.edit_prompt = None;
                d.edit_env = None;
            }
            Act::RunWorkflow(i) => self.begin_fill(FillKind::Workflow(i)),
            Act::FillDone(run) => {
                let Some(f) = self.drive.fill.take() else {
                    return;
                };
                match f.kind {
                    FillKind::Workflow(i) => {
                        if let Some(w) = self.drive.lib.workflows.get(i).cloned() {
                            let cmd = w.render(&f.values, f.quote);
                            self.drive_run(&cmd, run);
                        }
                    }
                    FillKind::Prompt(i, agent) => {
                        if let Some(p) = self.drive.lib.prompts.get(i).cloned() {
                            let text = drive::fill(&p.text, &f.values);
                            if agent {
                                self.launch_agent_with(text);
                            } else {
                                self.chat_send_text(String::new());
                                self.chat.input = text;
                            }
                        }
                    }
                }
            }
            Act::EditWorkflow(i) => {
                self.drive.edit_wf = Some(match i.and_then(|i| self.drive.lib.workflows.get(i)) {
                    Some(w) => (Some((w.name.clone(), w.place)), w.clone()),
                    None => (None, Workflow::new("", "", Place::Personal)),
                });
            }
            Act::SaveWorkflow => {
                let Some((orig, mut w)) = self.drive.edit_wf.take() else {
                    return;
                };
                if w.name.trim().is_empty() || w.command.trim().is_empty() {
                    self.drive.msg = Some((false, "falta el nombre o el comando".into()));
                    self.drive.edit_wf = Some((orig, w));
                    return;
                }
                if w.place == Place::Team && !team_ok {
                    w.place = Place::Personal;
                }
                w.sync_args();
                match drive::save_workflow(&w) {
                    Ok(_) => {
                        if let Some((n, p)) = orig {
                            if drive::slug(&n) != drive::slug(&w.name) || p != w.place {
                                let _ = drive::delete("workflows", &n, p);
                            }
                        }
                        self.drive.msg = Some((
                            true,
                            format!("workflow «{}» guardado ({})", w.name, w.place.label()),
                        ));
                        self.drive.lib = drive::load();
                    }
                    Err(e) => {
                        self.drive.msg = Some((false, e));
                        self.drive.edit_wf = Some((orig, w));
                    }
                }
            }
            Act::Delete(kind, name, place) => {
                let key = format!("{kind}:{name}:{}", place.label());
                if self.drive.confirm.as_deref() != Some(&key) {
                    self.drive.confirm = Some(key);
                    self.drive.msg =
                        Some((false, format!("otro clic en «borrar» para borrar «{name}»")));
                    return;
                }
                self.drive.confirm = None;
                self.drive.msg = Some(match drive::delete(kind, &name, place) {
                    Ok(()) => (true, format!("«{name}» borrado")),
                    Err(e) => (false, e),
                });
                if kind == "notebooks" {
                    self.drive.nb = None;
                }
                self.drive.lib = drive::load();
            }
            Act::OpenNotebook(i) => {
                self.drive.nb = Some(i);
                self.drive.nb_edit = None;
                self.drive.nb_new = None;
                self.drive.nb_status.clear();
            }
            Act::NewNotebook => {
                self.drive.nb = None;
                self.drive.nb_new = Some(("Notebook nuevo".into(), Place::Personal));
                self.drive.nb_edit = Some(
                    "# Notebook nuevo\n\nExplica aquí qué hace cada paso.\n\n```sh\necho hola\n```\n".into(),
                );
            }
            Act::SaveNotebook => {
                let Some(text) = self.drive.nb_edit.clone() else {
                    return;
                };
                let title = text
                    .lines()
                    .find_map(|l| l.strip_prefix("# "))
                    .map(|t| t.trim().to_string());
                // (nombre, carpeta anterior si ya existía) para poder
                // borrar el archivo viejo en SU carpeta, no en la nueva.
                let (name, place, old) = match (
                    &self.drive.nb_new,
                    self.drive.nb.and_then(|i| self.drive.lib.notebooks.get(i)),
                ) {
                    (Some((n, p)), _) => (title.unwrap_or_else(|| n.clone()), *p, None),
                    (None, Some(nb)) => (
                        title.unwrap_or_else(|| nb.name.clone()),
                        nb.place,
                        Some((nb.name.clone(), nb.place)),
                    ),
                    _ => return,
                };
                let place = if place == Place::Team && !team_ok {
                    Place::Personal
                } else {
                    place
                };
                let nb = Notebook {
                    name: name.clone(),
                    text,
                    place,
                };
                match drive::save_notebook(&nb) {
                    Ok(_) => {
                        if let Some((o, old_place)) = old {
                            // cambió el nombre O la carpeta (p. ej. el
                            // equipo ya no está disponible y se forzó a
                            // Personal): el archivo viejo queda en
                            // `old_place`, hay que borrarlo DE AHÍ.
                            if drive::slug(&o) != drive::slug(&name) || old_place != place {
                                let _ = drive::delete("notebooks", &o, old_place);
                            }
                        }
                        self.drive.lib = drive::load();
                        self.drive.nb = self
                            .drive
                            .lib
                            .notebooks
                            .iter()
                            .position(|n| n.name == name && n.place == place);
                        self.drive.nb_edit = None;
                        self.drive.nb_new = None;
                        self.drive.msg = Some((true, format!("notebook «{name}» guardado")));
                    }
                    Err(e) => self.drive.msg = Some((false, e)),
                }
            }
            Act::RunCell(c) | Act::InsertCell(c) => {
                let run = matches!(act, Act::RunCell(_));
                let Some(nb) = self.drive.nb.and_then(|i| self.drive.lib.notebooks.get(i)) else {
                    return;
                };
                if let Some(Cell::Code { code, .. }) = drive::cells(&nb.text).get(c) {
                    // la celda entera, tal cual (ni se parte por línea ni se
                    // quitan comentarios/vacías: eso rompería for/if/heredocs)
                    let code = code.trim_end_matches('\n').to_string();
                    if code.trim().is_empty() {
                        return;
                    }
                    if !run {
                        self.drive_run(&code, false);
                    } else {
                        self.drive.nb_status.remove(&c);
                        self.drive.nb_run = Some(NbRun {
                            session_uid: self.sessions[self.active].uid,
                            queue: VecDeque::from([(c, code)]),
                            waiting: None,
                            last_cell: String::new(),
                        });
                    }
                }
            }
            Act::RunAll => {
                let Some(nb) = self.drive.nb.and_then(|i| self.drive.lib.notebooks.get(i)) else {
                    return;
                };
                let mut queue = VecDeque::new();
                for (i, cell) in drive::cells(&nb.text).into_iter().enumerate() {
                    if let Cell::Code { lang, code } = cell {
                        if drive::runnable(&lang) {
                            let code = code.trim_end_matches('\n').to_string();
                            if !code.trim().is_empty() {
                                queue.push_back((i, code));
                            }
                        }
                    }
                }
                self.drive.nb_status.clear();
                self.drive.nb_run = Some(NbRun {
                    session_uid: self.sessions[self.active].uid,
                    queue,
                    waiting: None,
                    last_cell: String::new(),
                });
                self.drive.msg = Some((
                    true,
                    "ejecutando el notebook en la pestaña activa; se detiene si algo falla".into(),
                ));
            }
            Act::StopRun => {
                self.drive.nb_run = None;
                self.drive.msg = Some((false, "ejecución detenida".into()));
            }
            Act::EditPrompt(i) => {
                self.drive.edit_prompt =
                    Some(match i.and_then(|i| self.drive.lib.prompts.get(i)) {
                        Some(p) => (Some((p.name.clone(), p.place)), p.clone()),
                        None => (
                            None,
                            Prompt {
                                name: String::new(),
                                text: String::new(),
                                place: Place::Personal,
                            },
                        ),
                    });
            }
            Act::SavePrompt => {
                let Some((orig, mut p)) = self.drive.edit_prompt.take() else {
                    return;
                };
                if p.name.trim().is_empty() || p.text.trim().is_empty() {
                    self.drive.msg = Some((false, "falta el nombre o el texto".into()));
                    self.drive.edit_prompt = Some((orig, p));
                    return;
                }
                if p.place == Place::Team && !team_ok {
                    p.place = Place::Personal;
                }
                match drive::save_prompt(&p) {
                    Ok(_) => {
                        if let Some((n, pl)) = orig {
                            if drive::slug(&n) != drive::slug(&p.name) || pl != p.place {
                                let _ = drive::delete("prompts", &n, pl);
                            }
                        }
                        self.drive.msg = Some((true, format!("prompt «{}» guardado", p.name)));
                        self.drive.lib = drive::load();
                    }
                    Err(e) => {
                        self.drive.msg = Some((false, e));
                        self.drive.edit_prompt = Some((orig, p));
                    }
                }
            }
            Act::UsePrompt(i, agent) => self.begin_fill(FillKind::Prompt(i, agent)),
            Act::EditEnv(i) => {
                self.drive.edit_env = Some(match i.and_then(|i| self.drive.lib.envs.get(i)) {
                    Some(e) => (Some((e.name.clone(), e.place)), e.clone()),
                    None => (
                        None,
                        EnvSet {
                            name: String::new(),
                            vars: vec![EnvVar {
                                key: String::new(),
                                value: String::new(),
                                secret: false,
                            }],
                            place: Place::Personal,
                        },
                    ),
                });
            }
            Act::SaveEnv => {
                let Some((orig, mut e)) = self.drive.edit_env.take() else {
                    return;
                };
                e.vars.retain(|v| !v.key.trim().is_empty());
                let bad: Vec<String> = e
                    .vars
                    .iter()
                    .filter(|v| !drive::valid_key(v.key.trim()))
                    .map(|v| v.key.clone())
                    .collect();
                if e.name.trim().is_empty() || !bad.is_empty() {
                    self.drive.msg = Some((
                        false,
                        if bad.is_empty() {
                            "falta el nombre del entorno".into()
                        } else {
                            format!("nombres de variable no válidos: {}", bad.join(", "))
                        },
                    ));
                    self.drive.edit_env = Some((orig, e));
                    return;
                }
                for v in &mut e.vars {
                    v.key = v.key.trim().to_string();
                }
                if e.place == Place::Team && !team_ok {
                    e.place = Place::Personal;
                }
                match drive::save_env(&e) {
                    Ok(_) => {
                        if let Some((n, pl)) = orig {
                            if drive::slug(&n) != drive::slug(&e.name) || pl != e.place {
                                let _ = drive::delete("envs", &n, pl);
                            }
                        }
                        self.drive.msg = Some((
                            true,
                            format!(
                                "entorno «{}» guardado (los secretos, en tu Llavero)",
                                e.name
                            ),
                        ));
                        self.drive.lib = drive::load();
                    }
                    Err(err) => {
                        self.drive.msg = Some((false, err));
                        self.drive.edit_env = Some((orig, e));
                    }
                }
            }
            Act::ApplyEnv(i) => self.apply_env(i),
            Act::SaveTeamDir => {
                let Some(t) = self.drive.team_input.take() else {
                    return;
                };
                let mut c = crate::config::get();
                c.team_dir = t.trim().to_string();
                self.drive.msg = Some(match crate::config::save(c) {
                    Ok(_) if t.trim().is_empty() => (true, "sin carpeta de equipo".into()),
                    Ok(_) if drive::team_dir().is_some() => {
                        (true, "carpeta del equipo lista".into())
                    }
                    Ok(_) => (false, "guardada, pero esa carpeta no existe".into()),
                    Err(e) => (false, e),
                });
                self.drive.lib = drive::load();
            }
            Act::SyncTeam => {
                self.drive.msg = Some(match drive::sync_team() {
                    Ok(m) => (true, m),
                    Err(e) => (false, e),
                });
                self.drive.lib = drive::load();
            }
            Act::StartShare => self.start_share(),
            Act::StopShare => self.stop_share(),
        }
    }

    /// Aplica un entorno a la pestaña activa (por un archivo temporal 600
    /// que se borra enseguida: los valores no quedan en pantalla).
    pub(in crate::app) fn apply_env(&mut self, i: usize) {
        let Some(e) = self.drive.lib.envs.get(i).cloned() else {
            return;
        };
        let idx = self.active;
        if self.sessions[idx].term.remote_host.is_some() {
            self.show_toast("los entornos se aplican en pestañas locales, no por ssh".into());
            return;
        }
        let (exports, missing) = e.exports();
        if exports.is_empty() {
            self.show_toast("el entorno no tiene variables que aplicar".into());
            return;
        }
        // si no hay un prompt abierto (un programa está corriendo), no hay
        // dónde meter el `source`: el archivo con los secretos se quedaría
        // en disco esperando a que alguien lo ejecute.
        if !self.sessions[idx].term.open_prompt() {
            self.show_toast(
                "la pestaña está ocupada: espera a que termine antes de aplicar el entorno".into(),
            );
            return;
        }
        let (mut f, path) =
            match crate::secrets::secure_temp_file(&format!("yaat-env-{}", self.sessions[idx].uid))
            {
                Ok(v) => v,
                Err(_) => {
                    self.show_toast("no se pudo preparar el entorno".into());
                    return;
                }
            };
        if std::io::Write::write_all(&mut f, exports.as_bytes()).is_err() {
            // no se mandó al PTY: nadie va a correr el `rm -f`, hay que
            // borrarlo aquí mismo.
            let _ = std::fs::remove_file(&path);
            self.show_toast("no se pudo preparar el entorno".into());
            return;
        }
        // de aquí en más el propio comando (ya camino al PTY) se encarga de
        // borrar el archivo con `rm -f` justo después de leerlo.
        let p = drive::shell_quote(&path.display().to_string());
        let cmd = format!("source {p}; rm -f {p}  # entorno: {}", e.name);
        let s = &mut self.sessions[idx];
        let mut bytes = vec![0x15];
        bytes.extend_from_slice(cmd.as_bytes());
        bytes.push(b'\r');
        s.pty.write(&bytes);
        self.show_toast(if missing.is_empty() {
            format!("entorno «{}» aplicado a esta pestaña", e.name)
        } else {
            format!(
                "entorno «{}» aplicado; faltan en tu Llavero: {} (edítalo para ponerlos)",
                e.name,
                missing.join(", ")
            )
        });
    }
}
