use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE FUNCTION validate_rule_simulation_evaluation_membership()
         RETURNS trigger AS $$
         DECLARE
             rule_snapshots JSONB;
         BEGIN
             IF NEW.simulation_id IS NULL THEN
                 RETURN NEW;
             END IF;

             SELECT rule_snapshots_json INTO rule_snapshots
               FROM rule_simulations
              WHERE workspace_id = NEW.workspace_id
                AND id = NEW.simulation_id;

             IF NOT FOUND THEN
                 RAISE EXCEPTION 'rule simulation evaluations require an existing simulation';
             END IF;

             IF NOT EXISTS (
                 SELECT 1
                   FROM jsonb_array_elements(rule_snapshots) snapshot
                  WHERE snapshot.value ->> 'rule_version_id' = NEW.rule_version_id::text
             ) THEN
                 RAISE EXCEPTION 'rule simulation evaluations require a rule version present in the simulation snapshot';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER rule_evaluations_validate_simulation_membership
         BEFORE INSERT ON rule_evaluations
         FOR EACH ROW EXECUTE FUNCTION validate_rule_simulation_evaluation_membership()"
    )
    .statement()
    .await?;

    Ok(())
}
