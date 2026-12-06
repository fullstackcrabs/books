use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE ai_connections (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            kind TEXT NOT NULL CHECK (kind IN ('openai', 'openai_compatible', 'anthropic', 'gemini', 'classifier')),
            label TEXT NOT NULL CHECK (char_length(trim(label)) > 0),
            base_url TEXT,
            api_key_encrypted TEXT NOT NULL,
            key_mask TEXT NOT NULL,
            supports_json_schema BOOLEAN NOT NULL DEFAULT TRUE,
            classifier_mapping JSONB,
            status TEXT NOT NULL DEFAULT 'untested'
                CHECK (status IN ('untested', 'ok', 'invalid', 'unreachable')),
            last_tested_at TIMESTAMPTZ,
            created_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            revoked_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            CHECK ((kind IN ('openai_compatible', 'classifier')) = (base_url IS NOT NULL)),
            UNIQUE (workspace_id, id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ai_models (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            connection_id UUID NOT NULL,
            model_id TEXT NOT NULL CHECK (char_length(trim(model_id)) > 0),
            display_name TEXT,
            capabilities JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(capabilities) = 'array'),
            verified_capabilities JSONB NOT NULL DEFAULT '[]'::jsonb
                CHECK (jsonb_typeof(verified_capabilities) = 'array'),
            input_price_per_mtok NUMERIC(12, 6) CHECK (input_price_per_mtok >= 0),
            output_price_per_mtok NUMERIC(12, 6) CHECK (output_price_per_mtok >= 0),
            image_price NUMERIC(12, 6) CHECK (image_price >= 0),
            enabled BOOLEAN NOT NULL DEFAULT TRUE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            FOREIGN KEY (workspace_id, connection_id)
                REFERENCES ai_connections (workspace_id, id) ON DELETE CASCADE,
            UNIQUE (connection_id, model_id),
            UNIQUE (workspace_id, id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ai_capability_defaults (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            capability TEXT NOT NULL
                CHECK (capability IN ('text', 'vision', 'image_generation', 'decision', 'embeddings')),
            model_ids JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(model_ids) = 'array'),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, capability)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ai_task_overrides (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            task TEXT NOT NULL CHECK (char_length(trim(task)) > 0),
            model_ids JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(model_ids) = 'array'),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, task)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ai_invocations (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            task TEXT NOT NULL,
            capability TEXT NOT NULL,
            connection_id UUID REFERENCES ai_connections(id) ON DELETE SET NULL,
            model_id UUID REFERENCES ai_models(id) ON DELETE SET NULL,
            status TEXT NOT NULL CHECK (status IN ('ok', 'error', 'rejected')),
            error_class TEXT,
            tokens_in INTEGER,
            tokens_out INTEGER,
            cost_usd NUMERIC(14, 6),
            latency_ms INTEGER,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ai_invocations_workspace_created
         ON ai_invocations (workspace_id, created_at)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ai_feedback (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            invocation_id UUID REFERENCES ai_invocations(id) ON DELETE SET NULL,
            user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            task TEXT NOT NULL,
            subject_type TEXT NOT NULL,
            subject_id UUID NOT NULL,
            suggested JSONB NOT NULL,
            accepted BOOLEAN NOT NULL,
            final JSONB,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ai_feedback_subject
         ON ai_feedback (workspace_id, subject_type, subject_id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE workspaces
         ADD COLUMN ai_monthly_budget_usd NUMERIC(12, 2) CHECK (ai_monthly_budget_usd >= 0),
         ADD COLUMN ai_monthly_request_cap INTEGER CHECK (ai_monthly_request_cap >= 0)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DO $$
         DECLARE
             tbl TEXT;
             tenant_tables TEXT[] := ARRAY[
                 'ai_connections',
                 'ai_models',
                 'ai_capability_defaults',
                 'ai_task_overrides',
                 'ai_invocations',
                 'ai_feedback'
             ];
         BEGIN
             FOREACH tbl IN ARRAY tenant_tables LOOP
                 EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %I TO app_runtime', tbl);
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
