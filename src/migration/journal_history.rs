use std::collections::{BTreeMap, BTreeSet, HashMap};

use laravel::db;
use laravel::http::StatusCode;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::accounting::journal::{
    AmendJournalInput, CreateJournalInput, JournalLineInput, JournalService, TransactionKind,
};
use crate::accounting::money::{MONEY_SCALE, normalize_currency, parse_strict_decimal};
use crate::accounting::period_close::PeriodCloseService;
use crate::migration::dependency_input_sha256;
use crate::migration::file_import::parse_migration_date;
use crate::migration::mapping_review::{canonical_mapping_text, load_reference_target_snapshot};
use crate::migration::write_authority::MigrationJournalWriteAuthority;

const JOURNAL_HISTORY_VERSION: &str = "journal-history-import-v1";
const COMMIT_OPERATION_KEY: &str = "commit-journal-history";
const COMMIT_ORDERING_INDEX: i32 = 20;
const LINK_ROLE_PRIMARY: &str = "primary";
const OPENING_GROUP_KEY: &str = "opening-balances";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct JournalHistoryCommitResult {
    pub batch_id: Uuid,
    pub operation_id: Uuid,
    pub status: String,
    pub idempotent_replay: bool,
    pub journal_count: i64,
    pub posted_count: i64,
    pub voided_count: i64,
    pub reversal_count: i64,
    pub line_count: i64,
    pub target_link_count: i64,
    pub archived_journal_object_count: i64,
    pub outcomes: Vec<JournalHistoryCommitOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct JournalHistoryCommitOutcome {
    pub group_key: String,
    pub journal_header_id: Uuid,
    pub journal_line_ids: Vec<Uuid>,
    pub object_identity_ids: Vec<Uuid>,
    pub migration_object_ids: Vec<Uuid>,
    pub entry_number: String,
    pub entry_date: String,
    pub status: String,
    pub opening_balance: bool,
    pub reversal_of_group_key: Option<String>,
    pub reverses_journal_id: Option<Uuid>,
    pub line_count: i64,
    pub target_link_count: i64,
}

pub struct MigrationJournalHistoryService;

impl MigrationJournalHistoryService {
    /// Must run inside `with_workspace_context`: validation, journal posting, lineage writes,
    /// and exact-replay metadata are one tenant transaction.
    pub async fn commit(
        workspace_id: Uuid,
        batch_id: Uuid,
        actor_user_id: i64,
    ) -> laravel::Result<JournalHistoryCommitResult> {
        revalidate_commit_actor(workspace_id, actor_user_id).await?;
        let commit_lock_key = format!("migration-journal-history-commit:{workspace_id}");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({commit_lock_key}, 0))")
            .statement()
            .await?;
        let batch = load_batch_for_update(workspace_id, batch_id).await?;
        let request_sha256 = dependency_input_sha256(&json!({
            "batch_id": batch_id,
            "commit_version": JOURNAL_HISTORY_VERSION,
            "operation_type": "commit_journal_history",
        }));
        if let Some(operation) = load_operation(workspace_id, batch_id).await? {
            if operation.request_sha256 != request_sha256 {
                return Err(conflict(
                    "journal-history commit operation request hash does not match the stored immutable operation",
                ));
            }
            if operation.status != "succeeded" {
                return Err(conflict(
                    "journal-history commit operation exists in a non-terminal state and cannot be replayed exactly",
                ));
            }
            return load_replay_result(workspace_id, batch_id, operation.id, operation.result_sha256).await;
        }
        if batch.status != "committing" {
            return Err(unprocessable(
                "journal-history commit requires the batch to be in committing status",
            ));
        }
        if batch.batch_kind != "initial_migration" {
            return Err(conflict(
                "journal-history commit is limited to initial migration batches; delta, remediation, archive, and cutover batches require their explicit later lanes",
            ));
        }
        validate_commit_prerequisites(workspace_id, batch_id, &batch).await?;
        ensure_no_other_root_committed(workspace_id, batch.root_batch_id).await?;

        let operation_id = str::uuid();
        let operation_correlation_id = str::uuid();
        db::query!(
            "INSERT INTO migration_operations (
                 id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
                 request_sha256, correlation_id, actor_type, actor_user_id
             ) VALUES (
                 {operation_id}, {workspace_id}, {batch_id}, {COMMIT_OPERATION_KEY}, 'commit_journal_history', {COMMIT_ORDERING_INDEX},
                 {request_sha256}, {operation_correlation_id}, 'user', {actor_user_id}
             )"
        )
        .insert()
        .await?;
        insert_prior_operation_dependencies(workspace_id, batch_id, operation_id).await?;
        transition_operation(
            workspace_id,
            batch_id,
            operation_id,
            "pending",
            "running",
            0,
            1,
            None,
            None,
            actor_user_id,
        )
        .await?;

        let rows = load_journal_source_rows(workspace_id, batch_id).await?;
        let resolver = ReferenceResolver::load(workspace_id, batch.root_batch_id).await?;
        let materialized = materialize_journals(&batch, rows, &resolver)?;
        validate_materialized_batch(workspace_id, batch.root_batch_id, &batch, &materialized).await?;
        assert_no_operational_ledger_effects(workspace_id).await?;

        let posted = post_materialized_journals(
            workspace_id,
            batch_id,
            &batch.functional_currency,
            actor_user_id,
            &materialized,
        )
        .await?;
        assert_import_sources(workspace_id, &posted).await?;

        let lineage = write_target_lineage(
            workspace_id,
            batch_id,
            operation_id,
            actor_user_id,
            operation_correlation_id,
            &materialized,
            &posted,
        )
        .await?;
        let operation_context = CommitOperationContext {
            batch_id,
            operation_id,
            actor_user_id,
            correlation_id: operation_correlation_id,
        };
        let archived_count = write_object_outcomes(
            workspace_id,
            &operation_context,
            &batch,
            &materialized,
            &posted,
            &lineage,
        )
        .await?;

        let mut outcomes = build_outcomes(&materialized, &posted, &lineage);
        outcomes.sort_by(|left, right| left.group_key.cmp(&right.group_key));
        let journal_count = outcomes.len() as i64;
        let posted_count = outcomes.iter().filter(|outcome| outcome.status == "posted").count() as i64;
        let voided_count = outcomes.iter().filter(|outcome| outcome.status == "void").count() as i64;
        let reversal_count = outcomes
            .iter()
            .filter(|outcome| outcome.reversal_of_group_key.is_some())
            .count() as i64;
        let line_count = outcomes.iter().map(|outcome| outcome.line_count).sum();
        let target_link_count = outcomes.iter().map(|outcome| outcome.target_link_count).sum();
        let result_json = canonical_result_json(
            batch_id,
            operation_id,
            journal_count,
            posted_count,
            voided_count,
            reversal_count,
            line_count,
            target_link_count,
            archived_count,
            &outcomes,
        );
        let result_sha256 = dependency_input_sha256(&result_json);
        transition_operation(
            workspace_id,
            batch_id,
            operation_id,
            "running",
            "succeeded",
            1,
            1,
            Some(result_sha256.as_str()),
            None,
            actor_user_id,
        )
        .await?;

        Ok(JournalHistoryCommitResult {
            batch_id,
            operation_id,
            status: "succeeded".to_string(),
            idempotent_replay: false,
            journal_count,
            posted_count,
            voided_count,
            reversal_count,
            line_count,
            target_link_count,
            archived_journal_object_count: archived_count,
            outcomes,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) struct JournalRemediationOutcome {
    pub(crate) group_key: String,
    pub(crate) original_journal_header_id: Uuid,
    pub(crate) reversal_journal_header_id: Uuid,
    pub(crate) replacement_journal_header_id: Uuid,
    pub(crate) object_identity_ids: Vec<Uuid>,
    pub(crate) migration_object_ids: Vec<Uuid>,
    pub(crate) retracted_link_count: i64,
    pub(crate) replacement_target_link_count: i64,
}

#[derive(db::FromRow)]
struct RemediationOriginalLinkRow {
    assertion_state: String,
    operation_id: Option<Uuid>,
    journal_header_id: Uuid,
}

#[derive(db::FromRow)]
struct RemediationHeaderRow {
    id: Uuid,
    entry_date: Date,
    status: String,
    reversed_by_journal_id: Option<Uuid>,
    source: String,
}

#[derive(db::FromRow)]
struct OperationLinkHeadRow {
    id: Uuid,
    link_kind: String,
    target_type: String,
    link_role: String,
    assertion_state: String,
}

/// Reverses a drifted committed migration journal and reposts the same immutable oracle group
/// through the ordinary journal machinery. The original journal is never edited; all lineage
/// correction is append-only retraction plus replacement assertions from the corrective object heads.
pub(crate) async fn remediate_groups(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    group_keys: &[String],
    corrective_targets: &[CorrectiveReferenceTarget],
    actor_user_id: i64,
    operation_correlation_id: Uuid,
) -> laravel::Result<Vec<JournalRemediationOutcome>> {
    if group_keys.is_empty() {
        return Ok(Vec::new());
    }
    let batch = load_batch_for_update(workspace_id, batch_id).await?;
    if batch.batch_kind != "corrective_remediation" || batch.status != "committing" {
        return Err(conflict(
            "journal remediation requires a corrective-remediation batch in committing status",
        ));
    }
    let rows = load_journal_source_rows(workspace_id, batch_id).await?;
    let mut rows_by_group = BTreeMap::<String, Vec<JournalSourceRow>>::new();
    for row in rows {
        let Some(group_key) = grouping_key(&row.canonical_payload_json)? else {
            return Err(unprocessable(format!(
                "corrective journal source object {} is missing its deterministic grouping key",
                row.object_identity_id
            )));
        };
        rows_by_group.entry(group_key).or_default().push(row);
    }
    let resolver =
        ReferenceResolver::load_with_corrective_targets(workspace_id, batch.root_batch_id, corrective_targets).await?;
    let authority = MigrationJournalWriteAuthority::issue();
    let mut outcomes = Vec::new();
    for group_key in group_keys {
        let group_rows = rows_by_group.remove(group_key).ok_or_else(|| {
            unprocessable(format!(
                "corrective remediation batch does not contain copied source evidence for journal group {group_key}"
            ))
        })?;
        let object_identity_ids = group_rows.iter().map(|row| row.object_identity_id).collect::<Vec<_>>();
        let migration_object_ids = group_rows.iter().map(|row| row.migration_object_id).collect::<Vec<_>>();
        let original = find_remediation_original(workspace_id, batch.root_batch_id, &object_identity_ids).await?;
        if original.status != "posted" || original.reversed_by_journal_id.is_some() || original.source != "import" {
            return Err(conflict(format!(
                "journal group {group_key} does not resolve to one unreversed posted migration import journal and requires manual remediation review"
            )));
        }

        let source_lines = group_rows
            .into_iter()
            .map(|row| {
                let line = SourceLine {
                    object_identity_id: row.object_identity_id,
                    migration_object_id: row.migration_object_id,
                    payload: row.canonical_payload_json,
                    object_dedupe_sha256: row.object_dedupe_sha256,
                    order: (String::new(), String::new(), 0, 0),
                };
                SourceLine {
                    order: source_order(&line.payload),
                    ..line
                }
            })
            .collect::<Vec<_>>();
        let planned = materialize_grouped_journals(source_lines, &resolver, false, &batch)?;
        if planned.len() != 1 || planned[0].group_key != *group_key {
            return Err(unprocessable(format!(
                "copied corrective source evidence does not recompute exactly one journal group {group_key}"
            )));
        }
        if planned[0].state != PlannedState::Normal {
            return Err(conflict(format!(
                "journal group {group_key} has voided or reversal lifecycle evidence; corrective replacement for that lifecycle is not a supported automatic remediation"
            )));
        }

        let original_id = original.id;
        let amendment_reason = format!("QuickBooks corrective remediation reversal for journal group {group_key}");
        let amendment = JournalService::amend_migration_import_journal(
            workspace_id,
            &batch.functional_currency,
            actor_user_id,
            original_id,
            AmendJournalInput {
                amendment_date: original.entry_date,
                reason: amendment_reason,
                replacement: None,
            },
            crate::accounting::journal::MigrationJournalReversalMetadata {
                description: Some(format!(
                    "Corrective reversal for QuickBooks migration journal {group_key}"
                )),
                reference: planned[0].reference.clone(),
            },
            &authority,
        )
        .await
        .map_err(journal_domain_error)?;
        let reversal = amendment.reversal;
        assert_reversal_exactly_inverts(workspace_id, original_id, &reversal).await?;

        let posted = post_materialized_journals(
            workspace_id,
            batch_id,
            &batch.functional_currency,
            actor_user_id,
            &planned,
        )
        .await?;
        if posted.len() != 1 {
            return Err(laravel::Error::msg(
                "corrective journal replacement did not post exactly one journal",
            ));
        }
        assert_import_sources(workspace_id, &posted).await?;

        let retracted_link_count = retract_original_operation_links(
            workspace_id,
            operation_id,
            &object_identity_ids,
            &migration_object_ids,
            group_key,
            actor_user_id,
            operation_correlation_id,
        )
        .await?;

        let original_snapshot = load_header_snapshot(workspace_id, original_id).await?;
        let reversal_snapshot = load_header_snapshot(workspace_id, reversal.header.id).await?;
        let original_hash = journal_header_target_hash(&original_snapshot);
        let reversal_hash = journal_header_target_hash(&reversal_snapshot);
        for row in 0..object_identity_ids.len() {
            let object_identity_id = object_identity_ids[row];
            let migration_object_id = migration_object_ids[row];
            let reason = format!("corrective remediation evidence for journal group {group_key}");
            insert_target_link(
                workspace_id,
                object_identity_id,
                migration_object_id,
                "evidence",
                "journal_header",
                "remediated_journal",
                original_id,
                "evidenced",
                Some(&original_hash),
                &reason,
                operation_id,
                actor_user_id,
                operation_correlation_id,
            )
            .await?;
            insert_target_link(
                workspace_id,
                object_identity_id,
                migration_object_id,
                "evidence",
                "journal_header",
                "remediation_reversal",
                reversal.header.id,
                "evidenced",
                Some(&reversal_hash),
                &reason,
                operation_id,
                actor_user_id,
                operation_correlation_id,
            )
            .await?;
        }

        let lineage = write_target_lineage(
            workspace_id,
            batch_id,
            operation_id,
            actor_user_id,
            operation_correlation_id,
            &planned,
            &posted,
        )
        .await?;
        let operation_context = CommitOperationContext {
            batch_id,
            operation_id,
            actor_user_id,
            correlation_id: operation_correlation_id,
        };
        write_object_outcomes(workspace_id, &operation_context, &batch, &planned, &posted, &lineage).await?;
        let replacement_target_link_count = lineage.iter().map(|outcome| outcome.target_link_count).sum();
        outcomes.push(JournalRemediationOutcome {
            group_key: group_key.clone(),
            original_journal_header_id: original_id,
            reversal_journal_header_id: reversal.header.id,
            replacement_journal_header_id: posted[0].journal_header_id,
            object_identity_ids,
            migration_object_ids,
            retracted_link_count,
            replacement_target_link_count,
        });
    }
    Ok(outcomes)
}

async fn find_remediation_original(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    object_identity_ids: &[Uuid],
) -> laravel::Result<RemediationHeaderRow> {
    let mut latest = BTreeMap::<Uuid, RemediationOriginalLinkRow>::new();
    for object_identity_id in object_identity_ids {
        let rows: Vec<RemediationOriginalLinkRow> = db::query!(
            "SELECT links.assertion_state, links.operation_id, lines.journal_header_id
             FROM migration_target_links links
             JOIN migration_object_identities identities
               ON identities.workspace_id = links.workspace_id
              AND identities.id = links.object_identity_id
             JOIN journal_lines lines
               ON lines.workspace_id = links.workspace_id
              AND lines.id = links.journal_line_id
             WHERE links.workspace_id = {workspace_id}
               AND identities.root_batch_id = {root_batch_id}
               AND links.object_identity_id = {object_identity_id}
               AND links.link_kind = 'ownership'
               AND links.target_type = 'journal_line'
               AND links.link_role = 'primary'
             ORDER BY links.link_version DESC, links.id ASC"
        )
        .select_as()
        .await?;
        if let Some(row) = rows.into_iter().next() {
            latest.insert(*object_identity_id, row);
        }
    }
    if latest.len() != object_identity_ids.len() || latest.values().any(|row| row.assertion_state != "linked") {
        return Err(conflict(
            "corrective journal remediation requires complete active generated-line ownership lineage; missing or already-retracted lineage requires manual remediation review",
        ));
    }
    let headers = latest
        .values()
        .map(|row| row.journal_header_id)
        .collect::<BTreeSet<_>>();
    let operations = latest
        .values()
        .filter_map(|row| row.operation_id)
        .collect::<BTreeSet<_>>();
    if headers.len() != 1 || operations.len() != 1 {
        return Err(conflict(
            "corrective journal remediation requires the drifted group to resolve to one journal produced by one atomic migration operation",
        ));
    }
    let header_id = *headers.iter().next().expect("one header");
    let header: Option<RemediationHeaderRow> = db::query!(
        "SELECT id, entry_date, status, reversed_by_journal_id, source
         FROM journal_headers
         WHERE workspace_id = {workspace_id} AND id = {header_id}"
    )
    .select_one_as()
    .await?;
    header.ok_or_else(|| conflict("corrective remediation original journal header is missing"))
}

async fn retract_original_operation_links(
    workspace_id: Uuid,
    corrective_operation_id: Uuid,
    object_identity_ids: &[Uuid],
    migration_object_ids: &[Uuid],
    group_key: &str,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<i64> {
    let object_new_version = object_identity_ids
        .iter()
        .copied()
        .zip(migration_object_ids.iter().copied())
        .collect::<BTreeMap<_, _>>();
    let mut retracted = 0_i64;
    for object_identity_id in object_identity_ids {
        let rows: Vec<OperationLinkHeadRow> = db::query!(
            "SELECT id, link_kind, target_type, link_role, assertion_state
             FROM migration_target_links
             WHERE workspace_id = {workspace_id}
               AND object_identity_id = {object_identity_id}
             ORDER BY link_kind ASC, target_type ASC, link_role ASC, link_version DESC, id ASC"
        )
        .select_as()
        .await?;
        let mut heads = BTreeMap::<(String, String, String), OperationLinkHeadRow>::new();
        for row in rows {
            heads
                .entry((row.link_kind.clone(), row.target_type.clone(), row.link_role.clone()))
                .or_insert(row);
        }
        let new_object_id = *object_new_version
            .get(object_identity_id)
            .ok_or_else(|| laravel::Error::msg("corrective object version mapping missing"))?;
        for ((link_kind, target_type, link_role), head) in heads {
            if head.assertion_state != "linked" {
                return Err(conflict(format!(
                    "corrective remediation cannot retract already-retracted {link_kind}/{target_type}/{link_role} lineage for journal group {group_key}"
                )));
            }
            let is_remediation_artifact_evidence =
                link_kind == "evidence" && matches!(link_role.as_str(), "remediated_journal" | "remediation_reversal");
            if !is_remediation_artifact_evidence
                && (target_type == "journal_line" || target_type == "journal_header" || link_kind == "usage")
            {
                let new_id = str::uuid();
                let old_id = head.id;
                let reason = format!(
                    "corrective remediation retracts erroneous generated lineage for journal group {group_key}"
                );
                db::query!(
                    "INSERT INTO migration_target_links (
                         id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                         link_version, supersedes_link_id, account_id, party_id, tax_code_id, dimension_id,
                         financial_account_id, journal_header_id, journal_line_id, ingestion_envelope_id,
                         ingestion_item_id, reconciliation_id, statement_line_id, migration_exception_id,
                         target_hash_sha256, target_version, action, assertion_state, reason,
                         approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                         approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
                     )
                     SELECT {new_id}, workspace_id, object_identity_id, {new_object_id}, link_kind, target_type, link_role,
                         link_version + 1, id, account_id, party_id, tax_code_id, dimension_id,
                         financial_account_id, journal_header_id, journal_line_id, ingestion_envelope_id,
                         ingestion_item_id, reconciliation_id, statement_line_id, migration_exception_id,
                         target_hash_sha256, target_version, action, 'retracted_error', {reason},
                         approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                         approved_mapping_dependency_sha256, {corrective_operation_id}, 'user', {actor_user_id}, {correlation_id}
                     FROM migration_target_links
                     WHERE workspace_id = {workspace_id} AND id = {old_id}"
                )
                .insert()
                .await?;
                retracted += 1;
            }
        }
    }
    Ok(retracted)
}

#[derive(db::FromRow)]
struct RemediationLineEffectRow {
    account_id: Uuid,
    debit: Decimal,
    credit: Decimal,
    currency_code: String,
    exchange_rate: Decimal,
    foreign_debit: Decimal,
    foreign_credit: Decimal,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    location_dimension_id: Option<Uuid>,
}

async fn assert_reversal_exactly_inverts(
    workspace_id: Uuid,
    original_id: Uuid,
    reversal: &crate::accounting::journal::JournalWithLines,
) -> laravel::Result<()> {
    let original_lines: Vec<RemediationLineEffectRow> = db::query!(
        "SELECT account_id, debit, credit, currency_code, exchange_rate, foreign_debit, foreign_credit,
                party_id, tax_code_id, dimension_id, location_dimension_id
         FROM journal_lines
         WHERE workspace_id = {workspace_id} AND journal_header_id = {original_id}
         ORDER BY line_number ASC"
    )
    .select_as()
    .await?;
    if original_lines.len() != reversal.lines.len() {
        return Err(laravel::Error::msg(
            "corrective reversal line count does not exactly invert the original journal",
        ));
    }
    let reversal_locations = load_line_locations(workspace_id, &reversal.lines).await?;
    for (original, reversal_line) in original_lines.iter().zip(reversal.lines.iter()) {
        let reversal_location = reversal_locations.get(&reversal_line.id).copied().unwrap_or(None);
        if original.account_id != reversal_line.account_id
            || original.debit != reversal_line.credit
            || original.credit != reversal_line.debit
            || original.foreign_debit != reversal_line.foreign_credit
            || original.foreign_credit != reversal_line.foreign_debit
            || original.currency_code != reversal_line.currency_code
            || original.exchange_rate != reversal_line.exchange_rate
            || original.party_id != reversal_line.party_id
            || original.tax_code_id != reversal_line.tax_code_id
            || original.dimension_id != reversal_line.dimension_id
            || original.location_dimension_id != reversal_location
        {
            return Err(laravel::Error::msg(
                "corrective reversal does not exactly invert the original journal line effects",
            ));
        }
    }
    Ok(())
}

fn conflict(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::CONFLICT, message.into())
}

fn unprocessable(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn journal_domain_error(err: laravel::Error) -> laravel::Error {
    unprocessable(format!(
        "migration journal cannot be posted through the existing journal service: {err}"
    ))
}

async fn revalidate_commit_actor(workspace_id: Uuid, actor_user_id: i64) -> laravel::Result<()> {
    let role: Option<String> = db::query!(
        "SELECT role FROM workspace_members WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}"
    )
    .scalar()
    .await?;
    if !matches!(role.as_deref(), Some("owner" | "admin" | "accountant")) {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            "only owner, admin, or accountant workspace members may commit migration journal history",
        ));
    }
    Ok(())
}

#[derive(db::FromRow)]
pub(crate) struct BatchRow {
    pub(crate) status: String,
    pub(crate) root_batch_id: Uuid,
    pub(crate) batch_kind: String,
    pub(crate) migration_mode: String,
    pub(crate) cutoff_date: Date,
    pub(crate) functional_currency: String,
}

async fn load_batch_for_update(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<BatchRow> {
    db::query!(
        "SELECT status, root_batch_id, batch_kind, migration_mode, cutoff_date, functional_currency
         FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {batch_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration batch not found"))
}

#[derive(db::FromRow)]
struct OperationRow {
    id: Uuid,
    status: String,
    request_sha256: String,
    result_sha256: Option<String>,
}

async fn load_operation(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Option<OperationRow>> {
    db::query!(
        "SELECT id, status, request_sha256, result_sha256
         FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_key = {COMMIT_OPERATION_KEY}"
    )
    .select_one_as()
    .await
}

async fn ensure_no_other_root_committed(workspace_id: Uuid, root_batch_id: Uuid) -> laravel::Result<()> {
    let conflicting_commits: i64 = db::query!(
        "SELECT COUNT(*)::BIGINT
         FROM migration_operations operation
         JOIN migration_batches batch
           ON batch.workspace_id = operation.workspace_id
          AND batch.id = operation.batch_id
         WHERE operation.workspace_id = {workspace_id}
           AND batch.root_batch_id <> {root_batch_id}
           AND operation.operation_type = 'commit_journal_history'
           AND operation.status = 'succeeded'"
    )
    .scalar()
    .await?
    .unwrap_or(0);
    if conflicting_commits != 0 {
        return Err(conflict(
            "another migration trial root has already committed journal history; migration trial roots are mutually exclusive at ledger commit",
        ));
    }
    Ok(())
}

async fn validate_commit_prerequisites(workspace_id: Uuid, batch_id: Uuid, batch: &BatchRow) -> laravel::Result<()> {
    let apply_ready: bool = db::query!(
        "SELECT EXISTS(
            SELECT 1 FROM migration_operations
            WHERE workspace_id = {workspace_id}
              AND batch_id = {batch_id}
              AND operation_type = 'apply_reference_data'
              AND status = 'succeeded'
        )"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if !apply_ready {
        return Err(conflict(
            "journal-history commit requires successful reference-data application in the same batch",
        ));
    }
    let validation_passed: bool = db::query!(
        "SELECT EXISTS(
            SELECT 1 FROM migration_verification_reports
            WHERE workspace_id = {workspace_id}
              AND batch_id = {batch_id}
              AND verification_type = 'pre_commit_validation'
              AND overall_result = 'passed'
        )"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if !validation_passed {
        return Err(conflict(
            "journal-history commit requires a passed pre-commit validation report",
        ));
    }
    if batch.migration_mode != "full_history" {
        let subject_key = format!("opening_balance_policy:{}:{}", batch.migration_mode, batch.cutoff_date);
        let approved = approved_policy_mapping_exists(
            workspace_id,
            batch.root_batch_id,
            "opening_balance_policy",
            &subject_key,
        )
        .await?;
        if !approved {
            return Err(conflict(
                "opening-balance journal commit requires an approved opening-balance policy mapping for the exact mode and cutoff",
            ));
        }
    }
    Ok(())
}

async fn approved_policy_mapping_exists(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    subject_type: &str,
    subject_key: &str,
) -> laravel::Result<bool> {
    let approved: bool = db::query!(
        "SELECT EXISTS(
            SELECT 1
            FROM migration_mapping_states state
            -- Evidence-only successors are unsigned. Policy prerequisites must use the latest
            -- approved immutable version whose exact dependency evidence still matches the chain head.
            JOIN migration_mappings mapping
              ON mapping.workspace_id = state.workspace_id
             AND mapping.root_batch_id = state.root_batch_id
             AND mapping.subject_type = state.subject_type
             AND mapping.subject_key = state.subject_key
            JOIN migration_mapping_decisions decision
              ON decision.workspace_id = mapping.workspace_id
             AND decision.mapping_id = mapping.id
             AND decision.mapping_version = mapping.mapping_version
             AND decision.dependency_input_sha256 = mapping.dependency_input_sha256
            WHERE state.workspace_id = {workspace_id}
              AND state.root_batch_id = {root_batch_id}
              AND state.subject_type = {subject_type}
              AND state.subject_key = {subject_key}
              AND state.status = 'approved'
              AND mapping.status = 'approved'
              AND state.current_dependency_input_sha256 = mapping.dependency_input_sha256
              AND decision.decision_type IN ('create_new', 'reuse_existing')
              AND mapping.mapping_version = (
                  SELECT max(head.mapping_version)
                  FROM migration_mappings head
                  WHERE head.workspace_id = mapping.workspace_id
                    AND head.root_batch_id = mapping.root_batch_id
                    AND head.subject_type = mapping.subject_type
                    AND head.subject_key = mapping.subject_key
                    AND head.status = 'approved'
                    AND head.dependency_input_sha256 = mapping.dependency_input_sha256
              )
        )"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    Ok(approved)
}

async fn insert_prior_operation_dependencies(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
) -> laravel::Result<()> {
    let dependencies: Vec<Uuid> = db::query!(
        "SELECT id FROM migration_operations
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND operation_type IN ('normalize', 'apply_reference_data', 'validate_pre_commit')
           AND ordering_index < {COMMIT_ORDERING_INDEX}
         ORDER BY ordering_index ASC, id ASC"
    )
    .select_as()
    .await?;
    for depends_on_operation_id in dependencies {
        let id = str::uuid();
        db::query!(
            "INSERT INTO migration_operation_dependencies (
                 id, workspace_id, batch_id, operation_id, depends_on_operation_id
             ) VALUES ({id}, {workspace_id}, {batch_id}, {operation_id}, {depends_on_operation_id})"
        )
        .insert()
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn transition_operation(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    previous_status: &str,
    next_status: &str,
    previous_attempt_count: i32,
    next_attempt_count: i32,
    result_sha256: Option<&str>,
    failure_reason: Option<&str>,
    actor_user_id: i64,
) -> laravel::Result<()> {
    let event_id = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_operation_events (
             id, workspace_id, batch_id, operation_id, event_type, previous_status, next_status,
             previous_attempt_count, next_attempt_count, result_sha256, failure_reason,
             operation_version, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {event_id}, {workspace_id}, {batch_id}, {operation_id}, 'status_transition', {previous_status}, {next_status},
             {previous_attempt_count}, {next_attempt_count}, {result_sha256}, {failure_reason},
             (SELECT version + 1 FROM migration_operations WHERE workspace_id = {workspace_id} AND id = {operation_id}),
             'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    let transitioned: Option<Uuid> = db::query!(
        "UPDATE migration_operations
         SET status = {next_status}, attempt_count = {next_attempt_count}, result_sha256 = {result_sha256},
             failure_reason = {failure_reason}, version = version + 1, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {operation_id} AND status = {previous_status}
         RETURNING id"
    )
    .scalar()
    .await?;
    if transitioned.is_none() {
        return Err(laravel::Error::msg(format!(
            "migration operation {operation_id} was not in expected status {previous_status}"
        )));
    }
    Ok(())
}

#[derive(db::FromRow)]
struct JournalSourceRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    source_object_type: String,
    presence_state: String,
    parse_status: String,
    normalization_status: String,
    disposition: String,
    canonical_payload_json: Value,
    object_dedupe_sha256: String,
}

async fn load_journal_source_rows(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<Vec<JournalSourceRow>> {
    db::query!(
        "SELECT objects.object_identity_id,
                objects.id AS migration_object_id,
                objects.source_object_type,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition,
                objects.canonical_payload_json,
                objects.object_dedupe_sha256
         FROM migration_objects objects
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.object_identity_id = objects.object_identity_id
          AND states.current_migration_object_id = objects.id
         WHERE objects.workspace_id = {workspace_id}
           AND objects.batch_id = {batch_id}
           AND objects.source_object_type IN ('journal_entry', 'opening_balance')
         ORDER BY objects.object_identity_id ASC"
    )
    .select_as()
    .await
}

pub(crate) async fn journal_group_object_versions(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    group_keys: &[String],
) -> laravel::Result<Vec<(Uuid, Uuid)>> {
    let wanted = group_keys.iter().cloned().collect::<BTreeSet<_>>();
    let rows: Vec<JournalSourceRow> = db::query!(
        "SELECT objects.object_identity_id,
                objects.id AS migration_object_id,
                objects.source_object_type,
                objects.presence_state,
                objects.parse_status,
                objects.normalization_status,
                states.disposition,
                objects.canonical_payload_json,
                objects.object_dedupe_sha256
         FROM migration_object_states states
         JOIN migration_objects objects
           ON objects.workspace_id = states.workspace_id
          AND objects.object_identity_id = states.object_identity_id
          AND objects.id = states.current_migration_object_id
         JOIN migration_batches object_batches
           ON object_batches.workspace_id = objects.workspace_id
          AND object_batches.id = objects.batch_id
         WHERE objects.workspace_id = {workspace_id}
           AND object_batches.root_batch_id = {root_batch_id}
           AND objects.source_object_type IN ('journal_entry', 'opening_balance')
         ORDER BY objects.object_identity_id ASC"
    )
    .select_as()
    .await?;
    let mut selected = BTreeMap::<Uuid, Uuid>::new();
    for row in rows {
        if row.presence_state != "present" || row.parse_status != "parsed" || row.normalization_status != "normalized" {
            continue;
        }
        let Some(group_key) = grouping_key(&row.canonical_payload_json)? else {
            continue;
        };
        if wanted.contains(&group_key) {
            selected.insert(row.object_identity_id, row.migration_object_id);
        }
    }
    Ok(selected.into_iter().collect())
}

pub(crate) fn payload_text(payload: &Value, aliases: &[&str]) -> Option<String> {
    for container in ["normalized", "fields"] {
        let Some(object) = payload[container].as_object() else {
            continue;
        };
        for alias in aliases {
            if let Some(value) = object.get(*alias).and_then(Value::as_str) {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

pub(crate) fn payload_text_values(payload: &Value, aliases: &[&str]) -> Vec<String> {
    let normalized = payload["normalized"].as_object();
    let fields = payload["fields"].as_object();
    aliases
        .iter()
        .filter_map(|alias| {
            normalized
                .and_then(|object| object.get(*alias))
                .or_else(|| fields.and_then(|object| object.get(*alias)))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
        .collect()
}

pub(crate) fn source_order(payload: &Value) -> (String, String, i64, i64) {
    let source = &payload["source"];
    (
        source["member_name"].as_str().unwrap_or_default().to_string(),
        source["sheet_name"].as_str().unwrap_or_default().to_string(),
        source["row_number"].as_i64().unwrap_or(0),
        source["duplicate_ordinal"].as_i64().unwrap_or(0),
    )
}

pub(crate) fn exact_scale8_decimal(raw: &str, field: &str) -> laravel::Result<Decimal> {
    let trimmed = raw.trim();
    let unsigned = trimmed
        .strip_prefix('-')
        .or_else(|| trimmed.strip_prefix('+'))
        .unwrap_or(trimmed);
    if let Some((_, fraction)) = unsigned.split_once('.')
        && fraction.trim_end_matches('0').len() > MONEY_SCALE as usize
    {
        return Err(unprocessable(format!(
            "migration journal {field} value exceeds exact scale-8 ledger representation"
        )));
    }
    let integer = unsigned.split_once('.').map_or(unsigned, |(integer, _)| integer);
    if integer.bytes().all(|byte| byte.is_ascii_digit()) && integer.trim_start_matches('0').len() > 12 {
        return Err(unprocessable(format!(
            "migration journal {field} value exceeds exact NUMERIC(20,8) ledger representation"
        )));
    }
    parse_strict_decimal(raw)
        .map_err(|_| unprocessable(format!("migration journal {field} value is not an exact decimal")))
}

pub(crate) fn decimal_key(value: &Decimal) -> String {
    value.round(MONEY_SCALE).normalized().to_string()
}

fn canonical_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|value| canonical_mapping_text(&value))
        .filter(|value| !value.is_empty())
}

fn strong_grouping_key_evidence(payload: &Value) -> laravel::Result<Option<(&'static str, String)>> {
    let strong_aliases = [
        "transaction_id",
        "txn_id",
        "transaction_number",
        "txn_number",
        "journal_number",
        "journal_entry_number",
        "journal_entry_no",
        "journal_no",
        "num",
    ];
    let mut values = BTreeSet::new();
    let mut first_evidence = None;
    for alias in strong_aliases {
        if let Some(value) = payload_text(payload, &[alias]) {
            values.insert(value.clone());
            if first_evidence.is_none() {
                first_evidence = Some((alias, value));
            }
        }
    }
    if values.len() > 1 {
        return Err(unprocessable(
            "journal source row contains conflicting transaction/grouping key evidence",
        ));
    }
    Ok(first_evidence)
}

fn strong_grouping_key(payload: &Value) -> laravel::Result<Option<String>> {
    Ok(strong_grouping_key_evidence(payload)?.map(|(_, value)| value))
}

pub(crate) fn grouping_key(payload: &Value) -> laravel::Result<Option<String>> {
    if let Some(key) = strong_grouping_key(payload)? {
        return Ok(Some(key));
    }
    Ok(payload_text(payload, &["reference"]))
}

#[derive(Clone)]
pub(crate) struct SourceLine {
    pub(crate) object_identity_id: Uuid,
    pub(crate) migration_object_id: Uuid,
    pub(crate) payload: Value,
    pub(crate) object_dedupe_sha256: String,
    pub(crate) order: (String, String, i64, i64),
}

#[derive(Clone)]
pub(crate) struct LineReference {
    pub(crate) target_type: &'static str,
    pub(crate) link_role: &'static str,
    pub(crate) target_id: Uuid,
    pub(crate) target_hash_sha256: String,
}

#[derive(Clone)]
struct PlannedLine {
    source: SourceLine,
    input: JournalLineInput,
    location_dimension_id: Option<Uuid>,
    canonical_location_key: Option<String>,
    references: Vec<LineReference>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlannedState {
    Normal,
    Voided,
    Reversal(String),
}

#[derive(Clone)]
struct PlannedJournal {
    group_key: String,
    opening_balance: bool,
    entry_date: Date,
    description: String,
    reference: Option<String>,
    currency_code: String,
    exchange_rate: Option<Decimal>,
    pub(crate) state: PlannedState,
    pub(crate) reversed_evidence: Option<bool>,
    lines: Vec<PlannedLine>,
}

#[derive(db::FromRow, Clone)]
struct ReferenceOwnershipRow {
    object_identity_id: Uuid,
    target_type: String,
    link_role: String,
    link_version: i32,
    assertion_state: String,
    target_hash_sha256: Option<String>,
    account_id: Option<Uuid>,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    source_object_type: String,
    canonical_payload_json: Value,
}

#[derive(Debug, Clone)]
pub(crate) struct CorrectiveReferenceTarget {
    pub(crate) object_identity_id: Uuid,
    pub(crate) target_type: String,
    pub(crate) target_id: Uuid,
    pub(crate) target_hash_sha256: String,
}

pub(crate) struct ReferenceResolverSeed {
    pub(crate) target_type: &'static str,
    pub(crate) target_id: Uuid,
    pub(crate) target_hash_sha256: String,
    pub(crate) source_object_type: String,
    pub(crate) canonical_payload_json: Value,
}

pub(crate) struct ReferenceResolver {
    account_numbers: BTreeMap<String, BTreeSet<Uuid>>,
    account_number_values: BTreeMap<Uuid, BTreeSet<String>>,
    account_names: BTreeMap<String, BTreeSet<Uuid>>,
    party_names: BTreeMap<(String, String), BTreeSet<Uuid>>,
    party_tax_ids: BTreeMap<String, BTreeSet<Uuid>>,
    tax_codes: BTreeMap<String, BTreeSet<Uuid>>,
    tax_names: BTreeMap<String, BTreeSet<Uuid>>,
    dimensions: BTreeMap<(String, String), BTreeSet<Uuid>>,
    dimension_identity_keys: BTreeMap<Uuid, BTreeSet<(String, String)>>,
    target_hashes: BTreeMap<(&'static str, Uuid), String>,
    conflicted_targets: BTreeSet<(&'static str, Uuid)>,
}

impl ReferenceResolver {
    pub(crate) async fn load(workspace_id: Uuid, root_batch_id: Uuid) -> laravel::Result<Self> {
        Self::load_with_corrective_targets(workspace_id, root_batch_id, &[]).await
    }

    /// Ownership rows are the fallback lineage. Exact corrective evidence replaces only the
    /// object/target pairs carried by the same corrective child specification; all other
    /// references still resolve through the existing ownership chain.
    pub(crate) async fn load_with_corrective_targets(
        workspace_id: Uuid,
        root_batch_id: Uuid,
        corrective_targets: &[CorrectiveReferenceTarget],
    ) -> laravel::Result<Self> {
        let rows: Vec<ReferenceOwnershipRow> = db::query!(
            "SELECT links.object_identity_id,
                    links.target_type,
                    links.link_role,
                    links.link_version,
                    links.assertion_state,
                    links.target_hash_sha256,
                    links.account_id,
                    links.party_id,
                    links.tax_code_id,
                    links.dimension_id,
                    objects.source_object_type,
                    objects.canonical_payload_json
             FROM migration_target_links links
             JOIN migration_object_identities identities
               ON identities.workspace_id = links.workspace_id
              AND identities.id = links.object_identity_id
             JOIN migration_objects objects
               ON objects.workspace_id = links.workspace_id
              AND objects.id = links.migration_object_id
             WHERE links.workspace_id = {workspace_id}
               AND identities.root_batch_id = {root_batch_id}
               AND links.link_kind = 'ownership'
               AND links.target_type IN ('account', 'party', 'tax_code', 'dimension')
             ORDER BY links.object_identity_id ASC, links.target_type ASC, links.link_version ASC"
        )
        .select_as()
        .await?;
        let mut latest: BTreeMap<(Uuid, String, String), ReferenceOwnershipRow> = BTreeMap::new();
        for row in rows {
            let key = (row.object_identity_id, row.target_type.clone(), row.link_role.clone());
            latest
                .entry(key)
                .and_modify(|existing| {
                    if row.link_version > existing.link_version {
                        *existing = row.clone();
                    }
                })
                .or_insert(row);
        }
        let mut seeds = Vec::new();
        for row in latest.into_values().filter(|row| row.assertion_state == "linked") {
            let Some((target_type, lineage_target_id)) = row.typed_target() else {
                continue;
            };
            let corrective = corrective_targets.iter().find(|target| {
                row.link_role == "primary"
                    && target.object_identity_id == row.object_identity_id
                    && target.target_type == target_type
            });
            let target_id = corrective.map_or(lineage_target_id, |target| target.target_id);
            let target_hash_sha256 = if let Some(target) = corrective {
                target.target_hash_sha256.clone()
            } else {
                row.target_hash_sha256.clone().ok_or_else(|| {
                    conflict(format!(
                        "reference ownership link for migration object {} is missing immutable target hash evidence",
                        row.object_identity_id
                    ))
                })?
            };
            seeds.push(ReferenceResolverSeed {
                target_type,
                target_id,
                target_hash_sha256,
                source_object_type: row.source_object_type,
                canonical_payload_json: row.canonical_payload_json,
            });
        }
        Self::from_seeds(seeds)
    }

    pub(crate) fn from_seeds(seeds: Vec<ReferenceResolverSeed>) -> laravel::Result<Self> {
        let mut resolver = Self {
            account_numbers: BTreeMap::new(),
            account_number_values: BTreeMap::new(),
            account_names: BTreeMap::new(),
            party_names: BTreeMap::new(),
            party_tax_ids: BTreeMap::new(),
            tax_codes: BTreeMap::new(),
            tax_names: BTreeMap::new(),
            dimensions: BTreeMap::new(),
            dimension_identity_keys: BTreeMap::new(),
            target_hashes: BTreeMap::new(),
            conflicted_targets: BTreeSet::new(),
        };
        for seed in seeds {
            let target_type = seed.target_type;
            let target_id = seed.target_id;
            let hash = seed.target_hash_sha256.clone();
            if let Some(existing) = resolver.target_hashes.get(&(target_type, target_id))
                && existing != &hash
            {
                resolver.conflicted_targets.insert((target_type, target_id));
            }
            resolver.target_hashes.insert((target_type, target_id), hash);
            let payload = &seed.canonical_payload_json;
            match target_type {
                "account" => {
                    for value in text_values(payload, &["account_number", "account_no", "number", "num", "acctnum"]) {
                        resolver
                            .account_number_values
                            .entry(target_id)
                            .or_default()
                            .insert(value.clone());
                        add_key(&mut resolver.account_numbers, canonical_mapping_text(&value), target_id);
                    }
                    for value in text_values(payload, &["name", "account", "account_name"]) {
                        add_key(&mut resolver.account_names, canonical_mapping_text(&value), target_id);
                    }
                }
                "party" => {
                    let party_type = canonical_optional_text(payload_text(payload, &["party_type"]))
                        .unwrap_or_else(|| seed.source_object_type.clone());
                    for value in text_values(
                        payload,
                        &["legal_name", "display_name", "name", "customer", "vendor", "employee"],
                    ) {
                        add_key(
                            &mut resolver.party_names,
                            (party_type.clone(), canonical_mapping_text(&value)),
                            target_id,
                        );
                    }
                    for value in text_values(payload, &["tax_id", "tin", "tax_id_number", "tax_registration_number"]) {
                        add_key(&mut resolver.party_tax_ids, canonical_mapping_text(&value), target_id);
                    }
                }
                "tax_code" => {
                    for value in text_values(payload, &["code", "tax_code", "tax_code_id"]) {
                        add_key(&mut resolver.tax_codes, canonical_mapping_text(&value), target_id);
                    }
                    for value in text_values(payload, &["name", "tax_name"]) {
                        add_key(&mut resolver.tax_names, canonical_mapping_text(&value), target_id);
                    }
                }
                "dimension" => {
                    let dimension_type = canonical_optional_text(payload_text(payload, &["dimension_type"]))
                        .unwrap_or_else(|| seed.source_object_type.clone());
                    for value in text_values(payload, &["code", "dimension_code", "name", "class", "location"]) {
                        let key = (dimension_type.clone(), canonical_mapping_text(&value));
                        add_key(&mut resolver.dimensions, key.clone(), target_id);
                        resolver
                            .dimension_identity_keys
                            .entry(target_id)
                            .or_default()
                            .insert(key);
                    }
                }
                _ => {}
            }
        }
        Ok(resolver)
    }

    fn target(
        &self,
        target_type: &'static str,
        link_role: &'static str,
        target_id: Uuid,
    ) -> laravel::Result<LineReference> {
        if self.conflicted_targets.contains(&(target_type, target_id)) {
            return Err(unprocessable(format!(
                "reference target {target_id} has conflicting immutable ownership target hash evidence"
            )));
        }
        let target_hash_sha256 = self
            .target_hashes
            .get(&(target_type, target_id))
            .cloned()
            .ok_or_else(|| unprocessable("reference target is missing immutable ownership target hash evidence"))?;
        Ok(LineReference {
            target_type,
            link_role,
            target_id,
            target_hash_sha256,
        })
    }

    pub(crate) fn immutable_account_number(&self, target_id: Uuid) -> laravel::Result<Option<String>> {
        let Some(values) = self.account_number_values.get(&target_id) else {
            return Ok(None);
        };
        if values.len() != 1 {
            return Err(unprocessable(
                "reference account target has conflicting immutable account-number evidence",
            ));
        }
        Ok(values.iter().next().cloned())
    }

    pub(crate) fn resolve_account(&self, payload: &Value) -> laravel::Result<Option<LineReference>> {
        let mut candidates = BTreeSet::new();
        collect_candidates(
            &mut candidates,
            &self.account_numbers,
            text_values(payload, &["account_number", "account_no", "number", "num", "acctnum"])
                .into_iter()
                .map(|value| canonical_mapping_text(&value)),
        );
        collect_candidates(
            &mut candidates,
            &self.account_names,
            text_values(payload, &["account_name"])
                .into_iter()
                .map(|value| canonical_mapping_text(&value)),
        );
        let generic = text_values(payload, &["account", "split_account"]);
        let mut generic_candidates = BTreeSet::new();
        for value in generic {
            let key = canonical_mapping_text(&value);
            if let Some(ids) = self.account_numbers.get(&key) {
                generic_candidates.extend(ids.iter().copied());
            }
            if let Some(ids) = self.account_names.get(&key) {
                generic_candidates.extend(ids.iter().copied());
            }
        }
        candidates.extend(generic_candidates);
        self.unique_target("account", "account", candidates)
    }

    pub(crate) fn resolve_party(&self, payload: &Value) -> laravel::Result<Option<LineReference>> {
        let mut candidates = BTreeSet::new();
        let mut saw_evidence = false;
        for (aliases, party_type) in [
            (vec!["customer", "customer_name"], "customer"),
            (vec!["vendor", "vendor_name", "supplier"], "vendor"),
            (vec!["employee", "employee_name"], "employee"),
        ] {
            for value in text_values(payload, &aliases) {
                saw_evidence = true;
                let key = (party_type.to_string(), canonical_mapping_text(&value));
                if let Some(ids) = self.party_names.get(&key) {
                    candidates.extend(ids.iter().copied());
                }
            }
        }
        for value in text_values(payload, &["party", "party_name", "payee", "payee_name", "name"]) {
            saw_evidence = true;
            let name = canonical_mapping_text(&value);
            for ((_, party_name), ids) in self.party_names.range(..) {
                if *party_name == name {
                    candidates.extend(ids.iter().copied());
                }
            }
        }
        for value in text_values(payload, &["party_tax_id", "tax_id", "tin"]) {
            saw_evidence = true;
            if let Some(ids) = self.party_tax_ids.get(&canonical_mapping_text(&value)) {
                candidates.extend(ids.iter().copied());
            }
        }
        if saw_evidence && candidates.is_empty() {
            return Err(unprocessable(
                "migration journal party evidence has no uniquely mapped party target",
            ));
        }
        self.unique_target("party", "party", candidates)
    }

    pub(crate) fn resolve_tax_code(&self, payload: &Value) -> laravel::Result<Option<LineReference>> {
        let mut candidates = BTreeSet::new();
        let values = text_values(payload, &["tax_code", "tax_code_id", "tax_code_name", "tax_name"]);
        let saw_evidence = !values.is_empty();
        for value in values {
            let key = canonical_mapping_text(&value);
            if let Some(ids) = self.tax_codes.get(&key) {
                candidates.extend(ids.iter().copied());
            }
            if let Some(ids) = self.tax_names.get(&key) {
                candidates.extend(ids.iter().copied());
            }
        }
        if saw_evidence && candidates.is_empty() {
            return Err(unprocessable(
                "migration journal tax evidence has no uniquely mapped tax-code target",
            ));
        }
        self.unique_target("tax_code", "tax_code", candidates)
    }

    pub(crate) fn resolve_dimensions(
        &self,
        payload: &Value,
    ) -> laravel::Result<(Option<LineReference>, Option<LineReference>)> {
        let class = self.resolve_dimension(payload, &["class", "class_name", "department", "project"], None)?;
        let location = self.resolve_dimension(payload, &["location", "location_name"], Some("location"))?;
        Ok((class, location))
    }

    fn resolve_dimension(
        &self,
        payload: &Value,
        aliases: &[&str],
        required_type: Option<&str>,
    ) -> laravel::Result<Option<LineReference>> {
        let mut candidates = BTreeSet::new();
        let values = text_values(payload, aliases);
        let saw_evidence = !values.is_empty();
        for value in values {
            let key = canonical_mapping_text(&value);
            for ((dimension_type, dimension_key), ids) in self.dimensions.range(..) {
                if *dimension_key == key && required_type.is_none_or(|required| dimension_type == required) {
                    candidates.extend(ids.iter().copied());
                }
            }
        }
        let role = if required_type == Some("location") {
            "location_dimension"
        } else {
            "dimension"
        };
        if saw_evidence && candidates.is_empty() {
            return Err(unprocessable(format!(
                "migration journal {role} evidence has no uniquely mapped dimension target"
            )));
        }
        self.unique_target("dimension", role, candidates)
    }

    pub(crate) fn canonical_dimension_identity_key(&self, target_id: Uuid) -> Option<String> {
        self.dimension_identity_keys
            .get(&target_id)
            .and_then(|keys| keys.iter().next())
            .map(|(dimension_type, key)| format!("{dimension_type}\u{001f}{key}"))
    }

    fn unique_target(
        &self,
        target_type: &'static str,
        link_role: &'static str,
        candidates: BTreeSet<Uuid>,
    ) -> laravel::Result<Option<LineReference>> {
        if candidates.len() > 1 {
            return Err(unprocessable(format!(
                "migration journal {target_type} reference resolves ambiguously to multiple mapped targets"
            )));
        }
        candidates
            .into_iter()
            .next()
            .map(|target_id| self.target(target_type, link_role, target_id))
            .transpose()
    }
}

impl ReferenceOwnershipRow {
    fn typed_target(&self) -> Option<(&'static str, Uuid)> {
        match self.target_type.as_str() {
            "account" => self.account_id.map(|id| ("account", id)),
            "party" => self.party_id.map(|id| ("party", id)),
            "tax_code" => self.tax_code_id.map(|id| ("tax_code", id)),
            "dimension" => self.dimension_id.map(|id| ("dimension", id)),
            _ => None,
        }
    }
}

fn text_values(payload: &Value, aliases: &[&str]) -> Vec<String> {
    aliases
        .iter()
        .filter_map(|alias| payload_text(payload, &[*alias]))
        .collect()
}

fn add_key<K: Ord + EmptyKey>(map: &mut BTreeMap<K, BTreeSet<Uuid>>, key: K, target_id: Uuid) {
    if !key.is_empty_key() {
        map.entry(key).or_default().insert(target_id);
    }
}

trait EmptyKey {
    fn is_empty_key(&self) -> bool;
}

impl EmptyKey for String {
    fn is_empty_key(&self) -> bool {
        self.is_empty()
    }
}

impl EmptyKey for (String, String) {
    fn is_empty_key(&self) -> bool {
        self.1.is_empty()
    }
}

fn collect_candidates(
    candidates: &mut BTreeSet<Uuid>,
    map: &BTreeMap<String, BTreeSet<Uuid>>,
    keys: impl Iterator<Item = String>,
) {
    for key in keys {
        if let Some(ids) = map.get(&key) {
            candidates.extend(ids.iter().copied());
        }
    }
}

fn materialize_journals(
    batch: &BatchRow,
    rows: Vec<JournalSourceRow>,
    resolver: &ReferenceResolver,
) -> laravel::Result<Vec<PlannedJournal>> {
    let mut journal_rows = Vec::new();
    let mut opening_rows = Vec::new();
    let mut archived_journal_count = 0usize;
    let mut malformed = Vec::new();
    for row in rows {
        let line = SourceLine {
            object_identity_id: row.object_identity_id,
            migration_object_id: row.migration_object_id,
            payload: row.canonical_payload_json,
            object_dedupe_sha256: row.object_dedupe_sha256,
            order: (String::new(), String::new(), 0, 0),
        };
        let line = SourceLine {
            order: source_order(&line.payload),
            ..line
        };
        let usable = row.presence_state == "present"
            && row.parse_status == "parsed"
            && row.normalization_status == "normalized"
            && !matches!(
                row.disposition.as_str(),
                "quarantined" | "unresolved" | "skipped_non_goal"
            );
        match row.source_object_type.as_str() {
            "journal_entry" if batch.migration_mode == "full_history" && usable => journal_rows.push(line),
            "opening_balance" if usable => opening_rows.push(line),
            "journal_entry" if batch.migration_mode == "full_history" => {
                malformed.push(format!("journal_entry:{}", line.object_identity_id));
            }
            "journal_entry" => archived_journal_count += 1,
            object_type => malformed.push(format!("{object_type}:{}", line.object_identity_id)),
        }
    }
    if batch.migration_mode == "full_history" && !malformed.is_empty() {
        return Err(unprocessable(format!(
            "full-history journal commit cannot be internally consistent while source objects are malformed or quarantined: {}",
            malformed.join(",")
        )));
    }
    if batch.migration_mode != "full_history" {
        let malformed_opening_count = malformed
            .iter()
            .filter(|value| value.starts_with("opening_balance:"))
            .count();
        if malformed_opening_count > 0 {
            return Err(unprocessable(
                "opening-balance commit cannot proceed while opening-balance source objects are malformed or quarantined",
            ));
        }
    }
    if batch.migration_mode == "opening_balance_only" && archived_journal_count > 0 {
        return Err(unprocessable(
            "opening_balance_only mode cannot silently ignore journal-entry detail; use opening_balance_plus_archive for archived detail",
        ));
    }
    if batch.migration_mode == "full_history" && !opening_rows.is_empty() {
        return Err(unprocessable(
            "full-history journal commit cannot silently ignore separate opening-balance source objects",
        ));
    }

    let mut planned = Vec::new();
    match batch.migration_mode.as_str() {
        "full_history" => {
            if journal_rows.is_empty() {
                return Err(unprocessable(
                    "full-history journal commit requires at least one normalized journal-entry source row",
                ));
            }
            planned.extend(materialize_grouped_journals(journal_rows, resolver, false, batch)?);
        }
        "opening_balance_plus_archive" | "opening_balance_only" => {
            if opening_rows.is_empty() {
                return Err(unprocessable(
                    "opening-balance migration mode requires at least one normalized opening-balance source row",
                ));
            }
            planned.push(materialize_opening_journal(opening_rows, resolver, batch)?);
        }
        mode => return Err(unprocessable(format!("unsupported migration mode {mode}"))),
    }

    validate_reversal_relationships(&mut planned)?;
    validate_batch_balances(&planned)?;
    Ok(order_reversal_dependencies(planned))
}

fn order_reversal_dependencies(planned: Vec<PlannedJournal>) -> Vec<PlannedJournal> {
    let indexes = planned
        .iter()
        .enumerate()
        .map(|(index, journal)| (journal.group_key.clone(), index))
        .collect::<BTreeMap<_, _>>();
    let mut emitted = vec![false; planned.len()];
    let mut ordered = Vec::with_capacity(planned.len());
    for index in 0..planned.len() {
        emit_journal(index, &planned, &indexes, &mut emitted, &mut ordered);
    }
    ordered
}

fn emit_journal(
    index: usize,
    planned: &[PlannedJournal],
    indexes: &BTreeMap<String, usize>,
    emitted: &mut [bool],
    ordered: &mut Vec<PlannedJournal>,
) {
    if emitted[index] {
        return;
    }
    if let PlannedState::Reversal(target) = &planned[index].state
        && let Some(target_index) = indexes.get(target).copied()
    {
        emit_journal(target_index, planned, indexes, emitted, ordered);
    }
    emitted[index] = true;
    ordered.push(planned[index].clone());
}

fn materialize_grouped_journals(
    mut rows: Vec<SourceLine>,
    resolver: &ReferenceResolver,
    opening_balance: bool,
    batch: &BatchRow,
) -> laravel::Result<Vec<PlannedJournal>> {
    rows.sort_by(|left, right| left.order.cmp(&right.order));
    let mut grouped: BTreeMap<String, Vec<SourceLine>> = BTreeMap::new();
    for row in rows {
        let Some(key) = grouping_key(&row.payload)? else {
            return Err(unprocessable(format!(
                "normalized journal source object {} is missing its deterministic grouping key",
                row.object_identity_id
            )));
        };
        if key.len() > 512 {
            return Err(unprocessable(
                "migration journal grouping key exceeds the bounded 512-byte lineage representation",
            ));
        }
        grouped.entry(key).or_default().push(row);
    }
    grouped
        .into_iter()
        .map(|(group_key, lines)| materialize_group(group_key, lines, resolver, opening_balance, batch))
        .collect()
}

fn materialize_group(
    group_key: String,
    lines: Vec<SourceLine>,
    resolver: &ReferenceResolver,
    opening_balance: bool,
    batch: &BatchRow,
) -> laravel::Result<PlannedJournal> {
    let strong_evidence = lines
        .iter()
        .map(|line| strong_grouping_key_evidence(&line.payload))
        .collect::<laravel::Result<Vec<_>>>()?;
    let strong_key_count = strong_evidence.iter().flatten().count();
    if strong_key_count > 0 && strong_key_count != lines.len() {
        return Err(unprocessable(format!(
            "journal group {group_key} mixes strong transaction identity and weak reference-only grouping evidence"
        )));
    }
    let strong_aliases = strong_evidence
        .iter()
        .flatten()
        .map(|(alias, _)| *alias)
        .collect::<BTreeSet<_>>();
    if strong_aliases.len() > 1 {
        return Err(unprocessable(format!(
            "journal group {group_key} mixes different strong transaction identity fields"
        )));
    }
    let mut planned_lines = Vec::with_capacity(lines.len());
    for line in &lines {
        planned_lines.push(plan_line(line, resolver)?);
    }
    let entry_date = group_date(&lines, &group_key)?;
    let currency_code = group_currency(&lines, batch, &group_key)?;
    let exchange_rate = group_exchange_rate(&lines, &currency_code, &batch.functional_currency, &group_key)?;
    validate_transaction_kind(&lines, &group_key)?;
    let lifecycle = group_state(&lines, &group_key)?;
    let description = lines
        .iter()
        .find_map(|line| payload_text(&line.payload, &["memo", "description", "narration"]))
        .unwrap_or_else(|| format!("QuickBooks migration journal {group_key}"));
    let mut reference_evidence = BTreeSet::new();
    for line in &lines {
        if let Some(reference) = payload_text(&line.payload, &["reference"]) {
            reference_evidence.insert(reference);
        }
    }
    if reference_evidence.len() > 1 {
        return Err(unprocessable(format!(
            "journal group {group_key} contains conflicting reference evidence"
        )));
    }
    let reference = reference_evidence.into_iter().next().or_else(|| {
        lines
            .iter()
            .find_map(|line| payload_text(&line.payload, &["num", "journal_number", "journal_entry_number"]))
            .or_else(|| Some(group_key.clone()))
    });
    canonicalize_planned_line_order(&mut planned_lines);
    validate_group_balance(&planned_lines, &group_key)?;
    Ok(PlannedJournal {
        group_key,
        opening_balance,
        entry_date,
        description,
        reference,
        currency_code,
        exchange_rate,
        state: lifecycle.state,
        reversed_evidence: lifecycle.reversed_evidence,
        lines: planned_lines,
    })
}

fn materialize_opening_journal(
    mut rows: Vec<SourceLine>,
    resolver: &ReferenceResolver,
    batch: &BatchRow,
) -> laravel::Result<PlannedJournal> {
    rows.sort_by(|left, right| left.order.cmp(&right.order));
    let mut planned_lines = Vec::with_capacity(rows.len());
    for line in &rows {
        if let Some(date_text) = payload_text(&line.payload, &["date", "transaction_date", "txn_date", "as_of_date"]) {
            let date = parse_migration_date(&date_text)
                .map_err(|_| unprocessable("opening-balance source row has an invalid as-of date"))?;
            if date != batch.cutoff_date {
                return Err(unprocessable(format!(
                    "opening-balance source row date {date} does not match the adjudicated cutoff {}",
                    batch.cutoff_date
                )));
            }
        }
        planned_lines.push(plan_line(line, resolver)?);
    }
    let currency_code = group_currency(&rows, batch, OPENING_GROUP_KEY)?;
    let exchange_rate = group_exchange_rate(&rows, &currency_code, &batch.functional_currency, OPENING_GROUP_KEY)?;
    canonicalize_planned_line_order(&mut planned_lines);
    validate_group_balance(&planned_lines, OPENING_GROUP_KEY)?;
    let mut opening_grains = BTreeSet::new();
    for line in &planned_lines {
        let grain = json!({
            "account_id": line.input.account_id,
            "dimension_id": line.input.dimension_id,
            "location_dimension_id": line.location_dimension_id,
            "party_id": line.input.party_id,
            "tax_code_id": line.input.tax_code_id,
        })
        .to_string();
        if !opening_grains.insert(grain) {
            return Err(unprocessable(
                "opening-balance source rows contain duplicate account/dimension grains; consolidate or disambiguate them explicitly",
            ));
        }
    }
    Ok(PlannedJournal {
        group_key: OPENING_GROUP_KEY.to_string(),
        opening_balance: true,
        entry_date: batch.cutoff_date,
        description: format!("QuickBooks migration opening balances as of {}", batch.cutoff_date),
        reference: Some(format!("QB-OPENING-{}", batch.cutoff_date)),
        currency_code,
        exchange_rate,
        state: PlannedState::Normal,
        reversed_evidence: None,
        lines: planned_lines,
    })
}

fn has_home_amount_evidence(payload: &Value) -> bool {
    ["normalized", "fields"].iter().any(|container| {
        payload[*container].as_object().is_some_and(|object| {
            object.iter().any(|(key, value)| {
                value.as_str().is_some_and(|raw| !raw.trim().is_empty())
                    && (key.contains("home") || key.contains("functional"))
                    && (key.contains("debit") || key.contains("credit") || key.contains("amount"))
            })
        })
    })
}

fn plan_line(line: &SourceLine, resolver: &ReferenceResolver) -> laravel::Result<PlannedLine> {
    let debit_text = payload_text(&line.payload, &["debit"]);
    let credit_text = payload_text(&line.payload, &["credit"]);
    if debit_text.is_none() && credit_text.is_none() {
        return Err(unprocessable(format!(
            "journal source object {} has neither explicit debit nor explicit credit evidence",
            line.object_identity_id
        )));
    }
    let zero = Decimal::from(0_i64);
    let debit = debit_text
        .as_deref()
        .map(|value| exact_scale8_decimal(value, "debit"))
        .transpose()?
        .unwrap_or_else(|| zero.clone());
    let credit = credit_text
        .as_deref()
        .map(|value| exact_scale8_decimal(value, "credit"))
        .transpose()?
        .unwrap_or_else(|| zero.clone());
    if debit < zero || credit < zero {
        return Err(unprocessable("migration journal line amounts cannot be negative"));
    }
    if debit == zero && credit == zero {
        return Err(unprocessable(
            "migration journal line cannot have zero debit and zero credit",
        ));
    }
    if debit > zero && credit > zero {
        return Err(unprocessable(
            "migration journal line cannot have both debit and credit amounts",
        ));
    }
    if has_home_amount_evidence(&line.payload) {
        return Err(unprocessable(format!(
            "journal source object {} carries source home/functional amount evidence that cannot be validated without duplicating ledger conversion rules",
            line.object_identity_id
        )));
    }

    let account = resolver.resolve_account(&line.payload)?.ok_or_else(|| {
        unprocessable(format!(
            "journal source object {} has no uniquely mapped account target",
            line.object_identity_id
        ))
    })?;
    let party = resolver.resolve_party(&line.payload)?;
    let tax_code = resolver.resolve_tax_code(&line.payload)?;
    let (dimension, location_dimension) = resolver.resolve_dimensions(&line.payload)?;
    let canonical_location_key = location_dimension
        .as_ref()
        .map(|reference| {
            resolver
                .canonical_dimension_identity_key(reference.target_id)
                .ok_or_else(|| {
                    laravel::Error::msg(
                        "mapped journal location dimension is missing canonical immutable identity evidence",
                    )
                })
        })
        .transpose()?;
    let mut references = vec![account.clone()];
    if let Some(reference) = &party {
        references.push(reference.clone());
    }
    if let Some(reference) = &tax_code {
        references.push(reference.clone());
    }
    if let Some(reference) = &dimension {
        references.push(reference.clone());
    }
    if let Some(reference) = &location_dimension {
        references.push(reference.clone());
    }
    Ok(PlannedLine {
        source: line.clone(),
        input: JournalLineInput {
            account_id: account.target_id,
            description: payload_text(&line.payload, &["line_memo", "line_description", "memo", "description"]),
            debit,
            credit,
            party_id: party.as_ref().map(|reference| reference.target_id),
            tax_code_id: tax_code.as_ref().map(|reference| reference.target_id),
            dimension_id: dimension.as_ref().map(|reference| reference.target_id),
        },
        location_dimension_id: location_dimension.as_ref().map(|reference| reference.target_id),
        canonical_location_key,
        references,
    })
}

/// Canonically orders migration lines before they cross the ordinary journal-service boundary.
/// Location is currently the only attribute migration applies after `JournalService` returns, so it
/// is explicit here; any future post-applied attribute must be added before the stable source key.
/// The exact ascending order is: canonical resolved location-dimension identity (`None` before
/// `Some`), immutable source member name, immutable source sheet name, then the object dedupe hash
/// over all canonical row content. File row numbers, duplicate ordinals, artifact hashes, generated
/// target UUIDs, and input order are deliberately excluded. Rows identical in that evidence are
/// indistinguishable in every migration ledger effect and are therefore interchangeable.
fn canonicalize_planned_line_order(lines: &mut [PlannedLine]) {
    lines.sort_by(|left, right| {
        left.canonical_location_key
            .cmp(&right.canonical_location_key)
            .then_with(|| left.source.order.0.cmp(&right.source.order.0))
            .then_with(|| left.source.order.1.cmp(&right.source.order.1))
            .then_with(|| left.source.object_dedupe_sha256.cmp(&right.source.object_dedupe_sha256))
    });
}

fn assert_canonical_positional_line_pairing(
    planned_lines: &[PlannedLine],
    inserted_lines: &[crate::models::JournalLine],
    boundary: &'static str,
) -> laravel::Result<()> {
    if planned_lines.len() != inserted_lines.len() {
        return Err(laravel::Error::msg(format!(
            "migration journal {boundary} crossed the journal-service boundary with a changed line count"
        )));
    }
    for (index, (planned, inserted)) in planned_lines.iter().zip(inserted_lines.iter()).enumerate() {
        let expected_line_number = i32::try_from(index + 1)
            .map_err(|_| laravel::Error::msg("migration journal line count exceeds ledger representation"))?;
        if inserted.line_number != expected_line_number
            || inserted.account_id != planned.input.account_id
            || inserted.description != planned.input.description
            || inserted.party_id != planned.input.party_id
            || inserted.tax_code_id != planned.input.tax_code_id
            || inserted.dimension_id != planned.input.dimension_id
            || inserted.foreign_debit != planned.input.debit
            || inserted.foreign_credit != planned.input.credit
        {
            return Err(laravel::Error::msg(format!(
                "migration journal {boundary} line ordering changed across the journal-service boundary"
            )));
        }
    }
    Ok(())
}

pub(crate) fn group_date(lines: &[SourceLine], group_key: &str) -> laravel::Result<Date> {
    let mut dates = BTreeSet::new();
    for line in lines {
        let values = payload_text_values(&line.payload, &["date", "transaction_date", "txn_date"])
            .into_iter()
            .collect::<BTreeSet<_>>();
        if values.len() > 1 {
            return Err(unprocessable(format!(
                "journal group {group_key} has conflicting transaction date evidence"
            )));
        }
        let raw = values.into_iter().next().ok_or_else(|| {
            unprocessable(format!(
                "journal group {group_key} has a line missing its transaction date"
            ))
        })?;
        dates.insert(
            parse_migration_date(&raw)
                .map_err(|_| unprocessable(format!("journal group {group_key} has an invalid transaction date")))?,
        );
    }
    if dates.len() != 1 {
        return Err(unprocessable(format!(
            "journal group {group_key} contains conflicting transaction dates"
        )));
    }
    Ok(dates.into_iter().next().expect("one grouped date"))
}

pub(crate) fn group_currency(lines: &[SourceLine], batch: &BatchRow, group_key: &str) -> laravel::Result<String> {
    let mut currencies = BTreeSet::new();
    let mut explicit_currency_rows = 0usize;
    for line in lines {
        let values = payload_text_values(&line.payload, &["currency", "currency_code"])
            .into_iter()
            .collect::<BTreeSet<_>>();
        if values.len() > 1 {
            return Err(unprocessable(format!(
                "journal group {group_key} has conflicting currency evidence"
            )));
        }
        if values.is_empty() {
            currencies.insert(
                normalize_currency(&batch.functional_currency).map_err(|_| {
                    unprocessable(format!("journal group {group_key} uses an invalid ISO-4217 currency"))
                })?,
            );
            continue;
        }
        explicit_currency_rows += 1;
        let raw = values.into_iter().next().expect("one currency value");
        let currency = normalize_currency(&raw)
            .map_err(|_| unprocessable(format!("journal group {group_key} uses an invalid ISO-4217 currency")))?;
        currencies.insert(currency);
    }
    if explicit_currency_rows > 0 && explicit_currency_rows != lines.len() {
        return Err(unprocessable(format!(
            "journal group {group_key} mixes explicit and missing currency evidence"
        )));
    }
    if currencies.len() != 1 {
        return Err(unprocessable(format!(
            "journal group {group_key} contains conflicting currency evidence"
        )));
    }
    Ok(currencies.into_iter().next().expect("one grouped currency"))
}

pub(crate) fn group_exchange_rate(
    lines: &[SourceLine],
    currency_code: &str,
    functional_currency: &str,
    group_key: &str,
) -> laravel::Result<Option<Decimal>> {
    let mut rates = BTreeSet::new();
    let mut explicit_rate_rows = 0usize;
    for line in lines {
        let values = payload_text_values(&line.payload, &["rate", "exchange_rate"])
            .into_iter()
            .collect::<BTreeSet<_>>();
        if values.len() > 1 {
            return Err(unprocessable(format!(
                "journal group {group_key} has conflicting explicit exchange-rate evidence"
            )));
        }
        if let Some(raw) = values.into_iter().next() {
            explicit_rate_rows += 1;
            let rate = exact_scale8_decimal(&raw, "exchange_rate")?;
            if rate <= Decimal::from(0_i64) {
                return Err(unprocessable(format!(
                    "journal group {group_key} has a non-positive explicit exchange rate"
                )));
            }
            rates.insert(decimal_key(&rate));
        }
    }
    if explicit_rate_rows > 0 && explicit_rate_rows != lines.len() {
        return Err(unprocessable(format!(
            "journal group {group_key} mixes explicit and missing exchange-rate evidence"
        )));
    }
    if rates.len() > 1 {
        return Err(unprocessable(format!(
            "journal group {group_key} contains conflicting explicit exchange rates"
        )));
    }
    if currency_code == functional_currency {
        if rates.iter().any(|rate| rate != "1") {
            return Err(unprocessable(format!(
                "functional-currency journal group {group_key} cannot carry a non-one exchange rate"
            )));
        }
        return Ok(None);
    }
    let Some(rate) = rates.into_iter().next() else {
        return Err(unprocessable(format!(
            "foreign-currency journal group {group_key} requires explicit scale-8 exchange-rate evidence"
        )));
    };
    exact_scale8_decimal(&rate, "exchange_rate").map(Some)
}

pub(crate) fn validate_transaction_kind(lines: &[SourceLine], group_key: &str) -> laravel::Result<()> {
    for line in lines {
        if let Some(raw) = payload_text(&line.payload, &["transaction_type", "type"]) {
            let kind = canonical_mapping_text(&raw).replace([' ', '-'], "_");
            if !matches!(kind.as_str(), "journal" | "journal_entry" | "general_journal") {
                return Err(unprocessable(format!(
                    "journal group {group_key} has unsupported source transaction type {raw}; non-journal semantic conversion is out of scope"
                )));
            }
        }
    }
    Ok(())
}

pub(crate) struct GroupLifecycle {
    pub(crate) state: PlannedState,
    pub(crate) reversed_evidence: Option<bool>,
}

fn boolean_evidence(values: Vec<String>, group_key: &str, name: &str) -> laravel::Result<Option<bool>> {
    let mut evidence = BTreeSet::new();
    for value in values {
        match canonical_mapping_text(&value).as_str() {
            "true" | "yes" => {
                evidence.insert(true);
            }
            "false" | "no" => {
                evidence.insert(false);
            }
            _ => {
                return Err(unprocessable(format!(
                    "journal group {group_key} has ambiguous {name}-state evidence"
                )));
            }
        }
    }
    if evidence.len() > 1 {
        return Err(unprocessable(format!(
            "journal group {group_key} has conflicting {name}-state evidence"
        )));
    }
    Ok(evidence.into_iter().next())
}

pub(crate) fn group_state(lines: &[SourceLine], group_key: &str) -> laravel::Result<GroupLifecycle> {
    let mut statuses = BTreeSet::new();
    let mut voided_values = Vec::new();
    let mut reversed_values = Vec::new();
    let mut reversal_targets = BTreeSet::new();
    for line in lines {
        for status in payload_text_values(&line.payload, &["status", "state", "transaction_status"]) {
            statuses.insert(canonical_mapping_text(&status).replace([' ', '-'], "_"));
        }
        voided_values.extend(payload_text_values(&line.payload, &["voided", "is_voided"]));
        reversed_values.extend(payload_text_values(&line.payload, &["reversed", "is_reversed"]));
        for value in payload_text_values(
            &line.payload,
            &[
                "reversal_of",
                "reverses",
                "reverses_transaction_id",
                "reversal_of_transaction_id",
                "reversed_transaction_id",
                "reversal_of_journal_number",
            ],
        ) {
            reversal_targets.insert(value);
        }
    }
    if reversal_targets.len() > 1 {
        return Err(unprocessable(format!(
            "journal group {group_key} contains conflicting reversal target evidence"
        )));
    }
    if statuses.len() > 1 {
        return Err(unprocessable(format!(
            "journal group {group_key} contains conflicting explicit lifecycle states"
        )));
    }
    let voided_evidence = boolean_evidence(voided_values, group_key, "voided")?;
    let mut reversed_evidence = boolean_evidence(reversed_values, group_key, "reversed")?;
    let status = statuses.into_iter().next();
    let voided_by_status = matches!(status.as_deref(), Some("void" | "voided"));
    let reversal_status = matches!(status.as_deref(), Some("reversal" | "reversing"));
    let reversed_status = matches!(status.as_deref(), Some("reversed"));
    if let Some(ref status) = status
        && !matches!(
            status.as_str(),
            "posted"
                | "cleared"
                | "reconciled"
                | "closed"
                | "complete"
                | "completed"
                | "void"
                | "voided"
                | "reversal"
                | "reversing"
                | "reversed"
        )
    {
        return Err(unprocessable(format!(
            "journal group {group_key} has unsupported explicit lifecycle state {status}"
        )));
    }
    if voided_by_status {
        if voided_evidence == Some(false) {
            return Err(unprocessable(format!(
                "journal group {group_key} has conflicting voided-state evidence"
            )));
        }
    } else if voided_evidence == Some(true) && status.is_some() {
        return Err(unprocessable(format!(
            "journal group {group_key} has conflicting voided and lifecycle-state evidence"
        )));
    }
    if reversed_status {
        if reversed_evidence == Some(false) {
            return Err(unprocessable(format!(
                "journal group {group_key} has conflicting reversed-state evidence"
            )));
        }
        reversed_evidence = Some(true);
    } else if reversed_evidence == Some(true) && status.is_some() && !reversal_status {
        return Err(unprocessable(format!(
            "journal group {group_key} has conflicting reversed and lifecycle-state evidence"
        )));
    }
    let reversal_target = reversal_targets.into_iter().next();
    let voided = voided_evidence == Some(true) || voided_by_status;
    if voided && (reversal_target.is_some() || reversal_status || reversed_evidence == Some(true)) {
        return Err(unprocessable(format!(
            "journal group {group_key} has conflicting voided and reversal-state evidence"
        )));
    }
    if voided {
        return Ok(GroupLifecycle {
            state: PlannedState::Voided,
            reversed_evidence,
        });
    }
    if let Some(target) = reversal_target {
        if reversed_evidence == Some(true) {
            return Err(unprocessable(format!(
                "journal group {group_key} is an explicit reversal that is itself marked reversed; reversal chains are unsupported"
            )));
        }
        return Ok(GroupLifecycle {
            state: PlannedState::Reversal(target),
            reversed_evidence,
        });
    }
    if reversal_status {
        return Err(unprocessable(format!(
            "journal group {group_key} is marked as a reversal without explicit reversed-transaction lineage"
        )));
    }
    Ok(GroupLifecycle {
        state: PlannedState::Normal,
        reversed_evidence,
    })
}

fn validate_group_balance(lines: &[PlannedLine], group_key: &str) -> laravel::Result<()> {
    if lines.len() < 2 {
        return Err(unprocessable(format!(
            "journal group {group_key} has fewer than two source lines"
        )));
    }
    let zero = Decimal::from(0_i64);
    let mut debit = zero.clone();
    let mut credit = zero;
    for line in lines {
        debit = (&debit + &line.input.debit).round(MONEY_SCALE);
        credit = (&credit + &line.input.credit).round(MONEY_SCALE);
    }
    if debit != credit {
        return Err(unprocessable(format!(
            "journal group {group_key} is not exactly balanced at scale 8"
        )));
    }
    Ok(())
}

fn line_reversal_signature(
    account_id: Uuid,
    debit: &Decimal,
    credit: &Decimal,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    location_dimension_id: Option<Uuid>,
) -> String {
    dependency_input_sha256(&json!({
        "account_id": account_id,
        "credit": decimal_key(credit),
        "debit": decimal_key(debit),
        "dimension_id": dimension_id,
        "location_dimension_id": location_dimension_id,
        "party_id": party_id,
        "tax_code_id": tax_code_id,
    }))
}

fn planned_inverse_signature(line: &PlannedLine) -> String {
    dependency_input_sha256(&json!({
        "signature": line_reversal_signature(
            line.input.account_id,
            &line.input.credit,
            &line.input.debit,
            line.input.party_id,
            line.input.tax_code_id,
            line.input.dimension_id,
            line.location_dimension_id,
        ),
        "source_line_description": line.input.description,
    }))
}

fn planned_signature(line: &PlannedLine) -> String {
    dependency_input_sha256(&json!({
        "signature": line_reversal_signature(
            line.input.account_id,
            &line.input.debit,
            &line.input.credit,
            line.input.party_id,
            line.input.tax_code_id,
            line.input.dimension_id,
            line.location_dimension_id,
        ),
        "source_line_description": line.input.description,
    }))
}

fn validate_reversal_relationships(planned: &mut [PlannedJournal]) -> laravel::Result<()> {
    let indexes = planned
        .iter()
        .enumerate()
        .map(|(index, journal)| (journal.group_key.clone(), index))
        .collect::<BTreeMap<_, _>>();
    let mut original_has_reversal = BTreeSet::new();
    for journal in planned.iter() {
        let PlannedState::Reversal(target) = &journal.state else {
            continue;
        };
        let Some(target_index) = indexes.get(target).copied() else {
            return Err(unprocessable(format!(
                "reversal journal group {} references missing source journal group {target}",
                journal.group_key
            )));
        };
        if target_index == indexes[&journal.group_key] {
            return Err(unprocessable("a migration reversal journal cannot reverse itself"));
        }
        original_has_reversal.insert(target.clone());
        let original = &planned[target_index];
        if original.state != PlannedState::Normal {
            return Err(unprocessable(format!(
                "reversal journal group {} targets a source journal that is voided or itself a reversal",
                journal.group_key
            )));
        }
        if original.currency_code != journal.currency_code {
            return Err(unprocessable(format!(
                "reversal journal group {} currency does not match its explicit source journal",
                journal.group_key
            )));
        }
        if original.exchange_rate != journal.exchange_rate {
            return Err(unprocessable(format!(
                "reversal journal group {} exchange rate does not match its explicit source journal",
                journal.group_key
            )));
        }
        if journal.entry_date < original.entry_date {
            return Err(unprocessable(format!(
                "reversal journal group {} is dated before its explicit source journal",
                journal.group_key
            )));
        }
        let mut original_signatures = original.lines.iter().map(planned_inverse_signature).collect::<Vec<_>>();
        let mut reversal_signatures = journal.lines.iter().map(planned_signature).collect::<Vec<_>>();
        original_signatures.sort();
        reversal_signatures.sort();
        if original_signatures != reversal_signatures {
            return Err(unprocessable(format!(
                "reversal journal group {} is not the exact scale-8 inverse of its explicit source journal",
                journal.group_key
            )));
        }
    }
    for journal in planned.iter() {
        if journal.state != PlannedState::Normal {
            continue;
        }
        let has_reversal = original_has_reversal.contains(&journal.group_key);
        if journal.reversed_evidence == Some(true) && !has_reversal {
            return Err(unprocessable(format!(
                "journal group {} claims reversed state without an explicit reversing journal group",
                journal.group_key
            )));
        }
        if journal.reversed_evidence == Some(false) && has_reversal {
            return Err(unprocessable(format!(
                "journal group {} explicitly denies reversed state but has an explicit reversing journal group",
                journal.group_key
            )));
        }
    }
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    fn visit(
        index: usize,
        planned: &[PlannedJournal],
        indexes: &BTreeMap<String, usize>,
        visiting: &mut BTreeSet<usize>,
        visited: &mut BTreeSet<usize>,
    ) -> laravel::Result<()> {
        if visited.contains(&index) {
            return Ok(());
        }
        if !visiting.insert(index) {
            return Err(unprocessable("migration reversal lineage contains a cycle"));
        }
        if let PlannedState::Reversal(target) = &planned[index].state {
            let target_index = *indexes
                .get(target)
                .ok_or_else(|| unprocessable("migration reversal target is missing"))?;
            visit(target_index, planned, indexes, visiting, visited)?;
        }
        visiting.remove(&index);
        visited.insert(index);
        Ok(())
    }
    for index in 0..planned.len() {
        visit(index, planned, &indexes, &mut visiting, &mut visited)?;
    }
    Ok(())
}

fn validate_batch_balances(planned: &[PlannedJournal]) -> laravel::Result<()> {
    let zero = Decimal::from(0_i64);
    let mut debit = zero.clone();
    let mut credit = zero;
    for journal in planned {
        for line in &journal.lines {
            debit = (&debit + &line.input.debit).round(MONEY_SCALE);
            credit = (&credit + &line.input.credit).round(MONEY_SCALE);
        }
    }
    if debit != credit {
        return Err(unprocessable(
            "migration journal control group is not exactly balanced at scale 8",
        ));
    }
    Ok(())
}

/// Defense-in-depth for Q9: even though operational writers are hard-blocked after migration
/// onboarding, commit rechecks inside its serialized transaction that no production ledger or
/// committed bank/reconciliation effect exists. Migration staging rows are deliberately ignored
/// until they enter a committed state; this lane itself has not written any journals yet.
async fn assert_no_operational_ledger_effects(workspace_id: Uuid) -> laravel::Result<()> {
    let (journal_count, committed_ingestion_count, reconciliation_count, statement_line_count): (i64, i64, i64, i64) =
        db::query!(
            "SELECT
             (SELECT COUNT(*)::bigint FROM journal_headers WHERE workspace_id = {workspace_id}),
             (SELECT COUNT(*)::bigint FROM ingestion_items
              WHERE workspace_id = {workspace_id}
                AND commit_state IN ('journal_draft_committed', 'journal_post_committed', 'statement_line_committed')),
             (SELECT COUNT(*)::bigint FROM reconciliations WHERE workspace_id = {workspace_id}),
             (SELECT COUNT(*)::bigint FROM statement_lines WHERE workspace_id = {workspace_id})"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("operational ledger revalidation query missing"))?;
    if journal_count != 0 || committed_ingestion_count != 0 || reconciliation_count != 0 || statement_line_count != 0 {
        return Err(conflict(format!(
            "journal-history commit requires the migration workspace to remain empty of production ledger effects; found {journal_count} journals, {committed_ingestion_count} committed ingestion rows, {reconciliation_count} reconciliations, and {statement_line_count} statement lines"
        )));
    }
    Ok(())
}

async fn validate_materialized_batch(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    batch: &BatchRow,
    planned: &[PlannedJournal],
) -> laravel::Result<()> {
    let live_functional_currency: Option<String> =
        db::query!("SELECT functional_currency FROM workspaces WHERE id = {workspace_id} FOR SHARE")
            .scalar()
            .await?;
    if live_functional_currency.as_deref() != Some(batch.functional_currency.as_str()) {
        return Err(conflict(
            "workspace functional currency no longer matches the migration batch currency policy evidence",
        ));
    }
    for journal in planned {
        PeriodCloseService::assert_date_open(workspace_id, journal.entry_date)
            .await
            .map_err(|err| conflict(format!("migration journal posting violates period-lock policy: {err}")))?;
        validate_currency_approval(workspace_id, root_batch_id, &journal.currency_code).await?;
    }
    validate_reference_targets_active(workspace_id, planned).await?;
    if batch.migration_mode != "full_history" && !planned.iter().any(|journal| journal.opening_balance) {
        return Err(unprocessable(
            "opening-balance mode did not materialize its controlled opening journal",
        ));
    }
    Ok(())
}

async fn validate_currency_approval(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    currency_code: &str,
) -> laravel::Result<()> {
    let subject_key = format!("currency:{currency_code}");
    let approved = approved_policy_mapping_exists(workspace_id, root_batch_id, "currency", &subject_key).await?;
    if !approved {
        return Err(conflict(format!(
            "journal currency {currency_code} lacks an approved current currency-policy mapping"
        )));
    }
    Ok(())
}

async fn validate_reference_targets_active(workspace_id: Uuid, planned: &[PlannedJournal]) -> laravel::Result<()> {
    let mut references: BTreeMap<(&'static str, Uuid), (String, BTreeSet<&'static str>)> = BTreeMap::new();
    for journal in planned {
        for line in &journal.lines {
            for reference in &line.references {
                references
                    .entry((reference.target_type, reference.target_id))
                    .or_insert_with(|| (reference.target_hash_sha256.clone(), BTreeSet::new()))
                    .1
                    .insert(reference.link_role);
            }
        }
    }
    for ((target_type, target_id), (target_hash, roles)) in references {
        let Some((snapshot, active)) = load_reference_target_snapshot(workspace_id, target_type, target_id).await?
        else {
            return Err(conflict(format!(
                "mapped journal {target_type} target is missing or inactive"
            )));
        };
        if !active {
            return Err(conflict(format!(
                "mapped journal {target_type} target is missing or inactive"
            )));
        }
        if dependency_input_sha256(&snapshot) != target_hash {
            return Err(conflict(format!(
                "mapped journal {target_type} target no longer matches its immutable migration target hash evidence"
            )));
        }
        if target_type == "dimension" {
            let dimension_type = snapshot["dimension_type"].as_str().unwrap_or_default();
            if roles.contains("location_dimension") && dimension_type != "location" {
                return Err(conflict(
                    "mapped journal location dimension target does not have the Books location dimension type",
                ));
            }
            if roles.contains("dimension") && dimension_type == "location" {
                return Err(conflict(
                    "mapped journal class dimension target cannot use the Books location dimension type",
                ));
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
struct CommittedLine {
    source: SourceLine,
    journal_line: crate::models::JournalLine,
    journal_line_id: Uuid,
    line_number: i32,
    location_dimension_id: Option<Uuid>,
    references: Vec<LineReference>,
}

struct PostedJournal {
    planned_index: usize,
    journal_header_id: Uuid,
    entry_number: String,
    entry_date: Date,
    status: String,
    reverses_journal_id: Option<Uuid>,
    lines: Vec<CommittedLine>,
}

async fn post_materialized_journals(
    workspace_id: Uuid,
    batch_id: Uuid,
    functional_currency: &str,
    actor_user_id: i64,
    planned: &[PlannedJournal],
) -> laravel::Result<Vec<PostedJournal>> {
    let authority = MigrationJournalWriteAuthority::issue();
    let order = posting_order(planned)?;
    let indexes = planned
        .iter()
        .enumerate()
        .map(|(index, journal)| (journal.group_key.clone(), index))
        .collect::<BTreeMap<_, _>>();
    let mut posted_by_index: BTreeMap<usize, PostedJournal> = BTreeMap::new();
    for index in order {
        let journal = &planned[index];
        match &journal.state {
            PlannedState::Reversal(original_group_key) => {
                let original_index = *indexes
                    .get(original_group_key)
                    .ok_or_else(|| unprocessable("reversal source journal group missing during controlled posting"))?;
                let original = posted_by_index.get(&original_index).ok_or_else(|| {
                    unprocessable("reversal source journal was not posted before its explicit reversal")
                })?;
                let input = AmendJournalInput {
                    amendment_date: journal.entry_date,
                    reason: format!("QuickBooks migration reversal for source journal group {original_group_key}"),
                    replacement: None,
                };
                let result = JournalService::amend_migration_import_journal(
                    workspace_id,
                    functional_currency,
                    actor_user_id,
                    original.journal_header_id,
                    input,
                    crate::accounting::journal::MigrationJournalReversalMetadata {
                        description: Some(journal.description.clone()),
                        reference: journal.reference.clone(),
                    },
                    &authority,
                )
                .await
                .map_err(journal_domain_error)?;
                let reversal = result.reversal;
                let original_planned = &planned[original_index];
                let location_by_line_id = load_line_locations(workspace_id, &reversal.lines).await?;
                let lines =
                    match_reversal_committed_lines(journal, original_planned, &reversal.lines, &location_by_line_id)?;
                posted_by_index.insert(
                    index,
                    PostedJournal {
                        planned_index: index,
                        journal_header_id: reversal.header.id,
                        entry_number: reversal.header.entry_number,
                        entry_date: reversal.header.entry_date,
                        status: reversal.header.status,
                        reverses_journal_id: reversal.header.reverses_journal_id,
                        lines,
                    },
                );
            }
            PlannedState::Normal | PlannedState::Voided => {
                let key_hash = dependency_input_sha256(&json!(journal.group_key));
                let input = CreateJournalInput {
                    entry_date: journal.entry_date,
                    transaction_type: TransactionKind::Journal,
                    description: journal.description.clone(),
                    reference: journal.reference.clone(),
                    currency_code: journal.currency_code.clone(),
                    exchange_rate: journal.exchange_rate.clone(),
                    party_id: None,
                    idempotency_key: Some(format!("migration-journal:{batch_id}:{key_hash}")),
                    lines: journal.lines.iter().map(|line| line.input.clone()).collect(),
                };
                let draft = JournalService::create_migration_import_journal(
                    workspace_id,
                    functional_currency,
                    actor_user_id,
                    input,
                    false,
                    &authority,
                )
                .await
                .map_err(journal_domain_error)?;
                // Locations pair positionally only after proving that draft line numbers and immutable
                // line identity still exactly match the canonical order passed into JournalService.
                assert_canonical_positional_line_pairing(&journal.lines, &draft.lines, "draft creation")?;
                for (planned_line, inserted_line) in journal.lines.iter().zip(draft.lines.iter()) {
                    if let Some(location_dimension_id) = planned_line.location_dimension_id {
                        let line_id = inserted_line.id;
                        db::query!(
                            "UPDATE journal_lines
                             SET location_dimension_id = {location_dimension_id}, updated_at = now()
                             WHERE workspace_id = {workspace_id} AND id = {line_id}"
                        )
                        .update()
                        .await?;
                    }
                }
                let mut posted =
                    JournalService::post_migration_draft(workspace_id, actor_user_id, draft.header.id, &authority)
                        .await
                        .map_err(journal_domain_error)?;
                if journal.state == PlannedState::Voided {
                    posted = JournalService::void_migration_journal(
                        workspace_id,
                        actor_user_id,
                        draft.header.id,
                        &authority,
                    )
                    .await
                    .map_err(journal_domain_error)?;
                }
                let location_by_line_id = load_line_locations(workspace_id, &posted.lines).await?;
                assert_canonical_positional_line_pairing(&journal.lines, &posted.lines, "posting")?;
                let lines = journal
                    .lines
                    .iter()
                    .zip(posted.lines.iter())
                    .map(|(planned_line, inserted)| {
                        let actual_location_dimension_id =
                            location_by_line_id.get(&inserted.id).copied().unwrap_or(None);
                        if actual_location_dimension_id != planned_line.location_dimension_id {
                            return Err(laravel::Error::msg(
                                "migration journal location dimension was not preserved exactly on the posted line",
                            ));
                        }
                        Ok(CommittedLine {
                            source: planned_line.source.clone(),
                            journal_line: inserted.clone(),
                            journal_line_id: inserted.id,
                            line_number: inserted.line_number,
                            location_dimension_id: actual_location_dimension_id,
                            references: planned_line.references.clone(),
                        })
                    })
                    .collect::<laravel::Result<Vec<_>>>()?;
                posted_by_index.insert(
                    index,
                    PostedJournal {
                        planned_index: index,
                        journal_header_id: posted.header.id,
                        entry_number: posted.header.entry_number,
                        entry_date: posted.header.entry_date,
                        status: posted.header.status,
                        reverses_journal_id: posted.header.reverses_journal_id,
                        lines,
                    },
                );
            }
        }
    }
    Ok(posted_by_index.into_values().collect())
}

fn posting_order(planned: &[PlannedJournal]) -> laravel::Result<Vec<usize>> {
    let indexes = planned
        .iter()
        .enumerate()
        .map(|(index, journal)| (journal.group_key.clone(), index))
        .collect::<BTreeMap<_, _>>();
    fn visit(
        index: usize,
        planned: &[PlannedJournal],
        indexes: &BTreeMap<String, usize>,
        state: &mut HashMap<usize, u8>,
        output: &mut Vec<usize>,
    ) -> laravel::Result<()> {
        match state.get(&index).copied().unwrap_or(0) {
            2 => return Ok(()),
            1 => return Err(unprocessable("migration reversal posting order contains a cycle")),
            _ => {}
        }
        state.insert(index, 1);
        if let PlannedState::Reversal(target) = &planned[index].state {
            let target_index = *indexes
                .get(target)
                .ok_or_else(|| unprocessable("migration reversal target is missing"))?;
            visit(target_index, planned, indexes, state, output)?;
        }
        state.insert(index, 2);
        output.push(index);
        Ok(())
    }
    let mut state = HashMap::new();
    let mut output = Vec::new();
    for index in 0..planned.len() {
        visit(index, planned, &indexes, &mut state, &mut output)?;
    }
    Ok(output)
}

async fn load_line_locations(
    workspace_id: Uuid,
    lines: &[crate::models::JournalLine],
) -> laravel::Result<HashMap<Uuid, Option<Uuid>>> {
    let mut locations = HashMap::with_capacity(lines.len());
    for line in lines {
        let line_id = line.id;
        let location: Option<Option<Uuid>> = db::query!(
            "SELECT location_dimension_id FROM journal_lines WHERE workspace_id = {workspace_id} AND id = {line_id}"
        )
        .scalar()
        .await?;
        let Some(location_dimension_id) = location else {
            return Err(laravel::Error::msg(
                "migration journal line disappeared inside its transaction",
            ));
        };
        locations.insert(line_id, location_dimension_id);
    }
    Ok(locations)
}

fn match_reversal_committed_lines(
    reversal: &PlannedJournal,
    original: &PlannedJournal,
    reversal_lines: &[crate::models::JournalLine],
    location_by_line_id: &HashMap<Uuid, Option<Uuid>>,
) -> laravel::Result<Vec<CommittedLine>> {
    let mut used_originals = vec![false; original.lines.len()];
    let mut committed = Vec::with_capacity(reversal.lines.len());
    for reversal_source in &reversal.lines {
        let signature = planned_signature(reversal_source);
        let mut matched = None;
        for (original_index, original_line) in original.lines.iter().enumerate() {
            if !used_originals[original_index] && planned_inverse_signature(original_line) == signature {
                matched = Some(original_index);
                break;
            }
        }
        let Some(original_index) = matched else {
            return Err(unprocessable(
                "explicit reversal source line no longer matches the validated inverse line multiset",
            ));
        };
        used_originals[original_index] = true;
        let target = reversal_lines.get(original_index).ok_or_else(|| {
            laravel::Error::msg("reversal journal line count changed inside existing amendment machinery")
        })?;
        let actual_location_dimension_id = location_by_line_id.get(&target.id).copied().unwrap_or(None);
        if actual_location_dimension_id != reversal_source.location_dimension_id {
            return Err(laravel::Error::msg(
                "migration reversal location dimension was not preserved exactly on the posted line",
            ));
        }
        committed.push(CommittedLine {
            source: reversal_source.source.clone(),
            journal_line: target.clone(),
            journal_line_id: target.id,
            line_number: target.line_number,
            location_dimension_id: actual_location_dimension_id,
            references: reversal_source.references.clone(),
        });
    }
    Ok(committed)
}

async fn assert_import_sources(workspace_id: Uuid, posted: &[PostedJournal]) -> laravel::Result<()> {
    for journal in posted {
        let header_id = journal.journal_header_id;
        let source: Option<String> =
            db::query!("SELECT source FROM journal_headers WHERE workspace_id = {workspace_id} AND id = {header_id}")
                .scalar()
                .await?
                .flatten();
        if source.as_deref() != Some("import") {
            return Err(laravel::Error::msg(
                "migration journal header lost immutable import source metadata",
            ));
        }
    }
    Ok(())
}

struct LineageOutcome {
    planned_index: usize,
    line_link_ids: BTreeMap<Uuid, Vec<Uuid>>,
    target_link_count: i64,
}

#[derive(db::FromRow)]
pub(crate) struct JournalHeaderSnapshot {
    pub(crate) entry_number: String,
    pub(crate) entry_date: Date,
    pub(crate) transaction_type: String,
    pub(crate) status: String,
    pub(crate) description: String,
    pub(crate) reference: Option<String>,
    pub(crate) currency_code: String,
    pub(crate) party_id: Option<Uuid>,
    pub(crate) reverses_journal_id: Option<Uuid>,
    pub(crate) reversed_by_journal_id: Option<Uuid>,
    pub(crate) amendment_reason: Option<String>,
    pub(crate) source: String,
}

async fn load_header_snapshot(workspace_id: Uuid, journal_header_id: Uuid) -> laravel::Result<JournalHeaderSnapshot> {
    db::query!(
        "SELECT entry_number, entry_date, transaction_type, status, description, reference,
                currency_code, party_id, reverses_journal_id, reversed_by_journal_id, amendment_reason, source
         FROM journal_headers
         WHERE workspace_id = {workspace_id} AND id = {journal_header_id}"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::Error::msg("migration journal header disappeared inside its transaction"))
}

pub(crate) fn journal_header_target_hash(header: &JournalHeaderSnapshot) -> String {
    dependency_input_sha256(&json!({
        "amendment_reason": header.amendment_reason,
        "currency_code": header.currency_code,
        "description": header.description,
        "entry_date": header.entry_date.to_string(),
        "entry_number": header.entry_number,
        "party_id": header.party_id,
        "reference": header.reference,
        "reversed_by_journal_id": header.reversed_by_journal_id,
        "reverses_journal_id": header.reverses_journal_id,
        "source": header.source,
        "status": header.status,
        "transaction_type": header.transaction_type,
    }))
}

pub(crate) struct JournalLineTargetEvidence {
    pub(crate) account_id: Uuid,
    pub(crate) credit: Decimal,
    pub(crate) currency_code: String,
    pub(crate) debit: Decimal,
    pub(crate) description: Option<String>,
    pub(crate) dimension_id: Option<Uuid>,
    pub(crate) exchange_rate: Decimal,
    pub(crate) foreign_credit: Decimal,
    pub(crate) foreign_debit: Decimal,
    pub(crate) journal_header_id: Uuid,
    pub(crate) line_number: i32,
    pub(crate) location_dimension_id: Option<Uuid>,
    pub(crate) party_id: Option<Uuid>,
    pub(crate) tax_code_id: Option<Uuid>,
}

pub(crate) fn journal_line_target_hash_evidence(evidence: &JournalLineTargetEvidence) -> String {
    dependency_input_sha256(&json!({
        "account_id": evidence.account_id,
        "credit": decimal_key(&evidence.credit),
        "currency_code": evidence.currency_code,
        "debit": decimal_key(&evidence.debit),
        "description": evidence.description,
        "dimension_id": evidence.dimension_id,
        "exchange_rate": decimal_key(&evidence.exchange_rate),
        "foreign_credit": decimal_key(&evidence.foreign_credit),
        "foreign_debit": decimal_key(&evidence.foreign_debit),
        "journal_header_id": evidence.journal_header_id,
        "line_number": evidence.line_number,
        "location_dimension_id": evidence.location_dimension_id,
        "party_id": evidence.party_id,
        "tax_code_id": evidence.tax_code_id,
    }))
}

fn journal_line_target_hash(line: &CommittedLine) -> String {
    let model = &line.journal_line;
    journal_line_target_hash_evidence(&JournalLineTargetEvidence {
        account_id: model.account_id,
        credit: model.credit.clone(),
        currency_code: model.currency_code.clone(),
        debit: model.debit.clone(),
        description: model.description.clone(),
        dimension_id: model.dimension_id,
        exchange_rate: model.exchange_rate.clone(),
        foreign_credit: model.foreign_credit.clone(),
        foreign_debit: model.foreign_debit.clone(),
        journal_header_id: model.journal_header_id,
        line_number: model.line_number,
        location_dimension_id: line.location_dimension_id,
        party_id: model.party_id,
        tax_code_id: model.tax_code_id,
    })
}

async fn write_target_lineage(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
    planned: &[PlannedJournal],
    posted: &[PostedJournal],
) -> laravel::Result<Vec<LineageOutcome>> {
    let mut outcomes = Vec::with_capacity(posted.len());
    for posted_journal in posted {
        let plan = &planned[posted_journal.planned_index];
        let header = load_header_snapshot(workspace_id, posted_journal.journal_header_id).await?;
        if header.source != "import" {
            return Err(laravel::Error::msg(
                "migration journal header source is not immutable import evidence",
            ));
        }
        let header_hash = journal_header_target_hash(&header);
        let reason = format!("journal-history commit group {}", plan.group_key);
        let original_header_hash = if let PlannedState::Reversal(_) = &plan.state {
            let Some(original_id) = posted_journal.reverses_journal_id else {
                return Err(laravel::Error::msg(
                    "migration reversal journal is missing its reversal target",
                ));
            };
            Some((
                original_id,
                journal_header_target_hash(&load_header_snapshot(workspace_id, original_id).await?),
            ))
        } else {
            None
        };
        let mut line_link_ids = BTreeMap::new();
        let mut target_link_count = 0_i64;
        for (line_index, line) in posted_journal.lines.iter().enumerate() {
            let mut ids = Vec::new();
            let line_hash = journal_line_target_hash(line);
            ids.push(
                insert_target_link(
                    workspace_id,
                    line.source.object_identity_id,
                    line.source.migration_object_id,
                    "ownership",
                    "journal_line",
                    LINK_ROLE_PRIMARY,
                    line.journal_line_id,
                    "created",
                    Some(&line_hash),
                    &reason,
                    operation_id,
                    actor_user_id,
                    correlation_id,
                )
                .await?,
            );
            target_link_count += 1;
            if line_index == 0 {
                ids.push(
                    insert_target_link(
                        workspace_id,
                        line.source.object_identity_id,
                        line.source.migration_object_id,
                        "ownership",
                        "journal_header",
                        LINK_ROLE_PRIMARY,
                        posted_journal.journal_header_id,
                        "created",
                        Some(&header_hash),
                        &reason,
                        operation_id,
                        actor_user_id,
                        correlation_id,
                    )
                    .await?,
                );
                target_link_count += 1;
            }
            ids.push(
                insert_target_link(
                    workspace_id,
                    line.source.object_identity_id,
                    line.source.migration_object_id,
                    "evidence",
                    "journal_header",
                    "journal_header",
                    posted_journal.journal_header_id,
                    "evidenced",
                    Some(&header_hash),
                    &reason,
                    operation_id,
                    actor_user_id,
                    correlation_id,
                )
                .await?,
            );
            target_link_count += 1;
            if let Some((original_id, original_hash)) = &original_header_hash {
                ids.push(
                    insert_target_link(
                        workspace_id,
                        line.source.object_identity_id,
                        line.source.migration_object_id,
                        "evidence",
                        "journal_header",
                        "reversed_journal",
                        *original_id,
                        "evidenced",
                        Some(original_hash),
                        &reason,
                        operation_id,
                        actor_user_id,
                        correlation_id,
                    )
                    .await?,
                );
                target_link_count += 1;
            }
            for reference in &line.references {
                ids.push(
                    insert_target_link(
                        workspace_id,
                        line.source.object_identity_id,
                        line.source.migration_object_id,
                        "usage",
                        reference.target_type,
                        reference.link_role,
                        reference.target_id,
                        "referenced",
                        Some(&reference.target_hash_sha256),
                        &reason,
                        operation_id,
                        actor_user_id,
                        correlation_id,
                    )
                    .await?,
                );
                target_link_count += 1;
            }
            ids.sort();
            line_link_ids.insert(line.source.object_identity_id, ids);
        }
        outcomes.push(LineageOutcome {
            planned_index: posted_journal.planned_index,
            line_link_ids,
            target_link_count,
        });
    }
    let _ = batch_id;
    Ok(outcomes)
}

#[derive(db::FromRow)]
struct LinkHeadRow {
    id: Uuid,
    link_version: i32,
}

#[allow(clippy::too_many_arguments)]
async fn insert_target_link(
    workspace_id: Uuid,
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    link_kind: &str,
    target_type: &str,
    link_role: &str,
    target_id: Uuid,
    action: &str,
    target_hash_sha256: Option<&str>,
    reason: &str,
    operation_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<Uuid> {
    let latest: Option<LinkHeadRow> = db::query!(
        "SELECT id, link_version
         FROM migration_target_links
         WHERE workspace_id = {workspace_id}
           AND object_identity_id = {object_identity_id}
           AND link_kind = {link_kind}
           AND target_type = {target_type}
           AND link_role = {link_role}
         ORDER BY link_version DESC
         LIMIT 1"
    )
    .select_one_as()
    .await?;
    let link_version = latest.as_ref().map(|row| row.link_version + 1).unwrap_or(1);
    let supersedes_link_id = latest.as_ref().map(|row| row.id);
    let id = str::uuid();
    db::query!(
        "INSERT INTO migration_target_links (
             id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
             link_version, supersedes_link_id, account_id, party_id, tax_code_id, dimension_id,
             journal_header_id, journal_line_id, target_hash_sha256, action, assertion_state,
             reason, operation_id, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {id}, {workspace_id}, {object_identity_id}, {migration_object_id}, {link_kind}, {target_type}, {link_role},
             {link_version}, {supersedes_link_id},
             CASE WHEN {target_type} = 'account' THEN {target_id} ELSE NULL END,
             CASE WHEN {target_type} = 'party' THEN {target_id} ELSE NULL END,
             CASE WHEN {target_type} = 'tax_code' THEN {target_id} ELSE NULL END,
             CASE WHEN {target_type} = 'dimension' THEN {target_id} ELSE NULL END,
             CASE WHEN {target_type} = 'journal_header' THEN {target_id} ELSE NULL END,
             CASE WHEN {target_type} = 'journal_line' THEN {target_id} ELSE NULL END,
             {target_hash_sha256}, {action}, 'linked',
             {reason}, {operation_id}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    Ok(id)
}

struct CommitOperationContext {
    batch_id: Uuid,
    operation_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
}

async fn write_object_outcomes(
    workspace_id: Uuid,
    operation: &CommitOperationContext,
    batch: &BatchRow,
    planned: &[PlannedJournal],
    posted: &[PostedJournal],
    lineage: &[LineageOutcome],
) -> laravel::Result<i64> {
    let lineage_by_plan = lineage
        .iter()
        .map(|outcome| (outcome.planned_index, outcome))
        .collect::<BTreeMap<_, _>>();
    for posted_journal in posted {
        let plan = &planned[posted_journal.planned_index];
        let lineage_outcome = lineage_by_plan
            .get(&posted_journal.planned_index)
            .ok_or_else(|| laravel::Error::msg("migration journal lineage outcome missing"))?;
        for line in &posted_journal.lines {
            let mut target_link_ids = lineage_outcome
                .line_link_ids
                .get(&line.source.object_identity_id)
                .cloned()
                .ok_or_else(|| laravel::Error::msg("migration journal line lineage links missing"))?;
            target_link_ids.sort();
            let reversal_of_group_key = match &plan.state {
                PlannedState::Reversal(target) => Some(target.clone()),
                _ => None,
            };
            let metadata = json!({
                "entry_date": posted_journal.entry_date.to_string(),
                "entry_number": posted_journal.entry_number,
                "group_key": plan.group_key,
                "journal_header_id": posted_journal.journal_header_id,
                "journal_line_id": line.journal_line_id,
                "journal_status": posted_journal.status,
                "line_number": line.line_number,
                "opening_balance": plan.opening_balance,
                "operation_id": operation.operation_id,
                "reversal_of_group_key": reversal_of_group_key,
                "reverses_journal_id": posted_journal.reverses_journal_id,
                "target_link_ids": target_link_ids,
            });
            write_object_outcome(
                workspace_id,
                operation.batch_id,
                line.source.object_identity_id,
                line.source.migration_object_id,
                "committed",
                "journal-history commit",
                metadata,
                operation.actor_user_id,
                operation.correlation_id,
            )
            .await?;
        }
    }

    let mut archived_count = 0_i64;
    if batch.migration_mode == "opening_balance_plus_archive" {
        let rows = load_journal_source_rows(workspace_id, operation.batch_id).await?;
        for row in rows.into_iter().filter(|row| row.source_object_type == "journal_entry") {
            let usable = row.presence_state == "present"
                && row.parse_status == "parsed"
                && row.normalization_status == "normalized"
                && !matches!(
                    row.disposition.as_str(),
                    "quarantined" | "unresolved" | "skipped_non_goal"
                );
            if !usable {
                continue;
            }
            let metadata = json!({
                "archived_detail": true,
                "operation_id": operation.operation_id,
                "reason": "opening_balance_plus_archive preserves immutable journal detail without posting transaction history",
            });
            write_object_outcome(
                workspace_id,
                operation.batch_id,
                row.object_identity_id,
                row.migration_object_id,
                "lossy_journal_only",
                "journal-history opening-plus-archive detail preservation",
                metadata,
                operation.actor_user_id,
                operation.correlation_id,
            )
            .await?;
            archived_count += 1;
        }
    }
    Ok(archived_count)
}

#[allow(clippy::too_many_arguments)]
async fn write_object_outcome(
    workspace_id: Uuid,
    batch_id: Uuid,
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    next_disposition: &str,
    reason: &str,
    metadata: Value,
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<()> {
    let outcome_event_id = str::uuid();
    db::query!(
        "INSERT INTO migration_object_events (
             id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
             reason, metadata, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {outcome_event_id}, {workspace_id}, {object_identity_id}, {migration_object_id}, {batch_id}, 'commit_outcome',
             {reason}, {metadata}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    let previous: Option<String> = db::query!(
        "SELECT disposition FROM migration_object_states
         WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
    )
    .scalar()
    .await?;
    let Some(previous_disposition) = previous else {
        return Err(laravel::Error::msg("migration journal source object state missing"));
    };
    if previous_disposition == next_disposition {
        return Ok(());
    }
    let event_id = str::uuid();
    db::query!(
        "INSERT INTO migration_object_events (
             id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
             previous_disposition, next_disposition, reason, metadata, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {event_id}, {workspace_id}, {object_identity_id}, {migration_object_id}, {batch_id}, 'disposition_change',
             {previous_disposition}, {next_disposition}, {reason}, {metadata}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_object_states
         SET disposition = {next_disposition}, version = version + 1, updated_at = now(), correlation_id = {correlation_id}
         WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
    )
    .statement()
    .await?;
    Ok(())
}

fn build_outcomes(
    planned: &[PlannedJournal],
    posted: &[PostedJournal],
    lineage: &[LineageOutcome],
) -> Vec<JournalHistoryCommitOutcome> {
    let lineage_by_plan = lineage
        .iter()
        .map(|outcome| (outcome.planned_index, outcome))
        .collect::<BTreeMap<_, _>>();
    posted
        .iter()
        .map(|posted_journal| {
            let plan = &planned[posted_journal.planned_index];
            let lineage_outcome = lineage_by_plan[&posted_journal.planned_index];
            let mut journal_line_ids = posted_journal
                .lines
                .iter()
                .map(|line| line.journal_line_id)
                .collect::<Vec<_>>();
            journal_line_ids.sort();
            let mut object_identity_ids = posted_journal
                .lines
                .iter()
                .map(|line| line.source.object_identity_id)
                .collect::<Vec<_>>();
            object_identity_ids.sort();
            let mut migration_object_ids = posted_journal
                .lines
                .iter()
                .map(|line| line.source.migration_object_id)
                .collect::<Vec<_>>();
            migration_object_ids.sort();
            JournalHistoryCommitOutcome {
                group_key: plan.group_key.clone(),
                journal_header_id: posted_journal.journal_header_id,
                journal_line_ids,
                object_identity_ids,
                migration_object_ids,
                entry_number: posted_journal.entry_number.clone(),
                entry_date: posted_journal.entry_date.to_string(),
                status: posted_journal.status.clone(),
                opening_balance: plan.opening_balance,
                reversal_of_group_key: match &plan.state {
                    PlannedState::Reversal(target) => Some(target.clone()),
                    _ => None,
                },
                reverses_journal_id: posted_journal.reverses_journal_id,
                line_count: posted_journal.lines.len() as i64,
                target_link_count: lineage_outcome.target_link_count,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn canonical_result_json(
    batch_id: Uuid,
    operation_id: Uuid,
    journal_count: i64,
    posted_count: i64,
    voided_count: i64,
    reversal_count: i64,
    line_count: i64,
    target_link_count: i64,
    archived_journal_object_count: i64,
    outcomes: &[JournalHistoryCommitOutcome],
) -> Value {
    json!({
        "archived_journal_object_count": archived_journal_object_count,
        "batch_id": batch_id,
        "commit_version": JOURNAL_HISTORY_VERSION,
        "journal_count": journal_count,
        "line_count": line_count,
        "operation_id": operation_id,
        "outcomes": outcomes.iter().map(|outcome| json!({
            "entry_date": outcome.entry_date,
            "entry_number": outcome.entry_number,
            "group_key": outcome.group_key,
            "journal_header_id": outcome.journal_header_id,
            "journal_line_ids": outcome.journal_line_ids,
            "line_count": outcome.line_count,
            "migration_object_ids": outcome.migration_object_ids,
            "object_identity_ids": outcome.object_identity_ids,
            "opening_balance": outcome.opening_balance,
            "reversal_of_group_key": outcome.reversal_of_group_key,
            "reverses_journal_id": outcome.reverses_journal_id,
            "status": outcome.status,
            "target_link_count": outcome.target_link_count,
        })).collect::<Vec<_>>(),
        "posted_count": posted_count,
        "reversal_count": reversal_count,
        "target_link_count": target_link_count,
        "voided_count": voided_count,
    })
}

#[derive(db::FromRow)]
struct ReplayOutcomeEventRow {
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    metadata: Value,
}

struct ReplayOutcomeBuilder {
    journal_header_id: Uuid,
    entry_number: String,
    entry_date: String,
    status: String,
    opening_balance: bool,
    reversal_of_group_key: Option<String>,
    reverses_journal_id: Option<Uuid>,
    journal_line_ids: Vec<Uuid>,
    object_identity_ids: Vec<Uuid>,
    migration_object_ids: Vec<Uuid>,
    target_link_count: i64,
}

async fn load_replay_result(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
    expected_result_sha256: Option<String>,
) -> laravel::Result<JournalHistoryCommitResult> {
    let operation_id_text = operation_id.to_string();
    let rows: Vec<ReplayOutcomeEventRow> = db::query!(
        "SELECT object_identity_id, migration_object_id, metadata
         FROM migration_object_events
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND event_type = 'commit_outcome'
           AND metadata->>'operation_id' = {operation_id_text}
         ORDER BY object_identity_id ASC, created_at ASC, id ASC"
    )
    .select_as()
    .await?;
    let mut groups: BTreeMap<String, ReplayOutcomeBuilder> = BTreeMap::new();
    let mut archived_count = 0_i64;
    for row in rows {
        if row.metadata["archived_detail"].as_bool() == Some(true) {
            archived_count += 1;
            continue;
        }
        let group_key = required_metadata_string(&row.metadata, "group_key")?;
        let journal_header_id = required_metadata_uuid(&row.metadata, "journal_header_id")?;
        let entry_number = required_metadata_string(&row.metadata, "entry_number")?;
        let entry_date = required_metadata_string(&row.metadata, "entry_date")?;
        let status = required_metadata_string(&row.metadata, "journal_status")?;
        let opening_balance = row.metadata["opening_balance"].as_bool().unwrap_or(false);
        let reversal_of_group_key = row.metadata["reversal_of_group_key"].as_str().map(str::to_string);
        let reverses_journal_id = row.metadata["reverses_journal_id"]
            .as_str()
            .map(str::parse::<Uuid>)
            .transpose()
            .map_err(|_| {
                laravel::Error::msg("immutable journal commit replay metadata has an invalid reversal journal id")
            })?;
        let journal_line_id = required_metadata_uuid(&row.metadata, "journal_line_id")?;
        let target_link_count = row.metadata["target_link_ids"]
            .as_array()
            .ok_or_else(|| laravel::Error::msg("immutable journal commit replay metadata is missing target link ids"))?
            .len() as i64;
        let builder = groups.entry(group_key).or_insert_with(|| ReplayOutcomeBuilder {
            journal_header_id,
            entry_number: entry_number.clone(),
            entry_date: entry_date.clone(),
            status: status.clone(),
            opening_balance,
            reversal_of_group_key: reversal_of_group_key.clone(),
            reverses_journal_id,
            journal_line_ids: Vec::new(),
            object_identity_ids: Vec::new(),
            migration_object_ids: Vec::new(),
            target_link_count: 0,
        });
        if builder.journal_header_id != journal_header_id
            || builder.entry_number != entry_number
            || builder.entry_date != entry_date
            || builder.status != status
            || builder.opening_balance != opening_balance
            || builder.reversal_of_group_key != reversal_of_group_key
            || builder.reverses_journal_id != reverses_journal_id
        {
            return Err(laravel::Error::msg(
                "immutable journal commit replay metadata is internally inconsistent",
            ));
        }
        builder.journal_line_ids.push(journal_line_id);
        builder.object_identity_ids.push(row.object_identity_id);
        builder.migration_object_ids.push(row.migration_object_id);
        builder.target_link_count += target_link_count;
    }
    let mut outcomes = groups
        .into_iter()
        .map(|(group_key, mut builder)| {
            builder.journal_line_ids.sort();
            builder.object_identity_ids.sort();
            builder.migration_object_ids.sort();
            let line_count = builder.journal_line_ids.len() as i64;
            JournalHistoryCommitOutcome {
                group_key,
                journal_header_id: builder.journal_header_id,
                journal_line_ids: builder.journal_line_ids,
                object_identity_ids: builder.object_identity_ids,
                migration_object_ids: builder.migration_object_ids,
                entry_number: builder.entry_number,
                entry_date: builder.entry_date,
                status: builder.status,
                opening_balance: builder.opening_balance,
                reversal_of_group_key: builder.reversal_of_group_key,
                reverses_journal_id: builder.reverses_journal_id,
                line_count,
                target_link_count: builder.target_link_count,
            }
        })
        .collect::<Vec<_>>();
    outcomes.sort_by(|left, right| left.group_key.cmp(&right.group_key));
    let journal_count = outcomes.len() as i64;
    let posted_count = outcomes.iter().filter(|outcome| outcome.status == "posted").count() as i64;
    let voided_count = outcomes.iter().filter(|outcome| outcome.status == "void").count() as i64;
    let reversal_count = outcomes
        .iter()
        .filter(|outcome| outcome.reversal_of_group_key.is_some())
        .count() as i64;
    let line_count = outcomes.iter().map(|outcome| outcome.line_count).sum();
    let target_link_count = outcomes.iter().map(|outcome| outcome.target_link_count).sum();
    let result_json = canonical_result_json(
        batch_id,
        operation_id,
        journal_count,
        posted_count,
        voided_count,
        reversal_count,
        line_count,
        target_link_count,
        archived_count,
        &outcomes,
    );
    let actual_hash = dependency_input_sha256(&result_json);
    if expected_result_sha256.as_deref() != Some(actual_hash.as_str()) {
        return Err(laravel::Error::msg(
            "immutable journal commit replay evidence does not reproduce the stored operation result hash",
        ));
    }
    Ok(JournalHistoryCommitResult {
        batch_id,
        operation_id,
        status: "succeeded".to_string(),
        idempotent_replay: true,
        journal_count,
        posted_count,
        voided_count,
        reversal_count,
        line_count,
        target_link_count,
        archived_journal_object_count: archived_count,
        outcomes,
    })
}

fn required_metadata_string(metadata: &Value, key: &str) -> laravel::Result<String> {
    metadata[key]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| laravel::Error::msg(format!("immutable journal commit replay metadata is missing {key}")))
}

fn required_metadata_uuid(metadata: &Value, key: &str) -> laravel::Result<Uuid> {
    required_metadata_string(metadata, key)?.parse().map_err(|_| {
        laravel::Error::msg(format!(
            "immutable journal commit replay metadata has invalid uuid {key}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::exact_scale8_decimal;

    #[test]
    fn exact_scale8_decimal_accepts_exact_precision_and_rejects_excess_precision() {
        assert!(exact_scale8_decimal("1.00000001", "debit").is_ok());
        assert!(exact_scale8_decimal("1.0000000100", "debit").is_ok());
        assert!(exact_scale8_decimal("1.000000001", "debit").is_err());
    }
}
