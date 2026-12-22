//! Atajos configurables. Cada acción tiene un id estable (`split_right`…)
//! y uno o varios atajos. Los cambios del usuario se guardan en la config
//! como `YAAT_KEYS="split_right=cmd+d; find=none"` (solo lo que difiere de
//! los de fábrica).
//!
//! `cmd` es el modificador principal: ⌘ en macOS, Ctrl en Linux.

use eframe::egui::{Key, Modifiers};

/// Una combinación: modificador principal + ⇧/⌥ opcionales + tecla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

/// Acciones a las que se les puede cambiar el atajo:
/// (id, descripción, atajos macOS, atajos Linux).
pub const BINDABLE: &[(&str, &str, &str, &str)] = &[
    ("new_tab", "Nueva pestaña", "cmd+t", "cmd+t"),
    ("new_window", "Nueva ventana", "cmd+n", "cmd+n"),
    ("close_tab", "Cerrar panel o pestaña", "cmd+w", "cmd+w"),
    (
        "next_tab",
        "Pestaña siguiente",
        "cmd+shift+]",
        "cmd+shift+]",
    ),
    ("prev_tab", "Pestaña anterior", "cmd+shift+[", "cmd+shift+["),
    (
        "split_right",
        "Dividir a la derecha",
        "cmd+d",
        "cmd+shift+d",
    ),
    (
        "split_down",
        "Dividir hacia abajo",
        "cmd+shift+d",
        "cmd+shift+e",
    ),
    ("next_pane", "Panel siguiente", "cmd+]", "cmd+]"),
    ("prev_pane", "Panel anterior", "cmd+[", "cmd+["),
    ("find", "Buscar en la salida", "cmd+f", "cmd+shift+f"),
    ("palette", "Paleta de comandos", "cmd+p", "cmd+shift+p"),
    ("chat", "Abrir o cerrar el chat", "cmd+j", "cmd+shift+j"),
    (
        "review",
        "Revisar los cambios (git diff)",
        "cmd+shift+g",
        "cmd+shift+g",
    ),
    (
        "voice",
        "Dictar (empezar o terminar)",
        "cmd+shift+m",
        "cmd+shift+m",
    ),
    (
        "drive",
        "Biblioteca: workflows, notebooks, prompts",
        "cmd+shift+l",
        "cmd+shift+l",
    ),
    (
        "files",
        "Archivos y editor de código",
        "cmd+shift+o",
        "cmd+shift+o",
    ),
    (
        "agents",
        "Agentes en segundo plano",
        "cmd+shift+a",
        "cmd+shift+a",
    ),
    ("settings", "Configuración", "cmd+,", "cmd+,"),
    ("ai_mode", "Modo IA", "cmd+k", "cmd+k"),
    ("agent", "Lanzar el agente", "cmd+shift+k", "cmd+shift+k"),
    (
        "collapse_all",
        "Plegar o desplegar todo",
        "cmd+shift+.",
        "cmd+shift+.",
    ),
    ("prev_block", "Bloque anterior", "cmd+up", "cmd+up"),
    ("next_block", "Bloque siguiente", "cmd+down", "cmd+down"),
    ("bookmark", "Marcar el bloque", "cmd+b", "cmd+shift+b"),
    (
        "prev_bookmark",
        "Marcador anterior",
        "cmd+shift+up",
        "cmd+shift+up",
    ),
    (
        "next_bookmark",
        "Marcador siguiente",
        "cmd+shift+down",
        "cmd+shift+down",
    ),
    ("save_layout", "Guardar la distribución actual", "", ""),
];

fn key_from(name: &str) -> Option<Key> {
    let n = name.to_ascii_lowercase();
    Some(match n.as_str() {
        "up" | "arriba" | "↑" => Key::ArrowUp,
        "down" | "abajo" | "↓" => Key::ArrowDown,
        "left" | "izquierda" | "←" => Key::ArrowLeft,
        "right" | "derecha" | "→" => Key::ArrowRight,
        "[" => Key::OpenBracket,
        "]" => Key::CloseBracket,
        "," => Key::Comma,
        "." => Key::Period,
        ";" => Key::Semicolon,
        "/" => Key::Slash,
        "-" => Key::Minus,
        "=" | "+" => Key::Equals,
        "enter" | "return" => Key::Enter,
        "space" | "espacio" => Key::Space,
        "tab" => Key::Tab,
        _ => return Key::from_name(&n.to_ascii_uppercase()).or_else(|| Key::from_name(name)),
    })
}

fn key_label(k: Key) -> String {
    match k {
        Key::ArrowUp => "Arriba".into(),
        Key::ArrowDown => "Abajo".into(),
        Key::ArrowLeft => "Izquierda".into(),
        Key::ArrowRight => "Derecha".into(),
        Key::OpenBracket => "[".into(),
        Key::CloseBracket => "]".into(),
        Key::Comma => ",".into(),
        Key::Period => ".".into(),
        Key::Semicolon => ";".into(),
        Key::Slash => "/".into(),
        Key::Minus => "-".into(),
        Key::Equals => "=".into(),
        Key::Space => "Espacio".into(),
        k => k.name().to_string(),
    }
}

fn key_token(k: Key) -> String {
    match k {
        Key::ArrowUp => "up".into(),
        Key::ArrowDown => "down".into(),
        Key::ArrowLeft => "left".into(),
        Key::ArrowRight => "right".into(),
        Key::Space => "space".into(),
        k => key_label(k).to_ascii_lowercase(),
    }
}

impl Chord {
    /// "cmd+shift+d" → Chord. Sin el modificador principal no vale: las
    /// teclas sueltas son del shell.
    pub fn parse(s: &str) -> Option<Chord> {
        let s = s.trim();
        // "cmd++" o "cmd+shift++": el último "+" es la tecla
        let (mods, key) = match s.strip_suffix("++") {
            Some(m) => (m, "+"),
            None => s.rsplit_once('+')?,
        };
        let (mut cmd, mut shift, mut alt) = (false, false, false);
        for m in mods.split('+') {
            match m.trim().to_ascii_lowercase().as_str() {
                "cmd" | "mod" | "ctrl" | "super" | "⌘" => cmd = true,
                "shift" | "mayús" | "mayus" | "⇧" => shift = true,
                "alt" | "opt" | "option" | "⌥" => alt = true,
                _ => return None,
            }
        }
        if !cmd {
            return None;
        }
        Some(Chord {
            shift,
            alt,
            key: key_from(key.trim())?,
        })
    }

    /// Forma para guardar: "cmd+shift+d".
    pub fn to_config(self) -> String {
        let mut s = "cmd+".to_string();
        if self.shift {
            s.push_str("shift+");
        }
        if self.alt {
            s.push_str("alt+");
        }
        s.push_str(&key_token(self.key));
        s
    }

    /// Para mostrar: "⌘+Mayús+D" / "Ctrl+Mayús+D".
    pub fn label(self) -> String {
        let mut s = crate::platform::MOD_LABEL.trim_end_matches('+').to_string();
        s.push('+');
        if self.shift {
            s.push_str("Mayús+");
        }
        if self.alt {
            s.push_str(if cfg!(target_os = "macos") {
                "Opción+"
            } else {
                "Alt+"
            });
        }
        s.push_str(&key_label(self.key));
        s
    }

    /// ¿Esta tecla con estos modificadores es el atajo?
    pub fn matches(self, key: Key, m: &Modifiers) -> bool {
        primary_held(m, cfg!(target_os = "macos"))
            && self.key == key
            && self.shift == m.shift
            && self.alt == m.alt
    }
}

/// `m.command` ya es "el modificador principal del SO" (⌘ en macOS, Ctrl
/// en los demás), así que basta con eso. Sumar `|| m.ctrl` sin condición
/// rompía macOS: Ctrl+F/B/N/P/O/T… (atajos de los programas dentro de la
/// pestaña: paginación de less/vim, completado en zsh/python…) disparaban
/// también los atajos de yaat (buscar, nueva pestaña…), robándole esas
/// teclas al programa que corre dentro. Recibe `mac` por parámetro (en vez
/// de usar `cfg!` aquí mismo) para poder probar la rama de macOS desde
/// cualquier plataforma.
fn primary_held(m: &Modifiers, mac: bool) -> bool {
    m.command || (!mac && m.ctrl)
}

/// Parte `s` en `sep`, salvo cuando el separador va justo tras un `+`
/// (ahí es la tecla: "cmd+," o "cmd+;").
fn split_keys(s: &str, sep: &[char]) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut prev = ' ';
    for c in s.chars() {
        if sep.contains(&c) && prev != '+' {
            out.push(String::new());
            prev = ' ';
            continue;
        }
        out.last_mut().unwrap().push(c);
        prev = c;
    }
    out
}

/// Lista de atajos "cmd+d, cmd+shift+d" (o "none"/vacío = sin atajo).
fn parse_list(s: &str) -> Vec<Chord> {
    split_keys(s, &[','])
        .iter()
        .filter_map(|c| Chord::parse(c))
        .collect()
}

/// Atajos de fábrica de una acción.
pub fn defaults(id: &str) -> Vec<Chord> {
    BINDABLE
        .iter()
        .find(|b| b.0 == id)
        .map(|b| parse_list(if cfg!(target_os = "macos") { b.2 } else { b.3 }))
        .unwrap_or_default()
}

/// Lee `YAAT_KEYS` ("id=atajos; id=atajos") a pares (id, atajos).
pub fn parse_overrides(s: &str) -> Vec<(String, Vec<Chord>)> {
    split_keys(s, &[';', '\n'])
        .into_iter()
        .filter_map(|part| {
            let part = part.trim();
            if part.is_empty() || part.starts_with('#') {
                return None;
            }
            let (id, keys) = part.split_once('=')?;
            let keys = keys.to_string();
            let id = id.trim();
            BINDABLE
                .iter()
                .any(|b| b.0 == id)
                .then(|| (id.to_string(), parse_list(&keys)))
        })
        .collect()
}

/// Mapa efectivo: fábrica + cambios del usuario.
#[derive(Clone, Debug, PartialEq)]
pub struct Keymap {
    pub binds: Vec<(&'static str, Vec<Chord>)>,
}

impl Keymap {
    pub fn from_overrides(s: &str) -> Keymap {
        let over = parse_overrides(s);
        let binds = BINDABLE
            .iter()
            .map(|b| {
                let chords = over
                    .iter()
                    .rev()
                    .find(|(id, _)| id == b.0)
                    .map(|(_, c)| c.clone())
                    .unwrap_or_else(|| defaults(b.0));
                (b.0, chords)
            })
            .collect();
        Keymap { binds }
    }

    /// El mapa de la config actual.
    pub fn current() -> Keymap {
        Keymap::from_overrides(&crate::config::get().keys)
    }

    /// Acción de esta tecla, si tiene atajo.
    pub fn lookup(&self, key: Key, m: &Modifiers) -> Option<&'static str> {
        self.binds
            .iter()
            .find(|(_, cs)| cs.iter().any(|c| c.matches(key, m)))
            .map(|(id, _)| *id)
    }

    pub fn get(&self, id: &str) -> &[Chord] {
        self.binds
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, c)| c.as_slice())
            .unwrap_or(&[])
    }

    /// "⌘+D" (el primero), o "" si no tiene.
    pub fn label(&self, id: &str) -> String {
        self.get(id).first().map(|c| c.label()).unwrap_or_default()
    }

    /// Asigna `chord` a `id` (y se lo quita a cualquier otra acción que lo
    /// tuviera). Devuelve la acción que lo perdió.
    pub fn assign(&mut self, id: &str, chord: Option<Chord>) -> Option<&'static str> {
        let mut lost = None;
        if let Some(c) = chord {
            for (other, cs) in &mut self.binds {
                if *other != id && cs.contains(&c) {
                    cs.retain(|x| *x != c);
                    lost = Some(*other);
                }
            }
        }
        if let Some((_, cs)) = self.binds.iter_mut().find(|(i, _)| *i == id) {
            *cs = chord.into_iter().collect();
        }
        lost
    }

    /// Lo que difiere de fábrica, en el formato de `YAAT_KEYS`.
    pub fn to_overrides(&self) -> String {
        self.binds
            .iter()
            .filter(|(id, cs)| *cs != defaults(id))
            .map(|(id, cs)| {
                let v = if cs.is_empty() {
                    "none".to_string()
                } else {
                    cs.iter()
                        .map(|c| c.to_config())
                        .collect::<Vec<_>>()
                        .join(",")
                };
                format!("{id}={v}")
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// Descripción de una acción.
pub fn describe(id: &str) -> &'static str {
    BINDABLE
        .iter()
        .find(|b| b.0 == id)
        .map(|b| b.1)
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(shift: bool) -> Modifiers {
        Modifiers {
            command: true,
            ctrl: true,
            shift,
            ..Default::default()
        }
    }

    #[test]
    fn ctrl_no_es_el_principal_en_macos() {
        let solo_ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let solo_cmd = Modifiers {
            command: true,
            ..Default::default()
        };
        // en macOS, Ctrl+letra es del programa de la pestaña (vim/less/…),
        // no un atajo de yaat: solo ⌘ cuenta como principal
        assert!(!primary_held(&solo_ctrl, true));
        assert!(primary_held(&solo_cmd, true));
        // fuera de macOS, Ctrl SÍ es el modificador principal
        assert!(primary_held(&solo_ctrl, false));
        assert!(primary_held(&solo_cmd, false));
    }

    #[test]
    fn cmd_shift_k_lanza_el_agente_y_cmd_k_el_modo_ia() {
        let km = Keymap::from_overrides("");
        let con_shift = Modifiers {
            command: true,
            mac_cmd: true,
            shift: true,
            ..Default::default()
        };
        let sin_shift = Modifiers {
            command: true,
            mac_cmd: true,
            ..Default::default()
        };
        assert_eq!(km.lookup(Key::K, &con_shift), Some("agent"));
        assert_eq!(km.lookup(Key::K, &sin_shift), Some("ai_mode"));
        // con alt no debe disparar ninguno de los dos
        let con_alt = Modifiers {
            command: true,
            mac_cmd: true,
            shift: true,
            alt: true,
            ..Default::default()
        };
        assert_eq!(km.lookup(Key::K, &con_alt), None);
    }

    #[test]
    fn parsea_atajos() {
        let c = Chord::parse("cmd+shift+d").unwrap();
        assert!(c.shift && !c.alt && c.key == Key::D);
        assert_eq!(Chord::parse("Ctrl+Mayús+Arriba").unwrap().key, Key::ArrowUp);
        assert_eq!(Chord::parse("cmd+]").unwrap().key, Key::CloseBracket);
        assert_eq!(Chord::parse("cmd++").unwrap().key, Key::Equals);
        assert!(Chord::parse("shift+d").is_none(), "sin cmd no vale");
        assert!(Chord::parse("cmd+noexiste").is_none());
        assert_eq!(
            Chord::parse("cmd+alt+left").unwrap().to_config(),
            "cmd+alt+left"
        );
    }

    #[test]
    fn cambios_del_usuario() {
        let mut km = Keymap::from_overrides("find=cmd+g; palette=none; foo=cmd+x");
        assert_eq!(km.lookup(Key::G, &m(false)), Some("find"));
        assert!(km.get("palette").is_empty());
        assert_eq!(km.lookup(Key::T, &m(false)), Some("new_tab"));
        // reasignar un atajo ocupado se lo quita a la otra acción
        let lost = km.assign("palette", Chord::parse("cmd+t"));
        assert_eq!(lost, Some("new_tab"));
        assert_eq!(km.lookup(Key::T, &m(false)), Some("palette"));
        let s = km.to_overrides();
        assert!(
            s.contains("find=cmd+g") && s.contains("palette=cmd+t") && s.contains("new_tab=none")
        );
        assert_eq!(Keymap::from_overrides(&s), km, "ida y vuelta");
        assert_eq!(Keymap::from_overrides("").to_overrides(), "");
        // "," y ";" como teclas
        assert_eq!(
            Keymap::from_overrides("").get("settings"),
            &[Chord::parse("cmd+,").unwrap()][..]
        );
        let km = Keymap::from_overrides("find=cmd+;,cmd+g; settings=cmd+shift+,");
        assert_eq!(km.get("find").len(), 2);
        assert_eq!(km.get("find")[0].key, Key::Semicolon);
        assert!(km.get("settings")[0].shift);
        assert_eq!(Keymap::from_overrides(&km.to_overrides()), km);
    }
}
