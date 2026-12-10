use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE rule_feedback_events (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            ingestion_item_id UUID NOT NULL,
            feedback_kind TEXT NOT NULL CHECK (feedback_kind IN ('manual_correction', 'proposal_rejection', 'not_this')),
            polarity TEXT NOT NULL CHECK (polarity IN ('positive', 'negative')),
            action_family TEXT NOT NULL CHECK (action_family IN ('assign_category', 'assign_party', 'add_tag')),
            pattern_description_normalized TEXT NOT NULL CHECK (length(pattern_description_normalized) > 0),
            direction TEXT NOT NULL CHECK (direction IN ('inflow', 'outflow')),
            currency_code TEXT NOT NULL,
            target_kind TEXT NOT NULL CHECK (target_kind = 'ledger_transaction_candidate'),
            financial_account_id UUID,
            prior_value JSONB NOT NULL CHECK (jsonb_typeof(prior_value) = 'object' AND octet_length(prior_value::text) <= 16384),
            new_value JSONB NOT NULL CHECK (jsonb_typeof(new_value) = 'object' AND octet_length(new_value::text) <= 16384),
            prior_source_type TEXT NOT NULL CHECK (prior_source_type IN ('none', 'manual', 'rule', 'agent', 'unattributed')),
            prior_source JSONB NOT NULL CHECK (jsonb_typeof(prior_source) = 'object' AND octet_length(prior_source::text) <= 16384),
            feedback_group_key TEXT NOT NULL CHECK (feedback_group_key ~ '^[0-9a-f]{{64}}$'),
            target_value_sha256 TEXT NOT NULL CHECK (target_value_sha256 ~ '^[0-9a-f]{{64}}$'),
            reason TEXT CHECK (reason IS NULL OR octet_length(reason) <= 1024),
            actor_type TEXT NOT NULL CHECK (actor_type = 'user'),
            actor_user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
            correlation_id UUID NOT NULL,
            feedback_sequence BIGSERIAL NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (feedback_sequence),
            UNIQUE (workspace_id, id),
            FOREIGN KEY (workspace_id, ingestion_item_id)
                REFERENCES ingestion_items (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, financial_account_id)
                REFERENCES financial_accounts (workspace_id, id)
                ON DELETE NO ACTION DEFERRABLE INITIALLY IMMEDIATE,
            CHECK (
                (feedback_kind = 'manual_correction' AND polarity = 'positive')
                OR (feedback_kind IN ('proposal_rejection', 'not_this') AND polarity = 'negative')
            )
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_rule_feedback_events_group
         ON rule_feedback_events (workspace_id, feedback_group_key, ingestion_item_id, feedback_sequence)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT USAGE, SELECT ON SEQUENCE rule_feedback_events_feedback_sequence_seq TO app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_rule_feedback_events_item
         ON rule_feedback_events (workspace_id, ingestion_item_id, action_family, created_at, id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE business_rule_feedback_provenance (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            rule_id UUID NOT NULL,
            rule_version_id UUID NOT NULL,
            feedback_event_id UUID NOT NULL,
            position INTEGER NOT NULL CHECK (position >= 1),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, rule_version_id, feedback_event_id),
            UNIQUE (workspace_id, rule_version_id, position),
            FOREIGN KEY (workspace_id, rule_id)
                REFERENCES business_rules (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, rule_id, rule_version_id)
                REFERENCES business_rule_versions (workspace_id, rule_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, feedback_event_id)
                REFERENCES rule_feedback_events (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_business_rule_feedback_provenance_rule
         ON business_rule_feedback_provenance (workspace_id, rule_id, rule_version_id, position)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE INDEX idx_business_rule_feedback_provenance_event
         ON business_rule_feedback_provenance (workspace_id, feedback_event_id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE rule_feedback_operation_idempotency (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            operation TEXT NOT NULL CHECK (operation IN ('manual_correction', 'not_this', 'reject_proposal')),
            idempotency_key TEXT NOT NULL,
            canonical_request_json TEXT NOT NULL CHECK (octet_length(canonical_request_json) <= 131072),
            result_json JSONB NOT NULL CHECK (jsonb_typeof(result_json) = 'object' AND octet_length(result_json::text) <= 4194304),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, operation, idempotency_key)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_append_only_rule_feedback_event()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'rule feedback events are append-only';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_feedback_events_append_only
         BEFORE UPDATE OR DELETE ON rule_feedback_events
         FOR EACH ROW EXECUTE FUNCTION enforce_append_only_rule_feedback_event()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION inherit_business_rule_feedback_provenance()
         RETURNS trigger AS $$
         BEGIN
             WITH prior_version AS (
                 SELECT id
                 FROM business_rule_versions
                 WHERE workspace_id = NEW.workspace_id
                   AND rule_id = NEW.rule_id
                   AND version_number < NEW.version_number
                 ORDER BY version_number DESC
                 LIMIT 1
             )
             INSERT INTO business_rule_feedback_provenance (
                 id, workspace_id, rule_id, rule_version_id, feedback_event_id, position
             )
             SELECT gen_random_uuid(), NEW.workspace_id, NEW.rule_id, NEW.id,
                    source.feedback_event_id, source.position
             FROM prior_version
             JOIN business_rule_feedback_provenance source
               ON source.workspace_id = NEW.workspace_id
              AND source.rule_id = NEW.rule_id
              AND source.rule_version_id = prior_version.id
             ORDER BY source.position;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER business_rule_versions_inherit_feedback_provenance
         AFTER INSERT ON business_rule_versions
         FOR EACH ROW EXECUTE FUNCTION inherit_business_rule_feedback_provenance()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_rule_feedback_provenance()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'business rule feedback provenance is immutable';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER business_rule_feedback_provenance_immutable
         BEFORE UPDATE OR DELETE ON business_rule_feedback_provenance
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_rule_feedback_provenance()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_rule_feedback_operation()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'rule feedback operation idempotency records are immutable';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_feedback_operation_idempotency_immutable
         BEFORE UPDATE OR DELETE ON rule_feedback_operation_idempotency
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_rule_feedback_operation()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT ON rule_feedback_events, business_rule_feedback_provenance,
             rule_feedback_operation_idempotency TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON rule_feedback_events, business_rule_feedback_provenance,
             rule_feedback_operation_idempotency FROM app_runtime"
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
                 'rule_feedback_events', 'business_rule_feedback_provenance', 'rule_feedback_operation_idempotency'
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
