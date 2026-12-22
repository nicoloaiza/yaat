//! Archivos Markdown temporales de yaat: reportes del agente y análisis
//! individuales de los subagentes (`$TMPDIR/yaat-reportes/…`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// Carpeta de reportes temporales.
pub fn dir() -> PathBuf {
    std::env::temp_dir().join("yaat-reportes")
}

/// Escribe `md` en un `.md` temporal con nombre único `prefijo-<epoch>-<ms>-<pid>-<n>.md`
/// (permisos 600 si es posible) y poda los antiguos. Devuelve la ruta.
pub fn write_markdown(prefix: &str, md: &str) -> Option<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let safe: String = prefix
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let safe = if safe.is_empty() {
        "reporte".to_string()
    } else {
        safe
    };
    let mut folder = dir();
    if std::fs::create_dir_all(&folder).is_err() {
        // Si no se puede crear la carpeta, al menos no se pierde el contenido:
        // se escribe directamente en el directorio temporal.
        folder = std::env::temp_dir();
    }
    #[cfg(unix)]
    if folder.ends_with("yaat-reportes") {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = folder.join(format!(
        "{safe}-{}-{}-{}-{seq}.md",
        now.as_secs(),
        now.subsec_millis(),
        std::process::id()
    ));
    std::fs::write(&path, md.as_bytes()).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    prune(&folder);
    Some(path)
}

/// Conserva como mucho los 80 `.md` más recientes de la carpeta de reportes.
fn prune(folder: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let is_md = p.extension().is_some_and(|x| x == "md");
            let name = p.file_name()?.to_string_lossy();
            if !is_md || !(name.starts_with("reporte-") || name.starts_with("subagente-")) {
                return None;
            }
            let modified = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, p))
        })
        .collect();
    if files.len() <= 80 {
        return;
    }
    files.sort_by_key(|(t, _)| *t);
    let excess = files.len() - 80;
    for (_, p) in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escribe_un_md_temporal_unico() {
        let a = write_markdown("subagente", "# prueba A").unwrap();
        let b = write_markdown("subagente", "# prueba B").unwrap();
        assert_ne!(a, b);
        assert_eq!(a.extension().and_then(|e| e.to_str()), Some("md"));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "# prueba A");
        assert!(a.starts_with(dir()));
        let _ = std::fs::remove_file(a);
        let _ = std::fs::remove_file(b);
    }
}
