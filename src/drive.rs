//! La biblioteca de yaat ("drive"): workflows, notebooks, prompts y
//! entornos guardados.
//!
//! Hay dos lugares:
//! - **personal**: `~/.config/yaat/drive/`;
//! - **equipo**: la carpeta compartida que elijas (un repo git, Dropbox,
//!   iCloud…). Lo que guardes ahí lo ve todo el que comparta la carpeta.
//!
//! Dentro, cada tipo en su subcarpeta: `workflows/*.json`,
//! `notebooks/*.md`, `prompts/*.json`, `envs/*.json`. Son archivos simples
//! para que se puedan revisar en un PR. Los valores secretos de un entorno
//! NUNCA van en el archivo: se guardan en tu Llavero (o en un archivo 600).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Personal,
    Team,
}

impl Place {
    pub fn label(self) -> &'static str {
        match self {
            Place::Personal => "personal",
            Place::Team => "equipo",
        }
    }
}

pub fn personal_dir() -> Option<PathBuf> {
    crate::config::yaat_dir().map(|d| d.join("drive"))
}

/// La carpeta del equipo, si está configurada y existe.
pub fn team_dir() -> Option<PathBuf> {
    let t = crate::config::get().team_dir;
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    let p = match t.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(t),
    };
    p.is_dir().then_some(p)
}

pub fn dir_of(place: Place) -> Option<PathBuf> {
    match place {
        Place::Personal => personal_dir(),
        Place::Team => team_dir(),
    }
}

/// Nombre de archivo a partir de un nombre ("Desplegar a staging" → "desplegar-a-staging").
pub fn slug(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' => 'a',
            'é' | 'è' | 'ë' => 'e',
            'í' | 'ì' | 'ï' => 'i',
            'ó' | 'ò' | 'ö' => 'o',
            'ú' | 'ù' | 'ü' => 'u',
            'ñ' => 'n',
            c if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect();
    let s = s
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if s.is_empty() {
        "sin-nombre".into()
    } else {
        s.chars().take(60).collect()
    }
}

// ------------------------------------------------------------ parámetros

/// Parámetros `{{nombre}}` de un texto, en orden y sin repetir.
pub fn params(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else { break };
        let name = after[..j].trim();
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
            && !out.iter().any(|n| n == name)
        {
            out.push(name.to_string());
        }
        rest = &after[j + 2..];
    }
    out
}

/// Rellena los `{{nombre}}` con sus valores (los que falten quedan igual).
/// Acepta cualquier espacio alrededor del nombre (`{{pod}}`, `{{ pod }}`,
/// `{{pod }}`, `{{ pod}}`…), igual que `params()` al reconocerlos: antes
/// `fill` solo cubría las dos formas simétricas y dejaba las otras dos
/// como placeholder literal en el resultado.
pub fn fill(text: &str, values: &[(String, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else {
            out.push_str(&rest[i..]);
            return out;
        };
        let name = after[..j].trim();
        match values.iter().find(|(k, _)| k == name) {
            Some((_, v)) => out.push_str(v),
            None => out.push_str(&rest[i..i + 2 + j + 2]), // sin valor: tal cual
        }
        rest = &after[j + 2..];
    }
    out.push_str(rest);
    out
}

/// Comillas simples de shell: `it's` → `'it'\''s'`.
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

// ------------------------------------------------------------ workflows

#[derive(Clone, Debug, PartialEq)]
pub struct Arg {
    pub name: String,
    pub description: String,
    pub default: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workflow {
    pub name: String,
    pub command: String,
    pub description: String,
    pub tags: Vec<String>,
    /// Uno por cada `{{parámetro}}` del comando.
    pub args: Vec<Arg>,
    pub place: Place,
}

impl Workflow {
    /// Un workflow nuevo para `command`, con sus parámetros detectados.
    pub fn new(name: &str, command: &str, place: Place) -> Workflow {
        let mut w = Workflow {
            name: name.trim().to_string(),
            command: command.trim().to_string(),
            description: String::new(),
            tags: Vec::new(),
            args: Vec::new(),
            place,
        };
        w.sync_args();
        w
    }

    /// Ajusta la lista de argumentos a los `{{…}}` del comando (conserva
    /// descripción y valor por defecto de los que siguen).
    pub fn sync_args(&mut self) {
        let names = params(&self.command);
        let old = std::mem::take(&mut self.args);
        self.args = names
            .into_iter()
            .map(|n| {
                old.iter().find(|a| a.name == n).cloned().unwrap_or(Arg {
                    name: n,
                    description: String::new(),
                    default: String::new(),
                })
            })
            .collect();
    }

    /// El comando con los valores puestos (entre comillas si hace falta).
    pub fn render(&self, values: &[(String, String)], quote: bool) -> String {
        let vals: Vec<(String, String)> = values
            .iter()
            .map(|(k, v)| (k.clone(), if quote { shell_quote(v) } else { v.clone() }))
            .collect();
        fill(&self.command, &vals)
    }

    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "command": self.command,
            "description": self.description,
            "tags": self.tags,
            "arguments": self.args.iter().map(|a| json!({
                "name": a.name, "description": a.description, "default_value": a.default
            })).collect::<Vec<_>>(),
        })
    }

    fn from_json(v: &Value, place: Place) -> Option<Workflow> {
        let mut w = Workflow {
            name: v["name"].as_str()?.to_string(),
            command: v["command"].as_str()?.to_string(),
            description: v["description"].as_str().unwrap_or_default().to_string(),
            tags: v["tags"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|t| t.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            args: v["arguments"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            Some(Arg {
                                name: x["name"].as_str()?.to_string(),
                                description: x["description"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_string(),
                                default: x["default_value"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            place,
        };
        w.sync_args();
        Some(w)
    }
}

// ------------------------------------------------------------ prompts

#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub name: String,
    pub text: String,
    pub place: Place,
}

// ------------------------------------------------------------ entornos

#[derive(Clone, Debug, PartialEq)]
pub struct EnvVar {
    pub key: String,
    /// Vacío si es secreto (el valor está en el Llavero).
    pub value: String,
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnvSet {
    pub name: String,
    pub vars: Vec<EnvVar>,
    pub place: Place,
}

fn secret_name(set: &str, key: &str) -> String {
    format!(
        "YAAT_ENV_{}_{}",
        slug(set).replace('-', "_").to_uppercase(),
        key
    )
}

fn secrets_file() -> Option<PathBuf> {
    crate::config::yaat_dir().map(|d| d.join("env-secrets"))
}

fn read_secrets_file() -> std::collections::HashMap<String, String> {
    secrets_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| {
            t.lines()
                .filter_map(|l| l.split_once('='))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn write_secrets_file(m: &std::collections::HashMap<String, String>) -> Result<(), String> {
    use std::io::Write;
    let p = secrets_file().ok_or("sin HOME")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&p).map_err(|e| e.to_string())?;
    for (k, v) in m {
        // los valores van en una línea: los saltos se escapan
        writeln!(f, "{k}={}", v.replace('\\', "\\\\").replace('\n', "\\n"))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Valor secreto de una variable de un entorno (Llavero o archivo 600).
pub fn secret(set: &str, key: &str) -> Option<String> {
    let n = secret_name(set, key);
    if crate::config::keychain::AVAILABLE {
        if let Some(v) = crate::config::keychain::get(&n) {
            return Some(v);
        }
    }
    read_secrets_file()
        .remove(&n)
        .map(|v| v.replace("\\n", "\n").replace("\\\\", "\\"))
}

pub fn set_secret(set: &str, key: &str, value: &str) -> Result<(), String> {
    let n = secret_name(set, key);
    if crate::config::keychain::AVAILABLE {
        let r = if value.is_empty() {
            crate::config::keychain::delete(&n)
        } else {
            crate::config::keychain::set(&n, value)
        };
        if r.is_ok() {
            return Ok(());
        }
    }
    let mut m = read_secrets_file();
    if value.is_empty() {
        m.remove(&n);
    } else {
        m.insert(n, value.to_string());
    }
    write_secrets_file(&m)
}

/// ¿Es un nombre de variable válido para el shell?
pub fn valid_key(k: &str) -> bool {
    let mut c = k.chars();
    matches!(c.next(), Some(f) if f.is_ascii_alphabetic() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

impl EnvSet {
    /// Líneas `export K='v'` (con los secretos de tu Llavero). Devuelve
    /// también las claves secretas que no tienen valor aquí.
    pub fn exports(&self) -> (String, Vec<String>) {
        let mut s = String::new();
        let mut missing = Vec::new();
        for v in &self.vars {
            if !valid_key(&v.key) {
                continue;
            }
            let value = if v.secret {
                match secret(&self.name, &v.key) {
                    Some(x) => x,
                    None => {
                        missing.push(v.key.clone());
                        continue;
                    }
                }
            } else {
                v.value.clone()
            };
            s.push_str(&format!("export {}={}\n", v.key, shell_quote(&value)));
        }
        (s, missing)
    }

    /// Los valores secretos de este entorno (para redactarlos).
    pub fn secret_values(&self) -> Vec<String> {
        self.vars
            .iter()
            .filter(|v| v.secret)
            .filter_map(|v| secret(&self.name, &v.key))
            .collect()
    }
}

// ------------------------------------------------------------ notebooks

#[derive(Clone, Debug, PartialEq)]
pub struct Notebook {
    pub name: String,
    pub text: String,
    pub place: Place,
}

/// Una celda de un notebook: texto Markdown o un bloque de código.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Text(String),
    Code { lang: String, code: String },
}

/// Parte un notebook en celdas (los bloques ``` son código).
pub fn cells(md: &str) -> Vec<Cell> {
    let mut out = Vec::new();
    let mut buf: Vec<&str> = Vec::new();
    let mut code: Option<String> = None;
    for l in md.lines() {
        let t = l.trim_start();
        match (&code, t.strip_prefix("```")) {
            (None, Some(lang)) => {
                let s = buf.join("\n");
                if !s.trim().is_empty() {
                    out.push(Cell::Text(s));
                }
                buf.clear();
                code = Some(lang.trim().to_string());
            }
            (Some(lang), Some(_)) => {
                out.push(Cell::Code {
                    lang: lang.clone(),
                    code: buf.join("\n"),
                });
                buf.clear();
                code = None;
            }
            _ => buf.push(l),
        }
    }
    let s = buf.join("\n");
    match code {
        Some(lang) => out.push(Cell::Code { lang, code: s }),
        None if !s.trim().is_empty() => out.push(Cell::Text(s)),
        None => {}
    }
    out
}

/// ¿Se puede ejecutar en la terminal?
pub fn runnable(lang: &str) -> bool {
    matches!(lang, "" | "sh" | "bash" | "zsh" | "shell" | "console")
}

/// Un notebook a partir de una lista de (comando, salida, exit).
pub fn notebook_from_session(
    title: &str,
    cwd: &str,
    blocks: &[(String, String, Option<i32>)],
) -> String {
    let mut md = format!("# {title}\n\nSesión guardada desde yaat en `{cwd}`.\n\n");
    for (cmd, out, exit) in blocks {
        if cmd.trim().is_empty() {
            continue;
        }
        md.push_str(&format!("```sh\n{}\n```\n", cmd.trim()));
        let out = out.trim_end();
        if !out.is_empty() {
            let shown: Vec<&str> = out.lines().take(12).collect();
            md.push_str("\n<details><summary>salida");
            if let Some(e) = exit {
                md.push_str(&format!(" (exit {e})"));
            }
            md.push_str("</summary>\n\n```text\n");
            md.push_str(&shown.join("\n"));
            if out.lines().count() > 12 {
                md.push_str("\n…");
            }
            md.push_str("\n```\n</details>\n");
        }
        md.push('\n');
    }
    md
}

// ------------------------------------------------------------ disco

fn read_json_dir(dir: &Path) -> Vec<Value> {
    let mut v: Vec<(String, Value)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let text = std::fs::read_to_string(e.path()).ok()?;
            Some((name, serde_json::from_str(&text).ok()?))
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v.into_iter().map(|(_, v)| v).collect()
}

fn write_file(dir: &Path, file: &str, text: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let p = dir.join(file);
    let tmp = dir.join(format!(".{file}.tmp"));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    Ok(p)
}

fn places() -> Vec<(Place, PathBuf)> {
    [Place::Personal, Place::Team]
        .into_iter()
        .filter_map(|p| dir_of(p).map(|d| (p, d)))
        .collect()
}

/// Todo lo guardado: personal y del equipo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    pub workflows: Vec<Workflow>,
    pub prompts: Vec<Prompt>,
    pub envs: Vec<EnvSet>,
    pub notebooks: Vec<Notebook>,
}

pub fn load() -> Library {
    let mut lib = Library::default();
    for (place, dir) in places() {
        for v in read_json_dir(&dir.join("workflows")) {
            if let Some(w) = Workflow::from_json(&v, place) {
                lib.workflows.push(w);
            }
        }
        for v in read_json_dir(&dir.join("prompts")) {
            if let (Some(n), Some(t)) = (v["name"].as_str(), v["text"].as_str()) {
                lib.prompts.push(Prompt {
                    name: n.into(),
                    text: t.into(),
                    place,
                });
            }
        }
        for v in read_json_dir(&dir.join("envs")) {
            let Some(name) = v["name"].as_str() else {
                continue;
            };
            let vars = v["vars"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            Some(EnvVar {
                                key: x["key"].as_str()?.to_string(),
                                value: x["value"].as_str().unwrap_or_default().to_string(),
                                secret: x["secret"].as_bool().unwrap_or(false),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            lib.envs.push(EnvSet {
                name: name.into(),
                vars,
                place,
            });
        }
        let nb = dir.join("notebooks");
        let mut files: Vec<PathBuf> = std::fs::read_dir(&nb)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .collect();
        files.sort();
        for p in files {
            if let Ok(text) = std::fs::read_to_string(&p) {
                let name = text
                    .lines()
                    .find_map(|l| l.strip_prefix("# "))
                    .map(|t| t.trim().to_string())
                    .unwrap_or_else(|| {
                        p.file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string()
                    });
                lib.notebooks.push(Notebook { name, text, place });
            }
        }
    }
    lib
}

fn need_dir(place: Place) -> Result<PathBuf, String> {
    dir_of(place).ok_or_else(|| match place {
        Place::Team => "no hay carpeta de equipo (Configuración, Biblioteca)".to_string(),
        Place::Personal => "sin HOME".to_string(),
    })
}

pub fn save_workflow(w: &Workflow) -> Result<PathBuf, String> {
    let d = need_dir(w.place)?.join("workflows");
    let text = serde_json::to_string_pretty(&w.to_json()).map_err(|e| e.to_string())? + "\n";
    write_file(&d, &format!("{}.json", slug(&w.name)), &text)
}

pub fn save_prompt(p: &Prompt) -> Result<PathBuf, String> {
    let d = need_dir(p.place)?.join("prompts");
    let text = serde_json::to_string_pretty(&json!({ "name": p.name, "text": p.text }))
        .map_err(|e| e.to_string())?
        + "\n";
    write_file(&d, &format!("{}.json", slug(&p.name)), &text)
}

/// Guarda el entorno. Los valores secretos se mueven a tu Llavero y el
/// archivo solo lleva el nombre de la variable.
pub fn save_env(e: &EnvSet) -> Result<PathBuf, String> {
    let d = need_dir(e.place)?.join("envs");
    let mut vars = Vec::new();
    for v in &e.vars {
        if v.secret && !v.value.is_empty() {
            set_secret(&e.name, &v.key, &v.value)?;
        }
        vars.push(json!({
            "key": v.key,
            "value": if v.secret { "" } else { v.value.as_str() },
            "secret": v.secret,
        }));
    }
    let text = serde_json::to_string_pretty(&json!({ "name": e.name, "vars": vars }))
        .map_err(|e| e.to_string())?
        + "\n";
    write_file(&d, &format!("{}.json", slug(&e.name)), &text)
}

pub fn save_notebook(n: &Notebook) -> Result<PathBuf, String> {
    let d = need_dir(n.place)?.join("notebooks");
    write_file(&d, &format!("{}.md", slug(&n.name)), &n.text)
}

/// Borra un elemento: `kind` = "workflows", "prompts", "envs" o "notebooks".
pub fn delete(kind: &str, name: &str, place: Place) -> Result<(), String> {
    let ext = if kind == "notebooks" { "md" } else { "json" };
    let p = need_dir(place)?
        .join(kind)
        .join(format!("{}.{ext}", slug(name)));
    std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Si la carpeta del equipo es un repo git: trae lo nuevo y sube lo tuyo.
pub fn sync_team() -> Result<String, String> {
    let d = team_dir().ok_or("no hay carpeta de equipo")?;
    if !d.join(".git").exists() {
        return Err(
            "la carpeta del equipo no es un repo git: se sincroniza sola si es Dropbox o iCloud"
                .into(),
        );
    }
    let git = |args: &[&str]| -> Result<String, String> {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(&d)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| e.to_string())?;
        if o.status.success() {
            Ok(String::from_utf8_lossy(&o.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
        }
    };
    git(&["add", "-A", "."])?;
    let pending = !git(&["status", "--porcelain"])?.trim().is_empty();
    if pending {
        git(&["commit", "-qm", "yaat: biblioteca del equipo"])?;
    }
    let has_remote = !git(&["remote"])?.trim().is_empty();
    if !has_remote {
        return Ok(if pending {
            "guardado en el repo local (no tiene remoto)".into()
        } else {
            "sin cambios (el repo no tiene remoto)".into()
        });
    }
    git(&["pull", "--rebase", "-q"])?;
    git(&["push", "-q"])?;
    Ok("sincronizado con el equipo".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parametros() {
        assert_eq!(
            params("kubectl logs {{pod}} -n {{ns}} --tail {{n}} {{pod}}"),
            ["pod", "ns", "n"]
        );
        assert!(params("echo {{ }} {{a b}} {{").is_empty());
        let w = Workflow::new("Logs", "kubectl logs {{pod}} -n {{ns}}", Place::Personal);
        assert_eq!(w.args.len(), 2);
        let vals = vec![
            ("pod".to_string(), "api 1".to_string()),
            ("ns".to_string(), "prod".to_string()),
        ];
        assert_eq!(w.render(&vals, true), "kubectl logs 'api 1' -n prod");
        assert_eq!(w.render(&vals, false), "kubectl logs api 1 -n prod");
        // fill: las 4 formas de espaciado que params() reconoce como "pod"
        let v = [("pod".to_string(), "api-1".to_string())];
        assert_eq!(fill("{{pod}}", &v), "api-1");
        assert_eq!(fill("{{ pod }}", &v), "api-1");
        assert_eq!(fill("{{pod }}", &v), "api-1");
        assert_eq!(fill("{{ pod}}", &v), "api-1");
        // sin valor para ese nombre: queda tal cual, no se rompe
        assert_eq!(fill("{{otro}}", &v), "{{otro}}");
        assert_eq!(fill("texto sin llaves", &v), "texto sin llaves");
        assert_eq!(fill("{{ sin cerrar", &v), "{{ sin cerrar");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(slug("Desplegar a Producción!"), "desplegar-a-produccion");
        // ida y vuelta por JSON
        let mut w2 = w.clone();
        w2.args[0].default = "web".into();
        w2.tags = vec!["k8s".into()];
        assert_eq!(
            Workflow::from_json(&w2.to_json(), Place::Personal),
            Some(w2)
        );
    }

    #[test]
    fn notebooks() {
        let md = "# Deploy\n\nPrimero:\n\n```sh\ncargo build\n```\n\nluego\n```python\nprint(1)\n```\n```bash\nls\n";
        let c = cells(md);
        assert_eq!(c.len(), 5);
        assert!(
            matches!(&c[1], Cell::Code { lang, code } if lang == "sh" && code == "cargo build")
        );
        assert!(matches!(&c[3], Cell::Code { lang, .. } if !runnable(lang)));
        assert!(
            matches!(&c[4], Cell::Code { code, .. } if code == "ls"),
            "bloque sin cerrar"
        );
        let s = notebook_from_session(
            "Hoy",
            "~/x",
            &[
                ("ls".into(), "a\nb".into(), Some(0)),
                ("  ".into(), String::new(), None),
            ],
        );
        assert!(s.contains("```sh\nls\n```") && s.contains("salida (exit 0)"));
        assert_eq!(
            cells(&s)
                .iter()
                .filter(|c| matches!(c, Cell::Code { lang, .. } if lang == "sh"))
                .count(),
            1
        );
    }

    #[test]
    fn entornos() {
        assert!(
            valid_key("DATABASE_URL") && valid_key("_x") && !valid_key("1A") && !valid_key("A-B")
        );
        let e = EnvSet {
            name: "prod".into(),
            vars: vec![
                EnvVar {
                    key: "REGION".into(),
                    value: "us east".into(),
                    secret: false,
                },
                EnvVar {
                    key: "MAL-NOMBRE".into(),
                    value: "x".into(),
                    secret: false,
                },
                EnvVar {
                    key: "TOKEN_QUE_NO_HAY".into(),
                    value: String::new(),
                    secret: true,
                },
            ],
            place: Place::Personal,
        };
        let (s, missing) = e.exports();
        assert_eq!(s, "export REGION='us east'\n");
        assert_eq!(missing, ["TOKEN_QUE_NO_HAY"]);
    }
}
