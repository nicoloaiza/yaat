//! Archivos (⌘⇧O): árbol del proyecto a la izquierda y editor de código a
//! la derecha, con resaltado, guardar (⌘S) y vista previa de Markdown.

use eframe::egui::{self, Color32, RichText};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::SystemTime;

use super::{YaatApp, DOT, EXIT_ERR, EXIT_OK};
use crate::highlight::{self, Kind, Lang};

/// Archivos más grandes no se abren en el editor.
const MAX_FILE: u64 = 2 * 1024 * 1024;
/// Entradas de una carpeta: (nombre, es_carpeta).
type DirEntries = Vec<(String, bool)>;
type ListingRx = Receiver<DirEntries>;

/// Entradas que se leen como mucho de una carpeta (el resto se ignora).
const MAX_DIR_ENTRIES: usize = 2_000;
/// Carpetas que no se recorren al buscar por nombre.
const SKIP: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "dist",
    "build",
    "__pycache__",
    ".next",
    "Pods",
    "DerivedData",
];

pub(super) fn code_id(path: &Path) -> egui::Id {
    egui::Id::new("yaat_code").with(path)
}

/// Campo de búsqueda dentro del archivo abierto.
pub(super) fn code_find_id(path: &Path) -> egui::Id {
    egui::Id::new("yaat_code_find").with(path)
}

/// Coincidencias de `query` en `text` (sin distinguir mayúsculas ASCII),
/// como rangos de bytes `(inicio, fin)`. Vacío si la consulta está vacía.
pub(super) fn find_matches(text: &str, query: &str) -> Vec<(usize, usize)> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let hay = text.to_ascii_lowercase();
    let needle = q.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0usize;
    while from <= hay.len() {
        let Some(pos) = hay[from..].find(&needle) else {
            break;
        };
        let start = from + pos;
        let end = start + needle.len();
        if text.is_char_boundary(start) && text.is_char_boundary(end) {
            out.push((start, end));
        }
        from = end.max(start + 1);
        if from >= hay.len() {
            break;
        }
        while from < hay.len() && !hay.is_char_boundary(from) {
            from += 1;
        }
    }
    out
}

/// Índice de la siguiente coincidencia (o anterior) a partir del cursor
/// en caracteres; da la vuelta al llegar al final.
pub(super) fn step_match(
    matches: &[(usize, usize)],
    text: &str,
    cursor_char: usize,
    forward: bool,
) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let starts: Vec<usize> = matches
        .iter()
        .map(|(a, _)| text[..*a].chars().count())
        .collect();
    if forward {
        starts.iter().position(|&s| s >= cursor_char).or(Some(0))
    } else {
        starts
            .iter()
            .rposition(|&s| s < cursor_char)
            .or(Some(matches.len() - 1))
    }
}

pub(super) struct Buffer {
    pub path: PathBuf,
    pub text: String,
    saved: String,
    mtime: Option<SystemTime>,
    lang: Lang,
    preview: bool,
    /// Cambió en disco mientras tenías cambios sin guardar.
    conflict: bool,
    /// Búsqueda dentro del archivo (`⌘F` con el editor enfocado).
    find: String,
    find_idx: usize,
}

impl Buffer {
    fn dirty(&self) -> bool {
        self.text != self.saved
    }
}

#[derive(Default)]
pub(super) struct FilesUi {
    pub open: bool,
    root: Option<PathBuf>,
    expanded: HashSet<PathBuf>,
    /// Contenido de cada carpeta abierta (se relee al recargar).
    listing: HashMap<PathBuf, Vec<(String, bool)>>,
    filter: String,
    found: Vec<PathBuf>,
    found_for: String,
    pub buffers: Vec<Buffer>,
    pub active: usize,
    msg: Option<(bool, String)>,
    confirm_close: Option<usize>,
    last_check: f64,
    /// Listados de carpetas en segundo plano: (carpeta, receptor).
    listing_rx: Vec<(PathBuf, ListingRx)>,
    listing_pending: HashSet<PathBuf>,
    /// Búsqueda por nombre en segundo plano (una a la vez; la anterior se cancela).
    search_rx: Option<Receiver<(String, Vec<PathBuf>)>>,
    search_cancel: Option<Arc<AtomicBool>>,
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).ok().and_then(|m| m.modified().ok())
}

fn list(dir: &Path) -> Vec<(String, bool)> {
    // Tope antes de leer: una carpeta con cientos de miles de entradas no
    // se recorre entera (read_dir es perezoso y se corta aquí).
    let mut v: Vec<(String, bool)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .take(MAX_DIR_ENTRIES)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name == ".git" || name == ".DS_Store" {
                return None;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            Some((name, is_dir))
        })
        .collect();
    // carpetas primero, luego por nombre
    v.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
    });
    v
}

/// Archivos bajo `root` (hasta `max`), sin las carpetas pesadas.
#[cfg(test)]
fn walk(root: &Path, max: usize) -> Vec<PathBuf> {
    walk_cancellable(root, max, None)
}

/// Como `walk`, pero parando en cuanto `cancel` sea true (búsqueda
/// reemplazada por otra mientras se recorre el árbol en un hilo).
fn walk_cancellable(root: &Path, max: usize, cancel: Option<&AtomicBool>) -> Vec<PathBuf> {
    let cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut dirs = 0usize;
    while let Some(d) = stack.pop() {
        if cancelled() {
            return out;
        }
        dirs += 1;
        if dirs > max {
            return out;
        }
        for (name, is_dir) in list(&d) {
            if cancelled() {
                return out;
            }
            let p = d.join(&name);
            if is_dir {
                if !SKIP.contains(&name.as_str()) {
                    stack.push(p);
                }
            } else {
                out.push(p);
                if out.len() >= max {
                    return out;
                }
            }
        }
    }
    out
}

/// Lee un archivo para el editor (texto, no secreto, no enorme).
pub(super) fn read_for_edit(p: &Path) -> Result<String, String> {
    if crate::secrets::is_sensitive_path(p) {
        return Err(format!(
            "{} tiene credenciales: no se abre aquí",
            p.display()
        ));
    }
    let meta = std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if meta.is_dir() {
        return Err(format!("{} es una carpeta", p.display()));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("{} pesa más de 2 MB", p.display()));
    }
    let (bytes, too_big) = crate::fsutil::read_capped(p, MAX_FILE as usize)
        .map_err(|e| format!("{}: {e}", p.display()))?;
    if too_big {
        return Err(format!("{} pesa más de 2 MB", p.display()));
    }
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return Err(format!("{} parece binario", p.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} no es UTF-8", p.display()))
}

fn color(k: Kind) -> Color32 {
    let t = crate::theme::current();
    let ansi = |i: usize| {
        let (r, g, b) = t.ansi[i];
        Color32::from_rgb(r, g, b)
    };
    match k {
        Kind::Text => t.fg,
        Kind::Keyword => ansi(5),
        Kind::String => ansi(2),
        Kind::Comment => Color32::from_gray(120),
        Kind::Number => ansi(3),
        Kind::Type => ansi(6),
        Kind::Heading => DOT,
    }
}

/// LayoutJob con colores para el TextEdit.
fn highlight_job(lang: Lang, text: &str, size: f32, wrap: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let font = egui::FontId::monospace(size);
    for (s, e, k) in highlight::spans(lang, text) {
        job.append(
            &text[s..e],
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color: color(k),
                ..Default::default()
            },
        );
    }
    job.wrap.max_width = wrap;
    job
}

enum Act {
    Toggle(PathBuf),
    Open(PathBuf),
    Activate(usize),
    Close(usize),
    Save,
    Reload,
    CdHere,
    ToChat,
    FindNext,
    FindPrev,
}

impl YaatApp {
    pub(super) fn toggle_files(&mut self) {
        self.files.open = !self.files.open;
        if self.files.open {
            self.files_set_root();
        }
    }

    /// La raíz: el repo git del panel activo, o su carpeta.
    fn files_set_root(&mut self) {
        let cwd = crate::layout::resolve_dir(&self.pane_dir(self.active));
        let root = std::process::Command::new("git")
            .arg("-C")
            .arg(&cwd)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
            .unwrap_or(cwd);
        if self.files.root.as_ref() != Some(&root) {
            self.files.expanded.clear();
            self.files.expanded.insert(root.clone());
        }
        // Cancela listados y búsquedas en vuelo: sus resultados ya no valen.
        self.files.listing.clear();
        self.files.listing_rx.clear();
        self.files.listing_pending.clear();
        if let Some(c) = self.files.search_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.files.search_rx = None;
        self.files.found.clear();
        self.files.found_for.clear();
        self.files.root = Some(root);
    }

    /// Abre un archivo en el editor (o lo activa si ya estaba abierto).
    pub(super) fn open_file(&mut self, p: &Path) {
        let p = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        if let Some(i) = self.files.buffers.iter().position(|b| b.path == p) {
            self.files.active = i;
        } else {
            match read_for_edit(&p) {
                Ok(text) => {
                    self.files.buffers.push(Buffer {
                        lang: Lang::from_path(&p.display().to_string()),
                        preview: Lang::from_path(&p.display().to_string()) == Lang::Markdown,
                        mtime: mtime(&p),
                        saved: text.clone(),
                        text,
                        path: p.clone(),
                        conflict: false,
                        find: String::new(),
                        find_idx: 0,
                    });
                    self.files.active = self.files.buffers.len() - 1;
                }
                Err(e) => {
                    self.show_toast(e);
                    return;
                }
            }
        }
        if !self.files.open {
            self.files.open = true;
            self.files_set_root();
        }
    }

    /// `/abrir ruta` (relativa al panel activo).
    pub(super) fn open_file_arg(&mut self, arg: &str) {
        let arg = arg.trim();
        if arg.is_empty() {
            self.files.open = true;
            self.files_set_root();
            return;
        }
        let p = match arg.strip_prefix("~/") {
            Some(r) => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(r),
            None if arg.starts_with('/') => PathBuf::from(arg),
            None => crate::layout::resolve_dir(&self.pane_dir(self.active)).join(arg),
        };
        self.open_file(&p);
    }

    pub(super) fn save_active_file(&mut self) {
        let f = &mut self.files;
        let Some(b) = f.buffers.get_mut(f.active) else {
            return;
        };
        match std::fs::write(&b.path, &b.text) {
            Ok(()) => {
                b.saved = b.text.clone();
                b.mtime = mtime(&b.path);
                b.conflict = false;
                f.msg = Some((
                    true,
                    format!(
                        "guardado {}",
                        crate::layout::tilde(&b.path.display().to_string())
                    ),
                ));
                self.review.stale = true;
            }
            Err(e) => f.msg = Some((false, format!("no se pudo guardar: {e}"))),
        }
    }

    /// ¿El foco está en el editor de código?
    pub(super) fn code_focused(&self, ctx: &egui::Context) -> bool {
        let f = &self.files;
        f.open
            && f.buffers
                .get(f.active)
                .is_some_and(|b| ctx.memory(|m| m.focused()) == Some(code_id(&b.path)))
    }

    /// `⌘F` con el editor de código enfocado: lleva el foco al campo de
    /// búsqueda dentro del archivo abierto.
    pub(super) fn focus_code_find(&mut self) {
        let f = &self.files;
        if let Some(b) = f.buffers.get(f.active) {
            let id = code_find_id(&b.path);
            self.ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    /// En el editor: ⏎ mantiene la sangría de la línea y Tab pone espacios
    /// si el archivo usa espacios. Reescribe los eventos antes de que egui
    /// los vea.
    pub(super) fn code_rewrite_keys(&self, ctx: &egui::Context, events: &mut [egui::Event]) {
        if !self.code_focused(ctx) {
            return;
        }
        let Some(b) = self.files.buffers.get(self.files.active) else {
            return;
        };
        let st = egui::TextEdit::load_state(ctx, code_id(&b.path));
        let cursor = st
            .and_then(|s| s.cursor.char_range())
            .map(|r| r.primary.index)
            .unwrap_or(0);
        let byte = b
            .text
            .char_indices()
            .nth(cursor)
            .map(|(i, _)| i)
            .unwrap_or(b.text.len());
        let line_start = b.text[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let indent: String = b.text[line_start..byte]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let uses_tabs = b.text.lines().any(|l| l.starts_with('\t'));
        for ev in events.iter_mut() {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = ev
            {
                if modifiers.any() && !modifiers.shift_only() {
                    continue;
                }
                match key {
                    egui::Key::Enter => *ev = egui::Event::Text(format!("\n{indent}")),
                    egui::Key::Tab if !modifiers.shift && !uses_tabs => {
                        *ev = egui::Event::Text("    ".into())
                    }
                    _ => {}
                }
            }
        }
    }

    /// Recoge resultados de los hilos (listados de carpetas y búsqueda).
    fn files_poll_background(&mut self) {
        if !self.files.listing_rx.is_empty() {
            let mut done: Vec<(PathBuf, Vec<(String, bool)>)> = Vec::new();
            let mut i = 0;
            while i < self.files.listing_rx.len() {
                match self.files.listing_rx[i].1.try_recv() {
                    Ok(entries) => {
                        let (dir, _) = self.files.listing_rx.remove(i);
                        done.push((dir, entries));
                    }
                    Err(TryRecvError::Empty) => i += 1,
                    Err(TryRecvError::Disconnected) => {
                        let (dir, _) = self.files.listing_rx.remove(i);
                        done.push((dir, Vec::new()));
                    }
                }
            }
            for (dir, entries) in done {
                self.files.listing_pending.remove(&dir);
                // Si se colapsó mientras tanto, no hace falta guardarlo.
                if self.files.expanded.contains(&dir) {
                    self.files.listing.insert(dir, entries);
                }
            }
        }
        if self.files.search_rx.is_some() {
            let got = match self.files.search_rx.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(v)) => Some(v),
                Some(Err(TryRecvError::Empty)) => None,
                _ => Some((self.files.found_for.clone(), Vec::new())),
            };
            if let Some((q, found)) = got {
                if q == self.files.found_for {
                    self.files.found = found;
                }
                self.files.search_rx = None;
            }
        }
    }

    /// Si un archivo abierto cambió en disco (el agente, git…): recargarlo.
    pub(super) fn files_tick(&mut self, now: f64) {
        self.files_poll_background();
        if !self.files.open || now - self.files.last_check < 1.0 {
            return;
        }
        self.files.last_check = now;
        for b in &mut self.files.buffers {
            let m = mtime(&b.path);
            if m.is_some() && m != b.mtime {
                if b.dirty() {
                    b.conflict = true;
                } else if let Ok(t) = read_for_edit(&b.path) {
                    b.text = t.clone();
                    b.saved = t;
                    b.mtime = m;
                }
            }
        }
    }

    fn files_apply(&mut self, act: Act) {
        match act {
            Act::Toggle(d) => {
                if !self.files.expanded.remove(&d) {
                    self.files.expanded.insert(d);
                }
            }
            Act::Open(p) => self.open_file(&p),
            Act::Activate(i) => {
                self.files.active = i;
                self.files.confirm_close = None;
            }
            Act::Close(i) => {
                let dirty = self.files.buffers.get(i).is_some_and(|b| b.dirty());
                if dirty && self.files.confirm_close != Some(i) {
                    self.files.confirm_close = Some(i);
                    self.files.msg = Some((
                        false,
                        "tiene cambios sin guardar: otro clic en x para descartarlos".into(),
                    ));
                    return;
                }
                self.files.confirm_close = None;
                if i < self.files.buffers.len() {
                    self.files.buffers.remove(i);
                }
                self.files.active = self
                    .files
                    .active
                    .min(self.files.buffers.len().saturating_sub(1));
            }
            Act::FindNext | Act::FindPrev => {
                let forward = matches!(act, Act::FindNext);
                let f = &mut self.files;
                let Some(b) = f.buffers.get_mut(f.active) else {
                    return;
                };
                let matches = find_matches(&b.text, &b.find);
                if matches.is_empty() {
                    return;
                }
                let id = code_id(&b.path);
                let state = egui::TextEdit::load_state(&self.ctx, id);
                let cursor_char = state
                    .as_ref()
                    .and_then(|s| s.cursor.char_range())
                    .map(|r| r.primary.index)
                    .unwrap_or(0);
                let idx = step_match(&matches, &b.text, cursor_char, forward).unwrap_or(0);
                b.find_idx = idx;
                let (a, e) = matches[idx];
                let ca = b.text[..a].chars().count();
                let ce = b.text[..e].chars().count();
                let mut st = state.unwrap_or_default();
                st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(ca),
                    egui::text::CCursor::new(ce),
                )));
                st.store(&self.ctx, id);
                self.ctx.memory_mut(|m| m.request_focus(id));
            }
            Act::Save => self.save_active_file(),
            Act::Reload => {
                self.files_set_root();
                if let Some(b) = self.files.buffers.get_mut(self.files.active) {
                    if let Ok(t) = read_for_edit(&b.path) {
                        b.text = t.clone();
                        b.saved = t;
                        b.mtime = mtime(&b.path);
                        b.conflict = false;
                    }
                }
            }
            Act::CdHere => {
                let Some(b) = self.files.buffers.get(self.files.active) else {
                    return;
                };
                if let Some(d) = b.path.parent() {
                    let cmd = format!("cd {}", crate::drive::shell_quote(&d.display().to_string()));
                    self.run_ai_suggestion(self.active, &cmd, true);
                }
            }
            Act::ToChat => {
                let Some(b) = self.files.buffers.get(self.files.active) else {
                    return;
                };
                let p = b.path.display().to_string();
                self.chat_attach_file(&p);
            }
        }
    }

    fn tree(&self, ui: &mut egui::Ui, dir: &Path, depth: usize, acts: &mut Vec<Act>) {
        // El listado se lee en un hilo; mientras tanto no se bloquea la UI.
        let Some(entries) = self.files.listing.get(dir).cloned() else {
            ui.label(RichText::new("cargando…").size(11.0).weak());
            return;
        };
        let active = self
            .files
            .buffers
            .get(self.files.active)
            .map(|b| b.path.clone());
        for (name, is_dir) in entries.iter().take(2000) {
            let p = dir.join(name);
            let open = self.files.expanded.contains(&p);
            let dim = name.starts_with('.') || SKIP.contains(&name.as_str());
            let label = if *is_dir {
                format!(
                    "{}{} {name}",
                    "  ".repeat(depth),
                    if open { "-" } else { "+" }
                )
            } else {
                format!("{}  {name}", "  ".repeat(depth))
            };
            let mut rt = RichText::new(label).size(12.0).monospace();
            rt = if active.as_ref() == Some(&p) {
                rt.color(DOT)
            } else if dim {
                rt.color(Color32::from_gray(110))
            } else if *is_dir {
                rt.color(crate::term::default_fg())
            } else {
                rt.color(Color32::from_gray(185))
            };
            if ui
                .add(egui::Label::new(rt).sense(egui::Sense::click()).truncate())
                .clicked()
            {
                acts.push(if *is_dir {
                    Act::Toggle(p.clone())
                } else {
                    Act::Open(p.clone())
                });
            }
            if *is_dir && open && depth < 12 {
                self.tree(ui, &p, depth + 1, acts);
            }
        }
    }

    pub(super) fn render_files(&mut self, ctx: &egui::Context) {
        self.files_poll_background();
        if !self.files.open {
            return;
        }
        let mut acts: Vec<Act> = Vec::new();
        let mut fields: Vec<egui::Id> = Vec::new();
        // carpetas abiertas: se listan en un hilo (se relee con «recargar»)
        let expanded: Vec<PathBuf> = self.files.expanded.iter().cloned().collect();
        for d in expanded {
            if self.files.listing.contains_key(&d) || self.files.listing_pending.contains(&d) {
                continue;
            }
            self.files.listing_pending.insert(d.clone());
            let (tx, rx) = channel();
            self.files.listing_rx.push((d.clone(), rx));
            let notify = Self::notifier(&self.ctx);
            std::thread::spawn(move || {
                let entries = list(&d);
                let _ = tx.send(entries);
                notify();
            });
        }
        // búsqueda por nombre en un hilo: recorrer árboles grandes no
        // bloquea la UI; el tope (20_000 archivos / carpetas) va en `walk`.
        let q = self.files.filter.trim().to_string();
        if q != self.files.found_for {
            if let Some(c) = self.files.search_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            self.files.search_rx = None;
            self.files.found_for = q.clone();
            self.files.found.clear();
            if !q.is_empty() {
                if let Some(root) = self.files.root.clone() {
                    let cancel = Arc::new(AtomicBool::new(false));
                    self.files.search_cancel = Some(cancel.clone());
                    let (tx, rx) = channel();
                    self.files.search_rx = Some(rx);
                    let notify = Self::notifier(&self.ctx);
                    std::thread::spawn(move || {
                        let mut scored: Vec<(u32, PathBuf)> =
                            walk_cancellable(&root, 20_000, Some(&cancel))
                                .into_iter()
                                .filter_map(|p| {
                                    let rel =
                                        p.strip_prefix(&root).unwrap_or(&p).display().to_string();
                                    super::palette::score(&rel, &q).map(|s| (s, p))
                                })
                                .collect();
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        scored.sort_by_key(|(s, p)| (*s, p.as_os_str().len()));
                        let found = scored.into_iter().take(60).map(|(_, p)| p).collect();
                        let _ = tx.send((q, found));
                        notify();
                    });
                }
            }
        }

        // árbol, a la izquierda
        let max_tree = (ctx.screen_rect().width() * 0.3).clamp(180.0, 420.0);
        egui::SidePanel::left("yaat_tree")
            .resizable(true)
            .default_width(240.0_f32.min(max_tree))
            .min_width(160.0)
            .max_width(max_tree)
            .frame(
                egui::Frame::default()
                    .fill(super::window_bg())
                    .inner_margin(egui::Margin::symmetric(8.0, 6.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let name = self
                        .files
                        .root
                        .as_ref()
                        .and_then(|r| r.file_name())
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "archivos".into());
                    ui.label(RichText::new(name).strong().color(DOT));
                    if ui.small_button("recargar").clicked() {
                        acts.push(Act::Reload);
                    }
                });
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.files.filter)
                        .hint_text("buscar archivo…")
                        .desired_width(ui.available_width()),
                );
                fields.push(r.id);
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if !self.files.filter.trim().is_empty() {
                            let root = self.files.root.clone().unwrap_or_default();
                            if self.files.found.is_empty() {
                                ui.label(RichText::new("nada coincide").size(11.0).weak());
                            }
                            for p in &self.files.found {
                                let rel = p.strip_prefix(&root).unwrap_or(p).display().to_string();
                                if ui
                                    .add(
                                        egui::Label::new(RichText::new(rel).size(12.0).monospace())
                                            .sense(egui::Sense::click())
                                            .truncate(),
                                    )
                                    .clicked()
                                {
                                    acts.push(Act::Open(p.clone()));
                                }
                            }
                        } else if let Some(root) = self.files.root.clone() {
                            self.tree(ui, &root, 0, &mut acts);
                        }
                    });
            });

        // editor, a la derecha
        if !self.files.buffers.is_empty() {
            let max_w = (ctx.screen_rect().width() * 0.62).max(360.0);
            egui::SidePanel::right("yaat_code")
                .resizable(true)
                .default_width((ctx.screen_rect().width() * 0.48).min(max_w))
                .min_width(320.0)
                .max_width(max_w)
                .frame(
                    egui::Frame::default()
                        .fill(super::window_bg())
                        .inner_margin(egui::Margin::symmetric(8.0, 6.0)),
                )
                .show(ctx, |ui| {
                    let f = &mut self.files;
                    // pestañas de archivos
                    ui.horizontal_wrapped(|ui| {
                        for (i, b) in f.buffers.iter().enumerate() {
                            let name = b
                                .path
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_default();
                            let label = if b.dirty() { format!("{name} *") } else { name };
                            let rt = RichText::new(label).size(12.0);
                            if ui.selectable_label(i == f.active, rt).clicked() {
                                acts.push(Act::Activate(i));
                            }
                            if ui.small_button("x").on_hover_text("cerrar").clicked() {
                                acts.push(Act::Close(i));
                            }
                        }
                    });
                    let Some(b) = f.buffers.get_mut(f.active) else {
                        return;
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(crate::layout::tilde(&b.path.display().to_string()))
                                .size(11.0)
                                .monospace()
                                .weak(),
                        );
                    });
                    ui.horizontal(|ui| {
                        let save = ui.add_enabled(
                            b.dirty(),
                            egui::Button::new(RichText::new("Guardar").size(12.0)),
                        );
                        if save
                            .on_hover_text(format!(
                                "{}+S",
                                crate::platform::MOD_LABEL.trim_end_matches('+')
                            ))
                            .clicked()
                        {
                            acts.push(Act::Save);
                        }
                        if b.lang == Lang::Markdown {
                            ui.checkbox(&mut b.preview, "vista previa");
                        }
                        if ui
                            .small_button("cd aquí")
                            .on_hover_text("ir a esta carpeta en la terminal")
                            .clicked()
                        {
                            acts.push(Act::CdHere);
                        }
                        if ui.small_button("al chat").clicked() {
                            acts.push(Act::ToChat);
                        }
                        let lines = b.text.lines().count();
                        ui.label(RichText::new(format!("{lines} líneas")).size(11.0).weak());
                    });
                    ui.horizontal(|ui| {
                        let fr = ui.add(
                            egui::TextEdit::singleline(&mut b.find)
                                .id(code_find_id(&b.path))
                                .hint_text("buscar en archivo…")
                                .desired_width(170.0),
                        );
                        fields.push(fr.id);
                        if !b.find.trim().is_empty() {
                            let matches = find_matches(&b.text, &b.find);
                            if matches.is_empty() {
                                ui.label(RichText::new("sin coincidencias").size(11.0).weak());
                            } else {
                                let pos = b.find_idx.min(matches.len() - 1) + 1;
                                ui.label(
                                    RichText::new(format!("{pos}/{}", matches.len()))
                                        .size(11.0)
                                        .weak(),
                                );
                                if ui
                                    .small_button("anterior")
                                    .on_hover_text("coincidencia anterior")
                                    .clicked()
                                {
                                    acts.push(Act::FindPrev);
                                }
                                if ui
                                    .small_button("siguiente")
                                    .on_hover_text("coincidencia siguiente")
                                    .clicked()
                                {
                                    acts.push(Act::FindNext);
                                }
                            }
                            if ui
                                .small_button("x")
                                .on_hover_text("cerrar búsqueda")
                                .clicked()
                            {
                                b.find.clear();
                                b.find_idx = 0;
                            }
                        }
                    });
                    if b.conflict {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(
                                    "el archivo cambió en disco y tienes cambios sin guardar",
                                )
                                .size(11.0)
                                .color(EXIT_ERR),
                            );
                            if ui.small_button("recargar el de disco").clicked() {
                                acts.push(Act::Reload);
                            }
                        });
                    }
                    if let Some((ok, m)) = &f.msg {
                        ui.label(RichText::new(m).size(11.0).color(if *ok {
                            EXIT_OK
                        } else {
                            EXIT_ERR
                        }));
                    }
                    ui.separator();
                    let lang = b.lang;
                    let size = crate::config::get().font_size.clamp(10.0, 18.0) - 1.0;
                    if b.preview {
                        egui::ScrollArea::vertical()
                            .id_salt("md_preview")
                            .auto_shrink([false, false])
                            .show(ui, |ui| super::markdown::view(ui, &b.text));
                    } else {
                        let id = code_id(&b.path);
                        egui::ScrollArea::both()
                            .id_salt(("code", b.path.clone()))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let mut layouter = |ui: &egui::Ui, text: &str, wrap: f32| {
                                    let job = highlight_job(lang, text, size, wrap);
                                    ui.fonts(|f| f.layout_job(job))
                                };
                                let r = ui.add(
                                    egui::TextEdit::multiline(&mut b.text)
                                        .id(id)
                                        .code_editor()
                                        .lock_focus(true)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(30)
                                        .layouter(&mut layouter),
                                );
                                fields.push(r.id);
                            });
                    }
                });
        }
        for id in fields {
            self.register_field(id);
        }
        for a in acts {
            self.files_apply(a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busca_dentro_del_archivo_y_rota_coincidencias() {
        let text = "fn main() {\n    let Hola = 1;\n    hola();\n}\n";
        let m = find_matches(text, "hola");
        assert_eq!(m.len(), 2);
        assert_eq!(&text[m[0].0..m[0].1], "Hola");
        assert_eq!(&text[m[1].0..m[1].1], "hola");
        assert!(find_matches(text, "  ").is_empty());
        // siguiente desde el principio → primera; desde el final → vuelve a la primera
        assert_eq!(step_match(&m, text, 0, true), Some(0));
        assert_eq!(step_match(&m, text, m[0].1, true), Some(1));
        assert_eq!(step_match(&m, text, m[1].1, true), Some(0));
        // anterior desde el final → última
        assert_eq!(step_match(&m, text, text.chars().count(), false), Some(1));
        assert_eq!(step_match(&m, text, 0, false), Some(1));
        // no parte caracteres multibyte
        let t = "áé íÁ";
        assert!(!find_matches(t, "í").is_empty());
    }

    #[test]
    fn lectura_y_recorrido() {
        let d = std::env::temp_dir().join(format!("yaat-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::create_dir_all(d.join("node_modules/x")).unwrap();
        std::fs::write(d.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(d.join("node_modules/x/i.js"), "x").unwrap();
        std::fs::write(d.join("bin.dat"), [0u8, 1, 2]).unwrap();
        let files = walk(&d, 100);
        assert!(files.iter().any(|p| p.ends_with("src/main.rs")));
        assert!(!files
            .iter()
            .any(|p| p.to_string_lossy().contains("node_modules")));
        assert_eq!(
            list(&d)[0],
            ("node_modules".into(), true),
            "carpetas primero"
        );
        assert_eq!(
            read_for_edit(&d.join("src/main.rs")).unwrap(),
            "fn main() {}\n"
        );
        assert!(read_for_edit(&d.join("bin.dat"))
            .unwrap_err()
            .contains("binario"));
        assert!(read_for_edit(&d.join("src")).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
