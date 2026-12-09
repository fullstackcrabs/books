use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_financial_accounts_workspace_id_id
         ON financial_accounts (workspace_id, id)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_journal_headers_workspace_id_id
         ON journal_headers (workspace_id, id)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_reconciliations_workspace_id_id
         ON reconciliations (workspace_id, id)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_statement_lines_workspace_id_id
         ON statement_lines (workspace_id, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ingestion_envelopes (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            source_channel TEXT NOT NULL CHECK (source_channel IN (
                'manual_csv', 'pdf_statement', 'image_statement', 'api', 'email', 'webhook', 'connector'
            )),
            target_kind TEXT NOT NULL CHECK (target_kind IN (
                'ledger_transaction_candidate', 'reconciliation_statement_candidate'
            )),
            financial_account_id UUID,
            source_connection_id UUID,
            source_key TEXT NOT NULL,
            source_extraction_id UUID,
            external_event_id TEXT,
            external_object_id TEXT,
            ingestion_idempotency_key TEXT NOT NULL,
            payload_sha256 TEXT NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{{64}}$'),
            normalized_payload_sha256 TEXT CHECK (
                normalized_payload_sha256 IS NULL OR normalized_payload_sha256 ~ '^[0-9a-f]{{64}}$'
            ),
            filename TEXT,
            content_type TEXT,
            byte_size BIGINT CHECK (byte_size IS NULL OR byte_size >= 0),
            parser_version TEXT,
            extraction_version TEXT,
            model_version TEXT,
            normalization_version TEXT,
            envelope_version INTEGER NOT NULL DEFAULT 1 CHECK (envelope_version >= 1),
            ingestion_state TEXT NOT NULL DEFAULT 'received' CHECK (ingestion_state IN (
                'received', 'normalizing', 'normalized', 'failed', 'quarantined', 'superseded', 'removed'
            )),
            quarantine_reason TEXT,
            superseded_by UUID,
            removed_reason TEXT,
            created_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, source_channel, ingestion_idempotency_key),
            FOREIGN KEY (workspace_id, financial_account_id)
                REFERENCES financial_accounts (workspace_id, id)
                ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, source_extraction_id)
                REFERENCES statement_extractions (workspace_id, id)
                ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, superseded_by)
                REFERENCES ingestion_envelopes (workspace_id, id)
                ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE UNIQUE INDEX idx_ingestion_envelopes_source_extraction
         ON ingestion_envelopes (workspace_id, source_extraction_id)
         WHERE source_extraction_id IS NOT NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_envelopes_state
         ON ingestion_envelopes (workspace_id, target_kind, financial_account_id, ingestion_state)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_envelopes_payload_hash
         ON ingestion_envelopes (workspace_id, payload_sha256)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ingestion_items (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            envelope_id UUID NOT NULL,
            row_index INTEGER NOT NULL CHECK (row_index >= 0),
            external_line_id TEXT,
            transaction_date DATE NOT NULL,
            description TEXT NOT NULL,
            description_normalized TEXT NOT NULL,
            reference TEXT,
            reference_normalized TEXT,
            strong_reference TEXT,
            amount NUMERIC(20, 8) NOT NULL,
            currency_code VARCHAR(3) NOT NULL CHECK (currency_code ~ '^[A-Z]{{3}}$'),
            direction TEXT NOT NULL CHECK (direction IN ('inflow', 'outflow')),
            payee_name TEXT,
            payee_normalized TEXT,
            confidence NUMERIC(4, 3) CHECK (confidence IS NULL OR confidence BETWEEN 0 AND 1),
            extraction_id UUID,
            page INTEGER CHECK (page IS NULL OR page >= 0),
            bbox JSONB CHECK (
                bbox IS NULL OR (jsonb_typeof(bbox) = 'array' AND octet_length(bbox::text) <= 16384)
            ),
            dedupe_hash TEXT NOT NULL CHECK (dedupe_hash ~ '^[0-9a-f]{{64}}$'),
            duplicate_metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb
                CHECK (jsonb_typeof(duplicate_metadata) = 'object'),
            raw_payload JSONB CHECK (
                raw_payload IS NULL OR octet_length(raw_payload::text) <= 65536
            ),
            ingestion_state TEXT NOT NULL DEFAULT 'normalized'
                CHECK (ingestion_state IN ('normalized', 'quarantined', 'superseded', 'removed')),
            review_state TEXT NOT NULL DEFAULT 'unreviewed' CHECK (review_state IN (
                'unreviewed', 'needs_review', 'ready', 'proposal_open', 'staging_effect_applied', 'rejected'
            )),
            commit_state TEXT NOT NULL DEFAULT 'not_ready' CHECK (commit_state IN (
                'not_ready', 'ready_to_commit', 'commit_in_progress', 'journal_draft_committed',
                'journal_post_committed', 'statement_line_committed', 'commit_failed', 'commit_not_applicable'
            )),
            version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
            committed_journal_id UUID,
            committed_journal_status TEXT CHECK (
                committed_journal_status IS NULL OR committed_journal_status IN ('draft', 'posted', 'void')
            ),
            committed_entry_number TEXT,
            committed_statement_line_id UUID,
            committed_reconciliation_id UUID,
            commit_idempotency_key TEXT,
            commit_applied_at TIMESTAMPTZ,
            commit_failure_reason TEXT,
            commit_source TEXT CHECK (commit_source IS NULL OR commit_source IN (
                'staged_bridge', 'legacy_direct_import', 'legacy_smart_upload', 'connector'
            )),
            created_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, envelope_id, id),
            CHECK (
                amount <> 0 AND ((direction = 'inflow' AND amount > 0) OR (direction = 'outflow' AND amount < 0))
            ),
            CHECK (
                commit_state NOT IN ('journal_draft_committed', 'journal_post_committed')
                OR (committed_journal_id IS NOT NULL AND committed_journal_status IS NOT NULL AND committed_entry_number IS NOT NULL)
            ),
            CHECK (
                commit_state <> 'statement_line_committed'
                OR (committed_statement_line_id IS NOT NULL AND committed_reconciliation_id IS NOT NULL)
            ),
            CHECK (commit_state <> 'commit_failed' OR commit_failure_reason IS NOT NULL),
            CHECK (NOT (
                (committed_journal_id IS NOT NULL OR committed_journal_status IS NOT NULL OR committed_entry_number IS NOT NULL)
                AND (committed_statement_line_id IS NOT NULL OR committed_reconciliation_id IS NOT NULL)
            )),
            FOREIGN KEY (workspace_id, envelope_id)
                REFERENCES ingestion_envelopes (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, extraction_id)
                REFERENCES statement_extractions (workspace_id, id)
                ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, committed_journal_id)
                REFERENCES journal_headers (workspace_id, id)
                ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, committed_statement_line_id)
                REFERENCES statement_lines (workspace_id, id)
                ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, committed_reconciliation_id)
                REFERENCES reconciliations (workspace_id, id)
                ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE UNIQUE INDEX idx_ingestion_items_envelope
         ON ingestion_items (workspace_id, envelope_id, row_index)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_items_review_commit
         ON ingestion_items (workspace_id, review_state, commit_state)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_items_dedupe
         ON ingestion_items (workspace_id, dedupe_hash)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_envelope_immutable_identity()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.target_kind IS DISTINCT FROM OLD.target_kind THEN
                 RAISE EXCEPTION 'ingestion envelope target_kind is immutable';
             END IF;
             IF NEW.source_extraction_id IS DISTINCT FROM OLD.source_extraction_id THEN
                 RAISE EXCEPTION 'ingestion envelope source_extraction_id is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_envelopes_immutable_identity
         BEFORE UPDATE ON ingestion_envelopes
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_envelope_immutable_identity()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_item_final_commit_immutable_content()
         RETURNS trigger AS $$
         BEGIN
             IF OLD.commit_state IN ('journal_post_committed', 'statement_line_committed') AND (
                 NEW.row_index IS DISTINCT FROM OLD.row_index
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
                 OR NEW.dedupe_hash IS DISTINCT FROM OLD.dedupe_hash
                 OR NEW.duplicate_metadata IS DISTINCT FROM OLD.duplicate_metadata
                 OR NEW.raw_payload IS DISTINCT FROM OLD.raw_payload
             ) THEN
                 RAISE EXCEPTION 'ingestion item content is immutable after final commit';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_items_final_commit_immutable_content
         BEFORE UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_item_final_commit_immutable_content()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_item_immutable_identity()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.workspace_id IS DISTINCT FROM OLD.workspace_id THEN
                 RAISE EXCEPTION 'ingestion item workspace_id is immutable';
             END IF;
             IF NEW.envelope_id IS DISTINCT FROM OLD.envelope_id THEN
                 RAISE EXCEPTION 'ingestion item envelope_id is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_items_immutable_identity
         BEFORE UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_item_immutable_identity()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_item_envelope_invariants()
         RETURNS trigger AS $$
         DECLARE
             envelope_target TEXT;
             envelope_extraction UUID;
         BEGIN
             SELECT target_kind, source_extraction_id
               INTO envelope_target, envelope_extraction
               FROM ingestion_envelopes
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
        "CREATE TRIGGER ingestion_items_envelope_invariants
         BEFORE INSERT OR UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_item_envelope_invariants()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ingestion_artifacts (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            envelope_id UUID NOT NULL,
            artifact_kind TEXT NOT NULL CHECK (artifact_kind IN (
                'original_upload', 'rendered_page', 'extraction_evidence', 'normalized_snapshot'
            )),
            storage_backend TEXT NOT NULL DEFAULT 'postgres_bytea'
                CHECK (storage_backend = 'postgres_bytea'),
            storage_key TEXT,
            data BYTEA,
            sha256 TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{{64}}$'),
            content_type TEXT NOT NULL,
            byte_size BIGINT NOT NULL CHECK (byte_size >= 0),
            page_index INTEGER CHECK (page_index IS NULL OR page_index >= 0),
            renderer_name TEXT,
            renderer_version TEXT,
            normalized_transform JSONB CHECK (
                normalized_transform IS NULL OR jsonb_typeof(normalized_transform) = 'object'
            ),
            retention_state TEXT NOT NULL DEFAULT 'transient' CHECK (retention_state IN (
                'transient', 'retained', 'durable', 'purge_scheduled', 'purged'
            )),
            expires_at TIMESTAMPTZ,
            purged_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, envelope_id, id),
            CHECK (storage_key IS NULL),
            CHECK (
                (retention_state <> 'purged' AND data IS NOT NULL AND octet_length(data) = byte_size)
                OR (retention_state = 'purged' AND data IS NULL)
            ),
            CHECK (
                (retention_state = 'purged' AND purged_at IS NOT NULL)
                OR (retention_state <> 'purged' AND purged_at IS NULL)
            ),
            CHECK (
                (content_type IN ('text/csv', 'application/csv', 'text/plain') AND byte_size <= 10485760)
                OR (content_type IN ('application/pdf', 'image/png', 'image/jpeg', 'image/webp') AND byte_size <= 15728640)
                OR (content_type = 'application/json' AND byte_size <= 1048576)
            ),
            FOREIGN KEY (workspace_id, envelope_id)
                REFERENCES ingestion_envelopes (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_artifacts_envelope
         ON ingestion_artifacts (workspace_id, envelope_id, artifact_kind, page_index)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_artifact_evidence_immutability()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.id IS DISTINCT FROM OLD.id
                OR NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                OR NEW.envelope_id IS DISTINCT FROM OLD.envelope_id
                OR NEW.artifact_kind IS DISTINCT FROM OLD.artifact_kind
                OR NEW.storage_backend IS DISTINCT FROM OLD.storage_backend
                OR NEW.storage_key IS DISTINCT FROM OLD.storage_key
                OR NEW.sha256 IS DISTINCT FROM OLD.sha256
                OR NEW.content_type IS DISTINCT FROM OLD.content_type
                OR NEW.byte_size IS DISTINCT FROM OLD.byte_size
                OR NEW.page_index IS DISTINCT FROM OLD.page_index
                OR NEW.renderer_name IS DISTINCT FROM OLD.renderer_name
                OR NEW.renderer_version IS DISTINCT FROM OLD.renderer_version
                OR NEW.normalized_transform IS DISTINCT FROM OLD.normalized_transform
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'ingestion artifact evidence identity is immutable';
             END IF;

             IF OLD.retention_state = 'purged' THEN
                 IF NEW.retention_state IS DISTINCT FROM OLD.retention_state
                    OR NEW.data IS DISTINCT FROM OLD.data
                    OR NEW.expires_at IS DISTINCT FROM OLD.expires_at
                    OR NEW.purged_at IS DISTINCT FROM OLD.purged_at THEN
                     RAISE EXCEPTION 'purged ingestion artifacts are immutable';
                 END IF;
                 RETURN NEW;
             END IF;

             IF NEW.retention_state = 'purged' THEN
                 IF NEW.data IS NOT NULL THEN
                     RAISE EXCEPTION 'purged ingestion artifacts must clear evidence bytes';
                 END IF;
                 IF NEW.purged_at IS NULL THEN
                     RAISE EXCEPTION 'purged ingestion artifacts require purged_at';
                 END IF;
             ELSIF NEW.data IS DISTINCT FROM OLD.data THEN
                 RAISE EXCEPTION 'ingestion artifact evidence bytes are immutable before purge';
             END IF;

             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_artifacts_evidence_immutability
         BEFORE UPDATE ON ingestion_artifacts
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_artifact_evidence_immutability()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ingestion_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            envelope_id UUID NOT NULL,
            item_id UUID,
            artifact_id UUID,
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            axis TEXT NOT NULL CHECK (axis IN (
                'envelope_ingestion', 'item_ingestion', 'review', 'commit', 'artifact', 'envelope_account'
            )),
            event_type TEXT NOT NULL,
            previous_state TEXT,
            next_state TEXT,
            reason TEXT,
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (jsonb_typeof(metadata) = 'object'),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, envelope_id)
                REFERENCES ingestion_envelopes (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, envelope_id, item_id)
                REFERENCES ingestion_items (workspace_id, envelope_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, envelope_id, artifact_id)
                REFERENCES ingestion_artifacts (workspace_id, envelope_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_events_envelope
         ON ingestion_events (workspace_id, envelope_id, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_ingestion_events_item
         ON ingestion_events (workspace_id, item_id, created_at, id)
         WHERE item_id IS NOT NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE
         ON ingestion_envelopes, ingestion_items, ingestion_artifacts TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE DELETE ON ingestion_envelopes, ingestion_items, ingestion_artifacts FROM app_runtime"
    )
    .statement()
    .await?;

    db::query!(tx, "GRANT SELECT, INSERT ON ingestion_events TO app_runtime")
        .statement()
        .await?;

    db::query!(tx, "REVOKE UPDATE, DELETE ON ingestion_events FROM app_runtime")
        .statement()
        .await?;

    db::query!(
        tx,
        "DO $$
         DECLARE
             tbl TEXT;
         BEGIN
             FOREACH tbl IN ARRAY ARRAY[
                 'ingestion_envelopes', 'ingestion_items', 'ingestion_artifacts', 'ingestion_events'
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
