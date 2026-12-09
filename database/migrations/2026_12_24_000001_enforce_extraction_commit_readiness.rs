use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION assert_ingestion_statement_evidence_complete(
            p_workspace_id UUID,
            p_envelope_id UUID
        ) RETURNS void AS $$
        DECLARE
            envelope_record RECORD;
            extraction_record RECORD;
            rendered_page_count BIGINT;
            truthful_page_count BIGINT;
            page_model_count BIGINT;
            page_model TEXT;
            evidence_json JSONB;
        BEGIN
            SELECT source_channel, source_extraction_id, content_type, semantic_input_mode,
                   model_version, prompt_version, extraction_version, payload_sha256, ingestion_state
              INTO envelope_record
              FROM ingestion_envelopes
             WHERE workspace_id = p_workspace_id AND id = p_envelope_id;

            IF NOT FOUND THEN
                RAISE EXCEPTION 'missing_extraction_evidence_provenance';
            END IF;

            IF envelope_record.ingestion_state <> 'normalized' THEN
                RAISE EXCEPTION 'ingestion envelope must be normalized before commit readiness';
            END IF;

            IF envelope_record.source_channel NOT IN ('pdf_statement', 'image_statement')
               AND envelope_record.source_extraction_id IS NULL THEN
                RETURN;
            END IF;

            IF envelope_record.source_extraction_id IS NULL THEN
                RAISE EXCEPTION 'missing_extraction_evidence_provenance';
            END IF;

            SELECT status, source, model, prompt_version, result, page_count, file_sha256, content_type
              INTO extraction_record
              FROM statement_extractions
             WHERE workspace_id = p_workspace_id AND id = envelope_record.source_extraction_id;

            IF NOT FOUND
               OR extraction_record.page_count IS NULL
               OR extraction_record.page_count < 1 THEN
                RAISE EXCEPTION 'missing_extraction_evidence_provenance';
            END IF;

            IF extraction_record.status <> 'completed'
               OR extraction_record.source <> 'vision'
               OR extraction_record.file_sha256 IS DISTINCT FROM envelope_record.payload_sha256
               OR extraction_record.result IS NULL
               OR extraction_record.result->>'status' <> 'completed'
               OR extraction_record.result->>'source' <> 'vision' THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF NULLIF(BTRIM(COALESCE(extraction_record.model, '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(extraction_record.prompt_version, '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(extraction_record.result->>'model', '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(extraction_record.result->>'prompt_version', '')), '') IS NULL
               OR BTRIM(extraction_record.model) <> BTRIM(extraction_record.result->>'model')
               OR extraction_record.prompt_version <> extraction_record.result->>'prompt_version' THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF envelope_record.semantic_input_mode IS DISTINCT FROM 'rendered_png'
               OR envelope_record.model_version IS DISTINCT FROM extraction_record.result->>'model'
               OR envelope_record.prompt_version IS DISTINCT FROM extraction_record.prompt_version
               OR NULLIF(BTRIM(COALESCE(envelope_record.extraction_version, '')), '') IS NULL
               OR lower(COALESCE(envelope_record.content_type, '')) IS DISTINCT FROM lower(extraction_record.content_type) THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF jsonb_typeof(extraction_record.result->'pages') IS DISTINCT FROM 'array'
               OR jsonb_array_length(extraction_record.result->'pages') <> extraction_record.page_count THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF EXISTS(
                SELECT 1
                  FROM jsonb_array_elements(extraction_record.result->'pages') AS result_page(page)
                 WHERE COALESCE(result_page.page->>'read', '') <> 'true'
                    OR CASE
                        WHEN COALESCE(result_page.page->>'index', '') ~ '^[0-9]+$'
                        THEN (result_page.page->>'index')::integer
                        ELSE -1
                       END NOT BETWEEN 0 AND extraction_record.page_count - 1
            ) THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF EXISTS(
                SELECT 1
                  FROM (
                    SELECT CASE
                        WHEN COALESCE(result_page.page->>'index', '') ~ '^[0-9]+$'
                        THEN (result_page.page->>'index')::integer
                        ELSE -1
                       END AS page_index
                      FROM jsonb_array_elements(extraction_record.result->'pages') AS result_page(page)
                  ) indexes
                 GROUP BY page_index
                HAVING COUNT(*) > 1
            ) THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF EXISTS(
                SELECT 1 FROM statement_extraction_pages page
                 WHERE page.workspace_id = p_workspace_id
                   AND page.extraction_id = envelope_record.source_extraction_id
            ) THEN
                IF (
                    SELECT COUNT(*) FROM statement_extraction_pages page
                     WHERE page.workspace_id = p_workspace_id
                       AND page.extraction_id = envelope_record.source_extraction_id
                ) <> extraction_record.page_count
                   OR EXISTS(
                    SELECT 1 FROM statement_extraction_pages page
                     WHERE page.workspace_id = p_workspace_id
                       AND page.extraction_id = envelope_record.source_extraction_id
                     GROUP BY page_index
                    HAVING COUNT(*) > 1
                   )
                   OR EXISTS(
                    SELECT 1 FROM statement_extraction_pages page
                     WHERE page.workspace_id = p_workspace_id
                       AND page.extraction_id = envelope_record.source_extraction_id
                       AND (
                           page.page_index < 0
                           OR page.page_index >= extraction_record.page_count
                           OR page.status <> 'completed'
                           OR page.result IS NULL
                           OR page.png IS NULL
                           OR octet_length(page.png) = 0
                           OR NULLIF(BTRIM(COALESCE(page.model, '')), '') IS NULL
                       )
                ) THEN
                    RAISE EXCEPTION 'untruthful_extraction_provenance';
                END IF;

                SELECT COUNT(DISTINCT BTRIM(page.model)), MIN(BTRIM(page.model))
                  INTO page_model_count, page_model
                  FROM statement_extraction_pages page
                 WHERE page.workspace_id = p_workspace_id
                   AND page.extraction_id = envelope_record.source_extraction_id;

                IF page_model_count <> 1 OR page_model <> BTRIM(extraction_record.model) THEN
                    RAISE EXCEPTION 'untruthful_extraction_provenance';
                END IF;
            END IF;

            IF NOT EXISTS(
                SELECT 1 FROM ingestion_artifacts artifact
                 WHERE artifact.workspace_id = p_workspace_id
                   AND artifact.envelope_id = p_envelope_id
                   AND artifact.artifact_kind = 'original_upload'
                   AND artifact.data IS NOT NULL
                   AND artifact.byte_size > 0
                   AND artifact.sha256 = envelope_record.payload_sha256
                   AND artifact.content_type = lower(extraction_record.content_type)
            ) THEN
                RAISE EXCEPTION 'missing_original_evidence';
            END IF;

            SELECT convert_from(artifact.data, 'UTF8')::jsonb
              INTO evidence_json
              FROM ingestion_artifacts artifact
             WHERE artifact.workspace_id = p_workspace_id
               AND artifact.envelope_id = p_envelope_id
               AND artifact.artifact_kind = 'extraction_evidence'
               AND artifact.data IS NOT NULL
               AND artifact.byte_size > 0
               AND artifact.content_type = 'application/json'
             LIMIT 1;

            IF evidence_json IS NULL THEN
                RAISE EXCEPTION 'missing_extraction_evidence_provenance';
            END IF;

            IF evidence_json->>'schema_version' <> 'books.ingestion.extraction_evidence.v1'
               OR evidence_json->>'status' <> 'completed'
               OR evidence_json->>'source' <> 'vision'
               OR evidence_json->>'extraction_row_source' <> 'vision'
               OR evidence_json->>'semantic_input_mode' <> 'rendered_png'
               OR NULLIF(BTRIM(COALESCE(evidence_json->>'model', '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(evidence_json->>'extraction_row_model', '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(evidence_json->>'prompt_version', '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(evidence_json->>'extraction_row_prompt_version', '')), '') IS NULL
               OR evidence_json->>'model' <> extraction_record.result->>'model'
               OR evidence_json->>'extraction_row_model' <> extraction_record.model
               OR evidence_json->>'prompt_version' <> extraction_record.prompt_version
               OR evidence_json->>'extraction_row_prompt_version' <> extraction_record.prompt_version
               OR evidence_json->'result_pages' IS DISTINCT FROM extraction_record.result->'pages' THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF jsonb_typeof(evidence_json->'pages') IS DISTINCT FROM 'array'
               OR jsonb_array_length(evidence_json->'pages') <> extraction_record.page_count
               OR EXISTS(
                    SELECT 1
                      FROM jsonb_array_elements(evidence_json->'pages') AS evidence_page(page)
                     WHERE COALESCE(evidence_page.page->>'status', '') <> 'completed'
                        OR COALESCE(evidence_page.page->>'has_page_result', '') <> 'true'
                        OR COALESCE(evidence_page.page->>'has_png', '') <> 'true'
                        OR NULLIF(BTRIM(COALESCE(evidence_page.page->>'model', '')), '') IS NULL
                        OR BTRIM(evidence_page.page->>'model') <> BTRIM(extraction_record.model)
                        OR (evidence_page.page->>'width')::integer <= 0
                        OR (evidence_page.page->>'height')::integer <= 0
                        OR CASE
                            WHEN COALESCE(evidence_page.page->>'page_index', '') ~ '^[0-9]+$'
                            THEN (evidence_page.page->>'page_index')::integer
                            ELSE -1
                           END NOT BETWEEN 0 AND extraction_record.page_count - 1
               ) THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF EXISTS(
                SELECT 1 FROM statement_extraction_pages page
                 WHERE page.workspace_id = p_workspace_id
                   AND page.extraction_id = envelope_record.source_extraction_id
            ) AND EXISTS(
                SELECT 1
                  FROM jsonb_array_elements(evidence_json->'pages') AS evidence_page(page)
                  JOIN statement_extraction_pages page
                    ON page.workspace_id = p_workspace_id
                   AND page.extraction_id = envelope_record.source_extraction_id
                   AND page.page_index = (evidence_page.page->>'page_index')::integer
                 WHERE page.width IS DISTINCT FROM (evidence_page.page->>'width')::integer
                    OR page.height IS DISTINCT FROM (evidence_page.page->>'height')::integer
                    OR page.status <> evidence_page.page->>'status'
                    OR encode(sha256(page.png), 'hex') IS DISTINCT FROM evidence_page.page->>'png_sha256'
            ) THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            SELECT COUNT(DISTINCT page_index)::bigint
              INTO rendered_page_count
              FROM ingestion_artifacts
             WHERE workspace_id = p_workspace_id
               AND envelope_id = p_envelope_id
               AND artifact_kind = 'rendered_page'
               AND page_index >= 0
               AND page_index < extraction_record.page_count
               AND data IS NOT NULL
               AND byte_size > 0
               AND content_type = 'image/png';

            IF rendered_page_count <> extraction_record.page_count THEN
                RAISE EXCEPTION 'incomplete_rendered_page_evidence';
            END IF;

            SELECT COUNT(DISTINCT page_index)::bigint
              INTO truthful_page_count
              FROM ingestion_artifacts
             WHERE workspace_id = p_workspace_id
               AND envelope_id = p_envelope_id
               AND artifact_kind = 'rendered_page'
               AND page_index >= 0
               AND page_index < extraction_record.page_count
               AND data IS NOT NULL
               AND byte_size > 0
               AND content_type = 'image/png'
               AND BTRIM(COALESCE(renderer_name, '')) <> ''
               AND BTRIM(COALESCE(renderer_version, '')) <> ''
               AND normalized_transform->>'coordinate_space' = 'final_normalized_page_1000'
               AND normalized_transform->>'normalization_version' = '1'
               AND normalized_transform->>'semantic_input_mode' = 'rendered_png';

            IF truthful_page_count <> extraction_record.page_count THEN
                RAISE EXCEPTION 'untruthful_rendered_page_provenance';
            END IF;
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_ingestion_item_commit_readiness()
         RETURNS trigger AS $$
         BEGIN
             IF TG_OP = 'INSERT' THEN
                 IF NEW.commit_state <> 'not_ready' THEN
                     RAISE EXCEPTION 'initial ingestion item commit state must be not_ready';
                 END IF;
                 RETURN NEW;
             END IF;

             IF NEW.commit_state IS DISTINCT FROM OLD.commit_state THEN
                 IF NOT (
                     (OLD.commit_state = 'not_ready' AND NEW.commit_state IN ('ready_to_commit', 'commit_not_applicable'))
                     OR (OLD.commit_state = 'ready_to_commit' AND NEW.commit_state IN ('commit_in_progress', 'not_ready', 'commit_not_applicable'))
                     OR (OLD.commit_state = 'commit_in_progress' AND NEW.commit_state IN (
                         'journal_draft_committed', 'journal_post_committed', 'statement_line_committed', 'commit_failed'
                     ))
                     OR (OLD.commit_state = 'commit_failed' AND NEW.commit_state IN ('commit_in_progress', 'not_ready'))
                     OR (OLD.commit_state = 'commit_not_applicable' AND NEW.commit_state = 'not_ready')
                     OR (OLD.commit_state = 'journal_draft_committed' AND NEW.commit_state = 'journal_post_committed')
                 ) THEN
                     RAISE EXCEPTION 'invalid ingestion item commit state transition from % to %', OLD.commit_state, NEW.commit_state;
                 END IF;

                 IF NEW.commit_state IN ('ready_to_commit', 'commit_in_progress') THEN
                     IF NEW.ingestion_state <> 'normalized' THEN
                         RAISE EXCEPTION 'only normalized ingestion rows can become ready to commit or enter commit';
                     END IF;
                     PERFORM assert_ingestion_statement_evidence_complete(NEW.workspace_id, NEW.envelope_id);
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
        "CREATE TRIGGER ingestion_items_commit_readiness
         BEFORE INSERT OR UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_item_commit_readiness()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ingestion_statement_line_external_id_rows (
            statement_line_id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            reconciliation_id UUID NOT NULL,
            external_id TEXT NOT NULL,
            FOREIGN KEY (workspace_id, statement_line_id)
                REFERENCES statement_lines (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "INSERT INTO ingestion_statement_line_external_id_rows
         (statement_line_id, workspace_id, reconciliation_id, external_id)
         SELECT id, workspace_id, reconciliation_id, external_id
         FROM statement_lines
         WHERE external_id IS NOT NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE ALL ON ingestion_statement_line_external_id_rows FROM PUBLIC, app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE ingestion_statement_line_external_id_rows ENABLE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE ingestion_statement_line_external_id_rows FORCE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_ingestion_statement_line_external_id_rows
         ON ingestion_statement_line_external_id_rows FOR ALL TO PUBLIC
         USING (
             workspace_id = current_workspace_id()
             OR current_setting('app.internal_statement_line_external_id_audit', true) = 'on'
         )
         WITH CHECK (
             workspace_id = current_workspace_id()
             OR current_setting('app.internal_statement_line_external_id_audit', true) = 'on'
         )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION sync_statement_line_external_id_row()
         RETURNS trigger
         SECURITY DEFINER
         SET search_path = public
         AS $$
         BEGIN
             IF TG_OP IN ('UPDATE', 'DELETE') AND OLD.external_id IS NOT NULL THEN
                 DELETE FROM ingestion_statement_line_external_id_rows
                  WHERE statement_line_id = OLD.id;
             END IF;

             IF TG_OP IN ('INSERT', 'UPDATE') AND NEW.external_id IS NOT NULL THEN
                 INSERT INTO ingestion_statement_line_external_id_rows
                 (statement_line_id, workspace_id, reconciliation_id, external_id)
                 VALUES (NEW.id, NEW.workspace_id, NEW.reconciliation_id, NEW.external_id)
                 ON CONFLICT (statement_line_id)
                 DO UPDATE SET workspace_id = EXCLUDED.workspace_id,
                             reconciliation_id = EXCLUDED.reconciliation_id,
                             external_id = EXCLUDED.external_id;
             END IF;

             IF TG_OP = 'DELETE' THEN
                 RETURN OLD;
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER statement_lines_external_id_row
         AFTER INSERT OR UPDATE OR DELETE ON statement_lines
         FOR EACH ROW EXECUTE FUNCTION sync_statement_line_external_id_row()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION statement_line_external_id_global_duplicate_counts()
         RETURNS TABLE(global_duplicate_groups BIGINT, global_duplicate_rows BIGINT)
         SECURITY DEFINER
         SET search_path = public
         SET app.internal_statement_line_external_id_audit = 'on'
         AS $$
             WITH duplicate_groups AS (
                SELECT workspace_id, reconciliation_id, external_id, COUNT(*)::bigint AS row_count
                FROM ingestion_statement_line_external_id_rows
                GROUP BY workspace_id, reconciliation_id, external_id
                HAVING COUNT(*) > 1
            )
            SELECT COUNT(*)::bigint, COALESCE(SUM(row_count), 0)::bigint
            FROM duplicate_groups
         $$ LANGUAGE sql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE ALL ON FUNCTION statement_line_external_id_global_duplicate_counts() FROM PUBLIC"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT EXECUTE ON FUNCTION statement_line_external_id_global_duplicate_counts() TO app_runtime"
    )
    .statement()
    .await?;

    Ok(())
}
