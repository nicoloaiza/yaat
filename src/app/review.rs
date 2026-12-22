//! Revisión de cambios (⌘⇧G): el `git diff` del repo del panel activo,
//! por archivo y por hunk. Se puede añadir o descartar cada hunk, comentar
//! y mandar los cambios con tus comentarios al agente o al chat.

use eframe::egui::{self, Color32, RichText};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use super::{YaatApp, DOT, EXIT_ERR, EXIT_OK};
use crate::diff::{self, Area, FileDiff};

/// Tope de líneas pintadas por hunk (el resto se cuenta).
const MAX_LINES: usize = 400;
/// Tope del diff que se manda al agente o al chat.
const MAX_CONTEXT: usize = 48 * 1024;
/// Tope por archivo sin rastrear y para todos ellos juntos (antes de leer).
const MAX_UNTRACKED_FILE: usize = 512 * 1024;
const MAX_UNTRACKED_TOTAL: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct ReviewUi {
    pub open: bool,
    /// Algo cambió (terminó un comando o el agente editó): releer.
    pub stale: bool,
    root: Option<PathBuf>,
    files: Vec<FileDiff>,
    /// Carga de cambios en curso (git + diffs en un hilo, sin bloquear la UI).
    rx: Option<Receiver<ReviewLoaded>>,
    /// Comentario por (archivo, área, hunk).
    comments: HashMap<(String, u8, usize), String>,
    /// Hunk en el que se está escribiendo un comentario.
    commenting: Option<(String, u8, usize)>,
    /// Instrucción para el agente al mandarle la revisión.
    instruction: String,
    /// Búsqueda dentro de los cambios (ruta, líneas del diff o comentarios).
    query: String,
    /// Acción destructiva esperando el segundo clic.
    confirm: Option<String>,
    msg: Option<(bool, String)>,
    collapsed: std::collections::HashSet<String>,
}

fn area_key(a: Area) -> u8 {
    match a {
        Area::Staged => 0,
        Area::Unstaged => 1,
        Area::Untracked => 2,
    }
}

/// Hunks de `f` que coinciden con la búsqueda (ya en minúsculas): todos si
/// la consulta está vacía o coincide con la ruta, o solo los que contienen
/// el texto en sus líneas o en su comentario.
fn visible_hunks(r: &ReviewUi, f: &FileDiff, q_lower: &str) -> Vec<usize> {
    if q_lower.is_empty() || f.path.to_lowercase().contains(q_lower) {
        return (0..f.hunks.len()).collect();
    }
    f.hunks
        .iter()
        .enumerate()
        .filter(|(hi, h)| {
            if diff::hunk_text(h).to_lowercase().contains(q_lower) {
                return true;
            }
            let ckey = (f.path.clone(), area_key(f.area), *hi);
            r.comments
                .get(&ckey)
                .is_some_and(|c| c.to_lowercase().contains(q_lower))
        })
        .map(|(hi, _)| hi)
        .collect()
}

/// (archivos visibles, hunks visibles, archivos totales, hunks totales).
fn review_counts(r: &ReviewUi, q_lower: &str) -> (usize, usize, usize, usize) {
    let (mut vf, mut vh, mut tf, mut th) = (0, 0, 0, 0);
    for f in &r.files {
        tf += 1;
        th += f.hunks.len();
        let hunks = visible_hunks(r, f, q_lower);
        if q_lower.is_empty() || f.path.to_lowercase().contains(q_lower) || !hunks.is_empty() {
            vf += 1;
            vh += hunks.len();
        }
    }
    (vf, vh, tf, th)
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|e| format!("no se pudo ejecutar git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// `git apply` de un parche (por stdin). `extra` = ["--cached"], ["-R"]…
fn git_apply(root: &Path, patch: &str, extra: &[&str]) -> Result<(), String> {
    use std::io::Write;
    let mut child = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("apply")
        .args(extra)
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .ok_or("sin stdin")?
        .write_all(patch.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Lo que devuelve el hilo que lee los cambios del repo.
struct ReviewLoaded {
    cwd: PathBuf,
    root: Option<PathBuf>,
    files: Result<Vec<FileDiff>, String>,
}

fn load_review(cwd: PathBuf) -> ReviewLoaded {
    match git(&cwd, &["rev-parse", "--show-toplevel"]) {
        Ok(top) => {
            let root = PathBuf::from(top.trim());
            let files = load_changes(&root);
            ReviewLoaded {
                cwd,
                root: Some(root),
                files,
            }
        }
        Err(_) => ReviewLoaded {
            cwd,
            root: None,
            files: Ok(Vec::new()),
        },
    }
}

/// Lee todos los cambios del repo: en el índice, sin añadir y nuevos.
pub(super) fn load_changes(root: &Path) -> Result<Vec<FileDiff>, String> {
    let mut files = diff::parse_git(
        &git(root, &["diff", "--cached", "--no-color", "--no-ext-diff"])?,
        Area::Staged,
    );
    files.extend(diff::parse_git(
        &git(root, &["diff", "--no-color", "--no-ext-diff"])?,
        Area::Unstaged,
    ));
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard"])?;
    // Tope global de bytes leídos para todos los no-rastreados: un repo
    // recién generado con miles de archivos no se carga entero en memoria.
    let mut budget = MAX_UNTRACKED_TOTAL;
    for path in untracked.lines().filter(|l| !l.is_empty()).take(200) {
        let full = root.join(path);
        // tamaño ANTES de abrir: un archivo sin rastrear de varios GB (o
        // un dispositivo/FIFO) no se lee; además `read_capped` limita la
        // lectura aunque el archivo crezca entre metadata y lectura.
        let meta_too_big = std::fs::metadata(&full)
            .map(|m| !m.is_file() || m.len() > MAX_UNTRACKED_FILE as u64)
            .unwrap_or(false);
        let (bytes, too_big) = if meta_too_big || budget == 0 {
            (Vec::new(), true)
        } else {
            match crate::fsutil::read_capped(&full, MAX_UNTRACKED_FILE.min(budget)) {
                Ok((b, truncated)) => {
                    budget = budget.saturating_sub(b.len());
                    if truncated {
                        (Vec::new(), true)
                    } else {
                        (b, false)
                    }
                }
                Err(_) => (Vec::new(), false),
            }
        };
        let binary = too_big || bytes.iter().take(8000).any(|&b| b == 0);
        let text = if binary {
            String::new()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let d = diff::unified("", &text, path, 3);
        let mut f = diff::parse_git(
            &format!("diff --git a/{path} b/{path}\nnew file mode 100644\n{d}"),
            Area::Untracked,
        )
        .pop()
        .unwrap_or(FileDiff {
            path: path.to_string(),
            header: Vec::new(),
            hunks: Vec::new(),
            binary,
            area: Area::Untracked,
        });
        f.binary = binary;
        files.push(f);
    }
    Ok(files)
}

/// Un diff pintado: + verde, − rojo, @@ en el color de yaat.
pub(super) fn diff_view(ui: &mut egui::Ui, text: &str, max_lines: usize) {
    let fg = crate::term::default_fg();
    egui::Frame::none()
        .fill(super::pill_bg())
        .rounding(4.0)
        .inner_margin(egui::Margin::symmetric(6.0, 4.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let lines: Vec<&str> = text.lines().collect();
            for l in lines.iter().take(max_lines) {
                let (color, bg) = if l.starts_with("+++") || l.starts_with("---") {
                    (Color32::from_gray(140), None)
                } else if l.starts_with('+') {
                    (EXIT_OK, Some(EXIT_OK.gamma_multiply(0.12)))
                } else if l.starts_with('-') {
                    (EXIT_ERR, Some(EXIT_ERR.gamma_multiply(0.12)))
                } else if l.starts_with("@@") {
                    (DOT, None)
                } else {
                    (fg.gamma_multiply(0.8), None)
                };
                let mut t = RichText::new(if l.is_empty() { " " } else { l })
                    .monospace()
                    .size(11.5)
                    .color(color);
                if let Some(bg) = bg {
                    t = t.background_color(bg);
                }
                ui.add(egui::Label::new(t).wrap_mode(egui::TextWrapMode::Truncate));
            }
            if lines.len() > max_lines {
                ui.label(
                    RichText::new(format!("… {} líneas más", lines.len() - max_lines))
                        .size(11.0)
                        .weak(),
                );
            }
        });
}

enum Act {
    Refresh,
    StageFile(String),
    UnstageFile(String),
    DiscardFile(String, Area),
    StageHunk(usize, usize),
    UnstageHunk(usize, usize),
    DiscardHunk(usize, usize),
    HunkToChat(usize, usize),
    AllToChat,
    ToAgent,
    Close,
}

impl YaatApp {
    pub(super) fn toggle_review(&mut self) {
        if self.review.open {
            self.review.open = false;
        } else {
            self.review.open = true;
            self.review_refresh();
        }
    }

    /// Relee los cambios del repo del panel activo en un hilo (git y la
    /// lectura de no-rastreados no bloquean la UI); el resultado llega a
    /// `review_poll`.
    pub(super) fn review_refresh(&mut self) {
        let cwd = crate::layout::resolve_dir(&self.pane_dir(self.active));
        self.review.confirm = None;
        let (tx, rx) = channel();
        self.review.rx = Some(rx);
        let notify = Self::notifier(&self.ctx);
        std::thread::spawn(move || {
            let loaded = load_review(cwd);
            let _ = tx.send(loaded);
            notify();
        });
    }

    /// Aplica la carga de cambios si el hilo ya terminó.
    fn review_poll(&mut self) {
        let Some(rx) = self.review.rx.as_ref() else {
            return;
        };
        let loaded = match rx.try_recv() {
            Ok(loaded) => loaded,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.review.rx = None;
                self.review.msg = Some((false, "no se pudieron leer los cambios".into()));
                return;
            }
        };
        self.review.rx = None;
        let r = &mut self.review;
        match loaded.root {
            Some(root) => {
                match loaded.files {
                    Ok(files) => {
                        if files.is_empty() {
                            r.msg = Some((true, "sin cambios: el árbol está limpio".into()));
                        } else if r
                            .msg
                            .as_ref()
                            .is_some_and(|(ok, m)| !*ok || m.starts_with("sin cambios"))
                        {
                            r.msg = None;
                        }
                        r.files = files;
                    }
                    Err(e) => r.msg = Some((false, e)),
                }
                r.root = Some(root);
            }
            None => {
                r.root = None;
                r.files.clear();
                r.msg = Some((
                    false,
                    format!(
                        "{} no está en un repo git",
                        crate::layout::tilde(&loaded.cwd.display().to_string())
                    ),
                ));
            }
        }
    }

    /// El texto que va al agente o al chat: diffs y comentarios.
    fn review_context(&self, only: Option<(usize, usize)>) -> String {
        let r = &self.review;
        let mut s = String::new();
        for (fi, f) in r.files.iter().enumerate() {
            if only.is_some_and(|(o, _)| o != fi) {
                continue;
            }
            let area = match f.area {
                Area::Staged => "en el índice",
                Area::Unstaged => "sin añadir",
                Area::Untracked => "archivo nuevo",
            };
            s.push_str(&format!("### {} ({area})\n", f.path));
            for (hi, h) in f.hunks.iter().enumerate() {
                if only.is_some_and(|(_, oh)| oh != hi) {
                    continue;
                }
                s.push_str("```diff\n");
                s.push_str(&diff::hunk_text(h));
                s.push_str("```\n");
                if let Some(c) = r
                    .comments
                    .get(&(f.path.clone(), area_key(f.area), hi))
                    .filter(|c| !c.trim().is_empty())
                {
                    s.push_str(&format!(
                        "COMENTARIO DEL USUARIO sobre este hunk: {}\n",
                        c.trim()
                    ));
                }
            }
            s.push('\n');
        }
        if s.len() > MAX_CONTEXT {
            crate::text::truncate_chars(&mut s, MAX_CONTEXT);
            s.push_str("\n…(diff recortado)");
        }
        s
    }

    fn review_apply(&mut self, act: Act) {
        let Some(root) = self.review.root.clone() else {
            if let Act::Close = act {
                self.review.open = false;
            }
            return;
        };
        // las destructivas piden un segundo clic
        let key = match &act {
            Act::DiscardFile(p, _) => Some(format!("file:{p}")),
            Act::DiscardHunk(f, h) => Some(format!("hunk:{f}:{h}")),
            _ => None,
        };
        if let Some(k) = key {
            if self.review.confirm.as_deref() != Some(&k) {
                self.review.confirm = Some(k);
                self.review.msg = Some((
                    false,
                    "otro clic en «descartar» para confirmar: no se puede deshacer".into(),
                ));
                return;
            }
        }
        let res: Result<String, String> = match act {
            Act::Refresh => Ok(String::new()),
            Act::Close => {
                self.review.open = false;
                return;
            }
            Act::StageFile(p) => {
                git(&root, &["add", "--", &p]).map(|_| format!("{p} añadido al índice"))
            }
            Act::UnstageFile(p) => git(&root, &["restore", "--staged", "--", &p])
                .map(|_| format!("{p} fuera del índice")),
            Act::DiscardFile(p, area) => match area {
                Area::Untracked => std::fs::remove_file(root.join(&p))
                    .map(|_| format!("{p} borrado"))
                    .map_err(|e| e.to_string()),
                Area::Unstaged => git(&root, &["restore", "--", &p])
                    .map(|_| format!("cambios de {p} descartados")),
                Area::Staged => git(&root, &["restore", "--staged", "--worktree", "--", &p])
                    .map(|_| format!("cambios de {p} descartados")),
            },
            Act::StageHunk(f, h) | Act::UnstageHunk(f, h) | Act::DiscardHunk(f, h) => {
                let file = &self.review.files[f];
                let patch = file.hunk_patch(h).unwrap_or_default();
                let args: &[&str] = match (&act, file.area) {
                    (Act::StageHunk(..), _) => &["--cached"],
                    (Act::UnstageHunk(..), _) => &["--cached", "-R"],
                    (_, Area::Staged) => &["--cached", "-R"],
                    _ => &["-R"],
                };
                let done = match act {
                    Act::StageHunk(..) => "hunk añadido al índice",
                    Act::UnstageHunk(..) => "hunk sacado del índice",
                    _ => "hunk descartado",
                };
                git_apply(&root, &patch, args).map(|_| done.to_string())
            }
            Act::HunkToChat(f, h) => {
                let text = self.review_context(Some((f, h)));
                let label = format!("diff {}", self.review.files[f].path);
                self.chat_attach_text(&label, &text);
                return;
            }
            Act::AllToChat => {
                let text = self.review_context(None);
                self.chat_attach_text("cambios del repo", &text);
                return;
            }
            Act::ToAgent => {
                let secrets =
                    crate::secrets::all_secrets(&crate::config::get(), &self.drive.lib.envs);
                let ctx = crate::secrets::redact(&self.review_context(None), &secrets);
                let ins = self.review.instruction.trim();
                let ins = if ins.is_empty() {
                    "Revisa estos cambios y atiende mis comentarios (si no hay, busca errores y corrígelos)."
                } else {
                    ins
                };
                let mission = format!(
                    "{ins}\n\nRepo: {}\nCambios (diff) con mis comentarios:\n\n{ctx}",
                    root.display()
                );
                self.launch_agent_with(mission);
                self.review.comments.clear();
                return;
            }
        };
        self.review.confirm = None;
        match res {
            Ok(m) => {
                self.review_refresh();
                if !m.is_empty() {
                    self.review.msg = Some((true, m));
                }
            }
            Err(e) => self.review.msg = Some((false, e)),
        }
    }

    pub(super) fn render_review(&mut self, ctx: &egui::Context) {
        self.review_poll();
        if !self.review.open {
            return;
        }
        let mut acts: Vec<Act> = Vec::new();
        let mut fields: Vec<egui::Id> = Vec::new();
        let q_lower = self.review.query.trim().to_lowercase();
        let viewing: Vec<(usize, Vec<usize>)> = self
            .review
            .files
            .iter()
            .enumerate()
            .filter_map(|(fi, f)| {
                let path_match = !q_lower.is_empty() && f.path.to_lowercase().contains(&q_lower);
                let hunks = if path_match {
                    (0..f.hunks.len()).collect()
                } else {
                    visible_hunks(&self.review, f, &q_lower)
                };
                if q_lower.is_empty() || path_match || !hunks.is_empty() {
                    Some((fi, hunks))
                } else {
                    None
                }
            })
            .collect();
        // nunca más de la mitad de la ventana: la terminal sigue usable
        let max_w = (ctx.screen_rect().width() * 0.55).max(380.0);
        egui::SidePanel::right("yaat_review")
            .resizable(true)
            .default_width(620.0_f32.min(max_w))
            .min_width(380.0)
            .max_width(max_w)
            .frame(
                egui::Frame::default()
                    .fill(super::window_bg())
                    .inner_margin(egui::Margin::symmetric(10.0, 8.0)),
            )
            .show(ctx, |ui| {
                let r = &mut self.review;
                let (add, del) = r.files.iter().fold((0, 0), |(a, d), f| {
                    let (x, y) = f.counts();
                    (a + x, d + y)
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Cambios").strong().color(DOT));
                    if let Some(root) = &r.root {
                        ui.label(
                            RichText::new(crate::layout::tilde(&root.display().to_string()))
                                .size(11.0)
                                .monospace()
                                .weak(),
                        );
                    }
                    ui.label(RichText::new(format!("+{add}")).size(11.0).color(EXIT_OK));
                    ui.label(RichText::new(format!("−{del}")).size(11.0).color(EXIT_ERR));
                    if ui.small_button("actualizar").clicked() {
                        acts.push(Act::Refresh);
                    }
                    if ui.small_button("cerrar").clicked() {
                        acts.push(Act::Close);
                    }
                });
                ui.horizontal(|ui| {
                    let query = ui.add(
                        egui::TextEdit::singleline(&mut r.query)
                            .hint_text("buscar en ruta, diff o comentarios…")
                            .desired_width(260.0),
                    );
                    fields.push(query.id);
                    if !r.query.trim().is_empty() {
                        let (vf, vh, tf, th) = review_counts(r, &q_lower);
                        ui.label(
                            RichText::new(format!("{vf}/{tf} archivos · {vh}/{th} hunks"))
                                .size(10.5)
                                .weak(),
                        );
                        if ui.small_button("x").on_hover_text("limpiar búsqueda").clicked() {
                            r.query.clear();
                        }
                    }
                });
                if !r.files.is_empty() {
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut r.instruction)
                                .hint_text("qué quieres que haga el agente con estos cambios…")
                                .desired_width(ui.available_width() - 190.0),
                        );
                        fields.push(resp.id);
                        let n = r.comments.values().filter(|c| !c.trim().is_empty()).count();
                        let label = if n > 0 {
                            format!("al agente ({n} coment.)")
                        } else {
                            "al agente".into()
                        };
                        if ui.small_button(label).clicked() {
                            acts.push(Act::ToAgent);
                        }
                        if ui.small_button("al chat").clicked() {
                            acts.push(Act::AllToChat);
                        }
                    });
                }
                if let Some((ok, m)) = &r.msg {
                    ui.label(RichText::new(m).size(11.0).color(if *ok { EXIT_OK } else { EXIT_ERR }));
                }
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if viewing.is_empty() && !r.files.is_empty() {
                        ui.label(RichText::new("ningún cambio coincide con la búsqueda").size(11.0).weak());
                    }
                    for (fi, hunks) in &viewing {
                        let fi = *fi;
                        let f = &r.files[fi];
                        let (a, d) = f.counts();
                        let id = format!("{}:{}", area_key(f.area), f.path);
                        let collapsed = r.collapsed.contains(&id);
                        ui.horizontal(|ui| {
                            let (tag, color) = match f.area {
                                Area::Staged => ("en índice", EXIT_OK),
                                Area::Unstaged => ("modificado", DOT),
                                Area::Untracked => ("nuevo", Color32::from_rgb(120, 170, 255)),
                            };
                            if ui
                                .small_button(if collapsed { "+" } else { "−" })
                                .on_hover_text(if collapsed { "mostrar" } else { "ocultar" })
                                .clicked()
                            {
                                if collapsed {
                                    r.collapsed.remove(&id);
                                } else {
                                    r.collapsed.insert(id.clone());
                                }
                            }
                            ui.label(RichText::new(&f.path).monospace().size(12.0).strong());
                            ui.label(RichText::new(tag).size(10.5).color(color));
                            ui.label(RichText::new(format!("+{a} −{d}")).size(10.5).weak());
                            match f.area {
                                Area::Staged => {
                                    if ui.small_button("sacar del índice").clicked() {
                                        acts.push(Act::UnstageFile(f.path.clone()));
                                    }
                                }
                                _ => {
                                    if ui.small_button("añadir").on_hover_text("git add").clicked() {
                                        acts.push(Act::StageFile(f.path.clone()));
                                    }
                                }
                            }
                            let armed = r.confirm.as_deref() == Some(&format!("file:{}", f.path));
                            let t = RichText::new(if armed { "¿descartar?" } else { "descartar" })
                                .color(if armed { EXIT_ERR } else { Color32::from_gray(170) });
                            if ui.small_button(t).clicked() {
                                acts.push(Act::DiscardFile(f.path.clone(), f.area));
                            }
                        });
                        if collapsed && q_lower.is_empty() {
                            continue;
                        }
                        if f.binary {
                            ui.label(RichText::new("archivo binario o muy grande").size(11.0).weak());
                        }
                        for hi in hunks.iter().copied() {
                            let Some(h) = f.hunks.get(hi) else { continue };
                            let ckey = (f.path.clone(), area_key(f.area), hi);
                            ui.push_id((fi, hi), |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&h.header).monospace().size(11.0).color(DOT));
                                    if f.area != Area::Untracked {
                                        match f.area {
                                            Area::Staged => {
                                                if ui.small_button("sacar").on_hover_text("sacar este hunk del índice").clicked() {
                                                    acts.push(Act::UnstageHunk(fi, hi));
                                                }
                                            }
                                            _ => {
                                                if ui.small_button("añadir").on_hover_text("añadir solo este hunk").clicked() {
                                                    acts.push(Act::StageHunk(fi, hi));
                                                }
                                            }
                                        }
                                        let armed = r.confirm.as_deref() == Some(&format!("hunk:{fi}:{hi}"));
                                        let t = RichText::new(if armed { "¿descartar?" } else { "descartar" })
                                            .color(if armed { EXIT_ERR } else { Color32::from_gray(170) });
                                        if ui.small_button(t).clicked() {
                                            acts.push(Act::DiscardHunk(fi, hi));
                                        }
                                    }
                                    let has = r.comments.get(&ckey).is_some_and(|c| !c.trim().is_empty());
                                    if ui.small_button(if has { "editar comentario" } else { "comentar" }).clicked() {
                                        r.commenting = Some(ckey.clone());
                                        r.comments.entry(ckey.clone()).or_default();
                                    }
                                    if ui.small_button("al chat").clicked() {
                                        acts.push(Act::HunkToChat(fi, hi));
                                    }
                                });
                                diff_view(ui, &diff::hunk_text(h).lines().skip(1).collect::<Vec<_>>().join("\n"), MAX_LINES);
                                if r.comments.contains_key(&ckey) {
                                    let c = r.comments.entry(ckey.clone()).or_default();
                                    let resp = ui.add(
                                        egui::TextEdit::multiline(c)
                                            .hint_text("tu comentario para el agente sobre este cambio…")
                                            .desired_rows(2)
                                            .desired_width(ui.available_width()),
                                    );
                                    fields.push(resp.id);
                                    if r.commenting.as_ref() == Some(&ckey) {
                                        resp.request_focus();
                                        r.commenting = None;
                                    }
                                }
                            });
                            ui.add_space(4.0);
                        }
                        ui.add_space(6.0);
                    }
                });
            });
        for id in fields {
            self.register_field(id);
        }
        for a in acts {
            self.review_apply(a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_review() -> ReviewUi {
        let mut r = ReviewUi::default();
        let h1 = diff::parse_git(
            "diff --git a/src/main.rs b/src/main.rs\n--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-let viejo = 1;\n+let nuevo = 2;\n",
            Area::Unstaged,
        );
        let h2 = diff::parse_git(
            "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-hola\n+adiós\n",
            Area::Staged,
        );
        r.files = h1.into_iter().chain(h2).collect();
        r
    }

    #[test]
    fn busca_en_ruta_lineas_y_comentarios() {
        let mut r = sample_review();
        assert_eq!(review_counts(&r, ""), (2, 2, 2, 2));
        assert_eq!(review_counts(&r, "main.rs"), (1, 1, 2, 2));
        assert_eq!(review_counts(&r, "nuevo"), (1, 1, 2, 2));
        assert_eq!(review_counts(&r, "adiós"), (1, 1, 2, 2));
        assert_eq!(review_counts(&r, "no-existe"), (0, 0, 2, 2));
        // un comentario también cuenta como coincidencia
        r.comments.insert(
            ("README.md".into(), area_key(Area::Staged), 0),
            "revisar esta línea".into(),
        );
        assert_eq!(review_counts(&r, "revisar"), (1, 1, 2, 2));
        let readme = r.files.iter().find(|f| f.path == "README.md").unwrap();
        assert_eq!(visible_hunks(&r, readme, "revisar"), vec![0]);
    }
}
