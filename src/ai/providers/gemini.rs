use serde_json::{Value, json};

use super::{ProviderModel, ProviderReply, ProviderTarget, endpoint, json_body, send, token_count};
use crate::ai::errors::AiError;
use crate::ai::request::{AiRequest, Part};
use crate::models::AiCapability;
use laravel::http::client;

pub async fn complete(target: &ProviderTarget<'_>, request: &AiRequest) -> Result<ProviderReply, AiError> {
    let model = target.model_id.trim_start_matches("models/");
    let response = send(
        target,
        client::post(endpoint(target, "models/{model}:generateContent"))
            .url_parameters([("model", model)])
            .header("x-goog-api-key", target.api_key)
            .accept_json()
            .json(generate_body(request)),
        request.timeout,
    )
    .await?;
    let payload = json_body(&response)?;
    // A blocked or truncated candidate has no parts but is still billed; repair sees it empty.
    let parts = payload["candidates"][0]["content"]["parts"].as_array();
    let text = parts
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    let usage = &payload["usageMetadata"];
    // Thinking tokens are billed as output but reported separately.
    let tokens_out = match (
        token_count(&usage["candidatesTokenCount"]),
        token_count(&usage["thoughtsTokenCount"]),
    ) {
        (None, None) => None,
        (visible, thoughts) => Some(visible.unwrap_or(0).saturating_add(thoughts.unwrap_or(0))),
    };
    Ok(ProviderReply {
        text,
        tokens_in: token_count(&usage["promptTokenCount"]),
        tokens_out,
    })
}

pub(crate) fn generate_body(request: &AiRequest) -> Value {
    let parts: Vec<Value> = request
        .parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => json!({ "text": text }),
            Part::Image { mime, data } => json!({
                "inline_data": { "mime_type": mime, "data": Part::base64(data) },
            }),
        })
        .collect();
    let mut generation_config = json!({
        "maxOutputTokens": request.max_tokens,
        "temperature": request.temperature,
    });
    if let Some(schema) = &request.schema {
        generation_config["responseMimeType"] = json!("application/json");
        generation_config["responseJsonSchema"] = schema.schema.clone();
    }
    json!({
        "systemInstruction": { "parts": [{ "text": request.system }] },
        "contents": [{ "role": "user", "parts": parts }],
        "generationConfig": generation_config,
    })
}

pub async fn list_models(target: &ProviderTarget<'_>) -> Result<Vec<ProviderModel>, AiError> {
    let response = send(
        target,
        client::get(endpoint(target, "models"))
            .header("x-goog-api-key", target.api_key)
            .query([("pageSize", "1000")])
            .accept_json(),
        std::time::Duration::from_secs(20),
    )
    .await?;
    let payload = json_body(&response)?;
    let models = payload["models"].as_array().ok_or(AiError::SchemaInvalid)?;
    Ok(models
        .iter()
        .filter_map(|model| {
            let id = model["name"].as_str()?.trim_start_matches("models/").to_string();
            let methods = model["supportedGenerationMethods"].as_array();
            let supports = |method: &str| methods.is_some_and(|m| m.iter().any(|v| v == method));
            let mut capability_hints = Vec::new();
            if supports("generateContent") {
                capability_hints.push(AiCapability::Text);
            }
            if supports("embedContent") {
                capability_hints.push(AiCapability::Embeddings);
            }
            Some(ProviderModel {
                id,
                display_name: model["displayName"].as_str().map(str::to_string),
                capability_hints,
            })
        })
        .collect())
}
