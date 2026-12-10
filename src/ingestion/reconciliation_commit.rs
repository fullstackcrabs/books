use std::collections::BTreeSet;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::accounting::reconciliation::{
    ExtractedStatementLineDisposition, ExtractedStatementLineInput, ReconciliationService,
};
use crate::events::{ReconciliationUpdated, now_iso8601};
use crate::ingestion::compatibility::{CompatibilityMode, CompatibilityService};
use crate::ingestion::{
    CommitLinkage, CommitSource, CommitState, EventAxis, EventInput, IngestionActor, IngestionTargetKind,
    ItemDedupeHashInput, ItemDirection, ItemIngestionState, ReviewState, insert_event, item_dedupe_hash,
    lock_items_in_canonical_order,
};
use crate::lock_order::lock_financial_account_scope;
use crate::statement_reading::extraction::valid_bbox;

#[derive(Debug, Clone)]
pub struct StagedReconciliationCommitInput {
    pub workspace_id: Uuid,
    pub envelope_id: Uuid,
    pub reconciliation_id: Uuid,
    pub item_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedReconciliationRowOutcome {
    Inserted,
    Existing,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedReconciliationCommitRowResult {
    pub item_id: Uuid,
    pub row: usize,
    pub outcome: StagedReconciliationRowOutcome,
    pub replayed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statement_line_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconciliation_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedReconciliationCommitResult {
    pub envelope_id: Uuid,
    pub reconciliation_id: Uuid,
    pub total: usize,
    pub inserted: usize,
    pub existing: usize,
    pub failed: usize,
    pub replayed: usize,
    pub results: Vec<StagedReconciliationCommitRowResult>,
}

#[derive(db::FromRow, PartialEq, Eq)]
struct EnvelopeRow {
    target_kind: String,
    ingestion_state: String,
    financial_account_id: Option<Uuid>,
    source_extraction_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct FinancialAccountRow {
    currency_code: String,
}

#[derive(db::FromRow)]
struct ReconciliationRow {
    financial_account_id: Uuid,
    status: String,
    statement_start_date: Date,
    statement_end_date: Date,
}

#[derive(db::FromRow)]
struct WorkspaceLockRow {
    #[allow(dead_code)]
    id: Uuid,
    books_closed_through: Option<Date>,
}

#[derive(db::FromRow)]
struct StatementLineReplayRow {
    reconciliation_id: Uuid,
    transaction_date: Date,
    description: String,
    reference: Option<String>,
    amount: Decimal,
    external_id: Option<String>,
    bbox: Option<Value>,
    page: Option<i32>,
    confidence: Option<Decimal>,
    extraction_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct BridgeItemRow {
    id: Uuid,
    row_index: i32,
    external_line_id: Option<String>,
    transaction_date: Date,
    description: String,
    description_normalized: String,
    reference: Option<String>,
    strong_reference: Option<String>,
    amount: Decimal,
    currency_code: String,
    direction: String,
    confidence: Option<Decimal>,
    extraction_id: Option<Uuid>,
    page: Option<i32>,
    bbox: Option<Value>,
    dedupe_hash: String,
    ingestion_state: String,
    review_state: String,
    commit_state: String,
    committed_statement_line_id: Option<Uuid>,
    committed_reconciliation_id: Option<Uuid>,
    commit_idempotency_key: Option<String>,
    commit_source: Option<String>,
}

struct BridgeCommitKeyInput<'a> {
    workspace_id: Uuid,
    row: &'a BridgeItemRow,
    envelope_id: Uuid,
    financial_account_id: Uuid,
    reconciliation_id: Uuid,
    account_currency: &'a str,
    extraction_id: Uuid,
    bbox: Option<[i32; 4]>,
}

#[derive(Debug, Clone, Copy)]
struct CommitRowContext {
    workspace_id: Uuid,
    envelope_id: Uuid,
    reconciliation_id: Uuid,
    extraction_id: Uuid,
}

pub struct StagedReconciliationCommitService;

impl StagedReconciliationCommitService {
    /// Must run inside `with_workspace_context`; statement-line writes and ingestion
    /// outcome linkage either become visible together or roll back together.
    pub async fn commit(
        input: StagedReconciliationCommitInput,
        actor: IngestionActor,
    ) -> laravel::Result<StagedReconciliationCommitResult> {
        if actor.user_id.is_none() {
            return Err(laravel::Error::msg(
                "staged reconciliation commit requires an explicit user actor",
            ));
        }
        if input.item_ids.is_empty() {
            return Err(laravel::Error::msg("item_ids requires at least one ingestion item"));
        }
        let requested_ids = input.item_ids.iter().copied().collect::<BTreeSet<_>>();
        if requested_ids.len() != input.item_ids.len() {
            return Err(laravel::Error::msg("item_ids cannot contain duplicate ingestion items"));
        }

        let workspace_id = input.workspace_id;
        let reconciliation_id = input.reconciliation_id;
        let envelope_id = input.envelope_id;

        // Discover the account scope without taking row locks, then enter the canonical order:
        // extraction -> financial-account scope token -> reconciliation -> workspace ->
        // compatibility/envelope -> items/statement lines. The envelope is locked and compared after serialization;
        // a concurrent repoint during discovery fails closed rather than locking a stale scope.
        let workspace_exists_unlocked: Option<Uuid> = db::query!("SELECT id FROM workspaces WHERE id = {workspace_id}")
            .scalar()
            .await?;
        if workspace_exists_unlocked.is_none() {
            return Err(laravel::Error::msg("Workspace not found"));
        }
        let envelope_shape: Option<EnvelopeRow> = db::query!(
            "SELECT target_kind, ingestion_state, financial_account_id, source_extraction_id
             FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}"
        )
        .select_one_as()
        .await?;
        let Some(envelope_shape) = envelope_shape else {
            return Err(laravel::Error::msg("Ingestion envelope not found"));
        };
        let Some(financial_account_id) = envelope_shape.financial_account_id else {
            return Err(laravel::Error::msg(
                "staged reconciliation commit requires an assigned financial account",
            ));
        };
        let Some(extraction_id) = envelope_shape.source_extraction_id else {
            return Err(laravel::Error::msg(
                "staged reconciliation commit requires an extraction-origin envelope",
            ));
        };

        // Legacy extraction commit locks its extraction row before the account-scope token.
        // Take the minimum child-reference lock in that same position; otherwise the late
        // foreign-key check on statement_lines.extraction_id would invert token/extraction order.
        db::query!(
            "SELECT id FROM statement_extractions
             WHERE workspace_id = {workspace_id} AND id = {extraction_id}
             FOR KEY SHARE"
        )
        .statement()
        .await?;
        lock_financial_account_scope(workspace_id, financial_account_id).await?;
        let reconciliation: Option<ReconciliationRow> = db::query!(
            "SELECT financial_account_id, status, statement_start_date, statement_end_date
             FROM reconciliations
             WHERE workspace_id = {workspace_id} AND id = {reconciliation_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;
        let Some(reconciliation) = reconciliation else {
            return Err(laravel::Error::msg("Reconciliation not found in workspace"));
        };

        let workspace_row: Option<WorkspaceLockRow> =
            db::query!("SELECT id, books_closed_through FROM workspaces WHERE id = {workspace_id} FOR SHARE")
                .select_one_as()
                .await?;
        let Some(workspace_row) = workspace_row else {
            return Err(laravel::Error::msg("Workspace not found"));
        };

        let mode_text: Option<String> = db::query!(
            "SELECT mode FROM ingestion_compatibility_modes
             WHERE workspace_id = {workspace_id}
             FOR SHARE"
        )
        .scalar()
        .await?;
        let mode = mode_text
            .as_deref()
            .map(CompatibilityMode::parse)
            .transpose()?
            .unwrap_or(CompatibilityMode::LegacyOnly);
        if !CompatibilityService::capabilities(mode).staging_commit_bridge_permitted {
            return Err(laravel::Error::msg(
                "staged reconciliation commit bridge is not permitted in the current ingestion compatibility mode",
            ));
        }

        let envelope: Option<EnvelopeRow> = db::query!(
            "SELECT target_kind, ingestion_state, financial_account_id, source_extraction_id
             FROM ingestion_envelopes
             WHERE workspace_id = {workspace_id} AND id = {envelope_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;
        let Some(envelope) = envelope else {
            return Err(laravel::Error::msg("Ingestion envelope not found"));
        };
        if envelope != envelope_shape {
            return Err(laravel::Error::msg(
                "ingestion envelope scope changed while acquiring canonical locks; retry the commit",
            ));
        }
        if envelope.target_kind != IngestionTargetKind::ReconciliationStatementCandidate.as_str() {
            return Err(laravel::Error::msg(
                "staged reconciliation commit requires a reconciliation statement candidate envelope",
            ));
        }
        if envelope.ingestion_state != "normalized" {
            return Err(laravel::Error::msg(
                "staged reconciliation commit requires a normalized ingestion envelope",
            ));
        }
        let account: Option<FinancialAccountRow> = db::query!(
            "SELECT currency_code FROM financial_accounts
             WHERE workspace_id = {workspace_id} AND id = {financial_account_id}"
        )
        .select_one_as()
        .await?;
        let Some(account) = account else {
            return Err(laravel::Error::msg("Financial account not found in workspace"));
        };

        // The reconciliation lock is held before envelope/account validation and remains held
        // through every row write. Concurrent repoint/reconfigure/finalize transactions then
        // serialize either before validation (and are re-read here) or after the commit outcome
        // becomes visible.
        if reconciliation.financial_account_id != financial_account_id {
            return Err(laravel::Error::msg(
                "staged reconciliation commit envelope account does not match the reconciliation financial account",
            ));
        }

        let envelope_item_ids: Vec<Uuid> = db::query!(
            "SELECT id FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND envelope_id = {envelope_id}
             ORDER BY id"
        )
        .select_as()
        .await?;
        let envelope_item_ids = envelope_item_ids.into_iter().collect::<BTreeSet<_>>();
        if !requested_ids.is_subset(&envelope_item_ids) {
            return Err(laravel::Error::msg(
                "item_ids must belong to the requested ingestion envelope",
            ));
        }
        lock_items_in_canonical_order(workspace_id, requested_ids.iter().copied()).await?;

        let rows: Vec<BridgeItemRow> = db::query!(
            "SELECT id, row_index, external_line_id, transaction_date, description, description_normalized,
                    reference, strong_reference, amount, currency_code, direction, confidence, extraction_id,
                    page, bbox, dedupe_hash, ingestion_state, review_state, commit_state,
                    committed_statement_line_id, committed_reconciliation_id, commit_idempotency_key, commit_source
             FROM ingestion_items
             WHERE workspace_id = {workspace_id} AND envelope_id = {envelope_id}
             ORDER BY id"
        )
        .select_as()
        .await?;
        let mut rows = rows
            .into_iter()
            .filter(|row| requested_ids.contains(&row.id))
            .collect::<Vec<_>>();
        if rows.len() != requested_ids.len() {
            return Err(laravel::Error::msg("locked ingestion item rows could not be re-read"));
        }
        rows.sort_by_key(|row| (row.row_index, row.id));

        let mut retry_rows = Vec::new();
        let mut replay_results = Vec::new();
        for row in rows {
            validate_current_row_shape(
                workspace_id,
                &row,
                &envelope,
                financial_account_id,
                &account.currency_code,
                extraction_id,
            )?;
            let bbox = validated_bbox(&row)?;
            let commit_key = bridge_commit_key(BridgeCommitKeyInput {
                workspace_id,
                row: &row,
                envelope_id,
                financial_account_id,
                reconciliation_id,
                account_currency: &account.currency_code,
                extraction_id,
                bbox,
            });

            if row.commit_state == CommitState::StatementLineCommitted.as_str() {
                if row.commit_source.as_deref() == Some(CommitSource::StagedBridge.as_str())
                    && row.commit_idempotency_key.as_deref() == Some(commit_key.as_str())
                    && row.committed_reconciliation_id == Some(reconciliation_id)
                    && let Some(statement_line_id) = row.committed_statement_line_id
                {
                    let line: Option<StatementLineReplayRow> = db::query!(
                        "SELECT reconciliation_id, transaction_date, description, reference, amount,
                                external_id, bbox, page, confidence, extraction_id
                         FROM statement_lines
                         WHERE workspace_id = {workspace_id} AND id = {statement_line_id}"
                    )
                    .select_one_as()
                    .await?;
                    let Some(line) = line else {
                        return Err(laravel::Error::msg(
                            "staged reconciliation commit replay statement-line linkage is missing",
                        ));
                    };
                    if !statement_line_matches_terminal_replay(&line, &row, bbox, reconciliation_id, extraction_id) {
                        return Err(laravel::Error::msg(
                            "staged reconciliation commit replay statement-line linkage diverged",
                        ));
                    }
                    let result = StagedReconciliationCommitRowResult {
                        item_id: row.id,
                        row: row_index_usize(row.row_index)?,
                        outcome: StagedReconciliationRowOutcome::Existing,
                        replayed: true,
                        statement_line_id: Some(statement_line_id),
                        reconciliation_id: Some(reconciliation_id),
                        external_id: row.external_line_id.clone(),
                        error: None,
                    };
                    write_outcome_event(workspace_id, envelope_id, row.id, &result, actor).await?;
                    replay_results.push(result);
                    continue;
                }
                return Err(laravel::abort_with(
                    laravel::http::StatusCode::CONFLICT,
                    "staged reconciliation commit replay conflict: row is already linked to a statement line for different commit input",
                ));
            }

            if !matches!(row.commit_state.as_str(), "ready_to_commit" | "commit_failed") {
                return Err(laravel::Error::msg(format!(
                    "ingestion item {} is not ready to commit or authorized for retry",
                    row.id
                )));
            }
            if !matches!(
                row.review_state.as_str(),
                x if x == ReviewState::Ready.as_str() || x == ReviewState::StagingEffectApplied.as_str()
            ) {
                return Err(laravel::Error::msg(format!(
                    "ingestion item {} is not an approved staged row",
                    row.id
                )));
            }

            retry_rows.push((row, bbox, commit_key));
        }

        retry_rows.sort_by_key(|(row, _, _)| row.row_index);
        transition_rows_to_commit_in_progress(workspace_id, envelope_id, &retry_rows, actor).await?;
        let context = CommitRowContext {
            workspace_id,
            envelope_id,
            reconciliation_id,
            extraction_id,
        };
        let committed_results = commit_rows_batched(
            context,
            &reconciliation,
            workspace_row.books_closed_through,
            retry_rows,
            actor,
        )
        .await?;

        let mut results = replay_results;
        results.extend(committed_results);
        results.sort_by_key(|result| (result.row, result.item_id));
        let count = |outcome| results.iter().filter(|row| row.outcome == outcome).count();
        Ok(StagedReconciliationCommitResult {
            envelope_id,
            reconciliation_id,
            total: results.len(),
            inserted: count(StagedReconciliationRowOutcome::Inserted),
            existing: count(StagedReconciliationRowOutcome::Existing),
            failed: count(StagedReconciliationRowOutcome::Failed),
            replayed: results.iter().filter(|row| row.replayed).count(),
            results,
        })
    }
}

fn validate_current_row_shape(
    workspace_id: Uuid,
    row: &BridgeItemRow,
    envelope: &EnvelopeRow,
    financial_account_id: Uuid,
    account_currency: &str,
    extraction_id: Uuid,
) -> laravel::Result<()> {
    if row.ingestion_state != ItemIngestionState::Normalized.as_str() {
        return Err(laravel::Error::msg(format!(
            "ingestion item {} is not normalized and cannot be committed",
            row.id
        )));
    }
    if row.currency_code != account_currency {
        return Err(laravel::Error::msg(format!(
            "ingestion item {} currency does not match the live financial-account currency",
            row.id
        )));
    }
    if row.amount.fractional_digit_count() > 8 {
        return Err(laravel::Error::msg(format!(
            "ingestion item {} amount exceeds scale 8",
            row.id
        )));
    }
    let zero = Decimal::from(0);
    let direction_matches_amount = match row.direction.as_str() {
        x if x == ItemDirection::Inflow.as_str() => row.amount > zero,
        x if x == ItemDirection::Outflow.as_str() => row.amount < zero,
        _ => false,
    };
    if !direction_matches_amount {
        return Err(laravel::Error::msg(format!(
            "ingestion item {} amount sign does not match its canonical direction",
            row.id
        )));
    }
    if row.extraction_id != Some(extraction_id) {
        return Err(laravel::Error::msg(format!(
            "ingestion item {} extraction provenance does not match the live envelope",
            row.id
        )));
    }
    let expected_external_id = format!("extraction:{extraction_id}:line:{}", row.row_index);
    if row.external_line_id.as_deref() != Some(expected_external_id.as_str()) {
        return Err(laravel::Error::msg(format!(
            "ingestion item {} does not preserve its deterministic extraction external line ID",
            row.id
        )));
    }
    if row.confidence.is_none() {
        return Err(laravel::Error::msg(format!(
            "ingestion item {} is missing extraction confidence provenance",
            row.id
        )));
    }
    let expected_hash = item_dedupe_hash(ItemDedupeHashInput {
        workspace_id,
        target_kind: &envelope.target_kind,
        financial_account_id: Some(financial_account_id),
        transaction_date: row.transaction_date,
        amount: row.amount.clone(),
        direction: &row.direction,
        description_normalized: &row.description_normalized,
        strong_reference: row.strong_reference.as_deref(),
    });
    if row.dedupe_hash != expected_hash {
        return Err(laravel::Error::msg(format!(
            "ingestion item {} dedupe hash is stale for the live financial-account scope",
            row.id
        )));
    }
    Ok(())
}

fn extracted_statement_input(row: &BridgeItemRow, bbox: Option<[i32; 4]>) -> ExtractedStatementLineInput {
    ExtractedStatementLineInput {
        transaction_date: row.transaction_date,
        description: row.description.clone(),
        reference: row.reference.clone(),
        amount: row.amount.clone(),
        external_id: row.external_line_id.clone(),
        bbox,
        page: row.page,
        confidence: row
            .confidence
            .clone()
            .expect("validated extraction confidence provenance"),
    }
}

fn statement_line_matches_terminal_replay(
    line: &StatementLineReplayRow,
    row: &BridgeItemRow,
    bbox: Option<[i32; 4]>,
    reconciliation_id: Uuid,
    extraction_id: Uuid,
) -> bool {
    let expected = extracted_statement_input(row, bbox);
    line.reconciliation_id == reconciliation_id
        && line.transaction_date == expected.transaction_date
        && line.description == expected.description.trim()
        && line.reference == expected.reference
        && line.amount == expected.amount
        && line.external_id == expected.external_id
        && line.bbox == expected.bbox.map(|bbox| json!(bbox))
        && line.page == expected.page
        && line.confidence == Some(expected.confidence)
        && line.extraction_id == Some(extraction_id)
}

type RetryRow = (BridgeItemRow, Option<[i32; 4]>, String);

struct StatementLineInsertRow {
    id: Uuid,
    workspace_id: Uuid,
    reconciliation_id: Uuid,
    transaction_date: Date,
    description: String,
    reference: Option<String>,
    amount: Decimal,
    external_id: Option<String>,
    bbox: Option<Value>,
    page: Option<i32>,
    confidence: Decimal,
    extraction_id: Uuid,
}

#[derive(db::FromRow)]
struct InsertedStatementLineRow {
    id: Uuid,
    external_id: Option<String>,
}

struct StatementLinkRow {
    item_id: Uuid,
    statement_line_id: Uuid,
    reconciliation_id: Uuid,
    commit_key: String,
}

async fn transition_rows_to_commit_in_progress(
    workspace_id: Uuid,
    envelope_id: Uuid,
    retry_rows: &[RetryRow],
    actor: IngestionActor,
) -> laravel::Result<()> {
    if retry_rows.is_empty() {
        return Ok(());
    }
    let item_ids = retry_rows.iter().map(|(row, _, _)| row.id).collect::<Vec<_>>();
    let next_state = CommitState::CommitInProgress.as_str();
    let updated = db::query!(
        "UPDATE ingestion_items
         SET commit_state = {next_state},
             committed_journal_id = NULL,
             committed_journal_status = NULL,
             committed_entry_number = NULL,
             committed_statement_line_id = NULL,
             committed_reconciliation_id = NULL,
             commit_applied_at = NULL,
             version = version + 1,
             updated_at = now()
         WHERE workspace_id = {workspace_id}
           AND id IN ({...item_ids})
           AND commit_state IN ('ready_to_commit', 'commit_failed')"
    )
    .update()
    .await?;
    if updated as usize != retry_rows.len() {
        return Err(laravel::Error::msg(
            "locked ingestion item rows changed before staged reconciliation commit",
        ));
    }

    let reason = Some("staged reconciliation commit authorized".to_string());
    let rows = retry_rows
        .iter()
        .map(|(row, _, _)| json!({ "item_id": row.id, "previous_state": row.commit_state }))
        .collect::<Vec<_>>();
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let axis = EventAxis::Commit.as_str();
    let correlation_id = actor.correlation_id;
    for chunk in rows.chunks(500) {
        db::query!(
            "INSERT INTO ingestion_events (
                 id, workspace_id, envelope_id, item_id, artifact_id, actor_type, actor_user_id,
                 axis, event_type, previous_state, next_state, reason, metadata, correlation_id
             )
             SELECT gen_random_uuid(), {workspace_id}, {envelope_id}, source.item_id, NULL,
                    {actor_type}, {actor_user_id}, {axis}, 'item.commit_state_changed',
                    source.previous_state, {next_state}, {reason}, '{{}}'::jsonb, {correlation_id}
             FROM jsonb_to_recordset({chunk})
               AS source(item_id uuid, previous_state text)"
        )
        .insert()
        .await?;
    }
    Ok(())
}

fn validate_batch_reconciliation_status(reconciliation: &ReconciliationRow) -> laravel::Result<()> {
    if reconciliation.status != "in_progress" {
        return Err(laravel::Error::msg(
            "Statement lines can only be added to an in-progress reconciliation",
        ));
    }
    Ok(())
}

fn validate_batch_service_shape(
    reconciliation: &ReconciliationRow,
    books_closed_through: Option<Date>,
    retry_rows: &[RetryRow],
) -> laravel::Result<()> {
    validate_batch_reconciliation_status(reconciliation)?;
    for (row, _, _) in retry_rows {
        if let Some(closed) = books_closed_through
            && row.transaction_date <= closed
        {
            return Err(laravel::Error::msg(format!(
                "Period locked: date {} is on or before books_closed_through ({closed})",
                row.transaction_date
            )));
        }
        if row.description.trim().is_empty() {
            return Err(laravel::Error::msg("Statement line description cannot be empty"));
        }
        if row.amount == Decimal::from(0) {
            return Err(laravel::Error::msg("Statement line amount cannot be zero"));
        }
        if row.transaction_date < reconciliation.statement_start_date
            || row.transaction_date > reconciliation.statement_end_date
        {
            return Err(laravel::Error::msg(
                "Extracted statement line date is outside the reconciliation statement period",
            ));
        }
        let confidence = row.confidence.clone().expect("validated extraction confidence");
        if confidence < Decimal::from(0) || confidence > Decimal::from(1) {
            return Err(laravel::Error::msg(
                "Extracted statement line confidence must be between 0 and 1",
            ));
        }
        if row.page.is_some_and(|page| page < 0) {
            return Err(laravel::Error::msg("Statement line page must be >= 0"));
        }
    }
    Ok(())
}

async fn commit_rows_batched(
    context: CommitRowContext,
    reconciliation: &ReconciliationRow,
    books_closed_through: Option<Date>,
    retry_rows: Vec<RetryRow>,
    actor: IngestionActor,
) -> laravel::Result<Vec<StagedReconciliationCommitRowResult>> {
    if retry_rows.is_empty() {
        return Ok(Vec::new());
    }
    db::query!("SAVEPOINT staged_reconciliation_commit_batch")
        .statement()
        .await?;
    let batch_result = commit_rows_batch_fast(
        context,
        &retry_rows,
        actor,
        reconciliation.financial_account_id,
        reconciliation,
        books_closed_through,
    )
    .await;
    match batch_result {
        Ok(results) => {
            db::query!("RELEASE SAVEPOINT staged_reconciliation_commit_batch")
                .statement()
                .await?;
            Ok(results)
        }
        Err(_) => {
            db::query!("ROLLBACK TO SAVEPOINT staged_reconciliation_commit_batch")
                .statement()
                .await?;
            db::query!("RELEASE SAVEPOINT staged_reconciliation_commit_batch")
                .statement()
                .await?;
            let mut results = Vec::new();
            for (row, bbox, commit_key) in retry_rows {
                results.push(commit_one_row(context, row, bbox, commit_key, actor).await?);
            }
            Ok(results)
        }
    }
}

async fn commit_rows_batch_fast(
    context: CommitRowContext,
    retry_rows: &[RetryRow],
    actor: IngestionActor,
    financial_account_id: Uuid,
    reconciliation_shape: &ReconciliationRow,
    books_closed_through: Option<Date>,
) -> laravel::Result<Vec<StagedReconciliationCommitRowResult>> {
    let external_ids = retry_rows
        .iter()
        .filter_map(|(row, _, _)| row.external_line_id.clone())
        .collect::<Vec<_>>();
    if external_ids.len() != retry_rows.len() {
        return Err(laravel::Error::msg(
            "batched statement commit requires external line IDs",
        ));
    }
    let existing_count: i64 = db::query!(
        "SELECT COUNT(*)::bigint FROM statement_lines
         WHERE workspace_id = {context.workspace_id}
           AND reconciliation_id = {context.reconciliation_id}
           AND external_id IN ({...external_ids})"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    if existing_count != 0 {
        return Err(laravel::Error::msg("batched statement commit found existing lines"));
    }
    validate_batch_service_shape(reconciliation_shape, books_closed_through, retry_rows)?;
    let insert_rows = retry_rows
        .iter()
        .map(|(row, bbox, _)| StatementLineInsertRow {
            id: str::uuid(),
            workspace_id: context.workspace_id,
            reconciliation_id: context.reconciliation_id,
            transaction_date: row.transaction_date,
            description: row.description.trim().to_string(),
            reference: row.reference.clone(),
            amount: row.amount.clone(),
            external_id: row.external_line_id.clone(),
            bbox: bbox.map(|bbox| json!(bbox)),
            page: row.page,
            confidence: row.confidence.clone().expect("validated extraction confidence"),
            extraction_id: context.extraction_id,
        })
        .collect::<Vec<_>>();
    let mut inserted = Vec::with_capacity(insert_rows.len());
    for chunk in insert_rows.chunks(500) {
        let mut chunk_inserted: Vec<InsertedStatementLineRow> = db::query!(
            "INSERT INTO statement_lines (
                 id, workspace_id, reconciliation_id, transaction_date, description,
                 reference, amount, external_id, bbox, page, confidence, extraction_id
             )
             VALUES {...chunk(
                 id, workspace_id, reconciliation_id, transaction_date, description,
                 reference, amount, external_id, bbox, page, confidence, extraction_id
             )}
             RETURNING id, external_id"
        )
        .insert_returning_all_as()
        .await?;
        inserted.append(&mut chunk_inserted);
    }
    if inserted.len() != retry_rows.len() {
        return Err(laravel::Error::msg(
            "batched statement-line insert returned an incomplete row set",
        ));
    }
    let mut line_by_external = std::collections::BTreeMap::new();
    for line in inserted {
        let external_id = line
            .external_id
            .ok_or_else(|| laravel::Error::msg("inserted statement line is missing external ID"))?;
        if line_by_external.insert(external_id, line.id).is_some() {
            return Err(laravel::Error::msg(
                "batched statement-line insert returned duplicate external IDs",
            ));
        }
    }

    let mut results = Vec::with_capacity(retry_rows.len());
    let mut link_rows = Vec::with_capacity(retry_rows.len());
    for (row, _, commit_key) in retry_rows {
        let external_id = row
            .external_line_id
            .clone()
            .ok_or_else(|| laravel::Error::msg("staged row is missing external line ID"))?;
        let statement_line_id = *line_by_external
            .get(&external_id)
            .ok_or_else(|| laravel::Error::msg("inserted statement line could not be matched to its row"))?;
        let row_index = row_index_usize(row.row_index)?;
        results.push(StagedReconciliationCommitRowResult {
            item_id: row.id,
            row: row_index,
            outcome: StagedReconciliationRowOutcome::Inserted,
            replayed: false,
            statement_line_id: Some(statement_line_id),
            reconciliation_id: Some(context.reconciliation_id),
            external_id: Some(external_id),
            error: None,
        });
        link_rows.push(StatementLinkRow {
            item_id: row.id,
            statement_line_id,
            reconciliation_id: context.reconciliation_id,
            commit_key: commit_key.clone(),
        });
    }
    let next_state = CommitState::StatementLineCommitted.as_str();
    let source = CommitSource::StagedBridge.as_str();
    let updated = db::query!(
        "UPDATE ingestion_items AS item
         SET commit_state = {next_state},
             committed_journal_id = NULL,
             committed_journal_status = NULL,
             committed_entry_number = NULL,
             committed_statement_line_id = link.statement_line_id,
             committed_reconciliation_id = link.reconciliation_id,
             commit_idempotency_key = link.commit_key,
             commit_applied_at = now(),
             commit_failure_reason = NULL,
             commit_source = {source},
             version = version + 1,
             updated_at = now()
         FROM (VALUES {...link_rows(item_id, statement_line_id, reconciliation_id, commit_key)})
           AS link(item_id, statement_line_id, reconciliation_id, commit_key)
         WHERE item.workspace_id = {context.workspace_id}
           AND item.id = link.item_id
           AND item.commit_state = 'commit_in_progress'"
    )
    .update()
    .await?;
    if updated as usize != retry_rows.len() {
        return Err(laravel::Error::msg(
            "batched staged reconciliation linkage updated an incomplete row set",
        ));
    }
    insert_batch_success_events(context, &results, actor).await?;

    ReconciliationUpdated {
        workspace_id: context.workspace_id,
        reconciliation_id: context.reconciliation_id,
        financial_account_id,
        action: "statement_lines_added".into(),
        occurred_at: now_iso8601(),
    }
    .dispatch()
    .await?;
    Ok(results)
}

async fn insert_batch_success_events(
    context: CommitRowContext,
    results: &[StagedReconciliationCommitRowResult],
    actor: IngestionActor,
) -> laravel::Result<()> {
    let item_ids = results.iter().map(|result| result.item_id).collect::<Vec<_>>();
    if item_ids.is_empty() {
        return Ok(());
    }
    let rows = results
        .iter()
        .map(|result| {
            json!({
                "item_id": result.item_id,
                "statement_line_id": result.statement_line_id,
                "external_id": result.external_id,
                "row_index": result.row,
            })
        })
        .collect::<Vec<_>>();
    let actor_type = actor.actor_type.as_str();
    let actor_user_id = actor.user_id;
    let axis = EventAxis::Commit.as_str();
    let correlation_id = actor.correlation_id;
    let next_state = CommitState::StatementLineCommitted.as_str();
    let transition_reason = Some("staged reconciliation commit outcome linked".to_string());
    for chunk in rows.chunks(500) {
        db::query!(
            "INSERT INTO ingestion_events (
                 id, workspace_id, envelope_id, item_id, artifact_id, actor_type, actor_user_id,
                 axis, event_type, previous_state, next_state, reason, metadata, correlation_id
             )
             SELECT gen_random_uuid(), {context.workspace_id}, {context.envelope_id}, source.item_id, NULL,
                    {actor_type}, {actor_user_id}, {axis}, 'item.commit_state_changed',
                    'commit_in_progress', {next_state}, {transition_reason}, '{{}}'::jsonb, {correlation_id}
             FROM jsonb_to_recordset({chunk}) AS source(item_id uuid)"
        )
        .insert()
        .await?;
    }

    let reconciliation_id = context.reconciliation_id;
    for chunk in rows.chunks(500) {
        db::query!(
            "INSERT INTO ingestion_events (
                 id, workspace_id, envelope_id, item_id, artifact_id, actor_type, actor_user_id,
                 axis, event_type, previous_state, next_state, reason, metadata, correlation_id
             )
             SELECT gen_random_uuid(), {context.workspace_id}, {context.envelope_id}, source.item_id, NULL,
                    {actor_type}, {actor_user_id}, {axis}, 'item.reconciliation_commit_outcome',
                    NULL, NULL, NULL,
                    jsonb_build_object(
                        'bridge', 'reconciliation_statement',
                        'outcome', 'inserted',
                        'row_index', source.row_index,
                        'replayed', false,
                        'statement_line_id', source.statement_line_id,
                        'reconciliation_id', {reconciliation_id},
                        'external_id', source.external_id,
                        'error', NULL
                    ),
                    {correlation_id}
             FROM jsonb_to_recordset({chunk})
               AS source(item_id uuid, statement_line_id uuid, external_id text, row_index integer)"
        )
        .insert()
        .await?;
    }
    Ok(())
}

async fn commit_one_row(
    context: CommitRowContext,
    row: BridgeItemRow,
    bbox: Option<[i32; 4]>,
    commit_key: String,
    actor: IngestionActor,
) -> laravel::Result<StagedReconciliationCommitRowResult> {
    let row_index = row_index_usize(row.row_index)?;
    let input = extracted_statement_input(&row, bbox);

    db::query!("SAVEPOINT staged_reconciliation_commit_row")
        .statement()
        .await?;
    let service_result = ReconciliationService::add_extracted_statement_lines_with_outcomes(
        context.workspace_id,
        context.reconciliation_id,
        context.extraction_id,
        vec![input],
    )
    .await;

    match service_result {
        Ok(mut outcomes) => {
            if outcomes.len() != 1 {
                return Err(laravel::Error::msg(
                    "reconciliation service did not return exactly one outcome for a staged row",
                ));
            }
            db::query!("RELEASE SAVEPOINT staged_reconciliation_commit_row")
                .statement()
                .await?;
            let outcome = outcomes.remove(0);
            let row_outcome = match outcome.disposition {
                ExtractedStatementLineDisposition::Inserted => StagedReconciliationRowOutcome::Inserted,
                ExtractedStatementLineDisposition::Existing => StagedReconciliationRowOutcome::Existing,
            };
            let result = StagedReconciliationCommitRowResult {
                item_id: row.id,
                row: row_index,
                outcome: row_outcome,
                replayed: false,
                statement_line_id: Some(outcome.line.id),
                reconciliation_id: Some(outcome.line.reconciliation_id),
                external_id: outcome.line.external_id.clone(),
                error: None,
            };
            super::IngestionService::record_commit_transition(
                context.workspace_id,
                row.id,
                CommitState::StatementLineCommitted,
                CommitLinkage::StatementLine {
                    statement_line_id: outcome.line.id,
                    reconciliation_id: outcome.line.reconciliation_id,
                    idempotency_key: Some(commit_key),
                    source: CommitSource::StagedBridge,
                },
                actor,
                Some("staged reconciliation commit outcome linked".to_string()),
            )
            .await?;
            write_outcome_event(context.workspace_id, context.envelope_id, row.id, &result, actor).await?;
            Ok(result)
        }
        Err(error) => {
            db::query!("ROLLBACK TO SAVEPOINT staged_reconciliation_commit_row")
                .statement()
                .await?;
            db::query!("RELEASE SAVEPOINT staged_reconciliation_commit_row")
                .statement()
                .await?;
            let reason = error.to_string();
            let result = StagedReconciliationCommitRowResult {
                item_id: row.id,
                row: row_index,
                outcome: StagedReconciliationRowOutcome::Failed,
                replayed: false,
                statement_line_id: None,
                reconciliation_id: Some(context.reconciliation_id),
                external_id: row.external_line_id.clone(),
                error: Some(reason.clone()),
            };
            super::IngestionService::record_commit_transition(
                context.workspace_id,
                row.id,
                CommitState::CommitFailed,
                CommitLinkage::Failure {
                    failure_reason: reason,
                    idempotency_key: Some(commit_key),
                    source: Some(CommitSource::StagedBridge),
                },
                actor,
                Some("staged reconciliation commit row failed".to_string()),
            )
            .await?;
            write_outcome_event(context.workspace_id, context.envelope_id, row.id, &result, actor).await?;
            Ok(result)
        }
    }
}

async fn write_outcome_event(
    workspace_id: Uuid,
    envelope_id: Uuid,
    item_id: Uuid,
    result: &StagedReconciliationCommitRowResult,
    actor: IngestionActor,
) -> laravel::Result<()> {
    insert_event(EventInput {
        workspace_id,
        envelope_id,
        item_id: Some(item_id),
        artifact_id: None,
        actor,
        axis: EventAxis::Commit,
        event_type: "item.reconciliation_commit_outcome",
        previous_state: None,
        next_state: None,
        reason: None,
        metadata: json!({
            "bridge": "reconciliation_statement",
            "outcome": result.outcome,
            "row_index": result.row,
            "replayed": result.replayed,
            "statement_line_id": result.statement_line_id,
            "reconciliation_id": result.reconciliation_id,
            "external_id": result.external_id,
            "error": result.error,
        }),
    })
    .await
}

fn validated_bbox(row: &BridgeItemRow) -> laravel::Result<Option<[i32; 4]>> {
    let Some(value) = row.bbox.as_ref() else {
        return Ok(None);
    };
    let raw: Vec<i32> = serde_json::from_value(value.clone()).map_err(|_| {
        laravel::Error::msg(format!(
            "ingestion item {} bbox is not an integer coordinate array",
            row.id
        ))
    })?;
    valid_bbox(&raw).map(Some).ok_or_else(|| {
        laravel::Error::msg(format!(
            "ingestion item {} bbox is outside the extraction coordinate contract",
            row.id
        ))
    })
}

fn row_index_usize(row_index: i32) -> laravel::Result<usize> {
    usize::try_from(row_index).map_err(|_| laravel::Error::msg("ingestion row_index cannot be negative"))
}

fn bridge_commit_key(input: BridgeCommitKeyInput<'_>) -> String {
    let row = input.row;
    let mut bytes = b"books.ingestion.reconciliation-commit.v1\0".to_vec();
    push_component(&mut bytes, Some(input.workspace_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(row.id.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.envelope_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.financial_account_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.reconciliation_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.account_currency.as_bytes()));
    push_component(&mut bytes, Some(input.extraction_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(row.row_index.to_string().as_bytes()));
    push_component(&mut bytes, row.external_line_id.as_deref().map(str::as_bytes));
    push_component(&mut bytes, Some(row.transaction_date.to_string().as_bytes()));
    push_component(&mut bytes, Some(row.amount.normalized().to_string().as_bytes()));
    push_component(&mut bytes, Some(row.direction.as_bytes()));
    push_component(&mut bytes, Some(row.description.as_bytes()));
    push_component(&mut bytes, row.reference.as_deref().map(str::as_bytes));
    push_component(
        &mut bytes,
        row.confidence
            .as_ref()
            .map(|confidence| confidence.normalized().to_string())
            .as_deref()
            .map(str::as_bytes),
    );
    push_component(
        &mut bytes,
        row.page.map(|page| page.to_string()).as_deref().map(str::as_bytes),
    );
    if let Some(bbox) = input.bbox {
        for coordinate in bbox {
            push_component(&mut bytes, Some(coordinate.to_string().as_bytes()));
        }
    } else {
        push_component(&mut bytes, None);
    }
    hex::encode(Sha256::digest(bytes))
}

fn push_component(bytes: &mut Vec<u8>, value: Option<&[u8]>) {
    match value {
        Some(value) => {
            bytes.extend_from_slice(&(value.len() as u32).to_be_bytes());
            bytes.extend_from_slice(value);
        }
        None => bytes.extend_from_slice(&u32::MAX.to_be_bytes()),
    }
}
