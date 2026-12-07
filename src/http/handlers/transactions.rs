use std::collections::HashMap;

use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::numeric::Decimal;
use laravel::prelude::{Params, Query};
use laravel::str::Uuid;
use laravel::time::civil::Date;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{
    AccountService, AmendJournalInput, CreateJournalInput, DEFAULT_GROUP_LIMIT, JournalLineInput, JournalListFilter,
    JournalService, JournalWithLines, LedgerQueryFilter, LedgerReadContext, LedgerReadService, PeriodCloseService,
    PostedLineMetadataUpdate, TransactionKind, UpdateDraftInput, UpdatePostedMetadataInput, parse_csv_strings,
    parse_csv_uuids, parse_optional_date, parse_optional_decimal as parse_query_decimal, parse_strict_decimal,
};
use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props, wants_inertia_or_html};
use crate::models::{Account, Dimension, JournalLine, Party, TaxCode, User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[laravel::query]
pub struct TransactionsIndexQuery {
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub date_from: Option<String>,
    #[serde(default)]
    pub date_to: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub types: Option<String>,
    #[serde(default)]
    pub statuses: Option<String>,
    #[serde(default)]
    pub sources: Option<String>,
    #[serde(default)]
    pub matched: Option<String>,
    #[serde(default)]
    pub amount_min: Option<String>,
    #[serde(default)]
    pub amount_max: Option<String>,
    #[serde(default)]
    pub party_ids: Option<String>,
    #[serde(default)]
    pub department_ids: Option<String>,
    #[serde(default)]
    pub location_ids: Option<String>,
    #[serde(default)]
    pub account_ids: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub selected: Option<String>,
    #[serde(default)]
    pub offset: Option<usize>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
pub struct WorkspaceGroupedAccountParam {
    #[serde(rename = "slug")]
    pub _slug: String,
    pub account_id: Uuid,
}

pub(crate) fn build_ledger_query_filter(q: &TransactionsIndexQuery) -> laravel::Result<LedgerQueryFilter> {
    let account_id = match q.account_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            Some(Uuid::parse_str(raw).map_err(|_| laravel::Error::msg(format!("Invalid account_id '{raw}'")))?)
        }
        None => None,
    };
    let date_from = parse_optional_date(q.date_from.as_deref(), "date_from")?;
    let date_to = parse_optional_date(q.date_to.as_deref(), "date_to")?;
    if let (Some(f), Some(t)) = (date_from, date_to)
        && f > t
    {
        return Err(laravel::Error::msg("date_from must be on or before date_to"));
    }
    Ok(LedgerQueryFilter {
        account_id,
        date_from,
        date_to,
        q: q.q.clone(),
        types: parse_csv_strings(q.types.as_deref()),
        statuses: parse_csv_strings(q.statuses.as_deref()),
        sources: parse_csv_strings(q.sources.as_deref()),
        matched: parse_csv_strings(q.matched.as_deref()),
        amount_min: parse_query_decimal(q.amount_min.as_deref(), "amount_min")?,
        amount_max: parse_query_decimal(q.amount_max.as_deref(), "amount_max")?,
        party_ids: parse_csv_uuids(q.party_ids.as_deref())?,
        department_ids: parse_csv_uuids(q.department_ids.as_deref())?,
        location_ids: parse_csv_uuids(q.location_ids.as_deref())?,
        account_ids: parse_csv_uuids(q.account_ids.as_deref())?,
    })
}

#[laravel::query]
pub struct TransactionsCreateQuery {
    #[serde(default)]
    pub tab: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct BatchTransactionsPayload {
    pub entries: Vec<CreateTransactionPayload>,
}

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
    pub foreign_debit: Option<String>,
    #[serde(default)]
    pub foreign_credit: Option<String>,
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

async fn load_transaction_form_options(
    ws_id: Uuid,
) -> laravel::Result<(Vec<Account>, Vec<Party>, Vec<TaxCode>, Vec<Dimension>)> {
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
    let tax_codes: Vec<TaxCode> = db::query!(
        "SELECT id, workspace_id, code, name, tax_type, atc_code, rate,
                vat_classification, account_id, effective_from, effective_to,
                is_active, created_at, updated_at
         FROM tax_codes
         WHERE workspace_id = {ws_id} AND is_active = TRUE
         ORDER BY code ASC"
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
    Ok((accounts, parties, tax_codes, dimensions))
}

fn serialize_journal_for_inertia(
    jwl: &JournalWithLines,
    functional_currency: &str,
    accounts_by_id: &HashMap<Uuid, &Account>,
    parties_by_id: &HashMap<Uuid, &Party>,
    tax_codes_by_id: &HashMap<Uuid, &TaxCode>,
    dimensions_by_id: &HashMap<Uuid, &Dimension>,
) -> Value {
    let h = &jwl.header;
    let is_foreign_entry = !h.currency_code.eq_ignore_ascii_case(functional_currency);
    let mut total_debit = Decimal::from(0);
    let mut total_credit = Decimal::from(0);
    let mut functional_total_debit = Decimal::from(0);
    let mut functional_total_credit = Decimal::from(0);
    let lines: Vec<Value> = jwl
        .lines
        .iter()
        .map(|l| {
            functional_total_debit += l.debit.clone();
            functional_total_credit += l.credit.clone();
            if is_foreign_entry {
                total_debit += l.foreign_debit.clone();
                total_credit += l.foreign_credit.clone();
            } else {
                total_debit += l.debit.clone();
                total_credit += l.credit.clone();
            }
            let acct = accounts_by_id.get(&l.account_id);
            let party = l.party_id.and_then(|id| parties_by_id.get(&id));
            let tc = l.tax_code_id.and_then(|id| tax_codes_by_id.get(&id));
            let dim = l.dimension_id.and_then(|id| dimensions_by_id.get(&id));
            json!({
                "id": l.id,
                "line_number": l.line_number,
                "account_id": l.account_id,
                "account_name": acct.map(|a| a.name.as_str()),
                "account_number": acct.map(|a| a.account_number.as_str()),
                "account_type": acct.map(|a| a.account_type.as_str()),
                "description": l.description,
                "debit": l.debit,
                "credit": l.credit,
                "currency_code": l.currency_code,
                "exchange_rate": l.exchange_rate,
                "foreign_debit": l.foreign_debit,
                "foreign_credit": l.foreign_credit,
                "party_id": l.party_id,
                "party_name": party.map(|p| p.name.as_str()),
                "tax_code_id": l.tax_code_id,
                "tax_code_label": tc.map(|t| t.code.as_str()),
                "dimension_id": l.dimension_id,
                "dimension_name": dim.map(|d| d.name.as_str()),
            })
        })
        .collect();

    let h = &jwl.header;
    let header_party = h.party_id.and_then(|id| parties_by_id.get(&id));
    json!({
        "id": h.id,
        "entry_number": h.entry_number,
        "entry_date": h.entry_date.to_string(),
        "transaction_type": h.transaction_type,
        "status": h.status,
        "description": h.description,
        "reference": h.reference,
        "currency_code": h.currency_code,
        "party_id": h.party_id,
        "party_name": header_party.map(|p| p.name.as_str()),
        "total_debit": total_debit,
        "total_credit": total_credit,
        "functional_total_debit": functional_total_debit,
        "functional_total_credit": functional_total_credit,
        "line_count": lines.len(),
        "reverses_journal_id": h.reverses_journal_id,
        "reversed_by_journal_id": h.reversed_by_journal_id,
        "posted_at": h.posted_at.map(|t| t.to_string()),
        "voided_at": h.voided_at.map(|t| t.to_string()),
        "idempotency_key": h.idempotency_key,
        "created_at": h.created_at.to_string(),
        "updated_at": h.updated_at.to_string(),
        "lines": lines,
    })
}

pub async fn index(
    auth: Auth<User>,
    inertia: Inertia,
    Query(q): Query<TransactionsIndexQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let is_inertia = wants_inertia_or_html(&request);
    let ws_id = current.workspace.id;
    let timezone = current.workspace.timezone.clone();
    let functional_currency = current.workspace.functional_currency.clone();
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

    let can_draft = current.role.can_draft_journals();
    let can_post = current.role.can_post_journals();
    let can_void = current.role.can_void_or_reverse_journals();
    let can_close_period = current.role.can_close_periods();

    if is_inertia {
        let initial_view = match q.view.as_deref() {
            Some("general_ledger") => "general_ledger",
            _ => "ledger",
        };
        let (journals, all_lines, accounts, parties, tax_codes, dimensions, ledger) =
            with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
                let journals = JournalService::list_journals(ws_id, JournalListFilter::default()).await?;
                let all_lines: Vec<JournalLine> = db::query!(
                    "SELECT id, workspace_id, journal_header_id, line_number, account_id, description,
                            debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit,
                            party_id, tax_code_id, dimension_id, created_at, updated_at
                     FROM journal_lines
                     WHERE workspace_id = {ws_id}
                     ORDER BY line_number ASC"
                )
                .select_as()
                .await?;
                let (accounts, parties, tax_codes, dimensions) = load_transaction_form_options(ws_id).await?;
                let ledger = LedgerReadService::query(
                    &LedgerReadContext {
                        workspace_id: ws_id,
                        timezone: &timezone,
                        functional_currency: &functional_currency,
                        accounts: &accounts,
                        parties: &parties,
                        dimensions: &dimensions,
                    },
                    &filter,
                )
                .await?;
                Ok((journals, all_lines, accounts, parties, tax_codes, dimensions, ledger))
            })
            .await?;

        let mut lines_by_header: HashMap<Uuid, Vec<JournalLine>> = HashMap::new();
        for line in all_lines {
            lines_by_header.entry(line.journal_header_id).or_default().push(line);
        }
        let accounts_by_id: HashMap<Uuid, &Account> = accounts.iter().map(|a| (a.id, a)).collect();
        let parties_by_id: HashMap<Uuid, &Party> = parties.iter().map(|p| (p.id, p)).collect();
        let tax_codes_by_id: HashMap<Uuid, &TaxCode> = tax_codes.iter().map(|t| (t.id, t)).collect();
        let dimensions_by_id: HashMap<Uuid, &Dimension> = dimensions.iter().map(|d| (d.id, d)).collect();
        let func_ccy = current.workspace.functional_currency.as_str();
        let entries: Vec<Value> = journals
            .into_iter()
            .map(|header| {
                let lines = lines_by_header.remove(&header.id).unwrap_or_default();
                let jwl = JournalWithLines { header, lines };
                serialize_journal_for_inertia(
                    &jwl,
                    func_ccy,
                    &accounts_by_id,
                    &parties_by_id,
                    &tax_codes_by_id,
                    &dimensions_by_id,
                )
            })
            .collect();
        let party_options: Vec<Value> = parties
            .iter()
            .map(|p| json!({ "id": p.id, "name": p.name, "party_type": p.party_type }))
            .collect();
        let department_options: Vec<Value> = dimensions
            .iter()
            .filter(|d| d.dimension_type == "department")
            .map(|d| json!({ "id": d.id, "name": d.name }))
            .collect();
        let location_options: Vec<Value> = dimensions
            .iter()
            .filter(|d| d.dimension_type == "location")
            .map(|d| json!({ "id": d.id, "name": d.name }))
            .collect();
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        return Ok(inertia
            .render(
                "Transactions/Index",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    can_draft => can_draft,
                    can_post => can_post,
                    can_void => can_void,
                    can_close_period => can_close_period,
                    date_range => ledger.date_range,
                    accounts => accounts,
                    parties => party_options,
                    departments => department_options,
                    locations => location_options,
                    account_balances => ledger.account_balances,
                    rows => ledger.rows,
                    opening_balance => ledger.opening_balance,
                    groups => ledger.groups,
                    entries => entries,
                    initialView => initial_view,
                },
            )
            .into_response());
    }

    let (journals, accounts, parties, dimensions, ledger) =
        with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
            let journals = JournalService::list_journals(ws_id, JournalListFilter::default()).await?;
            let (accounts, parties, _tax_codes, dimensions) = load_transaction_form_options(ws_id).await?;
            let ledger = LedgerReadService::query(
                &LedgerReadContext {
                    workspace_id: ws_id,
                    timezone: &timezone,
                    functional_currency: &functional_currency,
                    accounts: &accounts,
                    parties: &parties,
                    dimensions: &dimensions,
                },
                &filter,
            )
            .await?;
            Ok((journals, accounts, parties, dimensions, ledger))
        })
        .await?;

    let party_options: Vec<Value> = parties
        .iter()
        .map(|p| json!({ "id": p.id, "name": p.name, "party_type": p.party_type }))
        .collect();
    let department_options: Vec<Value> = dimensions
        .iter()
        .filter(|d| d.dimension_type == "department")
        .map(|d| json!({ "id": d.id, "name": d.name }))
        .collect();
    let location_options: Vec<Value> = dimensions
        .iter()
        .filter(|d| d.dimension_type == "location")
        .map(|d| json!({ "id": d.id, "name": d.name }))
        .collect();

    Ok(Json(json!({
        "transactions": journals,
        "can_draft": can_draft,
        "can_post": can_post,
        "can_void": can_void,
        "can_close_period": can_close_period,
        "date_range": ledger.date_range,
        "accounts": accounts,
        "parties": party_options,
        "departments": department_options,
        "locations": location_options,
        "account_balances": ledger.account_balances,
        "rows": ledger.rows,
        "opening_balance": ledger.opening_balance,
        "groups": ledger.groups,
    }))
    .into_response())
}

pub async fn grouped_page(
    auth: Auth<User>,
    Params(params): Params<WorkspaceGroupedAccountParam>,
    Query(q): Query<TransactionsIndexQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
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
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(DEFAULT_GROUP_LIMIT);
    let ws_id = current.workspace.id;
    let timezone = current.workspace.timezone.clone();
    let functional_currency = current.workspace.functional_currency.clone();
    let account_id = params.account_id;

    let page = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        let (accounts, parties, _tax_codes, dimensions) = load_transaction_form_options(ws_id).await?;
        LedgerReadService::grouped_page(
            &LedgerReadContext {
                workspace_id: ws_id,
                timezone: &timezone,
                functional_currency: &functional_currency,
                accounts: &accounts,
                parties: &parties,
                dimensions: &dimensions,
            },
            account_id,
            &filter,
            offset,
            limit,
        )
        .await
    })
    .await?;

    Ok(Json(page).into_response())
}

pub async fn create(
    auth: Auth<User>,
    inertia: Inertia,
    Query(q): Query<TransactionsCreateQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let is_inertia = wants_inertia_or_html(&request);
    let initial_tab = match q.tab.as_deref() {
        Some("pay_in") => "pay_in",
        Some("pay_out") => "pay_out",
        Some("transfer") => "transfer",
        _ => "journal",
    };

    let ws_id = current.workspace.id;
    let (accounts, parties, tax_codes, dimensions) =
        with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
            load_transaction_form_options(ws_id).await
        })
        .await?;

    if is_inertia {
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        return Ok(inertia
            .render(
                "Transactions/Create",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    accounts => accounts,
                    parties => parties,
                    taxCodes => tax_codes,
                    dimensions => dimensions,
                    initialTab => initial_tab,
                },
            )
            .into_response());
    }

    Ok(Json(json!({
        "accounts": accounts,
        "parties": parties,
        "taxCodes": tax_codes,
        "dimensions": dimensions,
        "initialTab": initial_tab,
    }))
    .into_response())
}

pub async fn show(
    auth: Auth<User>,
    inertia: Inertia,
    Params(WorkspaceTransactionParam { id, .. }): Params<WorkspaceTransactionParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let is_inertia = wants_inertia_or_html(&request);
    let ws_id = current.workspace.id;

    if is_inertia {
        let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
            let journal = JournalService::get_journal(ws_id, id).await?;
            let (accounts, parties, tax_codes, dimensions) = load_transaction_form_options(ws_id).await?;
            Ok((journal, accounts, parties, tax_codes, dimensions))
        })
        .await;
        let (journal, accounts, parties, tax_codes, dimensions) = map_domain_err(res)?;
        let accounts_by_id: HashMap<Uuid, &Account> = accounts.iter().map(|a| (a.id, a)).collect();
        let parties_by_id: HashMap<Uuid, &Party> = parties.iter().map(|p| (p.id, p)).collect();
        let tax_codes_by_id: HashMap<Uuid, &TaxCode> = tax_codes.iter().map(|t| (t.id, t)).collect();
        let dimensions_by_id: HashMap<Uuid, &Dimension> = dimensions.iter().map(|d| (d.id, d)).collect();
        let entry = serialize_journal_for_inertia(
            &journal,
            &current.workspace.functional_currency,
            &accounts_by_id,
            &parties_by_id,
            &tax_codes_by_id,
            &dimensions_by_id,
        );
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        return Ok(inertia
            .render(
                "Transactions/Show",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    entry => entry,
                    accounts => accounts,
                    parties => parties,
                    taxCodes => tax_codes,
                    dimensions => dimensions,
                },
            )
            .into_response());
    }

    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        JournalService::get_journal(ws_id, id).await
    })
    .await;

    let journal = map_domain_err(res)?;
    Ok(Json(json!({ "transaction": journal })).into_response())
}

pub async fn batch(
    auth: Auth<User>,
    input: ValidRequest<BatchTransactionsPayload>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    if input.entries.is_empty() {
        laravel::abort!(422, "At least one transaction entry is required");
    }

    let any_post = input.entries.iter().any(|e| e.post);
    if any_post {
        user.authorize(WorkspacePolicy::post_journals, &current.workspace)
            .await?;
    } else {
        user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
            .await?;
    }

    let mut parsed: Vec<(CreateJournalInput, bool)> = Vec::with_capacity(input.entries.len());
    for entry in &input.entries {
        let entry_date = parse_date(&entry.entry_date)?;
        let tx_type: TransactionKind = match entry.transaction_type.parse() {
            Ok(k) => k,
            Err(e) => laravel::abort!(422, "{e}"),
        };
        let exchange_rate = parse_optional_decimal(entry.exchange_rate.as_deref())?;
        let currency_code = entry
            .currency_code
            .clone()
            .unwrap_or_else(|| current.workspace.functional_currency.clone());
        let is_foreign = !currency_code.eq_ignore_ascii_case(&current.workspace.functional_currency);
        let lines = parse_lines(&entry.lines, is_foreign)?;
        parsed.push((
            CreateJournalInput {
                entry_date,
                transaction_type: tx_type,
                description: entry.description.clone(),
                reference: entry.reference.clone(),
                currency_code,
                exchange_rate,
                party_id: entry.party_id,
                idempotency_key: entry.idempotency_key.clone(),
                lines,
            },
            entry.post,
        ));
    }

    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let actor_id = user.id as i64;
    let role = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), role, async move |_ctx| {
        let mut created = Vec::with_capacity(parsed.len());
        for (item, should_post) in parsed {
            PeriodCloseService::assert_date_open(ws_id, item.entry_date).await?;
            let jwl = JournalService::create_journal(ws_id, &func_ccy, actor_id, item, should_post).await?;
            created.push(jwl);
        }
        Ok(created)
    })
    .await;

    let created = map_domain_err(res)?;
    Ok((StatusCode::CREATED, Json(json!({ "transactions": created }))))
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
    let currency_code = input
        .currency_code
        .clone()
        .unwrap_or_else(|| current.workspace.functional_currency.clone());
    let is_foreign = !currency_code.eq_ignore_ascii_case(&current.workspace.functional_currency);
    let lines = parse_lines(&input.lines, is_foreign)?;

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
    crate::http::json::require_json_content_type(&request)?;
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

    let draft_currency = input
        .currency_code
        .clone()
        .unwrap_or_else(|| current.workspace.functional_currency.clone());
    let is_foreign = !draft_currency.eq_ignore_ascii_case(&current.workspace.functional_currency);
    let draft_input = UpdateDraftInput {
        entry_date: parse_date(raw_date)?,
        description: description.clone(),
        reference: input.reference.clone(),
        currency_code: draft_currency,
        exchange_rate: parse_optional_decimal(input.exchange_rate.as_deref())?,
        party_id: input.party_id,
        lines: parse_lines(raw_lines, is_foreign)?,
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
            let rep_currency = rep
                .currency_code
                .clone()
                .unwrap_or_else(|| current.workspace.functional_currency.clone());
            let is_foreign = !rep_currency.eq_ignore_ascii_case(&current.workspace.functional_currency);
            Some(CreateJournalInput {
                entry_date: parse_date(&rep.entry_date)?,
                transaction_type: tx_type,
                description: rep.description.clone(),
                reference: rep.reference.clone(),
                currency_code: rep_currency,
                exchange_rate: parse_optional_decimal(rep.exchange_rate.as_deref())?,
                party_id: rep.party_id,
                idempotency_key: None,
                lines: parse_lines(&rep.lines, is_foreign)?,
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

fn parse_lines(raw_lines: &[TransactionLinePayload], is_foreign: bool) -> laravel::Result<Vec<JournalLineInput>> {
    let zero = laravel::numeric::Decimal::from(0_i64);
    let mut out = Vec::with_capacity(raw_lines.len());
    for l in raw_lines {
        let has_foreign = is_foreign
            && (l.foreign_debit.as_deref().is_some_and(|s| !s.trim().is_empty())
                || l.foreign_credit.as_deref().is_some_and(|s| !s.trim().is_empty()));
        let debit_src = if has_foreign {
            l.foreign_debit.as_deref()
        } else {
            l.debit.as_deref()
        };
        let credit_src = if has_foreign {
            l.foreign_credit.as_deref()
        } else {
            l.credit.as_deref()
        };
        let debit = match debit_src {
            Some(s) if !s.trim().is_empty() => match parse_strict_decimal(s) {
                Ok(d) => d,
                Err(e) => laravel::abort!(422, "{e}"),
            },
            _ => zero.clone(),
        };
        let credit = match credit_src {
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
