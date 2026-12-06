use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Response, StatusCode};
use laravel::str::Uuid;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{
    AccountService, BatchJournalUpdates, BatchUpdateRequest, LedgerBatchService, LedgerReadContext,
};
use crate::http::handlers::workspaces::current_workspace;
use crate::models::{Dimension, Party, User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct BatchUpdatePayload {
    pub ids: Vec<Uuid>,
    pub updates: Value,
    #[serde(default)]
    pub line_account_id: Option<Uuid>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct BatchDeletePayload {
    pub ids: Vec<Uuid>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct MatchPreviewPayload {
    pub canonical_transaction_id: Uuid,
    pub duplicate_transaction_id: Uuid,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct MatchConfirmPayload {
    pub canonical_transaction_id: Uuid,
    pub duplicate_transaction_id: Uuid,
    pub reason: String,
    pub idempotency_key: String,
}

pub async fn batch_update(auth: Auth<User>, input: ValidRequest<BatchUpdatePayload>) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let updates: BatchJournalUpdates = match serde_json::from_value(input.updates.clone()) {
        Ok(u) => u,
        Err(err) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "message": format!("Invalid updates payload: {err}") })),
            )
                .into_response());
        }
    };

    let ids = input.ids.clone();
    let line_account_id = input.line_account_id;
    let reason = input.reason.clone();
    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        LedgerBatchService::batch_update(BatchUpdateRequest {
            workspace_id: ws_id,
            functional_currency: func_ccy,
            actor_user_id: actor_id,
            role,
            ids,
            updates,
            line_account_id,
            reason,
        })
        .await
    })
    .await;

    match res {
        Ok(result) => Ok(Json(result).into_response()),
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

pub async fn batch_delete(auth: Auth<User>, input: ValidRequest<BatchDeletePayload>) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let ids = input.ids.clone();
    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        LedgerBatchService::batch_delete(ws_id, actor_id, role, ids).await
    })
    .await;

    match res {
        Ok(result) => Ok(Json(result).into_response()),
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

pub async fn match_preview(auth: Auth<User>, input: ValidRequest<MatchPreviewPayload>) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let canonical_id = input.canonical_transaction_id;
    let duplicate_id = input.duplicate_transaction_id;
    let ws_id = current.workspace.id;
    let timezone = current.workspace.timezone.clone();
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        let accounts = AccountService::list(ws_id).await?;
        let parties: Vec<Party> = db::query!(
            "SELECT id, workspace_id, name, party_type, tax_id, email, phone, address,
                    is_active, created_at, updated_at
             FROM parties
             WHERE workspace_id = {ws_id} AND is_active = TRUE
             ORDER BY name ASC"
        )
        .select_as()
        .await?;
        let dimensions: Vec<Dimension> = db::query!(
            "SELECT id, workspace_id, dimension_type, code, name, is_active, created_at, updated_at
             FROM dimensions
             WHERE workspace_id = {ws_id} AND is_active = TRUE
             ORDER BY dimension_type ASC, code ASC"
        )
        .select_as()
        .await?;

        LedgerBatchService::match_preview(
            &LedgerReadContext {
                workspace_id: ws_id,
                timezone: &timezone,
                functional_currency: &func_ccy,
                accounts: &accounts,
                parties: &parties,
                dimensions: &dimensions,
            },
            canonical_id,
            duplicate_id,
        )
        .await
    })
    .await;

    match res {
        Ok(preview) => Ok(Json(preview).into_response()),
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

pub async fn match_confirm(auth: Auth<User>, input: ValidRequest<MatchConfirmPayload>) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let canonical_id = input.canonical_transaction_id;
    let duplicate_id = input.duplicate_transaction_id;
    let reason = input.reason.clone();
    let idempotency_key = input.idempotency_key.clone();
    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        LedgerBatchService::match_confirm(
            ws_id,
            actor_id,
            role,
            canonical_id,
            duplicate_id,
            &reason,
            &idempotency_key,
        )
        .await
    })
    .await;

    match res {
        Ok(result) => Ok(Json(result).into_response()),
        Err(err) => {
            let msg = err.to_string();
            let status = if msg.contains("permission is required") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            Ok((status, Json(json!({ "message": msg }))).into_response())
        }
    }
}
