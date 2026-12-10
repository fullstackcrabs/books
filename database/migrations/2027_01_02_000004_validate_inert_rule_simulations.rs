use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE FUNCTION validate_rule_simulation_inert_preview()
         RETURNS trigger AS $$
         DECLARE
             snapshot_count INTEGER;
             valid_version_count INTEGER;
             inert_version_count INTEGER;
         BEGIN
             SELECT COUNT(*) INTO snapshot_count
             FROM jsonb_array_elements(NEW.rule_snapshots_json);

             SELECT COUNT(*), COUNT(*) FILTER (WHERE lifecycle.is_inert)
               INTO valid_version_count, inert_version_count
             FROM (
                 SELECT (br.status <> 'enabled' OR br.current_enabled_version_id IS DISTINCT FROM rv.id) AS is_inert
                 FROM jsonb_array_elements(NEW.rule_snapshots_json) snapshot
                 JOIN business_rule_versions rv
                   ON rv.workspace_id = NEW.workspace_id
                  AND rv.id = (snapshot.value ->> 'rule_version_id')::uuid
                 JOIN business_rules br
                   ON br.workspace_id = rv.workspace_id
                  AND br.id = rv.rule_id
                 ORDER BY rv.id
                 FOR UPDATE OF br
             ) lifecycle;

             IF snapshot_count = 0 OR valid_version_count <> snapshot_count THEN
                 RAISE EXCEPTION 'rule simulation snapshots must reference existing workspace rule versions';
             END IF;
             IF inert_version_count > 0 AND snapshot_count <> 1 THEN
                 RAISE EXCEPTION 'candidate or non-current rule versions may be simulated only as isolated single-version inert previews';
             END IF;
             IF NEW.inert_preview <> (inert_version_count > 0) THEN
                 RAISE EXCEPTION 'rule simulation inert_preview marker does not match its rule-version lifecycle state';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER rule_simulations_validate_inert_preview
         BEFORE INSERT ON rule_simulations
         FOR EACH ROW EXECUTE FUNCTION validate_rule_simulation_inert_preview()"
    )
    .statement()
    .await?;
    Ok(())
}
