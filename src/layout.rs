//! Distribuciones guardadas: pestañas con sus paneles (dirección, carpeta y
//! un comando opcional por panel). Viven en `~/.config/yaat/layouts.json`:
//!
//! ```json
//! { "trabajo": { "active": 0, "tabs": [
//!     { "dir": "right", "focus": 0, "panes": [
//!         { "cwd": "~/Local/Personal/yaat" },
//!         { "cwd": "~/Local/Personal/yaat", "cmd": "cargo watch -x test" } ] } ] } }
//! ```
//!
//! El archivo se puede editar a mano (por ejemplo para añadir `cmd`).

use serde_json::{json, Map, Value};
use std::path::PathBuf;

/// Nombre de la distribución que yaat guarda sola al cerrar.
pub const LAST_SESSION: &str = "última sesión";

#[derive(Clone, Debug, PartialEq)]
pub struct Pane {
    /// Carpeta inicial (puede empezar con `~`).
    pub cwd: String,
    /// Comando a ejecutar al abrir el panel.
    pub cmd: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabLayout {
    /// true = paneles apilados (hacia abajo).
    pub down: bool,
    pub focus: usize,
    pub panes: Vec<Pane>,
    /// Color de la pestaña (nombre de `TAB_COLORS`), si tiene.
    pub color: Option<String>,
}

/// Colores de pestaña: (id guardado, nombre visible, RGB).
pub const TAB_COLORS: &[(&str, &str, (u8, u8, u8))] = &[
    ("red", "rojo", (235, 87, 87)),
    ("orange", "naranja", (242, 153, 74)),
    ("yellow", "amarillo", (226, 190, 60)),
    ("green", "verde", (46, 180, 105)),
    ("blue", "azul", (64, 140, 240)),
    ("purple", "morado", (160, 100, 230)),
    ("pink", "rosa", (235, 110, 170)),
];

pub fn tab_color(id: &str) -> Option<(u8, u8, u8)> {
    TAB_COLORS.iter().find(|c| c.0 == id).map(|c| c.2)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub tabs: Vec<TabLayout>,
    pub active: usize,
}

impl Layout {
    pub fn to_json(&self) -> Value {
        json!({
            "active": self.active,
            "tabs": self.tabs.iter().map(|t| json!({
                "dir": if t.down { "down" } else { "right" },
                "focus": t.focus,
                "color": t.color,
                "panes": t.panes.iter().map(|p| {
                    let mut o = Map::new();
                    o.insert("cwd".into(), Value::String(p.cwd.clone()));
                    if let Some(c) = &p.cmd {
                        o.insert("cmd".into(), Value::String(c.clone()));
                    }
                    Value::Object(o)
                }).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    /// Tolerante: lo que no entiende lo salta; sin pestañas válidas, None.
    pub fn from_json(v: &Value) -> Option<Layout> {
        let tabs: Vec<TabLayout> = v
            .get("tabs")?
            .as_array()?
            .iter()
            .filter_map(|t| {
                let panes: Vec<Pane> = t
                    .get("panes")?
                    .as_array()?
                    .iter()
                    .take(4)
                    .map(|p| Pane {
                        cwd: p
                            .get("cwd")
                            .and_then(Value::as_str)
                            .unwrap_or("~")
                            .to_string(),
                        cmd: p
                            .get("cmd")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|c| !c.is_empty())
                            .map(String::from),
                    })
                    .collect();
                if panes.is_empty() {
                    return None;
                }
                Some(TabLayout {
                    color: t
                        .get("color")
                        .and_then(Value::as_str)
                        .filter(|c| tab_color(c).is_some())
                        .map(String::from),
                    down: t.get("dir").and_then(Value::as_str) == Some("down"),
                    focus: (t.get("focus").and_then(Value::as_u64).unwrap_or(0) as usize)
                        .min(panes.len() - 1),
                    panes,
                })
            })
            .collect();
        if tabs.is_empty() {
            return None;
        }
        let active =
            (v.get("active").and_then(Value::as_u64).unwrap_or(0) as usize).min(tabs.len() - 1);
        Some(Layout { tabs, active })
    }
}

/// `~/x` → `$HOME/x`; si la carpeta ya no existe, el home.
pub fn resolve_dir(cwd: &str) -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/".into());
    let p = if cwd == "~" {
        home.clone()
    } else if let Some(rest) = cwd.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(cwd)
    };
    if p.is_dir() {
        p
    } else {
        home
    }
}

/// `$HOME/x` → `~/x` (el archivo queda legible y sirve en otra máquina).
pub fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && path == h => "~".into(),
        Ok(h) if !h.is_empty() && path.starts_with(&format!("{h}/")) => {
            format!("~{}", &path[h.len()..])
        }
        _ => path.to_string(),
    }
}

fn file() -> Option<PathBuf> {
    crate::config::yaat_dir().map(|d| d.join("layouts.json"))
}

fn read_all() -> Map<String, Value> {
    file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_all(m: &Map<String, Value>) -> Result<(), String> {
    let path = file().ok_or("sin HOME")?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let text =
        serde_json::to_string_pretty(&Value::Object(m.clone())).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text + "\n").map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// Nombres guardados (sin la de la última sesión), en orden alfabético.
pub fn names() -> Vec<String> {
    let mut v: Vec<String> = read_all()
        .keys()
        .filter(|k| k.as_str() != LAST_SESSION)
        .cloned()
        .collect();
    v.sort_by_key(|s| s.to_lowercase());
    v
}

pub fn load(name: &str) -> Option<Layout> {
    read_all().get(name).and_then(Layout::from_json)
}

pub fn save(name: &str, layout: &Layout) -> Result<(), String> {
    let mut m = read_all();
    m.insert(name.to_string(), layout.to_json());
    write_all(&m)
}

pub fn delete(name: &str) -> Result<(), String> {
    let mut m = read_all();
    m.remove(name);
    write_all(&m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_ida_y_vuelta_y_tolerante() {
        let l = Layout {
            active: 1,
            tabs: vec![
                TabLayout {
                    color: None,
                    down: false,
                    focus: 0,
                    panes: vec![Pane {
                        cwd: "~".into(),
                        cmd: None,
                    }],
                },
                TabLayout {
                    color: Some("blue".into()),
                    down: true,
                    focus: 1,
                    panes: vec![
                        Pane {
                            cwd: "/tmp".into(),
                            cmd: None,
                        },
                        Pane {
                            cwd: "~/x".into(),
                            cmd: Some("htop".into()),
                        },
                    ],
                },
            ],
        };
        assert_eq!(Layout::from_json(&l.to_json()), Some(l));
        // escrito a mano: campos faltantes, índices fuera de rango, basura
        let v: Value = serde_json::from_str(
            r#"{"active":9,"tabs":[{"panes":[{"cmd":" "}],"focus":5},{"panes":[]},"x"]}"#,
        )
        .unwrap();
        let l = Layout::from_json(&v).unwrap();
        assert_eq!(l.tabs.len(), 1);
        assert_eq!(l.active, 0);
        assert_eq!(l.tabs[0].focus, 0);
        assert_eq!(
            l.tabs[0].panes[0],
            Pane {
                cwd: "~".into(),
                cmd: None
            }
        );
        assert!(Layout::from_json(&json!({"tabs": []})).is_none());
    }

    #[test]
    fn carpetas() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(tilde(&format!("{home}/a/b")), "~/a/b");
        assert_eq!(tilde(&home), "~");
        assert_eq!(tilde("/tmp"), "/tmp");
        assert_eq!(resolve_dir("/no/existe/seguro"), PathBuf::from(&home));
        assert_eq!(resolve_dir("/tmp"), PathBuf::from("/tmp"));
    }
}
