use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "ALTER TABLE journal_headers
         ADD COLUMN replaces_journal_id UUID REFERENCES journal_headers(id) ON DELETE RESTRICT,
         ADD COLUMN amendment_reason TEXT,
         ADD CONSTRAINT chk_journal_headers_no_self_lineage
             CHECK (
                 reverses_journal_id IS DISTINCT FROM id
                 AND replaces_journal_id IS DISTINCT FROM id
                 AND reversed_by_journal_id IS DISTINCT FROM id
             )"
    )
    .statement()
    .await?;

    // Replace reversal uniqueness index so a voided reversal does not permanently lock the original.
    db::query!(tx, "DROP INDEX IF EXISTS idx_journal_headers_reverses_once")
        .statement()
        .await?;

    db::query!(
        tx,
        "CREATE UNIQUE INDEX idx_journal_headers_reverses_once
         ON journal_headers (reverses_journal_id)
         WHERE reverses_journal_id IS NOT NULL AND status <> 'void'"
    )
    .statement()
    .await?;

    // Allow non-financial reference updates on posted headers while keeping all financial
    // columns (and void-rewrite guard) strictly immutable.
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
                    OR NEW.currency_code IS DISTINCT FROM OLD.currency_code
                    OR NEW.party_id IS DISTINCT FROM OLD.party_id
                    OR NEW.reverses_journal_id IS DISTINCT FROM OLD.reverses_journal_id
                    OR NEW.replaces_journal_id IS DISTINCT FROM OLD.replaces_journal_id
                    OR NEW.posted_at IS DISTINCT FROM OLD.posted_at
                    OR NEW.posted_by IS DISTINCT FROM OLD.posted_by
                 THEN
                     RAISE EXCEPTION 'Posted journal financial fields are immutable; amend by reversal'
                         USING ERRCODE = 'check_violation';
                 END IF;

                 IF NEW.status = 'void' THEN
                     IF NEW.reference IS DISTINCT FROM OLD.reference
                        OR NEW.amendment_reason IS DISTINCT FROM OLD.amendment_reason
                        OR NEW.reversed_by_journal_id IS DISTINCT FROM OLD.reversed_by_journal_id
                        OR NEW.idempotency_key IS DISTINCT FROM OLD.idempotency_key
                     THEN
                         RAISE EXCEPTION 'Cannot rewrite metadata while voiding a posted journal'
                             USING ERRCODE = 'check_violation';
                     END IF;
                     RETURN NEW;
                 END IF;

                 IF NEW.status = 'posted'
                    AND OLD.reversed_by_journal_id IS NULL
                    AND NEW.reversed_by_journal_id IS NOT NULL
                    AND NEW.reference IS NOT DISTINCT FROM OLD.reference
                    AND NEW.amendment_reason IS NOT DISTINCT FROM OLD.amendment_reason
                    AND NEW.voided_at IS NOT DISTINCT FROM OLD.voided_at
                    AND NEW.voided_by IS NOT DISTINCT FROM OLD.voided_by
                    AND NEW.idempotency_key IS NOT DISTINCT FROM OLD.idempotency_key
                 THEN
                     RETURN NEW;
                 END IF;

                 IF NEW.status = 'posted'
                    AND NEW.reversed_by_journal_id IS NOT DISTINCT FROM OLD.reversed_by_journal_id
                    AND NEW.voided_at IS NOT DISTINCT FROM OLD.voided_at
                    AND NEW.voided_by IS NOT DISTINCT FROM OLD.voided_by
                    AND NEW.idempotency_key IS NOT DISTINCT FROM OLD.idempotency_key
                    AND (
                        NEW.reference IS DISTINCT FROM OLD.reference
                        OR NEW.amendment_reason IS DISTINCT FROM OLD.amendment_reason
                    )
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

    // Permit analytical-only inline edits (description, dimension_id) on posted lines while
    // blocking any financial field mutation, insert, or delete.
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

             IF header_status = 'void' THEN
                 RAISE EXCEPTION 'Cannot modify lines of a void journal entry'
                     USING ERRCODE = 'check_violation';
             END IF;

             IF header_status = 'posted' THEN
                 IF TG_OP = 'INSERT' OR TG_OP = 'DELETE' THEN
                     RAISE EXCEPTION 'Cannot modify lines of a posted journal entry'
                         USING ERRCODE = 'check_violation';
                 END IF;

                 IF NEW.id IS DISTINCT FROM OLD.id
                    OR NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
                    OR NEW.journal_header_id IS DISTINCT FROM OLD.journal_header_id
                    OR NEW.line_number IS DISTINCT FROM OLD.line_number
                    OR NEW.account_id IS DISTINCT FROM OLD.account_id
                    OR NEW.debit IS DISTINCT FROM OLD.debit
                    OR NEW.credit IS DISTINCT FROM OLD.credit
                    OR NEW.currency_code IS DISTINCT FROM OLD.currency_code
                    OR NEW.exchange_rate IS DISTINCT FROM OLD.exchange_rate
                    OR NEW.foreign_debit IS DISTINCT FROM OLD.foreign_debit
                    OR NEW.foreign_credit IS DISTINCT FROM OLD.foreign_credit
                    OR NEW.party_id IS DISTINCT FROM OLD.party_id
                    OR NEW.tax_code_id IS DISTINCT FROM OLD.tax_code_id
                 THEN
                     RAISE EXCEPTION 'Posted journal line financial fields are immutable; amend by reversal'
                         USING ERRCODE = 'check_violation';
                 END IF;

                 RETURN NEW;
             END IF;

             RETURN COALESCE(NEW, OLD);
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    Ok(())
}
