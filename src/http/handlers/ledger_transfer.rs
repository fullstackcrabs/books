use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{HeaderValue, IntoResponse, Json, Query, Request, Response, StatusCode, header};
use laravel::str::Uuid;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{
    BankImportRequest, BankImportRowInput, FinancialPackageRequest, JournalImportRequest, JournalImportRowInput,
    LedgerReadContext, LedgerTransferService,
};
use crate::http::handlers::transactions::{TransactionsIndexQuery, build_ledger_query_filter};
use crate::http::handlers::workspaces::current_workspace;
use crate::models::{Account, Dimension, Party, User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

fn default_true() -> bool {
    true
}

fn default_date_format() -> String {
    "YYYY-MM-DD".to_string()
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct FinancialPackagePayload {
    pub date_from: String,
    pub date_to: String,
    #[serde(default = "default_true")]
    pub include_transaction_list: bool,
    #[serde(default = "default_true")]
    pub include_trial_balance: bool,
    #[serde(default = "default_true")]
    pub include_profit_loss: bool,
    #[serde(default = "default_true")]
    pub include_balance_sheet: bool,
    #[serde(default = "default_true")]
    pub include_cash_flow: bool,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct BankImportPayload {
    pub bank_account_id: Uuid,
    pub default_category_id: Uuid,
    #[serde(default = "default_date_format")]
    pub date_format: String,
    #[serde(default = "default_true")]
    pub positive_is_inflow: bool,
    #[serde(default)]
    pub post: bool,
    pub rows: Value,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct JournalImportPayload {
    #[serde(default = "default_date_format")]
    pub date_format: String,
    #[serde(default)]
    pub post: bool,
    pub rows: Value,
}

/// `GET /w/{slug}/transactions/export.csv`
pub async fn export_csv(
    auth: Auth<User>,
    Query(q): Query<TransactionsIndexQuery>,
    req: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&req)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let filter = match build_ledger_query_filter(&q) {
        Ok(f) => f,
        Err(err) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "message": err.to_string() })),
            )
                .into_response());
        }
    };

    let ws_id = current.workspace.id;
    let tz = current.workspace.timezone.clone();
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;
    let role = current.role;

    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_tx| {
        let accounts: Vec<Account> =
            db::query!("SELECT * FROM accounts WHERE workspace_id = {ws_id} ORDER BY account_number ASC")
                .select_as()
                .await?;
        let parties: Vec<Party> = db::query!("SELECT * FROM parties WHERE workspace_id = {ws_id}")
            .select_as()
            .await?;
        let dimensions: Vec<Dimension> = db::query!("SELECT * FROM dimensions WHERE workspace_id = {ws_id}")
            .select_as()
            .await?;

        let read_ctx = LedgerReadContext {
            workspace_id: ws_id,
            timezone: &tz,
            functional_currency: &func_ccy,
            accounts: &accounts,
            parties: &parties,
            dimensions: &dimensions,
        };
        LedgerTransferService::export_transactions_csv(&read_ctx, &filter).await
    })
    .await;

    match result {
        Ok((from_s, to_s, bytes)) => {
            let filename = format!("ledger-{from_s}-to-{to_s}.csv");
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/csv; charset=utf-8"),
            );
            if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
            }
            Ok(resp)
        }
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

/// `POST /w/{slug}/transactions/financial-package`
pub async fn financial_package(
    auth: Auth<User>,
    input: ValidRequest<FinancialPackagePayload>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let pkg_req = FinancialPackageRequest {
        date_from: input.date_from.clone(),
        date_to: input.date_to.clone(),
        include_transaction_list: input.include_transaction_list,
        include_trial_balance: input.include_trial_balance,
        include_profit_loss: input.include_profit_loss,
        include_balance_sheet: input.include_balance_sheet,
        include_cash_flow: input.include_cash_flow,
    };

    let ws_id = current.workspace.id;
    let tz = current.workspace.timezone.clone();
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;
    let role = current.role;
    let date_from_s = pkg_req.date_from.trim().to_string();
    let date_to_s = pkg_req.date_to.trim().to_string();

    let result = with_workspace_context(ws_id, Some(actor_id), role, async move |_tx| {
        let accounts: Vec<Account> =
            db::query!("SELECT * FROM accounts WHERE workspace_id = {ws_id} ORDER BY account_number ASC")
                .select_as()
                .await?;
        let parties: Vec<Party> = db::query!("SELECT * FROM parties WHERE workspace_id = {ws_id}")
            .select_as()
            .await?;
        let dimensions: Vec<Dimension> = db::query!("SELECT * FROM dimensions WHERE workspace_id = {ws_id}")
            .select_as()
            .await?;

        let read_ctx = LedgerReadContext {
            workspace_id: ws_id,
            timezone: &tz,
            functional_currency: &func_ccy,
            accounts: &accounts,
            parties: &parties,
            dimensions: &dimensions,
        };
        LedgerTransferService::build_financial_package_zip(&read_ctx, &pkg_req).await
    })
    .await;

    match result {
        Ok(zip_bytes) => {
            let filename = format!("financial-package-{date_from_s}-to-{date_to_s}.zip");
            let mut resp = (StatusCode::OK, zip_bytes).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
            if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
            }
            Ok(resp)
        }
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

/// `POST /w/{slug}/transactions/import/bank/validate`
pub async fn bank_import_validate(
    auth: Auth<User>,
    input: ValidRequest<BankImportPayload>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let rows: Vec<BankImportRowInput> = match serde_json::from_value(input.rows.clone()) {
        Ok(r) => r,
        Err(err) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "message": format!("Invalid bank import rows: {err}") })),
            )
                .into_response());
        }
    };

    let import_req = BankImportRequest {
        bank_account_id: input.bank_account_id,
        default_category_id: input.default_category_id,
        date_format: input.date_format.clone(),
        positive_is_inflow: input.positive_is_inflow,
        post: false,
        rows,
    };

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;

    let bank_account_id = import_req.bank_account_id;
    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_tx| {
        LedgerTransferService::validate_bank_import_deterministic(ws_id, &import_req).await
    })
    .await;

    let mut plan = match res {
        Ok(plan) => plan,
        Err(err) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "message": err.to_string() })),
            )
                .into_response());
        }
    };

    if !plan.classification_rows.is_empty() {
        let mut suggestions = crate::accounting::classify_bank_import_rows(
            ws_id,
            Some(actor_id),
            bank_account_id,
            &plan.accounts,
            &plan.classification_rows,
        )
        .await;
        for row in &mut plan.result.rows {
            if let Some(suggestion) = suggestions.remove(&row.row) {
                row.category_suggestion = Some(suggestion);
            }
        }
    }

    Ok((StatusCode::OK, Json(plan.result)).into_response())
}

/// `POST /w/{slug}/transactions/import/bank/commit`
pub async fn bank_import_commit(auth: Auth<User>, input: ValidRequest<BankImportPayload>) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    if input.post {
        user.authorize(WorkspacePolicy::post_journals, &current.workspace)
            .await?;
    }

    let rows: Vec<BankImportRowInput> = match serde_json::from_value(input.rows.clone()) {
        Ok(r) => r,
        Err(err) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "message": format!("Invalid bank import rows: {err}") })),
            )
                .into_response());
        }
    };

    let import_req = BankImportRequest {
        bank_account_id: input.bank_account_id,
        default_category_id: input.default_category_id,
        date_format: input.date_format.clone(),
        positive_is_inflow: input.positive_is_inflow,
        post: input.post,
        rows,
    };

    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_tx| {
        LedgerTransferService::commit_bank_import(ws_id, &func_ccy, actor_id, role, &import_req).await
    })
    .await;

    match res {
        Ok(v) => Ok((StatusCode::OK, Json(v)).into_response()),
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

/// `POST /w/{slug}/transactions/import/journals/validate`
pub async fn journal_import_validate(
    auth: Auth<User>,
    input: ValidRequest<JournalImportPayload>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let rows: Vec<JournalImportRowInput> = match serde_json::from_value(input.rows.clone()) {
        Ok(r) => r,
        Err(err) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "message": format!("Invalid journal import rows: {err}") })),
            )
                .into_response());
        }
    };

    let import_req = JournalImportRequest {
        date_format: input.date_format.clone(),
        post: false,
        rows,
    };

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_tx| {
        LedgerTransferService::validate_journal_import(ws_id, &import_req).await
    })
    .await;

    match res {
        Ok(v) => Ok((StatusCode::OK, Json(v)).into_response()),
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}

/// `POST /w/{slug}/transactions/import/journals/commit`
pub async fn journal_import_commit(
    auth: Auth<User>,
    input: ValidRequest<JournalImportPayload>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;
    if input.post {
        user.authorize(WorkspacePolicy::post_journals, &current.workspace)
            .await?;
    }

    let rows: Vec<JournalImportRowInput> = match serde_json::from_value(input.rows.clone()) {
        Ok(r) => r,
        Err(err) => {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "message": format!("Invalid journal import rows: {err}") })),
            )
                .into_response());
        }
    };

    let import_req = JournalImportRequest {
        date_format: input.date_format.clone(),
        post: input.post,
        rows,
    };

    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_tx| {
        LedgerTransferService::commit_journal_import(ws_id, &func_ccy, actor_id, role, &import_req).await
    })
    .await;

    match res {
        Ok(v) => Ok((StatusCode::OK, Json(v)).into_response()),
        Err(err) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": err.to_string() })),
        )
            .into_response()),
    }
}
