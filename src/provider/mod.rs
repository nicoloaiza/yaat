//! Proveedores de modelo: OrcaRouter (gratis, por defecto), Ollama (local),
//! Claude (Anthropic), OpenAI y OpenRouter, detrás de un trait común.
//! Incluye reintentos con backoff (429/5xx/529 y fallos de red), cuerpo del
//! error en el log, prompt caching en Claude (el system y las herramientas
//! se repiten en cada turno del agente: cachearlos abarata mucho el bucle) y
//! `reasoning_content` en proveedores OpenAI-compatibles (DeepSeek en modo
//! pensamiento exige reenviarlo cuando la petición lleva herramientas).

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::config::{self, Config, ProviderKind};

mod claude;
mod ollama;
mod openai;
mod usage;

use claude::*;
use ollama::*;
pub use ollama::{ollama_default_model, ollama_models};
use openai::*;
use usage::*;
pub use usage::{usage_snapshot, UNPRICED};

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
    /// Razonamiento devuelto por el modelo (`reasoning_content` en
    /// DeepSeek y otros OpenAI-compatibles). Vacío si no aplica.
    pub reasoning: String,
}

/// Historial de la conversación del agente (formato neutral).
#[derive(Clone, Debug)]
pub enum AgentMsg {
    User(String),
    Assistant {
        text: String,
        calls: Vec<ToolCall>,
        /// Razonamiento del turno; se reenvía como `reasoning_content`
        /// a los proveedores OpenAI-compatibles cuando no está vacío.
        reasoning: String,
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
        ProviderKind::OrcaRouter => Box::new(OpenAiCompat {
            label: "orcarouter",
            endpoint: "https://api.orcarouter.ai/v1/chat/completions".into(),
            key_var: "ORCAROUTER_API_KEY",
            model: cfg.model_orcarouter.clone(),
            key: cfg.orcarouter_key.clone(),
            key_optional: false,
            pricing,
        }),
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
            endpoint: "https://api.openai.com/v1/chat/completions".into(),
            key_var: "OPENAI_API_KEY",
            model: cfg.model_openai.clone(),
            key: cfg.openai_key.clone(),
            key_optional: false,
            pricing,
        }),
        ProviderKind::Custom => Box::new(OpenAiCompat {
            label: "custom",
            endpoint: custom_endpoint(&cfg.custom_url),
            key_var: "CUSTOM_API_KEY",
            model: cfg.model_custom.clone(),
            key: cfg.custom_key.clone(),
            key_optional: true,
            pricing,
        }),
        ProviderKind::OpenRouter => Box::new(OpenAiCompat {
            label: "openrouter",
            endpoint: "https://openrouter.ai/api/v1/chat/completions".into(),
            key_var: "OPENROUTER_API_KEY",
            model: cfg.model_openrouter.clone(),
            key: cfg.openrouter_key.clone(),
            key_optional: false,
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
                    crate::text::truncate_chars(&mut body, 600);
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
                "description": "Lee un archivo de texto del disco (hasta ~500 líneas). Para varios archivos usa read_files o devuelve varias read_file en el mismo turno.",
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
                "name": "read_files",
                "description": "Lee varios archivos de texto en una sola llamada (hasta 16, con un tope total de ~60 KB). Devuelve cada archivo precedido de su ruta. Úsala cuando necesites revisar varios archivos de una vez; también puedes devolver varias llamadas read_file en el mismo turno. Evita leer un archivo por turno.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "paths": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Rutas de los archivos a leer (hasta 16)"
                        }
                    },
                    "required": ["paths"]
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

/// Marca en la explicación cuando el one-shot delega la tarea al agente.
pub const DELEGATE_MARK: &str = "AGENTE:";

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
         Si la tarea NO cabe en un comando corto y seguro —recorrer árboles grandes \
         buscando duplicados o archivos pesados, análisis con varios pasos, una \
         tabla de resultados, o algo que primero hay que medir para planear— NO \
         propongas un comando pesado: llama a delegate_to_agent(reason) para que \
         lo resuelva el agente (mide, informa el avance y presenta el resultado). \
         Directorio actual: {cwd}. Si la tarea es imposible, propone: \
         echo \"no pude generar el comando\"."
    );
    let mut tools = propose_command_tool();
    if let Some(a) = tools.as_array_mut() {
        a.push(json!({
            "type": "function",
            "function": {
                "name": "delegate_to_agent",
                "description": "La tarea es demasiado grande o de varios pasos para un solo comando: la toma el agente",
                "parameters": {
                    "type": "object",
                    "properties": { "reason": { "type": "string", "description": "Por qué, en una frase corta" } },
                    "required": []
                }
            }
        }));
    }
    let messages = vec![AgentMsg::User(prompt.to_string())];
    let turn = chat(&system, &messages, &tools)?;

    // la tarea es del agente: comando vacío y la razón con marca
    if let Some(call) = turn.calls.iter().find(|c| c.name == "delegate_to_agent") {
        let why = call.input["reason"].as_str().unwrap_or_default().trim();
        return Ok((String::new(), format!("{DELEGATE_MARK}{why}")));
    }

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

/// Herramienta `propose_command`, compartida por el one-shot y las
/// sugerencias proactivas.
fn propose_command_tool() -> Value {
    json!([{
        "type": "function",
        "function": {
            "name": "propose_command",
            "description": "Propone un comando zsh",
            "parameters": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "El comando zsh de una sola línea" },
                    "explanation": { "type": "string", "description": "Qué hace, en una frase corta" }
                },
                "required": ["command"]
            }
        }
    }])
}

/// Compacta (resume) los mensajes antiguos de una conversación larga.
/// `previous` es el resumen que ya había ("" si es la primera vez).
pub fn summarize_chat(previous: &str, transcript: &str) -> Result<String, String> {
    let system = "Eres un asistente que compacta conversaciones largas de una terminal. \
         Resume en Markdown conciso y en el mismo idioma del usuario: objetivo de la \
         conversación, decisiones tomadas, hechos y datos importantes (rutas, comandos, \
         nombres, valores), errores y pendientes. No inventes nada; si algo es incierto, \
         no lo afirmes. Devuelve SOLO el resumen, sin preámbulos.";
    let mut user = String::new();
    if !previous.trim().is_empty() {
        user.push_str("Resumen anterior (ya compactado):\n");
        user.push_str(previous.trim());
        user.push_str("\n\n");
    }
    user.push_str("Mensajes nuevos a resumir:\n\n");
    user.push_str(transcript);
    let turn = chat(system, &[AgentMsg::User(user)], &json!([]))?;
    let text = turn.text.trim();
    if text.is_empty() {
        Err("el modelo devolvió un resumen vacío".into())
    } else {
        Ok(text.to_string())
    }
}

fn parse_proactive(turn: &ChatTurn) -> Option<(String, String)> {
    for call in &turn.calls {
        if call.name == "propose_command" {
            let cmd = call.input["command"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            if !cmd.is_empty() {
                let why = call.input["explanation"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                return Some((cmd, why));
            }
        }
    }
    None
}

/// Sugerencia proactiva: tras un comando, pide al modelo un único próximo
/// comando útil (o nada si no hay una continuación clara).
pub fn proactive_suggestion(context: &str) -> Result<Option<(String, String)>, String> {
    let system = "Eres un asistente proactivo de terminal. A partir del contexto reciente \
         (cwd y últimos bloques de comandos con su salida), propón como máximo UN próximo \
         comando zsh útil para continuar el trabajo. Prefiere comandos de solo lectura o \
         seguros; no propongas nada destructivo, no repitas el último comando y no \
         propongas nada si no hay una continuación evidente. Responde SOLO llamando a \
         propose_command(command, explanation), o con texto vacío y sin herramientas si \
         no hay sugerencia.";
    let turn = chat(
        system,
        &[AgentMsg::User(context.to_string())],
        &propose_command_tool(),
    )?;
    Ok(parse_proactive(&turn))
}

// ---------------------------------------------------------------- Ollama

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_endpoint_acepta_base_o_url_completa() {
        assert_eq!(
            custom_endpoint("https://api.groq.com/openai/v1/"),
            "https://api.groq.com/openai/v1/chat/completions"
        );
        assert_eq!(
            custom_endpoint("http://localhost:1234/v1/chat/completions"),
            "http://localhost:1234/v1/chat/completions"
        );
        assert_eq!(custom_endpoint("  "), "");
        assert!(auth_headers("").is_empty());
        assert_eq!(auth_headers("k").len(), 1);
    }

    #[test]
    fn sugerencia_proactiva_lee_la_tool_o_nada() {
        let call = ChatTurn {
            text: String::new(),
            calls: vec![ToolCall {
                id: "1".into(),
                name: "propose_command".into(),
                input: json!({"command": "git status -sb", "explanation": "ver el estado"}),
            }],
            reasoning: String::new(),
        };
        assert_eq!(
            parse_proactive(&call),
            Some(("git status -sb".into(), "ver el estado".into()))
        );
        let empty = ChatTurn {
            text: "nada que sugerir".into(),
            calls: Vec::new(),
            reasoning: String::new(),
        };
        assert_eq!(parse_proactive(&empty), None);
        let blank = ChatTurn {
            text: String::new(),
            calls: vec![ToolCall {
                id: "2".into(),
                name: "propose_command".into(),
                input: json!({"command": "   "}),
            }],
            reasoning: String::new(),
        };
        assert_eq!(parse_proactive(&blank), None);
    }

    #[test]
    fn openai_sin_tool_calls_no_manda_array_vacio() {
        let m = to_openai_msg(&AgentMsg::Assistant {
            text: "hola".into(),
            calls: vec![],
            reasoning: String::new(),
        });
        assert!(m.get("tool_calls").is_none());
        assert!(m.get("reasoning_content").is_none());
        assert_eq!(m["content"], "hola");
    }

    #[test]
    fn deepseek_reenvia_reasoning_content_en_tool_calls() {
        let m = to_openai_msg(&AgentMsg::Assistant {
            text: String::new(),
            calls: vec![ToolCall {
                id: "t1".into(),
                name: "list_dir".into(),
                input: json!({"path": "."}),
            }],
            reasoning: "voy a listar el directorio".into(),
        });
        assert_eq!(m["content"], Value::Null);
        assert_eq!(m["reasoning_content"], "voy a listar el directorio");
        assert_eq!(m["tool_calls"][0]["function"]["name"], "list_dir");
        // también en turnos con texto y sin llamadas (tools va en la petición)
        let m = to_openai_msg(&AgentMsg::Assistant {
            text: "listo".into(),
            calls: vec![],
            reasoning: "ya terminé".into(),
        });
        assert_eq!(m["reasoning_content"], "ya terminé");
        assert_eq!(m["content"], "listo");
    }

    #[test]
    fn por_defecto_orcarouter_y_deepseek_gratis() {
        let cfg = Config::default();
        let p = from_config(&cfg);
        assert_eq!(p.label(), "orcarouter");
        assert_eq!(p.model(), "deepseek/deepseek-v4.1-flash-1214-free");
    }

    #[test]
    fn modelos_gratuitos_cuestan_cero() {
        let cfg = Config::default();
        let p = Pricing::for_config(&cfg).unwrap();
        assert_eq!((p.input, p.output), (0.0, 0.0));
        let u = Usage {
            input: 1_000_000,
            output: 1_000_000,
            ..Usage::default()
        };
        assert_eq!(p.cost(u), 0.0);

        let mut or_free = cfg.clone();
        or_free.provider = ProviderKind::OpenRouter;
        or_free.model_openrouter = "z-ai/glm-5.3:free".into();
        assert_eq!(Pricing::for_config(&or_free).unwrap().input, 0.0);

        let mut or_paid = cfg.clone();
        or_paid.provider = ProviderKind::OpenRouter;
        or_paid.model_openrouter = "deepseek/deepseek-v4.1-flash-1214".into();
        assert!(Pricing::for_config(&or_paid).is_none());

        // YAAT_PRICE_IN/OUT explícito manda sobre el 0 automático
        let mut custom = cfg.clone();
        custom.price_in = Some(1.5);
        custom.price_out = Some(2.5);
        let p = Pricing::for_config(&custom).unwrap();
        assert_eq!((p.input, p.output), (1.5, 2.5));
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
                reasoning: String::new(),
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
            reasoning: String::new(),
        });
        assert!(!v["content"].as_array().unwrap().is_empty());
    }

    #[test]
    fn coste_con_cache() {
        let p = Pricing {
            input: 3.0,
            output: 15.0,
            long: None,
        };
        let c = p.cost(Usage {
            input: 1_000_000,
            output: 0,
            cache_write: 0,
            cache_read: 1_000_000,
        });
        assert!((c - 3.3).abs() < 1e-9);
    }

    #[test]
    fn precios_por_modelo_y_tramo_largo() {
        let h = claude_price("claude-haiku-5-5").unwrap();
        let corto = Usage {
            input: 50_000,
            output: 2_000,
            cache_write: 0,
            cache_read: 0,
        };
        // 50k × 0.10 + 2k × 0.50 = 0.005 + 0.001
        assert!((h.cost(corto) - 0.006).abs() < 1e-9);
        let largo = Usage {
            input: 150_000,
            output: 2_000,
            cache_write: 0,
            cache_read: 0,
        };
        // pasa de 100k: todo a 0.50 / 2.50
        assert!((h.cost(largo) - (0.075 + 0.005)).abs() < 1e-9);
        // el caché cuenta para el umbral
        let cache = Usage {
            input: 10_000,
            output: 0,
            cache_write: 0,
            cache_read: 95_000,
        };
        assert!((h.cost(cache) - (10_000.0 * 0.5 + 95_000.0 * 0.05) / 1e6).abs() < 1e-12);
        let s = claude_price("claude-sonnet-5-5").unwrap();
        assert_eq!((s.input, s.output), (2.0, 10.0));
        assert!(claude_price("claude-sonnet-5-5-20261001").is_some());
        assert!(claude_price("claude-fable-9").is_none());
        assert!(claude_price("claude-haiku-5").is_none());
    }
}
