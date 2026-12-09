use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE statement_extraction_pages
         ADD COLUMN model TEXT CHECK (model IS NULL OR btrim(model) <> '')"
    )
    .statement()
    .await?;

    Ok(())
}
