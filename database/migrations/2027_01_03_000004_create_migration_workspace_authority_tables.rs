use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE workspace_migration_states (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL UNIQUE REFERENCES workspaces(id) ON DELETE CASCADE,
            current_authoritative_system TEXT NOT NULL CHECK (current_authoritative_system IN ('books', 'quickbooks_online')),
            migration_interaction_mode TEXT NOT NULL CHECK (migration_interaction_mode IN (
                'normal', 'migration_trial', 'quickbooks_authoritative_shadow', 'cutover_frozen', 'books_authoritative'
            )),
            parallel_run_write_policy TEXT CHECK (
                parallel_run_write_policy IS NULL OR parallel_run_write_policy IN ('hard_read_only', 'drift_allowed')
            ),
            active_cutover_candidate_batch_id UUID,
            final_archive_batch_id UUID,
            cutover_batch_id UUID,
            last_verification_report_id UUID,
            last_parallel_comparison_id UUID,
            comparison_epoch BIGINT NOT NULL DEFAULT 0 CHECK (comparison_epoch >= 0),
            version BIGINT NOT NULL DEFAULT 1 CHECK (version >= 1),
            actor_type TEXT NOT NULL DEFAULT 'system' CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, active_cutover_candidate_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, final_archive_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, cutover_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, last_verification_report_id)
                REFERENCES migration_verification_reports (workspace_id, id) ON DELETE RESTRICT,
            CHECK (
                (current_authoritative_system = 'books' AND migration_interaction_mode IN ('normal', 'books_authoritative'))
                OR (current_authoritative_system = 'quickbooks_online' AND migration_interaction_mode IN (
                    'migration_trial', 'quickbooks_authoritative_shadow', 'cutover_frozen'
                ))
            ),
            CHECK (
                (migration_interaction_mode = 'quickbooks_authoritative_shadow' AND parallel_run_write_policy IS NOT NULL)
                OR (migration_interaction_mode = 'cutover_frozen' AND parallel_run_write_policy = 'hard_read_only')
                OR (migration_interaction_mode NOT IN ('quickbooks_authoritative_shadow', 'cutover_frozen') AND parallel_run_write_policy IS NULL)
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_workspace_migration_candidate()
         RETURNS trigger AS $$
         DECLARE
             candidate_kind TEXT;
             candidate_root UUID;
             candidate_status TEXT;
             chain_blockers INTEGER;
             referenced_kind TEXT;
             referenced_root UUID;
         BEGIN
             IF TG_OP = 'UPDATE' AND NEW.version < OLD.version THEN
                 RAISE EXCEPTION 'workspace migration state version cannot regress';
             END IF;
             IF TG_OP = 'UPDATE' AND NEW.comparison_epoch < OLD.comparison_epoch THEN
                 RAISE EXCEPTION 'workspace migration comparison epoch cannot regress';
             END IF;
             IF TG_OP = 'UPDATE'
                AND NEW.migration_interaction_mode = 'migration_trial'
                AND OLD.migration_interaction_mode IS DISTINCT FROM NEW.migration_interaction_mode
                AND (
                    EXISTS (SELECT 1 FROM journal_headers WHERE workspace_id = NEW.workspace_id)
                    OR EXISTS (SELECT 1 FROM reconciliations WHERE workspace_id = NEW.workspace_id)
                    OR EXISTS (SELECT 1 FROM statement_lines WHERE workspace_id = NEW.workspace_id)
                ) THEN
                 RAISE EXCEPTION 'migration onboarding requires an empty production ledger';
             END IF;
             IF TG_OP = 'UPDATE'
                AND NEW.parallel_run_write_policy IS DISTINCT FROM OLD.parallel_run_write_policy
                AND (NEW.parallel_run_write_policy IS NOT NULL OR OLD.parallel_run_write_policy IS NOT NULL)
                AND NEW.comparison_epoch <= OLD.comparison_epoch THEN
                 RAISE EXCEPTION 'parallel-run write-policy changes must increment the comparison epoch';
             END IF;
             IF NEW.final_archive_batch_id IS NOT NULL THEN
                 SELECT batch_kind, root_batch_id INTO referenced_kind, referenced_root
                 FROM migration_batches
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.final_archive_batch_id;
                 IF NOT FOUND OR referenced_kind <> 'final_archive' THEN
                     RAISE EXCEPTION 'final archive reference must name a final-archive migration batch';
                 END IF;
                 IF NEW.active_cutover_candidate_batch_id IS NULL OR referenced_root <> NEW.active_cutover_candidate_batch_id THEN
                     RAISE EXCEPTION 'final archive batch must belong to the active cutover candidate root chain';
                 END IF;
             END IF;
             IF NEW.cutover_batch_id IS NOT NULL THEN
                 SELECT batch_kind, root_batch_id INTO referenced_kind, referenced_root
                 FROM migration_batches
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.cutover_batch_id;
                 IF NOT FOUND OR referenced_kind <> 'cutover' THEN
                     RAISE EXCEPTION 'cutover reference must name a cutover migration batch';
                 END IF;
                 IF NEW.active_cutover_candidate_batch_id IS NULL OR referenced_root <> NEW.active_cutover_candidate_batch_id THEN
                     RAISE EXCEPTION 'cutover batch must belong to the active cutover candidate root chain';
                 END IF;
             END IF;

             IF NEW.active_cutover_candidate_batch_id IS NULL THEN
                 RETURN NEW;
             END IF;

             SELECT batch_kind, root_batch_id, status
               INTO candidate_kind, candidate_root, candidate_status
               FROM migration_batches
              WHERE workspace_id = NEW.workspace_id AND id = NEW.active_cutover_candidate_batch_id;
             IF NOT FOUND
                OR candidate_kind <> 'initial_migration'
                OR candidate_root <> NEW.active_cutover_candidate_batch_id
                OR candidate_status NOT IN ('verified', 'parallel_running') THEN
                 RAISE EXCEPTION 'active cutover candidate must be a verified or parallel-running root migration batch';
             END IF;

             SELECT COUNT(*) INTO chain_blockers
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id
               AND root_batch_id = NEW.active_cutover_candidate_batch_id
               AND (
                   status IN ('remediation_required', 'remediating')
                   OR (
                       status IN ('failed', 'quarantined', 'cancelled')
                       AND COALESCE(terminal_chain_effect, 'blocking_unresolved') = 'blocking_unresolved'
                   )
               );
             IF chain_blockers > 0 THEN
                 RAISE EXCEPTION 'active cutover candidate chain has unresolved blocking failures or remediation';
             END IF;

             IF NOT migration_verification_report_is_acceptable(
                 NEW.workspace_id,
                 NEW.active_cutover_candidate_batch_id,
                 'post_commit_verification'
             ) THEN
                 RAISE EXCEPTION 'active cutover candidate requires acceptable post-commit verification evidence';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_workspace_candidate_chain_integrity_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF EXISTS (
                 SELECT 1
                 FROM workspace_migration_states state
                 JOIN migration_batches candidate
                   ON candidate.workspace_id = state.workspace_id
                  AND candidate.id = state.active_cutover_candidate_batch_id
                 WHERE state.workspace_id = NEW.workspace_id
                   AND state.active_cutover_candidate_batch_id IS NOT NULL
                   AND (
                       candidate.batch_kind <> 'initial_migration'
                       OR candidate.root_batch_id <> candidate.id
                       OR candidate.status NOT IN ('verified', 'parallel_running')
                       OR EXISTS (
                           SELECT 1
                           FROM migration_batches chain
                           WHERE chain.workspace_id = state.workspace_id
                             AND chain.root_batch_id = candidate.id
                             AND (
                                 chain.status IN ('remediation_required', 'remediating')
                                 OR (
                                     chain.status IN ('failed', 'quarantined', 'cancelled')
                                     AND COALESCE(chain.terminal_chain_effect, 'blocking_unresolved') = 'blocking_unresolved'
                                 )
                             )
                       )
                       OR NOT migration_verification_report_is_acceptable(
                           state.workspace_id,
                           candidate.id,
                           'post_commit_verification'
                       )
                   )
             ) THEN
                 RAISE EXCEPTION 'migration batch chain update would invalidate an active cutover candidate';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_batches_preserve_candidate_chain_validity
         AFTER INSERT OR UPDATE OF status, terminal_chain_effect, superseded_by_batch_id ON migration_batches
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_workspace_candidate_chain_integrity_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER workspace_migration_states_validate
         BEFORE INSERT OR UPDATE ON workspace_migration_states
         FOR EACH ROW EXECUTE FUNCTION validate_workspace_migration_candidate()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "INSERT INTO workspace_migration_states (
             id, workspace_id, current_authoritative_system, migration_interaction_mode,
             parallel_run_write_policy, comparison_epoch, actor_type, correlation_id
         )
         SELECT gen_random_uuid(), id, 'books', 'normal', NULL, 0, 'system', gen_random_uuid()
         FROM workspaces"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION initialize_workspace_migration_state()
         RETURNS trigger AS $$
         BEGIN
             INSERT INTO workspace_migration_states (
                 id, workspace_id, current_authoritative_system, migration_interaction_mode,
                 parallel_run_write_policy, comparison_epoch, actor_type, correlation_id
             ) VALUES (
                 gen_random_uuid(), NEW.id, 'books', 'normal', NULL, 0, 'system', gen_random_uuid()
             )
             ON CONFLICT (workspace_id) DO NOTHING;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql
         SECURITY DEFINER
         SET search_path = pg_catalog, public"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER workspaces_initialize_migration_state
         AFTER INSERT ON workspaces
         FOR EACH ROW EXECUTE FUNCTION initialize_workspace_migration_state()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE workspace_migration_state_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            workspace_migration_state_id UUID NOT NULL,
            event_type TEXT NOT NULL CHECK (event_type IN (
                'authority_transition', 'write_policy_change', 'candidate_selected', 'candidate_cancelled',
                'read_only_enforcement_changed', 'incident_exception', 'cutover_acknowledgment', 'archive_completed'
            )),
            previous_authoritative_system TEXT CHECK (
                previous_authoritative_system IS NULL OR previous_authoritative_system IN ('books', 'quickbooks_online')
            ),
            next_authoritative_system TEXT CHECK (
                next_authoritative_system IS NULL OR next_authoritative_system IN ('books', 'quickbooks_online')
            ),
            previous_interaction_mode TEXT CHECK (
                previous_interaction_mode IS NULL OR previous_interaction_mode IN (
                    'normal', 'migration_trial', 'quickbooks_authoritative_shadow', 'cutover_frozen', 'books_authoritative'
                )
            ),
            next_interaction_mode TEXT CHECK (
                next_interaction_mode IS NULL OR next_interaction_mode IN (
                    'normal', 'migration_trial', 'quickbooks_authoritative_shadow', 'cutover_frozen', 'books_authoritative'
                )
            ),
            previous_write_policy TEXT CHECK (
                previous_write_policy IS NULL OR previous_write_policy IN ('hard_read_only', 'drift_allowed')
            ),
            next_write_policy TEXT CHECK (
                next_write_policy IS NULL OR next_write_policy IN ('hard_read_only', 'drift_allowed')
            ),
            comparison_epoch BIGINT NOT NULL CHECK (comparison_epoch >= 0),
            previous_cutover_candidate_batch_id UUID,
            next_cutover_candidate_batch_id UUID,
            reason TEXT CHECK (reason IS NULL OR octet_length(reason) <= 2048),
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(metadata) = 'object' AND octet_length(metadata::text) <= 65536
            ),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, workspace_migration_state_id)
                REFERENCES workspace_migration_states (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, previous_cutover_candidate_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, next_cutover_candidate_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE RESTRICT
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_workspace_migration_state_events_state
         ON workspace_migration_state_events (workspace_id, workspace_migration_state_id, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_workspace_migration_transition_events_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF (
                 NEW.current_authoritative_system IS DISTINCT FROM OLD.current_authoritative_system
                 OR NEW.migration_interaction_mode IS DISTINCT FROM OLD.migration_interaction_mode
                 OR NEW.parallel_run_write_policy IS DISTINCT FROM OLD.parallel_run_write_policy
                 OR NEW.comparison_epoch IS DISTINCT FROM OLD.comparison_epoch
                 OR NEW.active_cutover_candidate_batch_id IS DISTINCT FROM OLD.active_cutover_candidate_batch_id
             ) AND NOT EXISTS (
                 SELECT 1
                 FROM workspace_migration_state_events events
                 WHERE events.workspace_id = NEW.workspace_id
                   AND events.workspace_migration_state_id = NEW.id
                   AND events.event_type IN (
                       'authority_transition', 'write_policy_change', 'candidate_selected',
                       'candidate_cancelled', 'read_only_enforcement_changed'
                   )
                   AND events.previous_authoritative_system IS NOT DISTINCT FROM OLD.current_authoritative_system
                   AND events.next_authoritative_system IS NOT DISTINCT FROM NEW.current_authoritative_system
                   AND events.previous_interaction_mode IS NOT DISTINCT FROM OLD.migration_interaction_mode
                   AND events.next_interaction_mode IS NOT DISTINCT FROM NEW.migration_interaction_mode
                   AND events.previous_write_policy IS NOT DISTINCT FROM OLD.parallel_run_write_policy
                   AND events.next_write_policy IS NOT DISTINCT FROM NEW.parallel_run_write_policy
                   AND events.comparison_epoch = NEW.comparison_epoch
                   AND events.previous_cutover_candidate_batch_id IS NOT DISTINCT FROM OLD.active_cutover_candidate_batch_id
                   AND events.next_cutover_candidate_batch_id IS NOT DISTINCT FROM NEW.active_cutover_candidate_batch_id
             ) THEN
                 RAISE EXCEPTION 'workspace authority transitions require exact append-only event evidence by commit';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER workspace_migration_states_require_transition_events
         AFTER UPDATE ON workspace_migration_states
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_workspace_migration_transition_events_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER workspace_migration_state_events_append_only
         BEFORE UPDATE OR DELETE ON workspace_migration_state_events
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_parallel_run_comparisons (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            root_batch_id UUID NOT NULL,
            comparison_period_start DATE NOT NULL,
            comparison_period_end DATE NOT NULL,
            currency_code CHAR(3) NOT NULL,
            financial_account_id UUID,
            comparison_epoch BIGINT NOT NULL CHECK (comparison_epoch >= 0),
            parallel_run_write_policy TEXT NOT NULL CHECK (parallel_run_write_policy IN ('hard_read_only', 'drift_allowed')),
            authority_transition_event_id UUID NOT NULL,
            quickbooks_snapshot_artifact_id UUID NOT NULL,
            books_snapshot_artifact_id UUID NOT NULL,
            quickbooks_snapshot_sha256 TEXT NOT NULL CHECK (quickbooks_snapshot_sha256 ~ '^[0-9a-f]{{64}}$'),
            books_snapshot_sha256 TEXT NOT NULL CHECK (books_snapshot_sha256 ~ '^[0-9a-f]{{64}}$'),
            quickbooks_compared_at TIMESTAMPTZ NOT NULL,
            books_compared_at TIMESTAMPTZ NOT NULL,
            compared_at TIMESTAMPTZ NOT NULL,
            balance_delta NUMERIC(20, 8),
            journal_count_delta BIGINT,
            bank_transaction_count_delta BIGINT,
            tax_amount_delta NUMERIC(20, 8),
            reconciliation_match_count_delta BIGINT,
            canonical_deltas_json JSONB NOT NULL CHECK (
                jsonb_typeof(canonical_deltas_json) = 'object' AND octet_length(canonical_deltas_json::text) <= 1048576
            ),
            canonical_comparison_sha256 TEXT NOT NULL CHECK (canonical_comparison_sha256 ~ '^[0-9a-f]{{64}}$'),
            drift_classification TEXT NOT NULL CHECK (drift_classification IN (
                'none', 'operational_write_drift', 'source_change', 'target_correction', 'unresolved'
            )),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, root_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, financial_account_id)
                REFERENCES financial_accounts (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, authority_transition_event_id)
                REFERENCES workspace_migration_state_events (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, quickbooks_snapshot_artifact_id)
                REFERENCES migration_source_artifacts (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, books_snapshot_artifact_id)
                REFERENCES migration_source_artifacts (workspace_id, id) ON DELETE RESTRICT,
            CHECK (comparison_period_end >= comparison_period_start)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_parallel_comparison_exceptions (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            comparison_id UUID NOT NULL,
            migration_exception_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, comparison_id, migration_exception_id),
            FOREIGN KEY (workspace_id, comparison_id)
                REFERENCES migration_parallel_run_comparisons (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, migration_exception_id)
                REFERENCES migration_exceptions (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_parallel_comparison_exception_scope()
         RETURNS trigger AS $$
         DECLARE
             comparison_root UUID;
             exception_batch UUID;
             exception_root UUID;
         BEGIN
             SELECT root_batch_id INTO comparison_root
             FROM migration_parallel_run_comparisons
             WHERE workspace_id = NEW.workspace_id AND id = NEW.comparison_id;
             SELECT batch_id INTO exception_batch
             FROM migration_exceptions
             WHERE workspace_id = NEW.workspace_id AND id = NEW.migration_exception_id;
             SELECT root_batch_id INTO exception_root
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = exception_batch;
             IF comparison_root IS NULL OR exception_root IS NULL OR comparison_root <> exception_root THEN
                 RAISE EXCEPTION 'parallel comparison exceptions must belong to the comparison root chain';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_parallel_comparison_exceptions_validate_scope
         BEFORE INSERT ON migration_parallel_comparison_exceptions
         FOR EACH ROW EXECUTE FUNCTION validate_migration_parallel_comparison_exception_scope()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE workspace_migration_states
         ADD CONSTRAINT workspace_migration_states_last_comparison_fk
         FOREIGN KEY (workspace_id, last_parallel_comparison_id)
         REFERENCES migration_parallel_run_comparisons (workspace_id, id) ON DELETE RESTRICT"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_parallel_comparison_epoch()
         RETURNS trigger AS $$
         DECLARE
             event_epoch BIGINT;
             event_policy TEXT;
             opening_event_type TEXT;
             root_kind TEXT;
             artifact_batch UUID;
             artifact_root UUID;
             artifact_payload_hash TEXT;
         BEGIN
             SELECT comparison_epoch, next_write_policy, event_type
               INTO event_epoch, event_policy, opening_event_type
               FROM workspace_migration_state_events
              WHERE workspace_id = NEW.workspace_id AND id = NEW.authority_transition_event_id;
             IF NOT FOUND
                OR event_epoch <> NEW.comparison_epoch
                OR event_policy IS DISTINCT FROM NEW.parallel_run_write_policy
                OR opening_event_type NOT IN ('authority_transition', 'write_policy_change', 'read_only_enforcement_changed') THEN
                 RAISE EXCEPTION 'parallel comparison must reference the authority transition event that opened its exact write-policy epoch';
             END IF;

             SELECT batch_kind INTO root_kind
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.root_batch_id;
             IF NOT FOUND OR root_kind <> 'initial_migration' THEN
                 RAISE EXCEPTION 'parallel comparison root must be an initial migration batch';
             END IF;

             IF NEW.quickbooks_snapshot_artifact_id IS NOT NULL THEN
                 SELECT batch_id, payload_sha256 INTO artifact_batch, artifact_payload_hash
                 FROM migration_source_artifacts
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.quickbooks_snapshot_artifact_id;
                 SELECT root_batch_id INTO artifact_root
                 FROM migration_batches
                 WHERE workspace_id = NEW.workspace_id AND id = artifact_batch;
                 IF artifact_root IS DISTINCT FROM NEW.root_batch_id THEN
                     RAISE EXCEPTION 'QuickBooks comparison snapshot artifact does not belong to the root chain';
                 END IF;
                 IF artifact_payload_hash IS DISTINCT FROM NEW.quickbooks_snapshot_sha256 THEN
                     RAISE EXCEPTION 'QuickBooks comparison snapshot hash must match its immutable artifact payload hash';
                 END IF;
             END IF;
             IF NEW.books_snapshot_artifact_id IS NOT NULL THEN
                 SELECT batch_id, payload_sha256 INTO artifact_batch, artifact_payload_hash
                 FROM migration_source_artifacts
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.books_snapshot_artifact_id;
                 SELECT root_batch_id INTO artifact_root
                 FROM migration_batches
                 WHERE workspace_id = NEW.workspace_id AND id = artifact_batch;
                 IF artifact_root IS DISTINCT FROM NEW.root_batch_id THEN
                     RAISE EXCEPTION 'Books comparison snapshot artifact does not belong to the root chain';
                 END IF;
                 IF artifact_payload_hash IS DISTINCT FROM NEW.books_snapshot_sha256 THEN
                     RAISE EXCEPTION 'Books comparison snapshot hash must match its immutable artifact payload hash';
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
        "CREATE TRIGGER migration_parallel_run_comparisons_validate_epoch
         BEFORE INSERT ON migration_parallel_run_comparisons
         FOR EACH ROW EXECUTE FUNCTION validate_migration_parallel_comparison_epoch()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_parallel_run_comparisons_append_only
         BEFORE UPDATE OR DELETE ON migration_parallel_run_comparisons
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_parallel_comparison_exceptions_append_only
         BEFORE UPDATE OR DELETE ON migration_parallel_comparison_exceptions
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE ON workspace_migration_states TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE DELETE ON workspace_migration_states FROM app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT ON workspace_migration_state_events,
         migration_parallel_run_comparisons, migration_parallel_comparison_exceptions TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON workspace_migration_state_events,
         migration_parallel_run_comparisons, migration_parallel_comparison_exceptions FROM app_runtime"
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
                 'workspace_migration_states', 'workspace_migration_state_events',
                 'migration_parallel_run_comparisons', 'migration_parallel_comparison_exceptions'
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
