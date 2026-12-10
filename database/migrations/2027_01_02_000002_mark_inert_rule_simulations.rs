use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE rule_simulations
         ADD COLUMN inert_preview BOOLEAN NOT NULL DEFAULT FALSE"
    )
    .statement()
    .await?;
    db::query!(tx, "DROP TRIGGER rule_simulations_immutable ON rule_simulations")
        .statement()
        .await?;
    db::query!(
        tx,
        "UPDATE rule_simulations rs
         SET inert_preview = TRUE
         WHERE EXISTS (
             SELECT 1
             FROM jsonb_array_elements(rs.rule_snapshots_json) snapshot
             JOIN business_rule_versions rv
               ON rv.workspace_id = rs.workspace_id
              AND rv.id = (snapshot.value ->> 'rule_version_id')::uuid
             JOIN business_rules br
               ON br.workspace_id = rv.workspace_id AND br.id = rv.rule_id
             WHERE br.status <> 'enabled' OR br.current_enabled_version_id IS DISTINCT FROM rv.id
         )"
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
    Ok(())
}
