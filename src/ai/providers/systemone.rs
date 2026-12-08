use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use typesafe_sdk::wire::{Answer, Question, SystemOneRequest, SystemOneResponse};

use super::{ProviderDecisionReply, ProviderModel, ProviderTarget, endpoint, json_body, send, token_count};
use crate::ai::decision::{DecisionImage, DecisionRequest};
use crate::ai::errors::AiError;
use crate::ai::request::Part;
use crate::http::outbound::validate_outbound_url;
use crate::models::AiCapability;
use laravel::http::client;

const MAX_IMAGES: usize = 16;
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_IMAGE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageTransport {
    /// SubQ's documented extension: a top-level JSON `images` array.
    InlineJson,
    /// The generic System One wire contract: multipart `assets` and `asset-N` parts.
    MultipartAssets,
}

pub(crate) fn validate_base_url(raw: &str, allow_local_dev: bool) -> Result<String, String> {
    let url = raw.trim().trim_end_matches('/');
    if url.is_empty() {
        return Err("Base URL is required for a compatible provider.".to_string());
    }
    validate_outbound_url(url, allow_local_dev).map_err(|err| format!("Base URL is not allowed: {err}"))?;
    canonical_base_url(url)
}

fn canonical_base_url(raw: &str) -> Result<String, String> {
    let url = raw.trim().trim_end_matches('/');
    if url.is_empty() {
        return Err("Base URL is required for a compatible provider.".to_string());
    }
    if url.chars().any(char::is_whitespace) || url.contains('?') || url.contains('#') {
        return Err("Base URL must be a clean HTTPS service root without whitespace, query, or fragment.".to_string());
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("Base URL must include scheme (https://).".to_string());
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err("Base URL must use https://.".to_string());
    }
    let path = rest.find('/').map(|index| &rest[index..]).unwrap_or_default();
    if !path.is_empty()
        && path
            .strip_prefix('/')
            .unwrap_or_default()
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err("Base URL path must not contain empty, `.`, or `..` segments.".to_string());
    }

    let canonical = url.strip_suffix("/v1").unwrap_or(url).to_string();
    if canonical.ends_with("/v1") {
        return Err("Base URL must not duplicate the terminal `/v1` segment.".to_string());
    }
    Ok(canonical)
}

fn systemone_endpoint(target: &ProviderTarget<'_>, path: &str) -> Result<String, AiError> {
    if target.kind != crate::models::AiProviderKind::SystemOneCompatible {
        return Ok(endpoint(target, path));
    }
    let base = canonical_base_url(target.base_url).map_err(AiError::BlockedUrl)?;
    Ok(format!(
        "{}/v1/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    ))
}

pub async fn decide(target: &ProviderTarget<'_>, request: &DecisionRequest) -> Result<ProviderDecisionReply, AiError> {
    decide_with_transport(target, request, ImageTransport::MultipartAssets).await
}

pub async fn decide_inline_images(
    target: &ProviderTarget<'_>,
    request: &DecisionRequest,
) -> Result<ProviderDecisionReply, AiError> {
    decide_with_transport(target, request, ImageTransport::InlineJson).await
}

async fn decide_with_transport(
    target: &ProviderTarget<'_>,
    request: &DecisionRequest,
    transport: ImageTransport,
) -> Result<ProviderDecisionReply, AiError> {
    validate(target, request, transport)?;
    let endpoint = systemone_endpoint(target, "systemone")?;
    let mut body = SystemOneRequest {
        state: request.state.clone(),
        model: Some(target.model_id.to_string()),
        questions: typesafe_sdk::questions(request.questions.iter().cloned()),
        extra: Map::new(),
    };

    let pending = match transport {
        ImageTransport::InlineJson => {
            if !request.images.is_empty() {
                body.extra.insert(
                    "images".to_string(),
                    Value::Array(
                        request
                            .images
                            .iter()
                            .map(|image| {
                                json!({
                                    "mediaType": image.mime,
                                    "base64": Part::base64(&image.data),
                                })
                            })
                            .collect(),
                    ),
                );
            }
            let body = serde_json::to_value(&body).map_err(|_| AiError::SchemaInvalid)?;
            client::post(endpoint.clone())
                .token(target.api_key)
                .accept_json()
                .json(body)
        }
        ImageTransport::MultipartAssets if request.images.is_empty() => {
            let body = serde_json::to_value(&body).map_err(|_| AiError::SchemaInvalid)?;
            client::post(endpoint.clone())
                .token(target.api_key)
                .accept_json()
                .json(body)
        }
        ImageTransport::MultipartAssets => {
            let unencoded = serde_json::to_string(&body).map_err(|_| AiError::SchemaInvalid)?;
            if request.images.iter().any(|image| !unencoded.contains(&image.reference)) {
                return Err(AiError::Unsupported);
            }

            let assets = request
                .images
                .iter()
                .enumerate()
                .map(|(index, image)| {
                    (
                        image.reference.clone(),
                        json!({ "type": "image", "part": format!("asset-{index}") }),
                    )
                })
                .collect();
            body.extra.insert("assets".to_string(), assets);
            let json = serde_json::to_vec(&body).map_err(|_| AiError::SchemaInvalid)?;
            let (content_type, bytes) = multipart_body(&json, &request.images);
            client::post(endpoint.clone())
                .token(target.api_key)
                .accept_json()
                .body(bytes, content_type)
        }
    };

    let response = send(target, pending, request.timeout).await?;
    let payload = json_body(&response)?;
    let tokens_in = token_count(&payload["usage"]["input_tokens"]);
    let tokens_out = token_count(&payload["usage"]["output_tokens"]);
    let response = serde_json::from_value::<SystemOneResponse>(payload).map_err(|_| AiError::SchemaInvalid)?;
    Ok(ProviderDecisionReply {
        response,
        tokens_in,
        tokens_out,
    })
}

pub(crate) fn answers_match(request: &DecisionRequest, response: &SystemOneResponse) -> bool {
    request.questions.iter().all(|(name, question)| {
        let Some(answer) = response.answers.get(name) else {
            return false;
        };
        match (question, answer) {
            (_, Answer::Refusal(_)) => true,
            (Question::Noul { .. }, Answer::Noul(answer)) => unit_interval(answer.noul),
            (Question::Choice { criteria, .. }, Answer::Choice(answer)) => {
                criteria.contains_key(&answer.choice)
                    && unit_interval(answer.confidence)
                    && answer.probabilities.len() == criteria.len()
                    && criteria.keys().all(|label| {
                        answer
                            .probabilities
                            .get(label)
                            .is_some_and(|probability| unit_interval(*probability))
                    })
            }
            (Question::Score { criteria, .. }, Answer::Score(answer)) => {
                let len = criteria.len();
                let max_score = len.saturating_sub(1) as f64;
                answer.score.is_finite()
                    && (0.0..=max_score).contains(&answer.score)
                    && unit_interval(answer.confidence)
                    && answer.legend.len() == len
                    && answer.probabilities.len() == len
                    && (0..len).all(|index| {
                        let index = index as u32;
                        answer.legend.get(&index) == criteria.get(index as usize)
                            && answer
                                .probabilities
                                .get(&index)
                                .is_some_and(|probability| unit_interval(*probability))
                    })
            }
            (Question::Box { .. }, Answer::Box(answer)) => {
                let coordinates = &answer.box_;
                unit_interval(coordinates.top)
                    && unit_interval(coordinates.bottom)
                    && unit_interval(coordinates.left)
                    && unit_interval(coordinates.right)
                    && coordinates.top <= coordinates.bottom
                    && coordinates.left <= coordinates.right
                    && answer.confidence.is_none_or(unit_interval)
            }
            (Question::Raw(_), _) => true,
            _ => false,
        }
    })
}

fn unit_interval(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

fn multipart_body(json: &[u8], images: &[DecisionImage]) -> (String, Vec<u8>) {
    let mut boundary = laravel::str::uuid().simple().to_string();
    while json.windows(boundary.len()).any(|window| window == boundary.as_bytes())
        || images.iter().any(|image| {
            image
                .data
                .windows(boundary.len())
                .any(|window| window == boundary.as_bytes())
        })
    {
        boundary = laravel::str::uuid().simple().to_string();
    }
    let mut body = Vec::new();
    write_part(&mut body, &boundary, "request", None, "application/json", json);
    for (index, image) in images.iter().enumerate() {
        let name = format!("asset-{index}");
        write_part(&mut body, &boundary, &name, Some(&name), &image.mime, &image.data);
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn write_part(body: &mut Vec<u8>, boundary: &str, name: &str, filename: Option<&str>, content_type: &str, data: &[u8]) {
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"").as_bytes());
    if let Some(filename) = filename {
        body.extend_from_slice(format!("; filename=\"{filename}\"").as_bytes());
    }
    body.extend_from_slice(format!("\r\nContent-Type: {content_type}\r\n\r\n").as_bytes());
    body.extend_from_slice(data);
    body.extend_from_slice(b"\r\n");
}

fn valid_question(question: &Question) -> bool {
    match question {
        Question::Choice { criteria, .. } => !criteria.is_empty(),
        Question::Score { criteria, .. } => !criteria.is_empty(),
        Question::Noul { instructions, criteria } => {
            instructions.is_some()
                || criteria
                    .as_ref()
                    .is_some_and(|criteria| criteria.true_meaning.is_some() || criteria.false_meaning.is_some())
        }
        Question::Raw(map) => valid_raw_question(map),
        _ => true,
    }
}

fn valid_raw_question(map: &Map<String, Value>) -> bool {
    let Some(type_name) = map.get("type").and_then(Value::as_str).filter(|text| !text.is_empty()) else {
        return false;
    };
    let criteria = map.get("criteria").unwrap_or(&Value::Null);
    match type_name {
        "choice" | "score" => !json_falsy(criteria),
        "noul" => {
            let meanings = match criteria {
                Value::Null => None,
                Value::Object(meanings) => Some(meanings),
                _ => return false,
            };
            let described = meanings.is_some_and(|meanings| meanings.values().any(|value| !value.is_null()));
            !map.get("instructions").unwrap_or(&Value::Null).is_null() || described
        }
        _ => true,
    }
}

fn json_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
    }
}

fn is_box_question(question: &Question) -> bool {
    match question {
        Question::Box { .. } => true,
        Question::Raw(map) => map.get("type").and_then(Value::as_str) == Some("box"),
        _ => false,
    }
}

fn validate(target: &ProviderTarget<'_>, request: &DecisionRequest, transport: ImageTransport) -> Result<(), AiError> {
    if request.questions.is_empty() || request.questions.len() > 256 {
        return Err(AiError::Unsupported);
    }
    let has_box_question = request.questions.iter().any(|(_, question)| is_box_question(question));
    if has_box_question && request.images.is_empty() {
        return Err(AiError::Unsupported);
    }
    // Live SubQ accepts typed image decisions, but its `/systemone` schema rejects box questions
    // even though the generic typesafe wire includes them.
    if target.kind == crate::models::AiProviderKind::SubQ && has_box_question {
        return Err(AiError::Unsupported);
    }
    let mut question_names = BTreeSet::new();
    if request.questions.iter().any(|(name, question)| {
        name.is_empty() || name.chars().count() > 100 || !question_names.insert(name) || !valid_question(question)
    }) {
        return Err(AiError::Unsupported);
    }

    let mut references = BTreeSet::new();
    let invalid_image = request.images.iter().any(|image| {
        image.data.is_empty()
            || image.data.len() > MAX_IMAGE_BYTES
            || !matches!(image.mime.as_str(), "image/png" | "image/jpeg" | "image/webp")
            || (transport == ImageTransport::MultipartAssets
                && (image.reference.trim().is_empty()
                    || image.reference.chars().count() > 200
                    || !references.insert(image.reference.clone())))
    });
    if request.images.len() > MAX_IMAGES
        || invalid_image
        || request.images.iter().map(|image| image.data.len()).sum::<usize>() > MAX_TOTAL_IMAGE_BYTES
    {
        return Err(AiError::Unsupported);
    }
    Ok(())
}

pub async fn list_models(target: &ProviderTarget<'_>) -> Result<Vec<ProviderModel>, AiError> {
    let endpoint = systemone_endpoint(target, "models")?;
    let response = send(
        target,
        client::get(endpoint).token(target.api_key).accept_json(),
        std::time::Duration::from_secs(20),
    )
    .await?;
    let payload = json_body(&response)?;
    if let Some(models) = payload["data"].as_array() {
        return Ok(models
            .iter()
            .filter_map(|model| {
                Some(ProviderModel {
                    id: model["id"].as_str()?.to_string(),
                    display_name: model["name"].as_str().map(str::to_string),
                    capability_hints: vec![AiCapability::Decision],
                })
            })
            .collect());
    }
    if let Some(models) = payload["models"].as_array() {
        return Ok(models
            .iter()
            .filter_map(|model| {
                Some(ProviderModel {
                    id: model["name"].as_str()?.to_string(),
                    display_name: model["description"].as_str().map(str::to_string),
                    capability_hints: vec![AiCapability::Decision],
                })
            })
            .collect());
    }
    Err(AiError::SchemaInvalid)
}
