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
             IF NEW.source_channel IS DISTINCT FROM OLD.source_channel THEN
                 RAISE EXCEPTION 'ingestion envelope source_channel is immutable';
             END IF;
             IF NEW.target_kind IS DISTINCT FROM OLD.target_kind THEN
                 RAISE EXCEPTION 'ingestion envelope target_kind is immutable';
             END IF;
             IF NEW.source_connection_id IS DISTINCT FROM OLD.source_connection_id THEN
                 RAISE EXCEPTION 'ingestion envelope source_connection_id is immutable';
             END IF;
             IF NEW.source_key IS DISTINCT FROM OLD.source_key THEN
                 RAISE EXCEPTION 'ingestion envelope source_key is immutable';
             END IF;
             IF NEW.source_extraction_id IS DISTINCT FROM OLD.source_extraction_id THEN
                 RAISE EXCEPTION 'ingestion envelope source_extraction_id is immutable';
             END IF;
             IF NEW.external_event_id IS DISTINCT FROM OLD.external_event_id THEN
                 RAISE EXCEPTION 'ingestion envelope external_event_id is immutable';
             END IF;
             IF NEW.external_object_id IS DISTINCT FROM OLD.external_object_id THEN
                 RAISE EXCEPTION 'ingestion envelope external_object_id is immutable';
             END IF;
             IF NEW.ingestion_idempotency_key IS DISTINCT FROM OLD.ingestion_idempotency_key THEN
                 RAISE EXCEPTION 'ingestion envelope ingestion_idempotency_key is immutable';
             END IF;
             IF NEW.payload_sha256 IS DISTINCT FROM OLD.payload_sha256 THEN
                 RAISE EXCEPTION 'ingestion envelope payload_sha256 is immutable';
             END IF;
             IF NEW.normalized_payload_sha256 IS DISTINCT FROM OLD.normalized_payload_sha256 THEN
                 RAISE EXCEPTION 'ingestion envelope normalized_payload_sha256 is immutable';
             END IF;
             IF NEW.filename IS DISTINCT FROM OLD.filename THEN
                 RAISE EXCEPTION 'ingestion envelope filename is immutable';
             END IF;
             IF NEW.content_type IS DISTINCT FROM OLD.content_type THEN
                 RAISE EXCEPTION 'ingestion envelope content_type is immutable';
             END IF;
             IF NEW.byte_size IS DISTINCT FROM OLD.byte_size THEN
                 RAISE EXCEPTION 'ingestion envelope byte_size is immutable';
             END IF;
             IF NEW.parser_version IS DISTINCT FROM OLD.parser_version THEN
                 RAISE EXCEPTION 'ingestion envelope parser_version is immutable';
             END IF;
             IF NEW.extraction_version IS DISTINCT FROM OLD.extraction_version THEN
                 RAISE EXCEPTION 'ingestion envelope extraction_version is immutable';
             END IF;
             IF NEW.model_version IS DISTINCT FROM OLD.model_version THEN
                 RAISE EXCEPTION 'ingestion envelope model_version is immutable';
             END IF;
             IF NEW.normalization_version IS DISTINCT FROM OLD.normalization_version THEN
                 RAISE EXCEPTION 'ingestion envelope normalization_version is immutable';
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
