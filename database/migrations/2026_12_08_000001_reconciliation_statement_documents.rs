use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE statement_lines
            ADD COLUMN IF NOT EXISTS bbox JSONB,
            ADD COLUMN IF NOT EXISTS page INTEGER CHECK (page IS NULL OR page >= 0)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE reconciliation_statement_pages (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            reconciliation_id UUID NOT NULL REFERENCES reconciliations(id) ON DELETE CASCADE,
            page_index INTEGER NOT NULL CHECK (page_index >= 0),
            content_type TEXT NOT NULL DEFAULT 'image/svg+xml',
            image_data BYTEA NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (reconciliation_id, page_index)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_reconciliation_statement_pages_rec
         ON reconciliation_statement_pages (workspace_id, reconciliation_id, page_index)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE, DELETE ON reconciliation_statement_pages TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE reconciliation_statement_pages ENABLE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE reconciliation_statement_pages FORCE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DROP POLICY IF EXISTS tenant_isolation_reconciliation_statement_pages ON reconciliation_statement_pages"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_reconciliation_statement_pages ON reconciliation_statement_pages
         FOR ALL TO app_runtime
         USING (workspace_id = current_workspace_id())
         WITH CHECK (workspace_id = current_workspace_id())"
    )
    .statement()
    .await?;

    Ok(())
}
