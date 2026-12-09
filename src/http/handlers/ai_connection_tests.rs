use laravel::auth::Auth;
use laravel::db;
use laravel::http::{Json, Request};
use laravel::prelude::Params;
use serde_json::{Value, json};

use crate::ai::AiError;
use crate::ai::providers::{self, ProviderTarget};
use crate::http::handlers::ai_connections::{AiResourceParam, find_connection};
use crate::http::handlers::ai_settings::AiAdmin;
use crate::models::User;

/// Tests a connection by listing the provider's models, and records whether the key works.
pub async fn store(
    auth: Auth<User>,
    Params(AiResourceParam { id, .. }): Params<AiResourceParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let admin = AiAdmin::from_request(&auth, &request).await?;
    admin.throttle_provider_calls().await?;
    let ws_id = admin.ws_id;
    let connection = admin.run(async move || find_connection(ws_id, id).await).await?;
    let Some(kind) = connection.provider_kind() else {
        laravel::abort!(422, "Unknown provider kind.");
    };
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
        model_id: "",
        supports_json_schema: connection.supports_json_schema,
        max_http_attempts: 3,
    };
    let result = providers::list_models(&target).await;

    let status = match &result {
        Ok(_) => Some("ok"),
        Err(AiError::Auth) => Some("invalid"),
        Err(AiError::Unreachable | AiError::Timeout | AiError::BlockedUrl(_)) => Some("unreachable"),
        Err(_) => None,
    };
    if let Some(status) = status {
        admin
            .run(async move || {
                db::query!(
                    "UPDATE ai_connections
                     SET status = {status}, last_tested_at = now(), updated_at = now()
                     WHERE workspace_id = {ws_id} AND id = {id}"
                )
                .update()
                .await?;
                Ok(())
            })
            .await?;
    }

    Ok(Json(match result {
        Ok(models) => json!({
            "ok": true,
            "status": "ok",
            "models": models
                .into_iter()
                .map(|model| json!({
                    "id": model.id,
                    "display_name": model.display_name,
                    "capability_hints": model.capability_hints,
                }))
                .collect::<Vec<_>>(),
        }),
        Err(error) => json!({
            "ok": false,
            "status": status.unwrap_or(connection.status.as_str()),
            "error": error.class(),
            "models": [],
        }),
    }))
}
