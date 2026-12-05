use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE reconciliations (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            financial_account_id UUID NOT NULL REFERENCES financial_accounts(id) ON DELETE RESTRICT,
            statement_start_date DATE NOT NULL,
            statement_end_date DATE NOT NULL,
            statement_ending_balance NUMERIC(20, 8) NOT NULL,
            status TEXT NOT NULL DEFAULT 'in_progress' CHECK (status IN ('in_progress', 'completed', 'cancelled')),
            completed_at TIMESTAMPTZ,
            completed_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            CHECK (statement_end_date >= statement_start_date)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE statement_lines (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            reconciliation_id UUID NOT NULL REFERENCES reconciliations(id) ON DELETE CASCADE,
            transaction_date DATE NOT NULL,
            description TEXT NOT NULL,
            reference TEXT,
            amount NUMERIC(20, 8) NOT NULL,
            external_id TEXT,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE reconciliation_matches (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            reconciliation_id UUID NOT NULL REFERENCES reconciliations(id) ON DELETE CASCADE,
            statement_line_id UUID NOT NULL REFERENCES statement_lines(id) ON DELETE CASCADE,
            journal_line_id UUID NOT NULL REFERENCES journal_lines(id) ON DELETE RESTRICT,
            matched_amount NUMERIC(20, 8) NOT NULL CHECK (matched_amount > 0),
            matched_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (journal_line_id),
            UNIQUE (statement_line_id, journal_line_id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_reconciliation_matches_reconciliation
         ON reconciliation_matches (workspace_id, reconciliation_id)"
    )
    .statement()
    .await?;

    Ok(())
}
