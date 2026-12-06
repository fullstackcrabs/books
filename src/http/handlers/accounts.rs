use std::str::FromStr;

use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Redirect, Request, Response, StatusCode, header};
use laravel::inertia::{Inertia, props};
use laravel::prelude::Params;
use laravel::str::Uuid;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{
    AccountService, CategoryMappingService, CoaPreset, CreateAccountInput, ImportAccountRowInput, UpdateAccountInput,
    apply_coa_preset_with_options, preset_catalog, preview_coa_preset,
};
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
    #[serde(default)]
    pub account_number: Option<String>,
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

#[derive(Deserialize, Default, Validate)]
pub struct CoaPresetOptionsPayload {
    #[serde(default)]
    pub on_conflict: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct PreviewPresetPayload {
    #[validate(required)]
    pub preset_id: String,
    #[serde(default)]
    pub options: Option<CoaPresetOptionsPayload>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct ApplyPresetPayload {
    #[validate(required)]
    pub preset_id: String,
    #[serde(default)]
    pub expected_plan_hash: Option<String>,
    #[serde(default)]
    pub options: Option<CoaPresetOptionsPayload>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct ImportAccountsPayload {
    #[serde(default)]
    pub rows: Vec<ImportAccountRowInput>,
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
        let catalog = preset_catalog(
            current.workspace.coa_preset.as_deref(),
            &current.workspace.functional_currency,
        );
        return Ok(inertia
            .render(
                "Accounts/Index",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    accounts => accounts,
                    presetCatalog => catalog,
                },
            )
            .into_response());
    }

    Ok(Json(json!({ "accounts": accounts })).into_response())
}

pub async fn store(
    auth: Auth<User>,
    input: ValidRequest<CreateAccountPayload>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let is_inertia = input.request().headers().contains_key("x-inertia");
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let ws_slug = current.workspace.slug.clone();
    let func_ccy = current.workspace.functional_currency.clone();
    let payload = CreateAccountInput {
        parent_id: input.parent_id,
        account_number: input.account_number.clone().unwrap_or_default(),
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

    if is_inertia {
        return Ok(Redirect::to(&format!("/w/{ws_slug}/accounts")).into_response());
    }

    Ok((StatusCode::CREATED, Json(json!({ "account": account }))).into_response())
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

pub async fn presets_index(auth: Auth<User>, request: Request) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let catalog = preset_catalog(
        current.workspace.coa_preset.as_deref(),
        &current.workspace.functional_currency,
    );
    Ok(Json(serde_json::to_value(catalog)?))
}

pub async fn presets_preview(
    auth: Auth<User>,
    input: ValidRequest<PreviewPresetPayload>,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let preset = match CoaPreset::from_str(input.preset_id.trim()) {
        Ok(p) => p,
        Err(err) => laravel::abort!(422, "{err}"),
    };
    let on_conflict = input
        .options
        .as_ref()
        .and_then(|o| o.on_conflict.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("renumber")
        .to_string();

    let ws_id = current.workspace.id;
    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        preview_coa_preset(ws_id, preset, &on_conflict).await
    })
    .await;

    let preview = match res {
        Ok(p) => p,
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok(Json(serde_json::to_value(preview)?))
}

pub async fn presets_apply(auth: Auth<User>, input: ValidRequest<ApplyPresetPayload>) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let is_inertia = input.request().headers().contains_key("x-inertia");
    let preset = match CoaPreset::from_str(input.preset_id.trim()) {
        Ok(p) => p,
        Err(err) => laravel::abort!(422, "{err}"),
    };
    let expected_plan_hash = input.expected_plan_hash.clone();
    let on_conflict = input
        .options
        .as_ref()
        .and_then(|o| o.on_conflict.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("renumber")
        .to_string();

    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        apply_coa_preset_with_options(ws_id, &func_ccy, preset, expected_plan_hash.as_deref(), &on_conflict).await
    })
    .await;

    let applied = match res {
        Ok(a) => a,
        Err(err) if err.to_string().contains("plan_hash mismatch") => laravel::abort!(409, "{err}"),
        Err(err) => laravel::abort!(422, "{err}"),
    };

    if is_inertia {
        let location = format!("/w/{}/accounts", current.workspace.slug);
        return Ok((StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response());
    }

    Ok(Json(serde_json::to_value(applied)?).into_response())
}

pub async fn import(auth: Auth<User>, input: ValidRequest<ImportAccountsPayload>) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let is_inertia = input.request().headers().contains_key("x-inertia");
    let ws_id = current.workspace.id;
    let func_ccy = current.workspace.functional_currency.clone();
    let rows = input.rows.clone();

    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        AccountService::import_atomic(ws_id, &func_ccy, rows).await
    })
    .await;

    let imported_accounts = match res {
        Ok(list) => list,
        Err(err) if db::is_unique_violation(&err) => {
            laravel::abort!(422, "An account with a duplicate account_number already exists");
        }
        Err(err) => laravel::abort!(422, "{err}"),
    };

    if is_inertia {
        let location = format!("/w/{}/accounts", current.workspace.slug);
        return Ok((StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response());
    }

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "imported": imported_accounts.len(),
            "skipped": 0,
            "failed": 0,
            "accounts": imported_accounts,
        })),
    )
        .into_response())
}
