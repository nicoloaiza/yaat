//! Claude (Anthropic): cuerpo de la petición con prompt caching y mensajes.

use serde_json::{json, Value};

use super::*;

pub(super) struct Claude {
    pub(super) model: String,
    pub(super) key: String,
    pub(super) pricing: Option<Pricing>,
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
        Ok(ChatTurn {
            text,
            calls,
            reasoning: String::new(),
        })
    }
}

/// Cuerpo del request a Claude, con prompt caching: system, herramientas
/// y el último mensaje marcados como `ephemeral` (3 de los 4 breakpoints).
pub(super) fn claude_body(
    model: &str,
    system: &str,
    messages: &[AgentMsg],
    tools: &Value,
) -> Value {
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

pub(super) fn to_claude_msg(m: &AgentMsg) -> Value {
    match m {
        AgentMsg::User(s) => json!({
            "role": "user",
            "content": [ { "type": "text", "text": s } ]
        }),
        AgentMsg::Assistant { text, calls, .. } => {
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
