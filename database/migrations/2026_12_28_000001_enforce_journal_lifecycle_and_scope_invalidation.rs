use laravel::db::{self, AnyTransaction};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION assert_committed_journal_linkage_truthful(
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
            actual_posted_at TIMESTAMPTZ;
            actual_posted_by BIGINT;
            actual_voided_at TIMESTAMPTZ;
            actual_voided_by BIGINT;
        BEGIN
            SELECT status, entry_number, posted_at, posted_by, voided_at, voided_by
              INTO actual_status, actual_entry_number, actual_posted_at, actual_posted_by,
                   actual_voided_at, actual_voided_by
              FROM public.journal_headers
             WHERE workspace_id = p_workspace_id
               AND id = p_journal_id;

            IF NOT FOUND
               OR actual_status IS DISTINCT FROM p_status
               OR actual_entry_number IS DISTINCT FROM p_entry_number THEN
                RAISE EXCEPTION 'untruthful_committed_journal_linkage';
            END IF;

            IF (actual_status = 'draft' AND (
                    actual_posted_at IS NOT NULL OR actual_posted_by IS NOT NULL
                    OR actual_voided_at IS NOT NULL OR actual_voided_by IS NOT NULL
                ))
               OR (actual_status = 'posted' AND (
                    actual_posted_at IS NULL OR actual_posted_by IS NULL
                    OR actual_voided_at IS NOT NULL OR actual_voided_by IS NOT NULL
                ))
               OR (actual_status = 'void' AND (
                    actual_posted_at IS NULL OR actual_posted_by IS NULL
                    OR actual_voided_at IS NULL OR actual_voided_by IS NULL
                    OR actual_voided_at < actual_posted_at
                )) THEN
                RAISE EXCEPTION 'untruthful_committed_journal_linkage';
            END IF;
        END;
        $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_journal_status_lifecycle()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF TG_OP = 'INSERT' THEN
                 IF NEW.status <> 'draft'
                    OR NEW.posted_at IS NOT NULL
                    OR NEW.posted_by IS NOT NULL
                    OR NEW.voided_at IS NOT NULL
                    OR NEW.voided_by IS NOT NULL THEN
                     RAISE EXCEPTION 'invalid_initial_journal_lifecycle_state';
                 END IF;
                 RETURN NEW;
             END IF;

             IF NEW.status IS DISTINCT FROM OLD.status
                AND NOT (
                    (OLD.status = 'draft' AND NEW.status = 'posted')
                    OR (OLD.status = 'posted' AND NEW.status = 'void')
                ) THEN
                 RAISE EXCEPTION 'invalid_journal_status_transition';
             END IF;

             IF NEW.status = 'draft' THEN
                 IF NEW.posted_at IS NOT NULL
                    OR NEW.posted_by IS NOT NULL
                    OR NEW.voided_at IS NOT NULL
                    OR NEW.voided_by IS NOT NULL THEN
                     RAISE EXCEPTION 'incoherent_journal_lifecycle_metadata';
                 END IF;
             ELSIF NEW.status = 'posted' THEN
                 IF NEW.posted_at IS NULL
                    OR NEW.posted_by IS NULL
                    OR NEW.voided_at IS NOT NULL
                    OR NEW.voided_by IS NOT NULL THEN
                     RAISE EXCEPTION 'incoherent_journal_lifecycle_metadata';
                 END IF;
             ELSE
                 IF NEW.posted_at IS NULL
                    OR NEW.posted_by IS NULL
                    OR NEW.voided_at IS NULL
                    OR NEW.voided_by IS NULL
                    OR NEW.voided_at < NEW.posted_at THEN
                     RAISE EXCEPTION 'incoherent_journal_lifecycle_metadata';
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
        "CREATE TRIGGER trg_journal_headers_status_lifecycle
         BEFORE INSERT OR UPDATE OF status, posted_at, posted_by, voided_at, voided_by ON journal_headers
         FOR EACH ROW EXECUTE FUNCTION enforce_journal_status_lifecycle()"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE FUNCTION enforce_ingestion_draft_post_linkage_status()
         RETURNS trigger
         SET search_path = public
         AS $$
         BEGIN
             IF OLD.commit_state = 'journal_draft_committed'
                AND NEW.commit_state = 'journal_post_committed'
                AND NEW.committed_journal_status <> 'posted' THEN
                 RAISE EXCEPTION 'draft_post_linkage_requires_posted_journal_status';
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "CREATE TRIGGER ingestion_items_draft_post_linkage_status
         BEFORE UPDATE ON ingestion_items
         FOR EACH ROW EXECUTE FUNCTION enforce_ingestion_draft_post_linkage_status()"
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
                        OR EXISTS(
                            SELECT 1
                              FROM public.proposal_items proposal
                             WHERE proposal.workspace_id = NEW.workspace_id
                               AND proposal.ingestion_item_id = locked_item.id
                               AND proposal.open_status IS NOT NULL
                        )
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

    // Scope correction is lawful only before commit, and it has the same effect as the
    // service path: dedupe scope is recomputed and stale readiness is invalidated atomically.
    db::query!(
        tx,
        "CREATE OR REPLACE FUNCTION sync_ingestion_envelope_dedupe_scope()
         RETURNS trigger
         SET search_path = public
         AS $$
         DECLARE
             locked_item RECORD;
             expected_hash TEXT;
             event_actor_type TEXT;
             event_actor_user_id BIGINT;
             event_correlation_id UUID;
             actor_metadata_source TEXT;
         BEGIN
             IF NEW.financial_account_id IS DISTINCT FROM OLD.financial_account_id THEN
                 event_actor_type := NULLIF(current_setting('app.ingestion_scope_correction_actor_type', true), '');
                 IF event_actor_type IS NULL THEN
                     event_actor_user_id := (NULLIF(current_setting('app.current_user_id', true), ''))::bigint;
                 ELSE
                     event_actor_user_id := (NULLIF(current_setting('app.ingestion_scope_correction_actor_user_id', true), ''))::bigint;
                 END IF;
                 event_correlation_id := COALESCE(
                     (NULLIF(current_setting('app.ingestion_scope_correction_correlation_id', true), ''))::uuid,
                     gen_random_uuid()
                 );
                 actor_metadata_source := CASE
                     WHEN NULLIF(current_setting('app.ingestion_scope_correction_actor_type', true), '') IS NOT NULL
                       OR NULLIF(current_setting('app.ingestion_scope_correction_actor_user_id', true), '') IS NOT NULL
                       OR NULLIF(current_setting('app.ingestion_scope_correction_correlation_id', true), '') IS NOT NULL
                     THEN 'service_scope_correction_guc'
                     ELSE 'tenant_context_fallback'
                 END;
                 IF event_actor_type IS NULL THEN
                     event_actor_type := CASE WHEN event_actor_user_id IS NULL THEN 'system' ELSE 'user' END;
                 END IF;
                 IF event_actor_type = 'user' AND event_actor_user_id IS NULL THEN
                     RAISE EXCEPTION 'ingestion_scope_invalidation_user_event_requires_actor_user_id';
                 END IF;

                 FOR locked_item IN
                     SELECT item.id, item.transaction_date, item.amount, item.direction,
                            item.description_normalized, item.strong_reference, item.dedupe_hash,
                            item.commit_state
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
                     IF locked_item.dedupe_hash IS DISTINCT FROM expected_hash
                        OR locked_item.commit_state = 'ready_to_commit' THEN
                         UPDATE public.ingestion_items
                            SET dedupe_hash = expected_hash,
                                commit_state = CASE
                                    WHEN locked_item.commit_state = 'ready_to_commit' THEN 'not_ready'
                                    ELSE locked_item.commit_state
                                END,
                                version = version + 1,
                                updated_at = now()
                          WHERE workspace_id = NEW.workspace_id
                            AND id = locked_item.id;

                         IF locked_item.commit_state = 'ready_to_commit' THEN
                             INSERT INTO public.ingestion_events (
                                 id, workspace_id, envelope_id, item_id, artifact_id,
                                 actor_type, actor_user_id, axis, event_type,
                                 previous_state, next_state, reason, metadata, correlation_id
                             ) VALUES (
                                 gen_random_uuid(), NEW.workspace_id, NEW.id, locked_item.id, NULL,
                                 event_actor_type, event_actor_user_id, 'commit', 'item.commit_state_changed',
                                 'ready_to_commit', 'not_ready',
                                 'financial account change invalidated commit readiness',
                                 jsonb_build_object(
                                     'origin', 'ingestion_envelope_scope_sync',
                                     'actor_metadata_source', actor_metadata_source,
                                     'previous_financial_account_id', OLD.financial_account_id,
                                     'next_financial_account_id', NEW.financial_account_id
                                 ),
                                 event_correlation_id
                             );
                         END IF;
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
        "ALTER TABLE journal_headers
         DROP CONSTRAINT journal_headers_posted_by_fkey,
         ADD CONSTRAINT journal_headers_posted_by_fkey
             FOREIGN KEY (posted_by) REFERENCES users(id) ON DELETE RESTRICT"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "ALTER TABLE journal_headers
         DROP CONSTRAINT journal_headers_voided_by_fkey,
         ADD CONSTRAINT journal_headers_voided_by_fkey
             FOREIGN KEY (voided_by) REFERENCES users(id) ON DELETE RESTRICT"
    )
    .statement()
    .await?;

    db::query!(
        tx,
        "DO $$
         BEGIN
             IF EXISTS(
                 SELECT 1
                   FROM public.journal_headers
                  WHERE (status = 'draft' AND (
                         posted_at IS NOT NULL OR posted_by IS NOT NULL OR voided_at IS NOT NULL OR voided_by IS NOT NULL
                     ))
                     OR (status = 'posted' AND (
                         posted_at IS NULL OR posted_by IS NULL OR voided_at IS NOT NULL OR voided_by IS NOT NULL
                     ))
                     OR (status = 'void' AND (
                         posted_at IS NULL OR posted_by IS NULL OR voided_at IS NULL OR voided_by IS NULL OR voided_at < posted_at
                     ))
             ) THEN
                 RAISE EXCEPTION 'existing_incoherent_journal_lifecycle_metadata';
             END IF;
         END $$"
    )
    .statement()
    .await?;

    Ok(())
}
