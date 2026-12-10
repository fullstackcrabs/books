use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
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
                 END IF;
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    // Evidence validation scans the complete extraction lineage. Running it once per
    // statement instead of once per row preserves the fail-closed invariant without making
    // set-based commit transitions quadratic in the number of rows. Do not filter this by
    // joining transition tables on the mutable primary key; validating any statement that
    // leaves rows in a pre/commit state is the conservative boundary, while the row trigger
    // still constrains the exact state transition.
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION assert_ingestion_item_commit_evidence_for_statement()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             evidence_scope RECORD;
         BEGIN
             FOR evidence_scope IN
                 SELECT DISTINCT workspace_id, envelope_id
                   FROM new_rows
                  WHERE commit_state IN ('ready_to_commit', 'commit_in_progress')
             LOOP
                 PERFORM public.assert_ingestion_statement_evidence_complete(
                     evidence_scope.workspace_id,
                     evidence_scope.envelope_id
                 );
             END LOOP;
             RETURN NULL;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(tx, "DROP TRIGGER IF EXISTS ingestion_items_commit_evidence_statement ON ingestion_items")
        .statement()
        .await?;
    db::query!(
        tx,
        "CREATE TRIGGER ingestion_items_commit_evidence_statement
         AFTER UPDATE ON ingestion_items
         REFERENCING NEW TABLE AS new_rows
         FOR EACH STATEMENT
         EXECUTE FUNCTION assert_ingestion_item_commit_evidence_for_statement()"
    )
    .statement()
    .await?;
    Ok(())
}
