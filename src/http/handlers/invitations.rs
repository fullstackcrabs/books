use laravel::auth::{Auth, Authorizable};
use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode};
use laravel::inertia::{Inertia, props};
use laravel::mail;
use laravel::prelude::Params;
use laravel::str::{self, Uuid};
use laravel::time::Timestamp;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::handlers::auth::sha256_hex;
use crate::http::handlers::workspaces::{current_workspace, wants_inertia_or_html};
use crate::mail::WorkspaceInvitationMailable;
use crate::models::{User, WorkspaceInvitation, WorkspacePolicy, WorkspaceRole};
use crate::tenancy::{with_admin_context, with_workspace_context};

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct CreateInvitationInput {
    #[transform(lowercase)]
    #[validate(required, email)]
    pub email: String,
    #[validate(required)]
    pub role: String,
}

#[derive(laravel::db::FromRow)]
struct InvitationDetailsRow {
    id: Uuid,
    workspace_id: Uuid,
    workspace_name: String,
    workspace_slug: String,
    functional_currency: String,
    email: String,
    role: String,
    invited_by_name: Option<String>,
    expires_at: Timestamp,
    is_expired: bool,
    accepted_at: Option<Timestamp>,
    revoked_at: Option<Timestamp>,
}

pub async fn store(
    auth: Auth<User>,
    input: ValidRequest<CreateInvitationInput>,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_members, &current.workspace)
        .await?;

    let invite_role: WorkspaceRole = input
        .role
        .parse()
        .map_err(|_| laravel::Error::msg("Invalid workspace role"))?;

    if invite_role == WorkspaceRole::Owner {
        user.authorize(WorkspacePolicy::manage_owners, &current.workspace)
            .await?;
    }

    let raw_token = str::random(40);
    let token_hash = sha256_hex(&raw_token);
    let invite_id = str::uuid();
    let ws_id = current.workspace.id;
    let actor_user_id = user.id as i64;
    let role_str = invite_role.as_str().to_string();
    let email = input.email.trim().to_lowercase();

    let invitation: Option<WorkspaceInvitation> =
        with_workspace_context(ws_id, Some(actor_user_id), current.role, async move |_ctx| {
            let already_member: bool = db::query!(
                "SELECT EXISTS(
                     SELECT 1
                     FROM workspace_members wm
                     INNER JOIN users u ON u.id = wm.user_id
                     WHERE wm.workspace_id = {ws_id}
                       AND LOWER(u.email) = {email}
                 )"
            )
            .scalar::<bool>()
            .await?
            .unwrap_or(false);

            if already_member {
                return Ok(None);
            }

            let created: WorkspaceInvitation = db::query!(
                "INSERT INTO workspace_invitations (
                     id, workspace_id, email, role, token_hash, invited_by, expires_at
                 )
                 VALUES (
                     {invite_id}, {ws_id}, {email}, {role_str}, {token_hash}, {actor_user_id},
                     now() + INTERVAL '7 days'
                 )
                 RETURNING id, workspace_id, email, role, token_hash, invited_by,
                           expires_at, accepted_at, revoked_at, created_at, updated_at"
            )
            .insert_returning_as()
            .await?
            .ok_or_else(|| laravel::Error::msg("Failed to create invitation"))?;

            Ok(Some(created))
        })
        .await?;

    let Some(invitation) = invitation else {
        laravel::abort!(422, "User is already a member of this workspace");
    };

    let app_url = std::env::var("APP_URL")
        .ok()
        .map(|u| {
            u.trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .trim_end_matches('/')
                .to_string()
        })
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "http://localhost:8000".to_string());
    let accept_url = format!("{app_url}/invitations/{raw_token}");
    let mailable = WorkspaceInvitationMailable {
        workspace_name: current.workspace.name.clone(),
        role: invite_role.as_str().to_string(),
        token: raw_token,
        accept_url,
    };
    mail::to(&invitation.email).send(mailable).await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "invitation": {
                "id": invitation.id,
                "workspace_id": invitation.workspace_id,
                "email": invitation.email,
                "role": invitation.role,
                "expires_at": invitation.expires_at,
            }
        })),
    ))
}

pub async fn show(inertia: Inertia, Params(token): Params<String>, request: Request) -> laravel::Result<Response> {
    let is_inertia = wants_inertia_or_html(&request);
    let raw_token = token.trim().to_string();
    let token_hash = sha256_hex(&raw_token);
    let row: Option<InvitationDetailsRow> = with_admin_context(async move || {
        db::query!(
            "SELECT wi.id, wi.workspace_id, w.name AS workspace_name, w.slug AS workspace_slug,
                    w.functional_currency, wi.email, wi.role, u.name AS invited_by_name,
                    wi.expires_at, (wi.expires_at <= now()) AS is_expired,
                    wi.accepted_at, wi.revoked_at
             FROM workspace_invitations wi
             INNER JOIN workspaces w ON w.id = wi.workspace_id
             LEFT JOIN users u ON u.id = wi.invited_by
             WHERE wi.token_hash = {token_hash}"
        )
        .select_one_as()
        .await
    })
    .await?;

    let Some(row) = row else {
        if is_inertia {
            return Ok(inertia
                .render(
                    "Invitations/Show",
                    props! {
                        invitation => Value::Null,
                        error => "This invitation link is invalid, expired, or has already been revoked.",
                    },
                )
                .into_response());
        }
        laravel::abort!(404, "Invitation not found");
    };

    let status = if row.revoked_at.is_some() {
        "revoked"
    } else if row.accepted_at.is_some() {
        "accepted"
    } else if row.is_expired {
        "expired"
    } else {
        "pending"
    };

    if is_inertia {
        let invitation = json!({
            "token": raw_token,
            "email": row.email,
            "role": row.role,
            "workspace_name": row.workspace_name,
            "workspace_slug": row.workspace_slug,
            "functional_currency": row.functional_currency,
            "invited_by_name": row.invited_by_name,
            "expires_at": row.expires_at.to_string(),
            "status": status,
        });
        return Ok(inertia
            .render(
                "Invitations/Show",
                props! {
                    invitation => invitation,
                    error => Value::Null,
                },
            )
            .into_response());
    }

    Ok(Json(json!({
        "invitation": {
            "id": row.id,
            "workspace_id": row.workspace_id,
            "workspace_name": row.workspace_name,
            "workspace_slug": row.workspace_slug,
            "functional_currency": row.functional_currency,
            "email": row.email,
            "role": row.role,
            "invited_by_name": row.invited_by_name,
            "expires_at": row.expires_at.to_string(),
            "status": status,
        }
    }))
    .into_response())
}

pub async fn accept(auth: Auth<User>, Params(token): Params<String>) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };

    let token_hash = sha256_hex(token.trim());
    let member_id = str::uuid();
    let user_id = user.id as i64;
    let user_email = user.email.to_lowercase();

    let outcome: Result<(String, String), (StatusCode, &'static str)> = with_admin_context(async move || {
        let row: Option<InvitationDetailsRow> = db::query!(
            "SELECT wi.id, wi.workspace_id, w.name AS workspace_name, w.slug AS workspace_slug,
                    w.functional_currency, wi.email, wi.role, u.name AS invited_by_name,
                    wi.expires_at, (wi.expires_at <= now()) AS is_expired,
                    wi.accepted_at, wi.revoked_at
             FROM workspace_invitations wi
             INNER JOIN workspaces w ON w.id = wi.workspace_id
             LEFT JOIN users u ON u.id = wi.invited_by
             WHERE wi.token_hash = {token_hash}"
        )
        .select_one_as()
        .await?;

        let Some(row) = row else {
            return Ok(Err((StatusCode::NOT_FOUND, "Invitation not found")));
        };

        if row.revoked_at.is_some() || row.accepted_at.is_some() || row.is_expired {
            return Ok(Err((StatusCode::GONE, "Invitation is no longer valid")));
        }

        if user_email != row.email.to_lowercase() {
            return Ok(Err((
                StatusCode::FORBIDDEN,
                "Invitation email does not match signed-in account",
            )));
        }

        let ws_id = row.workspace_id;
        let invite_id = row.id;
        let invite_role = row.role.clone();

        let existing_role: Option<String> = db::query!(
            "SELECT role FROM workspace_members
             WHERE workspace_id = {ws_id} AND user_id = {user_id}"
        )
        .scalar()
        .await?;

        if existing_role.is_some() {
            return Ok(Err((
                StatusCode::CONFLICT,
                "You are already a member of this workspace",
            )));
        }

        let updated = db::query!(
            "UPDATE workspace_invitations
             SET accepted_at = now(), updated_at = now()
             WHERE id = {invite_id}
               AND accepted_at IS NULL
               AND revoked_at IS NULL
               AND expires_at > now()"
        )
        .update()
        .await?;

        if updated == 0 {
            return Ok(Err((StatusCode::GONE, "Invitation is no longer valid")));
        }

        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({member_id}, {ws_id}, {user_id}, {invite_role})"
        )
        .insert()
        .await?;

        Ok(Ok((row.workspace_slug, row.role)))
    })
    .await?;

    let (workspace_slug, role) = match outcome {
        Ok(res) => res,
        Err((StatusCode::NOT_FOUND, msg)) => laravel::abort!(404, "{msg}"),
        Err((StatusCode::FORBIDDEN, msg)) => laravel::abort!(403, "{msg}"),
        Err((StatusCode::CONFLICT, msg)) => laravel::abort!(409, "{msg}"),
        Err((StatusCode::GONE, msg)) => laravel::abort!(410, "{msg}"),
        Err((_, msg)) => laravel::abort!(400, "{msg}"),
    };

    Ok(Json(json!({
        "accepted": true,
        "workspace_slug": workspace_slug,
        "role": role,
    })))
}
