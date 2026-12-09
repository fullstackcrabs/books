use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE ingestion_envelopes
         ADD COLUMN semantic_input_mode TEXT CHECK (
             semantic_input_mode IS NULL OR semantic_input_mode IN ('rendered_png')
         ),
         ADD COLUMN prompt_version TEXT"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_ingestion_envelope_immutable_identity()
         RETURNS trigger AS $$
         BEGIN
             IF NEW.target_kind IS DISTINCT FROM OLD.target_kind THEN
                 RAISE EXCEPTION 'ingestion envelope target_kind is immutable';
             END IF;
             IF NEW.source_extraction_id IS DISTINCT FROM OLD.source_extraction_id THEN
                 RAISE EXCEPTION 'ingestion envelope source_extraction_id is immutable';
             END IF;
             IF NEW.semantic_input_mode IS DISTINCT FROM OLD.semantic_input_mode THEN
                 RAISE EXCEPTION 'ingestion envelope semantic_input_mode is immutable';
             END IF;
             IF NEW.prompt_version IS DISTINCT FROM OLD.prompt_version THEN
                 RAISE EXCEPTION 'ingestion envelope prompt_version is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    Ok(())
}
