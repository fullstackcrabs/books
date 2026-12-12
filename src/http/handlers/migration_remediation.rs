use laravel::auth::{Auth, Authorizable};
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::prelude::Params;
use laravel::str::Uuid;
use serde::Deserialize;
use serde_json::json;

use crate::http::handlers::workspaces::current_workspace;
use crate::http::json::parse_json;
use crate::migration::remediation::{
    CorrectiveRemediationCommitInput, CorrectiveRemediationCreateInput, MigrationRemediationService,
    TerminalRemediationInput,
};
use crate::migration::verification::MigrationVerificationService;
use crate::models::{User, WorkspacePolicy, WorkspaceRole};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceMigrationBatchParam {
    #[allow(dead_code)]
    slug: String,
    batch_id: Uuid,
}

#[derive(Deserialize)]
pub struct CreateCorrectiveRemediationPayload {
    pub remediates_verification_report_id: Uuid,
    #[serde(default)]
    pub journal_group_keys: Vec<String>,
    #[serde(default)]
    pub bank_object_identity_ids: Vec<Uuid>,
    #[serde(default)]
    pub mapping_decision_ids: Vec<Uuid>,
}

#[derive(Deserialize)]
pub struct RemediatedVerificationPayload {
    pub corrective_batch_id: Uuid,
    pub remediates_verification_report_id: Uuid,
}

#[derive(Deserialize)]
pub struct TerminalRemediationRejectionPayload {
    pub remediates_verification_report_id: Uuid,
    pub terminal_status: String,
    pub reason: String,
}

fn migration_error_response(err: laravel::Error) -> laravel::Result<Response> {
    match err.status() {
        StatusCode::CONFLICT => Ok((StatusCode::CONFLICT, Json(json!({ "message": err.to_string() }))).into_response()),
        StatusCode::UNPROCESSABLE_ENTITY => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
        StatusCode::NOT_FOUND => {
            Ok((StatusCode::NOT_FOUND, Json(json!({ "message": err.to_string() }))).into_response())
        }
        _ => Err(err),
    }
}

pub async fn store(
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
    let payload: CreateCorrectiveRemediationPayload = parse_json(&request)?;
    let workspace_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role = current.role;
    let input = CorrectiveRemediationCreateInput {
        workspace_id,
        parent_batch_id: params.batch_id,
        remediates_verification_report_id: payload.remediates_verification_report_id,
        actor_user_id,
        journal_group_keys: payload.journal_group_keys,
        bank_object_identity_ids: payload.bank_object_identity_ids,
        mapping_decision_ids: payload.mapping_decision_ids,
    };
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        MigrationRemediationService::create_corrective_batch(input).await
    })
    .await;
    match result {
        Ok(remediation) => {
            let status = if remediation.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "corrective_remediation": remediation }))).into_response())
        }
        Err(err) => migration_error_response(err),
    }
}

pub async fn store_commit(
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
    let input = CorrectiveRemediationCommitInput {
        workspace_id,
        corrective_batch_id: params.batch_id,
        actor_user_id,
    };
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        MigrationRemediationService::commit_corrective_batch(input).await
    })
    .await;
    match result {
        Ok(remediation) => {
            let status = if remediation.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "corrective_remediation_commit": remediation }))).into_response())
        }
        Err(err) => migration_error_response(err),
    }
}

pub async fn store_remediated_verification(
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
    let payload: RemediatedVerificationPayload = parse_json(&request)?;
    let workspace_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role = current.role;
    let batch_id = params.batch_id;
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        MigrationVerificationService::verify_remediated_post_commit(
            workspace_id,
            batch_id,
            payload.corrective_batch_id,
            payload.remediates_verification_report_id,
            actor_user_id,
        )
        .await
    })
    .await;
    match result {
        Ok(verification) => {
            let status = if verification.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "verification": verification }))).into_response())
        }
        Err(err) => migration_error_response(err),
    }
}

pub async fn store_terminal_rejection(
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
    if !matches!(current.role, WorkspaceRole::Owner | WorkspaceRole::Accountant) {
        laravel::abort!(
            403,
            "Terminal remediation rejection requires owner or accountant capability"
        );
    }
    let payload: TerminalRemediationRejectionPayload = parse_json(&request)?;
    let workspace_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role = current.role;
    let input = TerminalRemediationInput {
        workspace_id,
        parent_batch_id: params.batch_id,
        remediates_verification_report_id: payload.remediates_verification_report_id,
        terminal_status: payload.terminal_status,
        reason: payload.reason,
        actor_user_id,
    };
    let result = with_workspace_context(workspace_id, Some(actor_user_id), role, async move |_ctx| {
        MigrationRemediationService::reject_terminal_remediation(input).await
    })
    .await;
    match result {
        Ok(remediation) => {
            let status = if remediation.idempotent_replay {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            Ok((status, Json(json!({ "terminal_remediation_rejection": remediation }))).into_response())
        }
        Err(err) => migration_error_response(err),
    }
}
