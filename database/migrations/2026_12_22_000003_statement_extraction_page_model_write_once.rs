use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_statement_extraction_page_model_write_once()
         RETURNS trigger AS $$
         BEGIN
             IF OLD.model IS NOT NULL AND NEW.model IS DISTINCT FROM OLD.model THEN
                 RAISE EXCEPTION 'statement extraction page model is write-once';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER statement_extraction_page_model_write_once
         BEFORE UPDATE ON statement_extraction_pages
         FOR EACH ROW EXECUTE FUNCTION enforce_statement_extraction_page_model_write_once()"
    )
    .statement()
    .await?;

    Ok(())
}
