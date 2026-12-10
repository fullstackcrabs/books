use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE FUNCTION enforce_production_rule_evaluation_enabled()
         RETURNS trigger AS $$
         DECLARE
             parent_status TEXT;
             enabled_version UUID;
         BEGIN
             IF NEW.simulation_id IS NOT NULL THEN
                 RETURN NEW;
             END IF;

             SELECT br.status, br.current_enabled_version_id
               INTO parent_status, enabled_version
               FROM business_rule_versions brv
               JOIN business_rules br
                 ON br.workspace_id = brv.workspace_id
                AND br.id = brv.rule_id
              WHERE brv.workspace_id = NEW.workspace_id
                AND brv.id = NEW.rule_version_id
              FOR UPDATE OF br;

             IF NOT FOUND OR parent_status <> 'enabled' OR enabled_version IS DISTINCT FROM NEW.rule_version_id THEN
                 RAISE EXCEPTION 'production rule evaluations require the current enabled business rule version';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER rule_evaluations_production_requires_enabled_version
         BEFORE INSERT ON rule_evaluations
         FOR EACH ROW EXECUTE FUNCTION enforce_production_rule_evaluation_enabled()"
    )
    .statement()
    .await?;

    Ok(())
}
