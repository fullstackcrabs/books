use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE FUNCTION assert_committed_journal_linkage_truthful(
            p_workspace_id UUID,
            p_journal_id UUID,
            p_status TEXT,
            p_entry_number TEXT
        ) RETURNS void
        VOLATILE
        SET search_path = public
        AS $$
        DECLARE
            actual_status TEXT;
            actual_entry_number TEXT;
        BEGIN
            SELECT status, entry_number
              INTO actual_status, actual_entry_number
              FROM public.journal_headers
             WHERE workspace_id = p_workspace_id
               AND id = p_journal_id;

            IF NOT FOUND
               OR actual_status IS DISTINCT FROM p_status
               OR actual_entry_number IS DISTINCT FROM p_entry_number THEN
                RAISE EXCEPTION 'untruthful_committed_journal_linkage';
            END IF;
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION assert_committed_statement_linkage_truthful(
            p_workspace_id UUID,
            p_statement_line_id UUID,
            p_reconciliation_id UUID
        ) RETURNS void
        VOLATILE
        SET search_path = public
        AS $$
        DECLARE
            actual_reconciliation_id UUID;
        BEGIN
            SELECT reconciliation_id
              INTO actual_reconciliation_id
              FROM public.statement_lines
             WHERE workspace_id = p_workspace_id
               AND id = p_statement_line_id;

            IF NOT FOUND OR actual_reconciliation_id IS DISTINCT FROM p_reconciliation_id THEN
                RAISE EXCEPTION 'untruthful_committed_statement_line_linkage';
            END IF;
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_item_commit_linkage_coherence()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             envelope_target TEXT;
         BEGIN
             SELECT target_kind
               INTO envelope_target
               FROM public.ingestion_envelopes
              WHERE workspace_id = NEW.workspace_id
                AND id = NEW.envelope_id;

             IF NEW.committed_journal_id IS NULL AND (
                 NEW.committed_journal_status IS NOT NULL OR NEW.committed_entry_number IS NOT NULL
             ) THEN
                 RAISE EXCEPTION 'incoherent_ingestion_commit_linkage';
             END IF;

             IF NEW.committed_journal_id IS NOT NULL THEN
                 PERFORM public.assert_committed_journal_linkage_truthful(
                     NEW.workspace_id,
                     NEW.committed_journal_id,
                     NEW.committed_journal_status,
                     NEW.committed_entry_number
                 );
             END IF;

             IF (NEW.committed_statement_line_id IS NULL) <> (NEW.committed_reconciliation_id IS NULL) THEN
                 RAISE EXCEPTION 'incoherent_ingestion_commit_linkage';
             END IF;

             IF NEW.committed_statement_line_id IS NOT NULL THEN
                 PERFORM public.assert_committed_statement_linkage_truthful(
                     NEW.workspace_id,
                     NEW.committed_statement_line_id,
                     NEW.committed_reconciliation_id
                 );
             END IF;

             IF NEW.commit_state IN ('journal_draft_committed', 'journal_post_committed') THEN
                 IF envelope_target IS DISTINCT FROM 'ledger_transaction_candidate'
                    OR NEW.committed_journal_id IS NULL
                    OR NEW.committed_journal_status IS NULL
                    OR NEW.committed_entry_number IS NULL
                    OR NEW.committed_statement_line_id IS NOT NULL
                    OR NEW.committed_reconciliation_id IS NOT NULL
                    OR NEW.commit_failure_reason IS NOT NULL
                    OR NEW.commit_applied_at IS NULL
                    OR NEW.commit_source IS NULL THEN
                     RAISE EXCEPTION 'incoherent_ingestion_commit_linkage';
                 END IF;
                 IF NEW.commit_state = 'journal_draft_committed' AND NEW.committed_journal_status <> 'draft' THEN
                     RAISE EXCEPTION 'incoherent_ingestion_commit_linkage';
                 END IF;
                 IF NEW.commit_state = 'journal_post_committed'
                    AND NEW.committed_journal_status NOT IN ('posted', 'void') THEN
                     RAISE EXCEPTION 'incoherent_ingestion_commit_linkage';
                 END IF;
             ELSIF NEW.commit_state = 'statement_line_committed' THEN
                 IF envelope_target IS DISTINCT FROM 'reconciliation_statement_candidate'
                    OR NEW.committed_journal_id IS NOT NULL
                    OR NEW.committed_journal_status IS NOT NULL
                    OR NEW.committed_entry_number IS NOT NULL
                    OR NEW.committed_statement_line_id IS NULL
                    OR NEW.committed_reconciliation_id IS NULL
                    OR NEW.commit_failure_reason IS NOT NULL
                    OR NEW.commit_applied_at IS NULL
                    OR NEW.commit_source IS NULL THEN
                     RAISE EXCEPTION 'incoherent_ingestion_commit_linkage';
                 END IF;
             ELSIF NEW.commit_state = 'commit_failed' THEN
                 IF NEW.committed_journal_id IS NOT NULL
                    OR NEW.committed_journal_status IS NOT NULL
                    OR NEW.committed_entry_number IS NOT NULL
                    OR NEW.committed_statement_line_id IS NOT NULL
                    OR NEW.committed_reconciliation_id IS NOT NULL
                    OR NEW.commit_failure_reason IS NULL
                    OR NEW.commit_applied_at IS NOT NULL THEN
                     RAISE EXCEPTION 'incoherent_ingestion_commit_linkage';
                 END IF;
             ELSE
                 IF NEW.committed_journal_id IS NOT NULL
                    OR NEW.committed_journal_status IS NOT NULL
                    OR NEW.committed_entry_number IS NOT NULL
                    OR NEW.committed_statement_line_id IS NOT NULL
                    OR NEW.committed_reconciliation_id IS NOT NULL
                    OR NEW.commit_applied_at IS NOT NULL THEN
                     RAISE EXCEPTION 'incoherent_ingestion_commit_linkage';
                 END IF;
             END IF;

             IF TG_OP = 'UPDATE' THEN
                 IF OLD.commit_state = 'journal_post_committed'
                    AND NEW.commit_state = 'journal_post_committed' THEN
                     IF NEW.committed_journal_id IS DISTINCT FROM OLD.committed_journal_id
                        OR NEW.committed_entry_number IS DISTINCT FROM OLD.committed_entry_number
                        OR NEW.commit_idempotency_key IS DISTINCT FROM OLD.commit_idempotency_key
                        OR NEW.commit_applied_at IS DISTINCT FROM OLD.commit_applied_at
                        OR NEW.commit_source IS DISTINCT FROM OLD.commit_source THEN
                         RAISE EXCEPTION 'terminal ingestion journal linkage is immutable';
                     END IF;
                     IF NEW.committed_journal_status IS DISTINCT FROM OLD.committed_journal_status
                        AND NOT (
                            OLD.committed_journal_status = 'posted'
                            AND NEW.committed_journal_status = 'void'
                        ) THEN
                         RAISE EXCEPTION 'terminal ingestion journal status can only follow posting to void';
                     END IF;
                 END IF;

                 IF OLD.commit_state = 'journal_draft_committed' THEN
                     IF NEW.commit_state = 'journal_draft_committed' AND (
                         NEW.committed_journal_id IS DISTINCT FROM OLD.committed_journal_id
                         OR NEW.committed_journal_status IS DISTINCT FROM OLD.committed_journal_status
                         OR NEW.committed_entry_number IS DISTINCT FROM OLD.committed_entry_number
                         OR NEW.commit_idempotency_key IS DISTINCT FROM OLD.commit_idempotency_key
                         OR NEW.commit_applied_at IS DISTINCT FROM OLD.commit_applied_at
                         OR NEW.commit_source IS DISTINCT FROM OLD.commit_source
                     ) THEN
                         RAISE EXCEPTION 'committed draft ingestion journal linkage is immutable';
                     END IF;
                     IF NEW.commit_state = 'journal_post_committed' AND (
                         NEW.committed_journal_id IS DISTINCT FROM OLD.committed_journal_id
                         OR NEW.committed_entry_number IS DISTINCT FROM OLD.committed_entry_number
                         OR NEW.commit_idempotency_key IS DISTINCT FROM OLD.commit_idempotency_key
                         OR NEW.commit_source IS DISTINCT FROM OLD.commit_source
                     ) THEN
                         RAISE EXCEPTION 'draft posting cannot re-target ingestion journal linkage';
                     END IF;
                 END IF;

                 IF OLD.commit_state = 'statement_line_committed'
                    AND NEW.commit_state = 'statement_line_committed' AND (
                     NEW.committed_statement_line_id IS DISTINCT FROM OLD.committed_statement_line_id
                     OR NEW.committed_reconciliation_id IS DISTINCT FROM OLD.committed_reconciliation_id
                     OR NEW.commit_idempotency_key IS DISTINCT FROM OLD.commit_idempotency_key
                     OR NEW.commit_applied_at IS DISTINCT FROM OLD.commit_applied_at
                     OR NEW.commit_source IS DISTINCT FROM OLD.commit_source
                 ) THEN
                     RAISE EXCEPTION 'terminal ingestion statement-line linkage is immutable';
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
        "CREATE TRIGGER ingestion_items_commit_linkage_coherence
         BEFORE INSERT OR UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_item_commit_linkage_coherence()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION assert_live_journal_commit_linkage()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             live_status TEXT;
             live_entry_number TEXT;
         BEGIN
             SELECT status, entry_number
               INTO live_status, live_entry_number
               FROM public.journal_headers
              WHERE workspace_id = NEW.workspace_id
                AND id = NEW.id;

             IF EXISTS(
                 SELECT 1
                   FROM public.ingestion_items item
                  WHERE item.workspace_id = NEW.workspace_id
                    AND item.committed_journal_id = NEW.id
                    AND (
                        item.committed_journal_status IS DISTINCT FROM live_status
                        OR item.committed_entry_number IS DISTINCT FROM live_entry_number
                    )
             ) THEN
                 RAISE EXCEPTION 'untruthful_committed_journal_linkage';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER journal_headers_live_ingestion_commit_linkage
         AFTER UPDATE ON journal_headers
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION assert_live_journal_commit_linkage()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION assert_live_statement_commit_linkage()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             live_reconciliation_id UUID;
         BEGIN
             SELECT reconciliation_id
               INTO live_reconciliation_id
               FROM public.statement_lines
              WHERE workspace_id = NEW.workspace_id
                AND id = NEW.id;

             IF EXISTS(
                 SELECT 1
                   FROM public.ingestion_items item
                  WHERE item.workspace_id = NEW.workspace_id
                    AND item.committed_statement_line_id = NEW.id
                    AND item.committed_reconciliation_id IS DISTINCT FROM live_reconciliation_id
             ) THEN
                 RAISE EXCEPTION 'untruthful_committed_statement_line_linkage';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER statement_lines_live_ingestion_commit_linkage
         AFTER UPDATE ON statement_lines
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW EXECUTE FUNCTION assert_live_statement_commit_linkage()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION assert_committed_journal_unlink_truthful()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF OLD.committed_journal_id IS NOT NULL
                AND NEW.committed_journal_id IS DISTINCT FROM OLD.committed_journal_id
                AND EXISTS(
                    SELECT 1
                      FROM public.journal_headers journal
                     WHERE journal.workspace_id = OLD.workspace_id
                       AND journal.id = OLD.committed_journal_id
                ) THEN
                 RAISE EXCEPTION 'committed_journal_linkage_unlink_requires_journal_deletion';
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER ingestion_items_committed_journal_unlink_truth
         AFTER UPDATE ON ingestion_items
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW
         WHEN (OLD.committed_journal_id IS NOT NULL AND NEW.committed_journal_id IS DISTINCT FROM OLD.committed_journal_id)
         EXECUTE FUNCTION assert_committed_journal_unlink_truthful()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_ingestion_envelope_currency_scope()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             expected_currency TEXT;
             locked_item RECORD;
         BEGIN
             IF NEW.financial_account_id IS DISTINCT FROM OLD.financial_account_id THEN
                 IF NEW.financial_account_id IS NOT NULL THEN
                     PERFORM 1
                       FROM public.financial_accounts
                      WHERE workspace_id = NEW.workspace_id
                        AND id = NEW.financial_account_id
                      FOR NO KEY UPDATE;
                     IF NOT FOUND THEN
                         RETURN NEW;
                     END IF;
                 ELSE
                     PERFORM 1
                       FROM public.workspaces
                      WHERE id = NEW.workspace_id
                      FOR NO KEY UPDATE;
                 END IF;
                 expected_currency := public.books_ingestion_scope_currency(NEW.workspace_id, NEW.financial_account_id);
                 FOR locked_item IN
                     SELECT item.id, item.currency_code, item.review_state, item.commit_state
                       FROM public.ingestion_items item
                      WHERE item.workspace_id = NEW.workspace_id
                        AND item.envelope_id = NEW.id
                      ORDER BY item.id
                      FOR NO KEY UPDATE OF item
                 LOOP
                     IF locked_item.review_state = 'proposal_open'
                        OR locked_item.commit_state IN (
                            'commit_in_progress', 'journal_draft_committed', 'journal_post_committed', 'statement_line_committed'
                        ) THEN
                         RAISE EXCEPTION 'ingestion_envelope_account_scope_committed_frozen';
                     END IF;
                     IF locked_item.currency_code IS DISTINCT FROM expected_currency THEN
                         RAISE EXCEPTION 'ingestion_item_currency_scope_mismatch';
                     END IF;
                 END LOOP;
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION sync_ingestion_envelope_dedupe_scope()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             locked_item RECORD;
             expected_hash TEXT;
         BEGIN
             IF NEW.financial_account_id IS DISTINCT FROM OLD.financial_account_id THEN
                 FOR locked_item IN
                     SELECT item.id, item.transaction_date, item.amount, item.direction,
                            item.description_normalized, item.strong_reference, item.dedupe_hash
                       FROM public.ingestion_items item
                      WHERE item.workspace_id = NEW.workspace_id
                        AND item.envelope_id = NEW.id
                      ORDER BY item.id
                      FOR NO KEY UPDATE OF item
                 LOOP
                     expected_hash := public.books_ingestion_item_dedupe_sha256(
                         NEW.workspace_id,
                         NEW.target_kind,
                         NEW.financial_account_id,
                         locked_item.transaction_date,
                         locked_item.amount,
                         locked_item.direction,
                         locked_item.description_normalized,
                         locked_item.strong_reference
                     );
                     IF locked_item.dedupe_hash IS DISTINCT FROM expected_hash THEN
                         UPDATE public.ingestion_items
                            SET dedupe_hash = expected_hash,
                                version = version + 1,
                                updated_at = now()
                          WHERE workspace_id = NEW.workspace_id
                            AND id = locked_item.id;
                     END IF;
                 END LOOP;
             END IF;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_envelopes_dedupe_scope_sync
         AFTER UPDATE ON ingestion_envelopes
         FOR EACH ROW EXECUTE FUNCTION sync_ingestion_envelope_dedupe_scope()"
    )
    .statement()
    .await?;

    // Draft deletion is the one controlled unwind of a nonterminal staged commit: the
    // draft is removed before posting, so the ingestion row returns to pre-commit truth.
    // It is not a rewind of terminal posting evidence.
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_ingestion_item_commit_readiness()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF TG_OP = 'INSERT' THEN
                 IF NEW.commit_state <> 'not_ready' THEN
                     RAISE EXCEPTION 'initial ingestion item commit state must be not_ready';
                 END IF;
                 RETURN NEW;
             END IF;

             IF NEW.commit_state IS DISTINCT FROM OLD.commit_state THEN
                 IF NOT (
                     (OLD.commit_state = 'not_ready' AND NEW.commit_state IN ('ready_to_commit', 'commit_not_applicable'))
                     OR (OLD.commit_state = 'ready_to_commit' AND NEW.commit_state IN ('commit_in_progress', 'not_ready', 'commit_not_applicable'))
                     OR (OLD.commit_state = 'commit_in_progress' AND NEW.commit_state IN (
                         'journal_draft_committed', 'journal_post_committed', 'statement_line_committed', 'commit_failed'
                     ))
                     OR (OLD.commit_state = 'commit_failed' AND NEW.commit_state IN ('commit_in_progress', 'not_ready'))
                     OR (OLD.commit_state = 'commit_not_applicable' AND NEW.commit_state = 'not_ready')
                     OR (OLD.commit_state = 'journal_draft_committed' AND NEW.commit_state IN ('journal_post_committed', 'not_ready'))
                 ) THEN
                     RAISE EXCEPTION 'invalid ingestion item commit state transition from % to %', OLD.commit_state, NEW.commit_state;
                 END IF;

                 IF NEW.commit_state IN ('ready_to_commit', 'commit_in_progress') THEN
                     PERFORM public.assert_ingestion_item_currency_scope(NEW.workspace_id, NEW.envelope_id, NEW.currency_code, false);
                     IF NEW.ingestion_state <> 'normalized' THEN
                         RAISE EXCEPTION 'only normalized ingestion rows can become ready to commit or enter commit';
                     END IF;
                     PERFORM public.assert_ingestion_statement_evidence_complete(NEW.workspace_id, NEW.envelope_id);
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
        "DO $$
         BEGIN
             IF EXISTS(
                 SELECT 1
                   FROM public.ingestion_items item
                   JOIN public.ingestion_envelopes envelope
                     ON envelope.workspace_id = item.workspace_id
                    AND envelope.id = item.envelope_id
                  WHERE (item.commit_state IN ('journal_draft_committed', 'journal_post_committed') AND (
                        envelope.target_kind <> 'ledger_transaction_candidate'
                        OR item.committed_journal_id IS NULL
                        OR item.committed_journal_status IS NULL
                        OR item.committed_entry_number IS NULL
                        OR item.committed_statement_line_id IS NOT NULL
                        OR item.committed_reconciliation_id IS NOT NULL
                        OR item.commit_failure_reason IS NOT NULL
                        OR item.commit_applied_at IS NULL
                        OR item.commit_source IS NULL
                        OR (item.commit_state = 'journal_draft_committed' AND item.committed_journal_status <> 'draft')
                        OR (item.commit_state = 'journal_post_committed' AND item.committed_journal_status NOT IN ('posted', 'void'))
                    ))
                    OR (item.commit_state = 'statement_line_committed' AND (
                        envelope.target_kind <> 'reconciliation_statement_candidate'
                        OR item.committed_journal_id IS NOT NULL
                        OR item.committed_journal_status IS NOT NULL
                        OR item.committed_entry_number IS NOT NULL
                        OR item.committed_statement_line_id IS NULL
                        OR item.committed_reconciliation_id IS NULL
                        OR item.commit_failure_reason IS NOT NULL
                        OR item.commit_applied_at IS NULL
                        OR item.commit_source IS NULL
                    ))
                    OR (item.commit_state = 'commit_failed' AND (
                        item.committed_journal_id IS NOT NULL
                        OR item.committed_journal_status IS NOT NULL
                        OR item.committed_entry_number IS NOT NULL
                        OR item.committed_statement_line_id IS NOT NULL
                        OR item.committed_reconciliation_id IS NOT NULL
                        OR item.commit_failure_reason IS NULL
                        OR item.commit_applied_at IS NOT NULL
                    ))
                    OR (item.commit_state NOT IN (
                        'journal_draft_committed', 'journal_post_committed', 'statement_line_committed', 'commit_failed'
                    ) AND (
                        item.committed_journal_id IS NOT NULL
                        OR item.committed_journal_status IS NOT NULL
                        OR item.committed_entry_number IS NOT NULL
                        OR item.committed_statement_line_id IS NOT NULL
                        OR item.committed_reconciliation_id IS NOT NULL
                        OR item.commit_applied_at IS NOT NULL
                    ))
             ) THEN
                 RAISE EXCEPTION 'existing_incoherent_ingestion_commit_linkage';
             END IF;

             IF EXISTS(
                 SELECT 1
                   FROM public.ingestion_items item
                   JOIN public.journal_headers journal
                     ON journal.workspace_id = item.workspace_id
                    AND journal.id = item.committed_journal_id
                  WHERE item.committed_journal_status IS DISTINCT FROM journal.status
                     OR item.committed_entry_number IS DISTINCT FROM journal.entry_number
             ) THEN
                 RAISE EXCEPTION 'existing_untruthful_ingestion_journal_linkage';
             END IF;

             IF EXISTS(
                 SELECT 1
                   FROM public.ingestion_items item
                   JOIN public.statement_lines line
                     ON line.workspace_id = item.workspace_id
                    AND line.id = item.committed_statement_line_id
                  WHERE item.committed_reconciliation_id IS DISTINCT FROM line.reconciliation_id
             ) THEN
                 RAISE EXCEPTION 'existing_untruthful_ingestion_statement_linkage';
             END IF;
         END $$"
    )
    .statement()
    .await?;

    Ok(())
}
