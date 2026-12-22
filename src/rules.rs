//! Reglas persistentes del agente (y del chat):
//!
//! - globales: `~/.config/yaat/rules.md` (se editan en Configuración);
//! - del proyecto: `AGENTS.md` o `.yaat/rules.md` en el cwd o en sus
//!   carpetas padre, hasta la raíz del repo git (o tu carpeta personal).
//!
//! Van en el system prompt como instrucciones del usuario: las del proyecto
//! más cercano mandan sobre las globales.

use std::path::{Path, PathBuf};

/// Tope por archivo (el system prompt se manda en cada turno).
const MAX_BYTES: usize = 8 * 1024;
/// Nombres que se buscan en cada carpeta, en orden.
const PROJECT_FILES: &[&str] = &["AGENTS.md", ".yaat/rules.md"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rules {
    pub global: Option<String>,
    /// (archivo, contenido), del más cercano al cwd al más lejano.
    pub project: Vec<(PathBuf, String)>,
}

pub fn global_path() -> Option<PathBuf> {
    crate::config::yaat_dir().map(|d| d.join("rules.md"))
}

/// Reglas globales tal como están en el archivo ("" si no hay).
pub fn read_global() -> String {
    global_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

pub fn write_global(text: &str) -> Result<(), String> {
    let p = global_path().ok_or("sin HOME")?;
    if text.trim().is_empty() {
        return match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&p, text).map_err(|e| e.to_string())
}

fn capped(s: String) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if t.len() <= MAX_BYTES {
        return Some(t.to_string());
    }
    Some(format!(
        "{}\n[… recortado a {} KB]",
        crate::text::truncated(t, MAX_BYTES),
        MAX_BYTES / 1024
    ))
}

/// Reglas de proyecto desde `cwd` hacia arriba, sin pasar de `stop`
/// (la carpeta personal) ni de la raíz del repo git.
pub fn project_rules(cwd: &Path, stop: Option<&Path>) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        for name in PROJECT_FILES {
            let f = d.join(name);
            if let Some(text) = std::fs::read_to_string(&f).ok().and_then(capped) {
                out.push((f, text));
            }
        }
        if d.join(".git").exists() || Some(d) == stop {
            break;
        }
        dir = d.parent();
    }
    out
}

/// Todas las reglas que aplican en `cwd`.
pub fn collect(cwd: &str) -> Rules {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    Rules {
        global: capped(read_global()),
        project: project_rules(Path::new(cwd), home.as_deref()),
    }
}

impl Rules {
    pub fn is_empty(&self) -> bool {
        self.global.is_none() && self.project.is_empty()
    }

    /// Sección para el system prompt ("" si no hay reglas).
    pub fn prompt_section(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut s = String::from(
            "\n\nREGLAS DEL USUARIO (síguelas siempre; si chocan, manda la del proyecto \
             más cercano sobre las globales, y ninguna permite saltarse la aprobación \
             de comandos):",
        );
        if let Some(g) = &self.global {
            s.push_str("\n\n[reglas globales]\n");
            s.push_str(g);
        }
        for (path, text) in &self.project {
            s.push_str(&format!("\n\n[reglas del proyecto: {}]\n", path.display()));
            s.push_str(text);
        }
        s
    }

    /// Qué reglas se cargaron, para el log ("globales + AGENTS.md").
    pub fn summary(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if self.global.is_some() {
            parts.push("globales".to_string());
        }
        for (p, _) in &self.project {
            parts.push(crate::layout::tilde(&p.display().to_string()));
        }
        Some(format!("reglas: {}", parts.join(" + ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busca_hacia_arriba_hasta_el_repo() {
        let base = std::env::temp_dir().join(format!("yaat-rules-{}", std::process::id()));
        let repo = base.join("repo");
        let sub = repo.join("crates/x");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(sub.join(".yaat")).unwrap();
        std::fs::write(base.join("AGENTS.md"), "fuera del repo").unwrap();
        std::fs::write(repo.join("AGENTS.md"), "usa cargo nextest").unwrap();
        std::fs::write(sub.join(".yaat/rules.md"), "  ").unwrap(); // vacío: se ignora
        std::fs::write(sub.join("AGENTS.md"), "no toques Cargo.lock").unwrap();

        let r = project_rules(&sub, None);
        let texts: Vec<&str> = r.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(texts, ["no toques Cargo.lock", "usa cargo nextest"]);

        let rules = Rules {
            global: Some("responde en español".into()),
            project: r,
        };
        let p = rules.prompt_section();
        assert!(p.contains("responde en español") && p.contains("no toques Cargo.lock"));
        assert!(p.find("globales").unwrap() < p.find("no toques").unwrap());
        assert!(rules.summary().unwrap().starts_with("reglas: globales + "));
        assert_eq!(Rules::default().prompt_section(), "");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn recorta_archivos_grandes() {
        let big = "á".repeat(MAX_BYTES);
        let c = capped(big).unwrap();
        assert!(c.len() < MAX_BYTES + 64 && c.ends_with("KB]"));
    }
}
