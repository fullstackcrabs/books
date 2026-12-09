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
            // Deferred constraint triggers must validate while the tenant role and GUCs
            // are still active; teardown before commit otherwise makes RLS hide the rows they validate.
            // Restore their initially-deferred mode afterward so nested transactions do not leak immediate checks.
            db::query!(
                tx,
                "DO $$
                 DECLARE
                     deferred_constraint_names TEXT;
                 BEGIN
                     SELECT string_agg(format('%I.%I', nspname, conname), ',')
                       INTO deferred_constraint_names
                       FROM pg_constraint
                       JOIN pg_namespace ON pg_namespace.oid = pg_constraint.connamespace
                      WHERE condeferrable AND condeferred;
                     IF deferred_constraint_names IS NOT NULL THEN
                         EXECUTE 'SET CONSTRAINTS ' || deferred_constraint_names || ' IMMEDIATE';
                         EXECUTE 'SET CONSTRAINTS ' || deferred_constraint_names || ' DEFERRED';
                     END IF;
                 END
                 $$"
            )
            .statement()
            .await?;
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
///
/// When `ADMIN_DATABASE_URL` is configured to a distinct `BYPASSRLS` connection,
/// routes the transaction through the named `admin` connection; otherwise uses the
/// default connection (preserving `refresh_database()` transaction visibility in tests).
pub async fn with_admin_context<T, F, Fut>(f: F) -> laravel::Result<T>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    let use_named_admin = match (
        std::env::var("ADMIN_DATABASE_URL").ok(),
        std::env::var("DATABASE_URL").ok(),
    ) {
        (Some(admin), Some(default)) => !admin.is_empty() && admin != default,
        (Some(admin), None) => !admin.is_empty(),
        _ => false,
    };

    if use_named_admin {
        let admin = db::connection("admin")?;
        admin.transaction(async move |_tx| f().await).await
    } else {
        db::transaction(async move |_tx| f().await).await
    }
}
