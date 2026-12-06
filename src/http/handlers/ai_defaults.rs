use laravel::auth::Auth;
use laravel::db::{self, Json as DbJson};
use laravel::http::{Json, Request};
use laravel::prelude::Params;
use laravel::str::{self, Uuid};
use serde::Deserialize;
use serde_json::Value;

use crate::http::handlers::ai_settings::{AiAdmin, declared_model_ids, parse_json, settings_payload};
use crate::models::{AiCapability, User};

#[derive(Deserialize)]
pub struct CapabilityParam {
    #[allow(dead_code)]
    slug: String,
    capability: String,
}

#[derive(Deserialize)]
struct UpdateDefaultPayload {
    model_ids: Vec<Uuid>,
}

/// Sets the ordered model chain for a capability. Only enabled models that declare it may be chosen;
/// an empty list clears the default and turns the capability off.
pub async fn update(
    auth: Auth<User>,
    Params(CapabilityParam { capability, .. }): Params<CapabilityParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let admin = AiAdmin::from_request(&auth, &request).await?;
    let Some(capability) = AiCapability::parse(&capability) else {
        laravel::abort!(404, "Unknown AI capability.");
    };
    let payload: UpdateDefaultPayload = parse_json(&request)?;
    if payload.model_ids.len() > 10 {
        laravel::abort!(422, "Choose at most 10 models for a capability.");
    }
    let ws_id = admin.ws_id;
    let name = capability.as_str();

    let payload = admin
        .run(async move || {
            let model_ids = match declared_model_ids(ws_id, capability, &payload.model_ids).await? {
                Ok(ids) => ids,
                Err(_) => laravel::abort!(422, "Only enabled models that declare {capability} can be chosen."),
            };
            if model_ids.is_empty() {
                db::query!("DELETE FROM ai_capability_defaults WHERE workspace_id = {ws_id} AND capability = {name}")
                    .delete()
                    .await?;
            } else {
                let id = str::uuid();
                let model_ids = DbJson(model_ids);
                db::query!(
                    "INSERT INTO ai_capability_defaults (id, workspace_id, capability, model_ids)
                     VALUES ({id}, {ws_id}, {name}, {model_ids})
                     ON CONFLICT (workspace_id, capability)
                     DO UPDATE SET model_ids = EXCLUDED.model_ids, updated_at = now()"
                )
                .insert()
                .await?;
            }
            settings_payload(ws_id).await
        })
        .await?;
    Ok(Json(payload))
}
