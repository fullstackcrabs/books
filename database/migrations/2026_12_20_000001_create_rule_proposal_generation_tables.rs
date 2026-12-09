use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE rule_evaluations
         ALTER COLUMN simulation_id DROP NOT NULL"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE rule_evaluations
         ADD COLUMN evaluation_input_json JSONB,
         ADD COLUMN evaluation_input_sha256 TEXT,
         ADD CONSTRAINT rule_evaluations_input_hash_format
             CHECK (evaluation_input_sha256 IS NULL OR evaluation_input_sha256 ~ '^[0-9a-f]{{64}}$'),
         ADD CONSTRAINT rule_evaluations_input_shape
             CHECK (evaluation_input_json IS NULL OR (jsonb_typeof(evaluation_input_json) = 'object' AND octet_length(evaluation_input_json::text) <= 131072)),
         ADD CONSTRAINT rule_evaluations_production_input_required
             CHECK (
                 (evaluation_input_sha256 IS NOT NULL) = (evaluation_input_json IS NOT NULL)
                 AND (simulation_id IS NULL) = (evaluation_input_sha256 IS NOT NULL)
             )"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE UNIQUE INDEX idx_rule_evaluations_production_input
         ON rule_evaluations (workspace_id, rule_version_id, ingestion_item_id, evaluation_input_sha256)
         WHERE simulation_id IS NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE rule_generation_batches (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            idempotency_key TEXT NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 256),
            generation_fingerprint_sha256 TEXT NOT NULL CHECK (generation_fingerprint_sha256 ~ '^[0-9a-f]{{64}}$'),
            canonical_request_json TEXT NOT NULL CHECK (octet_length(canonical_request_json) <= 262144),
            result_json JSONB NOT NULL CHECK (jsonb_typeof(result_json) = 'object' AND octet_length(result_json::text) <= 1048576),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, idempotency_key),
            UNIQUE (workspace_id, generation_fingerprint_sha256)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE rule_proposal_items (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            rule_evaluation_id UUID NOT NULL,
            rule_version_id UUID NOT NULL,
            proposal_id UUID NOT NULL,
            proposal_item_id UUID NOT NULL,
            payload_version_id UUID NOT NULL,
            ingestion_item_id UUID NOT NULL,
            action_family TEXT NOT NULL CHECK (action_family IN ('assign_category', 'assign_party', 'add_tag', 'route_review')),
            intended_diff_json JSONB NOT NULL CHECK (jsonb_typeof(intended_diff_json) = 'object' AND octet_length(intended_diff_json::text) <= 65536),
            canonical_provenance_sha256 TEXT NOT NULL CHECK (canonical_provenance_sha256 ~ '^[0-9a-f]{{64}}$'),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, rule_evaluation_id, proposal_item_id),
            FOREIGN KEY (workspace_id, rule_evaluation_id)
                REFERENCES rule_evaluations (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, rule_version_id)
                REFERENCES business_rule_versions (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id)
                REFERENCES proposals (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id, proposal_item_id)
                REFERENCES proposal_items (workspace_id, proposal_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, payload_version_id)
                REFERENCES proposal_payload_versions (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, ingestion_item_id)
                REFERENCES ingestion_items (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE INDEX idx_rule_proposal_items_version
         ON rule_proposal_items (workspace_id, rule_version_id, ingestion_item_id, action_family)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE INDEX idx_rule_proposal_items_proposal
         ON rule_proposal_items (workspace_id, proposal_id, proposal_item_id)"
    )
    .statement()
    .await?;


    db::query!(
        tx,
        "CREATE FUNCTION enforce_rule_proposal_item_consistency()
         RETURNS trigger AS $$
         DECLARE
             evaluation_rule_version UUID;
             evaluation_item UUID;
             evaluation_simulation UUID;
             item_payload_version UUID;
             item_ingestion_item UUID;
             item_action_family TEXT;
         BEGIN
             SELECT rule_version_id, ingestion_item_id, simulation_id
               INTO evaluation_rule_version, evaluation_item, evaluation_simulation
               FROM rule_evaluations
              WHERE workspace_id = NEW.workspace_id AND id = NEW.rule_evaluation_id;
             IF NOT FOUND OR evaluation_simulation IS NOT NULL THEN
                 RAISE EXCEPTION 'rule proposal items require production rule evaluations';
             END IF;
             IF evaluation_rule_version <> NEW.rule_version_id OR evaluation_item <> NEW.ingestion_item_id THEN
                 RAISE EXCEPTION 'rule proposal item provenance does not match its evaluation';
             END IF;

             SELECT payload_version_id, ingestion_item_id, action_family
               INTO item_payload_version, item_ingestion_item, item_action_family
               FROM proposal_items
              WHERE workspace_id = NEW.workspace_id
                AND proposal_id = NEW.proposal_id
                AND id = NEW.proposal_item_id;
             IF NOT FOUND
                OR item_payload_version <> NEW.payload_version_id
                OR item_ingestion_item <> NEW.ingestion_item_id
                OR item_action_family <> NEW.action_family THEN
                 RAISE EXCEPTION 'rule proposal item provenance does not match its proposal item';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_proposal_items_consistent
         BEFORE INSERT ON rule_proposal_items
         FOR EACH ROW EXECUTE FUNCTION enforce_rule_proposal_item_consistency()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_proposal_item_open_consistency()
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
                AND proposal_status IN ('pending_review', 'approved', 'applying')
                AND NOT (
                    proposal_status = 'pending_review'
                    AND NEW.outcome_status = 'cancelled'
                    AND NEW.outcome_reason = 'source_rule_disabled'
                    AND OLD.outcome_status IS NULL
                    AND EXISTS (
                        SELECT 1
                          FROM rule_proposal_items rpi
                          JOIN business_rule_versions brv
                            ON brv.workspace_id = rpi.workspace_id
                           AND brv.id = rpi.rule_version_id
                          JOIN business_rules br
                            ON br.workspace_id = brv.workspace_id
                           AND br.id = brv.rule_id
                         WHERE rpi.workspace_id = NEW.workspace_id
                           AND rpi.proposal_id = NEW.proposal_id
                           AND rpi.proposal_item_id = NEW.id
                           AND br.status = 'disabled'
                    )
                    AND NOT EXISTS (
                        SELECT 1
                          FROM rule_proposal_items mixed_rpi
                          JOIN business_rule_versions mixed_brv
                            ON mixed_brv.workspace_id = mixed_rpi.workspace_id
                           AND mixed_brv.id = mixed_rpi.rule_version_id
                          JOIN business_rules mixed_br
                            ON mixed_br.workspace_id = mixed_brv.workspace_id
                           AND mixed_br.id = mixed_brv.rule_id
                         WHERE mixed_rpi.workspace_id = NEW.workspace_id
                           AND mixed_rpi.proposal_id = NEW.proposal_id
                           AND mixed_rpi.proposal_item_id = NEW.id
                           AND mixed_br.status <> 'disabled'
                    )
                ) THEN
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
        "CREATE FUNCTION enforce_immutable_rule_generation_batch()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'rule generation batches are immutable audit artifacts';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_generation_batches_immutable
         BEFORE UPDATE OR DELETE ON rule_generation_batches
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_rule_generation_batch()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_rule_proposal_item()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'rule proposal item provenance is immutable';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_proposal_items_immutable
         BEFORE UPDATE OR DELETE ON rule_proposal_items
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_rule_proposal_item()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT ON rule_generation_batches, rule_proposal_items TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON rule_generation_batches, rule_proposal_items FROM app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DO $$
         DECLARE
             tbl TEXT;
         BEGIN
             FOREACH tbl IN ARRAY ARRAY['rule_generation_batches', 'rule_proposal_items'] LOOP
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
