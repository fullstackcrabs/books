use laravel::auth::{Auth, Authorizable};
use laravel::http::{Json, Request, StatusCode};
use laravel::prelude::Params;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{
    CreateFinancialAccountInput, CreateReconciliationInput, FinancialAccountService, ReconciliationService,
    StatementLineInput, UpdateFinancialAccountInput, parse_strict_decimal,
};
use crate::http::handlers::workspaces::current_workspace;
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceIdParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
}

#[derive(Deserialize)]
pub struct WorkspaceRecLineParam {
    #[allow(dead_code)]
    slug: String,
    id: Uuid,
    line_id: Uuid,
}

#[derive(Deserialize)]
struct CreateFinancialAccountPayload {
    account_id: Uuid,
    name: String,
    #[serde(default)]
    institution_name: Option<String>,
    #[serde(default)]
    account_mask: Option<String>,
    account_kind: String,
    #[serde(default)]
    currency_code: Option<String>,
}

#[derive(Deserialize)]
struct UpdateFinancialAccountPayload {
    #[serde(default)]
    account_id: Option<Uuid>,
    name: String,
    #[serde(default)]
    institution_name: Option<String>,
    #[serde(default)]
    account_mask: Option<String>,
    #[serde(default)]
    is_active: Option<bool>,
}

#[derive(Deserialize)]
struct CreateReconciliationPayload {
    financial_account_id: Uuid,
    statement_start_date: String,
    statement_end_date: String,
    #[serde(default)]
    beginning_balance: Option<String>,
    statement_ending_balance: String,
}

#[derive(Deserialize)]
struct StatementLinePayload {
    transaction_date: String,
    description: String,
    #[serde(default)]
    reference: Option<String>,
    amount: String,
    #[serde(default)]
    external_id: Option<String>,
}

#[derive(Deserialize)]
struct AddStatementLinesPayload {
    lines: Vec<StatementLinePayload>,
}

#[derive(Deserialize)]
struct MatchLinePayload {
    journal_line_ids: Vec<Uuid>,
}

#[derive(Deserialize)]
struct IgnoreLinePayload {
    ignored: bool,
}

#[derive(Deserialize)]
struct ReopenReconciliationPayload {
    reason: String,
}

fn parse_date(raw: &str, field: &str) -> laravel::Result<Date> {
    raw.trim()
        .parse::<Date>()
        .map_err(|e| laravel::Error::msg(format!("Invalid {field} '{raw}': {e}")))
}

fn parse_json<T: serde::de::DeserializeOwned>(request: &Request) -> laravel::Result<T> {
    let raw: Value = request.json()?;
    match serde_json::from_value(raw) {
        Ok(v) => Ok(v),
        Err(e) => laravel::abort!(422, "Invalid request payload: {e}"),
    }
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

pub async fn financial_accounts_index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let accounts = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        FinancialAccountService::list(ws_id).await
    })
    .await?;

    Ok(Json(json!({ "financial_accounts": accounts })))
}

pub async fn financial_accounts_store(
    auth: Auth<User>,
    request: Request,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;
    let payload: CreateFinancialAccountPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let input = CreateFinancialAccountInput {
        account_id: payload.account_id,
        name: payload.name,
        institution_name: payload.institution_name,
        account_mask: payload.account_mask,
        account_kind: payload.account_kind,
        currency_code: payload.currency_code,
    };

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        FinancialAccountService::create(ws_id, &func_ccy, input).await
    })
    .await;

    let created = map_domain_err(res)?;
    Ok((StatusCode::CREATED, Json(json!({ "financial_account": created }))))
}

pub async fn financial_accounts_update(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;
    let payload: UpdateFinancialAccountPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let input = UpdateFinancialAccountInput {
        account_id: payload.account_id,
        name: payload.name,
        institution_name: payload.institution_name,
        account_mask: payload.account_mask,
        is_active: payload.is_active,
    };

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        FinancialAccountService::update(ws_id, id, input).await
    })
    .await;

    let updated = map_domain_err(res)?;
    Ok(Json(json!({ "financial_account": updated })))
}

pub async fn index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let reconciliations = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReconciliationService::list(ws_id, None).await
    })
    .await?;

    Ok(Json(json!({ "reconciliations": reconciliations })))
}

pub async fn show(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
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

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReconciliationService::get_detail(ws_id, id).await
    })
    .await;

    let detail = map_domain_err(res)?;
    Ok(Json(json!(detail)))
}

pub async fn store(auth: Auth<User>, request: Request) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::reconcile, &current.workspace).await?;
    let payload: CreateReconciliationPayload = parse_json(&request)?;

    let start = map_domain_err(parse_date(&payload.statement_start_date, "statement_start_date"))?;
    let end = map_domain_err(parse_date(&payload.statement_end_date, "statement_end_date"))?;
    let beginning = match payload.beginning_balance.as_deref() {
        Some(raw) => Some(map_domain_err(parse_strict_decimal(raw))?),
        None => None,
    };
    let ending = map_domain_err(parse_strict_decimal(&payload.statement_ending_balance))?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;
    let input = CreateReconciliationInput {
        financial_account_id: payload.financial_account_id,
        statement_start_date: start,
        statement_end_date: end,
        beginning_balance: beginning,
        statement_ending_balance: ending,
    };

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReconciliationService::create(ws_id, input).await
    })
    .await;

    let created = map_domain_err(res)?;
    Ok((StatusCode::CREATED, Json(json!({ "reconciliation": created }))))
}

pub async fn add_statement_lines(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
    request: Request,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::reconcile, &current.workspace).await?;
    let payload: AddStatementLinesPayload = parse_json(&request)?;

    let mut lines = Vec::with_capacity(payload.lines.len());
    for l in payload.lines {
        lines.push(StatementLineInput {
            transaction_date: map_domain_err(parse_date(&l.transaction_date, "transaction_date"))?,
            description: l.description,
            reference: l.reference,
            amount: map_domain_err(parse_strict_decimal(&l.amount))?,
            external_id: l.external_id,
        });
    }

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReconciliationService::add_statement_lines(ws_id, id, lines).await
    })
    .await;

    let inserted = map_domain_err(res)?;
    Ok((StatusCode::CREATED, Json(json!({ "statement_lines": inserted }))))
}

pub async fn match_line(
    auth: Auth<User>,
    Params(WorkspaceRecLineParam { id, line_id, .. }): Params<WorkspaceRecLineParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::reconcile, &current.workspace).await?;
    let payload: MatchLinePayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        ReconciliationService::match_statement_line(ws_id, actor_id, id, line_id, payload.journal_line_ids).await
    })
    .await;

    let matches = map_domain_err(res)?;
    Ok(Json(json!({ "matches": matches })))
}

pub async fn unmatch_line(
    auth: Auth<User>,
    Params(WorkspaceRecLineParam { id, line_id, .. }): Params<WorkspaceRecLineParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::reconcile, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReconciliationService::unmatch_statement_line(ws_id, id, line_id).await
    })
    .await;

    let removed = map_domain_err(res)?;
    Ok(Json(json!({ "removed": removed })))
}

pub async fn ignore_line(
    auth: Auth<User>,
    Params(WorkspaceRecLineParam { id, line_id, .. }): Params<WorkspaceRecLineParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::reconcile, &current.workspace).await?;
    let payload: IgnoreLinePayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReconciliationService::set_statement_line_ignored(ws_id, id, line_id, payload.ignored).await
    })
    .await;

    let updated = map_domain_err(res)?;
    Ok(Json(json!({ "statement_line": updated })))
}

pub async fn finalize(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::reconcile, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        ReconciliationService::finalize(ws_id, actor_id, id).await
    })
    .await;

    let finalized = map_domain_err(res)?;
    Ok(Json(json!({ "reconciliation": finalized })))
}

pub async fn reopen(
    auth: Auth<User>,
    Params(WorkspaceIdParam { id, .. }): Params<WorkspaceIdParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::close_periods, &current.workspace)
        .await?;
    let payload: ReopenReconciliationPayload = parse_json(&request)?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        ReconciliationService::reopen(ws_id, actor_id, id, &payload.reason).await
    })
    .await;

    let reopened = map_domain_err(res)?;
    Ok(Json(json!({ "reconciliation": reopened })))
}
