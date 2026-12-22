//! Historial enriquecido: cada comando con su exit code, carpeta, fecha y
//! duración (lo que corre en yaat se guarda en `~/.config/yaat/history.jsonl`),
//! más tu `~/.zsh_history` (comando y fecha). Lo usan el editor (↑/↓,
//! autosugerencias) y la búsqueda ⌃R.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;

/// Tope de entradas en memoria.
pub const MAX_ENTRIES: usize = 20_000;

#[derive(Clone, Debug, PartialEq)]
pub struct HistEntry {
    pub cmd: String,
    /// Exit code (solo para lo que corrió en yaat).
    pub exit: Option<i32>,
    /// Carpeta donde se ejecutó.
    pub cwd: Option<String>,
    /// Segundos desde 1970.
    pub ts: Option<u64>,
    /// Duración en segundos.
    pub dur: Option<f64>,
}

impl HistEntry {
    pub fn plain(cmd: impl Into<String>) -> Self {
        Self {
            cmd: cmd.into(),
            exit: None,
            cwd: None,
            ts: None,
            dur: None,
        }
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "hace 3 min", "hace 2 h", "hace 5 d".
pub fn ago(ts: u64, now: u64) -> String {
    let s = now.saturating_sub(ts);
    match s {
        0..=59 => "ahora".into(),
        60..=3_599 => format!("hace {} min", s / 60),
        3_600..=86_399 => format!("hace {} h", s / 3_600),
        _ => format!("hace {} d", s / 86_400),
    }
}

// ---------------------------------------------------------------- zsh

/// Ruta del historial de zsh: $HISTFILE, $ZDOTDIR/.zsh_history o ~/.zsh_history.
fn zsh_histfile() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("HISTFILE") {
        return Some(PathBuf::from(h));
    }
    let base = std::env::var_os("ZDOTDIR").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(base).join(".zsh_history"))
}

/// zsh guarda los bytes "metafied": 0x83 seguido de (byte ^ 32).
fn unmetafy(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut it = bytes.iter();
    while let Some(&b) = it.next() {
        if b == 0x83 {
            if let Some(&n) = it.next() {
                out.push(n ^ 32);
            }
        } else {
            out.push(b);
        }
    }
    out
}

/// Parsea un historial de zsh (simple o extendido `: ts:dur;cmd`, con
/// entradas de varias líneas terminadas en `\`).
pub fn parse_zsh(bytes: &[u8]) -> Vec<HistEntry> {
    let text = String::from_utf8_lossy(&unmetafy(bytes)).into_owned();
    let mut out: Vec<HistEntry> = Vec::new();
    let mut cur: Option<HistEntry> = None;
    for line in text.lines() {
        let mut entry = match cur.take() {
            Some(mut acc) => {
                acc.cmd.push('\n');
                acc.cmd.push_str(line);
                acc
            }
            None => {
                // ": 1700000000:0;comando"
                if let Some(rest) = line.strip_prefix(": ") {
                    match rest.split_once(';') {
                        Some((meta, cmd)) => {
                            let mut parts = meta.split(':');
                            let ts = parts.next().and_then(|t| t.trim().parse().ok());
                            let dur = parts.next().and_then(|d| d.trim().parse::<f64>().ok());
                            HistEntry {
                                cmd: cmd.to_string(),
                                exit: None,
                                cwd: None,
                                ts,
                                dur: dur.filter(|d| *d > 0.0),
                            }
                        }
                        None => HistEntry::plain(""),
                    }
                } else {
                    HistEntry::plain(line)
                }
            }
        };
        if let Some(stripped) = entry.cmd.strip_suffix('\\') {
            entry.cmd = stripped.to_string();
            cur = Some(entry);
        } else if !entry.cmd.trim().is_empty() {
            out.push(entry);
        }
    }
    out
}

// ---------------------------------------------------------------- yaat

pub fn yaat_file() -> Option<PathBuf> {
    crate::config::yaat_dir().map(|d| d.join("history.jsonl"))
}

fn to_json(e: &HistEntry) -> Value {
    let mut v = json!({ "cmd": e.cmd });
    if let Some(x) = e.exit {
        v["exit"] = json!(x);
    }
    if let Some(x) = &e.cwd {
        v["cwd"] = json!(x);
    }
    if let Some(x) = e.ts {
        v["ts"] = json!(x);
    }
    if let Some(x) = e.dur {
        v["dur"] = json!((x * 100.0).round() / 100.0);
    }
    v
}

pub fn parse_jsonl(text: &str) -> Vec<HistEntry> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            let cmd = v["cmd"].as_str()?.to_string();
            Some(HistEntry {
                cmd,
                exit: v["exit"].as_i64().map(|x| x as i32),
                cwd: v["cwd"].as_str().map(String::from),
                ts: v["ts"].as_u64(),
                dur: v["dur"].as_f64(),
            })
        })
        .collect()
}

/// Agrega una entrada al archivo de yaat (permisos 600).
pub fn append(e: &HistEntry) {
    let Some(path) = yaat_file() else { return };
    if crate::config::ensure_dir().is_err() {
        return;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut f) = opts.open(path) {
        use std::io::Write;
        let _ = writeln!(f, "{}", to_json(e));
    }
}

/// Junta dos historiales ordenando por fecha (las entradas sin fecha van
/// primero, en su orden). Estable.
pub fn merge(mut a: Vec<HistEntry>, b: Vec<HistEntry>) -> Vec<HistEntry> {
    a.extend(b);
    a.sort_by_key(|e| e.ts.unwrap_or(0));
    if a.len() > MAX_ENTRIES {
        let excess = a.len() - MAX_ENTRIES;
        a.drain(0..excess);
    }
    a
}

/// Carga zsh + yaat.
pub fn load() -> Vec<HistEntry> {
    let zsh = zsh_histfile()
        .and_then(|p| std::fs::read(p).ok())
        .map(|b| parse_zsh(&b))
        .unwrap_or_default();
    let ours = yaat_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| parse_jsonl(&t))
        .unwrap_or_default();
    merge(zsh, ours)
}

/// Comandos únicos, del más viejo al más reciente (para ↑/↓).
pub fn unique_commands(entries: &[HistEntry]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut rev: Vec<String> = Vec::new();
    for e in entries.iter().rev() {
        if seen.insert(e.cmd.as_str()) {
            rev.push(e.cmd.clone());
        }
    }
    rev.reverse();
    rev
}

/// Búsqueda: cada palabra de `query` debe aparecer (sin mayúsculas); sin
/// duplicados (queda la ejecución más reciente, con sus datos); lo más
/// reciente primero. `cwd`: solo lo que corrió en esa carpeta.
pub fn search<'a>(
    entries: &'a [HistEntry],
    query: &str,
    cwd: Option<&str>,
    limit: usize,
) -> Vec<&'a HistEntry> {
    let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for e in entries.iter().rev() {
        // el filtro de carpeta va ANTES del dedup: si no, un comando que se
        // corrió más reciente en OTRA carpeta se marca "visto" aquí y la
        // ejecución (más vieja) de la carpeta que sí buscamos se pierde.
        if let Some(dir) = cwd {
            if e.cwd.as_deref() != Some(dir) {
                continue;
            }
        }
        if !seen.insert(e.cmd.as_str()) {
            continue;
        }
        let low = e.cmd.to_lowercase();
        if terms.iter().all(|t| low.contains(t.as_str())) {
            out.push(e);
        }
    }
    // primero lo que empieza con la búsqueda, luego lo que tiene una
    // palabra que empieza con ella, luego el resto (cada grupo por recencia)
    let q = query.trim().to_lowercase();
    let rank = |e: &HistEntry| -> u8 {
        let low = e.cmd.to_lowercase();
        if q.is_empty() || low.starts_with(&q) {
            0
        } else if terms.iter().all(|t| {
            low.split(|c: char| c.is_whitespace() || c == '/')
                .any(|w| w.starts_with(t.as_str()))
        }) {
            1
        } else {
            2
        }
    };
    out.sort_by_key(|e| rank(e));
    out.truncate(limit);
    out
}

/// Sugerencia en gris: el comando más reciente que empieza con `prefix` y
/// es más largo. Solo para una línea.
pub fn suggest<'a>(commands: &'a [String], prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() || prefix.contains('\n') {
        return None;
    }
    commands
        .iter()
        .rev()
        .find(|c| c.len() > prefix.len() && c.starts_with(prefix) && !c.contains('\n'))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zsh_extendido_con_fecha_y_multilinea() {
        let h = parse_zsh(b": 1700000000:0;ls -la\n: 1700000001:3;echo uno\\\ndos\ngit status\n");
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].ts, Some(1_700_000_000));
        assert_eq!(h[1].cmd, "echo uno\ndos");
        assert_eq!(h[1].dur, Some(3.0));
        assert_eq!(h[2].cmd, "git status");
    }

    #[test]
    fn zsh_metafied() {
        let h = parse_zsh(&[b'c', b'a', b'f', 0xc3, 0x83, 0x89, b'\n']);
        assert_eq!(h[0].cmd, "café");
    }

    #[test]
    fn jsonl_ida_y_vuelta() {
        let e = HistEntry {
            cmd: "cargo test".into(),
            exit: Some(101),
            cwd: Some("/p".into()),
            ts: Some(5),
            dur: Some(1.234),
        };
        let back = parse_jsonl(&to_json(&e).to_string());
        assert_eq!(back[0].exit, Some(101));
        assert_eq!(back[0].cwd.as_deref(), Some("/p"));
        assert_eq!(back[0].dur, Some(1.23));
    }

    #[test]
    fn busqueda_por_palabras_sin_duplicados_y_por_carpeta() {
        let mut a = HistEntry::plain("git push origin main");
        a.cwd = Some("/p".into());
        let mut b = HistEntry::plain("git status");
        b.cwd = Some("/q".into());
        let mut c = HistEntry::plain("git push origin main");
        c.cwd = Some("/p".into());
        c.exit = Some(1);
        let all = vec![a, b, c];
        let r = search(&all, "push main", None, 10);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].exit, Some(1)); // la más reciente
        assert_eq!(search(&all, "git", Some("/q"), 10).len(), 1);
    }

    #[test]
    fn carpeta_no_pierde_resultados_por_el_dedup() {
        // "ls" corrió más reciente en /otra (no nos interesa) y antes en
        // /p (sí): buscar "solo esta carpeta" (/p) debe encontrarlo, no
        // perderlo porque la ejecución de /otra ya "vio" ese comando.
        let mut viejo = HistEntry::plain("ls -la");
        viejo.cwd = Some("/p".into());
        let mut reciente = HistEntry::plain("ls -la");
        reciente.cwd = Some("/otra".into());
        let all = vec![viejo, reciente];
        let r = search(&all, "ls", Some("/p"), 10);
        assert_eq!(r.len(), 1, "no debería perderse: {r:?}");
        assert_eq!(r[0].cwd.as_deref(), Some("/p"));
    }

    #[test]
    fn busqueda_prefiere_inicio_de_palabra() {
        let all = vec![HistEntry::plain("ls -la"), HistEntry::plain("false")];
        let r = search(&all, "ls", None, 10);
        assert_eq!(r[0].cmd, "ls -la"); // aunque "false" es más reciente
    }

    #[test]
    fn sugerencia_mas_reciente() {
        let c: Vec<String> = ["git status", "git stash", "ls"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(suggest(&c, "git st"), Some("git stash"));
        assert_eq!(suggest(&c, "ls"), None);
        assert_eq!(suggest(&c, ""), None);
    }

    #[test]
    fn hace_cuanto() {
        assert_eq!(ago(100, 130), "ahora");
        assert_eq!(ago(0, 7_200), "hace 2 h");
    }
}
