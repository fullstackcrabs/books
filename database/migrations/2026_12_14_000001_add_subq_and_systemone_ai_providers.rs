use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE ai_connections
         DROP CONSTRAINT IF EXISTS ai_connections_kind_check,
         DROP CONSTRAINT IF EXISTS ai_connections_check"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE ai_connections
         ADD CONSTRAINT ai_connections_kind_allowed
             CHECK (kind IN ('openai', 'openai_compatible', 'anthropic', 'gemini', 'subq', 'systemone_compatible', 'classifier')),
         ADD CONSTRAINT ai_connections_base_url_matches_kind
             CHECK ((kind IN ('openai_compatible', 'systemone_compatible', 'classifier')) = (base_url IS NOT NULL))"
    )
    .statement()
    .await?;

    Ok(())
}
