use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE proposal_operation_idempotency
         DROP CONSTRAINT IF EXISTS proposal_operation_idempotency_operation_check"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE proposal_operation_idempotency
         ADD CONSTRAINT proposal_operation_idempotency_operation_check
         CHECK (operation IN ('create', 'revise', 'submit', 'approve'))"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE proposals
         ADD COLUMN apply_worker_id UUID,
         ADD COLUMN apply_heartbeat_at TIMESTAMPTZ"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE proposal_effect_applications (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            proposal_id UUID NOT NULL,
            proposal_item_id UUID NOT NULL,
            payload_version_id UUID NOT NULL,
            ingestion_item_id UUID NOT NULL,
            action_family TEXT NOT NULL CHECK (action_family IN (
                'assign_category', 'assign_party', 'add_tag', 'route_review',
                'journal_commit', 'statement_commit', 'reconciliation_match'
            )),
            effect JSONB NOT NULL CHECK (jsonb_typeof(effect) = 'object' AND octet_length(effect::text) <= 16384),
            apply_token UUID NOT NULL,
            attempt INTEGER NOT NULL CHECK (attempt >= 1),
            chunk_index INTEGER NOT NULL CHECK (chunk_index >= 0),
            idempotency_key TEXT NOT NULL,
            outcome_status TEXT NOT NULL CHECK (outcome_status IN (
                'applied', 'skipped_already_applied', 'validation_failed', 'stale', 'not_selected',
                'rejected_by_user', 'expired', 'cancelled', 'superseded', 'failed_internal'
            )),
            outcome_reason TEXT,
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb CHECK (
                jsonb_typeof(metadata) = 'object' AND octet_length(metadata::text) <= 65536
            ),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, idempotency_key),
            UNIQUE (workspace_id, proposal_item_id),
            FOREIGN KEY (workspace_id, proposal_id)
                REFERENCES proposals (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id, proposal_item_id)
                REFERENCES proposal_items (workspace_id, proposal_id, id) ON DELETE CASCADE,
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
        "CREATE INDEX idx_proposal_effect_applications_proposal
         ON proposal_effect_applications (workspace_id, proposal_id, apply_token, chunk_index, proposal_item_id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_proposal_effect_application()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'proposal effect application records are immutable';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER proposal_effect_applications_immutable
         BEFORE UPDATE OR DELETE ON proposal_effect_applications
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_proposal_effect_application()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT ON proposal_effect_applications TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON proposal_effect_applications FROM app_runtime"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE proposal_effect_applications ENABLE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE proposal_effect_applications FORCE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_proposal_effect_applications
         ON proposal_effect_applications FOR ALL TO app_runtime
         USING (workspace_id = current_workspace_id())
         WITH CHECK (workspace_id = current_workspace_id())"
    )
    .statement()
    .await?;

    Ok(())
}
