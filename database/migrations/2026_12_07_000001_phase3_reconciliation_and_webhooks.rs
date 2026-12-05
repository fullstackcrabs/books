use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // 1. Reconciliation snapshots & reopen metadata
    db::query!(
        tx,
        "ALTER TABLE reconciliations
            ADD COLUMN IF NOT EXISTS beginning_balance NUMERIC(20, 8) NOT NULL DEFAULT 0,
            ADD COLUMN IF NOT EXISTS cleared_balance NUMERIC(20, 8),
            ADD COLUMN IF NOT EXISTS uncleared_total NUMERIC(20, 8),
            ADD COLUMN IF NOT EXISTS reopened_at TIMESTAMPTZ,
            ADD COLUMN IF NOT EXISTS reopened_by BIGINT REFERENCES users(id) ON DELETE SET NULL"
    )
    .statement()
    .await?;

    // 2. Statement line ignore flag (ignoring releases clearing claims atomically)
    db::query!(
        tx,
        "ALTER TABLE statement_lines
            ADD COLUMN IF NOT EXISTS is_ignored BOOLEAN NOT NULL DEFAULT FALSE"
    )
    .statement()
    .await?;

    // 3. Webhook endpoint secret_last4 preview (never expose plaintext secret after creation)
    db::query!(
        tx,
        "ALTER TABLE webhook_endpoints
            ADD COLUMN IF NOT EXISTS secret_last4 VARCHAR(4) NOT NULL DEFAULT ''"
    )
    .statement()
    .await?;

    // 4. Inbound webhook deduplication table (global admin-verified gateway before workspace resolution)
    db::query!(
        tx,
        "CREATE TABLE IF NOT EXISTS inbound_webhook_events (
            id UUID PRIMARY KEY,
            provider TEXT NOT NULL,
            external_event_id TEXT NOT NULL,
            workspace_id UUID REFERENCES workspaces(id) ON DELETE CASCADE,
            event_type TEXT NOT NULL,
            payload JSONB NOT NULL,
            status TEXT NOT NULL DEFAULT 'received' CHECK (status IN ('received', 'processed', 'failed')),
            error TEXT,
            received_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            processed_at TIMESTAMPTZ,
            UNIQUE (provider, external_event_id)
        )"
    )
    .statement()
    .await?;

    // 5. Workspace API tokens for buwiz-forms & companion services (strict FORCE RLS)
    db::query!(
        tx,
        "CREATE TABLE IF NOT EXISTS workspace_api_tokens (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            token_hash TEXT NOT NULL UNIQUE,
            token_last4 VARCHAR(4) NOT NULL,
            scopes TEXT[] NOT NULL DEFAULT ARRAY['tax:read']::text[],
            last_used_at TIMESTAMPTZ,
            revoked_at TIMESTAMPTZ,
            created_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE, DELETE ON inbound_webhook_events, workspace_api_tokens TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE workspace_api_tokens ENABLE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE workspace_api_tokens FORCE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DROP POLICY IF EXISTS tenant_isolation_workspace_api_tokens ON workspace_api_tokens"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_workspace_api_tokens ON workspace_api_tokens
         FOR ALL TO app_runtime
         USING (workspace_id = current_workspace_id())
         WITH CHECK (workspace_id = current_workspace_id())"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE inbound_webhook_events ENABLE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE inbound_webhook_events FORCE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DROP POLICY IF EXISTS tenant_isolation_inbound_webhook_events ON inbound_webhook_events"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_inbound_webhook_events ON inbound_webhook_events
         FOR ALL TO app_runtime
         USING (workspace_id = current_workspace_id())
         WITH CHECK (workspace_id = current_workspace_id())"
    )
    .statement()
    .await?;

    Ok(())
}
