use laravel::auth::{Auth, Authorizable};
use laravel::http::{IntoResponse, Json, Query, Request, Response, StatusCode};
use laravel::prelude::Params;
use laravel::str::Uuid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::handlers::workspaces::current_workspace;
use crate::http::json::parse_json;
use crate::migration::mapping_review::{MappingSignoffInput, MigrationMappingReviewService};
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceMigrationBatchParam {
    #[allow(dead_code)]
    slug: String,
    batch_id: Uuid,
}

#[derive(Deserialize)]
pub struct WorkspaceMigrationMappingParam {
    #[allow(dead_code)]
    slug: String,
    mapping_id: Uuid,
}

#[derive(Deserialize)]
pub struct SignoffMigrationMappingPayload {
    pub expected_mapping_version: i32,
    pub expected_dependency_input_sha256: String,
    pub decision_type: String,
    #[serde(default)]
    pub decision_target_type: Option<String>,
    #[serde(default)]
    pub decision_target_id: Option<Uuid>,
    #[serde(default)]
    pub resolution_reason: Option<String>,
    #[serde(default)]
    pub accountant_note: Option<String>,
    #[serde(default)]
    pub decision_evidence_json: Option<Value>,
    pub idempotency_key: String,
}

#[laravel::query]
pub struct MigrationMappingListQuery {
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
}

pub async fn index(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationBatchParam>,
    Query(query): Query<MigrationMappingListQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;
    let workspace_id = current.workspace.id;
    let role = current.role;
    let limit = query.limit.unwrap_or(200).clamp(1, 500);
    let offset = query.offset.unwrap_or(0).clamp(0, 1_000_000);
    let result = with_workspace_context(workspace_id, Some(user.id as i64), role, async move |_ctx| {
        MigrationMappingReviewService::list_mappings(workspace_id, params.batch_id, limit, offset).await
    })
    .await?;
    Ok(Json(result).into_response())
}

pub async fn store_proposals(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationBatchParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_migration, &current.workspace)
        .await?;
    let workspace_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role = current.role;
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        MigrationMappingReviewService::generate_proposals(workspace_id, params.batch_id, actor_user_id).await
    })
    .await;
    mapping_result_response(result, |generation| {
        let status = if generation.idempotent_replay {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        };
        (status, json!({ "generation": generation }))
    })
}

pub async fn store_signoff(
    auth: Auth<User>,
    Params(params): Params<WorkspaceMigrationMappingParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_migration, &current.workspace)
        .await?;
    let payload: SignoffMigrationMappingPayload = parse_json(&request)?;
    let input = MappingSignoffInput {
        workspace_id: current.workspace.id,
        actor_user_id: user.id as i64,
        mapping_id: params.mapping_id,
        expected_mapping_version: payload.expected_mapping_version,
        expected_dependency_input_sha256: payload.expected_dependency_input_sha256,
        decision_type: payload.decision_type,
        decision_target_type: payload.decision_target_type,
        decision_target_id: payload.decision_target_id,
        resolution_reason: payload.resolution_reason,
        accountant_note: payload.accountant_note,
        decision_evidence_json: payload.decision_evidence_json,
        idempotency_key: payload.idempotency_key,
    };
    let workspace_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role = current.role;
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        MigrationMappingReviewService::signoff(input).await
    })
    .await;
    mapping_result_response(result, |signoff| {
        let status = if signoff.idempotent_replay {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        };
        (status, json!({ "signoff": signoff }))
    })
}

fn mapping_result_response<T>(
    result: laravel::Result<T>,
    success: impl FnOnce(T) -> (StatusCode, serde_json::Value),
) -> laravel::Result<Response> {
    match result {
        Ok(value) => {
            let (status, body) = success(value);
            Ok((status, Json(body)).into_response())
        }
        Err(err) if err.status() == StatusCode::CONFLICT => {
            Ok((StatusCode::CONFLICT, Json(json!({ "message": err.to_string() }))).into_response())
        }
        Err(err) if err.status() == StatusCode::UNPROCESSABLE_ENTITY => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
        Err(err) if err.status() == StatusCode::NOT_FOUND => {
            Ok((StatusCode::NOT_FOUND, Json(json!({ "message": err.to_string() }))).into_response())
        }
        Err(err) => Err(err),
    }
}
