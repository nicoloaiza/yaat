//! Utilidades de texto compartidas: recorte seguro de UTF-8.
//!
//! `String::truncate(n)` corta por posición de BYTE y hace panic si `n`
//! cae en mitad de un carácter multibyte (acentos, ñ, emoji, €…). Cualquier
//! texto que no controlamos (salida de un comando, cuerpo de error de una
//! API, descripción de una herramienta MCP) puede traer uno justo ahí.

/// Recorta `s` a lo sumo `max` bytes sin partir un carácter UTF-8 por la
/// mitad: retrocede hasta el límite de carácter válido más cercano.
pub fn truncate_chars(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let mut cut = max;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s.truncate(cut);
}

/// Como `truncate_chars`, pero sobre un `&str` prestado: devuelve una
/// copia ya recortada.
pub fn truncated(s: &str, max: usize) -> String {
    let mut out = s.to_string();
    truncate_chars(&mut out, max);
    out
}

/// Se queda con los últimos `max_bytes` (o menos) de `s`, sin partir un
/// carácter UTF-8: si el corte cae a mitad de uno, avanza hasta el
/// siguiente límite válido (puede quedarse con un poco menos de lo pedido).
pub fn tail(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut cut = s.len() - max_bytes;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    &s[cut..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_parte_caracteres_multibyte() {
        // "é" (2 bytes) justo en el límite: debe recortar ANTES de él, no
        // a la mitad.
        let mut s = "abcé".to_string(); // a,b,c = 3 bytes, é = 2 bytes (4..6)
        truncate_chars(&mut s, 4); // cae en medio de é
        assert_eq!(s, "abc");

        let mut s2 = "héllo".to_string();
        truncate_chars(&mut s2, 100); // no hace falta recortar
        assert_eq!(s2, "héllo");

        assert_eq!(truncated("ñandú", 1), "");
        assert_eq!(truncated("ñandú", 2), "ñ");
    }

    #[test]
    fn tail_no_parte_caracteres() {
        // "é" ocupa 2 bytes: pedir solo 1 no alcanza para incluirlo entero,
        // así que se queda con menos de lo pedido (vacío) en vez de partirlo.
        assert_eq!(tail("abcé", 1), "");
        assert_eq!(tail("abcé", 2), "é");
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("hola", 100), "hola");
    }
}
