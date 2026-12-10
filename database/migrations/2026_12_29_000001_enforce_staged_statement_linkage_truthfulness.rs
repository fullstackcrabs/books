use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // PostgreSQL trim()/btrim() do not implement Rust's Unicode whitespace semantics.
    // Statement-line descriptions are canonicalized with Rust str::trim before storage.
    db::query!(
        tx,
        "CREATE FUNCTION books_staged_statement_trim_text(p_value TEXT) RETURNS TEXT
         IMMUTABLE
         SET search_path = public
         AS $$
         DECLARE
             value TEXT := p_value;
             whitespace TEXT[] := ARRAY[
                 chr(9), chr(10), chr(11), chr(12), chr(13), chr(32), chr(133), chr(160),
                 chr(5760), chr(8192), chr(8193), chr(8194), chr(8195), chr(8196), chr(8197),
                 chr(8198), chr(8199), chr(8200), chr(8201), chr(8202), chr(8232), chr(8233),
                 chr(8239), chr(8287), chr(12288)
             ];
         BEGIN
             WHILE value <> '' AND left(value, 1) = ANY(whitespace) LOOP
                 value := substr(value, 2);
             END LOOP;
             WHILE value <> '' AND right(value, 1) = ANY(whitespace) LOOP
                 value := substr(value, 1, length(value) - 1);
             END LOOP;
             RETURN value;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION assert_staged_statement_line_linkage_truthful(
            p_workspace_id UUID,
            p_extraction_id UUID,
            p_external_line_id TEXT,
            p_transaction_date DATE,
            p_description TEXT,
            p_reference TEXT,
            p_amount NUMERIC,
            p_confidence NUMERIC,
            p_page INTEGER,
            p_bbox JSONB,
            p_statement_line_id UUID,
            p_reconciliation_id UUID
        ) RETURNS void
        VOLATILE
        SET search_path = public
        AS $$
        DECLARE
            actual RECORD;
        BEGIN
            SELECT reconciliation_id, extraction_id, external_id, transaction_date, description,
                   reference, amount, confidence, page, bbox
              INTO actual
              FROM public.statement_lines
             WHERE workspace_id = p_workspace_id
               AND id = p_statement_line_id;

            IF NOT FOUND
               OR actual.reconciliation_id IS DISTINCT FROM p_reconciliation_id
               OR actual.extraction_id IS DISTINCT FROM p_extraction_id
               OR actual.external_id IS DISTINCT FROM p_external_line_id
               OR actual.transaction_date IS DISTINCT FROM p_transaction_date
               OR actual.description IS DISTINCT FROM public.books_staged_statement_trim_text(p_description)
               OR actual.reference IS DISTINCT FROM p_reference
               OR actual.amount IS DISTINCT FROM p_amount
               OR actual.confidence IS DISTINCT FROM p_confidence
               OR actual.page IS DISTINCT FROM p_page
               OR actual.bbox IS DISTINCT FROM p_bbox THEN
                RAISE EXCEPTION 'untruthful_staged_statement_line_linkage';
            END IF;
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_staged_statement_commit_linkage()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             envelope_target TEXT;
         BEGIN
             IF NEW.commit_state = 'statement_line_committed' THEN
                 SELECT target_kind
                   INTO envelope_target
                   FROM public.ingestion_envelopes
                  WHERE workspace_id = NEW.workspace_id
                    AND id = NEW.envelope_id;

                 IF envelope_target IS DISTINCT FROM 'reconciliation_statement_candidate'
                    OR NEW.committed_journal_id IS NOT NULL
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
        "CREATE TRIGGER ingestion_items_staged_statement_commit_linkage
         BEFORE INSERT OR UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_staged_statement_commit_linkage()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION assert_live_staged_statement_line_linkage()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             linked_item RECORD;
         BEGIN
             FOR linked_item IN
                 SELECT item.extraction_id, item.external_line_id, item.transaction_date,
                        item.description, item.reference, item.amount, item.confidence,
                        item.page, item.bbox, item.committed_statement_line_id,
                        item.committed_reconciliation_id
                   FROM public.ingestion_items item
                  WHERE item.workspace_id = NEW.workspace_id
                    AND item.committed_statement_line_id = NEW.id
             LOOP
                 PERFORM public.assert_staged_statement_line_linkage_truthful(
                     NEW.workspace_id,
                     linked_item.extraction_id,
                     linked_item.external_line_id,
                     linked_item.transaction_date,
                     linked_item.description,
                     linked_item.reference,
                     linked_item.amount,
                     linked_item.confidence,
                     linked_item.page,
                     linked_item.bbox,
                     linked_item.committed_statement_line_id,
                     linked_item.committed_reconciliation_id
                 );
             END LOOP;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE CONSTRAINT TRIGGER statement_lines_live_staged_commit_linkage
         AFTER UPDATE ON statement_lines
         DEFERRABLE INITIALLY DEFERRED
         FOR EACH ROW
         WHEN (
             OLD.reconciliation_id IS DISTINCT FROM NEW.reconciliation_id
             OR OLD.extraction_id IS DISTINCT FROM NEW.extraction_id
             OR OLD.external_id IS DISTINCT FROM NEW.external_id
             OR OLD.transaction_date IS DISTINCT FROM NEW.transaction_date
             OR OLD.description IS DISTINCT FROM NEW.description
             OR OLD.reference IS DISTINCT FROM NEW.reference
             OR OLD.amount IS DISTINCT FROM NEW.amount
             OR OLD.confidence IS DISTINCT FROM NEW.confidence
             OR OLD.page IS DISTINCT FROM NEW.page
             OR OLD.bbox IS DISTINCT FROM NEW.bbox
         )
         EXECUTE FUNCTION assert_live_staged_statement_line_linkage()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DO $$
         DECLARE
             item RECORD;
         BEGIN
             FOR item IN
                 SELECT ingestion_items.*
                   FROM public.ingestion_items ingestion_items
                  WHERE ingestion_items.commit_state = 'statement_line_committed'
             LOOP
                 PERFORM public.assert_staged_statement_line_linkage_truthful(
                     item.workspace_id,
                     item.extraction_id,
                     item.external_line_id,
                     item.transaction_date,
                     item.description,
                     item.reference,
                     item.amount,
                     item.confidence,
                     item.page,
                     item.bbox,
                     item.committed_statement_line_id,
                     item.committed_reconciliation_id
                 );
             END LOOP;
         END $$"
    )
    .statement()
    .await?;

    Ok(())
}
