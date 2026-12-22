//! Ollama (modelos locales): cliente, lista de modelos y conversión de mensajes.

use serde_json::{json, Value};

use super::*;

pub(super) struct Ollama {
    pub(super) base: String,
    pub(super) model: String,
}

/// Modelo de Ollama elegido automáticamente, cacheado por URL (antes se
/// consultaba /api/tags en CADA turno del agente).
pub(super) static OLLAMA_MODEL_CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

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
        Ok(ChatTurn {
            text,
            calls,
            reasoning: String::new(),
        })
    }
}

/// Argumentos de una tool call: objeto JSON o STRING con JSON (OpenAI).
pub(super) fn parse_args(args: &Value) -> Value {
    if args.is_object() {
        args.clone()
    } else if let Some(s) = args.as_str() {
        serde_json::from_str(s).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    }
}

pub(super) fn to_ollama_msg(m: &AgentMsg) -> Value {
    match m {
        AgentMsg::User(s) => json!({ "role": "user", "content": s }),
        AgentMsg::Assistant { text, calls, .. } => json!({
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
// Cubre OrcaRouter, OpenAI y OpenRouter (y por ende Groq/Together/DeepSeek).
// Formato functions con tool_call_id.
