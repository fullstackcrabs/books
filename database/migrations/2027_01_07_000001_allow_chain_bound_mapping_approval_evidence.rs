use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        r"CREATE OR REPLACE FUNCTION enforce_migration_target_link_lineage()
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
             mapping_status TEXT;
             identity_lock_key TEXT;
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

             identity_lock_key := NEW.workspace_id::text || ':' || NEW.object_identity_id::text;
             PERFORM pg_advisory_xact_lock(hashtextextended(identity_lock_key, 0));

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
                        mm.id, mm.subject_type, mm.subject_key, mm.subject_object_identity_id, mm.status
                   INTO decision_hash, decision_dependency_hash, decision_version,
                        decision_type, decision_actor_capability, decision_target_type, decision_target_id,
                        mapping_id, mapping_subject_type, mapping_subject_key, mapping_subject_identity, mapping_status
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
                 IF mapping_status <> 'approved' THEN
                     RAISE EXCEPTION 'migration target link mapping evidence must come from an approved immutable mapping version';
                 END IF;
                 IF mapping_subject_identity IS DISTINCT FROM NEW.object_identity_id THEN
                     RAISE EXCEPTION 'migration target link mapping evidence belongs to a different source object';
                 END IF;
                 SELECT state.id INTO mapping_state_id
                   FROM migration_mapping_states state
                  WHERE state.workspace_id = NEW.workspace_id
                    AND state.root_batch_id = identity_root
                    AND state.subject_type = mapping_subject_type
                    AND state.subject_key = mapping_subject_key
                    AND state.status = 'approved'
                    AND state.current_dependency_input_sha256 = decision_dependency_hash
                    AND decision_version = (
                        SELECT max(head.mapping_version)
                        FROM migration_mappings head
                        WHERE head.workspace_id = NEW.workspace_id
                          AND head.root_batch_id = identity_root
                          AND head.subject_type = mapping_subject_type
                          AND head.subject_key = mapping_subject_key
                          AND head.status = 'approved'
                          AND head.dependency_input_sha256 = decision_dependency_hash
                    )
                  FOR UPDATE OF state;
                 IF mapping_state_id IS NULL THEN
                     RAISE EXCEPTION 'migration target link mapping evidence must be the latest approved evidence for its unchanged dependency input';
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
        "CREATE OR REPLACE FUNCTION enforce_migration_mapping_state_decision_evidence_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.status = 'approved'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_mapping_decisions decisions
                    JOIN migration_mappings decision_mapping
                      ON decision_mapping.workspace_id = decisions.workspace_id
                     AND decision_mapping.id = decisions.mapping_id
                    WHERE decisions.workspace_id = NEW.workspace_id
                      AND decision_mapping.root_batch_id = NEW.root_batch_id
                      AND decision_mapping.subject_type = NEW.subject_type
                      AND decision_mapping.subject_key = NEW.subject_key
                      AND decisions.dependency_input_sha256 = NEW.current_dependency_input_sha256
                      AND decisions.decision_type IN ('create_new', 'reuse_existing')
                ) THEN
                 RAISE EXCEPTION 'approved migration mapping states require exact immutable approval decision evidence';
             END IF;
             IF NEW.status = 'rejected'
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_mapping_decisions decisions
                    JOIN migration_mappings decision_mapping
                      ON decision_mapping.workspace_id = decisions.workspace_id
                     AND decision_mapping.id = decisions.mapping_id
                    WHERE decisions.workspace_id = NEW.workspace_id
                      AND decision_mapping.root_batch_id = NEW.root_batch_id
                      AND decision_mapping.subject_type = NEW.subject_type
                      AND decision_mapping.subject_key = NEW.subject_key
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

    Ok(())
}
