use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE ingestion_compatibility_modes (
            workspace_id UUID PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
            mode TEXT NOT NULL CHECK (mode IN ('legacy_only', 'shadow_staging', 'staging_optional', 'staging_default')),
            version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
            created_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            updated_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ingestion_compatibility_mode_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            previous_mode TEXT CHECK (previous_mode IS NULL OR previous_mode IN ('legacy_only', 'shadow_staging', 'staging_optional', 'staging_default')),
            next_mode TEXT NOT NULL CHECK (next_mode IN ('legacy_only', 'shadow_staging', 'staging_optional', 'staging_default')),
            reason TEXT,
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (jsonb_typeof(metadata) = 'object'),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ingestion_migration_preflight_reports (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            report_kind TEXT NOT NULL CHECK (report_kind IN ('statement_line_external_id_uniqueness')),
            status TEXT NOT NULL CHECK (status IN ('enforced', 'remediation_required')),
            subject_count BIGINT NOT NULL CHECK (subject_count >= 0),
            blocking_count BIGINT NOT NULL CHECK (blocking_count >= 0),
            details JSONB NOT NULL CHECK (jsonb_typeof(details) = 'object'),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_compatibility_mode_events_workspace
         ON ingestion_compatibility_mode_events (workspace_id, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_migration_preflight_reports_workspace
         ON ingestion_migration_preflight_reports (workspace_id, report_kind, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "WITH duplicate_groups AS (
             SELECT workspace_id, reconciliation_id, external_id,
                    COUNT(*)::bigint AS row_count,
                    (array_agg(id ORDER BY id))[1:20] AS row_ids
             FROM statement_lines
             WHERE external_id IS NOT NULL
             GROUP BY workspace_id, reconciliation_id, external_id
             HAVING COUNT(*) > 1
         ), workspace_reports AS (
             SELECT
                 w.id AS workspace_id,
                 (SELECT COUNT(*)::bigint FROM statement_lines sl
                  WHERE sl.workspace_id = w.id AND sl.external_id IS NOT NULL) AS subject_count,
                 (SELECT COALESCE(SUM(dg.row_count), 0)::bigint FROM duplicate_groups dg
                  WHERE dg.workspace_id = w.id) AS blocking_count,
                 (SELECT COALESCE(SUM(dg.row_count), 0)::bigint FROM duplicate_groups dg) AS global_blocking_count,
                 COALESCE((
                     SELECT jsonb_agg(jsonb_build_object(
                         'reconciliation_id', limited.reconciliation_id,
                         'external_id', left(limited.external_id, 256),
                         'external_id_length', length(limited.external_id),
                         'external_id_truncated', length(limited.external_id) > 256,
                         'row_count', limited.row_count,
                         'row_ids', to_jsonb(limited.row_ids)
                     ) ORDER BY limited.reconciliation_id, limited.external_id)
                     FROM (
                         SELECT * FROM duplicate_groups dg
                         WHERE dg.workspace_id = w.id
                         ORDER BY dg.reconciliation_id, dg.external_id
                         LIMIT 100
                     ) limited
                 ), '[]'::jsonb) AS duplicate_examples
             FROM workspaces w
         )
         INSERT INTO ingestion_migration_preflight_reports (
             id, workspace_id, report_kind, status, subject_count, blocking_count, details, correlation_id
         )
         SELECT
             gen_random_uuid(),
             workspace_id,
             'statement_line_external_id_uniqueness',
             CASE WHEN global_blocking_count = 0 THEN 'enforced' ELSE 'remediation_required' END,
             subject_count,
             blocking_count,
             jsonb_build_object(
                 'decision', CASE WHEN global_blocking_count = 0 THEN 'unique_index_created' ELSE 'unique_index_deferred_until_duplicates_are_remediated' END,
                 'workspace_blocking_count', blocking_count,
                 'global_blocking_count', global_blocking_count,
                 'blocking_count_semantics', 'statement_line_rows_in_duplicate_external_id_groups',
                 'duplicate_row_ids_truncated_at', 20,
                 'index_name', 'idx_statement_lines_external_id_unique',
                 'index_rule', 'unique (workspace_id,reconciliation_id,external_id) where external_id is not null',
                 'duplicate_examples_truncated_at', 100,
                 'duplicate_external_ids_truncated_at_chars', 256,
                 'duplicate_examples', duplicate_examples,
                 'data_preservation', 'preflight never deletes or rewrites existing statement lines',
                 'generated_by', 'database_migration'
             ),
             gen_random_uuid()
         FROM workspace_reports"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DO $$
         BEGIN
             IF NOT EXISTS (
                 SELECT 1
                 FROM statement_lines
                 WHERE external_id IS NOT NULL
                 GROUP BY workspace_id, reconciliation_id, external_id
                 HAVING COUNT(*) > 1
                 LIMIT 1
             ) THEN
                 EXECUTE 'CREATE UNIQUE INDEX IF NOT EXISTS idx_statement_lines_external_id_unique
                          ON statement_lines (workspace_id, reconciliation_id, external_id)
                          WHERE external_id IS NOT NULL';
             END IF;
         END
         $$"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_compatibility_mode_transition()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF COALESCE(current_setting('app.current_user_role', true), '') NOT IN ('owner', 'admin') THEN
                 RAISE EXCEPTION 'only workspace owners and admins can change ingestion compatibility mode';
             END IF;
             IF TG_OP = 'INSERT' AND NEW.mode <> 'shadow_staging' THEN
                 RAISE EXCEPTION 'initial ingestion compatibility mode must be shadow_staging because absent means legacy_only';
             END IF;
             IF TG_OP = 'UPDATE' AND NEW.mode IS DISTINCT FROM OLD.mode THEN
                 IF NOT (
                     (OLD.mode = 'legacy_only' AND NEW.mode = 'shadow_staging')
                     OR (OLD.mode = 'shadow_staging' AND NEW.mode IN ('legacy_only', 'staging_optional'))
                     OR (OLD.mode = 'staging_optional' AND NEW.mode IN ('shadow_staging', 'staging_default'))
                     OR (OLD.mode = 'staging_default' AND NEW.mode = 'staging_optional')
                 ) THEN
                     RAISE EXCEPTION 'invalid ingestion compatibility mode transition';
                 END IF;
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_compatibility_modes_legal_transitions
         BEFORE INSERT OR UPDATE ON ingestion_compatibility_modes
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_compatibility_mode_transition()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION audit_ingestion_compatibility_mode_change()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             actor_user BIGINT;
             actor_type TEXT;
         BEGIN
             actor_user := COALESCE(
                 (NULLIF(current_setting('app.ingestion_compatibility_actor_user_id', true), ''))::bigint,
                 (NULLIF(current_setting('app.current_user_id', true), ''))::bigint
             );
             actor_type := NULLIF(current_setting('app.ingestion_compatibility_actor_type', true), '');
             IF actor_type NOT IN ('user', 'system', 'agent', 'job') THEN
                 actor_type := NULL;
             END IF;
             IF TG_OP = 'INSERT' OR OLD.mode IS DISTINCT FROM NEW.mode THEN
                 INSERT INTO public.ingestion_compatibility_mode_events (
                     id, workspace_id, actor_type, actor_user_id, previous_mode, next_mode,
                     reason, metadata, correlation_id
                 ) VALUES (
                     gen_random_uuid(), NEW.workspace_id,
                     COALESCE(actor_type, CASE WHEN actor_user IS NULL THEN 'system' ELSE 'user' END),
                     actor_user,
                     CASE WHEN TG_OP = 'UPDATE' THEN OLD.mode ELSE NULL END,
                     NEW.mode,
                     NULLIF(current_setting('app.ingestion_compatibility_mode_reason', true), ''),
                     jsonb_build_object('audit_capture', 'database_trigger'),
                     NEW.correlation_id
                 );
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_compatibility_modes_audit
         AFTER INSERT OR UPDATE ON ingestion_compatibility_modes
         FOR EACH ROW EXECUTE FUNCTION audit_ingestion_compatibility_mode_change()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE ON ingestion_compatibility_modes TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE DELETE ON ingestion_compatibility_modes FROM app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "GRANT SELECT, INSERT ON ingestion_compatibility_mode_events, ingestion_migration_preflight_reports TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON ingestion_compatibility_mode_events, ingestion_migration_preflight_reports FROM app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DO $$
         DECLARE
             tbl TEXT;
         BEGIN
             FOREACH tbl IN ARRAY ARRAY[
                 'ingestion_compatibility_modes', 'ingestion_compatibility_mode_events', 'ingestion_migration_preflight_reports'
             ] LOOP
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
