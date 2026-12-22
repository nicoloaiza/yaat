//! Distribuciones guardadas (pestañas y paneles) y la de la última sesión.

use super::{SplitDir, Tab, YaatApp};
use crate::layout::{self, Layout, Pane, TabLayout};

impl YaatApp {
    /// Carpeta local de un panel (en ssh, la última carpeta local conocida).
    pub(super) fn pane_dir(&self, idx: usize) -> String {
        let t = &self.sessions[idx].term;
        if t.remote_host.is_none() && t.cwd.starts_with(['/', '~']) {
            return layout::tilde(&t.cwd);
        }
        t.blocks
            .iter()
            .rev()
            .find(|b| b.host.is_none() && b.cwd.starts_with(['/', '~']))
            .map(|b| layout::tilde(&b.cwd))
            .unwrap_or_else(|| "~".into())
    }

    /// La distribución de la ventana tal como está.
    pub(super) fn current_layout(&self) -> Layout {
        Layout {
            active: self.active_tab,
            tabs: self
                .tabs
                .iter()
                .map(|t| TabLayout {
                    down: t.dir == SplitDir::Down,
                    focus: t.focus,
                    color: t.color.clone(),
                    panes: t
                        .panes
                        .iter()
                        .map(|&p| Pane {
                            cwd: self.pane_dir(p),
                            cmd: None,
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    /// Abre las pestañas de `l`. Con `replace`, cierra antes las que había
    /// (al arrancar).
    pub(super) fn open_layout(&mut self, l: &Layout, replace: bool) {
        let old_sessions = self.sessions.len();
        let first_new_tab = self.tabs.len();
        for t in &l.tabs {
            let mut panes = Vec::new();
            for p in &t.panes {
                if let Some(idx) = self.new_session_in(Some(layout::resolve_dir(&p.cwd))) {
                    if let Some(cmd) = &p.cmd {
                        // zsh lo lee en cuanto muestra el prompt
                        self.sessions[idx].pty.write(format!("{cmd}\r").as_bytes());
                    }
                    panes.push(idx);
                }
            }
            if panes.is_empty() {
                continue;
            }
            let focus = t.focus.min(panes.len() - 1);
            self.tabs.push(Tab {
                panes,
                dir: if t.down {
                    SplitDir::Down
                } else {
                    SplitDir::Right
                },
                focus,
                color: t.color.clone(),
            });
        }
        if self.tabs.len() == first_new_tab {
            self.show_toast("la distribución no tiene paneles que abrir".into());
            return;
        }
        let target = (first_new_tab + l.active).min(self.tabs.len() - 1);
        let idx = self.tabs[target].panes[self.tabs[target].focus];
        self.active = usize::MAX;
        self.focus_session(idx);
        if replace {
            for i in (0..old_sessions).rev() {
                self.remove_session(i);
            }
            let tab = self.active_tab.min(self.tabs.len() - 1);
            let (t, idx) = (tab, self.tabs[tab].panes[self.tabs[tab].focus]);
            self.active_tab = t;
            self.active = usize::MAX;
            self.focus_session(idx);
        }
    }

    pub(super) fn open_saved_layout(&mut self, name: &str) {
        match layout::load(name) {
            Some(l) => {
                self.open_layout(&l, false);
                self.show_toast(format!("distribución «{name}» abierta"));
            }
            None => self.show_toast(format!("no encontré la distribución «{name}»")),
        }
    }

    pub(super) fn save_current_layout(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let l = self.current_layout();
        let n: usize = l.tabs.iter().map(|t| t.panes.len()).sum();
        match layout::save(name, &l) {
            Ok(()) => self.show_toast(format!(
                "distribución «{name}» guardada ({} pestañas, {n} paneles)",
                l.tabs.len()
            )),
            Err(e) => self.show_toast(format!("no se pudo guardar: {e}")),
        }
    }

    pub(super) fn delete_saved_layout(&mut self, name: &str) {
        match layout::delete(name) {
            Ok(()) => self.show_toast(format!("distribución «{name}» borrada")),
            Err(e) => self.show_toast(format!("no se pudo borrar: {e}")),
        }
    }

    /// Al arrancar: la última sesión (si está activado) o la distribución de
    /// inicio.
    pub(super) fn apply_startup_layout(&mut self) {
        // las ventanas extra (⌘N) empiezan limpias
        if super::window::args().secondary {
            return;
        }
        let cfg = crate::config::get();
        let pick = if cfg.restore_session {
            layout::load(layout::LAST_SESSION)
        } else {
            None
        }
        .or_else(|| {
            let n = cfg.startup_layout.trim();
            (!n.is_empty()).then(|| layout::load(n)).flatten()
        });
        if let Some(l) = pick {
            self.open_layout(&l, true);
        }
    }

    /// Al cerrar: guarda la última sesión para la próxima vez.
    pub(super) fn save_last_session(&self) {
        if crate::config::get().restore_session && !super::window::args().secondary {
            let _ = layout::save(layout::LAST_SESSION, &self.current_layout());
        }
    }
}
