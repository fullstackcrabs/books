use serde_json::{Value, json};

use super::{ProviderModel, ProviderReply, ProviderTarget, endpoint, json_body, send, token_count};
use crate::ai::errors::AiError;
use crate::ai::request::{AiMessage, AiRequest, AiToolCall, Part};
use crate::models::{AiCapability, AiProviderKind};
use laravel::http::client;

pub async fn complete(target: &ProviderTarget<'_>, request: &AiRequest) -> Result<ProviderReply, AiError> {
    validate(target.kind, request)?;
    let native_schema = target.supports_json_schema && request.schema.is_some();
    match call(target, request, native_schema).await {
        // Many compatible servers reject `json_schema`; retry once with the schema in the prompt.
        Err(AiError::Unsupported) if native_schema => call(target, request, false).await,
        result => result,
    }
}

fn validate(kind: AiProviderKind, request: &AiRequest) -> Result<(), AiError> {
    if request.schema.is_some() && !request.tools.is_empty() {
        return Err(AiError::Unsupported);
    }
    if kind != AiProviderKind::OpenAi {
        return Ok(());
    }
    let unsupported_file = request.messages.iter().any(|message| match message {
        AiMessage::User(parts) => parts.iter().any(|part| match part {
            Part::File { filename, mime, .. } => {
                !filename.to_ascii_lowercase().ends_with(".pdf")
                    || mime.as_deref().is_some_and(|mime| mime != "application/pdf")
            }
            _ => false,
        }),
        _ => false,
    });
    if unsupported_file {
        Err(AiError::Unsupported)
    } else {
        Ok(())
    }
}

async fn call(target: &ProviderTarget<'_>, request: &AiRequest, native_schema: bool) -> Result<ProviderReply, AiError> {
    let body = chat_body(target.kind, target.model_id, request, native_schema);
    let response = send(
        target,
        client::post(endpoint(target, "chat/completions"))
            .token(target.api_key)
            .accept_json()
            .json(body),
        request.timeout,
    )
    .await?;
    let payload = json_body(&response)?;
    let message = &payload["choices"][0]["message"];
    let text = match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        // A refusal, tool call, or reply cut off by the token limit is still billed.
        _ => String::new(),
    };
    let tool_calls = message["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|call| {
            Some(AiToolCall {
                id: call["id"].as_str()?.to_string(),
                name: call["function"]["name"].as_str()?.to_string(),
                arguments: call["function"]["arguments"].as_str()?.to_string(),
            })
        })
        .collect();
    Ok(ProviderReply {
        text,
        tokens_in: token_count(&payload["usage"]["prompt_tokens"]),
        tokens_out: token_count(&payload["usage"]["completion_tokens"]),
        tool_calls,
        truncated: payload["choices"][0]["finish_reason"].as_str() == Some("length"),
    })
}

pub(crate) fn chat_body(kind: AiProviderKind, model_id: &str, request: &AiRequest, native_schema: bool) -> Value {
    let system = if native_schema {
        request.system.clone()
    } else {
        request.system_with_schema_instructions()
    };
    let mut messages = vec![json!({ "role": "system", "content": system })];
    messages.extend(request.messages.iter().map(|message| message_body(message, kind)));

    let mut body = json!({
        "model": model_id,
        "messages": messages,
    });
    // OpenAI's reasoning models reject `max_tokens` and any non-default temperature; SubQ Savant
    // uses `max_tokens` and fixes temperature at 1, so the exact value is omitted there.
    match kind {
        AiProviderKind::OpenAi => {
            body["max_completion_tokens"] = json!(request.max_tokens);
            if !is_openai_reasoning_model(model_id) {
                body["temperature"] = json!(request.temperature);
            }
        }
        AiProviderKind::SubQ => {
            body["max_tokens"] = json!(request.max_tokens);
        }
        _ => {
            body["max_tokens"] = json!(request.max_tokens);
            body["temperature"] = json!(request.temperature);
        }
    }
    if let Some(effort) = &request.reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    if let Some(schema) = &request.schema {
        body["response_format"] = if native_schema {
            json!({
                "type": "json_schema",
                "json_schema": { "name": schema.name, "schema": schema.schema, "strict": true },
            })
        } else {
            json!({ "type": "json_object" })
        };
    }
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                        "strict": tool.strict,
                    },
                })
            })
            .collect();
    }
    body
}

fn message_body(message: &AiMessage, kind: AiProviderKind) -> Value {
    match message {
        AiMessage::User(parts) => json!({
            "role": "user",
            "content": parts.iter().map(|part| part_body(part, kind)).collect::<Vec<_>>(),
        }),
        AiMessage::Assistant { content, tool_calls } => {
            let mut message = json!({
                "role": "assistant",
                "content": content.as_deref().map(Value::from).unwrap_or(Value::Null),
            });
            if !tool_calls.is_empty() {
                message["tool_calls"] = tool_calls
                    .iter()
                    .map(|call| {
                        json!({
                            "id": call.id,
                            "type": "function",
                            "function": { "name": call.name, "arguments": call.arguments },
                        })
                    })
                    .collect();
            }
            message
        }
        AiMessage::ToolResult { tool_call_id, content } => json!({
            "role": "tool",
            "tool_call_id": tool_call_id,
            "content": content,
        }),
    }
}

fn part_body(part: &Part, kind: AiProviderKind) -> Value {
    match part {
        Part::Text(text) => json!({ "type": "text", "text": text }),
        Part::Image { mime, data } => json!({
            "type": "image_url",
            "image_url": { "url": format!("data:{mime};base64,{}", Part::base64(data)) },
        }),
        Part::File { filename, mime, data } if kind == AiProviderKind::SubQ => {
            let mut part = json!({
                "type": "file",
                "filename": filename,
                "file_data": Part::base64(data),
            });
            if let Some(mime) = mime {
                part["mime_type"] = json!(mime);
            }
            part
        }
        Part::File { filename, mime, data } => json!({
            "type": "file",
            "file": {
                "filename": filename,
                "file_data": format!("data:{};base64,{}", mime.as_deref().unwrap_or("application/pdf"), Part::base64(data)),
            },
        }),
    }
}

fn is_openai_reasoning_model(model_id: &str) -> bool {
    let id = model_id.to_ascii_lowercase();
    ["o1", "o3", "o4", "gpt-5"].iter().any(|family| {
        id.strip_prefix(family)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-') || rest.starts_with('.'))
    }) && !id.starts_with("gpt-5-chat")
}

pub async fn list_models(target: &ProviderTarget<'_>) -> Result<Vec<ProviderModel>, AiError> {
    let response = send(
        target,
        client::get(endpoint(target, "models"))
            .token(target.api_key)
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
            // OpenRouter-style metadata; plain OpenAI exposes no modality hints.
            let mut capability_hints = Vec::new();
            let inputs = &model["architecture"]["input_modalities"];
            let outputs = &model["architecture"]["output_modalities"];
            if inputs.as_array().is_some_and(|m| m.iter().any(|v| v == "image")) {
                capability_hints.push(AiCapability::Vision);
            }
            if outputs.as_array().is_some_and(|m| m.iter().any(|v| v == "text")) {
                capability_hints.push(AiCapability::Text);
            }
            if outputs.as_array().is_some_and(|m| m.iter().any(|v| v == "image")) {
                capability_hints.push(AiCapability::ImageGeneration);
            }
            Some(ProviderModel {
                id,
                display_name: model["name"].as_str().map(str::to_string),
                capability_hints,
            })
        })
        .collect())
}
