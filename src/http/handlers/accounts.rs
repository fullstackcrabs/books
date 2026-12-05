use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::prelude::Params;
use laravel::str::Uuid;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{AccountService, CategoryMappingService, CreateAccountInput, UpdateAccountInput};
use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props, wants_inertia_or_html};
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceItemParam {
    #[serde(rename = "slug")]
    pub _slug: String,
    pub id: Uuid,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct CreateAccountPayload {
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    #[validate(required, max_length(32))]
    pub account_number: String,
    #[validate(required, max_length(160))]
    pub name: String,
    #[validate(required)]
    pub account_type: String,
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub bir_income_category: Option<String>,
    #[serde(default)]
    pub vat_classification: Option<String>,
    #[serde(default)]
    pub is_vat_exempt: bool,
    #[serde(default)]
    pub default_atc_code: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct UpdateAccountPayload {
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    #[validate(required, max_length(160))]
    pub name: String,
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub bir_income_category: Option<String>,
    #[serde(default)]
    pub vat_classification: Option<String>,
    #[serde(default)]
    pub is_vat_exempt: bool,
    #[serde(default)]
    pub default_atc_code: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct UpdateCategoryMappingPayload {
    pub account_id: Uuid,
    #[serde(default)]
    pub tax_code_id: Option<Uuid>,
}

pub async fn index(auth: Auth<User>, inertia: Inertia, request: Request) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let is_inertia = wants_inertia_or_html(&request);
    let ws_id = current.workspace.id;
    let accounts = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        AccountService::list(ws_id).await
    })
    .await?;

    if is_inertia {
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        let preset_catalog = json!({
            "applied_preset_id": current.workspace.coa_preset,
            "recommended_preset_id": if current.workspace.functional_currency == "PHP" {
                "philippines_smb"
            } else {
                "general_small_business"
            },
            "presets": [
                {
                    "id": "philippines_smb",
                    "version": 1,
                    "label": "Philippines SMB (BIR Ready)",
                    "description": "5-digit Philippine SMB chart of accounts with BIR VAT, EWT, and Percentage Tax mappings.",
                    "industries": ["Services", "Retail", "Consulting", "Agency"],
                    "account_count": 29
                },
                {
                    "id": "general_small_business",
                    "version": 1,
                    "label": "General Small Business",
                    "description": "Clean international small-business chart of accounts for any functional currency.",
                    "industries": ["General", "SaaS", "Services"],
                    "account_count": 22
                }
            ]
        });
        return Ok(inertia
            .render(
                "Accounts/Index",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    accounts => accounts,
                    presetCatalog => preset_catalog,
                },
            )
            .into_response());
    }

    Ok(Json(json!({ "accounts": accounts })).into_response())
}

pub async fn store(
    auth: Auth<User>,
    input: ValidRequest<CreateAccountPayload>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let payload = CreateAccountInput {
        parent_id: input.parent_id,
        account_number: input.account_number.clone(),
        name: input.name.clone(),
        account_type: input.account_type.clone(),
        subtype: input.subtype.clone(),
        currency_code: input.currency_code.clone(),
        description: input.description.clone(),
        bir_income_category: input.bir_income_category.clone(),
        vat_classification: input.vat_classification.clone(),
        is_vat_exempt: input.is_vat_exempt,
        default_atc_code: input.default_atc_code.clone(),
    };

    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        AccountService::create(ws_id, &func_ccy, payload).await
    })
    .await;

    let account = match res {
        Ok(a) => a,
        Err(err) if db::is_unique_violation(&err) => {
            laravel::abort!(422, "An account with this account_number already exists");
        }
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok((StatusCode::CREATED, Json(json!({ "account": account }))))
}

pub async fn update(
    auth: Auth<User>,
    Params(WorkspaceItemParam { id, .. }): Params<WorkspaceItemParam>,
    input: ValidRequest<UpdateAccountPayload>,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let payload = UpdateAccountInput {
        parent_id: input.parent_id,
        name: input.name.clone(),
        subtype: input.subtype.clone(),
        description: input.description.clone(),
        bir_income_category: input.bir_income_category.clone(),
        vat_classification: input.vat_classification.clone(),
        is_vat_exempt: input.is_vat_exempt,
        default_atc_code: input.default_atc_code.clone(),
    };

    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        AccountService::update(ws_id, id, payload).await
    })
    .await;

    let account = match res {
        Ok(a) => a,
        Err(err) if err.to_string().contains("not found") => laravel::abort!(404, "{err}"),
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok(Json(json!({ "account": account })))
}

pub async fn destroy(
    auth: Auth<User>,
    Params(WorkspaceItemParam { id, .. }): Params<WorkspaceItemParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        AccountService::deactivate(ws_id, id).await
    })
    .await;

    let account = match res {
        Ok(a) => a,
        Err(err) if err.to_string().contains("not found") => laravel::abort!(404, "{err}"),
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok(Json(json!({ "account": account })))
}

pub async fn mappings_index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let mappings = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        CategoryMappingService::list(ws_id).await
    })
    .await?;

    Ok(Json(json!({ "category_mappings": mappings })))
}

pub async fn mappings_update(
    auth: Auth<User>,
    Params(WorkspaceItemParam { id, .. }): Params<WorkspaceItemParam>,
    input: ValidRequest<UpdateCategoryMappingPayload>,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let account_id = input.account_id;
    let tax_code_id = input.tax_code_id;

    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        CategoryMappingService::update_mapping(ws_id, id, account_id, tax_code_id).await
    })
    .await;

    let mapping = match res {
        Ok(m) => m,
        Err(err) if err.to_string().contains("not found") => laravel::abort!(404, "{err}"),
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok(Json(json!({ "category_mapping": mapping })))
}
