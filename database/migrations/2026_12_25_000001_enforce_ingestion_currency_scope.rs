use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION books_ingestion_scope_currency(
            p_workspace_id UUID,
            p_financial_account_id UUID
        ) RETURNS text
        STABLE
        SET search_path = public
        AS $$
        DECLARE
            scope_currency TEXT;
        BEGIN
            IF p_financial_account_id IS NOT NULL THEN
                SELECT currency_code
                  INTO scope_currency
                  FROM public.financial_accounts
                 WHERE workspace_id = p_workspace_id
                   AND id = p_financial_account_id;
            ELSE
                SELECT functional_currency
                  INTO scope_currency
                  FROM public.workspaces
                 WHERE id = p_workspace_id;
            END IF;

            IF scope_currency IS NULL THEN
                RAISE EXCEPTION 'missing_ingestion_currency_scope';
            END IF;
            RETURN scope_currency;
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    // Lock-order protocol: scope mutations lock the parent scope and then item rows in
    // canonical UUID order. Item inserts lock the parent because no committed prior row
    // version exists for those scans to serialize against. Item updates only validate:
    // locking the parent after service or direct-SQL code locks the item would invert the
    // established envelope-to-item order and can deadlock.
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION assert_ingestion_item_currency_scope(
            p_workspace_id UUID,
            p_envelope_id UUID,
            p_currency_code TEXT,
            p_lock_scope BOOLEAN
        ) RETURNS void
        VOLATILE
        SET search_path = public
        AS $$
        DECLARE
            envelope_financial_account UUID;
            expected_currency TEXT;
        BEGIN
            IF p_lock_scope THEN
                SELECT financial_account_id
                  INTO envelope_financial_account
                  FROM public.ingestion_envelopes
                 WHERE workspace_id = p_workspace_id
                   AND id = p_envelope_id
                 FOR NO KEY UPDATE;
            ELSE
                SELECT financial_account_id
                  INTO envelope_financial_account
                  FROM public.ingestion_envelopes
                 WHERE workspace_id = p_workspace_id
                   AND id = p_envelope_id;
            END IF;

            IF NOT FOUND THEN
                RETURN;
            END IF;

            IF p_lock_scope THEN
                IF envelope_financial_account IS NOT NULL THEN
                    PERFORM 1
                      FROM public.financial_accounts
                     WHERE workspace_id = p_workspace_id
                       AND id = envelope_financial_account
                     FOR NO KEY UPDATE;
                ELSE
                    PERFORM 1
                      FROM public.workspaces
                     WHERE id = p_workspace_id
                     FOR NO KEY UPDATE;
                END IF;
            END IF;

            expected_currency := public.books_ingestion_scope_currency(p_workspace_id, envelope_financial_account);
            IF p_currency_code IS DISTINCT FROM expected_currency THEN
                RAISE EXCEPTION 'ingestion_item_currency_scope_mismatch';
            END IF;
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_ingestion_item_currency_scope()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             PERFORM public.assert_ingestion_item_currency_scope(NEW.workspace_id, NEW.envelope_id, NEW.currency_code, TG_OP = 'INSERT');
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_items_currency_scope
         BEFORE INSERT OR UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_item_currency_scope()"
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
                     SELECT item.id, item.currency_code
                       FROM public.ingestion_items item
                      WHERE item.workspace_id = NEW.workspace_id
                        AND item.envelope_id = NEW.id
                      ORDER BY item.id
                      FOR NO KEY UPDATE OF item
                 LOOP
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
        "CREATE TRIGGER ingestion_envelopes_currency_scope
         BEFORE UPDATE ON ingestion_envelopes
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_envelope_currency_scope()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_financial_account_ingestion_currency_scope()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             locked_item RECORD;
         BEGIN
             IF NEW.currency_code IS DISTINCT FROM OLD.currency_code THEN
                 FOR locked_item IN
                     SELECT item.id, item.currency_code
                       FROM public.ingestion_envelopes envelope
                       JOIN public.ingestion_items item
                         ON item.workspace_id = envelope.workspace_id
                        AND item.envelope_id = envelope.id
                      WHERE envelope.workspace_id = NEW.workspace_id
                        AND envelope.financial_account_id = NEW.id
                      ORDER BY item.id
                      FOR NO KEY UPDATE OF item
                 LOOP
                     IF locked_item.currency_code IS DISTINCT FROM NEW.currency_code THEN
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
        "CREATE TRIGGER financial_accounts_ingestion_currency_scope
         BEFORE UPDATE ON financial_accounts
         FOR EACH ROW EXECUTE FUNCTION enforce_financial_account_ingestion_currency_scope()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION enforce_workspace_ingestion_currency_scope()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             locked_item RECORD;
         BEGIN
             IF NEW.functional_currency IS DISTINCT FROM OLD.functional_currency THEN
                 FOR locked_item IN
                     SELECT item.id, item.currency_code
                       FROM public.ingestion_envelopes envelope
                       JOIN public.ingestion_items item
                         ON item.workspace_id = envelope.workspace_id
                        AND item.envelope_id = envelope.id
                      WHERE envelope.workspace_id = NEW.id
                        AND envelope.financial_account_id IS NULL
                      ORDER BY item.id
                      FOR NO KEY UPDATE OF item
                 LOOP
                     IF locked_item.currency_code IS DISTINCT FROM NEW.functional_currency THEN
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
        "CREATE TRIGGER workspaces_ingestion_currency_scope
         BEFORE UPDATE ON workspaces
         FOR EACH ROW EXECUTE FUNCTION enforce_workspace_ingestion_currency_scope()"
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
                  WHERE item.currency_code IS DISTINCT FROM public.books_ingestion_scope_currency(
                      item.workspace_id,
                      envelope.financial_account_id
                  )
             ) THEN
                 RAISE EXCEPTION 'existing_ingestion_currency_scope_mismatch';
             END IF;
         END $$"
    )
    .statement()
    .await?;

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
                     OR (OLD.commit_state = 'journal_draft_committed' AND NEW.commit_state = 'journal_post_committed')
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

    Ok(())
}
