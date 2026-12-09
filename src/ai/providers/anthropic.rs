use serde_json::{Value, json};

use super::{ProviderModel, ProviderReply, ProviderTarget, endpoint, json_body, send, token_count};
use crate::ai::errors::AiError;
use crate::ai::request::{AiMessage, AiRequest, AiToolCall, Part};
use crate::models::AiCapability;
use laravel::http::client;

const API_VERSION: &str = "2023-06-01";
const STRUCTURED_TOOL: &str = "emit_result";

pub async fn complete(target: &ProviderTarget<'_>, request: &AiRequest) -> Result<ProviderReply, AiError> {
    validate(request)?;
    let response = send(
        target,
        client::post(endpoint(target, "messages"))
            .header("x-api-key", target.api_key)
            .header("anthropic-version", API_VERSION)
            .accept_json()
            .json(messages_body(target.model_id, request)),
        request.timeout,
    )
    .await?;
    let payload = json_body(&response)?;
    let blocks = payload["content"].as_array().ok_or(AiError::SchemaInvalid)?;

    let text = if request.schema.is_some() {
        blocks
            .iter()
            .find(|block| block["type"] == "tool_use" && block["name"] == STRUCTURED_TOOL)
            .map(|block| block["input"].to_string())
            // A reply cut off before the tool call is still billed; an empty reply goes to repair.
            .unwrap_or_default()
    } else {
        blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("")
    };
    let tool_calls = blocks
        .iter()
        .filter(|block| block["type"] == "tool_use" && block["name"] != STRUCTURED_TOOL)
        .filter_map(|block| {
            Some(AiToolCall {
                id: block["id"].as_str()?.to_string(),
                name: block["name"].as_str()?.to_string(),
                arguments: block["input"].to_string(),
            })
        })
        .collect();
    Ok(ProviderReply {
        text,
        tokens_in: token_count(&payload["usage"]["input_tokens"]),
        tokens_out: token_count(&payload["usage"]["output_tokens"]),
        tool_calls,
        truncated: payload["stop_reason"].as_str() == Some("max_tokens"),
    })
}

fn validate(request: &AiRequest) -> Result<(), AiError> {
    if request.schema.is_some() && !request.tools.is_empty() {
        return Err(AiError::Unsupported);
    }
    let has_unsupported_file = request.messages.iter().any(|message| match message {
        AiMessage::User(parts) => parts.iter().any(|part| match part {
            Part::File { mime, filename, .. } => match mime.as_deref() {
                Some("application/pdf") => false,
                Some(_) => true,
                None => !filename.to_ascii_lowercase().ends_with(".pdf"),
            },
            _ => false,
        }),
        AiMessage::Assistant { tool_calls, .. } => tool_calls
            .iter()
            .any(|call| serde_json::from_str::<Value>(&call.arguments).is_err()),
        _ => false,
    });
    if has_unsupported_file {
        return Err(AiError::Unsupported);
    }
    Ok(())
}

fn is_claude_5_or_newer(model_id: &str) -> bool {
    [
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-haiku-5",
        "claude-fable-5",
        "claude-mythos-5",
    ]
    .iter()
    .any(|prefix| model_id.starts_with(prefix))
}

fn fable_or_mythos_rejects_forced_tool(model_id: &str) -> bool {
    for family in ["claude-fable-5", "claude-mythos-5"] {
        if model_id == family {
            return false;
        }
        let Some(rest) = model_id.strip_prefix(family).and_then(|rest| rest.strip_prefix('-')) else {
            continue;
        };
        return rest
            .split('-')
            .next()
            .and_then(|minor| minor.parse::<u32>().ok())
            .map(|minor| minor >= 1)
            .unwrap_or(true);
    }
    false
}

fn supports_forced_tool_choice(model_id: &str) -> bool {
    if ["claude-opus-5", "claude-sonnet-5"]
        .iter()
        .any(|prefix| model_id.starts_with(prefix))
    {
        return false;
    }
    // Anthropic documents forced-tool rejection for Fable/Mythos 5.1 and 5.2, while base 5.0
    // accepts it. Use the universally supported auto shape for later/unknown 5.x family variants.
    !fable_or_mythos_rejects_forced_tool(model_id)
}

pub(crate) fn messages_body(model_id: &str, request: &AiRequest) -> Value {
    let system = if request.schema.is_some() && !supports_forced_tool_choice(model_id) {
        format!(
            "{}

Return the result by calling the {STRUCTURED_TOOL} tool.",
            request.system
        )
    } else {
        request.system.clone()
    };
    let mut body = json!({
        "model": model_id,
        "system": system,
        "max_tokens": request.max_tokens,
        "messages": anthropic_messages(request),
    });
    // Live Claude 5.5 models reject the deprecated temperature parameter; older Claude models still accept it.
    if !is_claude_5_or_newer(model_id) {
        body["temperature"] = json!(request.temperature);
    }
    let mut tools = Vec::new();
    if let Some(schema) = &request.schema {
        tools.push(json!({
            "name": STRUCTURED_TOOL,
            "description": format!("Return the {} result.", schema.name),
            "input_schema": schema.schema,
        }));
        if supports_forced_tool_choice(model_id) {
            body["tool_choice"] = json!({ "type": "tool", "name": STRUCTURED_TOOL });
        }
    } else {
        tools.extend(request.tools.iter().map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        }));
    }
    if !tools.is_empty() {
        body["tools"] = tools.into();
    }
    body
}

fn anthropic_messages(request: &AiRequest) -> Value {
    let mut messages = Vec::new();
    let mut index = 0;
    while index < request.messages.len() {
        match &request.messages[index] {
            AiMessage::User(parts) => {
                messages.push(json!({
                    "role": "user",
                    "content": parts.iter().map(part_body).collect::<Vec<_>>(),
                }));
            }
            AiMessage::Assistant { content, tool_calls } => {
                let mut blocks = Vec::new();
                if let Some(text) = content.as_deref().filter(|text| !text.is_empty()) {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                blocks.extend(tool_calls.iter().map(|call| {
                    json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": serde_json::from_str::<Value>(&call.arguments).unwrap_or_else(|_| json!({})),
                    })
                }));
                messages.push(json!({ "role": "assistant", "content": blocks }));
            }
            AiMessage::ToolResult { .. } => {
                let mut blocks = Vec::new();
                while let Some(AiMessage::ToolResult { tool_call_id, content }) = request.messages.get(index) {
                    blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": tool_call_id,
                        "content": content,
                    }));
                    index += 1;
                }
                messages.push(json!({ "role": "user", "content": blocks }));
                continue;
            }
        }
        index += 1;
    }
    messages.into()
}

fn part_body(part: &Part) -> Value {
    match part {
        Part::Text(text) => json!({ "type": "text", "text": text }),
        Part::Image { mime, data } => json!({
            "type": "image",
            "source": { "type": "base64", "media_type": mime, "data": Part::base64(data) },
        }),
        Part::File { mime, data, .. } => json!({
            "type": "document",
            "source": { "type": "base64", "media_type": mime.as_deref().unwrap_or("application/pdf"), "data": Part::base64(data) },
        }),
    }
}

fn capability_hints(model_id: &str) -> Vec<AiCapability> {
    let mut hints = vec![AiCapability::Text];
    if supports_vision(model_id) {
        hints.push(AiCapability::Vision);
    }
    hints
}

fn supports_vision(model_id: &str) -> bool {
    // Anthropic documents image input across Claude 3 and newer families; Claude 1.x/2.x are text-only.
    // Modern IDs put the family before the generation (`claude-sonnet-4-5`, `claude-haiku-5-5`),
    // while legacy 3.x IDs put the generation first (`claude-3-5-sonnet`).
    let id = model_id.to_ascii_lowercase();
    id.starts_with("claude-3-")
        || [
            "claude-opus-4",
            "claude-sonnet-4",
            "claude-haiku-4",
            "claude-opus-5",
            "claude-sonnet-5",
            "claude-haiku-5",
            "claude-fable-5",
            "claude-mythos-5",
        ]
        .iter()
        .any(|prefix| id.starts_with(prefix))
}

pub async fn list_models(target: &ProviderTarget<'_>) -> Result<Vec<ProviderModel>, AiError> {
    let response = send(
        target,
        client::get(endpoint(target, "models"))
            .header("x-api-key", target.api_key)
            .header("anthropic-version", API_VERSION)
            .query([("limit", "1000")])
            .accept_json(),
        std::time::Duration::from_secs(20),
    )
    .await?;
    let payload = json_body(&response)?;
    let models = payload["data"].as_array().ok_or(AiError::SchemaInvalid)?;
    Ok(models
        .iter()
        .filter_map(|model| {
            let id = model["id"].as_str()?.to_string();
            Some(ProviderModel {
                capability_hints: capability_hints(&id),
                id,
                display_name: model["display_name"].as_str().map(str::to_string),
            })
        })
        .collect())
}
