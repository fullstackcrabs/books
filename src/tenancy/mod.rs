use std::future::Future;

use laravel::db;
use laravel::str::Uuid;

use crate::models::{Workspace, WorkspaceMember, WorkspaceRole};

#[derive(Debug, Clone)]
pub struct WorkspaceContext {
    pub workspace_id: Uuid,
    pub user_id: Option<i64>,
    pub role: WorkspaceRole,
}

#[derive(Debug, Clone)]
pub struct CurrentWorkspace {
    pub workspace: Workspace,
    pub member: WorkspaceMember,
    pub role: WorkspaceRole,
}

/// Runs `f` inside a PostgreSQL transaction under the non-owner `app_runtime` role
/// with transaction-scoped (`is_local = true`) RLS context variables set.
pub async fn with_workspace_context<T, F, Fut>(
    workspace_id: Uuid,
    user_id: Option<i64>,
    role: WorkspaceRole,
    f: F,
) -> laravel::Result<T>
where
    F: FnOnce(WorkspaceContext) -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    let ws_id_str = workspace_id.to_string();
    let user_id_str = user_id.map(|id| id.to_string()).unwrap_or_default();
    let role_str = role.as_str().to_string();

    db::transaction(async move |tx| {
        db::query!(tx, "SET LOCAL ROLE app_runtime").statement().await?;

        db::query!(tx, "SELECT set_config('app.current_workspace_id', {ws_id_str}, true)")
            .statement()
            .await?;

        db::query!(tx, "SELECT set_config('app.current_user_id', {user_id_str}, true)")
            .statement()
            .await?;

        db::query!(tx, "SELECT set_config('app.current_user_role', {role_str}, true)")
            .statement()
            .await?;

        let result = f(WorkspaceContext {
            workspace_id,
            user_id,
            role,
        })
        .await;

        // Explicitly restore role and clear GUCs on success so nested transactions
        // (including savepoint-wrapped tests) never leak tenant context or app_runtime.
        if result.is_ok() {
            db::query!(tx, "SELECT set_config('app.current_workspace_id', '', true)")
                .statement()
                .await?;
            db::query!(tx, "SELECT set_config('app.current_user_id', '', true)")
                .statement()
                .await?;
            db::query!(tx, "SELECT set_config('app.current_user_role', '', true)")
                .statement()
                .await?;
            db::query!(tx, "RESET ROLE").statement().await?;
        }

        result
    })
    .await
}

/// Explicit admin-context transaction for context-free paths (workspace creation,
/// auth lookups, invitation token validation, seeding).
pub async fn with_admin_context<T, F, Fut>(f: F) -> laravel::Result<T>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    db::transaction(async move |_tx| f().await).await
}
