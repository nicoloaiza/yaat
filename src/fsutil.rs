//! Lectura de archivos con tope ANTES de leer: nunca se carga un archivo
//! enorme (o un dispositivo especial que crece sin fin) solo para
//! descartar casi todo después.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Lee como mucho `max` bytes de `path`. Devuelve `(bytes, truncated)`,
/// donde `truncated` es true si había más de `max` bytes. El límite se
/// aplica también al leer (`take`), no solo al mirar `metadata`, así que
/// un archivo que crece entre la comprobación y la lectura no se lee entero.
pub fn read_capped(path: &Path, max: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut file = File::open(path)?;
    let mut buf = Vec::with_capacity(max.min(64 * 1024));
    file.by_ref().take(max as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > max {
        buf.truncate(max);
        Ok((buf, true))
    } else {
        Ok((buf, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn corta_en_el_limite() {
        let d = std::env::temp_dir().join(format!("yaat-fsutil-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("datos.txt");
        File::create(&p).unwrap().write_all(b"0123456789").unwrap();
        let (b, cut) = read_capped(&p, 4).unwrap();
        assert_eq!(b, b"0123");
        assert!(cut);
        let (b, cut) = read_capped(&p, 10).unwrap();
        assert_eq!(b, b"0123456789");
        assert!(!cut);
        let _ = std::fs::remove_dir_all(&d);
    }
}
