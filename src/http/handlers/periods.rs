use laravel::auth::{Auth, Authorizable};
use laravel::http::Json;
use laravel::time::civil::Date;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::PeriodCloseService;
use crate::http::handlers::workspaces::current_workspace;
use crate::models::{User, WorkspacePolicy};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct ClosePeriodPayload {
    #[validate(required)]
    pub closed_through: String,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct ReopenPeriodPayload {
    #[serde(default)]
    pub new_closed_through: Option<String>,
    #[validate(required, max_length(500))]
    pub reason: String,
}

pub async fn close(auth: Auth<User>, input: ValidRequest<ClosePeriodPayload>) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::close_periods, &current.workspace)
        .await?;

    let closed_through: Date = match input.closed_through.trim().parse() {
        Ok(d) => d,
        Err(_) => laravel::abort!(422, "Invalid closed_through date (expected YYYY-MM-DD)"),
    };

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        PeriodCloseService::close_period(ws_id, closed_through, actor_id).await
    })
    .await;

    let date = match res {
        Ok(d) => d,
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok(Json(json!({ "books_closed_through": date })))
}

pub async fn reopen(auth: Auth<User>, input: ValidRequest<ReopenPeriodPayload>) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    // Reopening a closed period is owner-only per v1 RBAC & review-spec §A4.
    user.authorize(WorkspacePolicy::manage_owners, &current.workspace)
        .await?;

    let target: Option<Date> = match input.new_closed_through.as_deref() {
        Some(raw) if !raw.trim().is_empty() => match raw.trim().parse() {
            Ok(d) => Some(d),
            Err(_) => laravel::abort!(422, "Invalid new_closed_through date (expected YYYY-MM-DD)"),
        },
        _ => None,
    };

    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let reason = input.reason.clone();
    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        PeriodCloseService::reopen_period(ws_id, target, &reason, actor_id).await
    })
    .await;

    let updated = match res {
        Ok(d) => d,
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok(Json(json!({ "books_closed_through": updated })))
}
