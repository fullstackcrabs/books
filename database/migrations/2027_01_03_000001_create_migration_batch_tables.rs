use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_append_only()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'migration evidence rows are append-only';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_batches (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_kind TEXT NOT NULL CHECK (batch_kind IN (
                'initial_migration', 'delta_refresh', 'corrective_remediation', 'final_archive', 'cutover'
            )),
            parent_batch_id UUID,
            root_batch_id UUID NOT NULL,
            source_system TEXT NOT NULL DEFAULT 'quickbooks_online' CHECK (source_system = 'quickbooks_online'),
            source_product_region TEXT CHECK (source_product_region IS NULL OR octet_length(source_product_region) <= 64),
            import_lane TEXT NOT NULL CHECK (import_lane IN ('file_export', 'qbo_api')),
            migration_mode TEXT NOT NULL CHECK (migration_mode IN (
                'full_history', 'opening_balance_plus_archive', 'opening_balance_only'
            )),
            source_company_id TEXT CHECK (source_company_id IS NULL OR octet_length(source_company_id) <= 256),
            source_company_fingerprint_sha256 TEXT CHECK (
                source_company_fingerprint_sha256 IS NULL OR source_company_fingerprint_sha256 ~ '^[0-9a-f]{{64}}$'
            ),
            cutoff_date DATE NOT NULL,
            operation_scope_type TEXT NOT NULL DEFAULT 'whole_migration' CHECK (operation_scope_type IN (
                'whole_migration', 'accounting_period', 'bank_sync_window', 'parallel_comparison_period',
                'corrective_remediation', 'archive_retention', 'cutover'
            )),
            operation_scope_key TEXT NOT NULL DEFAULT 'whole-migration' CHECK (
                operation_scope_key ~ '^[a-z0-9][a-z0-9_.:-]{{0,255}}$'
            ),
            operation_window_start DATE,
            operation_window_end DATE,
            functional_currency CHAR(3) NOT NULL,
            timezone TEXT NOT NULL CHECK (octet_length(timezone) <= 128),
            status TEXT NOT NULL DEFAULT 'received' CHECK (status IN (
                'received', 'normalizing', 'mapping_review', 'validating', 'ready_for_commit',
                'committing', 'committed', 'verifying', 'verified', 'remediation_required',
                'remediating', 'parallel_running', 'cutover_ready', 'cutover_committed',
                'failed', 'quarantined', 'cancelled'
            )),
            source_snapshot_sha256 TEXT CHECK (
                source_snapshot_sha256 IS NULL OR source_snapshot_sha256 ~ '^[0-9a-f]{{64}}$'
            ),
            batch_config_json JSONB NOT NULL CHECK (
                jsonb_typeof(batch_config_json) = 'object' AND octet_length(batch_config_json::text) <= 131072
            ),
            batch_config_sha256 TEXT NOT NULL CHECK (batch_config_sha256 ~ '^[0-9a-f]{{64}}$'),
            idempotency_key TEXT NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 256),
            correlation_id UUID NOT NULL,
            terminal_chain_effect TEXT CHECK (
                terminal_chain_effect IS NULL OR terminal_chain_effect IN ('blocking_unresolved', 'non_authoritative', 'superseded')
            ),
            superseded_by_batch_id UUID,
            version BIGINT NOT NULL DEFAULT 1 CHECK (version >= 1),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, idempotency_key),
            FOREIGN KEY (workspace_id, parent_batch_id)
                REFERENCES migration_batches (workspace_id, id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, root_batch_id)
                REFERENCES migration_batches (workspace_id, id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, superseded_by_batch_id)
                REFERENCES migration_batches (workspace_id, id) DEFERRABLE INITIALLY IMMEDIATE,
            CHECK (
                (operation_window_start IS NULL) = (operation_window_end IS NULL)
                AND (operation_window_start IS NULL OR operation_window_start <= operation_window_end)
            ),
            CHECK (
                (batch_kind = 'initial_migration' AND operation_scope_type = 'whole_migration')
                OR (batch_kind = 'delta_refresh' AND operation_scope_type IN ('accounting_period', 'bank_sync_window', 'parallel_comparison_period'))
                OR (batch_kind = 'corrective_remediation' AND operation_scope_type = 'corrective_remediation')
                OR (batch_kind = 'final_archive' AND operation_scope_type = 'archive_retention')
                OR (batch_kind = 'cutover' AND operation_scope_type = 'cutover')
            ),
            CHECK (
                batch_kind <> 'delta_refresh' OR operation_window_start IS NOT NULL
            ),
            CHECK (
                batch_kind = 'initial_migration' OR operation_scope_key <> 'whole-migration'
            ),
            CHECK (
                (batch_kind = 'initial_migration' AND parent_batch_id IS NULL AND root_batch_id = id)
                OR (batch_kind <> 'initial_migration' AND parent_batch_id IS NOT NULL)
            ),
            CHECK (
                terminal_chain_effect IS NULL
                OR (parent_batch_id IS NOT NULL AND status IN ('failed', 'quarantined', 'cancelled'))
            ),
            CHECK (
                (terminal_chain_effect IS NULL AND superseded_by_batch_id IS NULL)
                OR (terminal_chain_effect = 'superseded' AND superseded_by_batch_id IS NOT NULL)
                OR (terminal_chain_effect IN ('blocking_unresolved', 'non_authoritative') AND superseded_by_batch_id IS NULL)
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_migration_batches_root
         ON migration_batches (workspace_id, root_batch_id, batch_kind, status, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_batch_chain()
         RETURNS trigger AS $$
         DECLARE
             parent_root UUID;
             root_kind TEXT;
             superseding_root UUID;
             superseding_kind TEXT;
             superseding_status TEXT;
             superseding_scope_type TEXT;
             superseding_scope_key TEXT;
             superseding_window_start DATE;
             superseding_window_end DATE;
         BEGIN
             IF NEW.batch_kind = 'initial_migration' THEN
                 IF NEW.parent_batch_id IS NOT NULL OR NEW.root_batch_id <> NEW.id THEN
                     RAISE EXCEPTION 'initial migration batches must be parentless chain roots';
                 END IF;
             ELSE
                 SELECT root_batch_id INTO parent_root
                 FROM migration_batches
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.parent_batch_id;
                 IF NOT FOUND OR parent_root <> NEW.root_batch_id THEN
                     RAISE EXCEPTION 'migration child batch parent does not belong to its root chain';
                 END IF;
                 SELECT batch_kind INTO root_kind
                 FROM migration_batches
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.root_batch_id;
                 IF NOT FOUND OR root_kind <> 'initial_migration' THEN
                     RAISE EXCEPTION 'migration batch root must be an initial migration batch';
                 END IF;
             END IF;

             IF NEW.superseded_by_batch_id IS NOT NULL THEN
                 SELECT root_batch_id, batch_kind, status, operation_scope_type, operation_scope_key,
                       operation_window_start, operation_window_end
                   INTO superseding_root, superseding_kind, superseding_status,
                        superseding_scope_type, superseding_scope_key, superseding_window_start, superseding_window_end
                   FROM migration_batches
                  WHERE workspace_id = NEW.workspace_id AND id = NEW.superseded_by_batch_id;
                 IF NOT FOUND
                    OR superseding_root <> NEW.root_batch_id
                    OR superseding_kind <> NEW.batch_kind
                    OR superseding_status NOT IN ('verified', 'parallel_running', 'cutover_ready', 'cutover_committed') THEN
                     RAISE EXCEPTION 'superseding migration batch must be a verified same-kind batch in the same root chain';
                 END IF;
                 IF superseding_scope_type IS DISTINCT FROM NEW.operation_scope_type
                    OR superseding_scope_key IS DISTINCT FROM NEW.operation_scope_key
                    OR superseding_window_start IS DISTINCT FROM NEW.operation_window_start
                    OR superseding_window_end IS DISTINCT FROM NEW.operation_window_end THEN
                     RAISE EXCEPTION 'superseding migration batch must cover the same typed operation scope and window';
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
        "CREATE TRIGGER migration_batches_validate_chain
         BEFORE INSERT OR UPDATE OF parent_batch_id, root_batch_id, batch_kind, superseded_by_batch_id, terminal_chain_effect ON migration_batches
         FOR EACH ROW EXECUTE FUNCTION validate_migration_batch_chain()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_batch_status_transition()
         RETURNS trigger AS $$
         DECLARE
             valid_transition BOOLEAN := FALSE;
         BEGIN
             IF NEW.status = OLD.status THEN
                 RETURN NEW;
             END IF;
             IF OLD.status IN ('failed', 'quarantined', 'cancelled', 'cutover_committed') THEN
                 RAISE EXCEPTION 'terminal migration batch statuses cannot transition';
             END IF;

             IF NEW.status IN ('failed', 'quarantined', 'cancelled') THEN
                 valid_transition := TRUE;
             ELSIF NEW.status = 'normalizing' THEN
                 valid_transition := OLD.status = 'received';
             ELSIF NEW.status = 'mapping_review' THEN
                 valid_transition := OLD.status = 'normalizing';
             ELSIF NEW.status = 'validating' THEN
                 valid_transition := OLD.status = 'mapping_review';
             ELSIF NEW.status = 'ready_for_commit' THEN
                 valid_transition := OLD.status = 'validating';
             ELSIF NEW.status = 'committing' THEN
                 valid_transition := OLD.status = 'ready_for_commit';
             ELSIF NEW.status = 'committed' THEN
                 valid_transition := OLD.status = 'committing';
             ELSIF NEW.status = 'verifying' THEN
                 valid_transition := OLD.status IN ('committed', 'remediating');
             ELSIF NEW.status = 'verified' THEN
                 valid_transition := OLD.status = 'verifying';
             ELSIF NEW.status = 'remediation_required' THEN
                 valid_transition := OLD.status = 'verifying';
             ELSIF NEW.status = 'remediating' THEN
                 valid_transition := OLD.status = 'remediation_required';
             ELSIF NEW.status = 'parallel_running' THEN
                 valid_transition := OLD.status = 'verified' AND NEW.batch_kind = 'initial_migration';
             ELSIF NEW.status = 'cutover_ready' THEN
                 valid_transition := OLD.status = 'verified' AND NEW.batch_kind = 'cutover';
             ELSIF NEW.status = 'cutover_committed' THEN
                 valid_transition := OLD.status = 'cutover_ready' AND NEW.batch_kind = 'cutover';
             END IF;

             IF NOT valid_transition THEN
                 RAISE EXCEPTION 'invalid migration batch status transition from % to % for %', OLD.status, NEW.status, NEW.batch_kind;
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_batches_enforce_status_transition
         BEFORE UPDATE OF status ON migration_batches
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_batch_status_transition()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION protect_migration_batch_identity()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.batch_kind IS DISTINCT FROM OLD.batch_kind
                OR NEW.parent_batch_id IS DISTINCT FROM OLD.parent_batch_id
                OR NEW.root_batch_id IS DISTINCT FROM OLD.root_batch_id
                OR NEW.source_system IS DISTINCT FROM OLD.source_system
                OR NEW.source_product_region IS DISTINCT FROM OLD.source_product_region
                OR NEW.import_lane IS DISTINCT FROM OLD.import_lane
                OR NEW.migration_mode IS DISTINCT FROM OLD.migration_mode
                OR NEW.source_company_id IS DISTINCT FROM OLD.source_company_id
                OR NEW.source_company_fingerprint_sha256 IS DISTINCT FROM OLD.source_company_fingerprint_sha256
                OR NEW.cutoff_date IS DISTINCT FROM OLD.cutoff_date
                OR NEW.operation_scope_type IS DISTINCT FROM OLD.operation_scope_type
                OR NEW.operation_scope_key IS DISTINCT FROM OLD.operation_scope_key
                OR NEW.operation_window_start IS DISTINCT FROM OLD.operation_window_start
                OR NEW.operation_window_end IS DISTINCT FROM OLD.operation_window_end
                OR NEW.functional_currency IS DISTINCT FROM OLD.functional_currency
                OR NEW.timezone IS DISTINCT FROM OLD.timezone
                OR NEW.source_snapshot_sha256 IS DISTINCT FROM OLD.source_snapshot_sha256
                OR NEW.batch_config_json IS DISTINCT FROM OLD.batch_config_json
                OR NEW.batch_config_sha256 IS DISTINCT FROM OLD.batch_config_sha256
                OR NEW.idempotency_key IS DISTINCT FROM OLD.idempotency_key
                OR NEW.correlation_id IS DISTINCT FROM OLD.correlation_id
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'migration batch identity and immutable evidence cannot change';
             END IF;
             IF NEW.version <> OLD.version + 1 THEN
                 RAISE EXCEPTION 'migration batch version must increment exactly once per update';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_batches_protect_identity
         BEFORE UPDATE ON migration_batches
         FOR EACH ROW EXECUTE FUNCTION protect_migration_batch_identity()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_operations (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            operation_key TEXT NOT NULL CHECK (operation_key ~ '^[a-z0-9][a-z0-9_.:-]{{0,127}}$'),
            operation_type TEXT NOT NULL CHECK (operation_type IN (
                'normalize', 'apply_reference_data', 'validate_pre_commit', 'commit_journal_history',
                'stage_bank_transactions', 'verify_post_commit', 'verify_final_cutover', 'refresh_delta',
                'compare_parallel_period', 'reverse_committed_journal', 'remediate_committed_staging',
                'apply_corrective_mapping', 'cutover'
            )),
            status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN (
                'pending', 'running', 'succeeded', 'failed', 'cancelled', 'skipped'
            )),
            ordering_index INTEGER NOT NULL CHECK (ordering_index >= 0),
            attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
            resume_token TEXT CHECK (resume_token IS NULL OR octet_length(resume_token) <= 1024),
            resume_cursor TEXT CHECK (resume_cursor IS NULL OR octet_length(resume_cursor) <= 4096),
            request_sha256 TEXT NOT NULL CHECK (request_sha256 ~ '^[0-9a-f]{{64}}$'),
            result_sha256 TEXT CHECK (result_sha256 IS NULL OR result_sha256 ~ '^[0-9a-f]{{64}}$'),
            failure_reason TEXT CHECK (failure_reason IS NULL OR octet_length(failure_reason) <= 2048),
            version BIGINT NOT NULL DEFAULT 1 CHECK (version >= 1),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, batch_id, id),
            UNIQUE (workspace_id, batch_id, operation_key),
            UNIQUE (workspace_id, batch_id, ordering_index),
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION protect_migration_operation_request()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.batch_id IS DISTINCT FROM OLD.batch_id
                OR NEW.operation_key IS DISTINCT FROM OLD.operation_key
                OR NEW.operation_type IS DISTINCT FROM OLD.operation_type
                OR NEW.ordering_index IS DISTINCT FROM OLD.ordering_index
                OR NEW.request_sha256 IS DISTINCT FROM OLD.request_sha256
                OR NEW.correlation_id IS DISTINCT FROM OLD.correlation_id
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'migration operation identity and request hash cannot change';
             END IF;
             IF NEW.attempt_count < OLD.attempt_count THEN
                 RAISE EXCEPTION 'migration operation attempt count cannot regress';
             END IF;
             IF NEW.version <> OLD.version + 1 THEN
                 RAISE EXCEPTION 'migration operation version must increment exactly once per update';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_operations_protect_request
         BEFORE UPDATE ON migration_operations
         FOR EACH ROW EXECUTE FUNCTION protect_migration_operation_request()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_operation_status_transition()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.status = OLD.status THEN
                 RETURN NEW;
             END IF;
             IF OLD.status IN ('succeeded', 'cancelled', 'skipped') THEN
                 RAISE EXCEPTION 'terminal migration operation statuses cannot transition';
             END IF;
             IF NEW.status = 'running' AND OLD.status IN ('pending', 'failed') THEN
                 IF NEW.attempt_count <> OLD.attempt_count + 1 THEN
                     RAISE EXCEPTION 'migration operation attempts must increment exactly once when running';
                 END IF;
                 IF EXISTS (
                     SELECT 1
                     FROM migration_operation_dependencies dependencies
                     JOIN migration_operations dependency_operations
                       ON dependency_operations.workspace_id = dependencies.workspace_id
                      AND dependency_operations.batch_id = dependencies.batch_id
                      AND dependency_operations.id = dependencies.depends_on_operation_id
                     WHERE dependencies.workspace_id = NEW.workspace_id
                       AND dependencies.batch_id = NEW.batch_id
                       AND dependencies.operation_id = NEW.id
                       AND dependency_operations.status NOT IN ('succeeded', 'skipped')
                 ) THEN
                     RAISE EXCEPTION 'migration operation dependencies must succeed or be skipped before dependent work runs';
                 END IF;
                 RETURN NEW;
             END IF;
             IF NEW.status IN ('succeeded', 'failed', 'cancelled') AND OLD.status = 'running' THEN
                 IF NEW.status = 'succeeded' AND NEW.result_sha256 IS NULL THEN
                     RAISE EXCEPTION 'succeeded migration operations require a result hash';
                 END IF;
                 IF NEW.status = 'failed' AND NEW.failure_reason IS NULL THEN
                     RAISE EXCEPTION 'failed migration operations require a failure reason';
                 END IF;
                 RETURN NEW;
             END IF;
             IF NEW.status = 'skipped' AND OLD.status = 'pending' THEN
                 RETURN NEW;
             END IF;
             RAISE EXCEPTION 'invalid migration operation status transition from % to %', OLD.status, NEW.status;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_operations_enforce_status_transition
         BEFORE UPDATE OF status ON migration_operations
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_operation_status_transition()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_operation_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            operation_id UUID NOT NULL,
            event_type TEXT NOT NULL CHECK (event_type IN ('status_transition')),
            previous_status TEXT CHECK (
                previous_status IS NULL OR previous_status IN ('pending', 'running', 'succeeded', 'failed', 'cancelled', 'skipped')
            ),
            next_status TEXT CHECK (
                next_status IS NULL OR next_status IN ('pending', 'running', 'succeeded', 'failed', 'cancelled', 'skipped')
            ),
            previous_attempt_count INTEGER CHECK (previous_attempt_count IS NULL OR previous_attempt_count >= 0),
            next_attempt_count INTEGER CHECK (next_attempt_count IS NULL OR next_attempt_count >= 0),
            result_sha256 TEXT CHECK (result_sha256 IS NULL OR result_sha256 ~ '^[0-9a-f]{{64}}$'),
            failure_reason TEXT CHECK (failure_reason IS NULL OR octet_length(failure_reason) <= 2048),
            operation_version BIGINT NOT NULL CHECK (operation_version >= 1),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, batch_id, operation_id)
                REFERENCES migration_operations (workspace_id, batch_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_operation_events_append_only
         BEFORE UPDATE OR DELETE ON migration_operation_events
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_operation_transition_events_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF (
                 NEW.status IS DISTINCT FROM OLD.status
                 OR NEW.attempt_count IS DISTINCT FROM OLD.attempt_count
                 OR NEW.result_sha256 IS DISTINCT FROM OLD.result_sha256
                 OR NEW.failure_reason IS DISTINCT FROM OLD.failure_reason
             ) AND NOT EXISTS (
                 SELECT 1
                 FROM migration_operation_events events
                 WHERE events.workspace_id = NEW.workspace_id
                   AND events.batch_id = NEW.batch_id
                   AND events.operation_id = NEW.id
                   AND events.event_type = 'status_transition'
                   AND events.previous_status IS NOT DISTINCT FROM OLD.status
                   AND events.next_status IS NOT DISTINCT FROM NEW.status
                   AND events.previous_attempt_count IS NOT DISTINCT FROM OLD.attempt_count
                   AND events.next_attempt_count IS NOT DISTINCT FROM NEW.attempt_count
                   AND events.result_sha256 IS NOT DISTINCT FROM NEW.result_sha256
                   AND events.failure_reason IS NOT DISTINCT FROM NEW.failure_reason
                   AND events.operation_version = NEW.version
             ) THEN
                 RAISE EXCEPTION 'migration operation transitions require exact append-only event evidence by commit';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_operations_require_transition_events
         AFTER UPDATE OF status, attempt_count, result_sha256, failure_reason ON migration_operations
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_operation_transition_events_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_operation_dependencies (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            operation_id UUID NOT NULL,
            depends_on_operation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, batch_id, operation_id, depends_on_operation_id),
            CHECK (operation_id <> depends_on_operation_id),
            FOREIGN KEY (workspace_id, batch_id, operation_id)
                REFERENCES migration_operations (workspace_id, batch_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, batch_id, depends_on_operation_id)
                REFERENCES migration_operations (workspace_id, batch_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_operation_dependency_order()
         RETURNS trigger AS $$
         DECLARE
             operation_order INTEGER;
             dependency_order INTEGER;
         BEGIN
             SELECT ordering_index INTO operation_order
             FROM migration_operations
             WHERE workspace_id = NEW.workspace_id AND batch_id = NEW.batch_id AND id = NEW.operation_id;
             SELECT ordering_index INTO dependency_order
             FROM migration_operations
             WHERE workspace_id = NEW.workspace_id AND batch_id = NEW.batch_id AND id = NEW.depends_on_operation_id;
             IF operation_order IS NULL OR dependency_order IS NULL OR dependency_order >= operation_order THEN
                 RAISE EXCEPTION 'migration operation dependencies must reference an earlier operation in the same batch';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_operation_dependencies_enforce_order
         BEFORE INSERT ON migration_operation_dependencies
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_operation_dependency_order()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_operation_dependencies_append_only
         BEFORE UPDATE OR DELETE ON migration_operation_dependencies
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_batch_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            event_type TEXT NOT NULL CHECK (event_type IN (
                'status_transition', 'approval', 'exception_state_change', 'verification_run',
                'retry', 'cancellation', 'cutover_acknowledgment', 'terminal_chain_effect_classified'
            )),
            previous_status TEXT CHECK (
                previous_status IS NULL OR previous_status IN (
                    'received', 'normalizing', 'mapping_review', 'validating', 'ready_for_commit',
                    'committing', 'committed', 'verifying', 'verified', 'remediation_required',
                    'remediating', 'parallel_running', 'cutover_ready', 'cutover_committed',
                    'failed', 'quarantined', 'cancelled'
                )
            ),
            next_status TEXT CHECK (
                next_status IS NULL OR next_status IN (
                    'received', 'normalizing', 'mapping_review', 'validating', 'ready_for_commit',
                    'committing', 'committed', 'verifying', 'verified', 'remediation_required',
                    'remediating', 'parallel_running', 'cutover_ready', 'cutover_committed',
                    'failed', 'quarantined', 'cancelled'
                )
            ),
            previous_terminal_chain_effect TEXT CHECK (
                previous_terminal_chain_effect IS NULL OR previous_terminal_chain_effect IN ('blocking_unresolved', 'non_authoritative', 'superseded')
            ),
            next_terminal_chain_effect TEXT CHECK (
                next_terminal_chain_effect IS NULL OR next_terminal_chain_effect IN ('blocking_unresolved', 'non_authoritative', 'superseded')
            ),
            previous_superseded_by_batch_id UUID,
            next_superseded_by_batch_id UUID,
            batch_version BIGINT CHECK (batch_version IS NULL OR batch_version >= 1),
            verification_report_id UUID,
            reason TEXT CHECK (reason IS NULL OR octet_length(reason) <= 2048),
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(metadata) = 'object' AND octet_length(metadata::text) <= 65536
            ),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, previous_superseded_by_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE RESTRICT,
            FOREIGN KEY (workspace_id, next_superseded_by_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE RESTRICT
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_batch_transition_events_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.status IS DISTINCT FROM OLD.status
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_batch_events events
                    WHERE events.workspace_id = NEW.workspace_id
                      AND events.batch_id = NEW.id
                      AND events.event_type = 'status_transition'
                      AND events.previous_status = OLD.status
                      AND events.next_status = NEW.status
                      AND events.batch_version = NEW.version
                ) THEN
                 RAISE EXCEPTION 'migration batch status transitions require exact append-only event evidence by commit';
             END IF;
             IF (
                 NEW.terminal_chain_effect IS DISTINCT FROM OLD.terminal_chain_effect
                 OR NEW.superseded_by_batch_id IS DISTINCT FROM OLD.superseded_by_batch_id
             ) AND NOT EXISTS (
                 SELECT 1
                 FROM migration_batch_events events
                 WHERE events.workspace_id = NEW.workspace_id
                   AND events.batch_id = NEW.id
                   AND events.event_type = 'terminal_chain_effect_classified'
                   AND events.previous_terminal_chain_effect IS NOT DISTINCT FROM OLD.terminal_chain_effect
                   AND events.next_terminal_chain_effect IS NOT DISTINCT FROM NEW.terminal_chain_effect
                   AND events.previous_superseded_by_batch_id IS NOT DISTINCT FROM OLD.superseded_by_batch_id
                   AND events.next_superseded_by_batch_id IS NOT DISTINCT FROM NEW.superseded_by_batch_id
                   AND events.batch_version = NEW.version
             ) THEN
                 RAISE EXCEPTION 'migration batch terminal-chain classification requires exact append-only event evidence by commit';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_batches_require_transition_events
         AFTER UPDATE OF status, terminal_chain_effect, superseded_by_batch_id ON migration_batches
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_batch_transition_events_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_migration_batch_events_batch
         ON migration_batch_events (workspace_id, batch_id, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_batch_events_append_only
         BEFORE UPDATE OR DELETE ON migration_batch_events
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_source_artifacts (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            artifact_kind TEXT NOT NULL CHECK (artifact_kind IN (
                'zip_archive', 'csv', 'xlsx', 'json', 'qbo_api_payload', 'other'
            )),
            filename TEXT CHECK (filename IS NULL OR octet_length(filename) <= 1024),
            content_type TEXT CHECK (content_type IS NULL OR octet_length(content_type) <= 256),
            byte_size BIGINT CHECK (byte_size IS NULL OR byte_size >= 0),
            storage_reference TEXT CHECK (storage_reference IS NULL OR octet_length(storage_reference) <= 2048),
            content_sha256 TEXT CHECK (content_sha256 IS NULL OR content_sha256 ~ '^[0-9a-f]{{64}}$'),
            payload_sha256 TEXT NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{{64}}$'),
            parser_version TEXT NOT NULL CHECK (octet_length(parser_version) BETWEEN 1 AND 128),
            encryption_state TEXT NOT NULL CHECK (encryption_state IN ('plaintext_bounded', 'encrypted_at_rest', 'redacted')),
            redaction_state TEXT NOT NULL CHECK (redaction_state IN ('none', 'redacted', 'unknown')),
            retention_class TEXT NOT NULL CHECK (retention_class IN ('migration_evidence', 'temporary_parse', 'restricted')),
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(metadata) = 'object' AND octet_length(metadata::text) <= 65536
            ),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, batch_id, id),
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            CHECK (storage_reference IS NOT NULL OR content_sha256 IS NOT NULL)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_migration_source_artifacts_batch
         ON migration_source_artifacts (workspace_id, batch_id, artifact_kind, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_source_artifacts_append_only
         BEFORE UPDATE OR DELETE ON migration_source_artifacts
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE ON migration_batches, migration_operations TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE DELETE ON migration_batches, migration_operations FROM app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT ON migration_operation_events, migration_operation_dependencies, migration_batch_events, migration_source_artifacts TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON migration_operation_events, migration_operation_dependencies, migration_batch_events, migration_source_artifacts FROM app_runtime"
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
                 'migration_batches', 'migration_operations', 'migration_operation_events', 'migration_operation_dependencies',
                 'migration_batch_events', 'migration_source_artifacts'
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
