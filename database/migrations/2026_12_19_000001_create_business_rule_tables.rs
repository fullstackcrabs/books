use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE business_rules (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            owner_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            status TEXT NOT NULL CHECK (status IN (
                'learned', 'suggested', 'draft', 'pending_approval', 'approved',
                'enabled', 'disabled', 'rejected', 'superseded'
            )),
            rule_origin TEXT NOT NULL CHECK (rule_origin IN ('workspace', 'template', 'imported')),
            priority BIGINT NOT NULL DEFAULT 0,
            provenance_summary JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(provenance_summary) = 'object' AND octet_length(provenance_summary::text) <= 16384
            ),
            current_enabled_version_id UUID,
            approved_version_id UUID,
            approved_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            approved_at TIMESTAMPTZ,
            revision_version_id UUID,
            revision_status TEXT CHECK (revision_status IN ('draft', 'pending_approval', 'approved', 'disabled', 'rejected')),
            lifecycle_version INTEGER NOT NULL DEFAULT 1 CHECK (lifecycle_version >= 1),
            creation_actor_type TEXT NOT NULL CHECK (creation_actor_type IN ('user', 'system', 'agent', 'job')),
            creation_actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            agent_provenance JSONB CHECK (
                agent_provenance IS NULL OR (jsonb_typeof(agent_provenance) = 'object' AND octet_length(agent_provenance::text) <= 16384)
            ),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            CHECK ((status = 'enabled') = (current_enabled_version_id IS NOT NULL)),
            CHECK ((revision_version_id IS NULL) = (revision_status IS NULL))
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE business_rule_versions (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            rule_id UUID NOT NULL,
            version_number INTEGER NOT NULL CHECK (version_number >= 1),
            canonical_ast_json TEXT NOT NULL CHECK (octet_length(canonical_ast_json) <= 262144),
            canonical_sha256 TEXT NOT NULL CHECK (canonical_sha256 ~ '^[0-9a-f]{{64}}$'),
            schema_version BIGINT NOT NULL CHECK (schema_version = 1),
            evaluator_version BIGINT NOT NULL CHECK (evaluator_version = 1),
            normalizer_version BIGINT NOT NULL CHECK (normalizer_version = 1),
            rule_origin TEXT NOT NULL CHECK (rule_origin IN ('workspace', 'template', 'imported')),
            priority BIGINT NOT NULL,
            approval_metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(approval_metadata) = 'object' AND octet_length(approval_metadata::text) <= 16384
            ),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            agent_provenance JSONB CHECK (
                agent_provenance IS NULL OR (jsonb_typeof(agent_provenance) = 'object' AND octet_length(agent_provenance::text) <= 16384)
            ),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, rule_id, version_number),
            UNIQUE (workspace_id, rule_id, id),
            FOREIGN KEY (workspace_id, rule_id)
                REFERENCES business_rules (workspace_id, id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE business_rules
         ADD CONSTRAINT business_rules_current_enabled_version_fk
         FOREIGN KEY (workspace_id, id, current_enabled_version_id)
         REFERENCES business_rule_versions (workspace_id, rule_id, id)
         ON DELETE NO ACTION DEFERRABLE INITIALLY DEFERRED"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE business_rules
         ADD CONSTRAINT business_rules_revision_version_fk
         FOREIGN KEY (workspace_id, id, revision_version_id)
         REFERENCES business_rule_versions (workspace_id, rule_id, id)
         ON DELETE NO ACTION DEFERRABLE INITIALLY DEFERRED"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE business_rules
         ADD CONSTRAINT business_rules_approved_version_fk
         FOREIGN KEY (workspace_id, id, approved_version_id)
         REFERENCES business_rule_versions (workspace_id, rule_id, id)
         ON DELETE NO ACTION DEFERRABLE INITIALLY DEFERRED"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE business_rule_version_approvals (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            rule_id UUID NOT NULL,
            rule_version_id UUID NOT NULL,
            approved_by BIGINT NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
            approved_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            approval_metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(approval_metadata) = 'object' AND octet_length(approval_metadata::text) <= 16384
            ),
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, rule_version_id),
            FOREIGN KEY (workspace_id, rule_id)
                REFERENCES business_rules (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, rule_id, rule_version_id)
                REFERENCES business_rule_versions (workspace_id, rule_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE business_rule_operation_idempotency (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            rule_id UUID,
            operation TEXT NOT NULL CHECK (operation IN ('create', 'edit', 'transition', 'simulate')),
            idempotency_key TEXT NOT NULL,
            canonical_request_json TEXT NOT NULL CHECK (octet_length(canonical_request_json) <= 262144),
            result_json JSONB NOT NULL CHECK (jsonb_typeof(result_json) = 'object' AND octet_length(result_json::text) <= 131072),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, operation, idempotency_key),
            FOREIGN KEY (workspace_id, rule_id)
                REFERENCES business_rules (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE business_rule_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            rule_id UUID NOT NULL,
            rule_version_id UUID,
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
            FOREIGN KEY (workspace_id, rule_id)
                REFERENCES business_rules (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, rule_id, rule_version_id)
                REFERENCES business_rule_versions (workspace_id, rule_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_business_rule_events_rule
         ON business_rule_events (workspace_id, rule_id, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE rule_simulations (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            schema_version BIGINT NOT NULL CHECK (schema_version = 1),
            evaluator_version BIGINT NOT NULL CHECK (evaluator_version = 1),
            normalizer_version BIGINT NOT NULL CHECK (normalizer_version = 1),
            workspace_timezone TEXT NOT NULL,
            workspace_currency TEXT NOT NULL,
            canonical_snapshot_json TEXT NOT NULL CHECK (octet_length(canonical_snapshot_json) <= 4194304),
            snapshot_sha256 TEXT NOT NULL CHECK (snapshot_sha256 ~ '^[0-9a-f]{{64}}$'),
            input_rows_json JSONB NOT NULL CHECK (jsonb_typeof(input_rows_json) = 'array' AND octet_length(input_rows_json::text) <= 4194304),
            rule_snapshots_json JSONB NOT NULL CHECK (jsonb_typeof(rule_snapshots_json) = 'array' AND octet_length(rule_snapshots_json::text) <= 1048576),
            target_snapshots_json JSONB NOT NULL CHECK (jsonb_typeof(target_snapshots_json) = 'object' AND octet_length(target_snapshots_json::text) <= 1048576),
            expires_at TIMESTAMPTZ NOT NULL,
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE rule_evaluations (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            simulation_id UUID NOT NULL,
            rule_version_id UUID NOT NULL,
            ingestion_item_id UUID NOT NULL,
            outcome TEXT NOT NULL CHECK (outcome IN ('match', 'no_match', 'conflict')),
            output_json JSONB NOT NULL CHECK (jsonb_typeof(output_json) = 'object' AND octet_length(output_json::text) <= 131072),
            schema_version BIGINT NOT NULL CHECK (schema_version = 1),
            evaluator_version BIGINT NOT NULL CHECK (evaluator_version = 1),
            normalizer_version BIGINT NOT NULL CHECK (normalizer_version = 1),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, simulation_id, rule_version_id, ingestion_item_id),
            FOREIGN KEY (workspace_id, simulation_id)
                REFERENCES rule_simulations (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, rule_version_id)
                REFERENCES business_rule_versions (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, ingestion_item_id)
                REFERENCES ingestion_items (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_rule_evaluations_version_item
         ON rule_evaluations (workspace_id, rule_version_id, ingestion_item_id)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE INDEX idx_rule_simulations_workspace_expiry
         ON rule_simulations (workspace_id, expires_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_business_rule_lifecycle()
         RETURNS trigger AS $$
         DECLARE
             approval_row business_rule_version_approvals%ROWTYPE;
         BEGIN
             IF TG_OP = 'DELETE' THEN
                 RAISE EXCEPTION 'business rules are never deleted';
             END IF;
             IF TG_OP = 'INSERT' THEN
                 IF NEW.status NOT IN ('learned', 'suggested', 'draft') THEN
                     RAISE EXCEPTION 'business rules must start learned, suggested, or draft';
                 END IF;
                 IF NEW.current_enabled_version_id IS NULL AND NEW.status = 'enabled' THEN
                     RAISE EXCEPTION 'enabled business rule requires an enabled version pointer';
                 END IF;
                 IF NEW.current_enabled_version_id IS NOT NULL AND NEW.status <> 'enabled' THEN
                     RAISE EXCEPTION 'only enabled business rules may retain an enabled version pointer';
                 END IF;
                 IF NEW.status = 'enabled'
                    AND NEW.current_enabled_version_id IS DISTINCT FROM NEW.approved_version_id THEN
                     RAISE EXCEPTION 'enabled business rules must enable their approved version';
                 END IF;
                 IF NEW.status IN ('approved', 'enabled')
                    AND nullif(current_setting('app.current_user_id', true), '') IS NULL THEN
                     RAISE EXCEPTION 'business rule approval and enablement require an explicit user actor';
                 END IF;
                 RETURN NEW;
             END IF;
             IF NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                OR NEW.rule_origin IS DISTINCT FROM OLD.rule_origin
                OR NEW.creation_actor_type IS DISTINCT FROM OLD.creation_actor_type
                OR NEW.creation_actor_user_id IS DISTINCT FROM OLD.creation_actor_user_id
                OR NEW.agent_provenance IS DISTINCT FROM OLD.agent_provenance
                OR NEW.correlation_id IS DISTINCT FROM OLD.correlation_id
                OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
                 RAISE EXCEPTION 'business rule creation identity is immutable';
             END IF;
             IF NEW.current_enabled_version_id IS NULL AND NEW.status = 'enabled' THEN
                 RAISE EXCEPTION 'enabled business rule requires an enabled version pointer';
             END IF;
             IF NEW.current_enabled_version_id IS NOT NULL AND NEW.status <> 'enabled' THEN
                 RAISE EXCEPTION 'only enabled business rules may retain an enabled version pointer';
             END IF;
             IF NEW.status = 'enabled'
                AND NEW.current_enabled_version_id IS DISTINCT FROM NEW.approved_version_id THEN
                 RAISE EXCEPTION 'enabled business rules must enable their approved version';
             END IF;
             IF NEW.status IS DISTINCT FROM OLD.status AND NOT (
                 (OLD.status = 'learned' AND NEW.status IN ('suggested', 'rejected'))
                 OR (OLD.status = 'suggested' AND NEW.status IN ('draft', 'rejected'))
                 OR (OLD.status = 'draft' AND NEW.status IN ('pending_approval', 'rejected'))
                 OR (OLD.status = 'pending_approval' AND NEW.status IN ('approved', 'rejected'))
                 OR (OLD.status = 'approved' AND NEW.status IN ('enabled', 'disabled'))
                 OR (OLD.status = 'enabled' AND NEW.status IN ('disabled', 'superseded'))
                 OR (OLD.status = 'disabled' AND NEW.status IN ('enabled', 'superseded'))
                 OR (OLD.status = 'rejected' AND NEW.status = 'draft')
             ) THEN
                 RAISE EXCEPTION 'invalid business rule lifecycle transition';
             END IF;
             IF NEW.status IN ('approved', 'enabled')
                AND NEW.status IS DISTINCT FROM OLD.status
                AND nullif(current_setting('app.current_user_id', true), '') IS NULL THEN
                 RAISE EXCEPTION 'business rule approval and enablement require an explicit user actor';
             END IF;
             IF NEW.status IN ('approved', 'enabled', 'disabled', 'superseded')
                AND NEW.approved_version_id IS NULL THEN
                 RAISE EXCEPTION 'business rule approval states require an approved version';
             END IF;
             IF NEW.approved_version_id IS NOT NULL THEN
                 IF NEW.approved_by IS NULL OR NEW.approved_at IS NULL THEN
                     RAISE EXCEPTION 'approved business rules require approval actor metadata';
                 END IF;
                 SELECT * INTO approval_row
                 FROM business_rule_version_approvals
                 WHERE workspace_id = NEW.workspace_id
                   AND rule_id = NEW.id
                   AND rule_version_id = NEW.approved_version_id;
                 IF NOT FOUND THEN
                     RAISE EXCEPTION 'approved business rule versions require an immutable approval record';
                 END IF;
                 IF NEW.approved_by IS DISTINCT FROM approval_row.approved_by
                    OR NEW.approved_at IS DISTINCT FROM approval_row.approved_at THEN
                     RAISE EXCEPTION 'business rule approval metadata must match the immutable approval record';
                 END IF;
             END IF;
             IF NEW.approved_version_id IS DISTINCT FROM OLD.approved_version_id
                AND NOT (
                    (OLD.status = 'pending_approval'
                     AND NEW.status = 'approved'
                     AND OLD.revision_version_id IS NULL
                     AND NEW.revision_version_id IS NULL)
                    OR (OLD.revision_version_id IS NOT NULL
                        AND OLD.revision_version_id = NEW.approved_version_id
                        AND OLD.revision_status IN ('approved', 'disabled')
                        AND NEW.status = 'enabled'
                        AND NEW.current_enabled_version_id = NEW.approved_version_id
                        AND NEW.revision_version_id IS NULL
                        AND NEW.revision_status IS NULL)
                ) THEN
                 RAISE EXCEPTION 'business rule approved pointer moves only through approval or revision activation fencing';
             END IF;
             IF OLD.status = 'rejected' AND NEW.status = 'draft'
                AND nullif(current_setting('app.current_user_id', true), '') IS NULL THEN
                 RAISE EXCEPTION 'rejected business rules return to draft only through an explicit user actor';
             END IF;
             IF (NEW.revision_version_id IS NULL) <> (NEW.revision_status IS NULL) THEN
                 RAISE EXCEPTION 'business rule revision version and status must be present together';
             END IF;
             IF (NEW.revision_version_id IS DISTINCT FROM OLD.revision_version_id
                 OR NEW.revision_status IS DISTINCT FROM OLD.revision_status)
                AND nullif(current_setting('app.current_user_id', true), '') IS NULL THEN
                 RAISE EXCEPTION 'business rule revision lifecycle requires an explicit user actor';
             END IF;
             IF NEW.revision_version_id IS NOT NULL
                AND NEW.revision_version_id IS DISTINCT FROM OLD.revision_version_id
                AND NEW.revision_status <> 'draft' THEN
                 RAISE EXCEPTION 'new business rule revisions must start as draft';
             END IF;
             IF NEW.revision_version_id IS NOT NULL
                AND OLD.revision_version_id IS NOT NULL
                AND NEW.revision_version_id IS DISTINCT FROM OLD.revision_version_id
                AND OLD.revision_status NOT IN ('draft', 'rejected') THEN
                 RAISE EXCEPTION 'business rule revisions in flight cannot be replaced before closure';
             END IF;
             IF NEW.revision_version_id IS NOT NULL
                AND OLD.revision_version_id IS NOT NULL
                AND NEW.revision_version_id = OLD.revision_version_id
                AND NEW.revision_status IS DISTINCT FROM OLD.revision_status
                AND NOT (
                    (OLD.revision_status = 'draft' AND NEW.revision_status IN ('pending_approval', 'rejected'))
                    OR (OLD.revision_status = 'pending_approval' AND NEW.revision_status IN ('approved', 'rejected'))
                    OR (OLD.revision_status = 'approved' AND NEW.revision_status = 'disabled')
                    OR (OLD.revision_status = 'rejected' AND NEW.revision_status = 'draft')
                ) THEN
                 RAISE EXCEPTION 'invalid business rule revision lifecycle transition';
             END IF;
             IF OLD.revision_version_id IS NOT NULL AND NEW.revision_version_id IS NULL THEN
                 IF NOT (
                     (NEW.status = 'enabled'
                      AND NEW.current_enabled_version_id = OLD.revision_version_id
                      AND OLD.revision_status IN ('approved', 'disabled'))
                     OR (OLD.revision_status IN ('draft', 'pending_approval')
                         AND (NEW.status = 'rejected' OR NEW.status = OLD.status))
                     OR (OLD.revision_status = 'disabled'
                         AND (NEW.status = 'superseded' OR NEW.status = OLD.status))
                 ) THEN
                     RAISE EXCEPTION 'business rule revisions can close only by enablement, rejection, or supersession';
                 END IF;
             END IF;
             IF NEW.revision_status = 'approved' THEN
                 IF NOT EXISTS(
                     SELECT 1 FROM business_rule_version_approvals
                     WHERE workspace_id = NEW.workspace_id
                       AND rule_id = NEW.id
                       AND rule_version_id = NEW.revision_version_id
                 ) THEN
                     RAISE EXCEPTION 'approved business rule revisions require an immutable approval record';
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
        "CREATE TRIGGER business_rules_lifecycle
         BEFORE INSERT OR UPDATE OR DELETE ON business_rules
         FOR EACH ROW EXECUTE FUNCTION enforce_business_rule_lifecycle()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_business_rule_version()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'business rule versions are immutable audit artifacts';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER business_rule_versions_immutable
         BEFORE UPDATE OR DELETE ON business_rule_versions
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_business_rule_version()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_business_rule_approval()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'business rule approvals are immutable audit artifacts';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER business_rule_version_approvals_immutable
         BEFORE UPDATE OR DELETE ON business_rule_version_approvals
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_business_rule_approval()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_business_rule_operation()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'business rule operation idempotency records are immutable';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER business_rule_operation_idempotency_immutable
         BEFORE UPDATE OR DELETE ON business_rule_operation_idempotency
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_business_rule_operation()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_append_only_business_rule_event()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'business rule events are append-only';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER business_rule_events_append_only
         BEFORE UPDATE OR DELETE ON business_rule_events
         FOR EACH ROW EXECUTE FUNCTION enforce_append_only_business_rule_event()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_rule_simulation()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'rule simulations are immutable reproducibility snapshots';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_simulations_immutable
         BEFORE UPDATE OR DELETE ON rule_simulations
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_rule_simulation()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_rule_evaluation()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'rule evaluations are immutable audit artifacts';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_evaluations_immutable
         BEFORE UPDATE OR DELETE ON rule_evaluations
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_rule_evaluation()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT, UPDATE ON business_rules TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE DELETE ON business_rules FROM app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "GRANT SELECT, INSERT ON business_rule_versions, business_rule_version_approvals,
             business_rule_operation_idempotency, business_rule_events, rule_simulations, rule_evaluations
         TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON business_rule_versions, business_rule_version_approvals,
             business_rule_operation_idempotency, business_rule_events, rule_simulations, rule_evaluations
         FROM app_runtime"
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
                 'business_rules', 'business_rule_versions', 'business_rule_version_approvals',
                 'business_rule_operation_idempotency', 'business_rule_events', 'rule_simulations', 'rule_evaluations'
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
