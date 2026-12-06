use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE statement_extractions (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            uploaded_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            file_sha256 TEXT NOT NULL,
            filename TEXT NOT NULL,
            content_type TEXT NOT NULL,
            file_data BYTEA,
            page_count INTEGER NOT NULL CHECK (page_count >= 1),
            status TEXT NOT NULL DEFAULT 'processing'
                CHECK (status IN ('processing', 'completed', 'rejected', 'failed')),
            source TEXT NOT NULL DEFAULT 'vision' CHECK (source IN ('vision', 'text_layer', 'csv', 'seeded')),
            model TEXT,
            prompt_version TEXT,
            result JSONB,
            error TEXT,
            reconciliation_id UUID REFERENCES reconciliations(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + interval '24 hours',
            UNIQUE (workspace_id, id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_statement_extractions_hash ON statement_extractions (workspace_id, file_sha256)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE statement_extraction_pages (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            extraction_id UUID NOT NULL,
            page_index INTEGER NOT NULL CHECK (page_index >= 0),
            png BYTEA,
            width INTEGER NOT NULL CHECK (width > 0),
            height INTEGER NOT NULL CHECK (height > 0),
            status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'completed', 'failed')),
            result JSONB,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            FOREIGN KEY (workspace_id, extraction_id)
                REFERENCES statement_extractions (workspace_id, id) ON DELETE CASCADE,
            UNIQUE (extraction_id, page_index)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE statement_lines
            ADD COLUMN IF NOT EXISTS confidence NUMERIC(4, 3) CHECK (confidence IS NULL OR confidence BETWEEN 0 AND 1),
            ADD COLUMN IF NOT EXISTS extraction_id UUID REFERENCES statement_extractions(id) ON DELETE SET NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DO $$
         DECLARE
             tbl TEXT;
         BEGIN
             FOREACH tbl IN ARRAY ARRAY['statement_extractions', 'statement_extraction_pages'] LOOP
                 EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %I TO app_runtime', tbl);
                 EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', tbl);
                 EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', tbl);
                 EXECUTE format(
                     'CREATE POLICY %I ON %I FOR ALL TO app_runtime USING (workspace_id = current_workspace_id()) WITH CHECK (workspace_id = current_workspace_id())',
                     'tenant_isolation_' || tbl, tbl
                 );
             END LOOP;
         END
         $$"
    )
    .statement()
    .await?;

    Ok(())
}
