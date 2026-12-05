use laravel::auth::{Auth, Authorizable};
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::prelude::{Params, Query};
use laravel::str::Uuid;
use laravel::time::{Timestamp, civil::Date};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{ReportService, TaxExportService};
use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props};
use crate::models::{User, WorkspacePolicy, WorkspaceRole};
use crate::tenancy::with_workspace_context;
use crate::webhooks::WorkspaceApiTokenService;

#[laravel::query]
pub struct TrialBalanceQuery {
    #[serde(default)]
    pub from: Option<String>,
    pub to: String,
    #[serde(default)]
    pub format: Option<String>,
}

#[laravel::query]
pub struct PeriodQuery {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub account_id: Option<Uuid>,
    #[serde(default)]
    pub format: Option<String>,
}

#[laravel::query]
pub struct AsOfQuery {
    pub as_of: String,
}

#[laravel::query]
pub struct FinancialsQuery {
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

#[laravel::query]
pub struct TaxSummaryQuery {
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

#[derive(Deserialize)]
pub struct ApiWorkspaceParam {
    pub workspace: String,
}

fn parse_date(raw: &str, field: &str) -> laravel::Result<Date> {
    match raw.trim().parse::<Date>() {
        Ok(d) => Ok(d),
        Err(e) => laravel::abort!(422, "Invalid {field} '{raw}': {e}"),
    }
}

fn csv_response(filename: &str, body: String) -> laravel::Result<Response> {
    let mut resp = Response::new((StatusCode::OK, body));
    resp.headers_mut().insert(
        laravel::http::header::CONTENT_TYPE,
        laravel::http::header::HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    resp.headers_mut().insert(
        laravel::http::header::CONTENT_DISPOSITION,
        laravel::http::header::HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            .map_err(laravel::Error::from)?,
    );
    Ok(resp)
}

pub async fn trial_balance(
    auth: Auth<User>,
    Query(q): Query<TrialBalanceQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let from = match q.from.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(parse_date(raw, "from")?),
        _ => None,
    };
    let to = parse_date(&q.to, "to")?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let report = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReportService::trial_balance(ws_id, from, to).await
    })
    .await?;

    if q.format.as_deref() == Some("csv") {
        let csv = ReportService::trial_balance_csv(&report);
        return csv_response("trial-balance.csv", csv);
    }

    Ok(laravel::http::IntoResponse::into_response(Json(json!(report))))
}

pub async fn profit_and_loss(
    auth: Auth<User>,
    Query(q): Query<PeriodQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let from = parse_date(&q.from, "from")?;
    let to = parse_date(&q.to, "to")?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReportService::profit_and_loss(ws_id, from, to).await
    })
    .await;

    match res {
        Ok(report) => Ok(Json(json!(report))),
        Err(e) => laravel::abort!(422, "{e}"),
    }
}

pub async fn balance_sheet(
    auth: Auth<User>,
    Query(q): Query<AsOfQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let as_of = parse_date(&q.as_of, "as_of")?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let report = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReportService::balance_sheet(ws_id, as_of).await
    })
    .await?;

    Ok(Json(json!(report)))
}

pub async fn general_ledger(
    auth: Auth<User>,
    Query(q): Query<PeriodQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let from = parse_date(&q.from, "from")?;
    let to = parse_date(&q.to, "to")?;
    let account_id = q.account_id;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReportService::general_ledger(ws_id, account_id, from, to).await
    })
    .await;

    let report = match res {
        Ok(r) => r,
        Err(e) => laravel::abort!(422, "{e}"),
    };

    if q.format.as_deref() == Some("csv") {
        let csv = ReportService::general_ledger_csv(&report);
        return csv_response("general-ledger.csv", csv);
    }

    Ok(laravel::http::IntoResponse::into_response(Json(json!(report))))
}

pub async fn cash_flow(
    auth: Auth<User>,
    Query(q): Query<PeriodQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let from = parse_date(&q.from, "from")?;
    let to = parse_date(&q.to, "to")?;

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        ReportService::cash_flow(ws_id, from, to).await
    })
    .await;

    match res {
        Ok(report) => Ok(Json(json!(report))),
        Err(e) => laravel::abort!(422, "{e}"),
    }
}

pub async fn tax_summary(
    auth: Auth<User>,
    inertia: Inertia,
    Query(q): Query<TaxSummaryQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let is_inertia = wants_inertia_or_html(&request);
    let today = Timestamp::now().to_string()[..10]
        .parse::<Date>()
        .map_err(|e| laravel::Error::msg(format!("Failed to parse today date: {e}")))?;
    let default_from = Date::new(today.year(), today.month(), 1)
        .map_err(|e| laravel::Error::msg(format!("Invalid month start: {e}")))?;

    let from = match q.from.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(raw) => parse_date(raw, "from")?,
        None => default_from,
    };
    let to = match q.to.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(raw) => parse_date(raw, "to")?,
        None => today,
    };

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res = with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
        TaxExportService::tax_summary(ws_id, from, to).await
    })
    .await;

    let report = match res {
        Ok(report) => report,
        Err(e) => laravel::abort!(422, "{e}"),
    };

    if is_inertia {
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        let from_str = from.to_string();
        let to_str = to.to_string();
        return Ok(inertia
            .render(
                "Tax/Summary",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    from => from_str,
                    to => to_str,
                    taxSummary => report,
                },
            )
            .into_response());
    }

    Ok(Json(json!(report)).into_response())
}

/// Versioned API endpoint for `buwiz-forms` (`GET /api/v1/workspaces/{workspace}/tax-summary?from=...&to=...`),
/// authenticated via workspace-scoped Bearer API token (`tax:read`).
pub async fn api_tax_summary(
    Params(ApiWorkspaceParam { workspace }): Params<ApiWorkspaceParam>,
    Query(q): Query<PeriodQuery>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(bearer) = request.bearer_token() else {
        laravel::abort!(401, "Bearer API token required");
    };

    let Some(ws_id) = WorkspaceApiTokenService::authenticate_for_workspace(&workspace, bearer, "tax:read").await?
    else {
        laravel::abort!(401, "Invalid or revoked workspace API token");
    };

    let from = parse_date(&q.from, "from")?;
    let to = parse_date(&q.to, "to")?;

    let res = with_workspace_context(ws_id, None, WorkspaceRole::Viewer, async move |_ctx| {
        TaxExportService::tax_summary(ws_id, from, to).await
    })
    .await;

    match res {
        Ok(report) => Ok(Json(json!(report))),
        Err(e) => laravel::abort!(422, "{e}"),
    }
}

fn wants_inertia_or_html(request: &Request) -> bool {
    if request.headers().contains_key("x-inertia") {
        return true;
    }
    request
        .headers()
        .get(laravel::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"))
}

/// Unified Inertia/JSON Financials page (`GET /w/{slug}/financials`) matching frontend M5's
/// `FinancialsPageProps` contract across all 5 canonical posted-only financial reports.
pub async fn financials(
    auth: Auth<User>,
    inertia: Inertia,
    Query(q): Query<FinancialsQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let is_inertia = wants_inertia_or_html(&request);
    let active_tab = match q.tab.as_deref() {
        Some("trial-balance") => "trial-balance",
        Some("profit-loss") => "profit-loss",
        Some("balance-sheet") => "balance-sheet",
        Some("general-ledger") => "general-ledger",
        Some("cash-flow") => "cash-flow",
        _ => "profit-loss",
    };

    let today = Timestamp::now().to_string()[..10]
        .parse::<Date>()
        .map_err(|e| laravel::Error::msg(format!("Failed to parse today date: {e}")))?;
    let default_from = Date::new(today.year(), today.month(), 1)
        .map_err(|e| laravel::Error::msg(format!("Invalid month start: {e}")))?;

    let from = match q.from.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(raw) => parse_date(raw, "from")?,
        None => default_from,
    };
    let to = match q.to.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(raw) => parse_date(raw, "to")?,
        None => today,
    };
    if to < from {
        laravel::abort!(422, "Report end date must be on or after start date");
    }

    let ws_id = current.workspace.id;
    let uid = Some(current.member.user_id);
    let role = current.role;

    let (tb, pnl, bs, gl, cf) = with_workspace_context(ws_id, uid, role, async move |_ctx| {
        let tb = ReportService::trial_balance(ws_id, None, to).await?;
        let pnl = ReportService::profit_and_loss(ws_id, from, to).await?;
        let bs = ReportService::balance_sheet(ws_id, to).await?;
        let gl = ReportService::general_ledger(ws_id, None, from, to).await?;
        let cf = ReportService::cash_flow(ws_id, from, to).await?;
        Ok((tb, pnl, bs, gl, cf))
    })
    .await?;

    let map_line = |r: &crate::accounting::reports::AccountAmountRow| {
        json!({
            "account_id": r.account_id,
            "code": r.account_number,
            "name": r.account_name,
            "account_type": r.account_type,
            "subtype": r.subtype,
            "amount": r.amount,
        })
    };

    let trial_balance = json!({
        "as_of": to.to_string(),
        "rows": tb.rows.iter().map(|r| {
            let net = r.total_debit.clone() - r.total_credit.clone();
            json!({
                "account_id": r.account_id,
                "code": r.account_number,
                "name": r.account_name,
                "account_type": r.account_type,
                "debit": r.total_debit,
                "credit": r.total_credit,
                "net_balance": net,
            })
        }).collect::<Vec<_>>(),
        "total_debit": tb.total_debits,
        "total_credit": tb.total_credits,
    });

    let mut other_income_expense: Vec<Value> = pnl.other_income.iter().map(map_line).collect();
    for oe in &pnl.other_expenses {
        other_income_expense.push(json!({
            "account_id": oe.account_id,
            "code": oe.account_number,
            "name": oe.account_name,
            "account_type": oe.account_type,
            "subtype": oe.subtype,
            "amount": -oe.amount.clone(),
        }));
    }

    let profit_loss = json!({
        "from": from.to_string(),
        "to": to.to_string(),
        "revenue": pnl.revenue.iter().map(map_line).collect::<Vec<_>>(),
        "total_revenue": pnl.total_revenue,
        "cost_of_goods_sold": pnl.cost_of_revenue.iter().map(map_line).collect::<Vec<_>>(),
        "total_cogs": pnl.total_cost_of_revenue,
        "gross_profit": pnl.gross_profit,
        "operating_expenses": pnl.expenses.iter().map(map_line).collect::<Vec<_>>(),
        "total_operating_expenses": pnl.total_expenses,
        "other_income_expense": other_income_expense,
        "total_other": pnl.net_other_income,
        "net_income": pnl.net_income,
    });

    let balance_sheet = json!({
        "as_of": to.to_string(),
        "assets": bs.assets.iter().map(map_line).collect::<Vec<_>>(),
        "total_assets": bs.total_assets,
        "liabilities": bs.liabilities.iter().map(map_line).collect::<Vec<_>>(),
        "total_liabilities": bs.total_liabilities,
        "equity": bs.equity.iter().map(map_line).collect::<Vec<_>>(),
        "current_period_net_income": bs.current_earnings,
        "total_equity": bs.total_equity,
        "total_liabilities_and_equity": bs.liabilities_and_equity,
    });

    let general_ledger = json!({
        "from": from.to_string(),
        "to": to.to_string(),
        "accounts": gl.accounts.iter().map(|a| json!({
            "account_id": a.account_id,
            "code": a.account_number,
            "name": a.account_name,
            "account_type": a.account_type,
            "opening_balance": a.opening_balance,
            "closing_balance": a.closing_balance,
            "entries": a.lines.iter().map(|l| json!({
                "journal_id": l.journal_id,
                "entry_number": l.entry_number,
                "entry_date": l.entry_date.to_string(),
                "description": l.description,
                "reference": l.reference,
                "debit": l.debit,
                "credit": l.credit,
                "running_balance": l.running_balance,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });

    let mut operating_items = vec![json!({ "label": "Net Income", "amount": cf.net_income })];
    for item in &cf.operating_items {
        operating_items.push(json!({ "label": item.label, "amount": item.amount }));
    }

    let cash_flow = json!({
        "from": from.to_string(),
        "to": to.to_string(),
        "operating": {
            "label": "Operating Activities",
            "items": operating_items,
            "total": cf.operating_cash_flow,
        },
        "investing": {
            "label": "Investing Activities",
            "items": cf.investing_items.iter().map(|i| json!({ "label": i.label, "amount": i.amount })).collect::<Vec<_>>(),
            "total": cf.investing_cash_flow,
        },
        "financing": {
            "label": "Financing Activities",
            "items": cf.financing_items.iter().map(|i| json!({ "label": i.label, "amount": i.amount })).collect::<Vec<_>>(),
            "total": cf.financing_cash_flow,
        },
        "net_change_in_cash": cf.net_change_in_cash,
        "beginning_cash": cf.beginning_cash,
        "ending_cash": cf.ending_cash,
    });

    let from_str = from.to_string();
    let to_str = to.to_string();

    if is_inertia {
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        return Ok(inertia
            .render(
                "Financials/Index",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    activeTab => active_tab,
                    from => from_str,
                    to => to_str,
                    trialBalance => trial_balance,
                    profitLoss => profit_loss,
                    balanceSheet => balance_sheet,
                    generalLedger => general_ledger,
                    cashFlow => cash_flow,
                },
            )
            .into_response());
    }

    Ok(Json(json!({
        "activeTab": active_tab,
        "from": from_str,
        "to": to_str,
        "trialBalance": trial_balance,
        "profitLoss": profit_loss,
        "balanceSheet": balance_sheet,
        "generalLedger": general_ledger,
        "cashFlow": cash_flow,
    }))
    .into_response())
}
