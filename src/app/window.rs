//! Ventanas y atajo global.
//!
//! - Cada ventana nueva (⌘N) es otro proceso de yaat con `--window`: no
//!   restaura ni guarda la última sesión (eso es de la primera ventana) y
//!   empieza en la carpeta del panel activo.
//! - El atajo global (Configuración → Atajos) lo registra solo la primera
//!   ventana: trae yaat al frente o lo minimiza si ya lo estaba.

use eframe::egui::{self, ViewportCommand};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use super::YaatApp;

/// Argumentos de arranque de este proceso.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct StartArgs {
    /// Es una ventana adicional (no toca la sesión guardada ni el atajo global).
    pub secondary: bool,
    /// Carpeta del primer panel.
    pub cwd: Option<PathBuf>,
}

static ARGS: OnceLock<StartArgs> = OnceLock::new();

pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> StartArgs {
    let mut out = StartArgs::default();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--window" => out.secondary = true,
            "--cwd" => out.cwd = it.next().map(PathBuf::from).filter(|p| p.is_dir()),
            _ => {}
        }
    }
    out
}

/// Lo llama `main` una vez, antes de abrir la ventana.
pub fn init_args() {
    let _ = ARGS.set(parse_args(std::env::args().skip(1)));
}

pub(super) fn args() -> &'static StartArgs {
    ARGS.get_or_init(StartArgs::default)
}

/// El `.app` que contiene a este ejecutable, si yaat corre empaquetado.
fn app_bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
}

/// Lanza otra ventana (otro proceso) que empieza en `cwd`.
pub(super) fn spawn_window(cwd: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = match app_bundle(&exe) {
        // en macOS, `open -n` para que sea una ventana más de la app (Dock,
        // permisos de micrófono y firma iguales)
        Some(bundle) if cfg!(target_os = "macos") => {
            let mut c = Command::new("open");
            c.arg("-n").arg(bundle).arg("--args");
            c
        }
        _ => Command::new(&exe),
    };
    cmd.arg("--window")
        .arg("--cwd")
        .arg(cwd)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Estado del atajo global registrado.
#[derive(Default)]
pub(super) struct GlobalKey {
    manager: Option<global_hotkey::GlobalHotKeyManager>,
    /// Atajo registrado ahora y el texto de la config que lo produjo.
    current: Option<(global_hotkey::hotkey::HotKey, String)>,
    /// Último texto que se intentó (para no reintentar cada frame).
    tried: String,
    hit: Arc<AtomicBool>,
    handler_set: bool,
}

/// "ctrl+alt+space" → el formato de global-hotkey ("ctrl+alt+Space").
fn normalize(s: &str) -> String {
    s.split('+')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| match p.to_ascii_lowercase().as_str() {
            "option" | "opt" | "⌥" => "alt".to_string(),
            "⌘" | "command" => "cmd".to_string(),
            "control" | "⌃" => "ctrl".to_string(),
            _ => p.to_string(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

pub fn parse_hotkey(s: &str) -> Result<global_hotkey::hotkey::HotKey, String> {
    let n = normalize(s);
    n.parse::<global_hotkey::hotkey::HotKey>()
        .map_err(|e| format!("atajo global «{s}» no válido: {e}"))
}

impl YaatApp {
    /// ⌘N: otra ventana en la carpeta del panel activo.
    pub(super) fn open_new_window(&mut self) {
        let dir = crate::layout::resolve_dir(&self.pane_dir(self.active));
        if let Err(e) = spawn_window(&dir) {
            self.show_toast(format!("no se pudo abrir otra ventana: {e}"));
        }
    }

    /// Cada frame: registra o cambia el atajo global según la config y
    /// atiende sus pulsaciones.
    pub(super) fn global_key_tick(&mut self, ctx: &egui::Context) {
        if args().secondary {
            return;
        }
        let want = crate::config::get().global_hotkey.trim().to_string();
        let g = &mut self.global_key;
        if want != g.tried {
            g.tried = want.clone();
            let note = g.apply(&want, ctx);
            if let Some(n) = note {
                self.show_toast(n);
            }
        }
        let g = &mut self.global_key;
        if g.hit.swap(false, Ordering::SeqCst) {
            let (focused, minimized) = ctx.input(|i| {
                let v = i.viewport();
                (v.focused.unwrap_or(false), v.minimized.unwrap_or(false))
            });
            if focused && !minimized {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
        }
    }
}

impl GlobalKey {
    /// Deja registrado `want` (o nada). Devuelve un aviso si algo falló.
    fn apply(&mut self, want: &str, ctx: &egui::Context) -> Option<String> {
        if self.manager.is_none() && want.is_empty() {
            return None;
        }
        if self.manager.is_none() {
            match global_hotkey::GlobalHotKeyManager::new() {
                Ok(m) => self.manager = Some(m),
                Err(e) => return Some(format!("atajo global no disponible: {e}")),
            }
        }
        if !self.handler_set {
            self.handler_set = true;
            let hit = self.hit.clone();
            let ctx = ctx.clone();
            global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(
                move |e: global_hotkey::GlobalHotKeyEvent| {
                    if e.state() == global_hotkey::HotKeyState::Pressed {
                        hit.store(true, Ordering::SeqCst);
                        ctx.request_repaint();
                    }
                },
            ));
        }
        let m = self.manager.as_ref()?;
        if let Some((old, _)) = self.current.take() {
            let _ = m.unregister(old);
        }
        if want.is_empty() {
            return None;
        }
        let hk = match parse_hotkey(want) {
            Ok(h) => h,
            Err(e) => return Some(e),
        };
        match m.register(hk) {
            Ok(()) => {
                self.current = Some((hk, want.to_string()));
                None
            }
            Err(e) => Some(format!(
                "no se pudo registrar el atajo global «{want}»: {e}"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argumentos() {
        let a = parse_args([
            "--window".to_string(),
            "--cwd".to_string(),
            "/tmp".to_string(),
        ]);
        assert!(a.secondary);
        assert_eq!(a.cwd.as_deref(), Some(Path::new("/tmp")));
        let b = parse_args(["--cwd".to_string(), "/no/existe".to_string()]);
        assert!(!b.secondary && b.cwd.is_none());
        assert_eq!(parse_args(Vec::<String>::new()), StartArgs::default());
    }

    #[test]
    fn bundle_de_la_app() {
        let exe = Path::new("/Applications/Yaat.app/Contents/MacOS/yaat");
        assert_eq!(
            app_bundle(exe).as_deref(),
            Some(Path::new("/Applications/Yaat.app"))
        );
        assert_eq!(app_bundle(Path::new("/repo/target/release/yaat")), None);
    }

    #[test]
    fn atajos_globales() {
        assert!(parse_hotkey("ctrl+alt+space").is_ok());
        assert!(parse_hotkey("option+cmd+y").is_ok());
        assert!(parse_hotkey("ctrl+`").is_ok());
        assert!(parse_hotkey("ctrl+").is_err());
        assert!(parse_hotkey("ctrl+tecla-rara").is_err());
        assert_eq!(
            parse_hotkey("ctrl+alt+space").unwrap(),
            parse_hotkey("Ctrl + Option + Space").unwrap()
        );
    }
}
