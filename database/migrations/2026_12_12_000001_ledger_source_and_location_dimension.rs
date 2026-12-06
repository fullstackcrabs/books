use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE journal_headers
         ADD COLUMN IF NOT EXISTS source TEXT NOT NULL DEFAULT 'manual'
             CHECK (source IN ('manual', 'import', 'reconciliation', 'system'))"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE journal_lines
         ADD COLUMN IF NOT EXISTS location_dimension_id UUID REFERENCES dimensions(id) ON DELETE SET NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX IF NOT EXISTS idx_journal_headers_ws_source
         ON journal_headers (workspace_id, source)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX IF NOT EXISTS idx_journal_lines_ws_location_dimension
         ON journal_lines (workspace_id, location_dimension_id)
         WHERE location_dimension_id IS NOT NULL"
    )
    .statement()
    .await?;

    Ok(())
}
