use serde_json::{Value, json};

use super::{ProviderModel, ProviderReply, ProviderTarget, endpoint, json_body, send, token_count};
use crate::ai::errors::AiError;
use crate::ai::request::{AiRequest, Part};
use crate::models::{AiCapability, AiProviderKind};
use laravel::http::client;

pub async fn complete(target: &ProviderTarget<'_>, request: &AiRequest) -> Result<ProviderReply, AiError> {
    let native_schema = target.supports_json_schema && request.schema.is_some();
    match call(target, request, native_schema).await {
        // Many compatible servers reject `json_schema`; retry once with the schema in the prompt.
        Err(AiError::Unsupported) if native_schema => call(target, request, false).await,
        result => result,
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
    let text = match &payload["choices"][0]["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        // A refusal or a reply cut off by the token limit is still billed; repair sees it empty.
        _ => String::new(),
    };
    Ok(ProviderReply {
        text,
        tokens_in: token_count(&payload["usage"]["prompt_tokens"]),
        tokens_out: token_count(&payload["usage"]["completion_tokens"]),
    })
}

pub(crate) fn chat_body(kind: AiProviderKind, model_id: &str, request: &AiRequest, native_schema: bool) -> Value {
    let system = if native_schema {
        request.system.clone()
    } else {
        request.system_with_schema_instructions()
    };
    let content: Vec<Value> = request
        .parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => json!({ "type": "text", "text": text }),
            Part::Image { mime, data } => json!({
                "type": "image_url",
                "image_url": { "url": format!("data:{mime};base64,{}", Part::base64(data)) },
            }),
        })
        .collect();

    let mut body = json!({
        "model": model_id,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": content },
        ],
    });
    // OpenAI's reasoning models reject `max_tokens` and any non-default temperature; compatible
    // servers often only know `max_tokens`.
    if kind == AiProviderKind::OpenAi {
        body["max_completion_tokens"] = json!(request.max_tokens);
        if !is_openai_reasoning_model(model_id) {
            body["temperature"] = json!(request.temperature);
        }
    } else {
        body["max_tokens"] = json!(request.max_tokens);
        body["temperature"] = json!(request.temperature);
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
    body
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
