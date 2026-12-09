use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::prelude::{Params, Query};
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props};
use crate::http::json::parse_json;
use crate::ingestion::manual_csv::{ManualCsvStagingService, ManualCsvUploadInput};
use crate::models::{IngestionEnvelope, IngestionEvent, IngestionItem, User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct UploadManualCsvPayload {
    pub ingestion_idempotency_key: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub csv_content: Option<String>,
    #[serde(default)]
    pub csv_content_base64: Option<String>,
    #[serde(default)]
    pub financial_account_id: Option<Uuid>,
    #[serde(default)]
    pub date_format: Option<String>,
    #[serde(default = "default_positive_is_inflow")]
    pub positive_is_inflow: bool,
}

fn default_positive_is_inflow() -> bool {
    true
}

#[laravel::query]
pub struct IngestionListQuery {
    #[serde(default)]
    pub envelope_id: Option<Uuid>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Deserialize)]
pub struct WorkspaceIngestionParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Serialize, db::FromRow)]
struct ArtifactSummary {
    id: Uuid,
    artifact_kind: String,
    storage_backend: String,
    sha256: String,
    content_type: String,
    byte_size: i64,
    page_index: Option<i32>,
    renderer_name: Option<String>,
    renderer_version: Option<String>,
    normalized_transform: Option<Value>,
    retention_state: String,
    expires_at: Option<Timestamp>,
    purged_at: Option<Timestamp>,
    created_at: Timestamp,
}

pub async fn review_transactions_page(
    auth: Auth<User>,
    inertia: Inertia,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let (workspace, realtime) = shared_workspace_props(&current);

    Ok(inertia
        .render(
            "Review/Transactions",
            props! {
                workspace => workspace,
                realtime => realtime,
                can_upload => current.role.can_draft_journals(),
            },
        )
        .into_response())
}

pub async fn store_upload(auth: Auth<User>, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: UploadManualCsvPayload = parse_json(&request)?;

    let csv_bytes = match (payload.csv_content, payload.csv_content_base64) {
        (Some(_), Some(_)) => laravel::abort!(422, "Use either csv_content or csv_content_base64, not both"),
        (Some(content), None) => content.into_bytes(),
        (None, Some(encoded)) => match BASE64.decode(encoded.as_bytes()) {
            Ok(bytes) => bytes,
            Err(_) => laravel::abort!(422, "csv_content_base64 is not valid base64"),
        },
        (None, None) => laravel::abort!(422, "csv_content is required"),
    };
    if csv_bytes.is_empty() {
        laravel::abort!(422, "csv_content cannot be empty");
    }

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = ManualCsvUploadInput {
        workspace_id: ws_id,
        filename: payload.filename,
        csv_bytes,
        ingestion_idempotency_key: payload.ingestion_idempotency_key,
        financial_account_id: payload.financial_account_id,
        date_format: payload.date_format.unwrap_or_else(|| "YYYY-MM-DD".to_string()),
        positive_is_inflow: payload.positive_is_inflow,
    };

    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        let correlation_id = str::uuid();
        ManualCsvStagingService::stage_upload(input, crate::ingestion::IngestionActor::user(actor_id, correlation_id))
            .await
    })
    .await;

    match result {
        Ok(upload) => {
            let status = if upload.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "upload": upload }))).into_response())
        }
        Err(err) if err.status() == StatusCode::CONFLICT => Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "code": "manual_csv_idempotency_conflict",
                "message": err.to_string(),
            })),
        )
            .into_response()),
        Err(err) if err.status() == StatusCode::UNPROCESSABLE_ENTITY => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
        Err(err) => Err(err),
    }
}

pub async fn envelopes_index(
    auth: Auth<User>,
    Query(query): Query<IngestionListQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let limit = query.limit.unwrap_or(100).clamp(1, 200);
    let envelopes = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let envelopes: Vec<IngestionEnvelope> = db::query!(
            "SELECT * FROM ingestion_envelopes
             WHERE workspace_id = {ws_id}
             ORDER BY created_at DESC, id DESC
             LIMIT {limit}"
        )
        .select_as()
        .await?;
        Ok(envelopes)
    })
    .await?;

    Ok(Json(json!({ "envelopes": envelopes })))
}

pub async fn envelopes_show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceIngestionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let envelope_id = params.id;
    let result = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let envelope: Option<IngestionEnvelope> = db::query!(
            "SELECT * FROM ingestion_envelopes
             WHERE workspace_id = {ws_id} AND id = {envelope_id}"
        )
        .select_one_as()
        .await?;
        let Some(envelope) = envelope else {
            return Ok(None);
        };
        let artifacts: Vec<ArtifactSummary> = db::query!(
            "SELECT id, artifact_kind, storage_backend, sha256, content_type, byte_size, page_index,
                    renderer_name, renderer_version, normalized_transform, retention_state, expires_at, purged_at, created_at
             FROM ingestion_artifacts
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
             ORDER BY created_at ASC, id ASC"
        )
        .select_as()
        .await?;
        let events: Vec<IngestionEvent> = db::query!(
            "SELECT * FROM ingestion_events
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
             ORDER BY created_at ASC, id ASC
             LIMIT 200"
        )
        .select_as()
        .await?;
        let item_count: i64 = db::query!(
            "SELECT COUNT(*) FROM ingestion_items
             WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        Ok(Some((envelope, artifacts, events, item_count)))
    })
    .await?;

    let Some((envelope, artifacts, events, item_count)) = result else {
        laravel::abort!(404, "Ingestion envelope not found");
    };
    Ok(Json(json!({
        "envelope": envelope,
        "artifacts": artifacts,
        "events": events,
        "item_count": item_count,
    })))
}

pub async fn items_index(
    auth: Auth<User>,
    Query(query): Query<IngestionListQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let limit = query.limit.unwrap_or(200).clamp(1, 500);
    let items = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let items: Vec<IngestionItem> = if let Some(envelope_id) = query.envelope_id {
            db::query!(
                "SELECT * FROM ingestion_items
                 WHERE workspace_id = {ws_id} AND envelope_id = {envelope_id}
                 ORDER BY row_index ASC, id ASC
                 LIMIT {limit}"
            )
            .select_as()
            .await?
        } else {
            db::query!(
                "SELECT * FROM ingestion_items
                 WHERE workspace_id = {ws_id}
                 ORDER BY created_at DESC, id DESC
                 LIMIT {limit}"
            )
            .select_as()
            .await?
        };
        Ok(items)
    })
    .await?;

    Ok(Json(json!({ "items": items })))
}

pub async fn items_show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceIngestionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let item_id = params.id;
    let result = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        let item: Option<IngestionItem> = db::query!(
            "SELECT * FROM ingestion_items
             WHERE workspace_id = {ws_id} AND id = {item_id}"
        )
        .select_one_as()
        .await?;
        let Some(item) = item else {
            return Ok(None);
        };
        let events: Vec<IngestionEvent> = db::query!(
            "SELECT * FROM ingestion_events
             WHERE workspace_id = {ws_id} AND item_id = {item_id}
             ORDER BY created_at ASC, id ASC
             LIMIT 200"
        )
        .select_as()
        .await?;
        Ok(Some((item, events)))
    })
    .await?;

    let Some((item, events)) = result else {
        laravel::abort!(404, "Ingestion item not found");
    };
    Ok(Json(json!({ "item": item, "events": events })))
}
