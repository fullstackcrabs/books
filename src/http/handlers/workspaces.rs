use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::prelude::Params;
use laravel::str::{self, Uuid};
use laravel::time::{Timestamp, civil::Date};
use laravel::validation::{Valid, ValidRequest, Validate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounting::{CoaPreset, ReportService, apply_coa_preset, normalize_currency, seed_ph_bir_tax_codes};
use crate::models::{User, Workspace, WorkspaceMember, WorkspacePolicy, WorkspaceRole};
use crate::tenancy::{CurrentWorkspace, with_admin_context, with_workspace_context};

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
    Valid(input): Valid<CreateWorkspaceInput>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };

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

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "workspace": workspace,
            "role": WorkspaceRole::Owner,
        })),
    ))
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

pub fn shared_workspace_props(current: &CurrentWorkspace) -> (Value, Value) {
    let workspace = json!({
        "id": current.workspace.id,
        "name": current.workspace.name,
        "slug": current.workspace.slug,
        "functional_currency": current.workspace.functional_currency,
        "timezone": current.workspace.timezone,
        "role": current.role,
        "closed_through": current.workspace.books_closed_through,
    });
    let realtime = json!({
        "channel": format!("private-workspaces.{}", current.workspace.id),
    });
    (workspace, realtime)
}

pub async fn show(inertia: Inertia, request: Request) -> laravel::Result<Response> {
    let current = current_workspace(&request)?;
    let ws_id = current.workspace.id;
    let user_id = Some(current.member.user_id);
    let role = current.role;
    let is_inertia = wants_inertia_or_html(&request);
    let today = Timestamp::now().to_string()[..10]
        .parse::<Date>()
        .map_err(|e| laravel::Error::msg(format!("Failed to parse today date: {e}")))?;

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
