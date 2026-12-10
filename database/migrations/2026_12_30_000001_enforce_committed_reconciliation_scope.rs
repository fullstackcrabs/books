use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE FUNCTION enforce_committed_reconciliation_scope()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF NEW.financial_account_id IS DISTINCT FROM OLD.financial_account_id
                AND EXISTS (
                    SELECT 1
                      FROM public.ingestion_items item
                     WHERE item.workspace_id = OLD.workspace_id
                       AND item.committed_reconciliation_id = OLD.id
                       AND item.commit_state = 'statement_line_committed'
                ) THEN
                 RAISE EXCEPTION 'committed reconciliation financial-account scope is immutable';
             END IF;

             IF (NEW.statement_start_date IS DISTINCT FROM OLD.statement_start_date
                 OR NEW.statement_end_date IS DISTINCT FROM OLD.statement_end_date)
                AND EXISTS (
                    SELECT 1
                      FROM public.ingestion_items item
                      JOIN public.statement_lines line
                        ON line.workspace_id = item.workspace_id
                       AND line.id = item.committed_statement_line_id
                     WHERE item.workspace_id = OLD.workspace_id
                       AND item.committed_reconciliation_id = OLD.id
                       AND item.commit_state = 'statement_line_committed'
                       AND (
                           line.transaction_date < NEW.statement_start_date
                           OR line.transaction_date > NEW.statement_end_date
                       )
                ) THEN
                 RAISE EXCEPTION 'committed statement lines must remain inside the reconciliation statement period';
             END IF;

             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER reconciliations_committed_scope
         BEFORE UPDATE ON reconciliations
         FOR EACH ROW EXECUTE FUNCTION enforce_committed_reconciliation_scope()"
    )
    .statement()
    .await?;

    Ok(())
}
