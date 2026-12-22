//! Cliente MCP (Model Context Protocol) para el agente.
//!
//! Servidores locales por stdio (`npx …`, `uvx …`) y remotos por HTTP
//! ("Streamable HTTP", con respuesta JSON o SSE). La lista vive en
//! `~/.config/yaat/mcp.json` con el formato habitual (`mcpServers`), así que
//! se puede copiar de Claude Desktop o Cursor. Los tokens NO van en ese
//! archivo: en macOS van al Llavero y en Linux a `mcp-tokens` (permisos 600).

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

const PROTOCOL: &str = "2025-06-18";
/// Respuesta máxima de una herramienta que llega al modelo.
const MAX_RESULT: usize = 12_000;

/// Cómo se habla con el servidor.
#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    pub transport: Transport,
    pub enabled: bool,
    /// Sus herramientas no piden aprobación (tú lo decides por servidor).
    pub trusted: bool,
}

/// Un servidor del catálogo, instalable con un clic.
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    /// Qué token pide y dónde se saca ("" = ninguno).
    pub token_hint: &'static str,
    pub token_url: &'static str,
    /// Hace falta este programa (npx, uvx…) para que arranque.
    pub needs: &'static str,
}

pub const CATALOG: &[Preset] = &[
    Preset {
        id: "github",
        label: "GitHub",
        about: "issues, pull requests, código y Actions (servidor remoto oficial)",
        token_hint: "un personal access token de GitHub",
        token_url: "https://github.com/settings/personal-access-tokens",
        needs: "",
    },
    Preset {
        id: "linear",
        label: "Linear",
        about: "issues, proyectos y ciclos (servidor remoto oficial)",
        token_hint: "una API key de Linear (Settings, Security & access)",
        token_url: "https://linear.app/settings/account/security",
        needs: "",
    },
    Preset {
        id: "filesystem",
        label: "Archivos",
        about: "leer y escribir archivos dentro de tu carpeta personal",
        token_hint: "",
        token_url: "",
        needs: "npx",
    },
    Preset {
        id: "git",
        label: "Git",
        about: "log, diff, blame y ramas del repo donde estés",
        token_hint: "",
        token_url: "",
        needs: "uvx",
    },
    Preset {
        id: "fetch",
        label: "Web (fetch)",
        about: "leer páginas web y pasarlas a texto",
        token_hint: "",
        token_url: "",
        needs: "uvx",
    },
    Preset {
        id: "memory",
        label: "Memoria",
        about: "un grafo de notas que el agente recuerda entre misiones",
        token_hint: "",
        token_url: "",
        needs: "npx",
    },
    Preset {
        id: "playwright",
        label: "Navegador (Playwright)",
        about: "abrir páginas, hacer clic y leerlas con un navegador real",
        token_hint: "",
        token_url: "",
        needs: "npx",
    },
];

/// El servidor que instala un preset (el token va aparte, ver `set_token`).
pub fn preset_server(id: &str) -> Option<Server> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let stdio = |command: &str, args: &[&str]| Transport::Stdio {
        command: command.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        env: Vec::new(),
    };
    let transport = match id {
        "github" => Transport::Http {
            url: "https://api.githubcopilot.com/mcp/".into(),
            headers: Vec::new(),
        },
        "linear" => Transport::Http {
            url: "https://mcp.linear.app/mcp".into(),
            headers: Vec::new(),
        },
        "filesystem" => stdio(
            "npx",
            &["-y", "@modelcontextprotocol/server-filesystem", &home],
        ),
        "git" => stdio("uvx", &["mcp-server-git"]),
        "fetch" => stdio("uvx", &["mcp-server-fetch"]),
        "memory" => stdio("npx", &["-y", "@modelcontextprotocol/server-memory"]),
        "playwright" => stdio("npx", &["-y", "@playwright/mcp@latest"]),
        _ => return None,
    };
    Some(Server {
        name: id.to_string(),
        transport,
        enabled: true,
        trusted: false,
    })
}

// ------------------------------------------------------------ config

fn config_path() -> Option<PathBuf> {
    crate::config::yaat_dir().map(|d| d.join("mcp.json"))
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn str_map(v: &Value) -> Vec<(String, String)> {
    v.as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// Lee `{"mcpServers": {...}}` (también acepta `"servers"`, como VS Code).
pub fn parse_config(text: &str) -> Vec<Server> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(map) = v
        .get("mcpServers")
        .or_else(|| v.get("servers"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut out: Vec<Server> = map
        .iter()
        .filter_map(|(name, s)| {
            let transport = if let Some(url) = s.get("url").and_then(Value::as_str) {
                Transport::Http {
                    url: url.to_string(),
                    headers: str_map(&s["headers"]),
                }
            } else {
                Transport::Stdio {
                    command: s.get("command")?.as_str()?.to_string(),
                    args: str_list(&s["args"]),
                    env: str_map(&s["env"]),
                }
            };
            Some(Server {
                name: name.clone(),
                transport,
                enabled: !s["disabled"].as_bool().unwrap_or(false),
                trusted: s["trusted"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn to_config(servers: &[Server]) -> String {
    let mut m = Map::new();
    for s in servers {
        let mut o = Map::new();
        match &s.transport {
            Transport::Stdio { command, args, env } => {
                o.insert("command".into(), json!(command));
                o.insert("args".into(), json!(args));
                if !env.is_empty() {
                    let e: Map<String, Value> =
                        env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                    o.insert("env".into(), Value::Object(e));
                }
            }
            Transport::Http { url, headers } => {
                o.insert("url".into(), json!(url));
                if !headers.is_empty() {
                    let h: Map<String, Value> =
                        headers.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                    o.insert("headers".into(), Value::Object(h));
                }
            }
        }
        if !s.enabled {
            o.insert("disabled".into(), json!(true));
        }
        if s.trusted {
            o.insert("trusted".into(), json!(true));
        }
        m.insert(s.name.clone(), Value::Object(o));
    }
    serde_json::to_string_pretty(&json!({ "mcpServers": m })).unwrap_or_default() + "\n"
}

pub fn load() -> Vec<Server> {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| parse_config(&t))
        .unwrap_or_default()
}

pub fn save(servers: &[Server]) -> Result<(), String> {
    let p = config_path().ok_or("sin HOME")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&p, to_config(servers)).map_err(|e| e.to_string())
}

// ------------------------------------------------------------ tokens

fn token_name(server: &str) -> String {
    let up: String = server
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("YAAT_MCP_{up}_TOKEN")
}

fn tokens_file() -> Option<PathBuf> {
    crate::config::yaat_dir().map(|d| d.join("mcp-tokens"))
}

fn read_tokens_file() -> HashMap<String, String> {
    tokens_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| {
            t.lines()
                .filter_map(|l| l.split_once('='))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn write_tokens_file(m: &HashMap<String, String>) -> Result<(), String> {
    let p = tokens_file().ok_or("sin HOME")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let mut text = String::new();
    for (k, v) in m {
        text.push_str(&format!("{k}={v}\n"));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&p).map_err(|e| e.to_string())?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

/// Token del servidor (Llavero en macOS, archivo 600 en Linux).
pub fn token(server: &str) -> Option<String> {
    let name = token_name(server);
    if crate::config::keychain::AVAILABLE {
        if let Some(t) = crate::config::keychain::get(&name) {
            return Some(t);
        }
    }
    read_tokens_file().remove(&name).filter(|t| !t.is_empty())
}

/// Guarda (o borra, con "") el token del servidor.
pub fn set_token(server: &str, value: &str) -> Result<(), String> {
    let name = token_name(server);
    let value = value.trim();
    if crate::config::keychain::AVAILABLE {
        let r = if value.is_empty() {
            crate::config::keychain::delete(&name)
        } else {
            crate::config::keychain::set(&name, value)
        };
        if r.is_ok() {
            return Ok(());
        }
    }
    let mut m = read_tokens_file();
    if value.is_empty() {
        m.remove(&name);
    } else {
        m.insert(name, value.to_string());
    }
    write_tokens_file(&m)
}

/// Todos los tokens MCP (para redactarlos de las salidas).
pub fn all_tokens(servers: &[Server]) -> Vec<String> {
    servers.iter().filter_map(|s| token(&s.name)).collect()
}

// ------------------------------------------------------------ cliente

/// Una herramienta de un servidor.
#[derive(Clone, Debug)]
pub struct Tool {
    pub server: String,
    pub name: String,
    pub description: String,
    pub schema: Value,
    /// El servidor la marca como de solo lectura (readOnlyHint).
    pub read_only: bool,
}

impl Tool {
    /// Nombre para el modelo: `mcp_<servidor>_<herramienta>` (≤ 64, [a-zA-Z0-9_-]).
    pub fn exposed(&self) -> String {
        exposed_name(&self.server, &self.name)
    }
}

pub fn exposed_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut n = format!("mcp_{}_{}", clean(server), clean(tool));
    n.truncate(64);
    n
}

enum Conn {
    Stdio {
        child: Child,
        stdin: ChildStdin,
        lines: Receiver<String>,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
        session: Option<String>,
    },
}

pub struct Client {
    pub server: String,
    conn: Conn,
    next_id: u64,
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Conn::Stdio { child, .. } = &mut self.conn {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Saca el JSON-RPC de una respuesta SSE (`data: {...}`) con ese id.
pub fn parse_sse(body: &str, id: u64) -> Option<Value> {
    let mut data = String::new();
    let mut found = None;
    let mut flush = |data: &mut String| {
        if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
            if v["id"].as_u64() == Some(id) && found.is_none() {
                found = Some(v);
            }
        }
        data.clear();
    };
    for line in body.lines() {
        if let Some(d) = line.strip_prefix("data:") {
            data.push_str(d.trim_start());
            data.push('\n');
        } else if line.trim().is_empty() {
            flush(&mut data);
        }
    }
    flush(&mut data);
    found
}

impl Client {
    /// Conecta e inicializa. `timeout` cubre el arranque (npx puede tardar
    /// en descargar el servidor la primera vez).
    pub fn connect(s: &Server, timeout: Duration) -> Result<Client, String> {
        let conn = match &s.transport {
            Transport::Stdio { command, args, env } => {
                // por un shell de login: una app abierta desde el Finder no
                // tiene el PATH de tu terminal (npx, uvx, brew…)
                let mut cmd = Command::new(crate::pty::zsh_path());
                cmd.arg("-l")
                    .arg("-c")
                    .arg("exec \"$0\" \"$@\"")
                    .arg(command)
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                for (k, v) in env {
                    cmd.env(k, v);
                }
                // las keys de yaat nunca llegan a un servidor MCP
                for k in crate::config::KEY_NAMES {
                    cmd.env_remove(k);
                }
                if let Some(t) = token(&s.name) {
                    cmd.env("MCP_TOKEN", t);
                }
                let mut child = cmd.spawn().map_err(|e| e.to_string())?;
                let stdin = child.stdin.take().ok_or("sin stdin")?;
                let stdout = child.stdout.take().ok_or("sin stdout")?;
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                });
                Conn::Stdio {
                    child,
                    stdin,
                    lines: rx,
                }
            }
            Transport::Http { url, headers } => {
                let mut h = headers.clone();
                if let Some(t) = token(&s.name) {
                    h.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
                    h.push(("Authorization".into(), format!("Bearer {t}")));
                }
                Conn::Http {
                    url: url.clone(),
                    headers: h,
                    session: None,
                }
            }
        };
        let mut c = Client {
            server: s.name.clone(),
            conn,
            next_id: 1,
        };
        c.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL,
                "capabilities": {},
                "clientInfo": { "name": "yaat", "version": env!("CARGO_PKG_VERSION") }
            }),
            timeout,
        )?;
        c.notify("notifications/initialized")?;
        Ok(c)
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        let msg = json!({ "jsonrpc": "2.0", "method": method });
        match &mut self.conn {
            Conn::Stdio { stdin, .. } => writeln!(stdin, "{msg}").map_err(|e| e.to_string()),
            Conn::Http {
                url,
                headers,
                session,
            } => {
                let mut r = ureq::post(url)
                    .timeout(Duration::from_secs(20))
                    .set("Content-Type", "application/json")
                    .set("Accept", "application/json, text/event-stream");
                for (k, v) in headers.iter() {
                    r = r.set(k, v);
                }
                if let Some(sid) = session {
                    r = r.set("Mcp-Session-Id", sid);
                }
                // 202 sin cuerpo es lo normal
                let _ = r.send_string(&msg.to_string());
                Ok(())
            }
        }
    }

    /// Una petición JSON-RPC; devuelve `result` o el error del servidor.
    pub fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let resp = match &mut self.conn {
            Conn::Stdio {
                stdin,
                lines,
                child,
            } => {
                writeln!(stdin, "{msg}").map_err(|e| format!("el servidor se cerró: {e}"))?;
                stdin.flush().map_err(|e| e.to_string())?;
                let deadline = std::time::Instant::now() + timeout;
                loop {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    match lines.recv_timeout(left) {
                        Ok(line) => {
                            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                                continue; // registros que algunos servidores imprimen
                            };
                            if v["id"].as_u64() == Some(id) {
                                break v;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            return Err(format!("sin respuesta en {} s", timeout.as_secs()))
                        }
                        Err(RecvTimeoutError::Disconnected) => {
                            let code = child.try_wait().ok().flatten().and_then(|s| s.code());
                            return Err(match code {
                                Some(127) => "no se encontró el programa del servidor (¿está instalado? npx viene con Node, uvx con uv)".into(),
                                Some(c) => format!("el servidor terminó (exit {c})"),
                                None => "el servidor cerró la conexión".into(),
                            });
                        }
                    }
                }
            }
            Conn::Http {
                url,
                headers,
                session,
            } => {
                let mut r = ureq::post(url)
                    .timeout(timeout)
                    .set("Content-Type", "application/json")
                    .set("Accept", "application/json, text/event-stream")
                    .set("MCP-Protocol-Version", PROTOCOL);
                for (k, v) in headers.iter() {
                    r = r.set(k, v);
                }
                if let Some(sid) = session.as_ref() {
                    r = r.set("Mcp-Session-Id", sid);
                }
                let res = match r.send_string(&msg.to_string()) {
                    Ok(res) => res,
                    Err(ureq::Error::Status(401 | 403, _)) => {
                        return Err("sin autorización: revisa el token de este servidor".into())
                    }
                    Err(ureq::Error::Status(code, res)) => {
                        let body = res.into_string().unwrap_or_default();
                        return Err(format!(
                            "HTTP {code}: {}",
                            body.chars().take(200).collect::<String>()
                        ));
                    }
                    Err(e) => return Err(e.to_string()),
                };
                if let Some(sid) = res.header("mcp-session-id") {
                    *session = Some(sid.to_string());
                }
                let is_sse = res
                    .header("content-type")
                    .is_some_and(|c| c.contains("text/event-stream"));
                let body = res.into_string().map_err(|e| e.to_string())?;
                if is_sse {
                    parse_sse(&body, id).ok_or("respuesta SSE sin resultado")?
                } else {
                    serde_json::from_str(&body).map_err(|e| format!("respuesta no es JSON: {e}"))?
                }
            }
        };
        if let Some(err) = resp.get("error") {
            return Err(err["message"]
                .as_str()
                .unwrap_or("error del servidor")
                .to_string());
        }
        Ok(resp["result"].clone())
    }

    /// Todas las herramientas (con paginación).
    pub fn list_tools(&mut self) -> Result<Vec<Tool>, String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let r = self.request("tools/list", params, Duration::from_secs(30))?;
            for t in r["tools"].as_array().into_iter().flatten() {
                let Some(name) = t["name"].as_str() else {
                    continue;
                };
                out.push(Tool {
                    server: self.server.clone(),
                    name: name.to_string(),
                    description: t["description"].as_str().unwrap_or_default().to_string(),
                    schema: if t["inputSchema"].is_object() {
                        t["inputSchema"].clone()
                    } else {
                        json!({ "type": "object", "properties": {} })
                    },
                    read_only: t["annotations"]["readOnlyHint"].as_bool().unwrap_or(false),
                });
            }
            cursor = r["nextCursor"].as_str().map(String::from);
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// Llama una herramienta y devuelve su resultado como texto.
    pub fn call(&mut self, tool: &str, args: Value, timeout: Duration) -> Result<String, String> {
        let r = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": args }),
            timeout,
        )?;
        Ok(result_text(&r))
    }
}

/// El contenido de un resultado de tools/call, como texto para el modelo.
pub fn result_text(r: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    for c in r["content"].as_array().into_iter().flatten() {
        match c["type"].as_str() {
            Some("text") => parts.push(c["text"].as_str().unwrap_or_default().to_string()),
            Some("image") => parts.push("[imagen]".into()),
            Some("resource") => parts.push(
                c["resource"]["text"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| {
                        format!("[recurso {}]", c["resource"]["uri"].as_str().unwrap_or(""))
                    }),
            ),
            Some(other) => parts.push(format!("[{other}]")),
            None => {}
        }
    }
    if parts.is_empty() && r["structuredContent"].is_object() {
        parts.push(r["structuredContent"].to_string());
    }
    let mut s = parts.join("\n");
    if r["isError"].as_bool() == Some(true) {
        s = format!("ERROR de la herramienta: {s}");
    }
    if s.len() > MAX_RESULT {
        crate::text::truncate_chars(&mut s, MAX_RESULT);
        s.push_str("\n…(recortado)");
    }
    s
}

/// Prueba un servidor: conecta y cuenta sus herramientas.
pub fn probe(s: &Server) -> Result<usize, String> {
    let mut c = Client::connect(s, Duration::from_secs(60))?;
    Ok(c.list_tools()?.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_compatible_y_presets() {
        let text = r#"{"mcpServers": {
            "fs": {"command": "npx", "args": ["-y", "x"], "env": {"A": "1"}},
            "gh": {"url": "https://h/mcp", "headers": {"X-MCP-Toolsets": "repos"}, "trusted": true},
            "off": {"command": "uvx", "disabled": true},
            "roto": {"args": []}
        }}"#;
        let s = parse_config(text);
        assert_eq!(
            s.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["fs", "gh", "off"]
        );
        assert!(s[1].trusted && !s[2].enabled);
        assert_eq!(parse_config(&to_config(&s)), s, "ida y vuelta");
        assert!(parse_config("no es json").is_empty());
        for p in CATALOG {
            assert!(preset_server(p.id).is_some(), "{}", p.id);
        }
        assert!(matches!(
            preset_server("github").unwrap().transport,
            Transport::Http { .. }
        ));
    }

    #[test]
    fn nombres_y_resultados() {
        assert_eq!(
            exposed_name("git hub", "create.issue"),
            "mcp_git_hub_create_issue"
        );
        assert!(exposed_name("s", &"x".repeat(100)).len() <= 64);
        let r = json!({"content": [{"type": "text", "text": "hola"}, {"type": "image"}], "isError": true});
        assert_eq!(result_text(&r), "ERROR de la herramienta: hola\n[imagen]");
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"ok\":1}}\n\n";
        assert_eq!(parse_sse(sse, 3).unwrap()["result"]["ok"], 1);
        assert!(parse_sse(sse, 4).is_none());
    }

    /// Un servidor MCP mínimo por stdio, escrito en sh (sin dependencias).
    #[test]
    fn servidor_stdio_de_verdad() {
        if !std::path::Path::new("/bin/sh").exists()
            || std::process::Command::new("python3")
                .arg("-V")
                .output()
                .is_err()
        {
            return;
        }
        let script = r#"
import sys, json
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    if m["method"] == "initialize": r = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "t"}}
    elif m["method"] == "tools/list": r = {"tools": [{"name": "eco", "description": "repite", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": True}}]}
    elif m["method"] == "tools/call": r = {"content": [{"type": "text", "text": "eco: " + m["params"]["arguments"]["t"]}]}
    else: r = {}
    print("log que no es json", flush=True)
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;
        let s = Server {
            name: "prueba".into(),
            transport: Transport::Stdio {
                command: "python3".into(),
                args: vec!["-c".into(), script.into()],
                env: Vec::new(),
            },
            enabled: true,
            trusted: false,
        };
        let mut c = Client::connect(&s, Duration::from_secs(10)).unwrap();
        let tools = c.list_tools().unwrap();
        assert_eq!(tools.len(), 1);
        assert!(tools[0].read_only);
        assert_eq!(tools[0].exposed(), "mcp_prueba_eco");
        let out = c
            .call("eco", json!({"t": "hola"}), Duration::from_secs(5))
            .unwrap();
        assert_eq!(out, "eco: hola");
        assert_eq!(probe(&s).unwrap(), 1);
    }
}
