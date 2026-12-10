use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE ingestion_envelopes
         ADD COLUMN extraction_evidence_artifact_id UUID"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "UPDATE public.ingestion_envelopes envelope
         SET extraction_evidence_artifact_id = artifact.id
         FROM public.ingestion_artifacts artifact
         WHERE artifact.workspace_id = envelope.workspace_id
           AND artifact.envelope_id = envelope.id
           AND artifact.artifact_kind = 'extraction_evidence'
           AND envelope.source_extraction_id IS NOT NULL
           AND (
               SELECT COUNT(*) FROM public.ingestion_artifacts sibling
                WHERE sibling.workspace_id = envelope.workspace_id
                  AND sibling.envelope_id = envelope.id
                  AND sibling.artifact_kind = 'extraction_evidence'
           ) = 1"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE ingestion_envelopes
         ADD CONSTRAINT ingestion_envelopes_extraction_evidence_artifact_fk
         FOREIGN KEY (workspace_id, id, extraction_evidence_artifact_id)
         REFERENCES ingestion_artifacts (workspace_id, envelope_id, id)
         ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_envelope_extraction_evidence_identity()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF TG_OP = 'INSERT' THEN
                 IF NEW.extraction_evidence_artifact_id IS NOT NULL THEN
                     RAISE EXCEPTION 'ingestion envelope extraction evidence identity must be established after artifact persistence';
                 END IF;
                 RETURN NEW;
             END IF;

             IF OLD.extraction_evidence_artifact_id IS NOT NULL
                AND NEW.extraction_evidence_artifact_id IS DISTINCT FROM OLD.extraction_evidence_artifact_id THEN
                 RAISE EXCEPTION 'ingestion envelope extraction evidence identity is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_envelopes_extraction_evidence_identity
         BEFORE INSERT OR UPDATE ON ingestion_envelopes
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_envelope_extraction_evidence_identity()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_hash_push_text(p_bytes bytea, p_value text)
         RETURNS bytea
         IMMUTABLE
         SET search_path = public
         AS $$
         SELECT CASE
             WHEN p_value IS NULL THEN p_bytes || int4send(-1)
             ELSE p_bytes || int4send(octet_length(convert_to(p_value, 'UTF8'))) || convert_to(p_value, 'UTF8')
         END
         $$ LANGUAGE sql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_canonical_numeric_text(p_value numeric)
         RETURNS text
         IMMUTABLE
         SET search_path = public
         AS $$
         DECLARE
             canonical TEXT;
         BEGIN
             IF p_value IS NULL THEN
                 RETURN NULL;
             END IF;
             canonical := p_value::text;
             IF position('.' in canonical) > 0 THEN
                 canonical := rtrim(canonical, '0');
                 canonical := rtrim(canonical, '.');
             END IF;
             IF canonical = '' OR canonical = '-0' THEN
                 canonical := '0';
             END IF;
             RETURN canonical;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_ingestion_item_dedupe_sha256(
            p_workspace_id UUID,
            p_target_kind TEXT,
            p_financial_account_id UUID,
            p_transaction_date DATE,
            p_amount NUMERIC,
            p_direction TEXT,
            p_description_normalized TEXT,
            p_strong_reference TEXT
        ) RETURNS text
        IMMUTABLE
        SET search_path = public
        AS $$
        DECLARE
            dedupe_bytes BYTEA;
        BEGIN
            dedupe_bytes := convert_to('books.ingestion_item_dedupe.v1', 'UTF8') || decode('00', 'hex');
            dedupe_bytes := public.books_hash_push_text(dedupe_bytes, p_workspace_id::text);
            dedupe_bytes := public.books_hash_push_text(dedupe_bytes, p_target_kind);
            dedupe_bytes := public.books_hash_push_text(dedupe_bytes, p_financial_account_id::text);
            dedupe_bytes := public.books_hash_push_text(dedupe_bytes, p_transaction_date::text);
            dedupe_bytes := public.books_hash_push_text(dedupe_bytes, public.books_canonical_numeric_text(p_amount));
            dedupe_bytes := public.books_hash_push_text(dedupe_bytes, p_direction);
            dedupe_bytes := public.books_hash_push_text(dedupe_bytes, p_description_normalized);
            dedupe_bytes := public.books_hash_push_text(dedupe_bytes, p_strong_reference);
            RETURN encode(sha256(dedupe_bytes), 'hex');
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_jsonb_required_text(p_object jsonb, p_key text)
         RETURNS text
         IMMUTABLE
         SET search_path = public
         AS $$
         BEGIN
             IF p_object IS NULL
                OR jsonb_typeof(p_object) IS DISTINCT FROM 'object'
                OR NOT (p_object ? p_key)
                OR jsonb_typeof(p_object->p_key) IS DISTINCT FROM 'string' THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             RETURN p_object->>p_key;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_jsonb_optional_text(p_object jsonb, p_key text)
         RETURNS text
         IMMUTABLE
         SET search_path = public
         AS $$
         BEGIN
             IF p_object IS NULL OR jsonb_typeof(p_object) IS DISTINCT FROM 'object' THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             IF NOT (p_object ? p_key) OR p_object->p_key = 'null'::jsonb THEN
                 RETURN NULL;
             END IF;
             IF jsonb_typeof(p_object->p_key) IS DISTINCT FROM 'string' THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             RETURN p_object->>p_key;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_jsonb_required_i32(p_object jsonb, p_key text)
         RETURNS integer
         IMMUTABLE
         SET search_path = public
         AS $$
         DECLARE
             raw TEXT;
         BEGIN
             IF p_object IS NULL
                OR jsonb_typeof(p_object) IS DISTINCT FROM 'object'
                OR NOT (p_object ? p_key)
                OR jsonb_typeof(p_object->p_key) IS DISTINCT FROM 'number' THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             raw := p_object->>p_key;
             IF raw !~ '^-?[0-9]+$' THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             RETURN raw::integer;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_jsonb_required_f64(p_object jsonb, p_key text)
         RETURNS float8
         IMMUTABLE
         SET search_path = public
         AS $$
         BEGIN
             IF p_object IS NULL
                OR jsonb_typeof(p_object) IS DISTINCT FROM 'object'
                OR NOT (p_object ? p_key)
                OR jsonb_typeof(p_object->p_key) IS DISTINCT FROM 'number' THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             RETURN (p_object->>p_key)::float8;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_jsonb_required_bool(p_object jsonb, p_key text)
         RETURNS boolean
         IMMUTABLE
         SET search_path = public
         AS $$
         BEGIN
             IF p_object IS NULL
                OR jsonb_typeof(p_object) IS DISTINCT FROM 'object'
                OR NOT (p_object ? p_key)
                OR jsonb_typeof(p_object->p_key) IS DISTINCT FROM 'boolean' THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             RETURN (p_object->>p_key)::boolean;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_append_identity_bbox(p_bytes bytea, p_value jsonb)
         RETURNS bytea
         IMMUTABLE
         SET search_path = public
         AS $$
         DECLARE
             coordinate_index INTEGER;
             raw TEXT;
         BEGIN
             IF p_value IS NULL OR p_value = 'null'::jsonb THEN
                 RETURN p_bytes || boolsend(false);
             END IF;
             IF jsonb_typeof(p_value) IS DISTINCT FROM 'array' OR jsonb_array_length(p_value) <> 4 THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             p_bytes := p_bytes || boolsend(true);
             FOR coordinate_index IN 0..3 LOOP
                 IF jsonb_typeof(p_value->coordinate_index) IS DISTINCT FROM 'number' THEN
                     RAISE EXCEPTION 'malformed_extraction_line_identity_component';
                 END IF;
                 raw := p_value->>coordinate_index;
                 IF raw !~ '^-?[0-9]+$' THEN
                     RAISE EXCEPTION 'malformed_extraction_line_identity_component';
                 END IF;
                 p_bytes := p_bytes || int4send(raw::integer);
             END LOOP;
             RETURN p_bytes;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_append_identity_string_array_hashes(p_bytes bytea, p_value jsonb)
         RETURNS bytea
         IMMUTABLE
         SET search_path = public
         AS $$
         DECLARE
             element JSONB;
         BEGIN
             IF jsonb_typeof(p_value) IS DISTINCT FROM 'array' THEN
                 RAISE EXCEPTION 'malformed_extraction_line_identity_component';
             END IF;
             p_bytes := p_bytes || int4send(jsonb_array_length(p_value));
             FOR element IN SELECT value FROM jsonb_array_elements(p_value) AS elements(value) LOOP
                 IF jsonb_typeof(element) IS DISTINCT FROM 'string' THEN
                     RAISE EXCEPTION 'malformed_extraction_line_identity_component';
                 END IF;
                 p_bytes := p_bytes || sha256(convert_to(element #>> '{{}}', 'UTF8'));
             END LOOP;
             RETURN p_bytes;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_extraction_line_identity_hash(
            p_extraction_id UUID,
            p_line_index INTEGER,
            p_extraction_line JSONB,
            p_item public.ingestion_items
        ) RETURNS bytea
        IMMUTABLE
        SET search_path = public
        AS $$
        DECLARE
            identity_bytes BYTEA;
            optional_text TEXT;
            raw_payload JSONB;
        BEGIN
            IF p_item.id IS NULL THEN
                RAISE EXCEPTION 'untruthful_extraction_line_membership';
            END IF;
            IF p_item.row_index IS DISTINCT FROM p_line_index THEN
                RAISE EXCEPTION 'untruthful_extraction_line_membership';
            END IF;
            IF p_item.extraction_id IS NULL
               OR p_item.external_line_id IS NULL
               OR p_item.raw_payload IS NULL
               OR jsonb_typeof(p_item.raw_payload) IS DISTINCT FROM 'object'
               OR p_item.strong_reference IS NOT NULL
               OR p_item.payee_name IS NOT NULL
               OR p_item.payee_normalized IS NOT NULL
               OR p_item.duplicate_metadata IS DISTINCT FROM '{{}}'::jsonb THEN
                RAISE EXCEPTION 'untruthful_extraction_line_content';
            END IF;
            raw_payload := p_item.raw_payload;
            IF NOT (raw_payload ? 'running_balance') OR NOT (raw_payload ? 'bbox') OR NOT (raw_payload ? 'reference') THEN
                RAISE EXCEPTION 'untruthful_extraction_line_content';
            END IF;

            identity_bytes := convert_to('books.ingestion.extraction_line_identity.v3|', 'UTF8');
            identity_bytes := public.books_hash_push_text(identity_bytes, p_extraction_id::text);
            identity_bytes := public.books_hash_push_text(identity_bytes, p_item.extraction_id::text);
            identity_bytes := identity_bytes || int4send(p_line_index);
            identity_bytes := public.books_hash_push_text(identity_bytes, p_item.external_line_id);
            identity_bytes := public.books_hash_push_text(identity_bytes, public.books_jsonb_required_text(p_extraction_line, 'transaction_date'));
            identity_bytes := identity_bytes || sha256(convert_to(public.books_jsonb_required_text(p_extraction_line, 'amount'), 'UTF8'));
            identity_bytes := public.books_hash_push_text(identity_bytes, p_item.transaction_date::text);
            identity_bytes := public.books_hash_push_text(identity_bytes, public.books_canonical_numeric_text(p_item.amount));
            identity_bytes := public.books_hash_push_text(identity_bytes, p_item.currency_code);
            identity_bytes := public.books_hash_push_text(identity_bytes, p_item.direction);
            identity_bytes := identity_bytes || sha256(convert_to(public.books_jsonb_required_text(p_extraction_line, 'description'), 'UTF8'));
            identity_bytes := identity_bytes || sha256(convert_to(p_item.description, 'UTF8'));
            identity_bytes := identity_bytes || sha256(convert_to(p_item.description_normalized, 'UTF8'));

            optional_text := public.books_jsonb_optional_text(p_extraction_line, 'reference');
            identity_bytes := identity_bytes || boolsend(optional_text IS NOT NULL);
            IF optional_text IS NOT NULL THEN
                identity_bytes := identity_bytes || sha256(convert_to(optional_text, 'UTF8'));
            END IF;
            identity_bytes := identity_bytes || boolsend(p_item.reference IS NOT NULL);
            IF p_item.reference IS NOT NULL THEN
                identity_bytes := identity_bytes || sha256(convert_to(p_item.reference, 'UTF8'));
            END IF;
            identity_bytes := identity_bytes || boolsend(p_item.reference_normalized IS NOT NULL);
            IF p_item.reference_normalized IS NOT NULL THEN
                identity_bytes := identity_bytes || sha256(convert_to(p_item.reference_normalized, 'UTF8'));
            END IF;
            identity_bytes := identity_bytes || boolsend(p_item.strong_reference IS NOT NULL);
            IF p_item.strong_reference IS NOT NULL THEN
                identity_bytes := identity_bytes || sha256(convert_to(p_item.strong_reference, 'UTF8'));
            END IF;

            optional_text := public.books_jsonb_optional_text(p_extraction_line, 'running_balance');
            identity_bytes := identity_bytes || boolsend(optional_text IS NOT NULL);
            IF optional_text IS NOT NULL THEN
                identity_bytes := identity_bytes || sha256(convert_to(optional_text, 'UTF8'));
            END IF;
            optional_text := public.books_jsonb_optional_text(raw_payload, 'running_balance');
            identity_bytes := identity_bytes || boolsend(optional_text IS NOT NULL);
            IF optional_text IS NOT NULL THEN
                identity_bytes := identity_bytes || sha256(convert_to(optional_text, 'UTF8'));
            END IF;

            identity_bytes := identity_bytes || float8send(public.books_jsonb_required_f64(p_extraction_line, 'confidence'));
            identity_bytes := identity_bytes || boolsend(p_item.confidence IS NOT NULL);
            IF p_item.confidence IS NOT NULL THEN
                identity_bytes := public.books_hash_push_text(identity_bytes, public.books_canonical_numeric_text(p_item.confidence));
            END IF;
            identity_bytes := identity_bytes || float8send(public.books_jsonb_required_f64(raw_payload, 'confidence'));
            identity_bytes := identity_bytes || int4send(public.books_jsonb_required_i32(p_extraction_line, 'page'));
            identity_bytes := identity_bytes || boolsend(p_item.page IS NOT NULL);
            IF p_item.page IS NOT NULL THEN
                identity_bytes := identity_bytes || int4send(p_item.page);
            END IF;
            identity_bytes := identity_bytes || int4send(public.books_jsonb_required_i32(raw_payload, 'page'));
            identity_bytes := public.books_append_identity_bbox(identity_bytes, p_extraction_line->'bbox');
            identity_bytes := public.books_append_identity_bbox(identity_bytes, p_item.bbox);
            identity_bytes := public.books_append_identity_bbox(identity_bytes, raw_payload->'bbox');
            identity_bytes := public.books_append_identity_string_array_hashes(identity_bytes, p_extraction_line->'flags');
            identity_bytes := public.books_append_identity_string_array_hashes(identity_bytes, raw_payload->'flags');
            identity_bytes := public.books_hash_push_text(identity_bytes, public.books_jsonb_required_text(raw_payload, 'schema_version'));
            identity_bytes := public.books_hash_push_text(identity_bytes, public.books_jsonb_required_text(raw_payload, 'extraction_id'));
            identity_bytes := identity_bytes || int4send(public.books_jsonb_required_i32(raw_payload, 'line_index'));
            identity_bytes := public.books_hash_push_text(identity_bytes, public.books_jsonb_required_text(raw_payload, 'transaction_date'));
            identity_bytes := identity_bytes || sha256(convert_to(public.books_jsonb_required_text(raw_payload, 'amount'), 'UTF8'));
            identity_bytes := identity_bytes || sha256(convert_to(public.books_jsonb_required_text(raw_payload, 'description'), 'UTF8'));
            identity_bytes := identity_bytes || boolsend(public.books_jsonb_required_bool(raw_payload, 'description_truncated'));
            optional_text := public.books_jsonb_optional_text(raw_payload, 'reference');
            identity_bytes := identity_bytes || boolsend(optional_text IS NOT NULL);
            IF optional_text IS NOT NULL THEN
                identity_bytes := identity_bytes || sha256(convert_to(optional_text, 'UTF8'));
            END IF;
            identity_bytes := identity_bytes || boolsend(public.books_jsonb_required_bool(raw_payload, 'reference_truncated'));
            identity_bytes := public.books_hash_push_text(identity_bytes, public.books_jsonb_required_text(raw_payload, 'coordinate_space'));
            identity_bytes := public.books_hash_push_text(identity_bytes, public.books_jsonb_required_text(raw_payload, 'text_normalization_version'));
            identity_bytes := public.books_hash_push_text(identity_bytes, public.books_jsonb_required_text(raw_payload, 'semantic_input_mode'));
            RETURN sha256(identity_bytes);
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_extraction_line_chain_sha256(
            p_workspace_id UUID,
            p_envelope_id UUID,
            p_extraction_id UUID,
            p_result JSONB,
            p_line_count INTEGER
        ) RETURNS text
        SET search_path = public
        AS $$
        DECLARE
            chain BYTEA;
            line_record RECORD;
            item_record public.ingestion_items%ROWTYPE;
            seed BYTEA;
        BEGIN
            IF p_line_count < 0
               OR p_result IS NULL
               OR jsonb_typeof(p_result->'lines') IS DISTINCT FROM 'array'
               OR jsonb_array_length(p_result->'lines') IS DISTINCT FROM p_line_count THEN
                RAISE EXCEPTION 'untruthful_extraction_line_membership';
            END IF;

            seed := convert_to('books.ingestion.extraction_line_chain.v3|', 'UTF8') || int4send(p_line_count);
            chain := sha256(seed);
            FOR line_record IN
                SELECT (result_line.ordinality - 1)::integer AS line_index, result_line.value AS extraction_line
                  FROM jsonb_array_elements(p_result->'lines') WITH ORDINALITY AS result_line(value, ordinality)
                 ORDER BY result_line.ordinality
            LOOP
                SELECT * INTO item_record
                  FROM public.ingestion_items item
                 WHERE item.workspace_id = p_workspace_id
                   AND item.envelope_id = p_envelope_id
                   AND item.row_index = line_record.line_index;
                chain := sha256(chain || public.books_extraction_line_identity_hash(
                    p_extraction_id,
                    line_record.line_index,
                    line_record.extraction_line,
                    item_record
                ));
            END LOOP;
            RETURN encode(chain, 'hex');
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION assert_ingestion_statement_evidence_complete(
            p_workspace_id UUID,
            p_envelope_id UUID
        ) RETURNS void
        SET search_path = public
        AS $$
        DECLARE
            envelope_record RECORD;
            extraction_record RECORD;
            rendered_page_count BIGINT;
            page_model_count BIGINT;
            page_model TEXT;
            evidence_json JSONB;
        BEGIN
            SELECT target_kind, source_channel, source_extraction_id, content_type, semantic_input_mode,
                   model_version, prompt_version, extraction_version, payload_sha256, ingestion_state, extraction_evidence_artifact_id,
                   financial_account_id
              INTO envelope_record
              FROM public.ingestion_envelopes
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

            IF envelope_record.extraction_evidence_artifact_id IS NULL THEN
                RAISE EXCEPTION 'missing_extraction_evidence_provenance';
            END IF;

            SELECT status, source, model, prompt_version, result, page_count, file_sha256, content_type
              INTO extraction_record
              FROM public.statement_extractions
             WHERE workspace_id = p_workspace_id AND id = envelope_record.source_extraction_id;

            IF NOT FOUND
               OR extraction_record.page_count IS NULL
               OR extraction_record.page_count < 1 THEN
                RAISE EXCEPTION 'missing_extraction_evidence_provenance';
            END IF;

            IF extraction_record.status IS DISTINCT FROM 'completed'
               OR extraction_record.source IS DISTINCT FROM 'vision'
               OR extraction_record.file_sha256 IS DISTINCT FROM envelope_record.payload_sha256
               OR extraction_record.result IS NULL
               OR extraction_record.result->>'status' IS DISTINCT FROM 'completed'
               OR extraction_record.result->>'source' IS DISTINCT FROM 'vision' THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;

            IF NULLIF(BTRIM(COALESCE(extraction_record.model, '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(extraction_record.prompt_version, '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(extraction_record.result->>'model', '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(extraction_record.result->>'prompt_version', '')), '') IS NULL
               OR BTRIM(extraction_record.model) IS DISTINCT FROM BTRIM(extraction_record.result->>'model')
               OR extraction_record.prompt_version IS DISTINCT FROM extraction_record.result->>'prompt_version' THEN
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
                SELECT 1 FROM public.statement_extraction_pages page
                 WHERE page.workspace_id = p_workspace_id
                   AND page.extraction_id = envelope_record.source_extraction_id
            ) THEN
                IF (
                    SELECT COUNT(*) FROM public.statement_extraction_pages page
                     WHERE page.workspace_id = p_workspace_id
                       AND page.extraction_id = envelope_record.source_extraction_id
                ) <> extraction_record.page_count
                   OR EXISTS(
                    SELECT 1 FROM public.statement_extraction_pages page
                     WHERE page.workspace_id = p_workspace_id
                       AND page.extraction_id = envelope_record.source_extraction_id
                     GROUP BY page_index
                    HAVING COUNT(*) > 1
                   )
                   OR EXISTS(
                    SELECT 1 FROM public.statement_extraction_pages page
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
                  FROM public.statement_extraction_pages page
                 WHERE page.workspace_id = p_workspace_id
                   AND page.extraction_id = envelope_record.source_extraction_id;

                IF page_model_count <> 1 OR page_model <> BTRIM(extraction_record.model) THEN
                    RAISE EXCEPTION 'untruthful_extraction_provenance';
                END IF;
            END IF;

            IF (
                SELECT COUNT(*) FROM public.ingestion_artifacts artifact
                 WHERE artifact.workspace_id = p_workspace_id
                   AND artifact.envelope_id = p_envelope_id
                   AND artifact.artifact_kind = 'original_upload'
            ) <> 1
               OR NOT EXISTS(
                SELECT 1 FROM public.ingestion_artifacts artifact
                 WHERE artifact.workspace_id = p_workspace_id
                   AND artifact.envelope_id = p_envelope_id
                   AND artifact.artifact_kind = 'original_upload'
                   AND artifact.data IS NOT NULL
                   AND artifact.byte_size > 0
                   AND artifact.byte_size = octet_length(artifact.data)
                   AND artifact.sha256 = envelope_record.payload_sha256
                   AND encode(sha256(artifact.data), 'hex') = envelope_record.payload_sha256
                   AND artifact.content_type = lower(extraction_record.content_type)
            ) THEN
                RAISE EXCEPTION 'missing_original_evidence';
            END IF;

            IF (
                SELECT COUNT(*) FROM public.ingestion_artifacts artifact
                 WHERE artifact.workspace_id = p_workspace_id
                   AND artifact.envelope_id = p_envelope_id
                   AND artifact.artifact_kind = 'extraction_evidence'
            ) <> 1 THEN
                RAISE EXCEPTION 'missing_extraction_evidence_provenance';
            END IF;

            SELECT convert_from(artifact.data, 'UTF8')::jsonb
              INTO evidence_json
              FROM public.ingestion_artifacts artifact
             WHERE artifact.workspace_id = p_workspace_id
               AND artifact.envelope_id = p_envelope_id
               AND artifact.id = envelope_record.extraction_evidence_artifact_id
               AND artifact.artifact_kind = 'extraction_evidence'
               AND artifact.data IS NOT NULL
               AND artifact.byte_size > 0
               AND artifact.byte_size = octet_length(artifact.data)
               AND encode(sha256(artifact.data), 'hex') = artifact.sha256
               AND artifact.content_type = 'application/json'
             LIMIT 1;

            IF evidence_json IS NULL THEN
                RAISE EXCEPTION 'missing_extraction_evidence_provenance';
            END IF;

            IF evidence_json->>'schema_version' IS DISTINCT FROM 'books.ingestion.extraction_evidence.v3'
               OR evidence_json->>'status' IS DISTINCT FROM 'completed'
               OR evidence_json->>'source' IS DISTINCT FROM 'vision'
               OR evidence_json->>'extraction_row_source' IS DISTINCT FROM 'vision'
               OR evidence_json->>'semantic_input_mode' IS DISTINCT FROM 'rendered_png'
               OR NULLIF(BTRIM(COALESCE(evidence_json->>'model', '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(evidence_json->>'extraction_row_model', '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(evidence_json->>'prompt_version', '')), '') IS NULL
               OR NULLIF(BTRIM(COALESCE(evidence_json->>'extraction_row_prompt_version', '')), '') IS NULL
               OR evidence_json->>'model' IS DISTINCT FROM extraction_record.result->>'model'
               OR evidence_json->>'extraction_row_model' IS DISTINCT FROM extraction_record.model
               OR evidence_json->>'prompt_version' IS DISTINCT FROM extraction_record.prompt_version
               OR evidence_json->>'extraction_row_prompt_version' IS DISTINCT FROM extraction_record.prompt_version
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
                SELECT 1 FROM public.statement_extraction_pages page
                 WHERE page.workspace_id = p_workspace_id
                   AND page.extraction_id = envelope_record.source_extraction_id
            ) AND EXISTS(
                SELECT 1
                  FROM jsonb_array_elements(evidence_json->'pages') AS evidence_page(page)
                  JOIN public.statement_extraction_pages page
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

            SELECT COUNT(*)::bigint
              INTO rendered_page_count
              FROM public.ingestion_artifacts
             WHERE workspace_id = p_workspace_id
               AND envelope_id = p_envelope_id
               AND artifact_kind = 'rendered_page';

            IF rendered_page_count <> extraction_record.page_count THEN
                RAISE EXCEPTION 'incomplete_rendered_page_evidence';
            END IF;

            IF EXISTS(
                SELECT 1
                  FROM jsonb_array_elements(evidence_json->'pages') AS evidence_page(page)
                 WHERE NOT EXISTS(
                    SELECT 1 FROM public.ingestion_artifacts artifact
                     WHERE artifact.workspace_id = p_workspace_id
                       AND artifact.envelope_id = p_envelope_id
                       AND artifact.artifact_kind = 'rendered_page'
                       AND artifact.page_index = (evidence_page.page->>'page_index')::integer
                       AND artifact.data IS NOT NULL
                       AND artifact.byte_size > 0
                       AND artifact.byte_size = octet_length(artifact.data)
                       AND artifact.content_type = 'image/png'
                       AND artifact.sha256 = evidence_page.page->>'png_sha256'
                       AND encode(sha256(artifact.data), 'hex') = evidence_page.page->>'png_sha256'
                       AND BTRIM(COALESCE(artifact.renderer_name, '')) <> ''
                       AND BTRIM(COALESCE(artifact.renderer_version, '')) <> ''
                       AND artifact.normalized_transform->>'coordinate_space' = 'final_normalized_page_1000'
                       AND artifact.normalized_transform->>'normalization_version' = '1'
                       AND artifact.normalized_transform->>'semantic_input_mode' = 'rendered_png'
                       AND artifact.normalized_transform->>'model' = evidence_page.page->>'model'
                       AND (artifact.normalized_transform->>'width')::integer = (evidence_page.page->>'width')::integer
                       AND (artifact.normalized_transform->>'height')::integer = (evidence_page.page->>'height')::integer
                 )
            ) THEN
                RAISE EXCEPTION 'untruthful_rendered_page_provenance';
            END IF;

            IF COALESCE(evidence_json->>'line_count', '') !~ '^[0-9]+$' THEN
                RAISE EXCEPTION 'untruthful_extraction_line_membership';
            END IF;

            IF jsonb_typeof(extraction_record.result->'lines') IS DISTINCT FROM 'array'
               OR jsonb_array_length(extraction_record.result->'lines') IS DISTINCT FROM (evidence_json->>'line_count')::integer THEN
                RAISE EXCEPTION 'untruthful_extraction_line_provenance';
            END IF;

            IF evidence_json->>'line_identity_algorithm' IS DISTINCT FROM 'books.ingestion.extraction-line-sha256-chain.v2'
               OR COALESCE(evidence_json->>'line_identity_chain_sha256', '') !~ '^[0-9a-f]{{64}}$' THEN
                RAISE EXCEPTION 'untruthful_extraction_line_provenance';
            END IF;

            IF (
                SELECT COUNT(*) FROM public.ingestion_items item
                 WHERE item.workspace_id = p_workspace_id
                   AND item.envelope_id = p_envelope_id
            ) <> (evidence_json->>'line_count')::integer
               OR EXISTS(
                    SELECT 1 FROM public.ingestion_items item
                     WHERE item.workspace_id = p_workspace_id
                       AND item.envelope_id = p_envelope_id
                     GROUP BY item.row_index
                    HAVING COUNT(*) > 1
               ) THEN
                RAISE EXCEPTION 'untruthful_extraction_line_membership';
            END IF;

            IF EXISTS(
                SELECT 1 FROM public.ingestion_items item
                 WHERE item.workspace_id = p_workspace_id
                   AND item.envelope_id = p_envelope_id
                   AND item.dedupe_hash IS DISTINCT FROM public.books_ingestion_item_dedupe_sha256(
                       item.workspace_id,
                       envelope_record.target_kind,
                       envelope_record.financial_account_id,
                       item.transaction_date,
                       item.amount,
                       item.direction,
                       item.description_normalized,
                       item.strong_reference
                   )
            ) THEN
                RAISE EXCEPTION 'untruthful_extraction_dedupe_state';
            END IF;

            IF public.books_extraction_line_chain_sha256(
                p_workspace_id,
                p_envelope_id,
                envelope_record.source_extraction_id,
                extraction_record.result,
                (evidence_json->>'line_count')::integer
            ) IS DISTINCT FROM evidence_json->>'line_identity_chain_sha256' THEN
                RAISE EXCEPTION 'untruthful_extraction_line_provenance';
            END IF;

            IF evidence_json->>'result_sha256' IS DISTINCT FROM encode(sha256(convert_to((extraction_record.result)::text, 'UTF8')), 'hex') THEN
                RAISE EXCEPTION 'untruthful_extraction_provenance';
            END IF;
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_ingestion_item_envelope_invariants()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             envelope_target TEXT;
             envelope_extraction UUID;
         BEGIN
             SELECT target_kind, source_extraction_id
               INTO envelope_target, envelope_extraction
               FROM public.ingestion_envelopes
              WHERE workspace_id = NEW.workspace_id AND id = NEW.envelope_id;

             IF envelope_extraction IS NOT NULL AND NEW.extraction_id IS DISTINCT FROM envelope_extraction THEN
                 RAISE EXCEPTION 'ingestion item extraction_id must match the envelope source_extraction_id';
             END IF;
             IF envelope_extraction IS NULL AND NEW.extraction_id IS NOT NULL THEN
                 RAISE EXCEPTION 'ingestion item extraction provenance requires an extraction-origin envelope';
             END IF;

             IF (
                 NEW.committed_journal_id IS NOT NULL
                 OR NEW.committed_journal_status IS NOT NULL
                 OR NEW.committed_entry_number IS NOT NULL
                 OR NEW.commit_state IN ('journal_draft_committed', 'journal_post_committed')
             ) AND envelope_target <> 'ledger_transaction_candidate' THEN
                 RAISE EXCEPTION 'journal commit linkage requires a ledger transaction candidate envelope';
             END IF;

             IF (
                 NEW.committed_statement_line_id IS NOT NULL
                 OR NEW.committed_reconciliation_id IS NOT NULL
                 OR NEW.commit_state = 'statement_line_committed'
             ) AND envelope_target <> 'reconciliation_statement_candidate' THEN
                 RAISE EXCEPTION 'statement-line commit linkage requires a reconciliation statement candidate envelope';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_ingestion_item_commit_readiness()
         RETURNS trigger
         SET search_path = public
         AS $$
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
                     PERFORM public.assert_ingestion_statement_evidence_complete(NEW.workspace_id, NEW.envelope_id);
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
        "CREATE FUNCTION enforce_ingestion_envelope_ingestion_lifecycle()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF TG_OP = 'INSERT' THEN
                 IF NEW.ingestion_state <> 'received' THEN
                     RAISE EXCEPTION 'initial ingestion envelope state must be received';
                 END IF;
                 RETURN NEW;
             END IF;

             IF OLD.quarantine_reason IS NOT NULL
                AND NEW.quarantine_reason IS DISTINCT FROM OLD.quarantine_reason THEN
                 RAISE EXCEPTION 'ingestion envelope quarantine reason is immutable audit evidence';
             END IF;

             IF NEW.ingestion_state IS DISTINCT FROM OLD.ingestion_state THEN
                 IF NOT (
                     (OLD.ingestion_state = 'received' AND NEW.ingestion_state IN ('normalizing', 'quarantined'))
                     OR (OLD.ingestion_state = 'normalizing' AND NEW.ingestion_state IN ('normalized', 'failed', 'quarantined'))
                     OR (OLD.ingestion_state = 'normalized' AND NEW.ingestion_state IN ('superseded', 'removed'))
                     OR (OLD.ingestion_state = 'failed' AND NEW.ingestion_state IN ('normalizing', 'quarantined'))
                     OR (OLD.ingestion_state = 'quarantined' AND NEW.ingestion_state IN ('normalizing', 'removed'))
                 ) THEN
                     RAISE EXCEPTION 'invalid ingestion envelope state transition from % to %', OLD.ingestion_state, NEW.ingestion_state;
                 END IF;

                 IF NEW.ingestion_state = 'quarantined'
                    AND NULLIF(BTRIM(COALESCE(NEW.quarantine_reason, '')), '') IS NULL THEN
                     RAISE EXCEPTION 'quarantined ingestion envelopes require an audited quarantine reason';
                 END IF;

                 IF NEW.ingestion_state = 'normalized' AND NEW.quarantine_reason IS NOT NULL THEN
                     RAISE EXCEPTION 'quarantined ingestion envelope evidence cannot be whitewashed into normalized state';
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
        "CREATE TRIGGER ingestion_envelopes_ingestion_lifecycle
         BEFORE INSERT OR UPDATE ON ingestion_envelopes
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_envelope_ingestion_lifecycle()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_extraction_item_content_immutability()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             envelope_target TEXT;
             envelope_extraction UUID;
             envelope_financial_account UUID;
         BEGIN
             SELECT target_kind, source_extraction_id, financial_account_id
               INTO envelope_target, envelope_extraction, envelope_financial_account
               FROM public.ingestion_envelopes
              WHERE workspace_id = NEW.workspace_id AND id = NEW.envelope_id;

             IF envelope_extraction IS NOT NULL
                AND NEW.dedupe_hash IS DISTINCT FROM OLD.dedupe_hash
                AND NEW.dedupe_hash IS DISTINCT FROM public.books_ingestion_item_dedupe_sha256(
                    NEW.workspace_id,
                    envelope_target,
                    envelope_financial_account,
                    NEW.transaction_date,
                    NEW.amount,
                    NEW.direction,
                    NEW.description_normalized,
                    NEW.strong_reference
                ) THEN
                 RAISE EXCEPTION 'untruthful_extraction_dedupe_state';
             END IF;

             IF envelope_extraction IS NOT NULL AND (
                 NEW.id IS DISTINCT FROM OLD.id
                 OR NEW.row_index IS DISTINCT FROM OLD.row_index
                 OR NEW.external_line_id IS DISTINCT FROM OLD.external_line_id
                 OR NEW.transaction_date IS DISTINCT FROM OLD.transaction_date
                 OR NEW.description IS DISTINCT FROM OLD.description
                 OR NEW.description_normalized IS DISTINCT FROM OLD.description_normalized
                 OR NEW.reference IS DISTINCT FROM OLD.reference
                 OR NEW.reference_normalized IS DISTINCT FROM OLD.reference_normalized
                 OR NEW.strong_reference IS DISTINCT FROM OLD.strong_reference
                 OR NEW.amount IS DISTINCT FROM OLD.amount
                 OR NEW.currency_code IS DISTINCT FROM OLD.currency_code
                 OR NEW.direction IS DISTINCT FROM OLD.direction
                 OR NEW.payee_name IS DISTINCT FROM OLD.payee_name
                 OR NEW.payee_normalized IS DISTINCT FROM OLD.payee_normalized
                 OR NEW.confidence IS DISTINCT FROM OLD.confidence
                 OR NEW.extraction_id IS DISTINCT FROM OLD.extraction_id
                 OR NEW.page IS DISTINCT FROM OLD.page
                 OR NEW.bbox IS DISTINCT FROM OLD.bbox
                 OR NEW.duplicate_metadata IS DISTINCT FROM OLD.duplicate_metadata
                 OR NEW.raw_payload IS DISTINCT FROM OLD.raw_payload
                 OR NEW.created_by IS DISTINCT FROM OLD.created_by
                 OR NEW.correlation_id IS DISTINCT FROM OLD.correlation_id
                 OR NEW.created_at IS DISTINCT FROM OLD.created_at
             ) THEN
                 RAISE EXCEPTION 'extraction ingestion item content is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER extraction_items_content_immutability
         BEFORE UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_extraction_item_content_immutability()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_item_ingestion_lifecycle()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             envelope_state TEXT;
             envelope_extraction UUID;
             envelope_quarantine_reason TEXT;
         BEGIN
             SELECT ingestion_state, source_extraction_id, quarantine_reason
               INTO envelope_state, envelope_extraction, envelope_quarantine_reason
               FROM public.ingestion_envelopes
              WHERE workspace_id = NEW.workspace_id AND id = NEW.envelope_id;

             IF TG_OP = 'INSERT' THEN
                 IF NEW.ingestion_state <> 'normalized' THEN
                     RAISE EXCEPTION 'initial ingestion item state must be normalized';
                 END IF;
                 IF envelope_quarantine_reason IS NOT NULL THEN
                     RAISE EXCEPTION 'normalized ingestion items cannot be inserted into quarantined envelope evidence';
                 END IF;
                 IF envelope_extraction IS NOT NULL AND envelope_state <> 'normalizing' THEN
                     RAISE EXCEPTION 'extraction ingestion items can only materialize while the envelope is normalizing';
                 END IF;
             ELSIF NEW.ingestion_state IS DISTINCT FROM OLD.ingestion_state THEN
                 IF NOT (
                     (OLD.ingestion_state = 'normalized' AND NEW.ingestion_state IN ('quarantined', 'superseded', 'removed'))
                     OR (OLD.ingestion_state = 'quarantined' AND NEW.ingestion_state IN ('normalized', 'superseded', 'removed'))
                 ) THEN
                     RAISE EXCEPTION 'invalid ingestion item state transition from % to %', OLD.ingestion_state, NEW.ingestion_state;
                 END IF;
             END IF;

             IF NEW.ingestion_state = 'normalized' AND envelope_state IN ('quarantined', 'failed', 'superseded', 'removed') THEN
                 RAISE EXCEPTION 'normalized ingestion items cannot belong to a nonmaterializing envelope state';
             END IF;

             IF NEW.ingestion_state = 'normalized'
                AND envelope_extraction IS NOT NULL
                AND envelope_state NOT IN ('normalizing', 'normalized') THEN
                 RAISE EXCEPTION 'extraction ingestion items can only materialize while the envelope is normalizing or normalized';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_items_ingestion_lifecycle
         BEFORE INSERT OR UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_item_ingestion_lifecycle()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_statement_extraction_terminal_immutability()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF NEW.file_data IS DISTINCT FROM OLD.file_data
                AND NEW.file_data IS NOT NULL
                AND encode(sha256(NEW.file_data), 'hex') IS DISTINCT FROM NEW.file_sha256 THEN
                 RAISE EXCEPTION 'statement extraction file bytes must match the immutable file hash';
             END IF;

             IF NEW.id IS DISTINCT FROM OLD.id
                OR NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                OR NEW.file_sha256 IS DISTINCT FROM OLD.file_sha256
                OR NEW.filename IS DISTINCT FROM OLD.filename
                OR NEW.content_type IS DISTINCT FROM OLD.content_type
                OR NEW.page_count IS DISTINCT FROM OLD.page_count
                OR NEW.source IS DISTINCT FROM OLD.source
                OR NEW.prompt_version IS DISTINCT FROM OLD.prompt_version
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'statement extraction identity provenance is immutable';
             END IF;

             IF OLD.status = 'processing'
                AND NEW.status = 'processing'
                AND (
                    NEW.model IS DISTINCT FROM OLD.model
                    OR NEW.result IS DISTINCT FROM OLD.result
                    OR NEW.error IS DISTINCT FROM OLD.error
                ) THEN
                 RAISE EXCEPTION 'in-progress statement extraction result provenance cannot be mutated';
             END IF;

             IF OLD.status IN ('completed', 'rejected', 'failed') AND (
                 NEW.status IS DISTINCT FROM OLD.status
                 OR NEW.model IS DISTINCT FROM OLD.model
                 OR NEW.result IS DISTINCT FROM OLD.result
                 OR NEW.error IS DISTINCT FROM OLD.error
             ) THEN
                 RAISE EXCEPTION 'terminal statement extraction provenance is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER statement_extractions_terminal_immutability
         BEFORE UPDATE ON statement_extractions
         FOR EACH ROW EXECUTE FUNCTION enforce_statement_extraction_terminal_immutability()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_statement_extraction_page_terminal_immutability()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             extraction_status TEXT;
         BEGIN
             SELECT status
               INTO extraction_status
               FROM public.statement_extractions
              WHERE workspace_id = NEW.workspace_id AND id = NEW.extraction_id;

             IF NEW.id IS DISTINCT FROM OLD.id
                OR NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                OR NEW.extraction_id IS DISTINCT FROM OLD.extraction_id
                OR NEW.page_index IS DISTINCT FROM OLD.page_index
                OR NEW.png IS DISTINCT FROM OLD.png
                OR NEW.width IS DISTINCT FROM OLD.width
                OR NEW.height IS DISTINCT FROM OLD.height
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'statement extraction page evidence identity is immutable';
             END IF;

             IF extraction_status IN ('completed', 'rejected', 'failed') AND (
                 NEW.status IS DISTINCT FROM OLD.status
                 OR NEW.result IS DISTINCT FROM OLD.result
                 OR NEW.model IS DISTINCT FROM OLD.model
             ) THEN
                 RAISE EXCEPTION 'terminal statement extraction page provenance is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER statement_extraction_pages_terminal_immutability
         BEFORE UPDATE ON statement_extraction_pages
         FOR EACH ROW EXECUTE FUNCTION enforce_statement_extraction_page_terminal_immutability()"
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
        "INSERT INTO public.ingestion_statement_line_external_id_rows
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
             workspace_id = public.current_workspace_id()
             OR current_setting('app.internal_statement_line_external_id_audit', true) = 'on'
         )
         WITH CHECK (
             workspace_id = public.current_workspace_id()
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
                 DELETE FROM public.ingestion_statement_line_external_id_rows
                  WHERE statement_line_id = OLD.id;
             END IF;

             IF TG_OP IN ('INSERT', 'UPDATE') AND NEW.external_id IS NOT NULL THEN
                 INSERT INTO public.ingestion_statement_line_external_id_rows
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
                FROM public.ingestion_statement_line_external_id_rows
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
