use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE migration_object_identities (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            root_batch_id UUID NOT NULL,
            introduced_batch_id UUID NOT NULL,
            source_object_type TEXT NOT NULL CHECK (source_object_type IN (
                'account', 'tax_code', 'class', 'location', 'customer', 'vendor', 'employee',
                'journal_entry', 'bank_transaction', 'invoice', 'bill', 'payment', 'item',
                'attachment', 'currency', 'exchange_rate', 'opening_balance', 'unsupported'
            )),
            source_object_identity_key TEXT NOT NULL CHECK (octet_length(source_object_identity_key) BETWEEN 1 AND 512),
            identity_basis TEXT NOT NULL CHECK (identity_basis IN (
                'stable_source_id', 'heuristic_file_key', 'provider_identity'
            )),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, root_batch_id, source_object_type, source_object_identity_key),
            FOREIGN KEY (workspace_id, root_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, introduced_batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_object_identity_batch_chain()
         RETURNS trigger AS $$
         DECLARE
             introduced_root UUID;
             root_kind TEXT;
         BEGIN
             SELECT root_batch_id INTO introduced_root
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.introduced_batch_id;
             IF NOT FOUND OR introduced_root <> NEW.root_batch_id THEN
                 RAISE EXCEPTION 'migration object identity batch does not belong to its root chain';
             END IF;
             SELECT batch_kind INTO root_kind
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.root_batch_id;
             IF NOT FOUND OR root_kind <> 'initial_migration' THEN
                 RAISE EXCEPTION 'migration object identity root must be an initial migration batch';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_object_identities_validate_chain
         BEFORE INSERT ON migration_object_identities
         FOR EACH ROW EXECUTE FUNCTION validate_migration_object_identity_batch_chain()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_object_identities_append_only
         BEFORE UPDATE OR DELETE ON migration_object_identities
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_objects (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            batch_id UUID NOT NULL,
            object_identity_id UUID NOT NULL,
            object_version_number INTEGER NOT NULL CHECK (object_version_number >= 1),
            supersedes_migration_object_id UUID,
            presence_state TEXT NOT NULL CHECK (presence_state IN (
                'present', 'removed_or_deleted', 'absent_from_source_extract', 'unknown_absent_identity'
            )),
            source_object_type TEXT NOT NULL CHECK (source_object_type IN (
                'account', 'tax_code', 'class', 'location', 'customer', 'vendor', 'employee',
                'journal_entry', 'bank_transaction', 'invoice', 'bill', 'payment', 'item',
                'attachment', 'currency', 'exchange_rate', 'opening_balance', 'unsupported'
            )),
            source_object_id TEXT CHECK (source_object_id IS NULL OR octet_length(source_object_id) <= 512),
            source_object_version TEXT CHECK (source_object_version IS NULL OR octet_length(source_object_version) <= 256),
            source_updated_at TIMESTAMPTZ,
            source_deleted_state TEXT NOT NULL DEFAULT 'unknown' CHECK (source_deleted_state IN (
                'unknown', 'not_deleted', 'deleted', 'tombstoned'
            )),
            canonical_payload_json JSONB NOT NULL CHECK (
                jsonb_typeof(canonical_payload_json) = 'object' AND octet_length(canonical_payload_json::text) <= 1048576
            ),
            payload_sha256 TEXT NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{{64}}$'),
            raw_artifact_id UUID,
            parse_status TEXT NOT NULL CHECK (parse_status IN ('pending', 'parsed', 'failed', 'quarantined')),
            normalization_status TEXT NOT NULL CHECK (normalization_status IN ('pending', 'normalized', 'failed', 'skipped')),
            object_dedupe_sha256 TEXT NOT NULL CHECK (object_dedupe_sha256 ~ '^[0-9a-f]{{64}}$'),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, object_identity_id, object_version_number),
            UNIQUE (workspace_id, supersedes_migration_object_id),
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, object_identity_id)
                REFERENCES migration_object_identities (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, supersedes_migration_object_id)
                REFERENCES migration_objects (workspace_id, id) DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, batch_id, raw_artifact_id)
                REFERENCES migration_source_artifacts (workspace_id, batch_id, id) ON DELETE RESTRICT,
            CHECK (
                (object_version_number = 1 AND supersedes_migration_object_id IS NULL)
                OR (object_version_number > 1 AND supersedes_migration_object_id IS NOT NULL)
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_migration_objects_identity_head
         ON migration_objects (workspace_id, object_identity_id, object_version_number DESC)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_object_lineage()
         RETURNS trigger AS $$
         DECLARE
             identity_root UUID;
             identity_type TEXT;
             batch_root UUID;
             max_version INTEGER;
             head_id UUID;
         BEGIN
             SELECT root_batch_id, source_object_type
               INTO identity_root, identity_type
               FROM migration_object_identities
              WHERE workspace_id = NEW.workspace_id AND id = NEW.object_identity_id;
             IF NOT FOUND THEN
                 RAISE EXCEPTION 'migration object identity missing';
             END IF;
             IF identity_type <> NEW.source_object_type THEN
                 RAISE EXCEPTION 'migration object type does not match its identity';
             END IF;

             SELECT root_batch_id INTO batch_root
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.batch_id;
             IF NOT FOUND OR batch_root <> identity_root THEN
                 RAISE EXCEPTION 'migration object batch does not belong to the identity root chain';
             END IF;

             PERFORM id
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = identity_root
             FOR NO KEY UPDATE;

             PERFORM id
             FROM migration_object_identities
             WHERE workspace_id = NEW.workspace_id AND id = NEW.object_identity_id
             FOR UPDATE;

             SELECT max(object_version_number) INTO max_version
             FROM migration_objects
             WHERE workspace_id = NEW.workspace_id AND object_identity_id = NEW.object_identity_id;

             IF NEW.object_version_number = 1 THEN
                 IF max_version IS NOT NULL THEN
                     RAISE EXCEPTION 'migration object first version must be unique';
                 END IF;
                 RETURN NEW;
             END IF;

             IF max_version IS DISTINCT FROM NEW.object_version_number - 1 THEN
                 RAISE EXCEPTION 'migration object versions must extend the immediate chain head';
             END IF;

             SELECT id INTO head_id
             FROM migration_objects
             WHERE workspace_id = NEW.workspace_id
               AND object_identity_id = NEW.object_identity_id
               AND object_version_number = max_version;
             IF head_id IS DISTINCT FROM NEW.supersedes_migration_object_id THEN
                 RAISE EXCEPTION 'migration object successor must supersede the current chain head';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_objects_enforce_lineage
         BEFORE INSERT ON migration_objects
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_object_lineage()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_objects_append_only
         BEFORE UPDATE OR DELETE ON migration_objects
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_object_states (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            object_identity_id UUID NOT NULL,
            current_migration_object_id UUID NOT NULL,
            disposition TEXT NOT NULL DEFAULT 'pending' CHECK (disposition IN (
                'pending', 'mapped', 'approved', 'committed', 'reused_existing', 'quarantined',
                'skipped_non_goal', 'lossy_journal_only', 'unresolved'
            )),
            exception_reason_code TEXT CHECK (exception_reason_code IS NULL OR octet_length(exception_reason_code) <= 128),
            version BIGINT NOT NULL DEFAULT 1 CHECK (version >= 1),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, object_identity_id),
            FOREIGN KEY (workspace_id, object_identity_id)
                REFERENCES migration_object_identities (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, current_migration_object_id)
                REFERENCES migration_objects (workspace_id, id) ON DELETE RESTRICT
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_object_state_current()
         RETURNS trigger AS $$
         DECLARE
             object_identity UUID;
         BEGIN
             SELECT object_identity_id INTO object_identity
             FROM migration_objects
             WHERE workspace_id = NEW.workspace_id AND id = NEW.current_migration_object_id;
             IF NOT FOUND OR object_identity <> NEW.object_identity_id THEN
                 RAISE EXCEPTION 'migration object state current version does not belong to its identity';
             END IF;
             IF EXISTS (
                 SELECT 1
                 FROM migration_objects newer
                 WHERE newer.workspace_id = NEW.workspace_id
                   AND newer.object_identity_id = NEW.object_identity_id
                   AND newer.object_version_number > (
                       SELECT current.object_version_number
                       FROM migration_objects current
                       WHERE current.workspace_id = NEW.workspace_id
                         AND current.id = NEW.current_migration_object_id
                   )
             ) THEN
                 RAISE EXCEPTION 'migration object state must reference the current chain head';
             END IF;
             IF TG_OP = 'INSERT' AND NEW.disposition <> 'pending' THEN
                RAISE EXCEPTION 'migration object states must begin pending';
            END IF;
            IF TG_OP = 'UPDATE' AND NEW.version < OLD.version THEN
                 RAISE EXCEPTION 'migration object state version cannot regress';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_object_states_validate_current
         BEFORE INSERT OR UPDATE ON migration_object_states
         FOR EACH ROW EXECUTE FUNCTION validate_migration_object_state_current()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_object_state_heads_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF EXISTS (
                 SELECT 1
                 FROM migration_object_states state
                 JOIN migration_objects current
                   ON current.workspace_id = state.workspace_id
                  AND current.id = state.current_migration_object_id
                 WHERE state.workspace_id = NEW.workspace_id
                   AND state.object_identity_id = NEW.object_identity_id
                   AND current.object_version_number < (
                       SELECT max(head.object_version_number)
                       FROM migration_objects head
                       WHERE head.workspace_id = NEW.workspace_id
                         AND head.object_identity_id = NEW.object_identity_id
                   )
             ) THEN
                 RAISE EXCEPTION 'migration object state must advance to the inserted chain head by commit';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_objects_state_head_at_commit
         AFTER INSERT ON migration_objects
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_object_state_heads_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_migration_object_state_transition_events_at_commit()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.current_migration_object_id IS DISTINCT FROM OLD.current_migration_object_id
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_object_events events
                    WHERE events.workspace_id = NEW.workspace_id
                      AND events.object_identity_id = NEW.object_identity_id
                      AND events.migration_object_id = NEW.current_migration_object_id
                      AND events.event_type = 'supersession'
                      AND events.correlation_id = NEW.correlation_id
                ) THEN
                 RAISE EXCEPTION 'migration object head transitions require exact supersession event evidence by commit';
             END IF;
             IF NEW.disposition IS DISTINCT FROM OLD.disposition
                AND NOT EXISTS (
                    SELECT 1
                    FROM migration_object_events events
                    WHERE events.workspace_id = NEW.workspace_id
                      AND events.object_identity_id = NEW.object_identity_id
                      AND events.migration_object_id = NEW.current_migration_object_id
                      AND events.event_type = 'disposition_change'
                      AND events.previous_disposition IS NOT DISTINCT FROM OLD.disposition
                      AND events.next_disposition IS NOT DISTINCT FROM NEW.disposition
                      AND events.correlation_id = NEW.correlation_id
                ) THEN
                 RAISE EXCEPTION 'migration object disposition transitions require exact append-only event evidence by commit';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER migration_object_states_require_transition_events
         AFTER UPDATE OF current_migration_object_id, disposition ON migration_object_states
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_object_state_transition_events_at_commit()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE migration_object_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            object_identity_id UUID NOT NULL,
            migration_object_id UUID,
            batch_id UUID NOT NULL,
            event_type TEXT NOT NULL CHECK (event_type IN (
                'normalization', 'disposition_change', 'mapping_link', 'quarantine',
                'retry', 'supersession', 'commit_outcome'
            )),
            previous_disposition TEXT CHECK (
                previous_disposition IS NULL OR previous_disposition IN (
                    'pending', 'mapped', 'approved', 'committed', 'reused_existing', 'quarantined',
                    'skipped_non_goal', 'lossy_journal_only', 'unresolved'
                )
            ),
            next_disposition TEXT CHECK (
                next_disposition IS NULL OR next_disposition IN (
                    'pending', 'mapped', 'approved', 'committed', 'reused_existing', 'quarantined',
                    'skipped_non_goal', 'lossy_journal_only', 'unresolved'
                )
            ),
            reason TEXT CHECK (reason IS NULL OR octet_length(reason) <= 2048),
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(metadata) = 'object' AND octet_length(metadata::text) <= 65536
            ),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, object_identity_id)
                REFERENCES migration_object_identities (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, migration_object_id)
                REFERENCES migration_objects (workspace_id, id) ON DELETE SET NULL,
            FOREIGN KEY (workspace_id, batch_id)
                REFERENCES migration_batches (workspace_id, id) ON DELETE SET NULL
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION validate_migration_object_event_scope()
         RETURNS trigger AS $$
         DECLARE
             identity_root UUID;
             batch_root UUID;
             object_identity UUID;
             object_batch UUID;
         BEGIN
             SELECT root_batch_id INTO identity_root
             FROM migration_object_identities
             WHERE workspace_id = NEW.workspace_id AND id = NEW.object_identity_id;
             IF identity_root IS NULL THEN
                 RAISE EXCEPTION 'migration object event identity missing';
             END IF;
             SELECT root_batch_id INTO batch_root
             FROM migration_batches
             WHERE workspace_id = NEW.workspace_id AND id = NEW.batch_id;
             IF batch_root IS NULL OR batch_root <> identity_root THEN
                 RAISE EXCEPTION 'migration object event batch does not belong to the object identity root chain';
             END IF;
             IF NEW.migration_object_id IS NOT NULL THEN
                 SELECT object_identity_id, batch_id INTO object_identity, object_batch
                 FROM migration_objects
                 WHERE workspace_id = NEW.workspace_id AND id = NEW.migration_object_id;
                 IF object_identity IS NULL OR object_identity <> NEW.object_identity_id THEN
                     RAISE EXCEPTION 'migration object event version does not belong to the object identity';
                 END IF;
                 IF object_batch <> NEW.batch_id THEN
                     RAISE EXCEPTION 'migration object event batch must match its object version batch';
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
        "CREATE TRIGGER migration_object_events_validate_scope
         BEFORE INSERT ON migration_object_events
         FOR EACH ROW EXECUTE FUNCTION validate_migration_object_event_scope()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_migration_object_events_identity
         ON migration_object_events (workspace_id, object_identity_id, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER migration_object_events_append_only
         BEFORE UPDATE OR DELETE ON migration_object_events
         FOR EACH ROW EXECUTE FUNCTION enforce_migration_append_only()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE ON migration_object_states TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE DELETE ON migration_object_states FROM app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT ON migration_object_identities, migration_objects, migration_object_events TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON migration_object_identities, migration_objects, migration_object_events FROM app_runtime"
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
                 'migration_object_identities', 'migration_objects', 'migration_object_states', 'migration_object_events'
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
