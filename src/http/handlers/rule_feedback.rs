use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::prelude::Params;
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::handlers::workspaces::current_workspace;
use crate::http::json::parse_json;
use crate::ingestion::IngestionActor;
use crate::models::{User, WorkspacePolicy};
use crate::rule_feedback::{ManualCorrectionInput, NotThisInput, RejectProposalInput, RuleFeedbackService};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceItemParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Serialize, db::FromRow)]
struct ItemFeedbackRow {
    id: Uuid,
    ingestion_item_id: Uuid,
    feedback_kind: String,
    polarity: String,
    action_family: String,
    pattern_description_normalized: String,
    direction: String,
    currency_code: String,
    target_kind: String,
    prior_value: Value,
    new_value: Value,
    prior_source_type: String,
    prior_source: Value,
    feedback_group_key: String,
    target_value_sha256: String,
    reason: Option<String>,
    actor_type: String,
    actor_user_id: i64,
    correlation_id: Uuid,
    feedback_sequence: i64,
    created_at: Timestamp,
}

#[derive(Deserialize)]
pub struct ManualCorrectionPayload {
    pub action_family: String,
    #[serde(default)]
    pub target_account_id: Option<Uuid>,
    #[serde(default)]
    pub target_party_id: Option<Uuid>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Deserialize)]
pub struct NotThisPayload {
    pub action_family: String,
    #[serde(default)]
    pub target_account_id: Option<Uuid>,
    #[serde(default)]
    pub target_party_id: Option<Uuid>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub proposal_item_id: Option<Uuid>,
    #[serde(default)]
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Deserialize)]
pub struct RejectProposalPayload {
    #[serde(default)]
    pub reason: Option<String>,
    pub idempotency_key: String,
}

pub async fn item_feedback(
    auth: Auth<User>,
    Params(params): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let item_id = params.id;
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        let exists: bool =
            db::query!("SELECT EXISTS(SELECT 1 FROM ingestion_items WHERE workspace_id = {ws_id} AND id = {item_id})")
                .scalar()
                .await?
                .unwrap_or(false);
        if !exists {
            return Err(laravel::Error::msg("ingestion item not found"));
        }
        db::query!(
            "SELECT id, ingestion_item_id, feedback_kind, polarity, action_family,
                    pattern_description_normalized, direction, currency_code, target_kind,
                    prior_value, new_value, prior_source_type, prior_source,
                    feedback_group_key, target_value_sha256, reason,
                    actor_type, actor_user_id, correlation_id, feedback_sequence, created_at
             FROM rule_feedback_events
             WHERE workspace_id = {ws_id} AND ingestion_item_id = {item_id}
             ORDER BY feedback_sequence ASC"
        )
        .select_as::<ItemFeedbackRow>()
        .await
    })
    .await;
    match result {
        Ok(events) => Ok(Json(json!({"events": events})).into_response()),
        Err(err) => feedback_error_response(err),
    }
}

pub async fn manual_correction(
    auth: Auth<User>,
    Params(params): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: ManualCorrectionPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = ManualCorrectionInput {
        workspace_id: ws_id,
        ingestion_item_id: params.id,
        action_family: payload.action_family,
        target_account_id: payload.target_account_id,
        target_party_id: payload.target_party_id,
        tags: payload.tags,
        reason: payload.reason,
        idempotency_key: payload.idempotency_key,
    };
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        RuleFeedbackService::manual_correction(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;
    match result {
        Ok(outcome) => Ok(Json(json!({"outcome": outcome})).into_response()),
        Err(err) => feedback_error_response(err),
    }
}

pub async fn not_this(
    auth: Auth<User>,
    Params(params): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    let payload: NotThisPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = NotThisInput {
        workspace_id: ws_id,
        ingestion_item_id: params.id,
        action_family: payload.action_family,
        target_account_id: payload.target_account_id,
        target_party_id: payload.target_party_id,
        tags: payload.tags,
        proposal_item_id: payload.proposal_item_id,
        reason: payload.reason,
        idempotency_key: payload.idempotency_key,
    };
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        RuleFeedbackService::not_this(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;
    match result {
        Ok(outcome) => Ok(Json(json!({"outcome": outcome})).into_response()),
        Err(err) => feedback_error_response(err),
    }
}

pub async fn reject_proposal(
    auth: Auth<User>,
    Params(params): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::post_journals, &current.workspace)
        .await?;
    let payload: RejectProposalPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;
    let input = RejectProposalInput {
        workspace_id: ws_id,
        proposal_id: params.id,
        reason: payload.reason,
        idempotency_key: payload.idempotency_key,
    };
    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        RuleFeedbackService::reject_proposal(input, IngestionActor::user(actor_id, str::uuid()), role).await
    })
    .await;
    match result {
        Ok(outcome) => Ok(Json(json!({"outcome": outcome})).into_response()),
        Err(err) => feedback_error_response(err),
    }
}

fn feedback_error_response(err: laravel::Error) -> laravel::Result<Response> {
    let message = err.to_string();
    let mapped = if message.contains("rule_feedback_forbidden") {
        Some((StatusCode::FORBIDDEN, "rule_feedback_forbidden"))
    } else if message.contains("rule_feedback_idempotency_conflict") {
        Some((StatusCode::CONFLICT, "rule_feedback_idempotency_conflict"))
    } else if message.contains("approved or applying proposal") || message.contains("proposal_invalid_status") {
        Some((StatusCode::CONFLICT, "rule_feedback_invalid_state"))
    } else if message.contains("not found") {
        Some((StatusCode::NOT_FOUND, "rule_feedback_not_found"))
    } else if message.contains("feedback")
        || message.contains("manual correction")
        || message.contains("not_this")
        || message.contains("normalized ingestion item")
        || message.contains("commit state")
    {
        Some((StatusCode::UNPROCESSABLE_ENTITY, "rule_feedback_validation_failed"))
    } else {
        None
    };

    let Some((status, code)) = mapped else {
        return Err(err);
    };
    Ok((status, Json(json!({ "code": code, "message": message }))).into_response())
}
