use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "DO $$
         BEGIN
             IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_runtime') THEN
                 CREATE ROLE app_runtime NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;
             END IF;
         EXCEPTION
             WHEN duplicate_object OR unique_violation THEN NULL;
         END $$"
    )
    .statement()
    .await?;

    db::query!(tx, "GRANT USAGE ON SCHEMA public TO app_runtime")
        .statement()
        .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER DEFAULT PRIVILEGES IN SCHEMA public
         GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION current_workspace_id()
         RETURNS UUID AS $$
         BEGIN
             RETURN NULLIF(current_setting('app.current_workspace_id', true), '')::uuid;
         EXCEPTION
             WHEN invalid_text_representation THEN
                 RETURN NULL;
         END;
         $$ LANGUAGE plpgsql STABLE"
    )
    .statement()
    .await?;

    db::query!(tx, "ALTER TABLE workspaces ENABLE ROW LEVEL SECURITY")
        .statement()
        .await?;
    db::query!(tx, "ALTER TABLE workspaces FORCE ROW LEVEL SECURITY")
        .statement()
        .await?;
    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_workspaces ON workspaces
         FOR ALL TO app_runtime
         USING (id = current_workspace_id())
         WITH CHECK (id = current_workspace_id())"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DO $$
         DECLARE
             tbl TEXT;
             tenant_tables TEXT[] := ARRAY[
                 'workspace_members',
                 'workspace_invitations',
                 'workspace_secrets',
                 'exchange_rates',
                 'accounts',
                 'tax_codes',
                 'category_mappings',
                 'parties',
                 'dimensions',
                 'financial_accounts',
                 'number_sequences',
                 'operation_idempotency',
                 'activity_logs',
                 'journal_headers',
                 'journal_lines',
                 'reconciliations',
                 'statement_lines',
                 'reconciliation_matches',
                 'webhook_endpoints',
                 'webhook_deliveries'
             ];
         BEGIN
             FOREACH tbl IN ARRAY tenant_tables LOOP
                 EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', tbl);
                 EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', tbl);
                 EXECUTE format(
                     'CREATE POLICY %I ON %I FOR ALL TO app_runtime USING (workspace_id = current_workspace_id()) WITH CHECK (workspace_id = current_workspace_id())',
                     'tenant_isolation_' || tbl,
                     tbl
                 );
             END LOOP;
         END $$"
    )
    .statement()
    .await?;

    Ok(())
}
