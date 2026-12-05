use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::prelude::{Params, Query};
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use laravel::validation::{Valid, ValidRequest, Validate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounting::{
    AccountService, CoaPreset, ReportService, apply_coa_preset, date_in_timezone, is_valid_timezone,
    normalize_currency, seed_ph_bir_tax_codes,
};
use crate::models::{User, Workspace, WorkspaceMember, WorkspacePolicy, WorkspaceRole};
use crate::tenancy::{CurrentWorkspace, with_admin_context, with_workspace_context};
use crate::webhooks::{WebhookService, WorkspaceApiTokenService};

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct CreateWorkspaceInput {
    #[validate(required, max_length(120))]
    pub name: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub functional_currency: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub coa_preset: Option<String>,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct UpdateMemberRoleInput {
    #[validate(required)]
    pub role: String,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct UpdateWorkspaceSettingsInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub fiscal_year_start_month: Option<i16>,
    #[serde(default)]
    pub functional_currency: Option<String>,
}

#[laravel::query]
pub struct SettingsPageQuery {
    #[serde(default)]
    pub tab: Option<String>,
}

#[derive(Serialize, laravel::db::FromRow)]
struct UserWorkspaceSummary {
    id: Uuid,
    name: String,
    slug: String,
    functional_currency: String,
    timezone: String,
    role: String,
}

#[derive(Serialize, laravel::db::FromRow)]
struct MemberSummary {
    id: Uuid,
    user_id: i64,
    name: String,
    email: String,
    role: String,
}

pub async fn index(auth: Auth<User>) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };

    let user_id = user.id as i64;
    let workspaces: Vec<UserWorkspaceSummary> = with_admin_context(async move || {
        db::query!(
            "SELECT w.id, w.name, w.slug, w.functional_currency, w.timezone, wm.role
             FROM workspaces w
             INNER JOIN workspace_members wm ON wm.workspace_id = w.id
             WHERE wm.user_id = {user_id}
             ORDER BY w.created_at ASC"
        )
        .select_as()
        .await
    })
    .await?;

    Ok(Json(json!({ "workspaces": workspaces })))
}

pub async fn store(
    auth: Auth<User>,
    input: ValidRequest<CreateWorkspaceInput>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let is_inertia = input.request().headers().contains_key("x-inertia");

    let currency = match normalize_currency(input.functional_currency.as_deref().unwrap_or("PHP")) {
        Ok(code) => code,
        Err(err) => laravel::abort!(422, "{err}"),
    };
    let timezone = input
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Asia/Manila")
        .to_string();
    if !is_valid_timezone(&timezone) {
        laravel::abort!(422, "Invalid IANA timezone: {timezone}");
    }

    let slug = input
        .slug
        .as_deref()
        .map(slugify)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| slugify(&input.name));

    if slug.is_empty() {
        laravel::abort!(422, "Workspace slug could not be derived from name");
    }

    let preset = match input.coa_preset.as_deref() {
        Some(raw) => raw.parse::<CoaPreset>().map_err(laravel::Error::msg)?,
        None if currency == "PHP" => CoaPreset::PhilippinesSmb,
        None => CoaPreset::GeneralSmallBusiness,
    };

    let ws_id = str::uuid();
    let member_id = str::uuid();
    let user_id = user.id as i64;
    let name = input.name.trim().to_string();

    let workspace_res: laravel::Result<Workspace> = with_admin_context(async move || {
        let ws: Workspace = db::query!(
            "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
             VALUES ({ws_id}, {name}, {slug}, {currency}, {timezone}, {user_id})
             RETURNING id, name, slug, functional_currency, timezone, fiscal_year_start_month,
                       coa_preset, tax_id, books_closed_through, created_by, created_at, updated_at"
        )
        .insert_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to create workspace"))?;

        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({member_id}, {ws_id}, {user_id}, 'owner')"
        )
        .insert()
        .await?;

        apply_coa_preset(ws_id, &ws.functional_currency, preset).await?;
        if preset == CoaPreset::PhilippinesSmb {
            seed_ph_bir_tax_codes(ws_id).await?;
        }

        Ok(ws)
    })
    .await;

    let workspace = match workspace_res {
        Ok(ws) => ws,
        Err(err) if db::is_unique_violation(&err) => {
            laravel::abort!(422, "A workspace with this slug already exists");
        }
        Err(err) => return Err(err),
    };

    if is_inertia {
        let location = format!("/w/{}", workspace.slug);
        return Ok((
            StatusCode::SEE_OTHER,
            [(laravel::http::header::LOCATION, location)],
        )
            .into_response());
    }

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "workspace": workspace,
            "role": WorkspaceRole::Owner,
        })),
    )
        .into_response())
}

pub fn wants_inertia_or_html(request: &Request) -> bool {
    if request.headers().contains_key("x-inertia") {
        return true;
    }
    request
        .headers()
        .get(laravel::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"))
}

pub async fn create(auth: Auth<User>, inertia: Inertia) -> laravel::Result<Response> {
    let Some(_user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    Ok(inertia
        .render(
            "Workspaces/Create",
            props! {
                defaultCurrency => "PHP",
                defaultTimezone => "Asia/Manila",
            },
        )
        .into_response())
}

pub fn shared_workspace_props(current: &CurrentWorkspace) -> (Value, Value) {
    let workspace = json!({
        "id": current.workspace.id,
        "name": current.workspace.name,
        "slug": current.workspace.slug,
        "functional_currency": current.workspace.functional_currency,
        "timezone": current.workspace.timezone,
        "role": current.role,
        "closed_through": current.workspace.books_closed_through,
        "has_accounts": true,
    });
    let realtime = json!({
        "channel": format!("private-workspaces.{}", current.workspace.id),
        "transport": "reverb",
    });
    (workspace, realtime)
}

pub async fn show(inertia: Inertia, request: Request) -> laravel::Result<Response> {
    let current = current_workspace(&request)?;
    let ws_id = current.workspace.id;
    let user_id = Some(current.member.user_id);
    let role = current.role;
    let is_inertia = wants_inertia_or_html(&request);
    let today = date_in_timezone(Timestamp::now(), &current.workspace.timezone);

    let (account_count, summary) = with_workspace_context(ws_id, user_id, role, async move |_ctx| {
        let count = db::query!("SELECT COUNT(*) FROM accounts")
            .scalar::<i64>()
            .await?
            .unwrap_or(0);
        let summary = ReportService::dashboard_summary(ws_id, today).await?;
        Ok((count, summary))
    })
    .await?;

    if is_inertia {
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        return Ok(inertia
            .render(
                "Dashboard/Index",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    summary => summary,
                },
            )
            .into_response());
    }

    Ok(Json(json!({
        "workspace": current.workspace,
        "role": current.role,
        "account_count": account_count,
        "summary": summary,
    }))
    .into_response())
}

pub async fn settings(
    auth: Auth<User>,
    inertia: Inertia,
    Query(q): Query<SettingsPageQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let is_inertia = wants_inertia_or_html(&request);
    let can_manage = current.role.can_manage_settings();
    let initial_tab = match q.tab.as_deref() {
        Some("members") => "members",
        Some("mappings") => "mappings",
        Some("webhooks") if can_manage => "webhooks",
        Some("tokens") if can_manage => "tokens",
        _ => "general",
    };

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    #[derive(db::FromRow)]
    struct SettingsMemberRow {
        id: Uuid,
        user_id: i64,
        name: String,
        email: String,
        role: String,
        created_at: Timestamp,
    }

    #[derive(db::FromRow)]
    struct SettingsInvitationRow {
        id: Uuid,
        email: String,
        role: String,
        is_expired: bool,
        accepted_at: Option<Timestamp>,
        revoked_at: Option<Timestamp>,
        expires_at: Timestamp,
        created_at: Timestamp,
        invited_by_name: Option<String>,
    }

    #[derive(db::FromRow)]
    struct SettingsMappingRow {
        id: Uuid,
        mapping_type: String,
        source_key: String,
        account_id: Uuid,
        account_name: String,
        account_number: String,
        bir_income_category: Option<String>,
        vat_classification: Option<String>,
        is_vat_exempt: bool,
        default_atc_code: Option<String>,
    }

    let (has_posted, members, invitations, mappings, accounts, webhooks, api_tokens) =
        with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
            let has_posted: bool = db::query!(
                "SELECT EXISTS(
                     SELECT 1 FROM journal_headers
                     WHERE workspace_id = {ws_id} AND status = 'posted'
                 )"
            )
            .scalar::<bool>()
            .await?
            .unwrap_or(false);

            let members: Vec<SettingsMemberRow> = db::query!(
                "SELECT wm.id, wm.user_id, u.name, u.email, wm.role, wm.created_at
                 FROM workspace_members wm
                 INNER JOIN users u ON u.id = wm.user_id
                 WHERE wm.workspace_id = {ws_id}
                 ORDER BY wm.created_at ASC"
            )
            .select_as()
            .await?;

            let invitations: Vec<SettingsInvitationRow> = if can_manage {
                db::query!(
                    "SELECT wi.id, wi.email, wi.role, (wi.expires_at <= now()) AS is_expired,
                            wi.accepted_at, wi.revoked_at, wi.expires_at, wi.created_at,
                            u.name AS invited_by_name
                     FROM workspace_invitations wi
                     LEFT JOIN users u ON u.id = wi.invited_by
                     WHERE wi.workspace_id = {ws_id}
                     ORDER BY wi.created_at DESC"
                )
                .select_as()
                .await?
            } else {
                Vec::new()
            };

            let mappings: Vec<SettingsMappingRow> = db::query!(
                "SELECT cm.id, cm.mapping_type, cm.source_key, cm.account_id,
                        a.name AS account_name, a.account_number,
                        a.bir_income_category, a.vat_classification,
                        a.is_vat_exempt, a.default_atc_code
                 FROM category_mappings cm
                 INNER JOIN accounts a ON a.id = cm.account_id
                 WHERE cm.workspace_id = {ws_id}
                 ORDER BY cm.mapping_type ASC, cm.source_key ASC"
            )
            .select_as()
            .await?;

            let accounts = AccountService::list(ws_id).await?;
            let webhooks = if can_manage {
                WebhookService::list_endpoints(ws_id).await?
            } else {
                Vec::new()
            };
            let api_tokens = if can_manage {
                WorkspaceApiTokenService::list(ws_id).await?
            } else {
                Vec::new()
            };

            Ok((
                has_posted,
                members,
                invitations,
                mappings,
                accounts,
                webhooks,
                api_tokens,
            ))
        })
        .await?;

    let member_items: Vec<Value> = members
        .into_iter()
        .map(|m| {
            json!({
                "id": m.id,
                "user_id": m.user_id.to_string(),
                "name": m.name,
                "email": m.email,
                "role": m.role,
                "joined_at": m.created_at.to_string(),
            })
        })
        .collect();

    let invitation_items: Vec<Value> = invitations
        .into_iter()
        .map(|i| {
            let status = if i.revoked_at.is_some() {
                "revoked"
            } else if i.accepted_at.is_some() {
                "accepted"
            } else if i.is_expired {
                "expired"
            } else {
                "pending"
            };
            json!({
                "id": i.id,
                "email": i.email,
                "role": i.role,
                "status": status,
                "expires_at": i.expires_at.to_string(),
                "created_at": i.created_at.to_string(),
                "invited_by_name": i.invited_by_name,
            })
        })
        .collect();

    let mapping_items: Vec<Value> = mappings
        .into_iter()
        .map(|m| {
            let full_key = format!("{}.{}", m.mapping_type, m.source_key);
            json!({
                "id": m.id,
                "mapping_key": full_key,
                "label": m.source_key.replace('_', " "),
                "description": format!("{} mapping for {}", m.mapping_type, m.source_key),
                "account_id": m.account_id,
                "account_name": m.account_name,
                "account_number": m.account_number,
                "bir_income_category": m.bir_income_category,
                "vat_classification": m.vat_classification,
                "is_vat_exempt": m.is_vat_exempt,
                "default_atc_code": m.default_atc_code,
            })
        })
        .collect();

    let account_options: Vec<Value> = accounts
        .into_iter()
        .map(|a| {
            json!({
                "id": a.id,
                "account_number": a.account_number,
                "name": a.name,
                "account_type": a.account_type,
                "subtype": a.subtype,
            })
        })
        .collect();

    let webhook_items: Vec<Value> = webhooks
        .into_iter()
        .map(|w| {
            json!({
                "id": w.id,
                "url": w.url,
                "description": w.description,
                "events": w.events,
                "is_active": w.is_active,
                "secret_preview": format!("••••{}", w.secret_last4),
                "created_at": w.created_at.to_string(),
            })
        })
        .collect();

    let api_token_items: Vec<Value> = api_tokens
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id,
                "workspace_id": t.workspace_id,
                "name": t.name,
                "token_last4": t.token_last4,
                "scopes": t.scopes,
                "last_used_at": t.last_used_at.map(|ts| ts.to_string()),
                "revoked_at": t.revoked_at.map(|ts| ts.to_string()),
                "created_at": t.created_at.to_string(),
            })
        })
        .collect();

    let fiscal_year_start_month = current.workspace.fiscal_year_start_month;

    if is_inertia {
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        return Ok(inertia
            .render(
                "Workspaces/Settings",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    initialTab => initial_tab,
                    hasPostedJournals => has_posted,
                    fiscalYearStartMonth => fiscal_year_start_month,
                    members => member_items,
                    invitations => invitation_items,
                    categoryMappings => mapping_items,
                    accounts => account_options,
                    webhooks => webhook_items,
                    apiTokens => api_token_items,
                },
            )
            .into_response());
    }

    Ok(Json(json!({
        "initialTab": initial_tab,
        "hasPostedJournals": has_posted,
        "fiscalYearStartMonth": fiscal_year_start_month,
        "members": member_items,
        "invitations": invitation_items,
        "categoryMappings": mapping_items,
        "accounts": account_options,
        "webhooks": webhook_items,
        "apiTokens": api_token_items,
    }))
    .into_response())
}

pub async fn update_settings(
    auth: Auth<User>,
    input: ValidRequest<UpdateWorkspaceSettingsInput>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let is_inertia = input.request().headers().contains_key("x-inertia");
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_settings, &current.workspace)
        .await?;

    let next_name: Option<String> = match input.name.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.len() > 160 {
                laravel::abort!(422, "Workspace name must be between 1 and 160 characters");
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    let next_timezone: Option<String> = match input.timezone.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if !is_valid_timezone(trimmed) {
                laravel::abort!(422, "Invalid IANA timezone: {trimmed}");
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    let next_fiscal_year_start_month: Option<i16> = match input.fiscal_year_start_month {
        Some(month) => {
            if !(1..=12).contains(&month) {
                laravel::abort!(422, "fiscal_year_start_month must be between 1 and 12");
            }
            Some(month)
        }
        None => None,
    };

    let next_currency: Option<String> = match input.functional_currency.as_deref() {
        Some(raw) => match normalize_currency(raw) {
            Ok(code) => Some(code),
            Err(err) => laravel::abort!(422, "{err}"),
        },
        None => None,
    };

    let ws_id = current.workspace.id;
    let actor_id = Some(user.id as i64);
    let role = current.role;

    let res: laravel::Result<Workspace> =
        with_workspace_context(ws_id, actor_id, role, async move |_ctx| {
            let current_currency: String = db::query!(
                "SELECT functional_currency FROM workspaces WHERE id = {ws_id} FOR UPDATE"
            )
            .scalar()
            .await?
            .ok_or_else(|| laravel::Error::msg("Workspace not found"))?;

            if let Some(ref requested_currency) = next_currency
                && requested_currency != &current_currency
            {
                let has_journals: bool = db::query!(
                    "SELECT EXISTS(
                         SELECT 1 FROM journal_headers WHERE workspace_id = {ws_id}
                     )"
                )
                .scalar::<bool>()
                .await?
                .unwrap_or(false);
                if has_journals {
                    return Err(laravel::Error::msg(
                        "Functional currency cannot be changed after journal entries exist",
                    ));
                }
            }

            db::query!(
                "UPDATE workspaces
                 SET name = COALESCE({next_name}, name),
                     timezone = COALESCE({next_timezone}, timezone),
                     fiscal_year_start_month = COALESCE({next_fiscal_year_start_month}, fiscal_year_start_month),
                     functional_currency = COALESCE({next_currency}, functional_currency),
                     updated_at = now()
                 WHERE id = {ws_id}
                 RETURNING id, name, slug, functional_currency, timezone, fiscal_year_start_month,
                           coa_preset, tax_id, books_closed_through, created_by, created_at, updated_at"
            )
            .update_returning_as()
            .await?
            .ok_or_else(|| laravel::Error::msg("Workspace not found"))
        })
        .await;

    let updated = match res {
        Ok(ws) => ws,
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("Functional currency cannot be changed") {
                laravel::abort!(422, "{msg}");
            }
            return Err(err);
        }
    };

    if is_inertia {
        let location = format!("/w/{}/settings", updated.slug);
        return Ok((
            StatusCode::SEE_OTHER,
            [(laravel::http::header::LOCATION, location)],
        )
            .into_response());
    }

    Ok(Json(json!({ "workspace": updated })).into_response())
}

pub async fn members_index(request: Request) -> laravel::Result<Json<Value>> {
    let current = current_workspace(&request)?;
    let ws_id = current.workspace.id;
    let user_id = Some(current.member.user_id);
    let role = current.role;

    let members: Vec<MemberSummary> = with_workspace_context(ws_id, user_id, role, async move |_ctx| {
        db::query!(
            "SELECT wm.id, wm.user_id, u.name, u.email, wm.role
                 FROM workspace_members wm
                 INNER JOIN users u ON u.id = wm.user_id
                 ORDER BY wm.created_at ASC"
        )
        .select_as()
        .await
    })
    .await?;

    Ok(Json(json!({ "members": members })))
}

pub async fn members_update_role(
    auth: Auth<User>,
    Params((_slug, member_id)): Params<(String, Uuid)>,
    input: ValidRequest<UpdateMemberRoleInput>,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_members, &current.workspace)
        .await?;

    let target_role: WorkspaceRole = input
        .role
        .parse()
        .map_err(|_| laravel::Error::msg("Invalid workspace role"))?;

    let ws_id = current.workspace.id;
    let actor_user_id = Some(user.id as i64);
    let actor_role = current.role;

    let target_member: Option<WorkspaceMember> =
        with_workspace_context(ws_id, actor_user_id, actor_role, async move |_ctx| {
            db::query!(
                "SELECT id, workspace_id, user_id, role, created_at, updated_at
                 FROM workspace_members
                 WHERE id = {member_id}"
            )
            .select_one_as()
            .await
        })
        .await?;

    let Some(target_member) = target_member else {
        laravel::abort!(404, "Member not found");
    };

    let existing_role = target_member.parsed_role()?;
    if existing_role == WorkspaceRole::Owner || target_role == WorkspaceRole::Owner {
        user.authorize(WorkspacePolicy::manage_owners, &current.workspace)
            .await?;
    }

    let role_str = target_role.as_str().to_string();
    let updated: WorkspaceMember = with_workspace_context(ws_id, actor_user_id, actor_role, async move |_ctx| {
        if existing_role == WorkspaceRole::Owner && target_role != WorkspaceRole::Owner {
            WorkspaceMember::ensure_not_last_owner(ws_id, member_id).await?;
        }

        let updated: WorkspaceMember = db::query!(
            "UPDATE workspace_members
                 SET role = {role_str}, updated_at = now()
                 WHERE id = {member_id}
                 RETURNING id, workspace_id, user_id, role, created_at, updated_at"
        )
        .update_returning_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Member not found"))?;

        crate::events::MemberUpdated {
            workspace_id: ws_id,
            member_user_id: updated.user_id,
            action: "role_updated".into(),
            role: Some(updated.role.clone()),
            occurred_at: crate::events::now_iso8601(),
        }
        .dispatch()
        .await?;

        Ok(updated)
    })
    .await?;

    Ok(Json(json!({ "member": updated })))
}

pub async fn members_destroy(
    auth: Auth<User>,
    Params((_slug, member_id)): Params<(String, Uuid)>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_members, &current.workspace)
        .await?;

    let ws_id = current.workspace.id;
    let actor_user_id = Some(user.id as i64);
    let actor_role = current.role;

    let target_member: Option<WorkspaceMember> =
        with_workspace_context(ws_id, actor_user_id, actor_role, async move |_ctx| {
            db::query!(
                "SELECT id, workspace_id, user_id, role, created_at, updated_at
                 FROM workspace_members
                 WHERE id = {member_id}"
            )
            .select_one_as()
            .await
        })
        .await?;

    let Some(target_member) = target_member else {
        laravel::abort!(404, "Member not found");
    };

    let existing_role = target_member.parsed_role()?;
    if existing_role == WorkspaceRole::Owner {
        user.authorize(WorkspacePolicy::manage_owners, &current.workspace)
            .await?;
    }

    with_workspace_context(ws_id, actor_user_id, actor_role, async move |_ctx| {
        if existing_role == WorkspaceRole::Owner {
            WorkspaceMember::ensure_not_last_owner(ws_id, member_id).await?;
        }

        let removed_user_id = target_member.user_id;
        db::query!("DELETE FROM workspace_members WHERE id = {member_id}")
            .delete()
            .await?;

        crate::events::MemberUpdated {
            workspace_id: ws_id,
            member_user_id: removed_user_id,
            action: "removed".into(),
            role: None,
            occurred_at: crate::events::now_iso8601(),
        }
        .dispatch()
        .await?;
        Ok(())
    })
    .await?;

    Ok(Json(json!({ "deleted": true })))
}

pub fn current_workspace(request: &Request) -> laravel::Result<CurrentWorkspace> {
    request
        .extension::<CurrentWorkspace>()
        .cloned()
        .ok_or_else(|| laravel::Error::msg("Workspace context missing from request"))
}

fn slugify(input: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in input.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    slug.trim_end_matches('-').to_string()
}
