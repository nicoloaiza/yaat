//! Proveedores de modelo: Ollama (local), Claude (Anthropic), OpenAI y
//! OpenRouter, detrás de un trait común. Incluye reintentos con backoff
//! (429/5xx/529 y fallos de red), cuerpo del error en el log y prompt
//! caching en Claude (el system y las herramientas se repiten en cada
//! turno del agente: cachearlos abarata mucho el bucle).

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::config::{self, Config, ProviderKind};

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

/// Un proveedor de LLM con tool-calling.
pub trait LlmProvider: Send {
    fn label(&self) -> &'static str;
    fn model(&self) -> &str;
    fn chat(&self, system: &str, messages: &[AgentMsg], tools: &Value) -> Result<ChatTurn, String>;
}

/// Construye el proveedor activo según la config.
pub fn active() -> Box<dyn LlmProvider> {
    from_config(&config::get())
}

pub fn from_config(cfg: &Config) -> Box<dyn LlmProvider> {
    let pricing = Pricing::for_config(cfg);
    match cfg.provider {
        ProviderKind::Ollama => {
            let model = if cfg.model_ollama.trim().is_empty() {
                ollama_default_model(&cfg.ollama_url).unwrap_or_else(|_| "qwen3.6".into())
            } else {
                cfg.model_ollama.clone()
            };
            Box::new(Ollama {
                base: cfg.ollama_url.clone(),
                model,
            })
        }
        ProviderKind::Claude => Box::new(Claude {
            model: cfg.model_claude.clone(),
            key: cfg.anthropic_key.clone(),
            pricing,
        }),
        ProviderKind::OpenAI => Box::new(OpenAiCompat {
            label: "openai",
            endpoint: "https://api.openai.com/v1/chat/completions",
            key_var: "OPENAI_API_KEY",
            model: cfg.model_openai.clone(),
            key: cfg.openai_key.clone(),
            pricing,
        }),
        ProviderKind::OpenRouter => Box::new(OpenAiCompat {
            label: "openrouter",
            endpoint: "https://openrouter.ai/api/v1/chat/completions",
            key_var: "OPENROUTER_API_KEY",
            model: cfg.model_openrouter.clone(),
            key: cfg.openrouter_key.clone(),
            pricing,
        }),
    }
}

/// Un turno de chat con el proveedor activo (con log de errores en
/// ~/.config/yaat/log para poder diagnosticar sin adivinar).
pub fn chat(system: &str, messages: &[AgentMsg], tools: &Value) -> Result<ChatTurn, String> {
    chat_with(active().as_ref(), system, messages, tools)
}

pub fn chat_with(
    p: &dyn LlmProvider,
    system: &str,
    messages: &[AgentMsg],
    tools: &Value,
) -> Result<ChatTurn, String> {
    let result = p.chat(system, messages, tools);
    if let Err(e) = &result {
        log_error(p.label(), p.model(), e);
    }
    result
}

/// Diagnóstico: append de cada fallo en ~/.config/yaat/log
fn log_error(provider: &str, model: &str, err: &str) {
    let Ok(dir) = config::ensure_dir() else {
        return;
    };
    let line = format!("ERROR {provider}/{model}: {err}\n");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- HTTP

/// Códigos que merecen reintento: rate limit, sobrecarga, fallos del servidor.
fn retryable(code: u16) -> bool {
    matches!(code, 408 | 409 | 425 | 429 | 500 | 502 | 503 | 504 | 529)
}

/// POST JSON con reintentos (3, backoff 1s/2s/4s o lo que diga Retry-After,
/// máx. 30 s) y el cuerpo del error en el mensaje.
fn post_json(
    url: &str,
    headers: &[(&str, String)],
    body: &Value,
    timeout: Duration,
) -> Result<Value, String> {
    let mut attempt = 0u32;
    loop {
        let mut req = ureq::post(url).timeout(timeout);
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let wait = match req.send_json(body.clone()) {
            Ok(resp) => {
                return resp
                    .into_json::<Value>()
                    .map_err(|e| format!("respuesta inválida: {e}"))
            }
            Err(ureq::Error::Status(code, resp)) => {
                let retry_after = resp
                    .header("retry-after")
                    .and_then(|v| v.trim().parse::<u64>().ok());
                let mut body = resp.into_string().unwrap_or_default();
                if body.len() > 600 {
                    body.truncate(600);
                    body.push('…');
                }
                let msg = format!("HTTP {code}: {}", body.trim());
                if !retryable(code) || attempt >= 3 {
                    return Err(msg);
                }
                retry_after.unwrap_or(1 << attempt).min(30)
            }
            Err(ureq::Error::Transport(t)) => {
                if attempt >= 3 {
                    return Err(format!("error de red: {t}"));
                }
                1u64 << attempt
            }
        };
        std::thread::sleep(Duration::from_secs(wait));
        attempt += 1;
    }
}

const TIMEOUT: Duration = Duration::from_secs(180);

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

struct Ollama {
    base: String,
    model: String,
}

/// Modelo de Ollama elegido automáticamente, cacheado por URL (antes se
/// consultaba /api/tags en CADA turno del agente).
static OLLAMA_MODEL_CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Lista los modelos instalados en Ollama.
pub fn ollama_models(base: &str) -> Result<Vec<String>, String> {
    let resp = ureq::get(&format!("{base}/api/tags"))
        .timeout(Duration::from_secs(5))
        .call()
        .map_err(|_| {
            "No se pudo conectar con Ollama. ¿Está corriendo? (`ollama serve`)".to_string()
        })?;
    let v: Value = resp
        .into_json()
        .map_err(|e| format!("respuesta inválida de Ollama: {e}"))?;
    Ok(v["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default())
}

/// Preferencia (qwen/cod/llama…) > el primero instalado. Cacheado.
pub fn ollama_default_model(base: &str) -> Result<String, String> {
    if let Some(m) = OLLAMA_MODEL_CACHE
        .lock()
        .ok()
        .and_then(|c| c.as_ref().and_then(|c| c.get(base).cloned()))
    {
        return Ok(m);
    }
    let names = ollama_models(base)?;
    let pick = ["qwen", "cod", "llama", "mistral", "gemma", "deepseek"]
        .iter()
        .find_map(|pref| names.iter().find(|n| n.to_lowercase().contains(pref)))
        .or_else(|| names.first())
        .cloned()
        .ok_or_else(|| {
            "No hay modelos instalados en Ollama (prueba `ollama pull qwen2.5-coder`)".to_string()
        })?;
    if let Ok(mut c) = OLLAMA_MODEL_CACHE.lock() {
        c.get_or_insert_with(HashMap::new)
            .insert(base.to_string(), pick.clone());
    }
    Ok(pick)
}

impl LlmProvider for Ollama {
    fn label(&self) -> &'static str {
        "ollama"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn chat(&self, system: &str, messages: &[AgentMsg], tools: &Value) -> Result<ChatTurn, String> {
        let mut msgs = vec![json!({ "role": "system", "content": system })];
        for m in messages {
            msgs.push(to_ollama_msg(m));
        }
        let mut body = json!({
            "model": self.model,
            "stream": false,
            "messages": msgs,
        });
        if tools.as_array().is_some_and(|a| !a.is_empty()) {
            body["tools"] = tools.clone();
        }
        let v = post_json(&format!("{}/api/chat", self.base), &[], &body, TIMEOUT)
            .map_err(|e| format!("fallo llamando a Ollama: {e}"))?;

        // consumo: tokens locales (gratis, no suman coste)
        track_usage(
            Usage {
                input: v["prompt_eval_count"].as_u64().unwrap_or(0),
                output: v["eval_count"].as_u64().unwrap_or(0),
                ..Usage::default()
            },
            None,
        );

        let m = &v["message"];
        let text = m["content"].as_str().unwrap_or_default().to_string();
        let mut calls = Vec::new();
        if let Some(arr) = m["tool_calls"].as_array() {
            for (i, tc) in arr.iter().enumerate() {
                let Some(name) = tc["function"]["name"].as_str() else {
                    continue;
                };
                calls.push(ToolCall {
                    id: format!("{name}-{i}"),
                    name: name.to_string(),
                    input: parse_args(&tc["function"]["arguments"]),
                });
            }
        }
        Ok(ChatTurn { text, calls })
    }
}

/// Argumentos de una tool call: objeto JSON o STRING con JSON (OpenAI).
fn parse_args(args: &Value) -> Value {
    if args.is_object() {
        args.clone()
    } else if let Some(s) = args.as_str() {
        serde_json::from_str(s).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    }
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
// Cubre OpenAI y OpenRouter (y por ende Groq/Together/DeepSeek vía
// OpenRouter). Formato functions con tool_call_id.

struct OpenAiCompat {
    label: &'static str,
    endpoint: &'static str,
    key_var: &'static str,
    model: String,
    key: String,
    pricing: Option<Pricing>,
}

impl LlmProvider for OpenAiCompat {
    fn label(&self) -> &'static str {
        self.label
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn chat(&self, system: &str, messages: &[AgentMsg], tools: &Value) -> Result<ChatTurn, String> {
        let mod_key = crate::platform::MOD_LABEL;
        if self.model.trim().is_empty() {
            return Err(format!(
                "falta el modelo de este proveedor: ábrelo con {mod_key}, \
                 (configuración) y escribe el modelo"
            ));
        }
        if self.key.is_empty() {
            return Err(format!(
                "falta {}: ábrelo con {mod_key}, (configuración) y pega tu API key",
                self.key_var
            ));
        }
        let mut msgs = vec![json!({ "role": "system", "content": system })];
        for m in messages {
            msgs.push(to_openai_msg(m));
        }
        let mut body = json!({
            "model": self.model,
            "stream": false,
            "messages": msgs,
        });
        if tools.as_array().is_some_and(|a| !a.is_empty()) {
            body["tools"] = tools.clone();
        }
        let v = post_json(
            self.endpoint,
            &[("Authorization", format!("Bearer {}", self.key))],
            &body,
            TIMEOUT,
        )
        .map_err(|e| format!("fallo llamando a {}: {e}", self.label))?;

        let cached = v["usage"]["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0);
        let prompt = v["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
        track_usage(
            Usage {
                input: prompt.saturating_sub(cached),
                output: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
                cache_read: cached,
                cache_write: 0,
            },
            self.pricing,
        );

        let m = &v["choices"][0]["message"];
        let text = m["content"].as_str().unwrap_or_default().to_string();
        let mut calls = Vec::new();
        if let Some(arr) = m["tool_calls"].as_array() {
            for tc in arr {
                let Some(name) = tc["function"]["name"].as_str() else {
                    continue;
                };
                calls.push(ToolCall {
                    id: tc["id"].as_str().unwrap_or_default().to_string(),
                    name: name.to_string(),
                    input: parse_args(&tc["function"]["arguments"]),
                });
            }
        }
        Ok(ChatTurn { text, calls })
    }
}

fn to_openai_msg(m: &AgentMsg) -> Value {
    match m {
        AgentMsg::User(s) => json!({ "role": "user", "content": s }),
        AgentMsg::Assistant { text, calls } => {
            let mut msg = json!({ "role": "assistant" });
            // con tool calls y sin texto, content = null; y NUNCA mandar
            // "tool_calls": [] (la API rechaza el array vacío)
            msg["content"] = if text.is_empty() && !calls.is_empty() {
                Value::Null
            } else {
                Value::String(text.clone())
            };
            if !calls.is_empty() {
                msg["tool_calls"] = calls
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
            }
            msg
        }
        AgentMsg::ToolResult { id, content, .. } => json!({
            "role": "tool",
            "tool_call_id": id,
            "content": content,
        }),
    }
}

// ---------------------------------------------------------------- Claude

struct Claude {
    model: String,
    key: String,
    pricing: Option<Pricing>,
}

impl LlmProvider for Claude {
    fn label(&self) -> &'static str {
        "claude"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn chat(&self, system: &str, messages: &[AgentMsg], tools: &Value) -> Result<ChatTurn, String> {
        if self.key.is_empty() {
            return Err(format!(
                "falta ANTHROPIC_API_KEY: ábrelo con {}, (configuración) y pega tu API key",
                crate::platform::MOD_LABEL
            ));
        }
        let body = claude_body(&self.model, system, messages, tools);
        let v = post_json(
            "https://api.anthropic.com/v1/messages",
            &[
                ("x-api-key", self.key.clone()),
                ("anthropic-version", "2023-06-01".to_string()),
            ],
            &body,
            TIMEOUT,
        )
        .map_err(|e| format!("fallo llamando a Claude: {e}"))?;

        track_usage(
            Usage {
                input: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
                output: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
                cache_write: v["usage"]["cache_creation_input_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                cache_read: v["usage"]["cache_read_input_tokens"].as_u64().unwrap_or(0),
            },
            self.pricing,
        );

        let mut text = String::new();
        let mut calls = Vec::new();
        for b in v["content"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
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
        match v["stop_reason"].as_str().unwrap_or_default() {
            "refusal" => return Err("el modelo se negó a responder (stop_reason: refusal)".into()),
            "max_tokens" if calls.is_empty() => {
                text.push_str("\n…(respuesta cortada por max_tokens)");
            }
            _ => {}
        }
        Ok(ChatTurn { text, calls })
    }
}

/// Cuerpo del request a Claude, con prompt caching: system, herramientas
/// y el último mensaje marcados como `ephemeral` (3 de los 4 breakpoints).
fn claude_body(model: &str, system: &str, messages: &[AgentMsg], tools: &Value) -> Value {
    // Claude exige alternancia user/assistant: fusionamos tool_results
    // consecutivos en un solo mensaje user.
    let mut msgs: Vec<Value> = Vec::new();
    for m in messages {
        let v = to_claude_msg(m);
        let both_user = v["role"] == "user"
            && msgs
                .last()
                .and_then(|l| l["role"].as_str())
                .is_some_and(|r| r == "user");
        if both_user {
            if let (Some(items), Some(last)) = (v["content"].as_array(), msgs.last_mut()) {
                if let Some(bucket) = last["content"].as_array_mut() {
                    bucket.extend(items.iter().cloned());
                }
            }
        } else {
            msgs.push(v);
        }
    }
    // cache del historial: el último bloque del último mensaje
    if let Some(block) = msgs
        .last_mut()
        .and_then(|m| m["content"].as_array_mut())
        .and_then(|c| c.last_mut())
    {
        block["cache_control"] = json!({ "type": "ephemeral" });
    }

    let mut claude_tools: Vec<Value> = tools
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
    if let Some(last) = claude_tools.last_mut() {
        last["cache_control"] = json!({ "type": "ephemeral" });
    }

    let mut body = json!({
        "model": model,
        "max_tokens": 8192,
        "system": [ {
            "type": "text",
            "text": system,
            "cache_control": { "type": "ephemeral" },
        } ],
        "messages": msgs,
    });
    if !claude_tools.is_empty() {
        body["tools"] = Value::Array(claude_tools);
    }
    body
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
            if blocks.is_empty() {
                // la API rechaza un assistant con content vacío
                blocks.push(json!({ "type": "text", "text": "(sin texto)" }));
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

/// Consumo acumulado de la sesión: tokens, requests y coste.
/// Atómicos: el one-shot y el harness corren en hilos distintos.
pub static TOKENS_IN: AtomicU64 = AtomicU64::new(0);
pub static TOKENS_OUT: AtomicU64 = AtomicU64::new(0);
pub static TOKENS_CACHED: AtomicU64 = AtomicU64::new(0);
pub static COST_MICROS: AtomicU64 = AtomicU64::new(0);
pub static REQUESTS: AtomicU64 = AtomicU64::new(0);

#[derive(Default, Clone, Copy, Debug)]
struct Usage {
    input: u64,
    output: u64,
    cache_write: u64,
    cache_read: u64,
}

/// Precio por millón de tokens (input, output) en USD.
#[derive(Clone, Copy, Debug)]
struct Pricing {
    input: f64,
    output: f64,
}

impl Pricing {
    /// YAAT_PRICE_IN/OUT si están; si no, el default de Claude Sonnet solo
    /// para Claude. Para OpenAI/OpenRouter sin precio configurado no
    /// inventamos un coste (los precios varían por modelo).
    fn for_config(cfg: &Config) -> Option<Pricing> {
        match (cfg.price_in, cfg.price_out, cfg.provider) {
            (Some(i), Some(o), _) => Some(Pricing {
                input: i,
                output: o,
            }),
            (i, o, ProviderKind::Claude) => Some(Pricing {
                input: i.unwrap_or(3.0),
                output: o.unwrap_or(15.0),
            }),
            _ => None,
        }
    }

    fn cost(&self, u: Usage) -> f64 {
        // escritura de cache = 1.25× input; lectura de cache = 0.1× input
        (u.input as f64 * self.input
            + u.cache_write as f64 * self.input * 1.25
            + u.cache_read as f64 * self.input * 0.1
            + u.output as f64 * self.output)
            / 1_000_000.0
    }
}

/// Registra el uso de una respuesta. Sin precio (Ollama, o un modelo sin
/// precio configurado) suma tokens pero no coste.
fn track_usage(u: Usage, pricing: Option<Pricing>) {
    REQUESTS.fetch_add(1, Ordering::Relaxed);
    TOKENS_IN.fetch_add(u.input + u.cache_write + u.cache_read, Ordering::Relaxed);
    TOKENS_CACHED.fetch_add(u.cache_read, Ordering::Relaxed);
    TOKENS_OUT.fetch_add(u.output, Ordering::Relaxed);
    if let Some(p) = pricing {
        COST_MICROS.fetch_add((p.cost(u) * 1_000_000.0) as u64, Ordering::Relaxed);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_sin_tool_calls_no_manda_array_vacio() {
        let m = to_openai_msg(&AgentMsg::Assistant {
            text: "hola".into(),
            calls: vec![],
        });
        assert!(m.get("tool_calls").is_none());
        assert_eq!(m["content"], "hola");
    }

    #[test]
    fn claude_cachea_system_tools_y_ultimo_mensaje() {
        let msgs = vec![
            AgentMsg::User("misión".into()),
            AgentMsg::Assistant {
                text: String::new(),
                calls: vec![ToolCall {
                    id: "t1".into(),
                    name: "list_dir".into(),
                    input: json!({"path": "."}),
                }],
            },
            AgentMsg::ToolResult {
                id: "t1".into(),
                name: "list_dir".into(),
                content: "a\nb".into(),
            },
        ];
        let b = claude_body("m", "sys", &msgs, &tools_schema());
        assert_eq!(b["system"][0]["cache_control"]["type"], "ephemeral");
        let tools = b["tools"].as_array().unwrap();
        assert_eq!(tools.last().unwrap()["cache_control"]["type"], "ephemeral");
        let last_msg = b["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(
            last_msg["content"].as_array().unwrap().last().unwrap()["cache_control"]["type"],
            "ephemeral"
        );
    }

    #[test]
    fn claude_assistant_vacio_lleva_texto() {
        let v = to_claude_msg(&AgentMsg::Assistant {
            text: String::new(),
            calls: vec![],
        });
        assert!(!v["content"].as_array().unwrap().is_empty());
    }

    #[test]
    fn coste_con_cache() {
        let p = Pricing {
            input: 3.0,
            output: 15.0,
        };
        let c = p.cost(Usage {
            input: 1_000_000,
            output: 0,
            cache_write: 0,
            cache_read: 1_000_000,
        });
        assert!((c - 3.3).abs() < 1e-9);
    }
}
