use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE FUNCTION validate_business_rule_feedback_provenance()
         RETURNS trigger AS $$
         DECLARE
             valid_candidate BOOLEAN;
         BEGIN
             SELECT EXISTS(
                 SELECT 1
                   FROM business_rules br
                   JOIN business_rule_versions brv
                     ON brv.workspace_id = br.workspace_id
                    AND brv.rule_id = br.id
                    AND brv.id = NEW.rule_version_id
                   JOIN rule_feedback_events e
                     ON e.workspace_id = br.workspace_id
                    AND e.id = NEW.feedback_event_id
                   JOIN business_rule_operation_idempotency op
                     ON op.workspace_id = br.workspace_id
                    AND op.rule_id = br.id
                    AND op.operation = 'create'
                    AND op.idempotency_key = 'learned-feedback:' || e.feedback_group_key
                  WHERE br.workspace_id = NEW.workspace_id
                    AND br.id = NEW.rule_id
                    AND br.creation_actor_type = 'system'
             ) INTO valid_candidate;

             IF NOT valid_candidate THEN
                 RAISE EXCEPTION 'business rule feedback provenance requires a system-created correction-feedback candidate for the same feedback group';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER business_rule_feedback_provenance_validates_candidate_group
         BEFORE INSERT ON business_rule_feedback_provenance
         FOR EACH ROW EXECUTE FUNCTION validate_business_rule_feedback_provenance()"
    )
    .statement()
    .await?;
    Ok(())
}
