use std::collections::{BTreeMap, BTreeSet};

use laravel::db;
use laravel::http::StatusCode;
use laravel::str::{self, Uuid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::migration::bank_staging;
use crate::migration::dependency_input_sha256;
use crate::migration::journal_history;
use crate::migration::mapping_review::load_reference_target_snapshot;

fn conflict(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::CONFLICT, message.into())
}

fn unprocessable(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct CorrectiveRemediationCreateInput {
    pub workspace_id: Uuid,
    pub parent_batch_id: Uuid,
    pub remediates_verification_report_id: Uuid,
    pub actor_user_id: i64,
    pub journal_group_keys: Vec<String>,
    pub bank_object_identity_ids: Vec<Uuid>,
    pub mapping_decision_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct CorrectiveRemediationCreateResult {
    pub corrective_batch_id: Uuid,
    pub parent_batch_id: Uuid,
    pub parent_status: String,
    pub corrective_status: String,
    pub copied_object_count: usize,
    pub copied_artifact_count: usize,
    pub inventory_json: Value,
    pub proposed_operations: Vec<String>,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct CorrectiveRemediationCommitInput {
    pub workspace_id: Uuid,
    pub corrective_batch_id: Uuid,
    pub actor_user_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct CorrectiveRemediationCommitResult {
    pub corrective_batch_id: Uuid,
    pub corrective_status: String,
    pub journal_operation_id: Option<Uuid>,
    pub bank_operation_id: Option<Uuid>,
    pub mapping_operation_id: Option<Uuid>,
    pub remediated_journal_group_count: usize,
    pub remediated_bank_object_count: usize,
    pub validated_mapping_decision_count: usize,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct TerminalRemediationInput {
    pub workspace_id: Uuid,
    pub parent_batch_id: Uuid,
    pub remediates_verification_report_id: Uuid,
    pub terminal_status: String,
    pub reason: String,
    pub actor_user_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct TerminalRemediationResult {
    pub parent_batch_id: Uuid,
    pub previous_status: String,
    pub terminal_status: String,
    pub terminal_chain_effect: String,
    pub status_transition_event_id: Uuid,
    pub terminal_classification_event_id: Uuid,
    pub cancellation_event_id: Uuid,
    pub idempotent_replay: bool,
}

pub struct MigrationRemediationService;

#[derive(db::FromRow)]
struct BatchRow {
    parent_batch_id: Option<Uuid>,
    root_batch_id: Uuid,
    batch_kind: String,
    status: String,
    terminal_chain_effect: Option<String>,
    source_system: String,
    import_lane: String,
    migration_mode: String,
    cutoff_date: laravel::time::civil::Date,
    functional_currency: String,
    timezone: String,
    source_snapshot_sha256: Option<String>,
    batch_config_json: Value,
}

#[derive(db::FromRow)]
struct ParentVerificationRow {
    batch_id: Uuid,
    verification_type: String,
    overall_result: String,
}

#[derive(db::FromRow)]
struct ExceptionInventoryRow {
    severity: String,
    reason_code: String,
    exception_count: i64,
}

#[derive(db::FromRow)]
struct ExistingCorrectiveRow {
    id: Uuid,
    batch_config_json: Value,
}

#[derive(db::FromRow)]
struct SourceObjectRow {
    object_version_number: i32,
    presence_state: String,
    source_object_type: String,
    source_object_id: Option<String>,
    source_object_version: Option<String>,
    source_updated_at: Option<laravel::time::Timestamp>,
    source_deleted_state: String,
    canonical_payload_json: Value,
    payload_sha256: String,
    raw_artifact_id: Option<Uuid>,
    parse_status: String,
    normalization_status: String,
    object_dedupe_sha256: String,
}

#[derive(db::FromRow)]
struct SourceArtifactRow {
    id: Uuid,
    artifact_kind: String,
    filename: Option<String>,
    content_type: Option<String>,
    byte_size: Option<i64>,
    storage_reference: Option<String>,
    content_sha256: Option<String>,
    payload_sha256: String,
    parser_version: String,
    encryption_state: String,
    redaction_state: String,
    retention_class: String,
    metadata: Value,
    data: Option<Vec<u8>>,
}

#[derive(db::FromRow)]
struct OperationRow {
    id: Uuid,
    status: String,
    request_sha256: String,
}

#[derive(db::FromRow, Clone)]
struct CorrectiveMappingDecisionRow {
    id: Uuid,
    mapping_version: i32,
    decision_sha256: String,
    dependency_input_sha256: String,
    decision_type: String,
    decision_target_type: Option<String>,
    decision_target_id: Option<Uuid>,
    target_diff_json: Value,
    subject_type: String,
    subject_object_identity_id: Option<Uuid>,
}

#[derive(db::FromRow, Clone)]
struct OwnershipLinkHeadRow {
    id: Uuid,
    link_version: i32,
    assertion_state: String,
    account_id: Option<Uuid>,
    party_id: Option<Uuid>,
    tax_code_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    financial_account_id: Option<Uuid>,
}

#[derive(Clone)]
struct ResolvedCorrectiveMapping {
    decision: CorrectiveMappingDecisionRow,
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    ownership_head: OwnershipLinkHeadRow,
    target_id: Uuid,
    target_hash_sha256: String,
    action: &'static str,
}

impl MigrationRemediationService {
    /// Must run inside `with_workspace_context`. Creation, object-copy lineage, and the parent's
    /// transition into remediating are serialized by the root-batch advisory lock and transaction.
    pub async fn create_corrective_batch(
        input: CorrectiveRemediationCreateInput,
    ) -> laravel::Result<CorrectiveRemediationCreateResult> {
        validate_actor(input.workspace_id, input.actor_user_id).await?;
        if input.journal_group_keys.is_empty()
            && input.bank_object_identity_ids.is_empty()
            && input.mapping_decision_ids.is_empty()
        {
            return Err(unprocessable(
                "corrective remediation requires at least one explicit journal, bank, or mapping correction",
            ));
        }
        let lock_key = format!("migration-corrective-remediation:{}", input.workspace_id);
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;

        let journal_group_keys = sorted_unique_strings(&input.journal_group_keys);
        let bank_object_identity_ids = sorted_unique_uuids(&input.bank_object_identity_ids);
        let mapping_decision_ids = sorted_unique_uuids(&input.mapping_decision_ids);
        if journal_group_keys.len() != input.journal_group_keys.len()
            || bank_object_identity_ids.len() != input.bank_object_identity_ids.len()
            || mapping_decision_ids.len() != input.mapping_decision_ids.len()
        {
            return Err(unprocessable(
                "corrective remediation inputs must not contain duplicate groups, objects, or decisions",
            ));
        }
        let spec_json = json!({
            "journal_group_keys": journal_group_keys,
            "bank_object_identity_ids": bank_object_identity_ids,
            "mapping_decision_ids": mapping_decision_ids,
        });
        let spec_sha256 = dependency_input_sha256(&spec_json);
        let idempotency_key = format!(
            "corrective-remediation-{}-{}-{}",
            input.parent_batch_id,
            input.remediates_verification_report_id,
            &spec_sha256[..24]
        );

        let parent = load_batch_for_update(input.workspace_id, input.parent_batch_id).await?;
        let report: Option<ParentVerificationRow> = db::query!(
            "SELECT batch_id, verification_type, overall_result
             FROM migration_verification_reports
             WHERE workspace_id = {input.workspace_id} AND id = {input.remediates_verification_report_id}"
        )
        .select_one_as()
        .await?;
        let Some(report) = report else {
            return Err(unprocessable("remediated verification report is missing"));
        };
        if report.batch_id != input.parent_batch_id
            || report.verification_type != "post_commit_verification"
            || !matches!(report.overall_result.as_str(), "failed" | "unresolved")
        {
            return Err(unprocessable(
                "corrective remediation must reference the parent batch's failed or unresolved post-commit report",
            ));
        }

        let existing: Option<ExistingCorrectiveRow> = db::query!(
            "SELECT id, batch_config_json
             FROM migration_batches
             WHERE workspace_id = {input.workspace_id} AND idempotency_key = {idempotency_key}"
        )
        .select_one_as()
        .await?;
        if let Some(existing) = existing {
            if existing.batch_config_json["remediation_spec_sha256"].as_str() != Some(spec_sha256.as_str()) {
                return Err(conflict(
                    "corrective remediation idempotency key conflicts with different immutable request evidence",
                ));
            }
            let copied_object_count: i64 = db::query!(
                "SELECT COUNT(*)::bigint FROM migration_objects
                 WHERE workspace_id = {input.workspace_id} AND batch_id = {existing.id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            let copied_artifact_count: i64 = db::query!(
                "SELECT COUNT(*)::bigint FROM migration_source_artifacts
                 WHERE workspace_id = {input.workspace_id} AND batch_id = {existing.id}"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            return Ok(CorrectiveRemediationCreateResult {
                corrective_batch_id: existing.id,
                parent_batch_id: input.parent_batch_id,
                parent_status: "remediating".to_string(),
                corrective_status: "mapping_review".to_string(),
                copied_object_count: copied_object_count as usize,
                copied_artifact_count: copied_artifact_count as usize,
                inventory_json: existing.batch_config_json["inventory"].clone(),
                proposed_operations: proposed_operations(&spec_json),
                idempotent_replay: true,
            });
        }
        if !matches!(
            parent.batch_kind.as_str(),
            "initial_migration" | "corrective_remediation"
        ) || parent.status != "remediation_required"
        {
            return Err(conflict(
                "corrective remediation requires an initial or corrective migration parent in remediation_required status",
            ));
        }
        let active_count: i64 = db::query!(
            "SELECT COUNT(*)::bigint
             FROM migration_batches
             WHERE workspace_id = {input.workspace_id}
               AND parent_batch_id = {input.parent_batch_id}
               AND batch_kind = 'corrective_remediation'
               AND status NOT IN ('verified', 'failed', 'quarantined', 'cancelled')"
        )
        .scalar()
        .await?
        .unwrap_or(0);
        if active_count != 0 {
            return Err(conflict(
                "an active corrective remediation child already exists for this parent batch",
            ));
        }

        let inventory_rows: Vec<ExceptionInventoryRow> = db::query!(
            "SELECT severity, reason_code, COUNT(*)::bigint AS exception_count
             FROM migration_exceptions
             WHERE workspace_id = {input.workspace_id}
               AND verification_report_id = {input.remediates_verification_report_id}
             GROUP BY severity, reason_code
             ORDER BY severity ASC, reason_code ASC"
        )
        .select_as()
        .await?;
        let inventory_json = json!({
            "remediates_verification_report_id": input.remediates_verification_report_id,
            "exceptions": inventory_rows.iter().map(|row| json!({
                "severity": row.severity,
                "reason_code": row.reason_code,
                "exception_count": row.exception_count,
            })).collect::<Vec<_>>(),
            "explicit_corrective_scope": spec_json,
        });

        let mut selected_versions = Vec::<(Uuid, Uuid)>::new();
        for group_key in &journal_group_keys {
            let versions = journal_history::journal_group_object_versions(
                input.workspace_id,
                parent.root_batch_id,
                std::slice::from_ref(group_key),
            )
            .await?;
            if versions.is_empty() {
                return Err(unprocessable(format!(
                    "journal group {group_key} requested for remediation is not present in the parent batch"
                )));
            }
            selected_versions.extend(versions);
        }
        if !bank_object_identity_ids.is_empty() {
            selected_versions.extend(
                bank_staging::bank_object_versions_for_identities(
                    input.workspace_id,
                    parent.root_batch_id,
                    &bank_object_identity_ids,
                )
                .await?,
            );
        }
        let selected_identities = selected_versions
            .iter()
            .map(|(identity, _)| *identity)
            .collect::<BTreeSet<_>>();
        if bank_object_identity_ids
            .iter()
            .any(|id| !selected_identities.contains(id))
        {
            return Err(unprocessable(
                "one or more bank objects requested for remediation are not committed normalized objects in the parent batch",
            ));
        }
        if !mapping_decision_ids.is_empty() {
            selected_versions.extend(
                mapping_object_versions(input.workspace_id, parent.root_batch_id, &mapping_decision_ids).await?,
            );
        }
        let mut unique_versions = BTreeMap::<Uuid, Uuid>::new();
        for (identity, object) in selected_versions {
            unique_versions.entry(identity).or_insert(object);
        }
        let selected_versions = unique_versions.into_iter().collect::<Vec<_>>();

        let corrective_batch_id = str::uuid();
        let corrective_correlation_id = str::uuid();
        let operation_scope_key = input.remediates_verification_report_id.to_string();
        let batch_config = json!({
            "corrective_remediation": true,
            "remediates_verification_report_id": input.remediates_verification_report_id,
            "remediation_spec": spec_json,
            "remediation_spec_sha256": spec_sha256,
            "inventory": inventory_json,
        });
        let batch_config_sha256 = dependency_input_sha256(&batch_config);
        db::query!(
            "INSERT INTO migration_batches (
                 id, workspace_id, parent_batch_id, root_batch_id, batch_kind, source_system, import_lane,
                 migration_mode, cutoff_date, operation_scope_type, operation_scope_key, functional_currency,
                 timezone, status, source_snapshot_sha256, batch_config_json, batch_config_sha256,
                 idempotency_key, correlation_id, actor_type, actor_user_id
             ) VALUES (
                 {corrective_batch_id}, {input.workspace_id}, {input.parent_batch_id}, {parent.root_batch_id}, 'corrective_remediation', {parent.source_system}, {parent.import_lane},
                 {parent.migration_mode}, {parent.cutoff_date}, 'corrective_remediation', {operation_scope_key}, {parent.functional_currency},
                 {parent.timezone}, 'received', {parent.source_snapshot_sha256}, {batch_config}, {batch_config_sha256},
                 {idempotency_key}, {corrective_correlation_id}, 'user', {input.actor_user_id}
             )"
        )
        .insert()
        .await?;
        transition_batch(
            input.workspace_id,
            input.parent_batch_id,
            "remediation_required",
            "remediating",
            input.actor_user_id,
        )
        .await?;
        transition_batch(
            input.workspace_id,
            corrective_batch_id,
            "received",
            "normalizing",
            input.actor_user_id,
        )
        .await?;

        let mut copied_artifacts = BTreeMap::<Uuid, Uuid>::new();
        let mut copied_object_count = 0usize;
        let copy_correlation_id = str::uuid();
        for (object_identity_id, migration_object_id) in selected_versions {
            copied_object_count += 1;
            copy_object_version(
                input.workspace_id,
                corrective_batch_id,
                object_identity_id,
                migration_object_id,
                input.actor_user_id,
                copy_correlation_id,
                &mut copied_artifacts,
            )
            .await?;
        }
        transition_batch(
            input.workspace_id,
            corrective_batch_id,
            "normalizing",
            "mapping_review",
            input.actor_user_id,
        )
        .await?;

        Ok(CorrectiveRemediationCreateResult {
            corrective_batch_id,
            parent_batch_id: input.parent_batch_id,
            parent_status: "remediating".to_string(),
            corrective_status: "mapping_review".to_string(),
            copied_object_count,
            copied_artifact_count: copied_artifacts.len(),
            inventory_json,
            proposed_operations: proposed_operations(&spec_json),
            idempotent_replay: false,
        })
    }

    /// Must run inside `with_workspace_context`. Operations are serialized in one transaction;
    /// failures roll back operation, effect, lineage, and batch-status writes together.
    pub async fn commit_corrective_batch(
        input: CorrectiveRemediationCommitInput,
    ) -> laravel::Result<CorrectiveRemediationCommitResult> {
        validate_actor(input.workspace_id, input.actor_user_id).await?;
        let lock_key = format!("migration-corrective-remediation-commit:{}", input.workspace_id);
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;
        let batch = load_batch_for_update(input.workspace_id, input.corrective_batch_id).await?;
        if batch.batch_kind != "corrective_remediation" {
            return Err(conflict("corrective commit requires a corrective remediation batch"));
        }
        let spec = batch.batch_config_json["remediation_spec"].clone();
        let journal_group_keys = spec["journal_group_keys"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let bank_object_identity_ids = spec["bank_object_identity_ids"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|value| value.parse::<Uuid>().ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mapping_decision_ids = spec["mapping_decision_ids"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|value| value.parse::<Uuid>().ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let spec_sha256 = dependency_input_sha256(&spec);
        if batch.batch_config_json["remediation_spec_sha256"].as_str() != Some(spec_sha256.as_str()) {
            return Err(conflict(
                "corrective remediation batch immutable request evidence is inconsistent",
            ));
        }
        let remediates_verification_report_id = batch.batch_config_json["remediates_verification_report_id"]
            .as_str()
            .and_then(|value| value.parse::<Uuid>().ok())
            .ok_or_else(|| conflict("corrective remediation batch immutable report provenance is inconsistent"))?;

        if matches!(batch.status.as_str(), "committed" | "verifying" | "verified") {
            let journal_operation_id = operation_for_type(
                input.workspace_id,
                input.corrective_batch_id,
                "reverse_committed_journal",
                &spec,
            )
            .await?;
            let bank_operation_id = operation_for_type(
                input.workspace_id,
                input.corrective_batch_id,
                "remediate_committed_staging",
                &spec,
            )
            .await?;
            let mapping_operation_id = operation_for_type(
                input.workspace_id,
                input.corrective_batch_id,
                "apply_corrective_mapping",
                &spec,
            )
            .await?;
            return Ok(CorrectiveRemediationCommitResult {
                corrective_batch_id: input.corrective_batch_id,
                corrective_status: "committed".to_string(),
                journal_operation_id,
                bank_operation_id,
                mapping_operation_id,
                remediated_journal_group_count: journal_group_keys.len(),
                remediated_bank_object_count: bank_object_identity_ids.len(),
                validated_mapping_decision_count: mapping_decision_ids.len(),
                idempotent_replay: true,
            });
        }
        if batch.status != "ready_for_commit" {
            return Err(unprocessable(
                "corrective remediation commit requires passed pre-commit validation and ready_for_commit status",
            ));
        }

        // Resolve immutable corrective evidence before any effect materializes so journal
        // replacement resolution is independent of corrective operation ordering.
        let corrective_decisions = validate_corrective_mapping_decisions(
            input.workspace_id,
            batch.root_batch_id,
            batch.parent_batch_id,
            remediates_verification_report_id,
            &mapping_decision_ids,
        )
        .await?;
        let resolved_corrective_mappings =
            resolve_corrective_mappings(input.workspace_id, input.corrective_batch_id, &corrective_decisions).await?;
        let corrective_reference_targets = corrective_reference_targets(&resolved_corrective_mappings);

        transition_batch(
            input.workspace_id,
            input.corrective_batch_id,
            "ready_for_commit",
            "committing",
            input.actor_user_id,
        )
        .await?;
        let mut journal_operation_id = None;
        let mut bank_operation_id = None;
        let mut mapping_operation_id = None;
        let mut remediated_journal_group_count = 0usize;
        let mut remediated_bank_object_count = 0usize;
        let mut validated_mapping_decision_count = 0usize;

        if !journal_group_keys.is_empty() {
            let journal_group_keys_for_operation = journal_group_keys.clone();
            let corrective_reference_targets_for_operation = corrective_reference_targets.clone();
            let operation_id = execute_corrective_operation(
                input.workspace_id,
                input.corrective_batch_id,
                "reverse-committed-journal",
                "reverse_committed_journal",
                20,
                &spec,
                input.actor_user_id,
                |workspace_id, operation_id, correlation_id| async move {
                    let outcomes = journal_history::remediate_groups(
                        workspace_id,
                        input.corrective_batch_id,
                        operation_id,
                        &journal_group_keys_for_operation,
                        &corrective_reference_targets_for_operation,
                        input.actor_user_id,
                        correlation_id,
                    )
                    .await?;
                    Ok(json!({
                        "journal_group_count": outcomes.len(),
                        "journal_groups": outcomes.iter().map(|outcome| json!({
                            "group_key": outcome.group_key,
                            "original_journal_header_id": outcome.original_journal_header_id,
                            "reversal_journal_header_id": outcome.reversal_journal_header_id,
                            "replacement_journal_header_id": outcome.replacement_journal_header_id,
                            "object_identity_ids": outcome.object_identity_ids,
                            "migration_object_ids": outcome.migration_object_ids,
                            "retracted_link_count": outcome.retracted_link_count,
                            "replacement_target_link_count": outcome.replacement_target_link_count,
                        })).collect::<Vec<_>>(),
                    }))
                },
            )
            .await?;
            remediated_journal_group_count = journal_group_keys.len();
            journal_operation_id = Some(operation_id);
        }

        if !bank_object_identity_ids.is_empty() {
            let bank_object_identity_ids_for_operation = bank_object_identity_ids.clone();
            let operation_id = execute_corrective_operation(
                input.workspace_id,
                input.corrective_batch_id,
                "remediate-committed-staging",
                "remediate_committed_staging",
                21,
                &spec,
                input.actor_user_id,
                |workspace_id, operation_id, correlation_id| async move {
                    let outcomes = bank_staging::remediate_objects(
                        workspace_id,
                        input.corrective_batch_id,
                        operation_id,
                        &bank_object_identity_ids_for_operation,
                        input.actor_user_id,
                        correlation_id,
                    )
                    .await?;
                    Ok(json!({
                        "bank_object_count": outcomes.len(),
                        "bank_objects": outcomes.iter().map(|outcome| json!({
                            "object_identity_id": outcome.object_identity_id,
                            "migration_object_id": outcome.migration_object_id,
                            "original_ingestion_item_id": outcome.original_ingestion_item_id,
                            "original_ingestion_envelope_id": outcome.original_ingestion_envelope_id,
                            "replacement_ingestion_item_id": outcome.replacement_ingestion_item_id,
                            "replacement_ingestion_envelope_id": outcome.replacement_ingestion_envelope_id,
                            "retracted_link_count": outcome.retracted_link_count,
                        })).collect::<Vec<_>>(),
                    }))
                },
            )
            .await?;
            remediated_bank_object_count = bank_object_identity_ids.len();
            bank_operation_id = Some(operation_id);
        }

        if !mapping_decision_ids.is_empty() {
            let mapping_decision_ids_for_operation = mapping_decision_ids.clone();
            let resolved_mappings_for_operation = resolved_corrective_mappings.clone();
            let operation_id = execute_corrective_operation(
                input.workspace_id,
                input.corrective_batch_id,
                "apply-corrective-mapping",
                "apply_corrective_mapping",
                22,
                &spec,
                input.actor_user_id,
                |workspace_id, operation_id, correlation_id| async move {
                    let applied = apply_corrective_mapping_links(
                        workspace_id,
                        operation_id,
                        &resolved_mappings_for_operation,
                        input.actor_user_id,
                        correlation_id,
                    )
                    .await?;
                    Ok(json!({
                        "mapping_decision_count": mapping_decision_ids_for_operation.len(),
                        "mapping_decision_ids": mapping_decision_ids_for_operation,
                        "corrected_target_link_count": applied,
                        "correction_evidence": "new immutable mapping versions and decisions validated; prior signoff evidence unchanged; ownership lineage advanced append-only",
                    }))
                },
            )
            .await?;
            validated_mapping_decision_count = mapping_decision_ids.len();
            mapping_operation_id = Some(operation_id);
        }

        transition_batch(
            input.workspace_id,
            input.corrective_batch_id,
            "committing",
            "committed",
            input.actor_user_id,
        )
        .await?;
        Ok(CorrectiveRemediationCommitResult {
            corrective_batch_id: input.corrective_batch_id,
            corrective_status: "committed".to_string(),
            journal_operation_id,
            bank_operation_id,
            mapping_operation_id,
            remediated_journal_group_count,
            remediated_bank_object_count,
            validated_mapping_decision_count,
            idempotent_replay: false,
        })
    }

    /// Must run inside `with_workspace_context`. Terminal rejection is intentionally limited to a
    /// remediation-required parent, or a remediating parent once every corrective child is terminal.
    /// Terminal parents are immutable and barred from cutover candidacy.
    pub async fn reject_terminal_remediation(
        input: TerminalRemediationInput,
    ) -> laravel::Result<TerminalRemediationResult> {
        let actor_capability = validate_terminal_actor(input.workspace_id, input.actor_user_id).await?;
        let terminal_status = input.terminal_status.trim().to_string();
        if !matches!(terminal_status.as_str(), "failed" | "quarantined" | "cancelled") {
            return Err(unprocessable(
                "terminal remediation rejection status must be failed, quarantined, or cancelled",
            ));
        }
        let reason = input.reason.trim().to_string();
        if reason.is_empty() || reason.len() > 1800 {
            return Err(unprocessable(
                "terminal remediation rejection requires a bounded non-empty reason",
            ));
        }
        let lock_key = format!("migration-terminal-remediation:{}", input.workspace_id);
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({lock_key}, 0))")
            .statement()
            .await?;
        let batch = load_batch_for_update(input.workspace_id, input.parent_batch_id).await?;
        let report: Option<ParentVerificationRow> = db::query!(
            "SELECT batch_id, verification_type, overall_result
             FROM migration_verification_reports
             WHERE workspace_id = {input.workspace_id}
               AND id = {input.remediates_verification_report_id}"
        )
        .select_one_as()
        .await?;
        let Some(report) = report else {
            return Err(unprocessable(
                "terminal remediation rejection requires an existing parent verification report",
            ));
        };
        if report.batch_id != input.parent_batch_id
            || report.verification_type != "post_commit_verification"
            || !matches!(report.overall_result.as_str(), "failed" | "unresolved")
        {
            return Err(unprocessable(
                "terminal remediation rejection must bind the parent's failed or unresolved post-commit verification report",
            ));
        }
        let metadata = json!({
            "terminal_remediation_rejection": {
                "terminal_status": terminal_status,
                "terminal_chain_effect": "blocking_unresolved",
                "capability": actor_capability,
                "remediates_verification_report_id": input.remediates_verification_report_id,
                "root_batch_id": batch.root_batch_id,
            }
        });
        if matches!(batch.status.as_str(), "failed" | "quarantined" | "cancelled") {
            let replay: Option<(Uuid, Uuid, Uuid, String)> = db::query!(
                "SELECT status_events.id, terminal_events.id, cancellation_events.id, status_events.previous_status
                 FROM migration_batch_events status_events
                 JOIN migration_batch_events terminal_events
                   ON terminal_events.workspace_id = status_events.workspace_id
                  AND terminal_events.batch_id = status_events.batch_id
                  AND terminal_events.event_type = 'terminal_chain_effect_classified'
                  AND terminal_events.next_terminal_chain_effect = 'blocking_unresolved'
                  AND terminal_events.batch_version = status_events.batch_version
                  AND terminal_events.metadata = status_events.metadata
                 JOIN migration_batch_events cancellation_events
                   ON cancellation_events.workspace_id = status_events.workspace_id
                  AND cancellation_events.batch_id = status_events.batch_id
                  AND cancellation_events.event_type = 'cancellation'
                  AND cancellation_events.batch_version = status_events.batch_version
                  AND cancellation_events.metadata = status_events.metadata
                 WHERE status_events.workspace_id = {input.workspace_id}
                   AND status_events.batch_id = {input.parent_batch_id}
                   AND status_events.event_type = 'status_transition'
                   AND status_events.next_status = {terminal_status}
                   AND status_events.verification_report_id = {input.remediates_verification_report_id}
                   AND status_events.reason = {reason}
                   AND status_events.metadata = {metadata}
                   AND status_events.actor_user_id = {input.actor_user_id}
                 ORDER BY status_events.created_at DESC, status_events.id DESC
                 LIMIT 1"
            )
            .select_one_as()
            .await?;
            let effective_terminal_effect = batch.terminal_chain_effect.as_deref().unwrap_or("blocking_unresolved");
            if batch.status == terminal_status
                && effective_terminal_effect == "blocking_unresolved"
                && let Some((status_event_id, terminal_event_id, cancellation_event_id, previous_status)) = replay
            {
                return Ok(TerminalRemediationResult {
                    parent_batch_id: input.parent_batch_id,
                    previous_status,
                    terminal_status,
                    terminal_chain_effect: "blocking_unresolved".to_string(),
                    status_transition_event_id: status_event_id,
                    terminal_classification_event_id: terminal_event_id,
                    cancellation_event_id,
                    idempotent_replay: true,
                });
            }
            return Err(conflict(
                "terminal migration remediation state is immutable and does not match the requested rejection evidence",
            ));
        }
        if !matches!(batch.status.as_str(), "remediation_required" | "remediating") {
            return Err(conflict(
                "terminal remediation rejection requires the parent batch to be in remediation_required or remediating",
            ));
        }
        if batch.status == "remediating" {
            let active_corrective_count: i64 = db::query!(
                "SELECT COUNT(*)::bigint
                 FROM migration_batches
                 WHERE workspace_id = {input.workspace_id}
                   AND root_batch_id = {batch.root_batch_id}
                   AND batch_kind = 'corrective_remediation'
                   AND id <> {input.parent_batch_id}
                   AND status NOT IN ('failed', 'quarantined', 'cancelled')"
            )
            .scalar()
            .await?
            .unwrap_or(0);
            if active_corrective_count != 0 {
                return Err(conflict(
                    "terminal remediation rejection of a remediating parent requires every corrective child in the root chain to reach a terminal state first",
                ));
            }
        }
        if batch.terminal_chain_effect.is_some() {
            return Err(conflict(
                "terminal remediation rejection cannot reclassify existing terminal-chain evidence",
            ));
        }
        let previous_status = batch.status.clone();
        let correlation_id = str::uuid();
        let cancellation_event_id = str::uuid();
        let status_transition_event_id = str::uuid();
        let terminal_classification_event_id = str::uuid();
        db::query!(
            "INSERT INTO migration_batch_events (
                 id, workspace_id, batch_id, event_type, previous_status, next_status,
                 batch_version, verification_report_id, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {cancellation_event_id}, {input.workspace_id}, {input.parent_batch_id}, 'cancellation', {previous_status}, {terminal_status},
                 (SELECT version + 1 FROM migration_batches WHERE workspace_id = {input.workspace_id} AND id = {input.parent_batch_id}),
                 {input.remediates_verification_report_id}, {reason}, {metadata}, 'user', {input.actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            "INSERT INTO migration_batch_events (
                 id, workspace_id, batch_id, event_type, previous_status, next_status,
                 batch_version, verification_report_id, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {status_transition_event_id}, {input.workspace_id}, {input.parent_batch_id}, 'status_transition', {previous_status}, {terminal_status},
                 (SELECT version + 1 FROM migration_batches WHERE workspace_id = {input.workspace_id} AND id = {input.parent_batch_id}),
                 {input.remediates_verification_report_id}, {reason}, {metadata}, 'user', {input.actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        db::query!(
            "INSERT INTO migration_batch_events (
                 id, workspace_id, batch_id, event_type,
                 previous_terminal_chain_effect, next_terminal_chain_effect,
                 batch_version, verification_report_id, reason, metadata, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {terminal_classification_event_id}, {input.workspace_id}, {input.parent_batch_id}, 'terminal_chain_effect_classified',
                 NULL, 'blocking_unresolved',
                 (SELECT version + 1 FROM migration_batches WHERE workspace_id = {input.workspace_id} AND id = {input.parent_batch_id}),
                 {input.remediates_verification_report_id}, {reason}, {metadata}, 'user', {input.actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        let transitioned: Option<Uuid> = if batch.parent_batch_id.is_some() {
            db::query!(
                "UPDATE migration_batches
                 SET status = {terminal_status}, terminal_chain_effect = 'blocking_unresolved',
                     version = version + 1, updated_at = now()
                 WHERE workspace_id = {input.workspace_id}
                   AND id = {input.parent_batch_id}
                   AND status = {previous_status}
                   AND terminal_chain_effect IS NULL
                 RETURNING id"
            )
            .scalar()
            .await?
        } else {
            db::query!(
                "UPDATE migration_batches
                 SET status = {terminal_status}, version = version + 1, updated_at = now()
                 WHERE workspace_id = {input.workspace_id}
                   AND id = {input.parent_batch_id}
                   AND status = {previous_status}
                   AND terminal_chain_effect IS NULL
                 RETURNING id"
            )
            .scalar()
            .await?
        };
        if transitioned.is_none() {
            return Err(conflict(
                "migration parent batch changed before terminal remediation rejection could be serialized",
            ));
        }
        Ok(TerminalRemediationResult {
            parent_batch_id: input.parent_batch_id,
            previous_status,
            terminal_status,
            terminal_chain_effect: "blocking_unresolved".to_string(),
            status_transition_event_id,
            terminal_classification_event_id,
            cancellation_event_id,
            idempotent_replay: false,
        })
    }
}

fn sorted_unique_strings(values: &[String]) -> Vec<String> {
    values.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect()
}

fn sorted_unique_uuids(values: &[Uuid]) -> Vec<Uuid> {
    values.iter().copied().collect::<BTreeSet<_>>().into_iter().collect()
}

fn proposed_operations(spec: &Value) -> Vec<String> {
    let mut operations = Vec::new();
    if spec["journal_group_keys"]
        .as_array()
        .is_some_and(|values| !values.is_empty())
    {
        operations.push("reverse_committed_journal".to_string());
    }
    if spec["bank_object_identity_ids"]
        .as_array()
        .is_some_and(|values| !values.is_empty())
    {
        operations.push("remediate_committed_staging".to_string());
    }
    if spec["mapping_decision_ids"]
        .as_array()
        .is_some_and(|values| !values.is_empty())
    {
        operations.push("apply_corrective_mapping".to_string());
    }
    operations
}

async fn validate_actor(workspace_id: Uuid, actor_user_id: i64) -> laravel::Result<()> {
    let actor_exists: bool = db::query!(
        "SELECT EXISTS (
             SELECT 1 FROM workspace_members
             WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}
         )"
    )
    .scalar()
    .await?
    .unwrap_or(false);
    if !actor_exists {
        return Err(unprocessable("corrective remediation actor is not a workspace member"));
    }
    Ok(())
}

async fn validate_terminal_actor(workspace_id: Uuid, actor_user_id: i64) -> laravel::Result<String> {
    let role: Option<String> = db::query!(
        "SELECT role FROM workspace_members
         WHERE workspace_id = {workspace_id} AND user_id = {actor_user_id}"
    )
    .scalar()
    .await?;
    let Some(role) = role else {
        return Err(unprocessable(
            "terminal remediation rejection actor is not a workspace member",
        ));
    };
    if !matches!(role.as_str(), "owner" | "accountant") {
        return Err(unprocessable(
            "terminal remediation rejection requires owner or accountant capability",
        ));
    }
    Ok(role)
}

async fn load_batch_for_update(workspace_id: Uuid, batch_id: Uuid) -> laravel::Result<BatchRow> {
    db::query!(
        "SELECT parent_batch_id, root_batch_id, batch_kind, status, terminal_chain_effect, source_system, import_lane,
                migration_mode, cutoff_date, functional_currency, timezone, source_snapshot_sha256, batch_config_json
         FROM migration_batches
         WHERE workspace_id = {workspace_id} AND id = {batch_id}
         FOR UPDATE"
    )
    .select_one_as()
    .await?
    .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "migration batch not found"))
}

async fn transition_batch(
    workspace_id: Uuid,
    batch_id: Uuid,
    previous_status: &str,
    next_status: &str,
    actor_user_id: i64,
) -> laravel::Result<()> {
    let event_id = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_batch_events (
             id, workspace_id, batch_id, event_type, previous_status, next_status,
             batch_version, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {event_id}, {workspace_id}, {batch_id}, 'status_transition', {previous_status}, {next_status},
             (SELECT version + 1 FROM migration_batches WHERE workspace_id = {workspace_id} AND id = {batch_id}),
             'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    let transitioned: Option<Uuid> = db::query!(
        "UPDATE migration_batches
         SET status = {next_status}, version = version + 1, updated_at = now()
         WHERE workspace_id = {workspace_id} AND id = {batch_id} AND status = {previous_status}
         RETURNING id"
    )
    .scalar()
    .await?;
    if transitioned.is_none() {
        return Err(conflict(format!(
            "migration batch {batch_id} was not in expected status {previous_status}"
        )));
    }
    Ok(())
}

async fn copy_object_version(
    workspace_id: Uuid,
    corrective_batch_id: Uuid,
    object_identity_id: Uuid,
    migration_object_id: Uuid,
    actor_user_id: i64,
    correlation_id: Uuid,
    copied_artifacts: &mut BTreeMap<Uuid, Uuid>,
) -> laravel::Result<Uuid> {
    let object: Option<SourceObjectRow> = db::query!(
        "SELECT objects.id, objects.object_identity_id, objects.object_version_number, objects.presence_state, objects.source_object_type,
                objects.source_object_id, objects.source_object_version, objects.source_updated_at, objects.source_deleted_state,
                objects.canonical_payload_json, objects.payload_sha256, objects.raw_artifact_id, objects.parse_status,
                objects.normalization_status, objects.object_dedupe_sha256
         FROM migration_objects objects
         JOIN migration_object_states states
           ON states.workspace_id = objects.workspace_id
          AND states.object_identity_id = objects.object_identity_id
          AND states.current_migration_object_id = objects.id
         WHERE objects.workspace_id = {workspace_id}
           AND objects.id = {migration_object_id}
           AND objects.object_identity_id = {object_identity_id}
         FOR UPDATE OF states"
    )
    .select_one_as()
    .await?;
    let Some(object) = object else {
        return Err(unprocessable(format!(
            "corrective remediation object {object_identity_id} is not at migration object chain head {migration_object_id}"
        )));
    };

    let copied_raw_artifact_id = if let Some(raw_artifact_id) = object.raw_artifact_id {
        if let Some(copied) = copied_artifacts.get(&raw_artifact_id) {
            Some(*copied)
        } else {
            let artifact: Option<SourceArtifactRow> = db::query!(
                "SELECT id, artifact_kind, filename, content_type, byte_size, storage_reference,
                        content_sha256, payload_sha256, parser_version, encryption_state,
                        redaction_state, retention_class, metadata, data
                 FROM migration_source_artifacts
                 WHERE workspace_id = {workspace_id} AND id = {raw_artifact_id}"
            )
            .select_one_as()
            .await?;
            let Some(artifact) = artifact else {
                return Err(unprocessable(format!(
                    "corrective remediation source artifact {raw_artifact_id} is missing"
                )));
            };
            let copied_artifact_id = str::uuid();
            let mut metadata = artifact.metadata.clone();
            metadata["copied_from_source_artifact_id"] = json!(artifact.id);
            metadata["corrective_copy"] = json!(true);
            db::query!(
                "INSERT INTO migration_source_artifacts (
                     id, workspace_id, batch_id, artifact_kind, filename, content_type, byte_size,
                     storage_reference, content_sha256, payload_sha256, parser_version, encryption_state,
                     redaction_state, retention_class, metadata, data, actor_type, actor_user_id, correlation_id
                 ) VALUES (
                     {copied_artifact_id}, {workspace_id}, {corrective_batch_id}, {artifact.artifact_kind}, {artifact.filename}, {artifact.content_type}, {artifact.byte_size},
                     {artifact.storage_reference}, {artifact.content_sha256}, {artifact.payload_sha256}, {artifact.parser_version}, {artifact.encryption_state},
                     {artifact.redaction_state}, {artifact.retention_class}, {metadata}, {artifact.data}, 'user', {actor_user_id}, {correlation_id}
                 )"
            )
            .insert()
            .await?;
            copied_artifacts.insert(raw_artifact_id, copied_artifact_id);
            Some(copied_artifact_id)
        }
    } else {
        None
    };

    let copied_object_id = str::uuid();
    let next_version = object.object_version_number + 1;
    db::query!(
        "INSERT INTO migration_objects (
             id, workspace_id, batch_id, object_identity_id, object_version_number,
             supersedes_migration_object_id, presence_state, source_object_type, source_object_id,
             source_object_version, source_updated_at, source_deleted_state, canonical_payload_json,
             payload_sha256, raw_artifact_id, parse_status, normalization_status, object_dedupe_sha256,
             actor_type, actor_user_id, correlation_id
         ) VALUES (
             {copied_object_id}, {workspace_id}, {corrective_batch_id}, {object_identity_id}, {next_version},
             {migration_object_id}, {object.presence_state}, {object.source_object_type}, {object.source_object_id},
             {object.source_object_version}, {object.source_updated_at}, {object.source_deleted_state}, {object.canonical_payload_json},
             {object.payload_sha256}, {copied_raw_artifact_id}, {object.parse_status}, {object.normalization_status}, {object.object_dedupe_sha256},
             'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    let event_id = str::uuid();
    let supersession_metadata = json!({
        "copied_from_migration_object_id": migration_object_id,
        "corrective_copy": true,
    });
    db::query!(
        "INSERT INTO migration_object_events (
             id, workspace_id, object_identity_id, migration_object_id, batch_id, event_type,
             reason, metadata, actor_type, actor_user_id, correlation_id
         ) VALUES (
             {event_id}, {workspace_id}, {object_identity_id}, {copied_object_id}, {corrective_batch_id}, 'supersession',
             'corrective remediation copied immutable source evidence into child batch', {supersession_metadata}, 'user', {actor_user_id}, {correlation_id}
         )"
    )
    .insert()
    .await?;
    db::query!(
        "UPDATE migration_object_states
         SET current_migration_object_id = {copied_object_id}, version = version + 1,
             updated_at = now(), correlation_id = {correlation_id}
         WHERE workspace_id = {workspace_id} AND object_identity_id = {object_identity_id}"
    )
    .statement()
    .await?;
    Ok(copied_object_id)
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
        return Err(conflict(format!(
            "migration operation {operation_id} was not in expected status {previous_status}"
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn execute_corrective_operation<F, Fut>(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_key: &str,
    operation_type: &str,
    ordering_index: i32,
    spec: &Value,
    actor_user_id: i64,
    execute: F,
) -> laravel::Result<Uuid>
where
    F: FnOnce(Uuid, Uuid, Uuid) -> Fut,
    Fut: std::future::Future<Output = laravel::Result<Value>>,
{
    let request_sha256 = dependency_input_sha256(&json!({
        "batch_id": batch_id,
        "operation_type": operation_type,
        "spec": spec,
    }));
    let existing: Option<OperationRow> = db::query!(
        "SELECT id, status, request_sha256
         FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_key = {operation_key}"
    )
    .select_one_as()
    .await?;
    if let Some(operation) = existing {
        if operation.request_sha256 != request_sha256 {
            return Err(conflict(
                "corrective remediation operation key conflicts with different immutable request evidence",
            ));
        }
        if operation.status == "succeeded" {
            return Ok(operation.id);
        }
        return Err(conflict(
            "corrective remediation operation exists in a nonterminal state; replay is not safe without exact effect evidence",
        ));
    }
    let operation_id = str::uuid();
    let correlation_id = str::uuid();
    db::query!(
        "INSERT INTO migration_operations (
             id, workspace_id, batch_id, operation_key, operation_type, ordering_index,
             request_sha256, correlation_id, actor_type, actor_user_id
         ) VALUES (
             {operation_id}, {workspace_id}, {batch_id}, {operation_key}, {operation_type}, {ordering_index},
             {request_sha256}, {correlation_id}, 'user', {actor_user_id}
         )"
    )
    .insert()
    .await?;
    insert_corrective_operation_dependencies(workspace_id, batch_id, operation_id).await?;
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
    let result = execute(workspace_id, operation_id, correlation_id).await?;
    let result_sha256 = dependency_input_sha256(&result);
    transition_operation(
        workspace_id,
        batch_id,
        operation_id,
        "running",
        "succeeded",
        1,
        1,
        Some(&result_sha256),
        None,
        actor_user_id,
    )
    .await?;
    Ok(operation_id)
}

async fn insert_corrective_operation_dependencies(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_id: Uuid,
) -> laravel::Result<()> {
    #[derive(db::FromRow)]
    struct DependencyRow {
        id: Uuid,
    }
    let dependency_rows: Vec<DependencyRow> = db::query!(
        "SELECT id
         FROM migration_operations
         WHERE workspace_id = {workspace_id}
           AND batch_id = {batch_id}
           AND operation_type IN ('validate_pre_commit')
           AND status = 'succeeded'
         ORDER BY ordering_index ASC"
    )
    .select_as()
    .await?;
    for depends_on_operation_id in dependency_rows.into_iter().map(|row| row.id) {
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

async fn resolve_corrective_mappings(
    workspace_id: Uuid,
    corrective_batch_id: Uuid,
    decisions: &[CorrectiveMappingDecisionRow],
) -> laravel::Result<Vec<ResolvedCorrectiveMapping>> {
    let mut resolved = Vec::new();
    for decision in decisions {
        let object_identity_id = decision
            .subject_object_identity_id
            .ok_or_else(|| unprocessable("corrective mapping decision is not bound to a source object identity"))?;
        if !matches!(
            decision.subject_type.as_str(),
            "account" | "party" | "tax_code" | "dimension" | "financial_account"
        ) {
            return Err(unprocessable(format!(
                "corrective mapping subject type {} does not have a production ownership target supported by remediation",
                decision.subject_type
            )));
        }
        let migration_object_id: Uuid = db::query!(
            "SELECT id FROM migration_objects
             WHERE workspace_id = {workspace_id}
               AND batch_id = {corrective_batch_id}
               AND object_identity_id = {object_identity_id}
             ORDER BY object_version_number DESC
             LIMIT 1"
        )
        .scalar()
        .await?
        .ok_or_else(|| {
            unprocessable("corrective mapped source object was not copied into the corrective child batch")
        })?;
        let head: Option<OwnershipLinkHeadRow> = db::query!(
            "SELECT id, link_version, assertion_state, account_id, party_id, tax_code_id, dimension_id, financial_account_id
             FROM migration_target_links
             WHERE workspace_id = {workspace_id}
               AND object_identity_id = {object_identity_id}
               AND link_kind = 'ownership'
               AND target_type = {decision.subject_type}
               AND link_role = 'primary'
             ORDER BY link_version DESC
             LIMIT 1"
        )
        .select_one_as()
        .await?;
        let Some(head) = head else {
            return Err(unprocessable(
                "corrective mapping remediation requires an existing ownership link chain to correct",
            ));
        };
        if head.assertion_state != "linked" {
            return Err(unprocessable(
                "corrective mapping remediation requires an active ownership link chain head; retracted lineage requires manual review",
            ));
        }
        let existing_target_id = match decision.subject_type.as_str() {
            "account" => head.account_id,
            "party" => head.party_id,
            "tax_code" => head.tax_code_id,
            "dimension" => head.dimension_id,
            "financial_account" => head.financial_account_id,
            _ => None,
        }
        .ok_or_else(|| unprocessable("existing ownership link chain is missing its target identity"))?;
        let target_id = if decision.decision_type == "reuse_existing" {
            if decision.decision_target_type.as_deref() != Some(decision.subject_type.as_str()) {
                return Err(unprocessable(
                    "corrective reuse mapping decision target type does not match its mapping subject",
                ));
            }
            decision
                .decision_target_id
                .ok_or_else(|| unprocessable("corrective reuse mapping decision is missing its target identity"))?
        } else {
            existing_target_id
        };
        let Some((snapshot, active)) =
            load_reference_target_snapshot(workspace_id, &decision.subject_type, target_id).await?
        else {
            return Err(unprocessable(
                "corrective mapping target no longer exists and cannot receive corrected lineage",
            ));
        };
        if !active {
            return Err(unprocessable(
                "corrective mapping target is inactive and cannot receive corrected lineage",
            ));
        }
        if decision.decision_type == "reuse_existing" && snapshot != decision.target_diff_json["target"] {
            return Err(conflict(
                "corrective reuse mapping target no longer matches the immutable signoff target evidence",
            ));
        }
        if decision.decision_type == "create_new" {
            let source_attributes = decision.target_diff_json["source_attributes"]
                .as_object()
                .ok_or_else(|| {
                    unprocessable(
                        "corrective create-new mapping decision is missing immutable source target attributes",
                    )
                })?;
            let matches_existing = source_attributes
                .iter()
                .all(|(key, expected)| snapshot.get(key).is_some_and(|actual| actual == expected));
            if !matches_existing {
                return Err(unprocessable(
                    "corrective create-new mapping requires a changed target shape; automatic corrective target construction is not a supported write path, so this remains manual remediation",
                ));
            }
        }
        resolved.push(ResolvedCorrectiveMapping {
            decision: decision.clone(),
            object_identity_id,
            migration_object_id,
            ownership_head: head,
            target_id,
            target_hash_sha256: if decision.decision_type == "reuse_existing" {
                dependency_input_sha256(&decision.target_diff_json["target"])
            } else {
                dependency_input_sha256(&snapshot)
            },
            action: if decision.decision_type == "create_new" {
                "created"
            } else {
                "reused_existing"
            },
        });
    }
    Ok(resolved)
}

fn corrective_reference_targets(
    resolved: &[ResolvedCorrectiveMapping],
) -> Vec<journal_history::CorrectiveReferenceTarget> {
    resolved
        .iter()
        .filter(|corrective| corrective.decision.subject_type != "financial_account")
        .map(|corrective| journal_history::CorrectiveReferenceTarget {
            object_identity_id: corrective.object_identity_id,
            target_type: corrective.decision.subject_type.clone(),
            target_id: corrective.target_id,
            target_hash_sha256: corrective.target_hash_sha256.clone(),
        })
        .collect()
}

async fn apply_corrective_mapping_links(
    workspace_id: Uuid,
    operation_id: Uuid,
    resolved_mappings: &[ResolvedCorrectiveMapping],
    actor_user_id: i64,
    correlation_id: Uuid,
) -> laravel::Result<usize> {
    let mut applied = 0usize;
    for corrective in resolved_mappings {
        let decision = &corrective.decision;
        let link_id = str::uuid();
        let link_version = corrective.ownership_head.link_version + 1;
        let supersedes_link_id = corrective.ownership_head.id;
        let reason =
            "corrective remediation advanced ownership lineage to the newly approved immutable mapping evidence";
        let mut account_id = None;
        let mut party_id = None;
        let mut tax_code_id = None;
        let mut dimension_id = None;
        let mut financial_account_id = None;
        match decision.subject_type.as_str() {
            "account" => account_id = Some(corrective.target_id),
            "party" => party_id = Some(corrective.target_id),
            "tax_code" => tax_code_id = Some(corrective.target_id),
            "dimension" => dimension_id = Some(corrective.target_id),
            "financial_account" => financial_account_id = Some(corrective.target_id),
            _ => unreachable!("validated corrective ownership target type"),
        }
        let approved_mapping_decision_id = decision.id;
        let approved_mapping_version = decision.mapping_version;
        let approved_mapping_sha256 = decision.decision_sha256.clone();
        let approved_mapping_dependency_sha256 = decision.dependency_input_sha256.clone();
        let target_type = decision.subject_type.clone();
        let object_identity_id = corrective.object_identity_id;
        let migration_object_id = corrective.migration_object_id;
        let target_hash = corrective.target_hash_sha256.clone();
        let action = corrective.action;
        db::query!(
            "INSERT INTO migration_target_links (
                 id, workspace_id, object_identity_id, migration_object_id, link_kind, target_type, link_role,
                 link_version, supersedes_link_id, account_id, party_id, tax_code_id, dimension_id, financial_account_id,
                 target_hash_sha256, action, assertion_state, reason,
                 approved_mapping_decision_id, approved_mapping_version, approved_mapping_sha256,
                 approved_mapping_dependency_sha256, operation_id, actor_type, actor_user_id, correlation_id
             ) VALUES (
                 {link_id}, {workspace_id}, {object_identity_id}, {migration_object_id}, 'ownership', {target_type}, 'primary',
                 {link_version}, {supersedes_link_id}, {account_id}, {party_id}, {tax_code_id}, {dimension_id}, {financial_account_id},
                 {target_hash}, {action}, 'linked', {reason},
                 {approved_mapping_decision_id}, {approved_mapping_version}, {approved_mapping_sha256},
                 {approved_mapping_dependency_sha256}, {operation_id}, 'user', {actor_user_id}, {correlation_id}
             )"
        )
        .insert()
        .await?;
        applied += 1;
    }
    Ok(applied)
}

async fn mapping_object_versions(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    mapping_decision_ids: &[Uuid],
) -> laravel::Result<Vec<(Uuid, Uuid)>> {
    let mut versions = Vec::new();
    for decision_id in mapping_decision_ids {
        let row: Option<(Uuid, Uuid)> = db::query!(
            "SELECT objects.object_identity_id, objects.id
             FROM migration_mapping_decisions decisions
             JOIN migration_mappings mappings
               ON mappings.workspace_id = decisions.workspace_id
              AND mappings.id = decisions.mapping_id
             JOIN migration_object_states states
               ON states.workspace_id = mappings.workspace_id
              AND states.object_identity_id = mappings.subject_object_identity_id
             JOIN migration_objects objects
               ON objects.workspace_id = mappings.workspace_id
              AND objects.object_identity_id = mappings.subject_object_identity_id
              AND objects.id = states.current_migration_object_id
             WHERE decisions.workspace_id = {workspace_id}
               AND decisions.id = {decision_id}
               AND mappings.root_batch_id = {root_batch_id}
             ORDER BY objects.object_version_number DESC
             LIMIT 1"
        )
        .select_one_as()
        .await?;
        let Some(row) = row else {
            return Err(unprocessable(format!(
                "corrective mapping decision {decision_id} does not resolve to a parent-batch mapped source object"
            )));
        };
        versions.push(row);
    }
    Ok(versions)
}

async fn validate_corrective_mapping_decisions(
    workspace_id: Uuid,
    root_batch_id: Uuid,
    parent_batch_id: Option<Uuid>,
    remediates_verification_report_id: Uuid,
    mapping_decision_ids: &[Uuid],
) -> laravel::Result<Vec<CorrectiveMappingDecisionRow>> {
    let mut rows = Vec::new();
    for decision_id in mapping_decision_ids {
        let valid: bool = db::query!(
            "SELECT EXISTS (
                 SELECT 1
                 FROM migration_mapping_decisions decisions
                 JOIN migration_mappings mappings
                   ON mappings.workspace_id = decisions.workspace_id
                  AND mappings.id = decisions.mapping_id
                 JOIN migration_mapping_states states
                   ON states.workspace_id = mappings.workspace_id
                  AND states.root_batch_id = mappings.root_batch_id
                  AND states.subject_type = mappings.subject_type
                  AND states.subject_key = mappings.subject_key
                  AND states.current_mapping_id = mappings.id
                 WHERE decisions.workspace_id = {workspace_id}
                   AND decisions.id = {decision_id}
                   AND mappings.root_batch_id = {root_batch_id}
                   AND mappings.mapping_version > 1
                   AND mappings.status = 'approved'
                   AND states.status = 'approved'
                   AND decisions.dependency_input_sha256 = mappings.dependency_input_sha256
                   AND decisions.decision_type IN ('create_new', 'reuse_existing')
             )"
        )
        .scalar()
        .await?
        .unwrap_or(false);
        if !valid {
            return Err(unprocessable(format!(
                "corrective mapping decision {decision_id} is not an approved new immutable mapping version in the remediated root chain"
            )));
        }
        let row: CorrectiveMappingDecisionRow = db::query!(
            "SELECT decisions.id, mappings.mapping_version,
                    decisions.decision_sha256, decisions.dependency_input_sha256,
                    decisions.decision_type, decisions.decision_target_type, decisions.decision_target_id,
                    decisions.target_diff_json, mappings.subject_type, mappings.subject_object_identity_id
             FROM migration_mapping_decisions decisions
             JOIN migration_mappings mappings
               ON mappings.workspace_id = decisions.workspace_id
              AND mappings.id = decisions.mapping_id
             WHERE decisions.workspace_id = {workspace_id} AND decisions.id = {decision_id}"
        )
        .select_one_as()
        .await?
        .expect("validated corrective mapping decision");
        let evidence = &row.target_diff_json["decision_evidence"]["corrective_remediation"];
        let evidence_report = evidence["remediates_verification_report_id"].as_str();
        let evidence_parent = evidence["parent_batch_id"].as_str();
        let evidence_report = evidence_report.and_then(|value| value.parse::<Uuid>().ok());
        let evidence_parent = evidence_parent.and_then(|value| value.parse::<Uuid>().ok());
        if evidence_report != Some(remediates_verification_report_id) || evidence_parent != parent_batch_id {
            return Err(unprocessable(format!(
                "corrective mapping decision {decision_id} is not immutably bound to the remediated parent batch and failed verification report"
            )));
        }
        rows.push(row);
    }
    Ok(rows)
}

async fn operation_for_type(
    workspace_id: Uuid,
    batch_id: Uuid,
    operation_type: &str,
    spec: &Value,
) -> laravel::Result<Option<Uuid>> {
    let expected_request_sha256 = dependency_input_sha256(&json!({
        "batch_id": batch_id,
        "operation_type": operation_type,
        "spec": spec,
    }));
    let rows: Vec<OperationRow> = db::query!(
        "SELECT id, status, request_sha256
         FROM migration_operations
         WHERE workspace_id = {workspace_id} AND batch_id = {batch_id} AND operation_type = {operation_type}"
    )
    .select_as()
    .await?;
    let mut succeeded = Vec::new();
    for row in rows {
        if row.status != "succeeded" {
            return Err(conflict(format!(
                "corrective remediation operation {operation_type} exists in nonterminal or failed state and cannot be reused"
            )));
        }
        if row.request_sha256 != expected_request_sha256 {
            return Err(conflict(format!(
                "corrective remediation operation {operation_type} request evidence does not match the immutable remediation specification"
            )));
        }
        succeeded.push(row.id);
    }
    if succeeded.len() > 1 {
        return Err(conflict(format!(
            "corrective remediation operation {operation_type} has duplicate succeeded executions"
        )));
    }
    Ok(succeeded.first().copied())
}
