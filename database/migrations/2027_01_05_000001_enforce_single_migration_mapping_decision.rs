use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE UNIQUE INDEX migration_mapping_decisions_one_decision_per_mapping
         ON migration_mapping_decisions (workspace_id, mapping_id)"
    )
    .statement()
    .await?;
    Ok(())
}
