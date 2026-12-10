use std::collections::BTreeSet;

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::accounting::reconciliation::{
    ExtractedStatementLineDisposition, ExtractedStatementLineInput, ReconciliationService,
};
use crate::ingestion::compatibility::{CompatibilityMode, CompatibilityService};
use crate::ingestion::{
    CommitLinkage, CommitSource, CommitState, EventAxis, EventInput, IngestionActor, IngestionTargetKind,
    ItemDedupeHashInput, ItemDirection, ItemIngestionState, ReviewState, insert_event, item_dedupe_hash,
    lock_items_in_canonical_order,
};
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

#[derive(db::FromRow)]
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
        // Canonical reconciliation-writer order is reconciliation first, workspace period guard
        // second, then ingestion scope rows. Legacy finalize/reconfigure/document paths already use
        // that order; keeping it here prevents inverse workspace/reconciliation lock cycles.
        let reconciliation: Option<ReconciliationRow> = db::query!(
            "SELECT financial_account_id FROM reconciliations
             WHERE workspace_id = {workspace_id} AND id = {reconciliation_id}
             FOR UPDATE"
        )
        .select_one_as()
        .await?;
        let Some(reconciliation) = reconciliation else {
            let workspace_exists: Option<Uuid> = db::query!("SELECT id FROM workspaces WHERE id = {workspace_id}")
                .scalar()
                .await?;
            return Err(laravel::Error::msg(if workspace_exists.is_some() {
                "Reconciliation not found in workspace"
            } else {
                "Workspace not found"
            }));
        };

        let workspace_exists: Option<Uuid> =
            db::query!("SELECT id FROM workspaces WHERE id = {workspace_id} FOR SHARE")
                .scalar()
                .await?;
        if workspace_exists.is_none() {
            return Err(laravel::Error::msg("Workspace not found"));
        }

        let mode_text: Option<String> = db::query!(
            "SELECT mode FROM ingestion_compatibility_modes
             WHERE workspace_id = {workspace_id}
             FOR UPDATE"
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

        let envelope_id = input.envelope_id;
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
        let Some(financial_account_id) = envelope.financial_account_id else {
            return Err(laravel::Error::msg(
                "staged reconciliation commit requires an assigned financial account",
            ));
        };
        let Some(extraction_id) = envelope.source_extraction_id else {
            return Err(laravel::Error::msg(
                "staged reconciliation commit requires an extraction-origin envelope",
            ));
        };

        let account: Option<FinancialAccountRow> = db::query!(
            "SELECT currency_code FROM financial_accounts
             WHERE workspace_id = {workspace_id} AND id = {financial_account_id}
             FOR NO KEY UPDATE"
        )
        .select_one_as()
        .await?;
        let Some(account) = account else {
            return Err(laravel::Error::msg("Financial account not found in workspace"));
        };

        // The reconciliation lock is already held before envelope/account validation and remains
        // held through every row write. Concurrent repoint/reconfigure/finalize transactions then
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

            super::transition_commit_state_inner(
                workspace_id,
                row.id,
                CommitState::CommitInProgress,
                actor,
                Some("staged reconciliation commit authorized".to_string()),
                false,
            )
            .await?;
            retry_rows.push((row, bbox, commit_key));
        }

        retry_rows.sort_by_key(|(row, _, _)| row.row_index);
        let mut committed_results = Vec::new();
        for (row, bbox, commit_key) in retry_rows {
            let result = commit_one_row(
                CommitRowContext {
                    workspace_id,
                    envelope_id,
                    reconciliation_id,
                    extraction_id,
                },
                row,
                bbox,
                commit_key,
                actor,
            )
            .await?;
            committed_results.push(result);
        }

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
