use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE parties (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            party_type TEXT NOT NULL CHECK (party_type IN ('customer', 'vendor', 'employee', 'other')),
            tax_id TEXT,
            email TEXT,
            phone TEXT,
            address TEXT,
            is_active BOOLEAN NOT NULL DEFAULT TRUE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_parties_workspace_type ON parties (workspace_id, party_type)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE dimensions (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            dimension_type TEXT NOT NULL CHECK (dimension_type IN ('department', 'location', 'class', 'project')),
            code VARCHAR(32) NOT NULL,
            name TEXT NOT NULL,
            is_active BOOLEAN NOT NULL DEFAULT TRUE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, dimension_type, code)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE financial_accounts (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            account_id UUID NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
            name TEXT NOT NULL,
            institution_name TEXT,
            account_mask VARCHAR(16),
            account_kind TEXT NOT NULL CHECK (account_kind IN ('bank', 'cash', 'credit_card', 'ewallet', 'other')),
            currency_code VARCHAR(3) NOT NULL DEFAULT 'PHP',
            is_active BOOLEAN NOT NULL DEFAULT TRUE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, account_id)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE number_sequences (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            sequence_key TEXT NOT NULL,
            prefix TEXT NOT NULL,
            next_number BIGINT NOT NULL DEFAULT 1 CHECK (next_number >= 1),
            padding SMALLINT NOT NULL DEFAULT 6 CHECK (padding BETWEEN 1 AND 12),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, sequence_key)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE operation_idempotency (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            operation TEXT NOT NULL,
            idempotency_key TEXT NOT NULL,
            request_hash TEXT NOT NULL,
            response_status SMALLINT,
            response_body JSONB,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            expires_at TIMESTAMPTZ NOT NULL,
            UNIQUE (workspace_id, operation, idempotency_key)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE activity_logs (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
            action TEXT NOT NULL,
            entity_type TEXT NOT NULL,
            entity_id UUID,
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_activity_logs_workspace_created
         ON activity_logs (workspace_id, created_at DESC)"
    )
    .statement()
    .await?;

    Ok(())
}
