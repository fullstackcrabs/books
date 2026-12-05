use laravel::testing::prelude::*;

use app::accounting::{CoaPreset, apply_coa_preset};
use app::models::WorkspaceRole;
use app::tenancy::with_workspace_context;
use laravel::db;
use laravel::hash;
use laravel::str::{self, Uuid};

const GLOBAL_NON_TENANT_TABLES: &[&str] = &[
    "migrations",
    "users",
    "password_reset_tokens",
    "sessions",
    "cache",
    "cache_locks",
    "jobs",
    "failed_jobs",
    "job_batches",
    "job_batch_jobs",
    "email_otp_codes",
    "refreshed_database",
];

#[derive(db::FromRow)]
struct TableRlsAuditRow {
    table_name: String,
    rls_enabled: bool,
    rls_forced: bool,
    policy_count: i64,
    null_bypass_policies: i64,
}

#[laravel::test]
async fn every_tenant_table_enforces_strict_force_rls_without_null_bypass(_app: Application) -> laravel::Result<()> {
    let rows: Vec<TableRlsAuditRow> = db::query!(
        "SELECT
             c.relname AS table_name,
             c.relrowsecurity AS rls_enabled,
             c.relforcerowsecurity AS rls_forced,
             (SELECT COUNT(*) FROM pg_policies p
              WHERE p.schemaname = 'public' AND p.tablename = c.relname) AS policy_count,
             (SELECT COUNT(*) FROM pg_policies p
              WHERE p.schemaname = 'public'
                AND p.tablename = c.relname
                AND (
                    COALESCE(p.qual, '') ILIKE '%IS NULL%'
                    OR COALESCE(p.with_check, '') ILIKE '%IS NULL%'
                )) AS null_bypass_policies
         FROM pg_class c
         INNER JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public'
           AND c.relkind = 'r'
         ORDER BY c.relname"
    )
    .select_as()
    .await?;

    let mut tenant_tables_checked = 0usize;
    for row in rows {
        if GLOBAL_NON_TENANT_TABLES.contains(&row.table_name.as_str()) {
            continue;
        }
        tenant_tables_checked += 1;
        assert!(
            row.rls_enabled,
            "Tenant table '{}' must have ENABLE ROW LEVEL SECURITY",
            row.table_name
        );
        assert!(
            row.rls_forced,
            "Tenant table '{}' must have FORCE ROW LEVEL SECURITY",
            row.table_name
        );
        assert!(
            row.policy_count > 0,
            "Tenant table '{}' has zero RLS policies",
            row.table_name
        );
        assert_eq!(
            row.null_bypass_policies, 0,
            "Tenant table '{}' has an illegal IS NULL RLS bypass policy",
            row.table_name
        );
    }

    assert!(
        tenant_tables_checked >= 21,
        "Expected at least 21 tenant tables audited, got {tenant_tables_checked}"
    );

    Ok(())
}

#[laravel::test]
async fn app_runtime_enforces_strict_tenant_isolation_and_zero_null_bypass(_app: Application) -> laravel::Result<()> {
    let pw = hash::make("password123").await?;
    let user_id: i64 = db::query!(
        "INSERT INTO users (name, email, password, created_at, updated_at)
         VALUES ('Tenant Tester', 'rls@example.com', {pw}, now(), now())
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .expect("inserted user id");

    let ws_a = str::uuid();
    let ws_b = str::uuid();
    for (ws_id, name, slug) in [
        (ws_a, "Workspace Alpha", "alpha-rls"),
        (ws_b, "Workspace Beta", "beta-rls"),
    ] {
        db::query!(
            "INSERT INTO workspaces (id, name, slug, functional_currency, timezone, created_by)
             VALUES ({ws_id}, {name}, {slug}, 'PHP', 'Asia/Manila', {user_id})"
        )
        .insert()
        .await?;

        let member_id = str::uuid();
        db::query!(
            "INSERT INTO workspace_members (id, workspace_id, user_id, role)
             VALUES ({member_id}, {ws_id}, {user_id}, 'owner')"
        )
        .insert()
        .await?;

        let secret_id = str::uuid();
        db::query!(
            "INSERT INTO workspace_secrets (id, workspace_id, name, secret_type, encrypted_value)
             VALUES ({secret_id}, {ws_id}, 'api_key', 'api_token', 'enc:secret')"
        )
        .insert()
        .await?;

        let invite_id = str::uuid();
        let token_hash = format!("hash-{ws_id}");
        db::query!(
            "INSERT INTO workspace_invitations (
                 id, workspace_id, email, role, token_hash, invited_by, expires_at
             )
             VALUES ({invite_id}, {ws_id}, 'invitee@example.com', 'viewer', {token_hash}, {user_id}, now() + INTERVAL '1 day')"
        )
        .insert()
        .await?;

        apply_coa_preset(ws_id, "PHP", CoaPreset::PhilippinesSmb).await?;
    }

    // 1. Without workspace context under app_runtime, ZERO rows are visible (no IS NULL bypass)
    //    and writes are rejected.
    db::transaction(async move |tx| {
        db::query!(tx, "SET LOCAL ROLE app_runtime").statement().await?;

        let accounts_count: i64 = db::query!(tx, "SELECT COUNT(*) FROM accounts")
            .scalar::<i64>()
            .await?
            .unwrap_or(-1);
        let secrets_count: i64 = db::query!(tx, "SELECT COUNT(*) FROM workspace_secrets")
            .scalar::<i64>()
            .await?
            .unwrap_or(-1);
        let members_count: i64 = db::query!(tx, "SELECT COUNT(*) FROM workspace_members")
            .scalar::<i64>()
            .await?
            .unwrap_or(-1);
        let invites_count: i64 = db::query!(tx, "SELECT COUNT(*) FROM workspace_invitations")
            .scalar::<i64>()
            .await?
            .unwrap_or(-1);

        assert_eq!(accounts_count, 0);
        assert_eq!(secrets_count, 0);
        assert_eq!(members_count, 0);
        assert_eq!(invites_count, 0);

        db::query!(tx, "RESET ROLE").statement().await?;
        Ok(())
    })
    .await?;

    // 2. Inside Workspace A context, only Workspace A rows are visible, and inserting
    //    into Workspace B fails under FORCE RLS.
    let (a_secrets, a_ws_ids): (i64, Vec<Uuid>) =
        with_workspace_context(ws_a, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
            let secrets: i64 = db::query!("SELECT COUNT(*) FROM workspace_secrets")
                .scalar::<i64>()
                .await?
                .unwrap_or(0);
            let distinct_ws: Vec<Uuid> = db::query!("SELECT DISTINCT workspace_id FROM accounts")
                .select()
                .await?
                .into_iter()
                .map(|row| row.try_get("workspace_id"))
                .collect::<Result<Vec<_>, _>>()?;

            Ok((secrets, distinct_ws))
        })
        .await?;

    assert_eq!(a_secrets, 1);
    assert_eq!(a_ws_ids, vec![ws_a]);

    let cross_tenant_write = with_workspace_context(ws_a, Some(user_id), WorkspaceRole::Owner, async move |_ctx| {
        let secret_id = str::uuid();
        db::query!(
            "INSERT INTO workspace_secrets (id, workspace_id, name, secret_type, encrypted_value)
                 VALUES ({secret_id}, {ws_b}, 'smuggled', 'api_token', 'enc:bad')"
        )
        .insert()
        .await
    })
    .await;

    assert!(
        cross_tenant_write.is_err(),
        "Cross-tenant write under app_runtime must be rejected by RLS WITH CHECK"
    );

    Ok(())
}
