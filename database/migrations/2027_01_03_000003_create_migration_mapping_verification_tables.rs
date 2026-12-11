use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_codes_workspace_id_id ON tax_codes (workspace_id, id)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_dimensions_workspace_id_id ON dimensions (workspace_id, id)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_journal_lines_workspace_id_id ON journal_lines (workspace_id, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_mappings (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            root_batch_id UUID NOT NULL,
            introduced_batch_id UUID NOT NULL,
            subject_type TEXT NOT NULL CHECK (subject_type IN (
                'account', 'party', 'tax_code', 'dimension', 'currency', 'financial_account',
                'rounding_policy', 'opening_balance_policy'
            )),
            subject_key TEXT NOT NULL CHECK (octet_length(subject_key) BETWEEN 1 AND 512),
            subject_object_identity_id UUID,
            source_display_metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(source_display_metadata) = 'object' AND octet_length(source_display_metadata::text) <= 65536
            ),
            dependency_input_json JSONB NOT NULL CHECK (
                jsonb_typeof(dependency_input_json) = 'object' AND octet_length(dependency_input_json::text) <= 131072
            ),
            dependency_input_sha256 TEXT NOT NULL CHECK (dependency_input_sha256 ~ '^[0-9a-f]{{64}}$'),
            proposed_target_type TEXT CHECK (
                proposed_target_type IS NULL OR proposed_target_type IN (
                    'account', 'party', 'tax_code', 'dimension', 'financial_account', 'policy', 'no_target'
                )
            ),
            proposed_target_id UUID,
            decision_action TEXT CHECK (
                decision_action IS NULL OR decision_action IN ('create_new', 'reuse_existing', 'quarantine')
            ),
            status TEXT NOT NULL CHECK (status IN (
                'proposed', 'needs_review', 'approved', 'rejected', 'superseded', 'stale_requires_reapproval'
            )),
            confidence_basis_points INTEGER CHECK (confidence_basis_points IS NULL OR confidence_basis_points BETWEEN 0 AND 10000),
            evidence_metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(evidence_metadata) = 'object' AND octet_length(evidence_metadata::text) <= 65536
            ),
            resolution_reason TEXT CHECK (resolution_reason IS NULL OR octet_length(resolution_reason) <= 2048),
            mapping_version INTEGER NOT NULL CHECK (mapping_version >= 1),
            supersedes_mapping_id UUID,
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, root_batch_id, subject_type, subject_key, mapping_version),
            UNIQUE (workspace_id, supersedes_mapping_id),
            FOREIGN KEY (workspace_id, root_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, introduced_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, subject_object_identity_id)
                REFERENCES migration_object_identities (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, supersedes_mapping_id)
                REFERENCES migration_mappings (workspace_id, id) DEFERRABLE INITIALLY IMMEDIATE,
            CHECK (
                (mapping_version = 1 AND supersedes_mapping_id IS NULL)
                OR (mapping_version > 1 AND supersedes_mapping_id IS NOT NULL)
            ),
            CHECK (
                (subject_object_identity_id IS NULL) = (subject_type IN ('currency', 'rounding_policy', 'opening_balance_policy'))
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_mapping_lineage()
         RETURNS trigger AS $$
         DECLARE
             max_version INTEGER;
             head_id UUID;
             root_locked UUID;
             identity_root UUID;
             identity_type TEXT;
         BEGIN
             SELECT id INTO root_locked
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.root_batch_id
             FOR NO KEY UPDATE;
             IF NOT FOUND THEN
                 RAISE EXCEPTION 'migration mapping root batch missing';
             END IF;

             SELECT root_batch_id INTO root_locked
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.introduced_batch_id;
             IF NOT FOUND OR root_locked <> NEW.root_batch_id THEN
                 RAISE EXCEPTION 'migration mapping introduced batch does not belong to its root chain';
             END IF;

             IF NEW.subject_object_identity_id IS NOT NULL THEN
                 SELECT root_batch_id, source_object_type INTO identity_root, identity_type
                 FROM migration_object_identities
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.subject_object_identity_id;
                 IF NOT FOUND THEN
                     RAISE EXCEPTION 'migration mapping object identity missing';
                 END IF;
                 IF identity_root <> NEW.root_batch_id THEN
                     RAISE EXCEPTION 'migration mapping object identity does not belong to its root chain';
                 END IF;
                 IF NEW.subject_key <> NEW.subject_object_identity_id::text THEN
                     RAISE EXCEPTION 'object-backed migration mapping subject key must be the object identity id';
                 END IF;
                 IF (NEW.subject_type = 'account' AND identity_type <> 'account')
                    OR (NEW.subject_type = 'party' AND identity_type NOT IN ('customer', 'vendor', 'employee'))
                    OR (NEW.subject_type = 'tax_code' AND identity_type <> 'tax_code')
                    OR (NEW.subject_type = 'dimension' AND identity_type NOT IN ('class', 'location'))
                    OR (NEW.subject_type = 'financial_account' AND identity_type <> 'account') THEN
                     RAISE EXCEPTION 'migration mapping subject type does not match object identity type';
                 END IF;
             END IF;

             SELECT max(mapping_version) INTO max_version
             FROM migration_mappings
             WHERE workspace_id = NEW.workspace_id
               AND root_batch_id = NEW.root_batch_id
               AND subject_type = NEW.subject_type
               AND subject_key = NEW.subject_key;

             IF NEW.mapping_version = 1 THEN
                 IF max_version IS NOT NULL THEN
                     RAISE EXCEPTION 'migration mapping first version must be unique';
                 END IF;
                 RETURN NEW;
             END IF;

             IF max_version IS DISTINCT FROM NEW.mapping_version - 1 THEN
                 RAISE EXCEPTION 'migration mapping versions must extend the immediate chain head';
             END IF;
             SELECT id INTO head_id
             FROM migration_mappings
             WHERE workspace_id = NEW.workspace_id
               AND root_batch_id = NEW.root_batch_id
               AND subject_type = NEW.subject_type
               AND subject_key = NEW.subject_key
               AND mapping_version = max_version;
             IF head_id IS DISTINCT FROM NEW.supersedes_mapping_id THEN
                 RAISE EXCEPTION 'migration mapping successor must supersede the current chain head';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_mappings_enforce_lineage
         BEFORE INSERT ON migration_mappings
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_mapping_lineage()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_mappings_append_only
         BEFORE UPDATE OR DELETE ON migration_mappings
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_mapping_states (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            root_batch_id UUID NOT NULL,
            subject_type TEXT NOT NULL,
            subject_key TEXT NOT NULL,
            current_mapping_id UUID NOT NULL,
            status TEXT NOT NULL CHECK (status IN (
                'proposed', 'needs_review', 'approved', 'rejected', 'superseded', 'stale_requires_reapproval'
            )),
            current_dependency_input_sha256 TEXT NOT NULL CHECK (current_dependency_input_sha256 ~ '^[0-9a-f]{{64}}$'),
            version BIGINT NOT NULL DEFAULT 1 CHECK (version >= 1),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, root_batch_id, subject_type, subject_key),
            FOREIGN KEY (workspace_id, root_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, current_mapping_id)
                REFERENCES migration_mappings (workspace_id, id) ON DELETE RESTRICT
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_mapping_state()
         RETURNS trigger AS $$
         DECLARE
             mapping_root UUID;
             mapping_subject_type TEXT;
             mapping_subject_key TEXT;
             mapping_hash TEXT;
         BEGIN
             SELECT root_batch_id, subject_type, subject_key, dependency_input_sha256
               INTO mapping_root, mapping_subject_type, mapping_subject_key, mapping_hash
               FROM migration_mappings
              WHERE workspace_id = NEW.workspace_id AND id = NEW.current_mapping_id;
             IF NOT FOUND
                OR mapping_root <> NEW.root_batch_id
                OR mapping_subject_type <> NEW.subject_type
                OR mapping_subject_key <> NEW.subject_key THEN
                 RAISE EXCEPTION 'migration mapping state does not match current mapping version';
             END IF;
             IF mapping_hash <> NEW.current_dependency_input_sha256 THEN
                 RAISE EXCEPTION 'migration mapping state dependency hash does not match current mapping version';
             END IF;
             IF TG_OP = 'UPDATE' AND NEW.version < OLD.version THEN
                 RAISE EXCEPTION 'migration mapping state version cannot regress';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_mapping_state_heads_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF EXISTS (
                 SELECT 1
                 FROM migration_mapping_states state
                 JOIN migration_mappings current
                   ON current.workspace_id = state.workspace_id
                  AND current.id = state.current_mapping_id
                 WHERE state.workspace_id = NEW.workspace_id
                   AND state.root_batch_id = NEW.root_batch_id
                   AND state.subject_type = NEW.subject_type
                   AND state.subject_key = NEW.subject_key
                   AND current.mapping_version < (
                       SELECT max(head.mapping_version)
                       FROM migration_mappings head
                       WHERE head.workspace_id = NEW.workspace_id
                         AND head.root_batch_id = NEW.root_batch_id
                         AND head.subject_type = NEW.subject_type
                         AND head.subject_key = NEW.subject_key
                   )
             ) THEN
                 RAISE EXCEPTION 'migration mapping state must advance to the inserted chain head by commit';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_mappings_state_head_at_commit
         AFTER INSERT ON migration_mappings
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_mapping_state_heads_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_mapping_state_decision_evidence_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.status = 'approved'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_mapping_decisions decisions
                    WHERE decisions.workspace_id = NEW.workspace_id
                      AND decisions.mapping_id = NEW.current_mapping_id
                      AND decisions.dependency_input_sha256 = NEW.current_dependency_input_sha256
                      AND decisions.decision_type IN ('create_new', 'reuse_existing')
                ) THEN
                 RAISE EXCEPTION 'approved migration mapping states require exact immutable approval decision evidence';
             END IF;
             IF NEW.status = 'rejected'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_mapping_decisions decisions
                    WHERE decisions.workspace_id = NEW.workspace_id
                      AND decisions.mapping_id = NEW.current_mapping_id
                      AND decisions.dependency_input_sha256 = NEW.current_dependency_input_sha256
                      AND decisions.decision_type IN ('reject', 'quarantine')
                ) THEN
                 RAISE EXCEPTION 'rejected migration mapping states require exact immutable rejection or quarantine decision evidence';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_mapping_states_require_decision_evidence
         AFTER INSERT OR UPDATE OF status, current_mapping_id ON migration_mapping_states
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_mapping_state_decision_evidence_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_mapping_states_validate
         BEFORE INSERT OR UPDATE ON migration_mapping_states
         FOR EACH ROW EXECUTE FUNCTION validate_migration_mapping_state()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_mapping_decisions (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            mapping_id UUID NOT NULL,
            mapping_version INTEGER NOT NULL CHECK (mapping_version >= 1),
            decision_sha256 TEXT NOT NULL CHECK (decision_sha256 ~ '^[0-9a-f]{{64}}$'),
            dependency_input_sha256 TEXT NOT NULL CHECK (dependency_input_sha256 ~ '^[0-9a-f]{{64}}$'),
            decision_type TEXT NOT NULL CHECK (decision_type IN ('create_new', 'reuse_existing', 'quarantine', 'reject')),
            decision_target_type TEXT CHECK (
                decision_target_type IS NULL OR decision_target_type IN ('account', 'party', 'tax_code', 'dimension', 'financial_account')
            ),
            decision_target_id UUID,
            target_diff_json JSONB NOT NULL CHECK (
                jsonb_typeof(target_diff_json) = 'object' AND octet_length(target_diff_json::text) <= 131072
            ),
            actor_capability TEXT NOT NULL CHECK (actor_capability IN ('owner', 'admin', 'accountant')),
            signed_off_by BIGINT NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
            signed_off_at TIMESTAMPTZ NOT NULL,
            accountant_note_sha256 TEXT CHECK (accountant_note_sha256 IS NULL OR accountant_note_sha256 ~ '^[0-9a-f]{{64}}$'),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, mapping_id, decision_type),
            CHECK (
                (decision_type = 'reuse_existing' AND decision_target_type IS NOT NULL AND decision_target_id IS NOT NULL)
                OR (decision_type <> 'reuse_existing' AND decision_target_type IS NULL AND decision_target_id IS NULL)
            ),
            FOREIGN KEY (workspace_id, mapping_id)
                REFERENCES migration_mappings (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_mapping_decision()
         RETURNS trigger AS $$
         DECLARE
             version INTEGER;
             dependency_hash TEXT;
         BEGIN
             SELECT mapping_version, dependency_input_sha256 INTO version, dependency_hash
             FROM migration_mappings
             WHERE workspace_id = NEW.workspace_id AND id = NEW.mapping_id;
             IF NOT FOUND OR version <> NEW.mapping_version OR dependency_hash <> NEW.dependency_input_sha256 THEN
                 RAISE EXCEPTION 'migration mapping decision does not match exact mapping version and dependency hash';
             END IF;
             IF NOT EXISTS (
                    SELECT 1
                    FROM workspace_members members
                    WHERE members.workspace_id = NEW.workspace_id
                      AND members.user_id = NEW.signed_off_by
                      AND members.role = NEW.actor_capability
                ) THEN
                 RAISE EXCEPTION 'migration mapping signoff capability must match workspace membership role';
             END IF;
             IF NEW.decision_type = 'reuse_existing' THEN
                 IF NOT EXISTS (
                     SELECT 1
                     FROM (
                         SELECT CASE NEW.decision_target_type
                             WHEN 'account' THEN (SELECT COUNT(*) FROM accounts WHERE workspace_id = NEW.workspace_id AND id = NEW.decision_target_id)
                             WHEN 'party' THEN (SELECT COUNT(*) FROM parties WHERE workspace_id = NEW.workspace_id AND id = NEW.decision_target_id)
                             WHEN 'tax_code' THEN (SELECT COUNT(*) FROM tax_codes WHERE workspace_id = NEW.workspace_id AND id = NEW.decision_target_id)
                             WHEN 'dimension' THEN (SELECT COUNT(*) FROM dimensions WHERE workspace_id = NEW.workspace_id AND id = NEW.decision_target_id)
                             WHEN 'financial_account' THEN (SELECT COUNT(*) FROM financial_accounts WHERE workspace_id = NEW.workspace_id AND id = NEW.decision_target_id)
                             ELSE 0
                         END AS target_count
                     ) targets
                     WHERE targets.target_count = 1
                 ) THEN
                     RAISE EXCEPTION 'migration mapping reuse decision target must exist in the workspace';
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
        "CREATE TRIGGER migration_mapping_decisions_validate
         BEFORE INSERT ON migration_mapping_decisions
         FOR EACH ROW EXECUTE FUNCTION validate_migration_mapping_decision()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_mapping_decisions_append_only
         BEFORE UPDATE OR DELETE ON migration_mapping_decisions
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_mapping_decision_evidence_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.status = 'approved'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_mapping_decisions decisions
                    WHERE decisions.workspace_id = NEW.workspace_id
                      AND decisions.mapping_id = NEW.id
                      AND decisions.mapping_version = NEW.mapping_version
                      AND decisions.dependency_input_sha256 = NEW.dependency_input_sha256
                      AND decisions.decision_type IN ('create_new', 'reuse_existing')
                ) THEN
                 RAISE EXCEPTION 'approved migration mappings require exact immutable decision evidence by commit';
             END IF;
             IF NEW.status = 'rejected'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_mapping_decisions decisions
                    WHERE decisions.workspace_id = NEW.workspace_id
                      AND decisions.mapping_id = NEW.id
                      AND decisions.mapping_version = NEW.mapping_version
                      AND decisions.dependency_input_sha256 = NEW.dependency_input_sha256
                      AND decisions.decision_type IN ('reject', 'quarantine')
                ) THEN
                 RAISE EXCEPTION 'rejected migration mappings require exact immutable decision evidence by commit';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_mappings_require_decision_evidence
         AFTER INSERT ON migration_mappings
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_mapping_decision_evidence_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_verification_input_snapshots (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            canonical_inputs_json JSONB NOT NULL CHECK (
                jsonb_typeof(canonical_inputs_json) = 'object' AND octet_length(canonical_inputs_json::text) <= 4194304
            ),
            object_chain_heads_json JSONB NOT NULL CHECK (jsonb_typeof(object_chain_heads_json) = 'array' AND octet_length(object_chain_heads_json::text) <= 1048576),
            mapping_decisions_json JSONB NOT NULL CHECK (jsonb_typeof(mapping_decisions_json) = 'array' AND octet_length(mapping_decisions_json::text) <= 1048576),
            effective_target_links_json JSONB NOT NULL CHECK (jsonb_typeof(effective_target_links_json) = 'array' AND octet_length(effective_target_links_json::text) <= 1048576),
            target_references_json JSONB NOT NULL CHECK (jsonb_typeof(target_references_json) = 'array' AND octet_length(target_references_json::text) <= 1048576),
            artifact_references_json JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(artifact_references_json) = 'array' AND octet_length(artifact_references_json::text) <= 1048576),
            period_start DATE,
            period_end DATE,
            currency_code CHAR(3),
            verifier_version TEXT NOT NULL CHECK (octet_length(verifier_version) BETWEEN 1 AND 128),
            rule_version TEXT NOT NULL CHECK (octet_length(rule_version) BETWEEN 1 AND 128),
            schema_version TEXT NOT NULL CHECK (octet_length(schema_version) BETWEEN 1 AND 128),
            canonical_snapshot_sha256 TEXT NOT NULL CHECK (canonical_snapshot_sha256 ~ '^[0-9a-f]{{64}}$'),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            CHECK ((period_start IS NULL) = (period_end IS NULL)),
            CHECK (period_end IS NULL OR period_start IS NULL OR period_end >= period_start)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_verification_input_snapshots_append_only
         BEFORE UPDATE OR DELETE ON migration_verification_input_snapshots
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_verification_reports (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            verification_type TEXT NOT NULL CHECK (verification_type IN (
                'pre_commit_validation', 'post_commit_verification', 'final_cutover_verification'
            )),
            verifier_version TEXT NOT NULL CHECK (octet_length(verifier_version) BETWEEN 1 AND 128),
            rules_version TEXT NOT NULL CHECK (octet_length(rules_version) BETWEEN 1 AND 128),
            started_at TIMESTAMPTZ NOT NULL,
            finished_at TIMESTAMPTZ NOT NULL,
            overall_result TEXT NOT NULL CHECK (overall_result IN (
                'passed', 'passed_with_remediation', 'documented_difference', 'failed', 'unresolved'
            )),
            corrective_remediation_batch_id UUID,
            remediates_verification_report_id UUID,
            critical_count INTEGER NOT NULL DEFAULT 0 CHECK (critical_count >= 0),
            blocking_count INTEGER NOT NULL DEFAULT 0 CHECK (blocking_count >= 0),
            summary_json JSONB NOT NULL CHECK (
                jsonb_typeof(summary_json) = 'object' AND octet_length(summary_json::text) <= 1048576
            ),
            report_sha256 TEXT NOT NULL CHECK (report_sha256 ~ '^[0-9a-f]{{64}}$'),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, corrective_remediation_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, remediates_verification_report_id)
                REFERENCES migration_verification_reports (workspace_id, id) ON DELETE RESTRICT,
            CHECK (finished_at >= started_at),
            CHECK (overall_result NOT IN ('passed', 'passed_with_remediation') OR critical_count = 0 AND blocking_count = 0),
            CHECK (
                (overall_result = 'passed_with_remediation')
                = (corrective_remediation_batch_id IS NOT NULL AND remediates_verification_report_id IS NOT NULL)
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE migration_batch_events
         ADD CONSTRAINT migration_batch_events_verification_report_fk
         FOREIGN KEY (workspace_id, verification_report_id)
         REFERENCES migration_verification_reports (workspace_id, id) ON DELETE RESTRICT"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_batch_event_verification_scope()
         RETURNS trigger AS $$
         DECLARE
             report_batch UUID;
         BEGIN
             IF NEW.verification_report_id IS NOT NULL THEN
                 SELECT batch_id INTO report_batch
                 FROM migration_verification_reports
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.verification_report_id;
                 IF report_batch IS NULL OR report_batch <> NEW.batch_id THEN
                     RAISE EXCEPTION 'migration batch verification event evidence must belong to the same batch';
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
        "CREATE TRIGGER migration_batch_events_validate_verification_scope
         BEFORE INSERT ON migration_batch_events
         FOR EACH ROW EXECUTE FUNCTION validate_migration_batch_event_verification_scope()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_verification_remediation_provenance()
         RETURNS trigger AS $$
         DECLARE
             corrective_kind TEXT;
             corrective_parent UUID;
             corrective_status TEXT;
             remediated_batch UUID;
             remediated_type TEXT;
             remediated_result TEXT;
         BEGIN
             IF NEW.overall_result <> 'passed_with_remediation' THEN
                 RETURN NEW;
             END IF;
             IF NEW.verification_type <> 'post_commit_verification' THEN
                 RAISE EXCEPTION 'passed-with-remediation verification must be post-commit verification';
             END IF;
             SELECT batch_kind, parent_batch_id, status
               INTO corrective_kind, corrective_parent, corrective_status
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.corrective_remediation_batch_id;
             IF NOT FOUND
                OR corrective_kind <> 'corrective_remediation'
                OR corrective_parent <> NEW.batch_id
                OR corrective_status <> 'verified' THEN
                 RAISE EXCEPTION 'passed-with-remediation verification requires a verified corrective child batch';
             END IF;
             SELECT batch_id, verification_type, overall_result
               INTO remediated_batch, remediated_type, remediated_result
             FROM migration_verification_reports
             WHERE workspace_id = NEW.workspace_id AND id = NEW.remediates_verification_report_id;
             IF NOT FOUND
                OR remediated_batch <> NEW.batch_id
                OR remediated_type <> 'post_commit_verification'
                OR remediated_result NOT IN ('failed', 'unresolved') THEN
                 RAISE EXCEPTION 'passed-with-remediation verification must reference the failed post-commit report it remediates';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_verification_reports_validate_remediation_provenance
         BEFORE INSERT ON migration_verification_reports
         FOR EACH ROW EXECUTE FUNCTION validate_migration_verification_remediation_provenance()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_verification_report_inputs (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            verification_report_id UUID NOT NULL,
            input_snapshot_id UUID NOT NULL,
            position INTEGER NOT NULL CHECK (position >= 1),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, verification_report_id, input_snapshot_id),
            UNIQUE (workspace_id, verification_report_id, position),
            FOREIGN KEY (workspace_id, verification_report_id)
                REFERENCES migration_verification_reports (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, input_snapshot_id)
                REFERENCES migration_verification_input_snapshots (workspace_id, id) ON DELETE RESTRICT
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_verification_report_input()
         RETURNS trigger AS $$
         DECLARE
             report_batch UUID;
             input_batch UUID;
             report_root UUID;
             input_root UUID;
         BEGIN
             SELECT batch_id INTO report_batch
             FROM migration_verification_reports
             WHERE workspace_id = NEW.workspace_id AND id = NEW.verification_report_id;
             SELECT batch_id INTO input_batch
             FROM migration_verification_input_snapshots
             WHERE workspace_id = NEW.workspace_id AND id = NEW.input_snapshot_id;
             SELECT root_batch_id INTO report_root
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = report_batch;
             SELECT root_batch_id INTO input_root
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = input_batch;
             IF report_root IS NULL OR input_root IS NULL OR report_root <> input_root THEN
                 RAISE EXCEPTION 'verification report inputs must belong to the same migration root chain as the report';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_verification_report_inputs_validate_batch
         BEFORE INSERT ON migration_verification_report_inputs
         FOR EACH ROW EXECUTE FUNCTION validate_migration_verification_report_input()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_report_has_inputs()
         RETURNS trigger AS $$
         BEGIN
             IF NOT EXISTS (
                 SELECT 1
                 FROM migration_verification_report_inputs inputs
                 WHERE inputs.workspace_id = NEW.workspace_id
                   AND inputs.verification_report_id = NEW.id
             ) THEN
                 RAISE EXCEPTION 'migration verification reports require at least one immutable input snapshot';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_verification_reports_require_inputs
         AFTER INSERT ON migration_verification_reports
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_report_has_inputs()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_verification_reports_append_only
         BEFORE UPDATE OR DELETE ON migration_verification_reports
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_verification_report_inputs_append_only
         BEFORE UPDATE OR DELETE ON migration_verification_report_inputs
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_control_totals (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            verification_report_id UUID,
            report_kind TEXT NOT NULL CHECK (report_kind IN (
                'trial_balance', 'balance_sheet', 'profit_and_loss', 'journal_count',
                'bank_transaction_count', 'tax_summary', 'reconciliation_summary', 'custom_control'
            )),
            period_start DATE,
            period_end DATE,
            currency_code CHAR(3),
            accounting_basis TEXT CHECK (accounting_basis IS NULL OR accounting_basis IN ('accrual', 'cash')),
            expected_value NUMERIC(20, 8),
            actual_value NUMERIC(20, 8),
            delta_value NUMERIC(20, 8),
            expected_count BIGINT,
            actual_count BIGINT,
            count_delta BIGINT,
            canonical_comparison_sha256 TEXT NOT NULL CHECK (canonical_comparison_sha256 ~ '^[0-9a-f]{{64}}$'),
            tolerance_policy_json JSONB NOT NULL CHECK (
                jsonb_typeof(tolerance_policy_json) = 'object' AND octet_length(tolerance_policy_json::text) <= 16384
            ),
            result TEXT NOT NULL CHECK (result IN ('matched', 'documented_difference', 'unresolved', 'not_applicable')),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, verification_report_id)
                REFERENCES migration_verification_reports (workspace_id, id) ON DELETE SET NULL,
            CHECK ((period_start IS NULL) = (period_end IS NULL)),
            CHECK (period_end IS NULL OR period_start IS NULL OR period_end >= period_start),
            CHECK ((expected_value IS NULL) = (actual_value IS NULL)),
            CHECK ((expected_count IS NULL) = (actual_count IS NULL)),
            CHECK (
                expected_value IS NULL OR delta_value IS NULL
                OR delta_value = actual_value - expected_value
            ),
            CHECK (
                expected_count IS NULL OR count_delta IS NULL
                OR count_delta = actual_count - expected_count
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_control_total_scope()
         RETURNS trigger AS $$
         DECLARE
             report_batch UUID;
         BEGIN
             IF NEW.verification_report_id IS NOT NULL THEN
                 SELECT batch_id INTO report_batch
                 FROM migration_verification_reports
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.verification_report_id;
                 IF report_batch IS NULL OR report_batch <> NEW.batch_id THEN
                     RAISE EXCEPTION 'migration control totals must belong to the same batch as their verification report';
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
        "CREATE TRIGGER migration_control_totals_validate_scope
         BEFORE INSERT ON migration_control_totals
         FOR EACH ROW EXECUTE FUNCTION validate_migration_control_total_scope()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_control_totals_append_only
         BEFORE UPDATE OR DELETE ON migration_control_totals
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_exceptions (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            verification_report_id UUID,
            control_total_id UUID,
            object_identity_id UUID,
            migration_object_id UUID,
            severity TEXT NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
            reason_code TEXT NOT NULL CHECK (octet_length(reason_code) BETWEEN 1 AND 128),
            status TEXT NOT NULL CHECK (status IN ('open', 'acknowledged', 'resolved', 'accepted', 'quarantined')),
            owner_explanation TEXT NOT NULL CHECK (octet_length(owner_explanation) BETWEEN 1 AND 4096),
            resolution_evidence_json JSONB CHECK (
                resolution_evidence_json IS NULL OR (jsonb_typeof(resolution_evidence_json) = 'object' AND octet_length(resolution_evidence_json::text) <= 65536)
            ),
            version BIGINT NOT NULL DEFAULT 1 CHECK (version >= 1),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, verification_report_id)
                REFERENCES migration_verification_reports (workspace_id, id) ON DELETE SET NULL,
            FOREIGN KEY (workspace_id, control_total_id)
                REFERENCES migration_control_totals (workspace_id, id) ON DELETE SET NULL,
            FOREIGN KEY (workspace_id, object_identity_id)
                REFERENCES migration_object_identities (workspace_id, id) ON DELETE SET NULL,
            FOREIGN KEY (workspace_id, migration_object_id)
                REFERENCES migration_objects (workspace_id, id) ON DELETE SET NULL
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_exception_scope()
         RETURNS trigger AS $$
         DECLARE
             referenced_batch UUID;
             exception_root UUID;
         BEGIN
             SELECT root_batch_id INTO exception_root
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.batch_id;
             IF exception_root IS NULL THEN
                 RAISE EXCEPTION 'migration exception batch is missing';
             END IF;
             IF NEW.verification_report_id IS NOT NULL THEN
                 SELECT batch_id INTO referenced_batch
                 FROM migration_verification_reports
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.verification_report_id;
                 IF referenced_batch IS NULL OR referenced_batch <> NEW.batch_id THEN
                     RAISE EXCEPTION 'migration exceptions must belong to the same batch as their verification report';
                 END IF;
             END IF;
             IF NEW.control_total_id IS NOT NULL THEN
                 SELECT batch_id INTO referenced_batch
                 FROM migration_control_totals
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.control_total_id;
                 IF referenced_batch IS NULL OR referenced_batch <> NEW.batch_id THEN
                     RAISE EXCEPTION 'migration exceptions must belong to the same batch as their control total';
                 END IF;
             END IF;
             IF NEW.object_identity_id IS NOT NULL THEN
                 SELECT root_batch_id INTO referenced_batch
                 FROM migration_object_identities
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.object_identity_id;
                 IF referenced_batch IS NULL OR referenced_batch <> exception_root THEN
                     RAISE EXCEPTION 'migration exceptions must reference object identities in the same root batch chain';
                 END IF;
             END IF;
             IF NEW.migration_object_id IS NOT NULL THEN
                 SELECT batches.root_batch_id INTO referenced_batch
                 FROM migration_objects objects
                 JOIN migration_batches batches
                   ON batches.workspace_id = objects.workspace_id
                  AND batches.id = objects.batch_id
                 WHERE objects.workspace_id = NEW.workspace_id AND objects.id = NEW.migration_object_id;
                 IF referenced_batch IS NULL OR referenced_batch <> exception_root THEN
                     RAISE EXCEPTION 'migration exceptions must reference object versions in the same root batch chain';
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
        "CREATE TRIGGER migration_exceptions_validate_scope
         BEFORE INSERT ON migration_exceptions
         FOR EACH ROW EXECUTE FUNCTION validate_migration_exception_scope()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION protect_migration_exception_identity()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.batch_id IS DISTINCT FROM OLD.batch_id
                OR NEW.verification_report_id IS DISTINCT FROM OLD.verification_report_id
                OR NEW.control_total_id IS DISTINCT FROM OLD.control_total_id
                OR NEW.object_identity_id IS DISTINCT FROM OLD.object_identity_id
                OR NEW.migration_object_id IS DISTINCT FROM OLD.migration_object_id
                OR NEW.severity IS DISTINCT FROM OLD.severity
                OR NEW.reason_code IS DISTINCT FROM OLD.reason_code
                OR NEW.owner_explanation IS DISTINCT FROM OLD.owner_explanation
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'migration exception identity and original evidence cannot change';
             END IF;
             IF NEW.version < OLD.version THEN
                 RAISE EXCEPTION 'migration exception version cannot regress';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_exceptions_protect_identity
         BEFORE UPDATE ON migration_exceptions
         FOR EACH ROW EXECUTE FUNCTION protect_migration_exception_identity()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_verification_acceptances (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            verification_report_id UUID NOT NULL,
            report_sha256 TEXT NOT NULL CHECK (report_sha256 ~ '^[0-9a-f]{{64}}$'),
            acceptance_scope_json JSONB NOT NULL CHECK (
                jsonb_typeof(acceptance_scope_json) = 'object' AND octet_length(acceptance_scope_json::text) <= 65536
            ),
            reason TEXT NOT NULL CHECK (octet_length(reason) BETWEEN 1 AND 4096),
            corrective_fallback_expectation TEXT CHECK (
                corrective_fallback_expectation IS NULL OR octet_length(corrective_fallback_expectation) <= 4096
            ),
            signer_user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
            signer_capability TEXT NOT NULL CHECK (signer_capability IN ('owner', 'accountant')),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, verification_report_id)
                REFERENCES migration_verification_reports (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_verification_acceptance()
         RETURNS trigger AS $$
         DECLARE
             report_hash TEXT;
             report_result TEXT;
         BEGIN
             SELECT report_sha256, overall_result INTO report_hash, report_result
             FROM migration_verification_reports
             WHERE workspace_id = NEW.workspace_id AND id = NEW.verification_report_id;
             IF NOT FOUND OR report_hash <> NEW.report_sha256 THEN
                 RAISE EXCEPTION 'verification acceptance must reference the exact report hash';
             END IF;
             IF report_result <> 'documented_difference' THEN
                 RAISE EXCEPTION 'verification acceptance is valid only for documented differences';
             END IF;
             IF NOT EXISTS (
                 SELECT 1
                 FROM workspace_members members
                 WHERE members.workspace_id = NEW.workspace_id
                   AND members.user_id = NEW.signer_user_id
                   AND members.role = NEW.signer_capability
             ) THEN
                 RAISE EXCEPTION 'verification acceptance signer capability must match workspace membership role';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_verification_acceptances_validate
         BEFORE INSERT ON migration_verification_acceptances
         FOR EACH ROW EXECUTE FUNCTION validate_migration_verification_acceptance()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_verification_acceptances_append_only
         BEFORE UPDATE OR DELETE ON migration_verification_acceptances
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION migration_verification_report_row_is_acceptable(
             p_workspace_id UUID,
             p_verification_report_id UUID
         ) RETURNS BOOLEAN AS $$
         SELECT EXISTS (
             SELECT 1
             FROM migration_verification_reports vr
             WHERE vr.workspace_id = p_workspace_id
               AND vr.id = p_verification_report_id
               AND NOT (
                   vr.verification_type = 'post_commit_verification'
                   AND vr.overall_result = 'passed'
                   AND EXISTS (
                       SELECT 1
                       FROM migration_batches corrective
                       WHERE corrective.workspace_id = vr.workspace_id
                         AND corrective.parent_batch_id = vr.batch_id
                         AND corrective.batch_kind = 'corrective_remediation'
                   )
               )
               AND (
                   vr.overall_result IN ('passed', 'passed_with_remediation')
                   OR (
                       vr.overall_result = 'documented_difference'
                       AND EXISTS (
                           SELECT 1
                           FROM migration_verification_acceptances va
                           WHERE va.workspace_id = vr.workspace_id
                             AND va.verification_report_id = vr.id
                             AND va.report_sha256 = vr.report_sha256
                       )
                   )
               )
         )
         $$ LANGUAGE sql STABLE"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION migration_verification_report_is_acceptable(
             p_workspace_id UUID,
             p_batch_id UUID,
             p_verification_type TEXT
         ) RETURNS BOOLEAN AS $$
         SELECT EXISTS (
             SELECT 1
             FROM migration_verification_reports vr
             WHERE vr.workspace_id = p_workspace_id
               AND vr.batch_id = p_batch_id
               AND vr.verification_type = p_verification_type
               AND migration_verification_report_row_is_acceptable(vr.workspace_id, vr.id)
         )
         $$ LANGUAGE sql STABLE"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_batch_transition_truth_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.status = 'ready_for_commit'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_batch_events events
                    JOIN migration_verification_reports vr
                      ON vr.workspace_id = events.workspace_id
                     AND vr.id = events.verification_report_id
                    WHERE events.workspace_id = NEW.workspace_id
                      AND events.batch_id = NEW.id
                      AND events.event_type = 'status_transition'
                      AND events.previous_status = OLD.status
                      AND events.next_status = NEW.status
                      AND events.batch_version = NEW.version
                      AND vr.batch_id = NEW.id
                      AND vr.verification_type = 'pre_commit_validation'
                      AND vr.overall_result = 'passed'
                ) THEN
                 RAISE EXCEPTION 'ready-for-commit migration batches require exact passed pre-commit validation transition evidence';
             END IF;

             IF NEW.status = 'committed'
                AND EXISTS (
                    SELECT 1
                    FROM migration_operations operations
                    WHERE operations.workspace_id = NEW.workspace_id
                      AND operations.batch_id = NEW.id
                      AND operations.status IN ('pending', 'running', 'failed', 'cancelled')
                ) THEN
                 RAISE EXCEPTION 'committed migration batches cannot have incomplete or failed operations';
             END IF;

             IF NEW.status = 'remediation_required'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_verification_reports reports
                    WHERE reports.workspace_id = NEW.workspace_id
                      AND reports.batch_id = NEW.id
                      AND reports.verification_type = 'post_commit_verification'
                      AND reports.overall_result IN ('failed', 'unresolved')
                ) THEN
                 RAISE EXCEPTION 'remediation-required migration batches require failed or unresolved post-commit verification evidence';
             END IF;

             IF NEW.status = 'committed'
                AND NEW.batch_kind = 'corrective_remediation'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_operations operations
                    WHERE operations.workspace_id = NEW.workspace_id
                      AND operations.batch_id = NEW.id
                      AND operations.operation_type IN (
                          'reverse_committed_journal', 'remediate_committed_staging', 'apply_corrective_mapping'
                      )
                      AND operations.status = 'succeeded'
                ) THEN
                 RAISE EXCEPTION 'committed corrective remediation batches require a succeeded corrective operation';
             END IF;

             IF NEW.status = 'remediating'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_batches corrective
                    WHERE corrective.workspace_id = NEW.workspace_id
                      AND corrective.parent_batch_id = NEW.id
                      AND corrective.batch_kind = 'corrective_remediation'
                ) THEN
                 RAISE EXCEPTION 'remediating migration batches require a corrective child batch';
             END IF;

             IF NEW.status = 'verifying'
                AND OLD.status = 'remediating'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_batches corrective
                    WHERE corrective.workspace_id = NEW.workspace_id
                      AND corrective.parent_batch_id = NEW.id
                      AND corrective.batch_kind = 'corrective_remediation'
                      AND corrective.status = 'verified'
                ) THEN
                 RAISE EXCEPTION 'remediating migration batches cannot re-enter verification before the corrective child is verified';
             END IF;

             IF NEW.status = 'verified'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_batch_events events
                    JOIN migration_verification_reports vr
                      ON vr.workspace_id = events.workspace_id
                     AND vr.id = events.verification_report_id
                    WHERE events.workspace_id = NEW.workspace_id
                      AND events.batch_id = NEW.id
                      AND events.event_type = 'status_transition'
                      AND events.previous_status = OLD.status
                      AND events.next_status = NEW.status
                      AND events.batch_version = NEW.version
                      AND vr.batch_id = NEW.id
                      AND vr.verification_type = 'post_commit_verification'
                      AND migration_verification_report_row_is_acceptable(vr.workspace_id, vr.id)
                ) THEN
                 RAISE EXCEPTION 'verified migration batches require exact acceptable post-commit verification transition evidence';
             END IF;

             IF NEW.status = 'cutover_ready'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_batch_events events
                    JOIN migration_verification_reports vr
                      ON vr.workspace_id = events.workspace_id
                     AND vr.id = events.verification_report_id
                    WHERE events.workspace_id = NEW.workspace_id
                      AND events.batch_id = NEW.id
                      AND events.event_type = 'status_transition'
                      AND events.previous_status = OLD.status
                      AND events.next_status = NEW.status
                      AND events.batch_version = NEW.version
                      AND vr.batch_id = NEW.id
                      AND vr.verification_type = 'final_cutover_verification'
                      AND migration_verification_report_row_is_acceptable(vr.workspace_id, vr.id)
                ) THEN
                 RAISE EXCEPTION 'cutover-ready migration batches require exact acceptable final-cutover verification transition evidence';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_batches_require_transition_truth
         AFTER UPDATE OF status ON migration_batches
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_batch_transition_truth_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_target_links (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            object_identity_id UUID NOT NULL,
            migration_object_id UUID NOT NULL,
            link_kind TEXT NOT NULL CHECK (link_kind IN ('ownership', 'usage', 'evidence')),
            target_type TEXT NOT NULL CHECK (target_type IN (
                'account', 'party', 'tax_code', 'dimension', 'financial_account', 'journal_header',
                'journal_line', 'ingestion_envelope', 'ingestion_item', 'reconciliation', 'statement_line',
                'migration_exception'
            )),
            link_role TEXT NOT NULL CHECK (octet_length(link_role) BETWEEN 1 AND 256),
            link_version INTEGER NOT NULL CHECK (link_version >= 1),
            supersedes_link_id UUID,
            account_id UUID,
            party_id UUID,
            tax_code_id UUID,
            dimension_id UUID,
            financial_account_id UUID,
            journal_header_id UUID,
            journal_line_id UUID,
            ingestion_envelope_id UUID,
            ingestion_item_id UUID,
            reconciliation_id UUID,
            statement_line_id UUID,
            migration_exception_id UUID,
            target_hash_sha256 TEXT CHECK (target_hash_sha256 IS NULL OR target_hash_sha256 ~ '^[0-9a-f]{{64}}$'),
            target_version BIGINT CHECK (target_version IS NULL OR target_version >= 0),
            action TEXT NOT NULL CHECK (action IN ('created', 'reused_existing', 'linked_existing', 'referenced', 'evidenced')),
            assertion_state TEXT NOT NULL CHECK (assertion_state IN ('linked', 'retracted_error')),
            reason TEXT CHECK (reason IS NULL OR octet_length(reason) <= 2048),
            approved_mapping_decision_id UUID,
            approved_mapping_version INTEGER CHECK (approved_mapping_version IS NULL OR approved_mapping_version >= 1),
            approved_mapping_sha256 TEXT CHECK (approved_mapping_sha256 IS NULL OR approved_mapping_sha256 ~ '^[0-9a-f]{{64}}$'),
            approved_mapping_dependency_sha256 TEXT CHECK (
                approved_mapping_dependency_sha256 IS NULL OR approved_mapping_dependency_sha256 ~ '^[0-9a-f]{{64}}$'
            ),
            operation_id UUID,
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, object_identity_id, link_kind, target_type, link_role, link_version),
            UNIQUE (workspace_id, supersedes_link_id),
            FOREIGN KEY (workspace_id, object_identity_id)
                REFERENCES migration_object_identities (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, migration_object_id)
                REFERENCES migration_objects (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, supersedes_link_id)
                REFERENCES migration_target_links (workspace_id, id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, account_id)
                REFERENCES accounts (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, party_id)
                REFERENCES parties (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, tax_code_id)
                REFERENCES tax_codes (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, dimension_id)
                REFERENCES dimensions (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, financial_account_id)
                REFERENCES financial_accounts (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, journal_header_id)
                REFERENCES journal_headers (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, journal_line_id)
                REFERENCES journal_lines (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, ingestion_envelope_id)
                REFERENCES ingestion_envelopes (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, ingestion_item_id)
                REFERENCES ingestion_items (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, reconciliation_id)
                REFERENCES reconciliations (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, statement_line_id)
                REFERENCES statement_lines (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, migration_exception_id)
                REFERENCES migration_exceptions (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, approved_mapping_decision_id)
                REFERENCES migration_mapping_decisions (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, operation_id)
                REFERENCES migration_operations (workspace_id, id) ON DELETE RESTRICT,
            CHECK (num_nonnulls(
                account_id, party_id, tax_code_id, dimension_id, financial_account_id,
                journal_header_id, journal_line_id, ingestion_envelope_id, ingestion_item_id,
                reconciliation_id, statement_line_id, migration_exception_id
            ) = 1),
            CHECK (
                (target_type = 'account' AND account_id IS NOT NULL)
                OR (target_type = 'party' AND party_id IS NOT NULL)
                OR (target_type = 'tax_code' AND tax_code_id IS NOT NULL)
                OR (target_type = 'dimension' AND dimension_id IS NOT NULL)
                OR (target_type = 'financial_account' AND financial_account_id IS NOT NULL)
                OR (target_type = 'journal_header' AND journal_header_id IS NOT NULL)
                OR (target_type = 'journal_line' AND journal_line_id IS NOT NULL)
                OR (target_type = 'ingestion_envelope' AND ingestion_envelope_id IS NOT NULL)
                OR (target_type = 'ingestion_item' AND ingestion_item_id IS NOT NULL)
                OR (target_type = 'reconciliation' AND reconciliation_id IS NOT NULL)
                OR (target_type = 'statement_line' AND statement_line_id IS NOT NULL)
                OR (target_type = 'migration_exception' AND migration_exception_id IS NOT NULL)
            ),
            CHECK (
                (link_kind = 'ownership' AND action IN ('created', 'reused_existing', 'linked_existing'))
                OR (link_kind = 'usage' AND action = 'referenced')
                OR (link_kind = 'evidence' AND action = 'evidenced')
            ),
            CHECK (
                (link_version = 1 AND supersedes_link_id IS NULL)
                OR (link_version > 1 AND supersedes_link_id IS NOT NULL)
            ),
            CHECK (
                (approved_mapping_decision_id IS NULL)
                = (approved_mapping_version IS NULL)
                AND (approved_mapping_decision_id IS NULL)
                = (approved_mapping_sha256 IS NULL)
                AND (approved_mapping_decision_id IS NULL)
                = (approved_mapping_dependency_sha256 IS NULL)
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_migration_target_links_identity_chain
         ON migration_target_links (workspace_id, object_identity_id, link_kind, target_type, link_role, link_version DESC)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_target_link_lineage()
         RETURNS trigger AS $$
         DECLARE
             identity_root UUID;
             object_identity UUID;
             object_batch UUID;
             asserting_object_version INTEGER;
             max_object_version INTEGER;
             operation_batch UUID;
             max_version INTEGER;
             head_id UUID;
             conflict_count INTEGER;
             decision_hash TEXT;
             decision_dependency_hash TEXT;
             decision_version INTEGER;
             decision_type TEXT;
            decision_actor_capability TEXT;
             decision_target_type TEXT;
             decision_target_id UUID;
             mapping_id UUID;
             mapping_state_id UUID;
             mapping_subject_type TEXT;
             mapping_subject_key TEXT;
             mapping_subject_identity UUID;
         BEGIN
             SELECT object_identity_id, batch_id, object_version_number
               INTO object_identity, object_batch, asserting_object_version
             FROM migration_objects
             WHERE workspace_id = NEW.workspace_id AND id = NEW.migration_object_id;
             IF NOT FOUND OR object_identity <> NEW.object_identity_id THEN
                 RAISE EXCEPTION 'migration target link object does not belong to its object identity';
             END IF;
             IF NEW.operation_id IS NOT NULL THEN
                 SELECT batch_id INTO operation_batch
                 FROM migration_operations
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.operation_id;
                 IF NOT FOUND OR operation_batch <> object_batch THEN
                     RAISE EXCEPTION 'migration target link operation does not belong to the asserting object batch';
                 END IF;
             END IF;

             SELECT root_batch_id INTO identity_root
             FROM migration_object_identities
             WHERE workspace_id = NEW.workspace_id AND id = NEW.object_identity_id;
             IF NOT FOUND THEN
                 RAISE EXCEPTION 'migration target link object identity missing';
             END IF;

             PERFORM id
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = identity_root
             FOR NO KEY UPDATE;

             PERFORM id
             FROM migration_object_identities
             WHERE workspace_id = NEW.workspace_id AND id = NEW.object_identity_id
             FOR UPDATE;

             SELECT max(object_version_number) INTO max_object_version
             FROM migration_objects
             WHERE workspace_id = NEW.workspace_id AND object_identity_id = NEW.object_identity_id;
             IF asserting_object_version IS DISTINCT FROM max_object_version THEN
                 RAISE EXCEPTION 'migration target links must be asserted by the current object chain head';
             END IF;

             SELECT max(link_version) INTO max_version
             FROM migration_target_links
             WHERE workspace_id = NEW.workspace_id
               AND object_identity_id = NEW.object_identity_id
               AND link_kind = NEW.link_kind
               AND target_type = NEW.target_type
               AND link_role = NEW.link_role;

             IF NEW.link_version = 1 THEN
                 IF max_version IS NOT NULL THEN
                     RAISE EXCEPTION 'migration target link first version must be unique';
                 END IF;
             ELSE
                 IF max_version IS DISTINCT FROM NEW.link_version - 1 THEN
                     RAISE EXCEPTION 'migration target link versions must extend the immediate chain head';
                 END IF;
                 SELECT id INTO head_id
                 FROM migration_target_links
                 WHERE workspace_id = NEW.workspace_id
                   AND object_identity_id = NEW.object_identity_id
                   AND link_kind = NEW.link_kind
                   AND target_type = NEW.target_type
                   AND link_role = NEW.link_role
                   AND link_version = max_version;
                 IF head_id IS DISTINCT FROM NEW.supersedes_link_id THEN
                     RAISE EXCEPTION 'migration target link successor must supersede the current chain head';
                 END IF;
             END IF;

             IF NEW.approved_mapping_decision_id IS NOT NULL THEN
                 SELECT md.decision_sha256, md.dependency_input_sha256, md.mapping_version,
                        md.decision_type, md.actor_capability, md.decision_target_type, md.decision_target_id,
                        mm.id, mm.subject_type, mm.subject_key, mm.subject_object_identity_id
                   INTO decision_hash, decision_dependency_hash, decision_version,
                        decision_type, decision_actor_capability, decision_target_type, decision_target_id,
                        mapping_id, mapping_subject_type, mapping_subject_key, mapping_subject_identity
                   FROM migration_mapping_decisions md
                   JOIN migration_mappings mm
                     ON mm.workspace_id = md.workspace_id AND mm.id = md.mapping_id
                  WHERE md.workspace_id = NEW.workspace_id AND md.id = NEW.approved_mapping_decision_id;
                 IF NOT FOUND
                    OR decision_hash <> NEW.approved_mapping_sha256
                    OR decision_dependency_hash <> NEW.approved_mapping_dependency_sha256
                    OR decision_version <> NEW.approved_mapping_version THEN
                     RAISE EXCEPTION 'migration target link mapping evidence does not match exact approved decision';
                 END IF;
                 IF decision_actor_capability NOT IN ('owner', 'admin', 'accountant') THEN
                     RAISE EXCEPTION 'migration target link approval evidence must use authorized human capability';
                 END IF;
                 IF mapping_subject_identity IS DISTINCT FROM NEW.object_identity_id THEN
                     RAISE EXCEPTION 'migration target link mapping evidence belongs to a different source object';
                 END IF;
                 SELECT state.id INTO mapping_state_id
                   FROM migration_mapping_states state
                   JOIN migration_mappings current
                     ON current.workspace_id = state.workspace_id
                    AND current.id = state.current_mapping_id
                  WHERE state.workspace_id = NEW.workspace_id
                    AND state.root_batch_id = identity_root
                    AND state.subject_type = mapping_subject_type
                    AND state.subject_key = mapping_subject_key
                    AND state.current_mapping_id = mapping_id
                    AND state.status = 'approved'
                    AND state.current_dependency_input_sha256 = decision_dependency_hash
                    AND current.status = 'approved'
                    AND current.mapping_version = (
                        SELECT max(head.mapping_version)
                        FROM migration_mappings head
                        WHERE head.workspace_id = NEW.workspace_id
                          AND head.root_batch_id = identity_root
                          AND head.subject_type = mapping_subject_type
                          AND head.subject_key = mapping_subject_key
                    )
                  FOR UPDATE OF state;
                 IF mapping_state_id IS NULL THEN
                     RAISE EXCEPTION 'migration target link mapping evidence must be the approved current mapping chain head';
                 END IF;
                 IF NEW.action = 'created' AND decision_type <> 'create_new' THEN
                     RAISE EXCEPTION 'created ownership links require create-new mapping evidence';
                 END IF;
                 IF NEW.action IN ('reused_existing', 'linked_existing') THEN
                     IF decision_type <> 'reuse_existing'
                        OR decision_target_type <> NEW.target_type
                        OR decision_target_id IS DISTINCT FROM (CASE NEW.target_type
                            WHEN 'account' THEN NEW.account_id
                            WHEN 'party' THEN NEW.party_id
                            WHEN 'tax_code' THEN NEW.tax_code_id
                            WHEN 'dimension' THEN NEW.dimension_id
                            WHEN 'financial_account' THEN NEW.financial_account_id
                            ELSE NULL
                        END) THEN
                         RAISE EXCEPTION 'existing-target ownership links require exact reuse mapping evidence for the same target';
                     END IF;
                 END IF;
             END IF;

             IF NEW.link_kind = 'ownership'
                AND NEW.assertion_state = 'linked'
                AND NEW.action IN ('created', 'reused_existing', 'linked_existing') THEN
                 WITH latest AS (
                     SELECT DISTINCT ON (tl.object_identity_id, tl.link_kind, tl.target_type, tl.link_role)
                            tl.object_identity_id, tl.link_kind, tl.target_type, tl.link_role,
                            tl.action, tl.assertion_state, tl.account_id, tl.party_id, tl.tax_code_id,
                            tl.dimension_id, tl.financial_account_id, tl.journal_header_id, tl.journal_line_id,
                            tl.ingestion_envelope_id, tl.ingestion_item_id, tl.reconciliation_id,
                            tl.statement_line_id, tl.migration_exception_id
                       FROM migration_target_links tl
                       JOIN migration_object_identities moi
                         ON moi.workspace_id = tl.workspace_id
                        AND moi.id = tl.object_identity_id
                      WHERE tl.workspace_id = NEW.workspace_id
                        AND moi.root_batch_id = identity_root
                        AND tl.link_kind = 'ownership'
                        AND tl.target_type = NEW.target_type
                      ORDER BY tl.object_identity_id, tl.link_kind, tl.target_type, tl.link_role, tl.link_version DESC
                 )
                 SELECT COUNT(*) INTO conflict_count
                 FROM latest
                 WHERE object_identity_id <> NEW.object_identity_id
                   AND assertion_state = 'linked'
                   AND (
                       NEW.action IN ('created', 'linked_existing')
                       AND action IN ('created', 'reused_existing', 'linked_existing')
                   )
                   AND CASE NEW.target_type
                       WHEN 'account' THEN latest.account_id = NEW.account_id
                       WHEN 'party' THEN latest.party_id = NEW.party_id
                       WHEN 'tax_code' THEN latest.tax_code_id = NEW.tax_code_id
                       WHEN 'dimension' THEN latest.dimension_id = NEW.dimension_id
                       WHEN 'financial_account' THEN latest.financial_account_id = NEW.financial_account_id
                       WHEN 'journal_header' THEN latest.journal_header_id = NEW.journal_header_id
                       WHEN 'journal_line' THEN latest.journal_line_id = NEW.journal_line_id
                       WHEN 'ingestion_envelope' THEN latest.ingestion_envelope_id = NEW.ingestion_envelope_id
                       WHEN 'ingestion_item' THEN latest.ingestion_item_id = NEW.ingestion_item_id
                       WHEN 'reconciliation' THEN latest.reconciliation_id = NEW.reconciliation_id
                       WHEN 'statement_line' THEN latest.statement_line_id = NEW.statement_line_id
                       WHEN 'migration_exception' THEN latest.migration_exception_id = NEW.migration_exception_id
                       ELSE FALSE
                   END;
                 IF conflict_count > 0 THEN
                     RAISE EXCEPTION 'ownership target links are exclusive within a migration root chain';
                 END IF;
             END IF;

             IF NEW.link_kind = 'ownership'
                AND NEW.action IN ('created', 'reused_existing', 'linked_existing')
                AND NEW.assertion_state = 'linked'
                AND NEW.approved_mapping_decision_id IS NULL THEN
                 RAISE EXCEPTION 'ownership links require exact approved mapping evidence';
             END IF;

             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_target_links_enforce_lineage
         BEFORE INSERT ON migration_target_links
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_target_link_lineage()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_target_links_append_only
         BEFORE UPDATE OR DELETE ON migration_target_links
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE ON migration_mapping_states, migration_exceptions TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE DELETE ON migration_mapping_states, migration_exceptions FROM app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT ON migration_mappings, migration_mapping_decisions,
         migration_verification_input_snapshots, migration_verification_reports,
         migration_verification_report_inputs, migration_control_totals,
         migration_verification_acceptances, migration_target_links TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON migration_mappings, migration_mapping_decisions,
         migration_verification_input_snapshots, migration_verification_reports,
         migration_verification_report_inputs, migration_control_totals,
         migration_verification_acceptances, migration_target_links FROM app_runtime"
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
                 'migration_mappings', 'migration_mapping_states', 'migration_mapping_decisions',
                 'migration_verification_input_snapshots', 'migration_verification_reports',
                 'migration_verification_report_inputs', 'migration_control_totals', 'migration_exceptions',
                 'migration_verification_acceptances', 'migration_target_links'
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
