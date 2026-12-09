use std::time::Instant;

use laravel::auth::Auth;
use laravel::db;
use laravel::http::{Json, Request};
use laravel::prelude::Params;
use laravel::str;
use serde::Deserialize;
use serde_json::{Value, json};

use typesafe_sdk::Question;

use crate::ai::providers::{self, ProviderTarget};
use crate::ai::{AiError, AiRequest, DecisionRequest, parse_json as parse_reply, usage};
use crate::http::handlers::ai_connections::{AiResourceParam, find_connection};
use crate::http::handlers::ai_models::find_model;
use crate::http::handlers::ai_settings::{AiAdmin, parse_json, settings_payload};
use crate::models::{AiCapability, AiProviderKind, User};

const VISION_IMAGE: &[u8] = include_bytes!("../../../resources/ai/vision-check.png");
const VISION_CODE: &str = "K7P3Q";
const VISION_AMOUNTS: [&str; 3] = ["18500.00", "2199.00", "45000.00"];
const DECISION_EXAMPLES: [(&str, &str); 3] = [
    ("Meralco electricity bill for November", "utilities"),
    ("Grab ride to client meeting in Makati", "transport"),
    ("November staff salaries", "payroll"),
];

#[derive(Deserialize)]
struct VerifyPayload {
    capability: String,
}

/// A small fixed check that shows a model can really do what the user declared for it.
struct Check {
    request: AiRequest,
    passes: Box<dyn Fn(&str) -> bool + Send>,
}

fn check_for(capability: AiCapability) -> Option<Check> {
    let system = "You are a capability check for an accounting app. Reply only with JSON matching the schema.";
    match capability {
        AiCapability::Text => {
            let code = str::uuid().to_string()[..8].to_uppercase();
            let request = AiRequest::new(system)
                .text(format!("Return this exact code in the `code` field: {code}"))
                .schema(
                    "text_check",
                    json!({
                        "type": "object",
                        "properties": { "code": { "type": "string" } },
                        "required": ["code"],
                        "additionalProperties": false
                    }),
                );
            Some(Check {
                request,
                passes: Box::new(move |reply| {
                    parse_reply::<Value>(reply)
                        .and_then(|value| value["code"].as_str().map(|got| got.trim().eq_ignore_ascii_case(&code)))
                        .unwrap_or(false)
                }),
            })
        }
        AiCapability::Vision => {
            let request = AiRequest::new(system)
                .text("Read the image. Return the check code and every table row's description and amount.")
                .image("image/png", VISION_IMAGE.to_vec())
                .schema(
                    "vision_check",
                    json!({
                        "type": "object",
                        "properties": {
                            "code": { "type": "string" },
                            "rows": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "description": { "type": "string" },
                                        "amount": { "type": "string" }
                                    },
                                    "required": ["description", "amount"],
                                    "additionalProperties": false
                                }
                            }
                        },
                        "required": ["code", "rows"],
                        "additionalProperties": false
                    }),
                );
            Some(Check {
                request,
                passes: Box::new(|reply| {
                    let Some(value) = parse_reply::<Value>(reply) else {
                        return false;
                    };
                    let code_ok = value["code"]
                        .as_str()
                        .is_some_and(|got| got.trim().eq_ignore_ascii_case(VISION_CODE));
                    let amounts: Vec<String> = value["rows"]
                        .as_array()
                        .map(|rows| {
                            rows.iter()
                                .filter_map(|row| row["amount"].as_str())
                                .map(normalize_amount)
                                .collect()
                        })
                        .unwrap_or_default();
                    code_ok && amounts == VISION_AMOUNTS
                }),
            })
        }
        AiCapability::Decision => {
            let items: Vec<String> = DECISION_EXAMPLES
                .iter()
                .enumerate()
                .map(|(index, (description, _))| format!("{}. {description}", index + 1))
                .collect();
            let request = AiRequest::new(system)
                .text(format!(
                    "Classify each transaction as one of: utilities, transport, payroll, rent. \
                     Return the labels in order.\n{}",
                    items.join("\n")
                ))
                .schema(
                    "decision_check",
                    json!({
                        "type": "object",
                        "properties": {
                            "labels": {
                                "type": "array",
                                "items": { "type": "string", "enum": ["utilities", "transport", "payroll", "rent"] }
                            }
                        },
                        "required": ["labels"],
                        "additionalProperties": false
                    }),
                );
            Some(Check {
                request,
                passes: Box::new(|reply| {
                    let expected: Vec<&str> = DECISION_EXAMPLES.iter().map(|(_, label)| *label).collect();
                    parse_reply::<Value>(reply)
                        .and_then(|value| {
                            value["labels"].as_array().map(|labels| {
                                labels
                                    .iter()
                                    .map(|label| label.as_str().unwrap_or_default().trim().to_lowercase())
                                    .collect::<Vec<_>>()
                                    == expected
                            })
                        })
                        .unwrap_or(false)
                }),
            })
        }
        AiCapability::ImageGeneration | AiCapability::Embeddings => None,
    }
}

fn normalize_amount(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
    match digits.parse::<f64>() {
        Ok(value) => format!("{value:.2}"),
        Err(_) => digits,
    }
}

fn uses_native_decisions(kind: AiProviderKind, model_id: &str) -> bool {
    kind == AiProviderKind::SystemOneCompatible || (kind == AiProviderKind::SubQ && model_id.starts_with("subq-snap"))
}

fn native_decision_check() -> DecisionRequest {
    let criteria = [
        ("utilities", None),
        ("transport", None),
        ("payroll", None),
        ("rent", None),
    ];
    let state = DECISION_EXAMPLES
        .iter()
        .map(|(description, _)| json!({ "description": description }))
        .collect::<Vec<Value>>();
    let mut request = DecisionRequest::new(state).timeout(std::time::Duration::from_secs(30));
    for (index, (description, _)) in DECISION_EXAMPLES.iter().enumerate() {
        request = request.question(
            format!("transaction_{}", index + 1),
            Question::choice(
                format!("Classify this business transaction: {description}"),
                criteria.clone(),
            ),
        );
    }
    request
}

fn native_decision_passes(response: &typesafe_sdk::SystemOneResponse) -> bool {
    DECISION_EXAMPLES.iter().enumerate().all(|(index, (_, expected))| {
        response
            .choice(&format!("transaction_{}", index + 1))
            .is_ok_and(|answer| answer.choice == *expected)
    })
}

pub async fn store(
    auth: Auth<User>,
    Params(AiResourceParam { id, .. }): Params<AiResourceParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let admin = AiAdmin::from_request(&auth, &request).await?;
    admin.throttle_provider_calls().await?;
    let payload: VerifyPayload = parse_json(&request)?;
    let Some(capability) = AiCapability::parse(&payload.capability) else {
        laravel::abort!(422, "Unknown capability.");
    };
    let ws_id = admin.ws_id;
    let (model, connection) = admin
        .run(async move || {
            let model = find_model(ws_id, id).await?;
            let connection = find_connection(ws_id, model.connection_id).await?;
            Ok((model, connection))
        })
        .await?;
    if !model.declares(capability) {
        laravel::abort!(422, "Declare {capability} on this model before verifying it.");
    }
    let Some(check) = check_for(capability) else {
        laravel::abort!(422, "{capability} can't be verified yet.");
    };
    let Some(kind) = connection.provider_kind() else {
        laravel::abort!(422, "Unknown provider kind.");
    };

    let task = format!("verify_{capability}");
    let invocation = |error, tokens_in: Option<i32>, tokens_out: Option<i32>, latency_ms| usage::Invocation {
        workspace_id: ws_id,
        user_id: Some(admin.user_id),
        task: &task,
        capability: capability.as_str(),
        connection_id: Some(connection.id),
        model_id: Some(model.id),
        error,
        tokens_in,
        tokens_out,
        latency_ms,
    };
    let outcome: Result<bool, AiError> = match usage::ensure_within_budget(ws_id).await? {
        Err(error) => {
            usage::record(invocation(Some(&error), None, None, 0)).await?;
            Err(error)
        }
        Ok(()) => {
            let api_key = connection.api_key()?;
            let base_url = connection
                .base_url
                .clone()
                .or_else(|| kind.default_base_url().map(str::to_string))
                .unwrap_or_default();
            let target = ProviderTarget {
                kind,
                base_url: &base_url,
                api_key: &api_key,
                model_id: &model.model_id,
                supports_json_schema: connection.supports_json_schema,
                max_http_attempts: 3,
            };
            let started = Instant::now();
            if capability == AiCapability::Decision && uses_native_decisions(kind, &model.model_id) {
                let request = native_decision_check();
                let reply = providers::decide(&target, &request).await;
                let latency = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);
                let tokens_in = reply.as_ref().ok().and_then(|reply| reply.tokens_in);
                let tokens_out = reply.as_ref().ok().and_then(|reply| reply.tokens_out);
                usage::record(invocation(reply.as_ref().err(), tokens_in, tokens_out, latency)).await?;
                reply.map(|reply| native_decision_passes(&reply.response))
            } else {
                let reply = providers::complete(&target, &check.request).await;
                let latency = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);
                let tokens_in = reply.as_ref().ok().and_then(|reply| reply.tokens_in);
                let tokens_out = reply.as_ref().ok().and_then(|reply| reply.tokens_out);
                usage::record(invocation(reply.as_ref().err(), tokens_in, tokens_out, latency)).await?;
                reply.map(|reply| (check.passes)(&reply.text))
            }
        }
    };

    let passed = matches!(outcome, Ok(true));
    // Only a check the model answered, or plainly could not handle, changes its badge; budget
    // refusals and transient provider failures leave the earlier result standing.
    let settled = matches!(outcome, Ok(_) | Err(AiError::SchemaInvalid | AiError::Unsupported));
    let checked_base_url = connection.base_url.clone();
    let name = capability.as_str().to_string();
    let mut payload = admin
        .run(async move || {
            if settled {
                db::query!(
                    "UPDATE ai_models
                     SET verified_capabilities = CASE WHEN {passed}
                             THEN (verified_capabilities - {name}::text) || jsonb_build_array({name}::text)
                             ELSE verified_capabilities - {name}::text END,
                         updated_at = now()
                     WHERE workspace_id = {ws_id} AND id = {id}
                       AND EXISTS (
                           SELECT 1 FROM ai_connections c
                           WHERE c.id = ai_models.connection_id
                             AND c.base_url IS NOT DISTINCT FROM {checked_base_url}::text
                       )"
                )
                .update()
                .await?;
            }
            settings_payload(ws_id).await
        })
        .await?;
    payload["verification"] = json!({
        "model_id": id,
        "capability": capability.as_str(),
        "passed": passed,
        "error": outcome.err().map(|error| error.class()).or((!passed).then_some("wrong_answer")),
    });
    Ok(Json(payload))
}
