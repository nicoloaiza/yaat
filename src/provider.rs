//! Proveedores de modelo para el harness: Ollama (local) y Claude (API
//! de Anthropic). Mismo paradigma de tool-calling, formato adaptado por
//! proveedor.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub enum Provider {
    Ollama,
    Claude,
    OpenAI,
    OpenRouter,
}

/// Una llamada a herramienta pedida por el modelo.
#[derive(Clone, Debug)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// Una respuesta del modelo: texto + (posibles) llamadas a herramientas.
#[derive(Clone, Debug)]
pub struct ChatTurn {
    pub text: String,
    pub calls: Vec<ToolCall>,
}

/// Historial de la conversación del agente (formato neutral).
#[derive(Clone, Debug)]
pub enum AgentMsg {
    User(String),
    Assistant {
        text: String,
        calls: Vec<ToolCall>,
    },
    ToolResult {
        id: String,
        name: String,
        content: String,
    },
}

/// ¿Qué proveedor/modelo usamos?
/// - `YAAT_PROVIDER=claude` + `ANTHROPIC_API_KEY` -> Claude
/// - por defecto -> Ollama local (privacidad primero)
pub fn detect() -> (Provider, String) {
    let provider = match std::env::var("YAAT_PROVIDER").as_deref() {
        Ok("claude") | Ok("anthropic") => Provider::Claude,
        Ok("openai") => Provider::OpenAI,
        Ok("openrouter") => Provider::OpenRouter,
        _ => Provider::Ollama,
    };
    let model = std::env::var("YAAT_MODEL").unwrap_or_else(|_| match provider {
        Provider::Claude => "claude-sonnet-5-5".into(),
        Provider::Ollama => crate::ai::pick_model().unwrap_or_else(|_| "qwen3.6".into()),
        // sin default inventado: se configura en la ventana (⌘,)
        Provider::OpenAI | Provider::OpenRouter => String::new(),
    });
    (provider, model)
}

/// Esquema de herramientas del harness (formato function/OpenAI-compatible;
/// para Claude se convierte a input_schema).
pub fn tools_schema() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Ejecuta un comando zsh en el directorio actual del usuario. Devuelve la salida y el exit code. Los comandos de solo lectura se ejecutan solos; los que modifican o borran algo requieren aprobación del usuario. Evita comandos interactivos (top, vim, less, tail -f).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "El comando a ejecutar" }
                    },
                    "required": ["command"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Lee un archivo de texto del disco (hasta ~500 líneas).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Ruta del archivo" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "Lista el contenido de un directorio (hasta 300 entradas).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Ruta del directorio" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "finish",
                "description": "ÚNICA forma de cerrar la misión. Llámala cuando la misión esté completa y verificada, o cuando no puedas seguir. `evidence` debe describir QUÉ comprobaste y con QUÉ resultado (el exit code del comando que lo confirmó, o el archivo creado con su contenido). Un finish sin evidencia concreta será rechazado y tendrás que seguir trabajando.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "status": {
                            "type": "string",
                            "enum": ["done", "failed"],
                            "description": "done = misión cumplida y verificada; failed = no se puede completar"
                        },
                        "evidence": {
                            "type": "string",
                            "description": "Qué verificaste y con qué resultado"
                        }
                    },
                    "required": ["status", "evidence"]
                }
            }
        }
    ])
}

/// Un turno de chat con el proveedor activo (con log de errores en
/// ~/.config/yaat/log para poder diagnosticar sin adivinar).
pub fn chat(system: &str, messages: &[AgentMsg], tools: &Value) -> Result<ChatTurn, String> {
    let (provider, model) = detect();
    let result = match provider {
        Provider::Ollama => chat_ollama(&model, system, messages, tools),
        Provider::Claude => chat_claude(&model, system, messages, tools),
        Provider::OpenAI => chat_openai_compat(
            &model,
            "https://api.openai.com/v1/chat/completions",
            "OPENAI_API_KEY",
            system,
            messages,
            tools,
        ),
        Provider::OpenRouter => chat_openai_compat(
            &model,
            "https://openrouter.ai/api/v1/chat/completions",
            "OPENROUTER_API_KEY",
            system,
            messages,
            tools,
        ),
    };
    if let Err(e) = &result {
        let label = match provider {
            Provider::Ollama => "ollama",
            Provider::Claude => "claude",
            Provider::OpenAI => "openai",
            Provider::OpenRouter => "openrouter",
        };
        log_error(label, &model, e);
    }
    result
}

/// Diagnóstico: append de cada fallo en ~/.config/yaat/log
fn log_error(provider: &str, model: &str, err: &str) {
    let Ok(home) = std::env::var("HOME") else { return };
    let path = std::path::Path::new(&home).join(".config/yaat/log");
    let line = format!("ERROR {provider}/{model}: {err}\n");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// One-shot NL → comando (⌘K o frase + Enter): usa el PROVEEDOR ACTIVO
/// (Claude u Ollama según config). El comando se pide como TOOL CALL
/// (propose_command), así llega como JSON ya parseado por la API —
/// sin fences, sin prosa colada, sin heurísticas en el camino principal.
/// Devuelve (comando, explicación).
pub fn nl_to_command(prompt: &str, cwd: &str) -> Result<(String, String), String> {
    let os = crate::platform::OS_LABEL;
    let system = format!(
        "Conviertes instrucciones en lenguaje natural (español o inglés) en comandos \
         zsh de {os}. NUNCA respondas con texto: tu única forma de responder es \
         LLAMAR a la herramienta propose_command con el comando que resuelve la \
         tarea. El command debe ser una sola línea, el más corto y directo posible \
         (un pipeline simple casi siempre basta; nada de scripts multilínea). \
         Directorio actual: {cwd}. Si la tarea es imposible, propone: \
         echo \"no pude generar el comando\"."
    );
    let tools = json!([{
        "type": "function",
        "function": {
            "name": "propose_command",
            "description": "Propone el comando zsh que resuelve la tarea del usuario",
            "parameters": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "El comando zsh de una sola línea" },
                    "explanation": { "type": "string", "description": "Qué hace, en una frase corta" }
                },
                "required": ["command"]
            }
        }
    }]);
    let messages = vec![AgentMsg::User(prompt.to_string())];
    let turn = chat(&system, &messages, &tools)?;

    // camino principal: el comando viene como argumento de la tool
    for call in &turn.calls {
        if call.name == "propose_command" {
            let cmd = call.input["command"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            let exp = call.input["explanation"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            if !cmd.is_empty() {
                return Ok((cmd, exp));
            }
        }
    }

    // fallback de emergencia: el modelo respondió texto puro
    let cmd = crate::ai::clean(&turn.text);
    if cmd.is_empty() {
        Err("el modelo no propuso ningún comando".into())
    } else {
        Ok((cmd, String::new()))
    }
}

// ---------------------------------------------------------------- Ollama

fn chat_ollama(model: &str, system: &str, messages: &[AgentMsg], tools: &Value) -> Result<ChatTurn, String> {
    let mut msgs = vec![json!({ "role": "system", "content": system })];
    for m in messages {
        msgs.push(to_ollama_msg(m));
    }
    let has_tools = tools.as_array().is_some_and(|a| !a.is_empty());
    let mut body = json!({
        "model": model,
        "stream": false,
        "messages": msgs,
    });
    if has_tools {
        body["tools"] = tools.clone();
    }
    let base = crate::config::ollama_base();
    let resp = ureq::post(format!("{base}/api/chat").as_str())
        .timeout(Duration::from_secs(180))
        .send_json(body)
        .map_err(|e| format!("fallo llamando a Ollama: {e}"))?;
    let v: Value = resp
        .into_json()
        .map_err(|e| format!("respuesta inválida de Ollama: {e}"))?;

    // consumo: tokens locales (gratis, no suman coste)
    track_usage(
        v["prompt_eval_count"].as_u64().unwrap_or(0),
        v["eval_count"].as_u64().unwrap_or(0),
        true,
    );

    let m = &v["message"];
    let text = m["content"].as_str().unwrap_or_default().to_string();
    let mut calls = Vec::new();
    if let Some(arr) = m["tool_calls"].as_array() {
        for (i, tc) in arr.iter().enumerate() {
            let Some(name) = tc["function"]["name"].as_str() else { continue };
            let args = &tc["function"]["arguments"];
            let input = if args.is_object() {
                args.clone()
            } else if let Some(s) = args.as_str() {
                serde_json::from_str(s).unwrap_or_else(|_| json!({}))
            } else {
                json!({})
            };
            calls.push(ToolCall {
                id: format!("{name}-{i}"),
                name: name.to_string(),
                input,
            });
        }
    }
    Ok(ChatTurn { text, calls })
}

fn to_ollama_msg(m: &AgentMsg) -> Value {
    match m {
        AgentMsg::User(s) => json!({ "role": "user", "content": s }),
        AgentMsg::Assistant { text, calls } => json!({
            "role": "assistant",
            "content": text,
            "tool_calls": calls.iter().map(|c| json!({
                "function": { "name": c.name, "arguments": c.input }
            })).collect::<Vec<_>>()
        }),
        AgentMsg::ToolResult { name, content, .. } => json!({
            "role": "tool",
            "tool_name": name,
            "content": content
        }),
    }
}

// -------------------------------------------------- OpenAI-compatible
// Cubre OpenAI, OpenRouter (y por ende Groq/Together/DeepSeek vía
// OpenRouter). Formato functions con tool_call_id.

fn chat_openai_compat(
    model: &str,
    endpoint: &str,
    key_var: &str,
    system: &str,
    messages: &[AgentMsg],
    tools: &Value,
) -> Result<ChatTurn, String> {
    if model.trim().is_empty() {
        return Err("falta el modelo de este proveedor: ábrelo con ⌘, \
                    (configuración) y escribe el modelo (p. ej. gpt-… o \
                    openrouter/…)"
            .into());
    }
    let key = std::env::var(key_var)
        .map_err(|_| format!("falta {key_var}: ábrelo con ⌘, (configuración) y pega tu API key"))?;

    let mut msgs = vec![json!({ "role": "system", "content": system })];
    for m in messages {
        msgs.push(to_openai_msg(m));
    }
    let has_tools = tools.as_array().is_some_and(|a| !a.is_empty());
    let mut body = json!({
        "model": model,
        "stream": false,
        "messages": msgs,
    });
    if has_tools {
        body["tools"] = tools.clone();
    }

    let resp = ureq::post(endpoint)
        .set("Authorization", format!("Bearer {key}").as_str())
        .timeout(Duration::from_secs(180))
        .send_json(body)
        .map_err(|e| format!("fallo llamando al proveedor: {e}"))?;
    let v: Value = resp
        .into_json()
        .map_err(|e| format!("respuesta inválida del proveedor: {e}"))?;

    track_usage(
        v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
        v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        false,
    );

    let m = &v["choices"][0]["message"];
    let text = m["content"].as_str().unwrap_or_default().to_string();
    let mut calls = Vec::new();
    if let Some(arr) = m["tool_calls"].as_array() {
        for tc in arr {
            let Some(name) = tc["function"]["name"].as_str() else { continue };
            let id = tc["id"].as_str().unwrap_or_default().to_string();
            let args = &tc["function"]["arguments"];
            // OpenAI manda los argumentos como STRING json
            let input = if args.is_object() {
                args.clone()
            } else if let Some(s) = args.as_str() {
                serde_json::from_str(s).unwrap_or_else(|_| json!({}))
            } else {
                json!({})
            };
            calls.push(ToolCall {
                id,
                name: name.to_string(),
                input,
            });
        }
    }
    Ok(ChatTurn { text, calls })
}

fn to_openai_msg(m: &AgentMsg) -> Value {
    match m {
        AgentMsg::User(s) => json!({ "role": "user", "content": s }),
        AgentMsg::Assistant { text, calls } => {
            let tcs: Vec<Value> = calls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {
                            "name": c.name,
                            "arguments": c.input.to_string(),
                        }
                    })
                })
                .collect();
            json!({
                "role": "assistant",
                "content": text,
                "tool_calls": tcs,
            })
        }
        AgentMsg::ToolResult { id, content, .. } => json!({
            "role": "tool",
            "tool_call_id": id,
            "content": content,
        }),
    }
}

// ---------------------------------------------------------------- Claude

fn chat_claude(model: &str, system: &str, messages: &[AgentMsg], tools: &Value) -> Result<ChatTurn, String> {
    let key = std::env::var("ANTHROPIC_API_KEY")
        .map_err(|_| "falta ANTHROPIC_API_KEY (export ANTHROPIC_API_KEY=… o usa YAAT_PROVIDER=ollama)".to_string())?;

    // Claude exige alternancia user/assistant: fusionamos tool_results
    // consecutivos en un solo mensaje user.
    let mut msgs: Vec<Value> = Vec::new();
    for m in messages {
        let v = to_claude_msg(m);
        let both_user = v["role"] == "user"
            && msgs
                .last()
                .and_then(|l| l["role"].as_str())
                .map(|r| r == "user")
                .unwrap_or(false);
        if both_user {
            if let Some(last) = msgs.last_mut() {
                if let (Some(items), Some(bucket)) =
                    (v["content"].as_array().cloned(), last["content"].as_array_mut())
                {
                    for item in items {
                        bucket.push(item);
                    }
                }
            }
        } else {
            msgs.push(v);
        }
    }

    let claude_tools: Vec<Value> = tools
        .as_array()
        .map(|a| {
            a.iter()
                .map(|t| {
                    json!({
                        "name": t["function"]["name"],
                        "description": t["function"]["description"],
                        "input_schema": t["function"]["parameters"],
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let mut body = json!({
        "model": model,
        "max_tokens": 4096,
        "system": system,
        "messages": msgs,
    });
    if !claude_tools.is_empty() {
        body["tools"] = Value::Array(claude_tools);
    }

    let resp = ureq::post("https://api.anthropic.com/v1/messages")
        .set("x-api-key", key.as_str())
        .set("anthropic-version", "2023-06-01")
        .timeout(Duration::from_secs(180))
        .send_json(body)
        .map_err(|e| format!("fallo llamando a Claude: {e}"))?;
    let v: Value = resp
        .into_json()
        .map_err(|e| format!("respuesta inválida de Claude: {e}"))?;

    // consumo: tokens de la API + coste estimado
    track_usage(
        v["usage"]["input_tokens"].as_u64().unwrap_or(0),
        v["usage"]["output_tokens"].as_u64().unwrap_or(0),
        false,
    );

    let mut text = String::new();
    let mut calls = Vec::new();
    let content = v["content"].as_array().cloned().unwrap_or_default();
    for b in &content {
        match b["type"].as_str().unwrap_or_default() {
            "text" => text.push_str(b["text"].as_str().unwrap_or_default()),
            "tool_use" => calls.push(ToolCall {
                id: b["id"].as_str().unwrap_or_default().to_string(),
                name: b["name"].as_str().unwrap_or_default().to_string(),
                input: b["input"].clone(),
            }),
            _ => {}
        }
    }
    Ok(ChatTurn { text, calls })
}

fn to_claude_msg(m: &AgentMsg) -> Value {
    match m {
        AgentMsg::User(s) => json!({
            "role": "user",
            "content": [ { "type": "text", "text": s } ]
        }),
        AgentMsg::Assistant { text, calls } => {
            let mut blocks = Vec::new();
            if !text.is_empty() {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            for c in calls {
                blocks.push(json!({
                    "type": "tool_use",
                    "id": c.id,
                    "name": c.name,
                    "input": c.input,
                }));
            }
            json!({ "role": "assistant", "content": blocks })
        }
        AgentMsg::ToolResult { id, content, .. } => json!({
            "role": "user",
            "content": [ {
                "type": "tool_result",
                "tool_use_id": id,
                "content": content,
            } ]
        }),
    }
}

// ---------------------------------------------------------------- consumo

/// Consumo acumulado de la sesión (vía chat): tokens, requests y coste.
/// Atómicos: el one-shot y el harness corren en hilos distintos.
pub static TOKENS_IN: AtomicU64 = AtomicU64::new(0);
pub static TOKENS_OUT: AtomicU64 = AtomicU64::new(0);
pub static COST_MICROS: AtomicU64 = AtomicU64::new(0);
pub static REQUESTS: AtomicU64 = AtomicU64::new(0);

/// Precio por millón de tokens (input, output) en USD.
/// Defaults ≈ Claude Sonnet; ajustables con YAAT_PRICE_IN / YAAT_PRICE_OUT.
fn prices() -> (f64, f64) {
    let pin = std::env::var("YAAT_PRICE_IN")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3.0);
    let pout = std::env::var("YAAT_PRICE_OUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(15.0);
    (pin, pout)
}

/// Registra el uso de una respuesta. `local` (Ollama) suma tokens pero $0.
fn track_usage(input: u64, output: u64, local: bool) {
    REQUESTS.fetch_add(1, Ordering::Relaxed);
    TOKENS_IN.fetch_add(input, Ordering::Relaxed);
    TOKENS_OUT.fetch_add(output, Ordering::Relaxed);
    if !local {
        let (pin, pout) = prices();
        let cost = (input as f64 * pin + output as f64 * pout) / 1_000_000.0;
        COST_MICROS.fetch_add((cost * 1_000_000.0) as u64, Ordering::Relaxed);
    }
}

/// Snapshot para la barra de estado: (tokens_in, tokens_out, requests, USD).
pub fn usage_snapshot() -> (u64, u64, u64, f64) {
    (
        TOKENS_IN.load(Ordering::Relaxed),
        TOKENS_OUT.load(Ordering::Relaxed),
        REQUESTS.load(Ordering::Relaxed),
        COST_MICROS.load(Ordering::Relaxed) as f64 / 1_000_000.0,
    )
}
