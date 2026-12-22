//! Proveedores OpenAI-compatibles (OrcaRouter, OpenAI, OpenRouter…).

use serde_json::{json, Value};

use super::*;

pub(super) struct OpenAiCompat {
    pub(super) label: &'static str,
    pub(super) endpoint: String,
    pub(super) key_var: &'static str,
    pub(super) model: String,
    pub(super) key: String,
    /// El proveedor puede funcionar sin API key (servidor propio).
    pub(super) key_optional: bool,
    pub(super) pricing: Option<Pricing>,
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
        if self.endpoint.is_empty() {
            return Err(format!(
                "falta la URL del proveedor: ábrelo con {mod_key}, (configuración) \
                 y escribe la URL de la API"
            ));
        }
        // un servidor local (LM Studio, vLLM…) puede no pedir key
        if self.key.is_empty() && !self.key_optional {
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
        let v = post_json(&self.endpoint, &auth_headers(&self.key), &body, TIMEOUT)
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
        // DeepSeek (modo pensamiento) devuelve aquí su cadena de pensamiento;
        // hay que conservarla para reenviarla en los siguientes turnos.
        let reasoning = m["reasoning_content"]
            .as_str()
            .unwrap_or_default()
            .to_string();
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
        Ok(ChatTurn {
            text,
            calls,
            reasoning,
        })
    }
}

pub(super) fn to_openai_msg(m: &AgentMsg) -> Value {
    match m {
        AgentMsg::User(s) => json!({ "role": "user", "content": s }),
        AgentMsg::Assistant {
            text,
            calls,
            reasoning,
        } => {
            let mut msg = json!({ "role": "assistant" });
            // con tool calls y sin texto, content = null; y NUNCA mandar
            // "tool_calls": [] (la API rechaza el array vacío)
            msg["content"] = if text.is_empty() && !calls.is_empty() {
                Value::Null
            } else {
                Value::String(text.clone())
            };
            // DeepSeek en modo pensamiento exige reenviar el razonamiento de
            // TODOS los turnos anteriores cuando la petición lleva tools.
            if !reasoning.is_empty() {
                msg["reasoning_content"] = Value::String(reasoning.clone());
            }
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

/// Cabecera Authorization, o ninguna si no hay key (servidores locales).
pub(super) fn auth_headers(key: &str) -> Vec<(&'static str, String)> {
    if key.is_empty() {
        Vec::new()
    } else {
        vec![("Authorization", format!("Bearer {key}"))]
    }
}

/// URL de chat a partir de la base que escribe el usuario: acepta la base
/// (`https://api.groq.com/openai/v1`) o la URL completa ya terminada en
/// `/chat/completions`.
pub(super) fn custom_endpoint(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    if b.is_empty() || b.ends_with("/chat/completions") {
        b.to_string()
    } else {
        format!("{b}/chat/completions")
    }
}
