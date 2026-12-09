use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_accounts_workspace_id_id
         ON accounts (workspace_id, id)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_parties_workspace_id_id
         ON parties (workspace_id, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE ingestion_item_staging_assignments (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            item_id UUID NOT NULL,
            assigned_account_id UUID,
            assigned_party_id UUID,
            tags JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (
                jsonb_typeof(tags) = 'array' AND octet_length(tags::text) <= 8192
            ),
            assignment_version INTEGER NOT NULL DEFAULT 1 CHECK (assignment_version >= 1),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, item_id),
            FOREIGN KEY (workspace_id, item_id)
                REFERENCES ingestion_items (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, assigned_account_id)
                REFERENCES accounts (workspace_id, id) ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE,
            FOREIGN KEY (workspace_id, assigned_party_id)
                REFERENCES parties (workspace_id, id) ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE proposals (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            proposal_type TEXT NOT NULL CHECK (proposal_type IN ('staged_row_effects')),
            status TEXT NOT NULL CHECK (status IN (
                'draft', 'pending_review', 'approved', 'rejected', 'expired', 'stale', 'applying',
                'applied', 'partially_applied', 'failed', 'cancelled', 'superseded'
            )),
            active_payload_version_id UUID NOT NULL,
            active_payload_sha256 TEXT NOT NULL CHECK (active_payload_sha256 ~ '^[0-9a-f]{{64}}$'),
            base_state_sha256 TEXT NOT NULL CHECK (base_state_sha256 ~ '^[0-9a-f]{{64}}$'),
            expires_at TIMESTAMPTZ,
            nonce UUID,
            nonce_consumed_at TIMESTAMPTZ,
            submitted_at TIMESTAMPTZ,
            creation_idempotency_key TEXT NOT NULL,
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            agent_provenance JSONB CHECK (
                agent_provenance IS NULL OR (jsonb_typeof(agent_provenance) = 'object' AND octet_length(agent_provenance::text) <= 16384)
            ),
            rule_version_id UUID,
            simulation_id UUID,
            approved_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            approved_at TIMESTAMPTZ,
            approval_request_sha256 TEXT CHECK (
                approval_request_sha256 IS NULL OR approval_request_sha256 ~ '^[0-9a-f]{{64}}$'
            ),
            approval_idempotency_key TEXT,
            apply_token UUID,
            apply_attempts INTEGER NOT NULL DEFAULT 0 CHECK (apply_attempts >= 0),
            apply_lease_expires_at TIMESTAMPTZ,
            failure_reason TEXT,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, creation_idempotency_key),
            CHECK (
                status <> 'pending_review'
                OR (nonce IS NOT NULL AND expires_at IS NOT NULL AND submitted_at IS NOT NULL)
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE proposal_payload_versions (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            proposal_id UUID NOT NULL,
            version_number INTEGER NOT NULL CHECK (version_number >= 1),
            schema_version TEXT NOT NULL CHECK (schema_version = 'books.proposal.payload.v1'),
            canonical_payload_json TEXT NOT NULL CHECK (octet_length(canonical_payload_json) <= 262144),
            payload_sha256 TEXT NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{{64}}$'),
            canonical_base_state_json TEXT NOT NULL CHECK (octet_length(canonical_base_state_json) <= 1048576),
            base_state_sha256 TEXT NOT NULL CHECK (base_state_sha256 ~ '^[0-9a-f]{{64}}$'),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            sealed_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, proposal_id, version_number),
            UNIQUE (workspace_id, proposal_id, id),
            FOREIGN KEY (workspace_id, proposal_id)
                REFERENCES proposals (workspace_id, id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE proposals
         ADD CONSTRAINT proposals_active_payload_version_fk
         FOREIGN KEY (workspace_id, active_payload_version_id)
         REFERENCES proposal_payload_versions (workspace_id, id)
         ON DELETE NO ACTION DEFERRABLE INITIALLY DEFERRED"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE proposal_items (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            proposal_id UUID NOT NULL,
            payload_version_id UUID NOT NULL,
            ingestion_item_id UUID NOT NULL,
            action_family TEXT NOT NULL CHECK (action_family IN (
                'assign_category', 'assign_party', 'add_tag', 'route_review',
                'journal_commit', 'statement_commit', 'reconciliation_match'
            )),
            effect JSONB NOT NULL CHECK (jsonb_typeof(effect) = 'object' AND octet_length(effect::text) <= 16384),
            base_entity_refs JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(base_entity_refs) = 'object' AND octet_length(base_entity_refs::text) <= 16384
            ),
            open_status TEXT CHECK (open_status IN ('pending_review', 'approved', 'applying')),
            outcome_status TEXT CHECK (outcome_status IN (
                'applied', 'skipped_already_applied', 'validation_failed', 'stale', 'not_selected',
                'rejected_by_user', 'expired', 'cancelled', 'superseded', 'failed_internal'
            )),
            outcome_reason TEXT,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, proposal_id, payload_version_id, ingestion_item_id, action_family),
            UNIQUE (workspace_id, proposal_id, id),
            FOREIGN KEY (workspace_id, proposal_id)
                REFERENCES proposals (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id, payload_version_id)
                REFERENCES proposal_payload_versions (workspace_id, proposal_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, ingestion_item_id)
                REFERENCES ingestion_items (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE UNIQUE INDEX idx_proposal_items_one_open_effect
         ON proposal_items (workspace_id, ingestion_item_id, action_family)
         WHERE open_status IS NOT NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_proposal_items_proposal
         ON proposal_items (workspace_id, proposal_id, payload_version_id, action_family)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE proposal_operation_idempotency (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            proposal_id UUID NOT NULL,
            operation TEXT NOT NULL CHECK (operation IN ('create', 'revise', 'submit')),
            idempotency_key TEXT NOT NULL,
            canonical_request_json TEXT NOT NULL CHECK (octet_length(canonical_request_json) <= 131072),
            result_json JSONB NOT NULL CHECK (jsonb_typeof(result_json) = 'object' AND octet_length(result_json::text) <= 65536),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, operation, idempotency_key),
            FOREIGN KEY (workspace_id, proposal_id)
                REFERENCES proposals (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE proposal_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            proposal_id UUID NOT NULL,
            payload_version_id UUID,
            proposal_item_id UUID,
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            event_type TEXT NOT NULL CHECK (length(event_type) > 0),
            previous_status TEXT,
            next_status TEXT,
            reason TEXT,
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(metadata) = 'object' AND octet_length(metadata::text) <= 65536
            ),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, proposal_id)
                REFERENCES proposals (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id, payload_version_id)
                REFERENCES proposal_payload_versions (workspace_id, proposal_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id, proposal_item_id)
                REFERENCES proposal_items (workspace_id, proposal_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_proposal_events_proposal
         ON proposal_events (workspace_id, proposal_id, created_at, id)"
    )
    .statement()
    .await?;


    db::query!(
        tx,
        "CREATE FUNCTION validate_staging_assignment_tags()
         RETURNS trigger AS $$
         DECLARE
             element JSONB;
             value_text TEXT;
             seen TEXT[] := ARRAY[]::TEXT[];
         BEGIN
             FOR element IN SELECT * FROM jsonb_array_elements(NEW.tags) LOOP
                 IF jsonb_typeof(element) <> 'string' THEN
                     RAISE EXCEPTION 'staging assignment tags must be strings';
                 END IF;
                 value_text := element #>> '{{}}';
                 IF length(value_text) = 0 OR length(value_text) > 128 THEN
                     RAISE EXCEPTION 'staging assignment tags must be 1 to 128 characters';
                 END IF;
                 IF value_text = ANY(seen) THEN
                     RAISE EXCEPTION 'staging assignment tags must be unique';
                 END IF;
                 seen := array_append(seen, value_text);
             END LOOP;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER staging_assignment_tags_valid
         BEFORE INSERT OR UPDATE ON ingestion_item_staging_assignments
         FOR EACH ROW EXECUTE FUNCTION validate_staging_assignment_tags()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_proposal_payload_version()
         RETURNS trigger AS $$
         BEGIN
             IF TG_OP = 'DELETE' THEN
                 RAISE EXCEPTION 'proposal payload versions are immutable audit artifacts';
             END IF;
             IF OLD.sealed_at IS NOT NULL OR NEW.sealed_at IS NULL THEN
                 RAISE EXCEPTION 'proposal payload versions are immutable after item membership is sealed';
             END IF;
             IF NEW.id IS DISTINCT FROM OLD.id
                OR NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                OR NEW.proposal_id IS DISTINCT FROM OLD.proposal_id
                OR NEW.version_number IS DISTINCT FROM OLD.version_number
                OR NEW.schema_version IS DISTINCT FROM OLD.schema_version
                OR NEW.canonical_payload_json IS DISTINCT FROM OLD.canonical_payload_json
                OR NEW.payload_sha256 IS DISTINCT FROM OLD.payload_sha256
                OR NEW.canonical_base_state_json IS DISTINCT FROM OLD.canonical_base_state_json
                OR NEW.base_state_sha256 IS DISTINCT FROM OLD.base_state_sha256
                OR NEW.actor_type IS DISTINCT FROM OLD.actor_type
                OR NEW.actor_user_id IS DISTINCT FROM OLD.actor_user_id
                OR NEW.correlation_id IS DISTINCT FROM OLD.correlation_id
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'proposal payload version content is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER proposal_payload_versions_immutable
         BEFORE UPDATE OR DELETE ON proposal_payload_versions
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_proposal_payload_version()"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE FUNCTION validate_proposal_payload_version_sealed()
         RETURNS trigger AS $$
         DECLARE
             committed_sealed_at TIMESTAMPTZ;
         BEGIN
             SELECT sealed_at INTO committed_sealed_at
               FROM proposal_payload_versions
              WHERE workspace_id = NEW.workspace_id AND id = NEW.id;
             IF committed_sealed_at IS NULL THEN
                 RAISE EXCEPTION 'proposal payload item membership must be sealed before commit';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER proposal_payload_versions_membership_sealed
         AFTER INSERT OR UPDATE ON proposal_payload_versions
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION validate_proposal_payload_version_sealed()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_proposal_operation()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'proposal operation idempotency records are immutable';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER proposal_operation_idempotency_immutable
         BEFORE UPDATE OR DELETE ON proposal_operation_idempotency
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_proposal_operation()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_append_only_proposal_event()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'proposal events are append-only';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER proposal_events_append_only
         BEFORE UPDATE OR DELETE ON proposal_events
         FOR EACH ROW EXECUTE FUNCTION enforce_append_only_proposal_event()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_proposal_item_immutable_effect()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.id IS DISTINCT FROM OLD.id
                OR NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                OR NEW.proposal_id IS DISTINCT FROM OLD.proposal_id
                OR NEW.payload_version_id IS DISTINCT FROM OLD.payload_version_id
                OR NEW.ingestion_item_id IS DISTINCT FROM OLD.ingestion_item_id
                OR NEW.action_family IS DISTINCT FROM OLD.action_family
                OR NEW.effect IS DISTINCT FROM OLD.effect
                OR NEW.base_entity_refs IS DISTINCT FROM OLD.base_entity_refs
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'proposal item effect identity is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER proposal_items_immutable_effect
         BEFORE UPDATE ON proposal_items
         FOR EACH ROW EXECUTE FUNCTION enforce_proposal_item_immutable_effect()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_proposal_frozen_active_payload()
         RETURNS trigger AS $$
         DECLARE
             version_proposal_id UUID;
             version_payload_sha256 TEXT;
             version_base_state_sha256 TEXT;
         BEGIN
             SELECT proposal_id, payload_sha256, base_state_sha256
               INTO version_proposal_id, version_payload_sha256, version_base_state_sha256
               FROM proposal_payload_versions
              WHERE workspace_id = NEW.workspace_id AND id = NEW.active_payload_version_id;
             IF NOT FOUND THEN
                 RAISE EXCEPTION 'proposal active payload version does not exist';
             END IF;
             IF version_proposal_id <> NEW.id THEN
                 RAISE EXCEPTION 'proposal active payload version belongs to a different proposal';
             END IF;
             IF version_payload_sha256 <> NEW.active_payload_sha256
                OR version_base_state_sha256 <> NEW.base_state_sha256 THEN
                 RAISE EXCEPTION 'proposal active hashes must match the active payload version';
             END IF;

             IF NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                OR NEW.proposal_type IS DISTINCT FROM OLD.proposal_type
                OR NEW.creation_idempotency_key IS DISTINCT FROM OLD.creation_idempotency_key
                OR NEW.actor_type IS DISTINCT FROM OLD.actor_type
                OR NEW.actor_user_id IS DISTINCT FROM OLD.actor_user_id
                OR NEW.agent_provenance IS DISTINCT FROM OLD.agent_provenance
                OR NEW.rule_version_id IS DISTINCT FROM OLD.rule_version_id
                OR NEW.simulation_id IS DISTINCT FROM OLD.simulation_id
                OR NEW.correlation_id IS DISTINCT FROM OLD.correlation_id
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'proposal creation identity is immutable';
             END IF;
             IF OLD.status <> 'draft' AND (
                 NEW.active_payload_version_id IS DISTINCT FROM OLD.active_payload_version_id
                 OR NEW.active_payload_sha256 IS DISTINCT FROM OLD.active_payload_sha256
                 OR NEW.base_state_sha256 IS DISTINCT FROM OLD.base_state_sha256
             ) THEN
                 RAISE EXCEPTION 'submitted proposal active payload is frozen';
             END IF;
             IF current_user = 'app_runtime' AND OLD.status <> 'draft' AND (
                 NEW.nonce IS DISTINCT FROM OLD.nonce
                 OR NEW.expires_at IS DISTINCT FROM OLD.expires_at
                 OR NEW.submitted_at IS DISTINCT FROM OLD.submitted_at
             ) THEN
                 RAISE EXCEPTION 'submitted proposal nonce and expiry are immutable';
             END IF;
             IF OLD.nonce_consumed_at IS NOT NULL
                AND NEW.nonce_consumed_at IS DISTINCT FROM OLD.nonce_consumed_at THEN
                 RAISE EXCEPTION 'consumed proposal nonce timestamp is immutable';
             END IF;
             IF NEW.status IS DISTINCT FROM OLD.status AND NOT (
                 (OLD.status = 'draft' AND NEW.status IN ('pending_review', 'cancelled', 'superseded'))
                 OR (OLD.status = 'pending_review' AND NEW.status IN ('approved', 'rejected', 'expired', 'stale', 'cancelled', 'superseded'))
                 OR (OLD.status = 'approved' AND NEW.status IN ('applying', 'applied', 'partially_applied', 'failed', 'cancelled', 'superseded'))
                 OR (OLD.status = 'applying' AND NEW.status IN ('applied', 'partially_applied', 'failed'))
             ) THEN
                 RAISE EXCEPTION 'invalid proposal status transition';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER proposals_frozen_active_payload
         BEFORE UPDATE ON proposals
         FOR EACH ROW EXECUTE FUNCTION enforce_proposal_frozen_active_payload()"
    )
    .statement()
    .await?;


    db::query!(
        tx,
        "CREATE FUNCTION validate_proposal_active_payload_version()
         RETURNS trigger AS $$
         DECLARE
             version_proposal_id UUID;
             version_payload_sha256 TEXT;
             version_base_state_sha256 TEXT;
         BEGIN
             SELECT proposal_id, payload_sha256, base_state_sha256
               INTO version_proposal_id, version_payload_sha256, version_base_state_sha256
               FROM proposal_payload_versions
              WHERE workspace_id = NEW.workspace_id AND id = NEW.active_payload_version_id;

             IF NOT FOUND THEN
                 RAISE EXCEPTION 'proposal active payload version does not exist';
             END IF;
             IF version_proposal_id <> NEW.id THEN
                 RAISE EXCEPTION 'proposal active payload version belongs to a different proposal';
             END IF;
             IF version_payload_sha256 <> NEW.active_payload_sha256
                OR version_base_state_sha256 <> NEW.base_state_sha256 THEN
                 RAISE EXCEPTION 'proposal active hashes must match the active payload version';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER proposals_active_payload_version_valid
         AFTER INSERT OR UPDATE ON proposals
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION validate_proposal_active_payload_version()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_proposal_item_open_consistency()
         RETURNS trigger AS $$
         DECLARE
             proposal_status TEXT;
             active_version UUID;
             payload_sealed_at TIMESTAMPTZ;
         BEGIN
             SELECT status, active_payload_version_id
               INTO proposal_status, active_version
               FROM proposals
              WHERE workspace_id = NEW.workspace_id AND id = NEW.proposal_id;
             SELECT sealed_at INTO payload_sealed_at
               FROM proposal_payload_versions
              WHERE workspace_id = NEW.workspace_id AND id = NEW.payload_version_id;
             IF NOT FOUND THEN
                 RAISE EXCEPTION 'proposal item payload version does not exist';
             END IF;
             IF TG_OP = 'INSERT' AND payload_sealed_at IS NOT NULL THEN
                 RAISE EXCEPTION 'proposal payload item membership is sealed';
             END IF;

             IF NEW.open_status IS NOT NULL THEN
                 IF NEW.payload_version_id IS DISTINCT FROM active_version THEN
                     RAISE EXCEPTION 'only the active proposal payload version can be open';
                 END IF;
                 IF NEW.open_status <> proposal_status THEN
                     RAISE EXCEPTION 'proposal item open status must match proposal status';
                 END IF;
             ELSIF TG_OP = 'UPDATE'
                AND OLD.open_status IS NOT NULL
                AND proposal_status IN ('pending_review', 'approved', 'applying') THEN
                 RAISE EXCEPTION 'open proposal overlap fencing cannot be cleared before terminal transition';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER proposal_items_open_consistency
         BEFORE INSERT OR UPDATE ON proposal_items
         FOR EACH ROW EXECUTE FUNCTION enforce_proposal_item_open_consistency()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE ON ingestion_item_staging_assignments, proposals, proposal_items TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE DELETE ON ingestion_item_staging_assignments, proposals, proposal_items FROM app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE ON proposal_payload_versions TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "GRANT SELECT, INSERT ON proposal_operation_idempotency, proposal_events TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE DELETE ON proposal_payload_versions, proposal_operation_idempotency, proposal_events FROM app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE UPDATE ON proposal_operation_idempotency, proposal_events FROM app_runtime"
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
                 'ingestion_item_staging_assignments', 'proposals', 'proposal_payload_versions',
                 'proposal_items', 'proposal_operation_idempotency', 'proposal_events'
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
