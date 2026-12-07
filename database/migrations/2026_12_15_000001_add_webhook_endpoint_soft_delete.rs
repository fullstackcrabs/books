use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE webhook_endpoints
         ADD COLUMN IF NOT EXISTS deleted_at TIMESTAMPTZ"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX IF NOT EXISTS idx_webhook_endpoints_workspace_active
         ON webhook_endpoints (workspace_id, created_at DESC)
         WHERE deleted_at IS NULL"
    )
    .statement()
    .await?;

    Ok(())
}
