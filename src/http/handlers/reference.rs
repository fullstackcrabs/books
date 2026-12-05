use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{Json, Request, StatusCode};
use laravel::str;
use laravel::time::civil::Date;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{ExchangeRateService, parse_strict_decimal};
use crate::http::handlers::workspaces::current_workspace;
use crate::models::{Dimension, ExchangeRate, Party, User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct CreatePartyPayload {
    #[validate(required, max_length(160))]
    pub name: String,
    #[validate(required)]
    pub party_type: String,
    #[serde(default)]
    pub tax_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct CreateDimensionPayload {
    #[validate(required)]
    pub dimension_type: String,
    #[validate(required, max_length(32))]
    pub code: String,
    #[validate(required, max_length(160))]
    pub name: String,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct UpsertExchangeRatePayload {
    #[validate(required)]
    pub from_currency: String,
    #[validate(required)]
    pub to_currency: String,
    #[validate(required)]
    pub rate: String,
    #[validate(required)]
    pub effective_date: String,
    #[serde(default)]
    pub source: Option<String>,
}

pub async fn parties_index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let parties: Vec<Party> = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        db::query!(
            "SELECT id, workspace_id, name, party_type, tax_id, email, phone, address,
                        is_active, created_at, updated_at
                 FROM parties
                 WHERE workspace_id = {ws_id}
                 ORDER BY name ASC"
        )
        .select_as()
        .await
    })
    .await?;

    Ok(Json(json!({ "parties": parties })))
}

pub async fn parties_store(
    auth: Auth<User>,
    input: ValidRequest<CreatePartyPayload>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::draft_journals, &current.workspace)
        .await?;

    let ptype = input.party_type.trim().to_string();
    if !matches!(ptype.as_str(), "customer" | "vendor" | "employee" | "other") {
        laravel::abort!(422, "Invalid party_type '{ptype}'");
    }

    let ws_id = current.workspace.id;
    let id = str::uuid();
    let name = input.name.trim().to_string();
    let tax_id = input.tax_id.clone();
    let email = input.email.clone();
    let phone = input.phone.clone();
    let address = input.address.clone();

    let party: Party = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        db::query!(
            "INSERT INTO parties (id, workspace_id, name, party_type, tax_id, email, phone, address)
             VALUES ({id}, {ws_id}, {name}, {ptype}, {tax_id}, {email}, {phone}, {address})
             RETURNING id, workspace_id, name, party_type, tax_id, email, phone, address,
                       is_active, created_at, updated_at"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create party"))
    })
    .await?;

    Ok((StatusCode::CREATED, Json(json!({ "party": party }))))
}

pub async fn dimensions_index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let dimensions: Vec<Dimension> =
        with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
            db::query!(
                "SELECT id, workspace_id, dimension_type, code, name, is_active, created_at, updated_at
                 FROM dimensions
                 WHERE workspace_id = {ws_id}
                 ORDER BY dimension_type ASC, code ASC"
            )
            .select_as()
            .await
        })
        .await?;

    Ok(Json(json!({ "dimensions": dimensions })))
}

pub async fn dimensions_store(
    auth: Auth<User>,
    input: ValidRequest<CreateDimensionPayload>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let dtype = input.dimension_type.trim().to_string();
    if !matches!(dtype.as_str(), "department" | "location" | "class" | "project") {
        laravel::abort!(422, "Invalid dimension_type '{dtype}'");
    }

    let ws_id = current.workspace.id;
    let id = str::uuid();
    let code = input.code.trim().to_string();
    let name = input.name.trim().to_string();

    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        db::query!(
            "INSERT INTO dimensions (id, workspace_id, dimension_type, code, name)
             VALUES ({id}, {ws_id}, {dtype}, {code}, {name})
             RETURNING id, workspace_id, dimension_type, code, name, is_active, created_at, updated_at"
        )
        .insert_returning_as::<Dimension>()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create dimension"))
    })
    .await;

    let dim = match res {
        Ok(d) => d,
        Err(err) if db::is_unique_violation(&err) => {
            laravel::abort!(422, "A dimension with this type and code already exists");
        }
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok((StatusCode::CREATED, Json(json!({ "dimension": dim }))))
}

pub async fn exchange_rates_index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let rates: Vec<ExchangeRate> =
        with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
            db::query!(
                "SELECT id, workspace_id, from_currency, to_currency, rate, effective_date, source,
                        created_at, updated_at
                 FROM exchange_rates
                 WHERE workspace_id = {ws_id}
                 ORDER BY effective_date DESC, from_currency ASC"
            )
            .select_as()
            .await
        })
        .await?;

    Ok(Json(json!({ "exchange_rates": rates })))
}

pub async fn exchange_rates_store(
    auth: Auth<User>,
    input: ValidRequest<UpsertExchangeRatePayload>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let rate = match parse_strict_decimal(&input.rate) {
        Ok(r) => r,
        Err(e) => laravel::abort!(422, "{e}"),
    };
    let effective_date: Date = match input.effective_date.trim().parse() {
        Ok(d) => d,
        Err(_) => laravel::abort!(422, "Invalid effective_date (expected YYYY-MM-DD)"),
    };
    let source = input.source.clone().unwrap_or_else(|| "manual".to_string());
    if !matches!(source.as_str(), "manual" | "api") {
        laravel::abort!(422, "Invalid exchange rate source '{source}'");
    }

    let ws_id = current.workspace.id;
    let from = input.from_currency.clone();
    let to = input.to_currency.clone();
    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        ExchangeRateService::upsert_rate(ws_id, &from, &to, rate, effective_date, &source).await
    })
    .await;

    let record = match res {
        Ok(r) => r,
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok((StatusCode::CREATED, Json(json!({ "exchange_rate": record }))))
}
