use serde_json::{Value, json};

use super::{ProviderModel, ProviderReply, ProviderTarget, endpoint, json_body, send, token_count};
use crate::ai::errors::AiError;
use crate::ai::request::{AiMessage, AiRequest, AiToolCall, Part};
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

pub(crate) fn messages_body(model_id: &str, request: &AiRequest) -> Value {
    let mut body = json!({
        "model": model_id,
        "system": request.system,
        "max_tokens": request.max_tokens,
        "temperature": request.temperature,
        "messages": anthropic_messages(request),
    });
    let mut tools = Vec::new();
    if let Some(schema) = &request.schema {
        tools.push(json!({
            "name": STRUCTURED_TOOL,
            "description": format!("Return the {} result.", schema.name),
            "input_schema": schema.schema,
        }));
        body["tool_choice"] = json!({ "type": "tool", "name": STRUCTURED_TOOL });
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
            Some(ProviderModel {
                id: model["id"].as_str()?.to_string(),
                display_name: model["display_name"].as_str().map(str::to_string),
                capability_hints: Vec::new(),
            })
        })
        .collect())
}
