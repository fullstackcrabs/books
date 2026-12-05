use laravel::auth::{Auth, Authorizable};
use laravel::http::{Json, Request, StatusCode};
use laravel::prelude::Params;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{
    AmendJournalInput, CreateJournalInput, JournalLineInput, JournalListFilter, JournalService,
    PostedLineMetadataUpdate, TransactionKind, UpdateDraftInput, UpdatePostedMetadataInput, parse_strict_decimal,
};
use crate::http::handlers::workspaces::current_workspace;
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceTransactionParam {
    #[serde(rename = "slug")]
    pub _slug: String,
    pub id: Uuid,
}

#[derive(Deserialize, Validate)]
pub struct TransactionLinePayload {
    pub account_id: Uuid,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub debit: Option<String>,
    #[serde(default)]
    pub credit: Option<String>,
    #[serde(default)]
    pub party_id: Option<Uuid>,
    #[serde(default)]
    pub tax_code_id: Option<Uuid>,
    #[serde(default)]
    pub dimension_id: Option<Uuid>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct CreateTransactionPayload {
    #[validate(required)]
    pub entry_date: String,
    #[validate(required)]
    pub transaction_type: String,
    #[validate(required, max_length(500))]
    pub description: String,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub exchange_rate: Option<String>,
    #[serde(default)]
    pub party_id: Option<Uuid>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub post: bool,
    pub lines: Vec<TransactionLinePayload>,
}

#[derive(Deserialize)]
pub struct UpdateTransactionPayload {
    #[serde(default)]
    pub entry_date: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub exchange_rate: Option<String>,
    #[serde(default)]
    pub party_id: Option<Uuid>,
    #[serde(default)]
    pub lines: Option<Vec<TransactionLinePayload>>,
    #[serde(default)]
    pub line_updates: Option<Vec<PostedLineMetadataUpdate>>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct AmendTransactionPayload {
    #[validate(required)]
    pub amendment_date: String,
    #[validate(required, max_length(500))]
    pub reason: String,
    #[serde(default)]
    pub replacement: Option<ReplacementTransactionPayload>,
}

#[derive(Deserialize, Validate)]
pub struct ReplacementTransactionPayload {
    pub entry_date: String,
    pub transaction_type: String,
    pub description: String,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub exchange_rate: Option<String>,
    #[serde(default)]
    pub party_id: Option<Uuid>,
    pub lines: Vec<TransactionLinePayload>,
}

pub async fn index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let journals = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        JournalService::list_journals(ws_id, JournalListFilter::default()).await
    })
    .await?;

    Ok(Json(json!({ "transactions": journals })))
}

pub async fn show(
    auth: Auth<User>,
    Params(WorkspaceTransactionParam { id, .. }): Params<WorkspaceTransactionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        JournalService::get_journal(ws_id, id).await
    })
    .await;

    let journal = map_domain_err(res)?;
    Ok(Json(json!({ "transaction": journal })))
}

pub async fn store(
    auth: Auth<User>,
    input: ValidRequest<CreateTransactionPayload>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    if input.post {
        user.authorize(WorkspacePolicy::post_journals, &current.workspace)
            .await?;
    } else {
        user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
            .await?;
    }

    let entry_date = parse_date(&input.entry_date)?;
    let tx_type: TransactionKind = match input.transaction_type.parse() {
        Ok(k) => k,
        Err(e) => laravel::abort!(422, "{e}"),
    };
    let exchange_rate = parse_optional_decimal(input.exchange_rate.as_deref())?;
    let lines = parse_lines(&input.lines)?;
    let currency_code = input
        .currency_code
        .clone()
        .unwrap_or_else(|| current.workspace.functional_currency.clone());

    let create_input = CreateJournalInput {
        entry_date,
        transaction_type: tx_type,
        description: input.description.clone(),
        reference: input.reference.clone(),
        currency_code,
        exchange_rate,
        party_id: input.party_id,
        idempotency_key: input.idempotency_key.clone(),
        lines,
    };

    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;
    let post_now = input.post;

    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        JournalService::create_journal(ws_id, &func_ccy, actor_id, create_input, post_now).await
    })
    .await;

    let created = map_domain_err(res)?;
    Ok((StatusCode::CREATED, Json(json!({ "transaction": created }))))
}

pub async fn update(
    auth: Auth<User>,
    Params(WorkspaceTransactionParam { id, .. }): Params<WorkspaceTransactionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    let raw: Value = request.json()?;
    let input: UpdateTransactionPayload = match serde_json::from_value(raw) {
        Ok(parsed) => parsed,
        Err(e) => laravel::abort!(422, "Invalid transaction update payload: {e}"),
    };
    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;

    let current_status = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        Ok(JournalService::get_journal(ws_id, id).await?.header.status)
    })
    .await;
    let current_status = map_domain_err(current_status)?;

    if current_status == "posted" {
        user.authorize(WorkspacePolicy::post_journals, &current.workspace)
            .await?;
        if input.entry_date.is_some()
            || input.description.is_some()
            || input.currency_code.is_some()
            || input.exchange_rate.is_some()
            || input.party_id.is_some()
            || input.lines.is_some()
        {
            laravel::abort!(
                422,
                "Posted journal financial fields are immutable; use amend-by-reversal"
            );
        }
        let meta_input = UpdatePostedMetadataInput {
            reference: input.reference.clone(),
            line_updates: input.line_updates.clone().unwrap_or_default(),
        };
        let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
            JournalService::update_posted_metadata(ws_id, actor_id, id, meta_input).await
        })
        .await;
        let updated = map_domain_err(res)?;
        return Ok(Json(json!({ "transaction": updated })));
    }

    if current_status != "draft" {
        laravel::abort!(422, "Void journal entries are immutable");
    }

    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let Some(ref raw_date) = input.entry_date else {
        laravel::abort!(422, "entry_date is required to update a draft transaction");
    };
    let Some(ref description) = input.description else {
        laravel::abort!(422, "description is required to update a draft transaction");
    };
    let Some(ref raw_lines) = input.lines else {
        laravel::abort!(422, "lines are required to update a draft transaction");
    };

    let draft_input = UpdateDraftInput {
        entry_date: parse_date(raw_date)?,
        description: description.clone(),
        reference: input.reference.clone(),
        currency_code: input
            .currency_code
            .clone()
            .unwrap_or_else(|| current.workspace.functional_currency.clone()),
        exchange_rate: parse_optional_decimal(input.exchange_rate.as_deref())?,
        party_id: input.party_id,
        lines: parse_lines(raw_lines)?,
    };

    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        JournalService::update_draft(ws_id, &func_ccy, actor_id, id, draft_input).await
    })
    .await;

    let updated = map_domain_err(res)?;
    Ok(Json(json!({ "transaction": updated })))
}

pub async fn destroy(
    auth: Auth<User>,
    Params(WorkspaceTransactionParam { id, .. }): Params<WorkspaceTransactionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        JournalService::delete_draft(ws_id, actor_id, id).await
    })
    .await;

    map_domain_err(res)?;
    Ok(Json(json!({ "deleted": true })))
}

pub async fn post(
    auth: Auth<User>,
    Params(WorkspaceTransactionParam { id, .. }): Params<WorkspaceTransactionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::post_journals, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        JournalService::post_draft(ws_id, actor_id, id).await
    })
    .await;

    let posted = map_domain_err(res)?;
    Ok(Json(json!({ "transaction": posted })))
}

pub async fn void(
    auth: Auth<User>,
    Params(WorkspaceTransactionParam { id, .. }): Params<WorkspaceTransactionParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::void_or_reverse_journals, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        JournalService::void_journal(ws_id, actor_id, id).await
    })
    .await;

    let voided = map_domain_err(res)?;
    Ok(Json(json!({ "transaction": voided })))
}

pub async fn amend(
    auth: Auth<User>,
    Params(WorkspaceTransactionParam { id, .. }): Params<WorkspaceTransactionParam>,
    input: ValidRequest<AmendTransactionPayload>,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::void_or_reverse_journals, &current.workspace)
        .await?;

    let amendment_date = parse_date(&input.amendment_date)?;
    let replacement = match input.replacement {
        Some(ref rep) => {
            let tx_type: TransactionKind = match rep.transaction_type.parse() {
                Ok(k) => k,
                Err(e) => laravel::abort!(422, "{e}"),
            };
            Some(CreateJournalInput {
                entry_date: parse_date(&rep.entry_date)?,
                transaction_type: tx_type,
                description: rep.description.clone(),
                reference: rep.reference.clone(),
                currency_code: rep
                    .currency_code
                    .clone()
                    .unwrap_or_else(|| current.workspace.functional_currency.clone()),
                exchange_rate: parse_optional_decimal(rep.exchange_rate.as_deref())?,
                party_id: rep.party_id,
                idempotency_key: None,
                lines: parse_lines(&rep.lines)?,
            })
        }
        None => None,
    };

    let amend_input = AmendJournalInput {
        amendment_date,
        reason: input.reason.clone(),
        replacement,
    };

    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;

    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        JournalService::amend_journal(ws_id, &func_ccy, actor_id, id, amend_input).await
    })
    .await;

    let result = map_domain_err(res)?;
    Ok(Json(json!({ "amendment": result })))
}

fn parse_date(raw: &str) -> laravel::Result<Date> {
    match raw.trim().parse::<Date>() {
        Ok(d) => Ok(d),
        Err(_) => laravel::abort!(422, "Invalid ISO date '{raw}' (expected YYYY-MM-DD)"),
    }
}

fn parse_optional_decimal(raw: Option<&str>) -> laravel::Result<Option<laravel::numeric::Decimal>> {
    match raw {
        Some(s) if !s.trim().is_empty() => match parse_strict_decimal(s) {
            Ok(d) => Ok(Some(d)),
            Err(e) => laravel::abort!(422, "{e}"),
        },
        _ => Ok(None),
    }
}

fn parse_lines(raw_lines: &[TransactionLinePayload]) -> laravel::Result<Vec<JournalLineInput>> {
    let zero = laravel::numeric::Decimal::from(0_i64);
    let mut out = Vec::with_capacity(raw_lines.len());
    for l in raw_lines {
        let debit = match l.debit.as_deref() {
            Some(s) if !s.trim().is_empty() => match parse_strict_decimal(s) {
                Ok(d) => d,
                Err(e) => laravel::abort!(422, "{e}"),
            },
            _ => zero.clone(),
        };
        let credit = match l.credit.as_deref() {
            Some(s) if !s.trim().is_empty() => match parse_strict_decimal(s) {
                Ok(d) => d,
                Err(e) => laravel::abort!(422, "{e}"),
            },
            _ => zero.clone(),
        };
        out.push(JournalLineInput {
            account_id: l.account_id,
            description: l.description.clone(),
            debit,
            credit,
            party_id: l.party_id,
            tax_code_id: l.tax_code_id,
            dimension_id: l.dimension_id,
        });
    }
    Ok(out)
}

fn map_domain_err<T>(res: laravel::Result<T>) -> laravel::Result<T> {
    match res {
        Ok(v) => Ok(v),
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("not found") {
                laravel::abort!(404, "{msg}");
            }
            if msg.contains("Idempotency key conflict") {
                laravel::abort!(409, "{msg}");
            }
            laravel::abort!(422, "{msg}");
        }
    }
}
