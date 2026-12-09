use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE UNIQUE INDEX idx_rule_proposal_items_unique_version_item
         ON rule_proposal_items (workspace_id, rule_version_id, proposal_item_id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE rule_effect_applications (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            rule_proposal_item_id UUID NOT NULL,
            rule_evaluation_id UUID NOT NULL,
            rule_version_id UUID NOT NULL,
            proposal_id UUID NOT NULL,
            proposal_item_id UUID NOT NULL,
            payload_version_id UUID NOT NULL,
            proposal_effect_application_id UUID NOT NULL,
            ingestion_item_id UUID NOT NULL,
            action_family TEXT NOT NULL CHECK (action_family IN ('assign_category', 'assign_party', 'add_tag', 'route_review')),
            canonical_provenance_sha256 TEXT NOT NULL CHECK (canonical_provenance_sha256 ~ '^[0-9a-f]{{64}}$'),
            actor_type TEXT NOT NULL CHECK (actor_type IN ('user', 'system', 'agent', 'job')),
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            correlation_id UUID NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, id),
            UNIQUE (workspace_id, rule_version_id, ingestion_item_id, action_family),
            UNIQUE (workspace_id, proposal_effect_application_id, rule_version_id),
            FOREIGN KEY (workspace_id, rule_proposal_item_id)
                REFERENCES rule_proposal_items (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, rule_evaluation_id)
                REFERENCES rule_evaluations (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, rule_version_id)
                REFERENCES business_rule_versions (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id)
                REFERENCES proposals (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id, proposal_item_id)
                REFERENCES proposal_items (workspace_id, proposal_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_id, payload_version_id)
                REFERENCES proposal_payload_versions (workspace_id, proposal_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, proposal_effect_application_id)
                REFERENCES proposal_effect_applications (workspace_id, id) ON DELETE CASCADE,
            FOREIGN KEY (workspace_id, ingestion_item_id)
                REFERENCES ingestion_items (workspace_id, id) ON DELETE CASCADE
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_rule_effect_applications_item
         ON rule_effect_applications (workspace_id, ingestion_item_id, action_family, rule_version_id)"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE INDEX idx_rule_effect_applications_proposal
         ON rule_effect_applications (workspace_id, proposal_id, proposal_item_id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_rule_effect_application_consistency()
         RETURNS trigger AS $$
         DECLARE
             link_evaluation UUID;
             link_rule_version UUID;
             link_proposal UUID;
             link_proposal_item UUID;
             link_payload_version UUID;
             link_item UUID;
             link_action_family TEXT;
             application_proposal UUID;
             application_proposal_item UUID;
             application_payload_version UUID;
             application_item UUID;
             application_action_family TEXT;
             application_outcome TEXT;
         BEGIN
             SELECT rule_evaluation_id, rule_version_id, proposal_id, proposal_item_id,
                    payload_version_id, ingestion_item_id, action_family
               INTO link_evaluation, link_rule_version, link_proposal, link_proposal_item,
                    link_payload_version, link_item, link_action_family
               FROM rule_proposal_items
              WHERE workspace_id = NEW.workspace_id AND id = NEW.rule_proposal_item_id;
             IF NOT FOUND
                OR link_evaluation <> NEW.rule_evaluation_id
                OR link_rule_version <> NEW.rule_version_id
                OR link_proposal <> NEW.proposal_id
                OR link_proposal_item <> NEW.proposal_item_id
                OR link_payload_version <> NEW.payload_version_id
                OR link_item <> NEW.ingestion_item_id
                OR link_action_family <> NEW.action_family THEN
                 RAISE EXCEPTION 'rule effect application provenance does not match its rule proposal item';
             END IF;

             SELECT proposal_id, proposal_item_id, payload_version_id, ingestion_item_id,
                    action_family, outcome_status
               INTO application_proposal, application_proposal_item, application_payload_version,
                    application_item, application_action_family, application_outcome
               FROM proposal_effect_applications
              WHERE workspace_id = NEW.workspace_id AND id = NEW.proposal_effect_application_id;
             IF NOT FOUND
                OR application_proposal <> NEW.proposal_id
                OR application_proposal_item <> NEW.proposal_item_id
                OR application_payload_version <> NEW.payload_version_id
                OR application_item <> NEW.ingestion_item_id
                OR application_action_family <> NEW.action_family
                OR application_outcome <> 'applied' THEN
                 RAISE EXCEPTION 'rule effect application requires the matching applied proposal effect application';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_effect_applications_consistent
         BEFORE INSERT ON rule_effect_applications
         FOR EACH ROW EXECUTE FUNCTION enforce_rule_effect_application_consistency()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_immutable_rule_effect_application()
         RETURNS trigger AS $$
         BEGIN
             RAISE EXCEPTION 'rule effect application records are immutable';
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE TRIGGER rule_effect_applications_immutable
         BEFORE UPDATE OR DELETE ON rule_effect_applications
         FOR EACH ROW EXECUTE FUNCTION enforce_immutable_rule_effect_application()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "GRANT SELECT, INSERT ON rule_effect_applications TO app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "REVOKE UPDATE, DELETE ON rule_effect_applications FROM app_runtime"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE rule_effect_applications ENABLE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "ALTER TABLE rule_effect_applications FORCE ROW LEVEL SECURITY"
    )
    .statement()
    .await?;
    db::query!(
        tx,
        "CREATE POLICY tenant_isolation_rule_effect_applications ON rule_effect_applications
         FOR ALL TO app_runtime
         USING (workspace_id = current_workspace_id())
         WITH CHECK (workspace_id = current_workspace_id())"
    )
    .statement()
    .await?;

    Ok(())
}
