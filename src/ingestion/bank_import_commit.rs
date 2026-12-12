use std::collections::{BTreeMap, BTreeSet};

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::accounting::journal::assert_operational_ledger_write_allowed;
use crate::accounting::{
    BankImportCommitRowResult, BankImportRequest, BankImportRowInput, BankImportRowOutcome, LedgerTransferService,
};
use crate::ingestion::compatibility::{CompatibilityMode, CompatibilityService};
use crate::ingestion::{
    CommitLinkage, CommitSource, CommitState, EventAxis, EventInput, IngestionActor, IngestionTargetKind,
    ItemDedupeHashInput, ItemDirection, ItemIngestionState, JournalCommitStatus, ReviewState, insert_event,
    item_dedupe_hash, lock_items_in_canonical_order,
};
use crate::lock_order::lock_financial_account_scope;
use crate::models::WorkspaceRole;

#[derive(Debug, Clone)]
pub struct StagedBankImportCommitInput {
    pub workspace_id: Uuid,
    pub envelope_id: Uuid,
    pub item_ids: Vec<Uuid>,
    pub default_category_id: Uuid,
    pub post: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedBankImportCommitRowResult {
    pub item_id: Uuid,
    pub row: usize,
    pub outcome: BankImportRowOutcome,
    pub replayed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub journal_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub journal_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedBankImportCommitResult {
    pub envelope_id: Uuid,
    pub total: usize,
    pub created: usize,
    pub already_imported: usize,
    pub duplicates: usize,
    pub conflicts: usize,
    pub failed: usize,
    pub replayed: usize,
    pub results: Vec<StagedBankImportCommitRowResult>,
}

#[derive(db::FromRow, PartialEq, Eq)]
struct EnvelopeRow {
    target_kind: String,
    ingestion_state: String,
    financial_account_id: Option<Uuid>,
}

#[derive(db::FromRow)]
struct FinancialAccountRow {
    account_id: Uuid,
    currency_code: String,
}

#[derive(db::FromRow)]
struct WorkspaceLockRow {
    functional_currency: String,
}

#[derive(db::FromRow)]
struct JournalReplayRow {
    status: String,
    entry_number: String,
}

#[derive(db::FromRow)]
struct BridgeItemRow {
    id: Uuid,
    row_index: i32,
    transaction_date: Date,
    description: String,
    description_normalized: String,
    reference: Option<String>,
    strong_reference: Option<String>,
    amount: Decimal,
    currency_code: String,
    direction: String,
    payee_name: Option<String>,
    raw_payload: Option<Value>,
    dedupe_hash: String,
    ingestion_state: String,
    review_state: String,
    commit_state: String,
    committed_journal_id: Option<Uuid>,
    committed_journal_status: Option<String>,
    committed_entry_number: Option<String>,
    commit_idempotency_key: Option<String>,
    commit_source: Option<String>,
    assigned_account_id: Option<Uuid>,
    assigned_party_id: Option<Uuid>,
}

struct BridgeCommitKeyInput<'a> {
    workspace_id: Uuid,
    row: &'a BridgeItemRow,
    envelope_id: Uuid,
    financial_account_id: Uuid,
    bank_account_id: Uuid,
    account_currency: &'a str,
    effective_category_id: Uuid,
    effective_party: Option<&'a str>,
    post: bool,
}

pub struct StagedBankImportCommitService;

impl StagedBankImportCommitService {
    /// Must run inside `with_workspace_context`; the bridge, item outcome writes,
    /// and existing bank-import journal writes commit or roll back together.
    pub async fn commit(
        input: StagedBankImportCommitInput,
        role: WorkspaceRole,
        actor: IngestionActor,
    ) -> laravel::Result<StagedBankImportCommitResult> {
        if input.item_ids.is_empty() {
            return Err(laravel::Error::msg("item_ids requires at least one ingestion item"));
        }
        let requested_ids = input.item_ids.iter().copied().collect::<BTreeSet<_>>();
        if requested_ids.len() != input.item_ids.len() {
            return Err(laravel::Error::msg("item_ids cannot contain duplicate ingestion items"));
        }

        let workspace_id = input.workspace_id;
        let envelope_id = input.envelope_id;
        assert_operational_ledger_write_allowed(workspace_id, true).await?;

        // Discover the scope key without taking row locks, then enter the canonical order:
        // financial-account scope token -> workspace -> compatibility/envelope -> items.
        // The shape is locked and compared below; any concurrent repoint during discovery fails
        // closed instead of locking a stale account scope.
        let workspace_shape: Option<WorkspaceLockRow> =
            db::query!("SELECT functional_currency FROM workspaces WHERE id = {workspace_id}")
                .select_one_as()
                .await?;
        if workspace_shape.is_none() {
            return Err(laravel::Error::msg("Workspace not found"));
        }
        let envelope_shape: Option<EnvelopeRow> = db::query!(
            "SELECT target_kind, ingestion_state, financial_account_id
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
                "staged bank-import commit requires an assigned financial account",
            ));
        };

        lock_financial_account_scope(workspace_id, financial_account_id).await?;
        let workspace_row: Option<WorkspaceLockRow> =
            db::query!("SELECT functional_currency FROM workspaces WHERE id = {workspace_id} FOR SHARE")
                .select_one_as()
                .await?;
        let Some(workspace_row) = workspace_row else {
            return Err(laravel::Error::msg("Workspace not found"));
        };
        let live_functional_currency = workspace_row.functional_currency;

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
                "staged bank-import commit bridge is not permitted in the current ingestion compatibility mode",
            ));
        }

        let envelope: Option<EnvelopeRow> = db::query!(
            "SELECT target_kind, ingestion_state, financial_account_id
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
        if envelope.target_kind != IngestionTargetKind::LedgerTransactionCandidate.as_str() {
            return Err(laravel::Error::msg(
                "staged bank-import commit requires a ledger transaction candidate envelope",
            ));
        }
        if envelope.ingestion_state != "normalized" {
            return Err(laravel::Error::msg(
                "staged bank-import commit requires a normalized ingestion envelope",
            ));
        }

        let account: Option<FinancialAccountRow> = db::query!(
            "SELECT account_id, currency_code FROM financial_accounts
             WHERE workspace_id = {workspace_id} AND id = {financial_account_id}"
        )
        .select_one_as()
        .await?;
        let Some(account) = account else {
            return Err(laravel::Error::msg("Financial account not found in workspace"));
        };
        if account.currency_code != live_functional_currency {
            return Err(laravel::Error::msg(
                "staged bank-import commit does not support non-functional-currency accounts because the existing bank-import service carries no FX rate",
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
            "SELECT i.id, i.row_index, i.transaction_date, i.description, i.description_normalized,
                    i.reference, i.strong_reference, i.amount, i.currency_code, i.direction, i.payee_name,
                    i.raw_payload, i.dedupe_hash, i.ingestion_state, i.review_state, i.commit_state,
                    i.committed_journal_id, i.committed_journal_status, i.committed_entry_number,
                    i.commit_idempotency_key, i.commit_source,
                    sa.assigned_account_id, sa.assigned_party_id
             FROM ingestion_items i
             LEFT JOIN ingestion_item_staging_assignments sa
               ON sa.workspace_id = i.workspace_id AND sa.item_id = i.id
             WHERE i.workspace_id = {workspace_id} AND i.envelope_id = {envelope_id}
             ORDER BY i.id"
        )
        .select_as()
        .await?;
        let mut rows = rows
            .into_iter()
            .filter(|row| requested_ids.contains(&row.id))
            .map(|row| (row.id, row))
            .collect::<BTreeMap<_, _>>();
        if rows.len() != requested_ids.len() {
            return Err(laravel::Error::msg("locked ingestion item rows could not be re-read"));
        }

        let mut retry_rows = Vec::new();
        let mut replay_results = Vec::new();
        for item_id in &requested_ids {
            let row = rows.remove(item_id).expect("requested row collected");
            validate_current_row_shape(
                workspace_id,
                &row,
                &envelope,
                financial_account_id,
                &account.currency_code,
            )?;

            let effective_category_id = row.assigned_account_id.unwrap_or(input.default_category_id);
            let effective_party = row
                .assigned_party_id
                .map(|party_id| party_id.to_string())
                .or_else(|| row.payee_name.clone());
            let commit_key = bridge_commit_key(BridgeCommitKeyInput {
                workspace_id,
                row: &row,
                envelope_id,
                financial_account_id,
                bank_account_id: account.account_id,
                account_currency: &account.currency_code,
                effective_category_id,
                effective_party: effective_party.as_deref(),
                post: input.post,
            });

            if matches!(
                row.commit_state.as_str(),
                "journal_draft_committed" | "journal_post_committed"
            ) {
                if row.commit_source.as_deref() == Some(CommitSource::StagedBridge.as_str())
                    && row.commit_idempotency_key.as_deref() == Some(commit_key.as_str())
                    && row.committed_journal_status.is_some()
                    && row.committed_entry_number.is_some()
                    && let Some(journal_id) = row.committed_journal_id
                {
                    let prior_outcome = prior_replay_outcome(workspace_id, row.id)
                        .await?
                        .unwrap_or(BankImportRowOutcome::AlreadyImported);
                    let outcome = match prior_outcome {
                        BankImportRowOutcome::Created => BankImportRowOutcome::AlreadyImported,
                        outcome => outcome,
                    };
                    let journal: Option<JournalReplayRow> = db::query!(
                        "SELECT status, entry_number FROM journal_headers
                         WHERE workspace_id = {workspace_id} AND id = {journal_id}"
                    )
                    .select_one_as()
                    .await?;
                    let Some(journal) = journal else {
                        return Err(laravel::Error::msg(
                            "staged bank-import commit replay journal linkage is missing",
                        ));
                    };
                    if Some(journal.entry_number.as_str()) != row.committed_entry_number.as_deref() {
                        return Err(laravel::Error::msg(
                            "staged bank-import commit replay journal entry number diverged",
                        ));
                    }
                    let result = StagedBankImportCommitRowResult {
                        item_id: row.id,
                        row: row_index_usize(row.row_index)?,
                        outcome,
                        replayed: true,
                        journal_id: Some(journal_id),
                        journal_status: Some(journal.status),
                        entry_number: Some(journal.entry_number),
                        error: None,
                    };
                    write_outcome_event(workspace_id, envelope_id, row.id, &result, None, actor).await?;
                    replay_results.push(result);
                    continue;
                }
                return Err(laravel::abort_with(
                    laravel::http::StatusCode::CONFLICT,
                    "staged bank-import commit replay conflict: row is already linked to a journal for different commit input",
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

            let next = CommitState::CommitInProgress;
            super::transition_commit_state_inner(
                workspace_id,
                row.id,
                next,
                actor,
                Some("staged bank-import commit authorized".to_string()),
                false,
            )
            .await?;
            retry_rows.push((row, effective_category_id, effective_party, commit_key));
        }

        retry_rows.sort_by_key(|(row, _, _, _)| row.row_index);
        let import_rows = retry_rows
            .iter()
            .map(|(row, category_id, party, _)| {
                Ok(BankImportRowInput {
                    row: row_index_usize(row.row_index)?,
                    date: row.transaction_date.to_string(),
                    amount: bridge_amount_input(row),
                    description: row.description.clone(),
                    party: party.clone(),
                    category_id: Some(*category_id),
                    department: None,
                    location: None,
                    reference: row.reference.clone(),
                })
            })
            .collect::<laravel::Result<Vec<_>>>()?;

        let mut import_results = Vec::new();
        if !import_rows.is_empty() {
            let request = BankImportRequest {
                bank_account_id: account.account_id,
                default_category_id: input.default_category_id,
                date_format: "YYYY-MM-DD".to_string(),
                positive_is_inflow: true,
                post: input.post,
                rows: import_rows,
            };
            let import = LedgerTransferService::commit_bank_import(
                workspace_id,
                &live_functional_currency,
                actor
                    .user_id
                    .ok_or_else(|| laravel::Error::msg("staged bank-import commit requires a user actor"))?,
                role,
                &request,
            )
            .await?;
            import_results = import.results;
        }

        let retry_by_row = retry_rows
            .iter()
            .map(|(row, _, _, key)| (row.row_index, (row, key)))
            .collect::<BTreeMap<_, _>>();
        let mut committed_results = Vec::new();
        for service_result in &import_results {
            let Some((row, commit_key)) = retry_by_row.get(&(service_result.row as i32)) else {
                return Err(laravel::Error::msg(
                    "bank-import service returned a row outside the staged bridge request",
                ));
            };
            let result =
                write_service_outcome(workspace_id, envelope_id, row, commit_key, service_result, actor).await?;
            committed_results.push(result);
        }
        if import_results.len() != retry_rows.len() {
            return Err(laravel::Error::msg(
                "bank-import service did not return exactly one outcome per staged bridge row",
            ));
        }

        let mut results = replay_results;
        results.extend(committed_results);
        results.sort_by_key(|result| (result.row, result.item_id));
        let count = |outcome| results.iter().filter(|row| row.outcome == outcome).count();
        Ok(StagedBankImportCommitResult {
            envelope_id,
            total: results.len(),
            created: count(BankImportRowOutcome::Created),
            already_imported: count(BankImportRowOutcome::AlreadyImported),
            duplicates: count(BankImportRowOutcome::Duplicate),
            conflicts: count(BankImportRowOutcome::Conflict),
            failed: count(BankImportRowOutcome::Failed),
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

async fn write_service_outcome(
    workspace_id: Uuid,
    envelope_id: Uuid,
    row: &BridgeItemRow,
    commit_key: &str,
    service_result: &BankImportCommitRowResult,
    actor: IngestionActor,
) -> laravel::Result<StagedBankImportCommitRowResult> {
    let mut result = StagedBankImportCommitRowResult {
        item_id: row.id,
        row: service_result.row,
        outcome: service_result.outcome,
        replayed: false,
        journal_id: service_result.journal_id,
        journal_status: service_result.journal_status.clone(),
        entry_number: service_result.entry_number.clone(),
        error: service_result.error.clone(),
    };

    match service_result.outcome {
        BankImportRowOutcome::Created | BankImportRowOutcome::AlreadyImported | BankImportRowOutcome::Duplicate => {
            let (Some(journal_id), Some(status), Some(entry_number)) = (
                service_result.journal_id,
                service_result.journal_status.as_deref(),
                service_result.entry_number.clone(),
            ) else {
                return Err(laravel::Error::msg(
                    "bank-import success outcome did not return journal linkage",
                ));
            };
            let status = match status {
                "draft" => JournalCommitStatus::Draft,
                "posted" => JournalCommitStatus::Posted,
                "void" => JournalCommitStatus::Void,
                other => {
                    return Err(laravel::Error::msg(format!(
                        "bank-import success outcome returned unsupported journal status {other}"
                    )));
                }
            };
            let next = match status {
                JournalCommitStatus::Draft => CommitState::JournalDraftCommitted,
                JournalCommitStatus::Posted | JournalCommitStatus::Void => CommitState::JournalPostCommitted,
            };
            super::IngestionService::record_commit_transition(
                workspace_id,
                row.id,
                next,
                CommitLinkage::Journal {
                    journal_id,
                    status,
                    entry_number,
                    idempotency_key: Some(commit_key.to_string()),
                    source: CommitSource::StagedBridge,
                },
                actor,
                Some("staged bank-import commit outcome linked".to_string()),
            )
            .await?;
        }
        BankImportRowOutcome::Conflict | BankImportRowOutcome::Failed => {
            let reason = service_result
                .error
                .clone()
                .unwrap_or_else(|| "bank-import row failed without a service error".to_string());
            super::IngestionService::record_commit_transition(
                workspace_id,
                row.id,
                CommitState::CommitFailed,
                CommitLinkage::Failure {
                    failure_reason: reason,
                    idempotency_key: Some(commit_key.to_string()),
                    source: Some(CommitSource::StagedBridge),
                },
                actor,
                Some("staged bank-import commit row failed".to_string()),
            )
            .await?;
        }
    }

    write_outcome_event(workspace_id, envelope_id, row.id, &result, Some(service_result), actor).await?;
    if matches!(service_result.outcome, BankImportRowOutcome::Conflict) {
        result.error = service_result.error.clone();
    }
    Ok(result)
}

async fn write_outcome_event(
    workspace_id: Uuid,
    envelope_id: Uuid,
    item_id: Uuid,
    result: &StagedBankImportCommitRowResult,
    service_result: Option<&BankImportCommitRowResult>,
    actor: IngestionActor,
) -> laravel::Result<()> {
    let service_json = service_result.map(serde_json::to_value).transpose()?;
    insert_event(EventInput {
        workspace_id,
        envelope_id,
        item_id: Some(item_id),
        artifact_id: None,
        actor,
        axis: EventAxis::Commit,
        event_type: "item.bank_import_commit_outcome",
        previous_state: None,
        next_state: None,
        reason: None,
        metadata: json!({
            "bridge": "bank_import",
            "outcome": result.outcome,
            "row_index": result.row,
            "replayed": result.replayed,
            "journal_id": result.journal_id,
            "journal_status": result.journal_status,
            "entry_number": result.entry_number,
            "error": result.error,
            "service_result": service_json,
        }),
    })
    .await
}

async fn prior_replay_outcome(workspace_id: Uuid, item_id: Uuid) -> laravel::Result<Option<BankImportRowOutcome>> {
    let metadata: Option<serde_json::Value> = db::query!(
        "SELECT metadata FROM ingestion_events
         WHERE workspace_id = {workspace_id} AND item_id = {item_id}
           AND event_type = 'item.bank_import_commit_outcome'
         ORDER BY created_at DESC
         LIMIT 1"
    )
    .scalar()
    .await?;
    Ok(metadata
        .as_ref()
        .and_then(|metadata| match metadata["outcome"].as_str() {
            Some("created") => Some(BankImportRowOutcome::Created),
            Some("already_imported") => Some(BankImportRowOutcome::AlreadyImported),
            Some("duplicate") => Some(BankImportRowOutcome::Duplicate),
            Some("conflict") => Some(BankImportRowOutcome::Conflict),
            Some("failed") => Some(BankImportRowOutcome::Failed),
            _ => None,
        }))
}

fn bridge_amount_input(row: &BridgeItemRow) -> String {
    let fallback = || row.amount.to_string();
    let Some(payload) = row.raw_payload.as_ref().and_then(Value::as_object) else {
        return fallback();
    };
    let canonical_key = |key: &str| {
        key.chars()
            .filter_map(|character| {
                if character.is_ascii_alphanumeric() {
                    Some(character.to_ascii_lowercase())
                } else {
                    None
                }
            })
            .collect::<String>()
    };
    let amount_value = payload.iter().find_map(|(key, value)| {
        let canonical = canonical_key(key);
        matches!(canonical.as_str(), "amount" | "signedamount" | "transactionamount")
            .then(|| value.as_str())
            .flatten()
    });
    if let Some(raw) = amount_value
        && let Ok(parsed) = crate::accounting::parse_import_decimal(raw)
    {
        if parsed == row.amount {
            return parsed.to_string();
        }
        if parsed.clone() == -row.amount.clone() {
            return (-parsed).to_string();
        }
    }

    let direction_column = if row.direction == ItemDirection::Outflow.as_str() {
        &["debit", "debitamount", "withdrawal", "withdrawalamount"][..]
    } else {
        &["credit", "creditamount", "deposit", "depositamount"][..]
    };
    let magnitude_value = payload.iter().find_map(|(key, value)| {
        direction_column
            .contains(&canonical_key(key).as_str())
            .then(|| value.as_str())
            .flatten()
    });
    if let Some(raw) = magnitude_value
        && let Ok(magnitude) = crate::accounting::parse_import_decimal(raw)
        && magnitude.clone().abs() == row.amount.clone().abs()
    {
        return if row.direction == ItemDirection::Outflow.as_str() {
            (-magnitude.abs()).to_string()
        } else {
            magnitude.abs().to_string()
        };
    }

    fallback()
}

fn row_index_usize(row_index: i32) -> laravel::Result<usize> {
    usize::try_from(row_index).map_err(|_| laravel::Error::msg("ingestion row_index cannot be negative"))
}

fn bridge_commit_key(input: BridgeCommitKeyInput<'_>) -> String {
    let row = input.row;
    let mut bytes = b"books.ingestion.bank-import-commit.v1\0".to_vec();
    push_component(&mut bytes, Some(input.workspace_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(row.id.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.envelope_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.financial_account_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.bank_account_id.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.account_currency.as_bytes()));
    push_component(&mut bytes, Some(row.row_index.to_string().as_bytes()));
    push_component(&mut bytes, Some(input.effective_category_id.to_string().as_bytes()));
    push_component(&mut bytes, input.effective_party.map(str::as_bytes));
    push_component(&mut bytes, Some(if input.post { b"post" } else { b"draft" }));
    push_component(&mut bytes, Some(row.transaction_date.to_string().as_bytes()));
    push_component(&mut bytes, Some(row.amount.normalized().to_string().as_bytes()));
    push_component(&mut bytes, Some(row.direction.as_bytes()));
    push_component(&mut bytes, Some(row.description.as_bytes()));
    push_component(&mut bytes, row.reference.as_deref().map(str::as_bytes));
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
