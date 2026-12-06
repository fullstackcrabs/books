use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE account_comments (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            account_id UUID NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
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
        "CREATE INDEX idx_account_comments_account
         ON account_comments (workspace_id, account_id, created_at)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE, DELETE ON account_comments TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(tx, "ALTER TABLE account_comments ENABLE ROW LEVEL SECURITY")
        .statement()
        .await?;

    db::query!(tx, "ALTER TABLE account_comments FORCE ROW LEVEL SECURITY")
        .statement()
        .await?;

    db::query!(
        tx,
        "DROP POLICY IF EXISTS tenant_isolation_account_comments ON account_comments"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_account_comments
         ON account_comments
         FOR ALL TO app_runtime
         USING (workspace_id = current_workspace_id())
         WITH CHECK (workspace_id = current_workspace_id())"
    )
    .statement()
    .await?;

    Ok(())
}
