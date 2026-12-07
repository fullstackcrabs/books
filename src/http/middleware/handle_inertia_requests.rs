use laravel::config::app::Environment;
use laravel::db;
use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use serde_json::{Value, json};

use crate::models::{AiCapabilities, User};
use crate::tenancy::{CurrentWorkspace, with_admin_context};

pub struct HandleInertiaRequests;

#[derive(db::FromRow)]
struct SharedWorkspaceRow {
    id: Uuid,
    name: String,
    slug: String,
    functional_currency: String,
    timezone: String,
    role: String,
    books_closed_through: Option<Date>,
    has_accounts: bool,
}

impl inertia::Middleware for HandleInertiaRequests {
    fn version(&self) -> Option<String> {
        matches!(laravel::config().app.env, Environment::Testing).then(String::new)
    }

    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;
        let auth_prop = json!({
            "user": user.as_ref().map(|u| json!({
                "id": u.id.to_string(),
                "name": u.name,
                "email": u.email,
            })),
        });

        let workspaces_prop: Vec<Value> = if let Some(ref u) = user {
            let uid = u.id as i64;
            let rows: Vec<SharedWorkspaceRow> = with_admin_context(async move || {
                db::query!(
                    "SELECT w.id, w.name, w.slug, w.functional_currency, w.timezone,
                            wm.role, w.books_closed_through,
                            EXISTS(SELECT 1 FROM accounts a WHERE a.workspace_id = w.id) AS has_accounts
                     FROM workspaces w
                     INNER JOIN workspace_members wm ON wm.workspace_id = w.id
                     WHERE wm.user_id = {uid}
                     ORDER BY w.created_at ASC"
                )
                .select_as()
                .await
            })
            .await?;

            rows.into_iter()
                .map(|r| {
                    json!({
                        "id": r.id,
                        "name": r.name,
                        "slug": r.slug,
                        "functional_currency": r.functional_currency,
                        "timezone": r.timezone,
                        "role": r.role,
                        "closed_through": r.books_closed_through,
                        "has_accounts": r.has_accounts,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

        let current_ws = request.extension::<CurrentWorkspace>().cloned();
        let workspace_prop = current_ws.as_ref().map(|cw| {
            let has_accounts = workspaces_prop
                .iter()
                .find(|w| w["id"] == json!(cw.workspace.id))
                .and_then(|w| w["has_accounts"].as_bool())
                .unwrap_or(true);
            json!({
                "id": cw.workspace.id,
                "name": cw.workspace.name,
                "slug": cw.workspace.slug,
                "functional_currency": cw.workspace.functional_currency,
                "timezone": cw.workspace.timezone,
                "role": cw.role,
                "closed_through": cw.workspace.books_closed_through,
                "has_accounts": has_accounts,
            })
        });
        let realtime_prop = current_ws.as_ref().map(|cw| {
            json!({
                "channel": format!("private-workspaces.{}", cw.workspace.id),
                "transport": "reverb",
            })
        });

        // Workspace routes attach CurrentWorkspace below this middleware, so resolve the
        // workspace from the URL against the user's memberships instead.
        let ai_workspace_id = workspace_slug_from_path(request.uri().path()).and_then(|slug| {
            workspaces_prop
                .iter()
                .find(|w| w["slug"] == slug)
                .and_then(|w| w["id"].as_str())
                .and_then(|id| id.parse::<Uuid>().ok())
        });
        let ai_prop = match ai_workspace_id {
            Some(workspace_id) => Some(json!({ "capabilities": AiCapabilities::for_workspace(workspace_id).await? })),
            None => None,
        };

        Ok(props! {
            name => laravel::config().app.name.clone(),
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
            auth => auth_prop,
            workspaces => workspaces_prop,
            workspace => workspace_prop,
            realtime => realtime_prop,
            ai => ai_prop,
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}

fn workspace_slug_from_path(path: &str) -> Option<&str> {
    let mut segments = path.trim_start_matches('/').split('/');
    match (segments.next(), segments.next()) {
        (Some("w"), Some(slug)) if !slug.is_empty() => Some(slug),
        _ => None,
    }
}
