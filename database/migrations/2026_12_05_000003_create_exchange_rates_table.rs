use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE exchange_rates (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            from_currency VARCHAR(3) NOT NULL,
            to_currency VARCHAR(3) NOT NULL,
            rate NUMERIC(20, 8) NOT NULL CHECK (rate > 0),
            effective_date DATE NOT NULL,
            source TEXT NOT NULL DEFAULT 'manual',
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            CHECK (from_currency <> to_currency),
            UNIQUE (workspace_id, from_currency, to_currency, effective_date)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_exchange_rates_lookup
         ON exchange_rates (workspace_id, from_currency, to_currency, effective_date DESC)"
    )
    .statement()
    .await?;

    Ok(())
}
