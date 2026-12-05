use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE accounts (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            parent_id UUID REFERENCES accounts(id) ON DELETE SET NULL,
            account_number VARCHAR(20) NOT NULL,
            name TEXT NOT NULL,
            account_type TEXT NOT NULL CHECK (
                account_type IN (
                    'asset', 'liability', 'equity', 'revenue',
                    'expense', 'cost_of_revenue', 'other_income', 'other_expense'
                )
            ),
            subtype TEXT,
            normal_balance TEXT NOT NULL CHECK (normal_balance IN ('debit', 'credit')),
            currency_code VARCHAR(3) NOT NULL DEFAULT 'PHP',
            description TEXT,
            is_system BOOLEAN NOT NULL DEFAULT FALSE,
            is_active BOOLEAN NOT NULL DEFAULT TRUE,
            bir_income_category TEXT,
            vat_classification TEXT CHECK (
                vat_classification IS NULL
                OR vat_classification IN ('vatable', 'vat_exempt', 'zero_rated', 'non_vat')
            ),
            is_vat_exempt BOOLEAN NOT NULL DEFAULT FALSE,
            default_atc_code VARCHAR(20),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, account_number)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_accounts_workspace_type
         ON accounts (workspace_id, account_type, is_active)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE tax_codes (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            code VARCHAR(32) NOT NULL,
            name TEXT NOT NULL,
            tax_type TEXT NOT NULL CHECK (tax_type IN ('vat', 'ewt', 'percentage', 'income', 'other')),
            atc_code VARCHAR(20),
            rate NUMERIC(10, 6) NOT NULL CHECK (rate >= 0),
            vat_classification TEXT CHECK (
                vat_classification IS NULL
                OR vat_classification IN ('vatable', 'vat_exempt', 'zero_rated', 'non_vat')
            ),
            account_id UUID REFERENCES accounts(id) ON DELETE SET NULL,
            effective_from DATE NOT NULL DEFAULT CURRENT_DATE,
            effective_to DATE,
            is_active BOOLEAN NOT NULL DEFAULT TRUE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, code)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE category_mappings (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            mapping_type TEXT NOT NULL,
            source_key TEXT NOT NULL,
            account_id UUID NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
            tax_code_id UUID REFERENCES tax_codes(id) ON DELETE SET NULL,
            metadata JSONB NOT NULL DEFAULT '{{}}'::jsonb,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, mapping_type, source_key)
        )"
    )
    .statement()
    .await?;

    Ok(())
}
