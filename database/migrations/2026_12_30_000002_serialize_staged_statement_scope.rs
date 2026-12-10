use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE FUNCTION lock_statement_line_reconciliation_scope()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             PERFORM 1
               FROM public.reconciliations
              WHERE workspace_id = NEW.workspace_id
                AND id = NEW.reconciliation_id
              FOR UPDATE;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER statement_lines_lock_reconciliation_scope
         BEFORE INSERT OR UPDATE OF reconciliation_id ON statement_lines
         FOR EACH ROW EXECUTE FUNCTION lock_statement_line_reconciliation_scope()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_staged_statement_commit_linkage()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             envelope_target TEXT;
             envelope_financial_account_id UUID;
             reconciliation_financial_account_id UUID;
         BEGIN
             IF NEW.commit_state = 'statement_line_committed' THEN
                 -- Lock the reconciliation before validating scope. A concurrent repoint either
                 -- commits first and is re-read here, or waits until this terminal linkage commit
                 -- becomes visible to the reconciliation freeze trigger.
                 SELECT financial_account_id
                   INTO reconciliation_financial_account_id
                   FROM public.reconciliations
                  WHERE workspace_id = NEW.workspace_id
                    AND id = NEW.committed_reconciliation_id
                  FOR UPDATE;

                 -- Scope rows are locked in the canonical child-edge order used after the
                 -- bridge's financial-account scope token: reconciliation, then envelope.
                 -- This is revalidated after both locks so a committed concurrent correction
                 -- cannot be masked by a stale pre-lock read.
                 SELECT target_kind, financial_account_id
                   INTO envelope_target, envelope_financial_account_id
                   FROM public.ingestion_envelopes
                  WHERE workspace_id = NEW.workspace_id
                    AND id = NEW.envelope_id
                  FOR UPDATE;

                 IF envelope_target IS DISTINCT FROM 'reconciliation_statement_candidate'
                    OR envelope_financial_account_id IS NULL
                    OR reconciliation_financial_account_id IS NULL
                    OR envelope_financial_account_id IS DISTINCT FROM reconciliation_financial_account_id THEN
                     RAISE EXCEPTION 'incoherent_staged_statement_commit_scope';
                 END IF;

                 IF NEW.committed_journal_id IS NOT NULL
                    OR NEW.committed_journal_status IS NOT NULL
                    OR NEW.committed_entry_number IS NOT NULL
                    OR NEW.committed_statement_line_id IS NULL
                    OR NEW.committed_reconciliation_id IS NULL
                    OR NEW.extraction_id IS NULL
                    OR NEW.external_line_id IS NULL
                    OR NEW.confidence IS NULL
                    OR NEW.commit_idempotency_key IS NULL
                    OR NEW.commit_applied_at IS NULL
                    OR NEW.commit_source IS DISTINCT FROM 'staged_bridge'
                    OR NEW.commit_failure_reason IS NOT NULL THEN
                     RAISE EXCEPTION 'incoherent_staged_statement_commit_linkage';
                 END IF;

                 PERFORM public.assert_staged_statement_line_linkage_truthful(
                     NEW.workspace_id,
                     NEW.extraction_id,
                     NEW.external_line_id,
                     NEW.transaction_date,
                     NEW.description,
                     NEW.reference,
                     NEW.amount,
                     NEW.confidence,
                     NEW.page,
                     NEW.bbox,
                     NEW.committed_statement_line_id,
                     NEW.committed_reconciliation_id
                 );
             ELSIF NEW.committed_statement_line_id IS NOT NULL
                OR NEW.committed_reconciliation_id IS NOT NULL THEN
                 RAISE EXCEPTION 'incoherent_staged_statement_commit_linkage';
             END IF;

             IF TG_OP = 'UPDATE'
                AND OLD.commit_state = 'statement_line_committed'
                AND NEW.commit_state = 'statement_line_committed' AND (
                    NEW.committed_statement_line_id IS DISTINCT FROM OLD.committed_statement_line_id
                    OR NEW.committed_reconciliation_id IS DISTINCT FROM OLD.committed_reconciliation_id
                    OR NEW.commit_idempotency_key IS DISTINCT FROM OLD.commit_idempotency_key
                    OR NEW.commit_applied_at IS DISTINCT FROM OLD.commit_applied_at
                    OR NEW.commit_source IS DISTINCT FROM OLD.commit_source
                ) THEN
                 RAISE EXCEPTION 'terminal staged statement-line linkage is immutable';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;


    db::query!(
        tx,
        "DO $$
         BEGIN
             IF EXISTS (
                 SELECT 1
                   FROM public.ingestion_items item
                   JOIN public.ingestion_envelopes envelope
                     ON envelope.workspace_id = item.workspace_id
                    AND envelope.id = item.envelope_id
                   JOIN public.reconciliations reconciliation
                     ON reconciliation.workspace_id = item.workspace_id
                    AND reconciliation.id = item.committed_reconciliation_id
                  WHERE item.commit_state = 'statement_line_committed'
                    AND envelope.financial_account_id IS DISTINCT FROM reconciliation.financial_account_id
             ) THEN
                 RAISE EXCEPTION 'existing staged statement linkage has divergent financial-account scope';
             END IF;
         END $$"
    )
    .statement()
    .await?;

    Ok(())
}
