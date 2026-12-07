use laravel::auth::{Auth, Authorizable};
use laravel::http::{Json, Request, StatusCode};
use laravel::prelude::Params;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::handlers::workspaces::current_workspace;
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;
use crate::webhooks::{
    CreateWebhookEndpointInput, DEFAULT_REPLAY_WINDOW_SECS, WebhookService, WorkspaceApiTokenService,
    canonicalize_api_token_scopes, verify_signature,
};

#[derive(Deserialize)]
pub struct WorkspaceIdParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Deserialize)]
pub struct WorkspaceDeliveryParam {
    #[allow(dead_code)]
    slug: String,
    #[allow(dead_code)]
    id: Uuid,
    delivery_id: Uuid,
}

#[derive(Deserialize)]
pub struct InboundProviderParam {
    provider: String,
}

#[derive(Deserialize)]
struct CreateEndpointPayload {
    url: String,
    #[serde(default)]
    description: Option<String>,
    events: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateEndpointPayload {
    is_active: bool,
}

#[derive(Deserialize)]
struct CreateApiTokenPayload {
    name: String,
    #[serde(default)]
    scopes: Vec<String>,
}

#[derive(Deserialize)]
struct InboundWebhookEnvelope {
    event_id: String,
    event_type: String,
    #[serde(default)]
    workspace_id: Option<Uuid>,
    #[serde(default)]
    data: Value,
}

fn parse_json<T: serde::de::DeserializeOwned>(request: &Request) -> laravel::Result<T> {
    crate::http::json::parse_json(request)
}

fn map_domain_err<T>(res: laravel::Result<T>) -> laravel::Result<T> {
    match res {
        Ok(v) => Ok(v),
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("not found") || msg.contains("Not found") {
                laravel::abort!(404, "{msg}");
            }
            laravel::abort!(422, "{msg}");
        }
    }
}

pub async fn index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_webhooks, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let endpoints = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        WebhookService::list_endpoints(ws_id).await
    })
    .await?;

    Ok(Json(json!({ "webhooks": endpoints })))
}

pub async fn store(auth: Auth<User>, request: Request) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_webhooks, &current.workspace)
        .await?;
    let payload: CreateEndpointPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let input = CreateWebhookEndpointInput {
        url: payload.url,
        description: payload.description,
        events: payload.events,
    };

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        WebhookService::create_endpoint(ws_id, input).await
    })
    .await;

    let created = map_domain_err(res)?;
    Ok((StatusCode::CREATED, Json(json!(created))))
}

pub async fn update(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_webhooks, &current.workspace)
        .await?;
    let payload: UpdateEndpointPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let is_active = payload.is_active;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        WebhookService::set_endpoint_active(ws_id, id, is_active).await
    })
    .await;

    let updated = map_domain_err(res)?;
    Ok(Json(json!({ "endpoint": updated })))
}

pub async fn destroy(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_webhooks, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        WebhookService::delete_endpoint(ws_id, id).await
    })
    .await;

    let updated = map_domain_err(res)?;
    Ok(Json(json!({ "endpoint": updated })))
}

pub async fn deliveries(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_webhooks, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let rows = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        WebhookService::list_deliveries(ws_id, Some(id)).await
    })
    .await?;

    Ok(Json(json!({ "deliveries": rows })))
}

pub async fn replay(
    auth: Auth<User>,
    Params(WorkspaceDeliveryParam { id, delivery_id, .. }): Params<WorkspaceDeliveryParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_webhooks, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        WebhookService::replay_delivery(ws_id, id, delivery_id).await
    })
    .await;

    let delivery = map_domain_err(res)?;
    Ok(Json(json!({ "delivery": delivery })))
}

pub async fn tokens_index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_settings, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let tokens = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        WorkspaceApiTokenService::list(ws_id).await
    })
    .await?;

    Ok(Json(json!({ "api_tokens": tokens })))
}

pub async fn tokens_store(auth: Auth<User>, request: Request) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_settings, &current.workspace)
        .await?;
    let payload: CreateApiTokenPayload = parse_json(&request)?;
    let scopes = match canonicalize_api_token_scopes(payload.scopes) {
        Ok(scopes) => scopes,
        Err(message) => {
            let scope_error = message.clone();
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "message": message,
                    "errors": { "scopes": [scope_error] },
                })),
            ));
        }
    };

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        WorkspaceApiTokenService::create(ws_id, actor_id, &payload.name, scopes).await
    })
    .await;

    let created = map_domain_err(res)?;
    Ok((StatusCode::CREATED, Json(json!(created))))
}

pub async fn tokens_revoke(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_settings, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        WorkspaceApiTokenService::revoke(ws_id, id).await
    })
    .await;

    let revoked = map_domain_err(res)?;
    Ok(Json(json!({ "api_token": revoked })))
}

/// CSRF-exempt verified inbound webhook gateway (`POST /webhooks/inbound/{provider}`).
/// Verifies HMAC-SHA256 (`X-Books-Signature`) + 5-minute replay window against the
/// provider's configured secret (`BOOKS_INBOUND_WEBHOOK_SECRET`), deduplicates by
/// `(provider, event_id)`, enqueues `ProcessInboundWebhookJob`, and returns `202 Accepted`.
/// The content type is intentionally unrestricted because the signature authenticates the exact
/// raw body bytes; JSON syntax errors are 400 while valid JSON with an invalid envelope is 422.
pub async fn inbound(
    Params(InboundProviderParam { provider }): Params<InboundProviderParam>,
    headers: laravel::http::HeaderMap,
    raw_body: String,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let secret = std::env::var("BOOKS_INBOUND_WEBHOOK_SECRET").unwrap_or_default();
    if secret.is_empty() {
        laravel::abort!(503, "Inbound webhook signing secret is not configured");
    }

    let Some(signature) = headers.get("x-books-signature").and_then(|v| v.to_str().ok()) else {
        laravel::abort!(401, "Missing X-Books-Signature header");
    };

    let now_unix = Timestamp::now().as_second();

    if let Err(err) = verify_signature(&secret, signature, &raw_body, now_unix, DEFAULT_REPLAY_WINDOW_SECS) {
        laravel::abort!(401, "{err}");
    }

    let envelope: InboundWebhookEnvelope = match serde_json::from_str(&raw_body) {
        Ok(e) => e,
        Err(e) if e.is_syntax() || e.is_eof() => laravel::abort!(400, "Malformed inbound webhook JSON: {e}"),
        Err(e) => laravel::abort!(422, "Invalid inbound webhook envelope: {e}"),
    };

    let (event_id, deduplicated) = map_domain_err(
        WebhookService::accept_inbound(
            &provider,
            &envelope.event_id,
            &envelope.event_type,
            envelope.workspace_id,
            envelope.data,
        )
        .await,
    )?;

    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "inbound_event_id": event_id,
            "deduplicated": deduplicated,
        })),
    ))
}
