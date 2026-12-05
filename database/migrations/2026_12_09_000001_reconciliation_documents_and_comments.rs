use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE reconciliation_statement_documents (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            reconciliation_id UUID NOT NULL UNIQUE REFERENCES reconciliations(id) ON DELETE CASCADE,
            filename TEXT NOT NULL,
            content_type TEXT NOT NULL,
            file_size_bytes BIGINT NOT NULL CHECK (file_size_bytes > 0),
            file_data BYTEA NOT NULL,
            uploaded_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_reconciliation_statement_documents_ws
         ON reconciliation_statement_documents (workspace_id, reconciliation_id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE, DELETE ON reconciliation_statement_documents TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE reconciliation_statement_documents ENABLE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE reconciliation_statement_documents FORCE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DROP POLICY IF EXISTS tenant_isolation_reconciliation_statement_documents
         ON reconciliation_statement_documents"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_reconciliation_statement_documents
         ON reconciliation_statement_documents
         FOR ALL TO app_runtime
         USING (workspace_id = current_workspace_id())
         WITH CHECK (workspace_id = current_workspace_id())"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE reconciliation_comments (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            reconciliation_id UUID NOT NULL REFERENCES reconciliations(id) ON DELETE CASCADE,
            statement_line_id UUID REFERENCES statement_lines(id) ON DELETE SET NULL,
            user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            body TEXT NOT NULL CHECK (char_length(trim(body)) > 0),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_reconciliation_comments_rec
         ON reconciliation_comments (workspace_id, reconciliation_id, created_at)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE, DELETE ON reconciliation_comments TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE reconciliation_comments ENABLE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE reconciliation_comments FORCE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DROP POLICY IF EXISTS tenant_isolation_reconciliation_comments
         ON reconciliation_comments"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_reconciliation_comments
         ON reconciliation_comments
         FOR ALL TO app_runtime
         USING (workspace_id = current_workspace_id())
         WITH CHECK (workspace_id = current_workspace_id())"
    )
    .statement()
    .await?;

    Ok(())
}
