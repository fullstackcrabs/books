use serde_json::{Value, json};

use super::{ProviderModel, ProviderReply, ProviderTarget, endpoint, json_body, send, token_count};
use crate::ai::errors::AiError;
use crate::ai::request::{AiRequest, Part};
use laravel::http::client;

const API_VERSION: &str = "2023-06-01";
const STRUCTURED_TOOL: &str = "emit_result";

pub async fn complete(target: &ProviderTarget<'_>, request: &AiRequest) -> Result<ProviderReply, AiError> {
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
    Ok(ProviderReply {
        text,
        tokens_in: token_count(&payload["usage"]["input_tokens"]),
        tokens_out: token_count(&payload["usage"]["output_tokens"]),
    })
}

pub(crate) fn messages_body(model_id: &str, request: &AiRequest) -> Value {
    let content: Vec<Value> = request
        .parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => json!({ "type": "text", "text": text }),
            Part::Image { mime, data } => json!({
                "type": "image",
                "source": { "type": "base64", "media_type": mime, "data": Part::base64(data) },
            }),
        })
        .collect();
    let mut body = json!({
        "model": model_id,
        "system": request.system,
        "max_tokens": request.max_tokens,
        "temperature": request.temperature,
        "messages": [{ "role": "user", "content": content }],
    });
    if let Some(schema) = &request.schema {
        body["tools"] = json!([{
            "name": STRUCTURED_TOOL,
            "description": format!("Return the {} result.", schema.name),
            "input_schema": schema.schema,
        }]);
        body["tool_choice"] = json!({ "type": "tool", "name": STRUCTURED_TOOL });
    }
    body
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
