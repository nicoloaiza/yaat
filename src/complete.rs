//! Completado propio para el menú de Tab: comandos (todo lo que tu zsh
//! conoce: ejecutables, alias, funciones, builtins), subcomandos de git y
//! rutas. Si no encuentra nada, el editor le pasa el Tab a zsh.

use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command,
    Sub,
    Dir,
    File,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cand {
    /// Texto que reemplaza al token (con la carpeta incluida en rutas).
    pub text: String,
    /// Lo que se muestra en el menú (solo el nombre en rutas).
    pub label: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    /// Índice (en caracteres) donde empieza el token a reemplazar.
    pub start: usize,
    pub cands: Vec<Cand>,
}

const MAX_CANDS: usize = 200;

const GIT_SUBS: &[&str] = &[
    "add",
    "bisect",
    "blame",
    "branch",
    "checkout",
    "cherry-pick",
    "clean",
    "clone",
    "commit",
    "config",
    "diff",
    "fetch",
    "grep",
    "init",
    "log",
    "merge",
    "mv",
    "pull",
    "push",
    "rebase",
    "reflog",
    "remote",
    "reset",
    "restore",
    "revert",
    "rm",
    "show",
    "stash",
    "status",
    "switch",
    "tag",
    "worktree",
];

// ---------------------------------------------------------------- comandos

static COMMANDS: OnceLock<Arc<RwLock<Vec<String>>>> = OnceLock::new();

fn commands_cell() -> &'static Arc<RwLock<Vec<String>>> {
    COMMANDS.get_or_init(|| Arc::new(RwLock::new(Vec::new())))
}

/// Carga en segundo plano los comandos que conoce tu zsh (con tu PATH de
/// login, alias y funciones). Mientras tanto se usa el PATH del proceso.
pub fn warm_up() {
    let cell = commands_cell().clone();
    std::thread::spawn(move || {
        let mut list = path_commands(&std::env::var("PATH").unwrap_or_default());
        if let Ok(mut c) = cell.write() {
            *c = list.clone();
        }
        if let Some(more) = zsh_commands() {
            list.extend(more);
            list.sort();
            list.dedup();
            if let Ok(mut c) = cell.write() {
                *c = list;
            }
        }
    });
}

pub fn commands() -> Vec<String> {
    commands_cell()
        .read()
        .map(|c| c.clone())
        .unwrap_or_default()
}

/// Ejecutables de las carpetas de `path`.
pub fn path_commands(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    for dir in path.split(':').filter(|d| !d.is_empty()) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let exec = e
                    .metadata()
                    .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false);
                if !exec {
                    continue;
                }
            }
            out.push(name);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Lo que conoce un zsh interactivo de login: ejecutables, alias,
/// funciones y builtins. Sale en ≤ 5 s o se descarta.
fn zsh_commands() -> Option<Vec<String>> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(crate::pty::zsh_path())
        .args([
            "-l",
            "-i",
            "-c",
            "print -rl -- ${(k)commands} ${(k)aliases} ${(k)functions} ${(k)builtins}",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    Some(
        text.lines()
            .map(str::trim)
            // nombres de comando razonables (las funciones internas empiezan con _)
            .filter(|l| !l.is_empty() && !l.starts_with('_') && !l.contains(char::is_whitespace))
            .map(String::from)
            .collect(),
    )
}

// ---------------------------------------------------------------- completar

/// Completa el token bajo el cursor (`cursor` en caracteres).
pub fn complete(line: &str, cursor: usize, cwd: &str, commands: &[String]) -> Option<Completion> {
    let chars: Vec<char> = line.chars().collect();
    let cursor = cursor.min(chars.len());
    // el token termina en el cursor y empieza tras el último espacio
    let start = chars[..cursor]
        .iter()
        .rposition(|c| c.is_whitespace())
        .map(|p| p + 1)
        .unwrap_or(0);
    let token: String = chars[start..cursor].iter().collect();
    let before: String = chars[..start].iter().collect();
    // ¿primera palabra del comando? (tras |, ;, && o al principio)
    let seg = before.rsplit(['|', ';', '&']).next().unwrap_or("").trim();
    let first_word = seg.is_empty();

    let cands = if first_word && !token.contains('/') {
        if token.is_empty() {
            return None;
        }
        let mut v: Vec<Cand> = commands
            .iter()
            .filter(|c| c.starts_with(&token))
            .take(MAX_CANDS)
            .map(|c| Cand {
                text: c.clone(),
                label: c.clone(),
                kind: Kind::Command,
            })
            .collect();
        v.sort_by(|a, b| a.text.len().cmp(&b.text.len()).then(a.text.cmp(&b.text)));
        v
    } else if seg == "git" && !token.contains('/') && !token.starts_with('-') {
        GIT_SUBS
            .iter()
            .filter(|s| s.starts_with(&token))
            .map(|s| Cand {
                text: s.to_string(),
                label: s.to_string(),
                kind: Kind::Sub,
            })
            .collect()
    } else if token.starts_with('-') {
        return None; // opciones: que las complete zsh
    } else {
        paths(&token, cwd)
    };
    (!cands.is_empty()).then_some(Completion { start, cands })
}

/// Rutas que empiezan con `token` (relativas a `cwd`, con `~`).
fn paths(token: &str, cwd: &str) -> Vec<Cand> {
    let (dir_part, prefix) = match token.rfind('/') {
        Some(i) => (&token[..=i], &token[i + 1..]),
        None => ("", token),
    };
    let home = std::env::var("HOME").unwrap_or_default();
    let expanded = if dir_part == "~/" || dir_part.starts_with("~/") {
        format!("{home}{}", &dir_part[1..])
    } else {
        dir_part.to_string()
    };
    let base = if expanded.is_empty() {
        cwd.to_string()
    } else if Path::new(&expanded).is_absolute() {
        expanded
    } else {
        format!("{cwd}/{expanded}")
    };
    let Ok(rd) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut v: Vec<Cand> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with(prefix) || (name.starts_with('.') && !prefix.starts_with('.')) {
                return None;
            }
            let is_dir = e.path().is_dir();
            let label = if is_dir {
                format!("{name}/")
            } else {
                name.clone()
            };
            Some(Cand {
                text: format!("{dir_part}{}", escape(&label)),
                label,
                kind: if is_dir { Kind::Dir } else { Kind::File },
            })
        })
        .take(MAX_CANDS)
        .collect();
    v.sort_by_key(|c| c.label.to_lowercase());
    v
}

/// Escapa espacios y caracteres especiales del shell.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() || "'\"\\$`!*?&;|<>()[]{}#".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Prefijo común de los candidatos (para completar hasta donde se pueda).
pub fn common_prefix(cands: &[Cand]) -> String {
    let Some(first) = cands.first() else {
        return String::new();
    };
    let mut p: Vec<char> = first.text.chars().collect();
    for c in &cands[1..] {
        let n = p
            .iter()
            .zip(c.text.chars())
            .take_while(|(a, b)| **a == *b)
            .count();
        p.truncate(n);
    }
    p.into_iter().collect()
}

/// Aplica un candidato: devuelve (línea nueva, cursor nuevo). Tras un
/// comando o archivo agrega un espacio; tras una carpeta no.
pub fn apply(line: &str, cursor: usize, comp_start: usize, cand: &Cand) -> (String, usize) {
    let chars: Vec<char> = line.chars().collect();
    let cursor = cursor.min(chars.len());
    let mut out: String = chars[..comp_start].iter().collect();
    out.push_str(&cand.text);
    if cand.kind != Kind::Dir {
        out.push(' ');
    }
    let new_cursor = out.chars().count();
    out.extend(chars[cursor..].iter());
    (out, new_cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> String {
        let d = std::env::temp_dir().join(format!("yaat-comp-{}", std::process::id()));
        let _ = std::fs::create_dir_all(d.join("src"));
        let _ = std::fs::create_dir_all(d.join("scripts"));
        let _ = std::fs::write(d.join("Cargo.toml"), "");
        let _ = std::fs::write(d.join("mi archivo.txt"), "");
        let _ = std::fs::write(d.join(".oculto"), "");
        d.to_string_lossy().into_owned()
    }

    #[test]
    fn comandos_en_la_primera_palabra() {
        let cmds = vec!["git".to_string(), "gitk".to_string(), "grep".to_string()];
        let c = complete("gi", 2, "/", &cmds).unwrap();
        assert_eq!(c.start, 0);
        let names: Vec<_> = c.cands.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(names, vec!["git", "gitk"]);
        // tras un pipe también es primera palabra
        assert!(complete("ls | gr", 7, "/", &cmds).is_some());
    }

    #[test]
    fn subcomandos_de_git() {
        let c = complete("git che", 7, "/", &[]).unwrap();
        assert_eq!(c.cands[0].text, "checkout");
        assert_eq!(c.cands[1].text, "cherry-pick");
    }

    #[test]
    fn rutas_relativas_carpetas_y_escape() {
        let d = tmp();
        let c = complete("ls s", 4, &d, &[]).unwrap();
        let labels: Vec<_> = c.cands.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, vec!["scripts/", "src/"]);
        let c = complete("cat mi", 6, &d, &[]).unwrap();
        assert_eq!(c.cands[0].text, "mi\\ archivo.txt");
        // ocultos solo si el prefijo empieza con punto
        assert!(complete("ls ", 3, &d, &[])
            .unwrap()
            .cands
            .iter()
            .all(|c| !c.label.starts_with('.')));
        assert!(complete("ls .o", 5, &d, &[]).is_some());
    }

    #[test]
    fn aplicar_y_prefijo_comun() {
        let cands = vec![
            Cand {
                text: "scripts/".into(),
                label: "scripts/".into(),
                kind: Kind::Dir,
            },
            Cand {
                text: "src/".into(),
                label: "src/".into(),
                kind: Kind::Dir,
            },
        ];
        assert_eq!(common_prefix(&cands), "s");
        assert_eq!(apply("cd s", 4, 3, &cands[1]), ("cd src/".into(), 7));
        let f = Cand {
            text: "Cargo.toml".into(),
            label: "Cargo.toml".into(),
            kind: Kind::File,
        };
        assert_eq!(apply("cat Ca", 6, 4, &f), ("cat Cargo.toml ".into(), 15));
    }

    #[test]
    fn opciones_las_completa_zsh() {
        assert!(complete("ls --al", 7, "/", &[]).is_none());
    }
}
