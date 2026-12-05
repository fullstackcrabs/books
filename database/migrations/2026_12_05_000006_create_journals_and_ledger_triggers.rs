use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE TABLE journal_headers (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            entry_number TEXT NOT NULL,
            entry_date DATE NOT NULL,
            transaction_type TEXT NOT NULL CHECK (transaction_type IN ('pay_in', 'pay_out', 'transfer', 'journal')),
            status TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'posted', 'void')),
            description TEXT NOT NULL,
            reference TEXT,
            currency_code VARCHAR(3) NOT NULL DEFAULT 'PHP',
            party_id UUID REFERENCES parties(id) ON DELETE SET NULL,
            reverses_journal_id UUID REFERENCES journal_headers(id) ON DELETE RESTRICT,
            reversed_by_journal_id UUID REFERENCES journal_headers(id) ON DELETE RESTRICT,
            idempotency_key TEXT,
            posted_at TIMESTAMPTZ,
            posted_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            voided_at TIMESTAMPTZ,
            voided_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            created_by BIGINT REFERENCES users(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (workspace_id, entry_number)
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE UNIQUE INDEX idx_journal_headers_workspace_idempotency
         ON journal_headers (workspace_id, idempotency_key)
         WHERE idempotency_key IS NOT NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE UNIQUE INDEX idx_journal_headers_reverses_once
         ON journal_headers (reverses_journal_id)
         WHERE reverses_journal_id IS NOT NULL"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_journal_headers_workspace_date
         ON journal_headers (workspace_id, entry_date DESC)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TABLE journal_lines (
            id UUID PRIMARY KEY,
            workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            journal_header_id UUID NOT NULL REFERENCES journal_headers(id) ON DELETE CASCADE,
            line_number INT NOT NULL CHECK (line_number >= 1),
            account_id UUID NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
            description TEXT,
            debit NUMERIC(20, 8) NOT NULL DEFAULT 0 CHECK (debit >= 0),
            credit NUMERIC(20, 8) NOT NULL DEFAULT 0 CHECK (credit >= 0),
            currency_code VARCHAR(3) NOT NULL DEFAULT 'PHP',
            exchange_rate NUMERIC(20, 8) NOT NULL DEFAULT 1 CHECK (exchange_rate > 0),
            foreign_debit NUMERIC(20, 8) NOT NULL DEFAULT 0 CHECK (foreign_debit >= 0),
            foreign_credit NUMERIC(20, 8) NOT NULL DEFAULT 0 CHECK (foreign_credit >= 0),
            party_id UUID REFERENCES parties(id) ON DELETE SET NULL,
            tax_code_id UUID REFERENCES tax_codes(id) ON DELETE SET NULL,
            dimension_id UUID REFERENCES dimensions(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (journal_header_id, line_number),
            CHECK ((debit > 0 AND credit = 0) OR (credit > 0 AND debit = 0)),
            CHECK (
                (foreign_debit > 0 AND foreign_credit = 0)
                OR (foreign_credit > 0 AND foreign_debit = 0)
                OR (foreign_debit = 0 AND foreign_credit = 0)
            ),
            CHECK ((debit > 0 AND foreign_credit = 0) OR (credit > 0 AND foreign_debit = 0))
        )"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE INDEX idx_journal_lines_workspace_account
         ON journal_lines (workspace_id, account_id)"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_posted_journal_balance()
         RETURNS TRIGGER AS $$
         DECLARE
             target_header_id UUID;
             header_status TEXT;
             line_count INT;
             total_debit NUMERIC(20, 8);
             total_credit NUMERIC(20, 8);
         BEGIN
             IF TG_TABLE_NAME = 'journal_headers' THEN
                 target_header_id := NEW.id;
             ELSE
                 target_header_id := COALESCE(NEW.journal_header_id, OLD.journal_header_id);
             END IF;

             SELECT status INTO header_status
             FROM journal_headers
             WHERE id = target_header_id;

             IF header_status IS NULL OR header_status <> 'posted' THEN
                 RETURN NULL;
             END IF;

             SELECT COUNT(*), COALESCE(SUM(debit), 0), COALESCE(SUM(credit), 0)
             INTO line_count, total_debit, total_credit
             FROM journal_lines
             WHERE journal_header_id = target_header_id;

             IF line_count < 2 THEN
                 RAISE EXCEPTION 'Posted journal % must contain at least two lines (found %)',
                     target_header_id, line_count
                     USING ERRCODE = 'check_violation';
             END IF;

             IF total_debit <= 0 OR total_debit <> total_credit THEN
                 RAISE EXCEPTION 'Posted journal % is unbalanced in functional currency: debit % != credit %',
                     target_header_id, total_debit, total_credit
                     USING ERRCODE = 'check_violation';
             END IF;

             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER trg_journal_headers_balance
         AFTER INSERT OR UPDATE OF status ON journal_headers
         FOR EACH ROW
         EXECUTE FUNCTION enforce_posted_journal_balance()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER trg_journal_lines_balance
         AFTER INSERT OR UPDATE OR DELETE ON journal_lines
         FOR EACH ROW
         EXECUTE FUNCTION enforce_posted_journal_balance()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_journal_header_immutability()
         RETURNS TRIGGER AS $$
         BEGIN
             IF TG_OP = 'DELETE' THEN
                 IF OLD.status IN ('posted', 'void') THEN
                     RAISE EXCEPTION 'Cannot delete a % journal entry', OLD.status
                         USING ERRCODE = 'check_violation';
                 END IF;
                 RETURN OLD;
             END IF;

             IF OLD.status = 'void' THEN
                 RAISE EXCEPTION 'Void journal entries are immutable'
                     USING ERRCODE = 'check_violation';
             END IF;

             IF OLD.status = 'posted' THEN
                 IF NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                    OR NEW.entry_number IS DISTINCT FROM OLD.entry_number
                    OR NEW.entry_date IS DISTINCT FROM OLD.entry_date
                    OR NEW.transaction_type IS DISTINCT FROM OLD.transaction_type
                    OR NEW.description IS DISTINCT FROM OLD.description
                    OR NEW.reference IS DISTINCT FROM OLD.reference
                    OR NEW.currency_code IS DISTINCT FROM OLD.currency_code
                    OR NEW.party_id IS DISTINCT FROM OLD.party_id
                    OR NEW.reverses_journal_id IS DISTINCT FROM OLD.reverses_journal_id
                    OR NEW.posted_at IS DISTINCT FROM OLD.posted_at
                    OR NEW.posted_by IS DISTINCT FROM OLD.posted_by
                 THEN
                     RAISE EXCEPTION 'Posted journal financial fields are immutable; amend by reversal'
                         USING ERRCODE = 'check_violation';
                 END IF;

                 IF NEW.status = 'void' THEN
                     RETURN NEW;
                 END IF;

                 IF NEW.status = 'posted'
                    AND OLD.reversed_by_journal_id IS NULL
                    AND NEW.reversed_by_journal_id IS NOT NULL
                 THEN
                     RETURN NEW;
                 END IF;

                 RAISE EXCEPTION 'Posted journal entries are immutable; amend by reversal'
                     USING ERRCODE = 'check_violation';
             END IF;

             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER trg_journal_headers_immutability
         BEFORE UPDATE OR DELETE ON journal_headers
         FOR EACH ROW
         EXECUTE FUNCTION enforce_journal_header_immutability()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_journal_line_immutability()
         RETURNS TRIGGER AS $$
         DECLARE
             target_header_id UUID;
             header_status TEXT;
         BEGIN
             target_header_id := COALESCE(NEW.journal_header_id, OLD.journal_header_id);

             SELECT status INTO header_status
             FROM journal_headers
             WHERE id = target_header_id;

             IF header_status IN ('posted', 'void') THEN
                 RAISE EXCEPTION 'Cannot modify lines of a % journal entry', header_status
                     USING ERRCODE = 'check_violation';
             END IF;

             RETURN COALESCE(NEW, OLD);
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER trg_journal_lines_immutability
         BEFORE INSERT OR UPDATE OR DELETE ON journal_lines
         FOR EACH ROW
         EXECUTE FUNCTION enforce_journal_line_immutability()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_period_lock_on_post()
         RETURNS TRIGGER AS $$
         DECLARE
             closed_through DATE;
         BEGIN
             IF NEW.status = 'posted' AND (TG_OP = 'INSERT' OR OLD.status <> 'posted') THEN
                 SELECT books_closed_through INTO closed_through
                 FROM workspaces
                 WHERE id = NEW.workspace_id;

                 IF closed_through IS NOT NULL AND NEW.entry_date <= closed_through THEN
                     RAISE EXCEPTION 'Cannot post journal entry dated % on or before closed period %',
                         NEW.entry_date, closed_through
                         USING ERRCODE = 'check_violation';
                 END IF;
             END IF;

             IF TG_OP = 'UPDATE' AND OLD.status = 'posted' AND NEW.status = 'void' THEN
                 SELECT books_closed_through INTO closed_through
                 FROM workspaces
                 WHERE id = OLD.workspace_id;

                 IF closed_through IS NOT NULL AND OLD.entry_date <= closed_through THEN
                     RAISE EXCEPTION 'Cannot void journal entry dated % on or before closed period %',
                         OLD.entry_date, closed_through
                         USING ERRCODE = 'check_violation';
                 END IF;
             END IF;

             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER trg_journal_headers_period_lock
         BEFORE INSERT OR UPDATE OF status, entry_date ON journal_headers
         FOR EACH ROW
         EXECUTE FUNCTION enforce_period_lock_on_post()"
    )
    .statement()
    .await?;

    Ok(())
}
